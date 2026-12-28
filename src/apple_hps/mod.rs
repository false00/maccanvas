//! Native Apple High Performance transport, ported from iShareScreen (AGPL-3.0-or-later).
mod archive;
mod audio;
mod bplist;
mod control;
mod crypto;
pub mod cursor;
mod file_transfer;
mod offers;
mod pasteboard;
mod rtp;
#[cfg(test)]
mod tests;

use std::{
    collections::{HashMap, HashSet, VecDeque},
    net::{SocketAddr, TcpStream, UdpSocket},
    path::PathBuf,
    sync::{Arc, atomic::Ordering},
    time::{Duration, Instant},
};

use serde_json::json;
use socket2::SockRef;
use zeroize::Zeroizing;

use crate::{
    audio::{Settings as AudioSettings, Status as AudioStatus},
    audit::{Level, Scope},
    auth::Credentials,
    error::{Error, Result},
    framebuffer::Framebuffer,
    geometry::Extent,
    input::Command,
    protocol::ServerInfo,
    streaming::{Encoding, StreamSettings},
    telemetry::{Counters, Metered},
};

use control::{Channel, Notice};
use crypto::{Packet, Srtcp, Srtp, SrtpSender};
use offers::Offers;
use rtp::Assembler;

pub const COUNTER_ENCODING: i32 = -26_500;

/// How long decoded pictures may disagree with the Mac's canvas while a resolution
/// change settles before the decoder, then the session, is treated as faulty.
const CANVAS_MISMATCH_GRACE: Duration = Duration::from_secs(3);

/// Bitrate ceilings tried automatically (in Adaptive mode only) when authenticated HEVC packets
/// arrive but large keyframe bursts are dropped in transit (common over WireGuard/VPN gateways
/// using Linux's default ~208 KiB / ~175-packet UDP socket buffers).
const BURST_LOSS_BITRATE_STEPS: [u32; 2] = [5_000_000, 3_000_000];
const BURST_LOSS_ADAPT_WAIT: Duration = Duration::from_secs(4);
const BURST_LOSS_MIN_PACKETS: u64 = 500;
const BURST_LOSS_MIN_EVENTS: u64 = 2;
const BURST_LOSS_MESSAGE: &str = "HEVC video packets are arriving, but large keyframe bursts are being dropped on the network (common over WireGuard/VPN gateways with small UDP buffers). Try a lower HEVC bitrate or Auto (lossless VNC) in Quality, or increase the VPN gateway's UDP buffer.";

struct BurstAdaptation {
    manual_bitrate: bool,
    step: usize,
    packets: u64,
    losses: u64,
    total_losses: u64,
}

impl BurstAdaptation {
    fn new(manual_bitrate_bps: u32) -> Self {
        Self {
            manual_bitrate: manual_bitrate_bps != 0,
            step: 0,
            packets: 0,
            losses: 0,
            total_losses: 0,
        }
    }

    fn packet(&mut self) {
        self.packets = self.packets.saturating_add(1);
    }

    fn loss(&mut self, reason: &str) {
        // Ignore local startup queue overflows; only count real in-transit packet/marker drops.
        if reason == "missing HEVC RTP marker or packets" {
            self.losses = self.losses.saturating_add(1);
            self.total_losses = self.total_losses.saturating_add(1);
        }
    }

    fn decoded(&mut self) {
        self.losses = 0;
    }

    fn saw_burst_loss(&self) -> bool {
        self.total_losses > 0
    }

    fn next_startup_bitrate(&self, elapsed: Duration) -> Option<u32> {
        if self.manual_bitrate
            || elapsed < BURST_LOSS_ADAPT_WAIT
            || self.packets < BURST_LOSS_MIN_PACKETS
            || self.losses < BURST_LOSS_MIN_EVENTS
        {
            return None;
        }
        BURST_LOSS_BITRATE_STEPS.get(self.step).copied()
    }

    fn next_recovery_bitrate(&self) -> Option<u32> {
        if self.manual_bitrate || self.losses < BURST_LOSS_MIN_EVENTS {
            return None;
        }
        BURST_LOSS_BITRATE_STEPS.get(self.step).copied()
    }

    fn advance(&mut self) -> Option<u32> {
        let bitrate = BURST_LOSS_BITRATE_STEPS.get(self.step).copied()?;
        self.step += 1;
        self.packets = 0;
        self.losses = 0;
        Some(bitrate)
    }
}

pub enum Frame {
    Software(Framebuffer),
    Gpu(Arc<crate::render::gpu::nvdec::Frame>),
}

impl Frame {
    pub fn size(&self) -> Extent {
        match self {
            Self::Software(frame) => frame.size,
            Self::Gpu(frame) => frame.size,
        }
    }
}

fn failed(message: impl std::fmt::Display) -> Error {
    Error::Protocol(format!("HEVC screen sharing: {message}"))
}

fn bind_udp(address: SocketAddr) -> Result<UdpSocket> {
    let socket = UdpSocket::bind(address).map_err(|error| {
        failed(format!(
            "cannot bind UDP port {}: {error}. Close other HEVC viewers using this port.",
            address.port()
        ))
    })?;
    SockRef::from(&socket).set_recv_buffer_size(4 * 1024 * 1024)?;
    socket.set_nonblocking(true)?;
    Ok(socket)
}

fn send_udp(
    socket: &UdpSocket,
    peer: SocketAddr,
    packet: &[u8],
    counters: &Counters,
) -> Result<()> {
    let count = socket.send_to(packet, peer)?;
    if count != packet.len() {
        return Err(failed("UDP feedback was only partially sent"));
    }
    counters.sent.fetch_add(count as u64, Ordering::Relaxed);
    Ok(())
}

#[derive(Debug, PartialEq, Eq)]
enum VideoAction {
    Wait,
    Recover,
    Reconnect,
}

#[derive(Default)]
struct VideoWatchdog {
    waiting_since: Option<Instant>,
    last_packet: Option<Instant>,
}

impl VideoWatchdog {
    fn packet(&mut self, now: Instant) {
        if self
            .last_packet
            .is_none_or(|last| now.saturating_duration_since(last) >= Duration::from_secs(1))
            && self.waiting_since.is_some()
        {
            // A quiet desktop must get a fresh recovery window when video resumes.
            self.waiting_since = Some(now);
        }
        self.last_packet = Some(now);
    }

    fn expect_picture(&mut self, now: Instant) {
        self.waiting_since.get_or_insert(now);
    }

    fn decoded(&mut self) {
        self.waiting_since = None;
    }

    fn action(&self, now: Instant) -> VideoAction {
        if self
            .last_packet
            .is_none_or(|last| now.saturating_duration_since(last) >= Duration::from_secs(1))
        {
            return VideoAction::Wait;
        }
        match self
            .waiting_since
            .map(|since| now.saturating_duration_since(since))
        {
            Some(wait) if wait > Duration::from_secs(30) => VideoAction::Reconnect,
            Some(wait) if wait > Duration::from_secs(10) => VideoAction::Recover,
            _ => VideoAction::Wait,
        }
    }
}

pub struct Client {
    pub info: ServerInfo,
    audio: Option<audio::Service>,
    audio_pending: VecDeque<AudioStatus>,
    audio_settings: AudioSettings,
    converter: Option<PathBuf>,
    channel: Channel,
    control_socket: UdpSocket,
    video_socket: UdpSocket,
    control_peer: SocketAddr,
    video_peer: SocketAddr,
    offers: Offers,
    configuration: Zeroizing<Vec<u8>>,
    receiver: Srtp,
    feedback: Srtcp,
    rtcp_receive: Srtcp,
    heartbeat: SrtpSender,
    decoder: native_hevc::Decoder,
    hardware: Option<crate::render::gpu::Decoder>,
    assembler: Assembler,
    reception: rtp::ReceptionTracker,
    counters: Arc<Counters>,
    scope: Scope,
    scaled: Extent,
    backing: Extent,
    encoded: Extent,
    mismatch_since: Option<Instant>,
    early: VecDeque<Vec<u8>>,
    candidates: Vec<Packet>,
    candidate_bytes: usize,
    counts: HashMap<u32, usize>,
    selection_at: Instant,
    selected: Option<u32>,
    highest: u64,
    need_keyframe: bool,
    fir_seq: u8,
    last_feedback: Instant,
    last_cursor_keepalive: Instant,
    last_fir: Instant,
    last_nack: Instant,
    last_frame: Instant,
    pacer: crate::render::Pacer<Frame>,
    watchdog: VideoWatchdog,
    burst: BurstAdaptation,
    started: Instant,
    fps_ceiling: u16,
    hevc_bitrate_bps: u32,
    effective_bitrate_bps: u32,
    last_recovery: Instant,
    decoded: u64,
    rejected: u64,
    warned: HashSet<i32>,
    alternate_bank: bool,
    video_started: Instant,
    last_stats: Instant,
    authenticated: u64,
    retransmitted: u64,
    rtcp_sr_received: u64,
    nacks_sent: u64,
    firs_sent: u64,
    notice: Option<(String, String)>,
    nal_types: HashMap<u8, u64>,
}

impl Client {
    pub fn share_clipboard(&mut self, enabled: bool) -> Result<()> {
        self.channel.share_clipboard(enabled)
    }

    pub fn send_clipboard(&mut self, content: &crate::clipboard::Content) -> Result<()> {
        self.channel.send_clipboard(content)
    }

    pub fn take_clipboard(&mut self) -> Option<crate::clipboard::Content> {
        self.channel.take_clipboard()
    }

    pub(crate) fn drop_file(&mut self, path: &std::path::Path, x: u16, y: u16) -> Result<()> {
        self.channel.drop_file(path, x, y, self.backing)?;
        self.record_file_audit()
    }

    pub(crate) fn take_file_status(&mut self) -> Option<String> {
        self.channel.files.status.take()
    }

    pub(crate) fn export_drag(
        &mut self,
        request: crate::drag_out::ExportRequest,
        x: u16,
        y: u16,
    ) -> Result<()> {
        self.channel.export_drag(request, x, y, self.backing)?;
        self.record_file_audit()
    }

    /// Persist transfer receipts before any more file data crosses the connection.
    fn record_file_audit(&mut self) -> Result<()> {
        for (name, level, attributes) in self.channel.files.audit.drain(..) {
            self.scope.critical(name, level, attributes)?;
        }
        Ok(())
    }

    pub(crate) fn take_remote_drag(&mut self) -> Option<Option<String>> {
        self.channel.files.drag_changed.take()
    }

    pub(crate) fn take_notice(&mut self) -> Option<(String, String)> {
        self.notice.take()
    }

    pub fn open(
        mut stream: Metered<TcpStream>,
        credentials: &Credentials,
        settings: StreamSettings,
        scope: Scope,
        audio_settings: AudioSettings,
        prefer_hardware: bool,
    ) -> Result<Self> {
        settings.validate()?;
        if !settings.encoding.is_hevc() {
            return Err(failed("choose an HEVC streaming preset"));
        }
        let sixty_fps = settings.encoding == Encoding::Hevc60;
        let peer = stream.inner.peer_addr()?;
        let local = stream.inner.local_addr()?;
        let video_port = peer
            .port()
            .checked_add(1)
            .ok_or_else(|| failed("HEVC requires a control port below 65535"))?;
        let control_peer = peer;
        let video_peer = SocketAddr::new(peer.ip(), video_port);
        let control_socket = bind_udp(SocketAddr::new(local.ip(), peer.port()))?;
        let video_socket = bind_udp(SocketAddr::new(local.ip(), video_port))?;
        let counters = stream.counters.clone();
        let key = control::authenticate(&mut stream, credentials)?;
        scope.critical("security.authentication.completed",Level::Info,json!({
            "event.outcome":"success","rfb.security.type":33,"rfb.authentication.variant":"rsa1",
            "rfb.protocol.version":"003.889",
        }))?;
        let (mut channel, info) = Channel::bootstrap(stream, &key)?;
        drop(key);
        scope.critical(
            "media.hevc.control.ready",
            Level::Info,
            json!({"network.encrypted":true,"media.physical.width":info.size.width,"media.physical.height":info.size.height,"input.scroll.precise":channel.precise_scroll()}),
        )?;
        audio_settings.validate()?;
        let mut audio_pending = VecDeque::new();
        let converter = match crate::audio::codec_available() {
            Ok(path) => {
                if path.is_none() {
                    audio_pending.push_back(AudioStatus::CodecMissing(
                        "Enable audio to install the optional codec component.".into(),
                    ));
                }
                path
            }
            Err(error) => {
                scope.critical(
                    "media.audio.component.rejected",
                    Level::Error,
                    crate::audit::error_attributes(&error),
                )?;
                audio_pending.push_back(AudioStatus::CodecMissing(error.to_string()));
                None
            }
        };
        let offers = Offers::new(converter.is_some(), settings.hevc_bitrate_bps)?;
        let configuration = offers.configuration(sixty_fps)?;
        scope.critical("media.hevc.offer.requested",Level::Info,json!({"media.codec.name":"hevc","media.tiles_per_frame":1,"media.requested_fps":if sixty_fps{60}else{30},"media.bitrate.requested_bps":settings.hevc_bitrate_bps}))?;
        let mut early = VecDeque::new();
        let mut early_bytes = 0;
        let mut buffer = [0; 65_536];
        let mut last_punch = Instant::now() - Duration::from_secs(1);
        let (canvas, layout) = control::wait_canvas(&mut channel, &configuration, || {
            if last_punch.elapsed() >= Duration::from_millis(100) {
                send_udp(&control_socket, control_peer, &[0], &counters)?;
                send_udp(&video_socket, video_peer, &[0], &counters)?;
                last_punch = Instant::now();
            }
            for _ in 0..256 {
                match video_socket.recv_from(&mut buffer) {
                    Ok((length, sender)) if sender == video_peer => {
                        counters
                            .received
                            .fetch_add(length as u64, Ordering::Relaxed);
                        if early_bytes + length > 4 * 1024 * 1024 {
                            return Err(failed("startup media burst exceeded its buffer limit"));
                        }
                        early.push_back(buffer[..length].to_vec());
                        early_bytes += length;
                    }
                    Ok(_) => (),
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => break,
                    Err(error) if error.kind() == std::io::ErrorKind::ConnectionReset => break,
                    Err(error) => return Err(error.into()),
                }
            }
            Ok(())
        })?;
        if canvas.width * canvas.height > 16_777_216 {
            return Err(failed("negotiated HEVC canvas exceeds the pixel limit"));
        }
        let (scaled, backing) = layout.unwrap_or((info.size, canvas));
        channel.send(&control::refresh(backing))?;
        scope.critical(
            "media.hevc.transport.ready",
            Level::Info,
            json!({
                "media.codec.requested":"hevc","media.transport":"srtp","network.encrypted":true,
                "media.security.profile":"AES_CM_256_HMAC_SHA1_80","media.tiles.requested":1,
                "media.width":canvas.width,"media.height":canvas.height,
                "media.requested_fps":if sixty_fps {60} else {30},
                "server.video.port":video_port,"server.control.port":peer.port(),
                "media.decoder":"libde265","media.curtain":false,
            }),
        )?;
        let receiver = Srtp::new(&offers.video_receive);
        let feedback = Srtcp::new(&offers.video_send);
        let rtcp_receive = Srtcp::new(&offers.video_receive);
        let heartbeat = SrtpSender::new(&offers.audio_send, offers.audio_ssrc);
        let decoder = native_hevc::Decoder::new().map_err(failed)?;
        let mut hardware = None;
        let hardware_enabled = prefer_hardware && crate::render::gpu::hardware_enabled()?;
        if hardware_enabled {
            match crate::render::gpu::candidates(settings.decoder_gpu) {
                Ok(candidates) => {
                    scope.event("media.hevc.hardware.probed", Level::Info,
                        json!({"gpu.choice":settings.decoder_gpu,"gpu.candidate.count":candidates.len()}))?;
                    for candidate in candidates {
                        match crate::render::gpu::Decoder::new(&candidate, canvas) {
                            Ok(selected) => {
                                scope.event("media.hevc.hardware.selected", Level::Info,
                                    json!({"media.decoder":candidate.backend.name(),"gpu.adapter.name":candidate.name,"gpu.choice":settings.decoder_gpu}))?;
                                counters.decoder_adapter.lock()
                                    .map_err(|_| crate::error::Error::Display("Decoder adapter information is unavailable".into()))?
                                    .clone_from(&candidate.name);
                                hardware = Some(selected);
                                break;
                            }
                            Err(error) => scope.event("media.hevc.hardware.unavailable", Level::Info,
                                json!({"media.decoder":candidate.backend.name(),"gpu.adapter.name":candidate.name,"error.message":error.to_string()}))?,
                        }
                    }
                }
                Err(error) => scope.event(
                    "media.hevc.hardware.unavailable",
                    Level::Info,
                    json!({"error.message":error.to_string()}),
                )?,
            }
        }
        if hardware.is_none() {
            scope.event("media.hevc.software.selected", Level::Info,
                json!({"media.decoder":"libde265","gpu.choice":settings.decoder_gpu,"media.hardware.enabled":hardware_enabled}))?;
        }
        let now = Instant::now();
        let mut client = Self {
            info,
            audio: None,
            audio_pending,
            audio_settings,
            converter,
            channel,
            control_socket,
            video_socket,
            control_peer,
            video_peer,
            offers,
            configuration,
            receiver,
            feedback,
            rtcp_receive,
            heartbeat,
            decoder,
            hardware,
            assembler: Assembler::new(),
            reception: rtp::ReceptionTracker::default(),
            counters,
            scope,
            scaled,
            backing,
            encoded: canvas,
            mismatch_since: None,
            early,
            candidates: Vec::new(),
            candidate_bytes: 0,
            counts: HashMap::new(),
            selection_at: now + Duration::from_millis(400),
            selected: None,
            highest: 0,
            need_keyframe: true,
            fir_seq: 0,
            last_feedback: now - Duration::from_secs(1),
            last_cursor_keepalive: now - Duration::from_secs(1),
            last_fir: now - Duration::from_secs(1),
            last_nack: now,
            last_frame: now,
            pacer: crate::render::Pacer::new(settings.max_fps.min(settings.encoding.fps_ceiling())),
            watchdog: VideoWatchdog::default(),
            burst: BurstAdaptation::new(settings.hevc_bitrate_bps),
            started: now,
            fps_ceiling: if sixty_fps { 60 } else { 30 },
            hevc_bitrate_bps: settings.hevc_bitrate_bps,
            effective_bitrate_bps: settings.hevc_bitrate_bps,
            last_recovery: now - Duration::from_secs(1),
            decoded: 0,
            rejected: 0,
            warned: HashSet::new(),
            alternate_bank: false,
            video_started: now,
            last_stats: now,
            authenticated: 0,
            retransmitted: 0,
            rtcp_sr_received: 0,
            nacks_sent: 0,
            firs_sent: 0,
            notice: None,
            nal_types: HashMap::new(),
        };
        client.start_audio()?;
        Ok(client)
    }

    fn start_audio(&mut self) -> Result<()> {
        self.audio.take();
        let Some(converter) = &self.converter else {
            return Ok(());
        };
        match audio::Service::start(
            &self.control_socket,
            self.control_peer,
            &self.offers.audio_receive,
            self.audio_settings,
            self.counters.clone(),
            self.scope.clone(),
            converter,
        ) {
            Ok(service) => {
                self.audio = Some(service);
                self.audio_pending.push_back(AudioStatus::Waiting);
            }
            Err(error) => {
                self.scope.critical(
                    "media.audio.failed",
                    Level::Error,
                    crate::audit::error_attributes(&error),
                )?;
                self.audio_pending
                    .push_back(AudioStatus::Unavailable(error.to_string()));
            }
        }
        Ok(())
    }

    pub fn audio_status(&mut self) -> Result<Option<AudioStatus>> {
        if let Some(status) = self.audio_pending.pop_front() {
            return Ok(Some(status));
        }
        match self.audio.as_mut().map(audio::Service::status).transpose() {
            Ok(status) => Ok(status.flatten()),
            Err(error) => {
                self.audio.take();
                self.scope.critical(
                    "media.audio.failed",
                    Level::Error,
                    crate::audit::error_attributes(&error),
                )?;
                Ok(Some(AudioStatus::Unavailable(error.to_string())))
            }
        }
    }

    pub fn cursor_status(&mut self) -> Option<(cursor::Update, f32)> {
        self.channel
            .take_cursor()
            .map(|cursor| (cursor, self.backing.width as f32 / self.scaled.width as f32))
    }

    pub fn input(&mut self, command: Command) -> Result<()> {
        match command {
            Command::Audio(settings) => {
                settings.validate()?;
                self.audio_settings = settings;
                if let Some(service) = &self.audio
                    && let Err(error) = service.configure(settings)
                {
                    self.scope.critical(
                        "media.audio.failed",
                        Level::Error,
                        crate::audit::error_attributes(&error),
                    )?;
                    self.audio_pending
                        .push_back(AudioStatus::Unavailable(error.to_string()));
                }
                Ok(())
            }
            Command::Refresh { .. } => self.request_keyframe(),
            Command::Configure(settings) => {
                settings.validate()?;
                if !settings.encoding.is_hevc()
                    || settings.encoding.fps_ceiling() != self.fps_ceiling
                    || settings.hevc_bitrate_bps != self.hevc_bitrate_bps
                {
                    return Err(failed(
                        "reconnect before changing the HEVC preset, bitrate ceiling or transport",
                    ));
                }
                self.pacer.set_fps(settings.max_fps.min(self.fps_ceiling));
                Ok(())
            }
            other => self.channel.input(other, self.scaled, self.backing),
        }
    }

    pub fn request_keyframe(&mut self) -> Result<()> {
        self.send_keyframe_request(Duration::from_millis(300))
    }

    fn send_keyframe_request(&mut self, min_interval: Duration) -> Result<()> {
        let Some(ssrc) = self.selected else {
            return Ok(());
        };
        if self.last_fir.elapsed() < min_interval {
            return Ok(());
        }
        let now = Instant::now();
        let rr = self.reception.peek(ssrc, now);
        let mut feedback = rtp::report(self.offers.video_ssrc, Some(rr));
        feedback.extend_from_slice(&rtp::pli(self.offers.video_ssrc, ssrc));
        feedback.extend_from_slice(&rtp::avpf_fir(self.offers.video_ssrc, ssrc, self.fir_seq));
        feedback.extend_from_slice(&rtp::fir(ssrc));
        self.fir_seq = self.fir_seq.wrapping_add(1);
        let protected = self.feedback.protect(&feedback)?;
        // Apple rtcp-muxes video RTCP (keyed with video_send) on the video UDP port.
        send_udp(
            &self.video_socket,
            self.video_peer,
            &protected,
            &self.counters,
        )?;
        self.firs_sent = self.firs_sent.saturating_add(1);
        self.last_fir = now;
        Ok(())
    }

    fn incoming_rtcp(&mut self, data: &[u8], now: Instant) {
        if let Some(plain) = self.rtcp_receive.unprotect(data) {
            for (ssrc, ntp_mid32) in rtp::parse_sender_reports(&plain) {
                self.reception.record_sr(ssrc, ntp_mid32, now);
                self.rtcp_sr_received = self.rtcp_sr_received.saturating_add(1);
            }
        }
    }

    fn recovery(&mut self, reason: &str) -> Result<()> {
        self.watchdog.expect_picture(Instant::now());
        self.need_keyframe = true;
        self.pacer.clear();
        if self.last_recovery.elapsed() < Duration::from_millis(300) {
            return Ok(());
        }
        self.last_recovery = Instant::now();
        self.scope.event(
            "media.hevc.recovery.requested",
            Level::Warn,
            json!({"media.recovery.reason":reason}),
        )?;
        self.decoder = native_hevc::Decoder::new().map_err(failed)?;
        if let Some(hardware) = self.hardware.as_mut()
            && let Err(error) = hardware.reset()
        {
            self.scope.event(
                "media.hevc.hardware.fallback",
                Level::Warn,
                json!({"media.decoder":"libde265","error.message":error.to_string()}),
            )?;
            self.hardware = None;
        }
        self.need_keyframe = true;
        self.request_keyframe()
    }

    fn media(&mut self, data: &[u8], now: Instant) -> Result<()> {
        let Some(packet) = self.receiver.receive(data)? else {
            self.rejected = self.rejected.saturating_add(1);
            return Ok(());
        };
        self.authenticated += 1;
        self.burst.packet();
        if let Some(first) = packet.payload.first() {
            *self.nal_types.entry((first >> 1) & 63).or_default() += 1;
            let hevc_kind = (first >> 1) & 63;
            let avc_kind = first & 31;
            if *first == 0x92 || (hevc_kind > 49 && matches!(avc_kind, 5 | 7 | 8 | 28)) {
                if self.decoded != 0 || self.alternate_bank {
                    return Err(failed(
                        "the Mac selected H.264 instead of the required HEVC stream",
                    ));
                }
                return self.alternate_proposal(now);
            }
        }
        self.watchdog.packet(now);
        if let Some(selected) = self.selected {
            if packet.ssrc == selected {
                if packet.index < self.highest {
                    self.retransmitted = self.retransmitted.saturating_add(1);
                }
                self.highest = self.highest.max(packet.index);
                self.reception.record_packet(packet.index);
                self.assembler.push(packet, now)?;
            } else if self.last_frame.elapsed() > Duration::from_secs(2) {
                self.selected = None;
                self.highest = 0;
                self.reception.reset_stream();
                self.selection_at = now + Duration::from_millis(400);
                self.candidates.clear();
                self.counts.clear();
                self.candidate_bytes = 0;
                self.assembler.reset();
                self.recovery("server media stream changed")?;
            }
        } else {
            *self.counts.entry(packet.ssrc).or_default() += packet.payload.len();
            if self.candidate_bytes + packet.payload.len() > 8 * 1024 * 1024
                || self.candidates.len() >= 16_384
            {
                return Err(failed("initial HEVC stream selection exceeded its limit"));
            }
            self.candidate_bytes += packet.payload.len();
            self.candidates.push(packet);
        }
        Ok(())
    }

    fn renegotiate(&mut self, alternate: bool, bitrate_bps: u32, now: Instant) -> Result<()> {
        self.audio.take();
        self.offers = Offers::with_bank(alternate, self.converter.is_some(), bitrate_bps)?;
        self.configuration = self.offers.configuration(self.fps_ceiling == 60)?;
        self.receiver = Srtp::new(&self.offers.video_receive);
        self.feedback = Srtcp::new(&self.offers.video_send);
        self.rtcp_receive = Srtcp::new(&self.offers.video_receive);
        self.heartbeat = SrtpSender::new(&self.offers.audio_send, self.offers.audio_ssrc);
        self.decoder = native_hevc::Decoder::new().map_err(failed)?;
        if let Some(hardware) = self.hardware.as_mut()
            && let Err(error) = hardware.reset()
        {
            self.scope.event(
                "media.hevc.hardware.fallback",
                Level::Warn,
                json!({"media.decoder":"libde265","error.message":error.to_string()}),
            )?;
            self.hardware = None;
        }
        self.assembler.reset();
        self.reception.reset_stream();
        self.selected = None;
        self.highest = 0;
        self.candidates.clear();
        self.counts.clear();
        self.candidate_bytes = 0;
        self.selection_at = now + Duration::from_millis(400);
        self.need_keyframe = true;
        self.watchdog = VideoWatchdog::default();
        self.alternate_bank = alternate;
        self.effective_bitrate_bps = bitrate_bps;
        self.video_started = now;
        self.channel.send(&self.configuration)?;
        self.start_audio()
    }

    fn alternate_proposal(&mut self, now: Instant) -> Result<()> {
        self.scope.critical("media.hevc.offer.renegotiated",Level::Info,json!({
            "media.codec.requested":"hevc","media.codec.observed":"h264","media.proposal.bank":123,
        }))?;
        self.renegotiate(true, self.effective_bitrate_bps, now)
    }

    fn adapt_for_burst_loss(&mut self, phase: &str, now: Instant) -> Result<bool> {
        let loss_events = self.burst.losses;
        let Some(bitrate_bps) = self.burst.advance() else {
            return Ok(false);
        };
        self.counters
            .adapted_bitrate_bps
            .store(bitrate_bps, Ordering::Relaxed);
        self.scope.event(
            "media.hevc.burst_loss.adapted",
            Level::Warn,
            json!({
                "media.adaptation.phase": phase,
                "media.bitrate.adapted_bps": bitrate_bps,
                "media.rtp.loss_events": loss_events,
            }),
        )?;
        let rate = crate::telemetry::rate(f64::from(bitrate_bps));
        self.notice = Some((
            format!("Lowered HEVC bitrate to {rate} because the network dropped large UDP bursts"),
            "Common on WireGuard/VPN gateways using small default UDP buffers. For full adaptive quality over VPN, increase your VPN gateway's UDP buffer (net.core.rmem_default / wmem_default), or set a lower bitrate in Quality.".into(),
        ));
        self.renegotiate(self.alternate_bank, bitrate_bps, now)?;
        Ok(true)
    }

    fn decode_video(&mut self, unit: &rtp::Unit) -> Result<Vec<Frame>> {
        if let Some(hardware) = self.hardware.as_mut() {
            match hardware.push(&unit.annex_b, unit.timestamp) {
                Ok(frames) => return Ok(frames.into_iter().map(Frame::Gpu).collect()),
                Err(error) => {
                    self.scope.event(
                        "media.hevc.hardware.fallback",
                        Level::Warn,
                        json!({"media.decoder":"libde265","error.message":error.to_string()}),
                    )?;
                    self.hardware = None;
                    self.decoder = native_hevc::Decoder::new().map_err(failed)?;
                    self.need_keyframe = !unit.random_access;
                    if self.need_keyframe {
                        self.request_keyframe()?;
                        return Ok(Vec::new());
                    }
                }
            }
        }
        self.decoder
            .push(&unit.annex_b, unit.timestamp)
            .map_err(failed)?
            .into_iter()
            .map(|frame| {
                let size = Extent::new(frame.width, frame.height)?;
                if frame.rgba.len() != size.bytes() {
                    return Err(failed("decoder returned an invalid RGBA frame"));
                }
                Ok(Frame::Software(Framebuffer {
                    size,
                    rgba: frame.rgba,
                }))
            })
            .collect()
    }

    /// Drops a picture whose size disagrees with the Mac's canvas. While a resolution
    /// change settles, pictures can arrive in the old size or before the new canvas, so
    /// only a persistent mismatch is a fault: first of a hardware decoder, which hands
    /// over to software decoding, and then of the session.
    fn canvas_mismatch(&mut self, size: Extent, hardware: bool, now: Instant) -> Result<()> {
        let decoder = if hardware {
            self.hardware
                .as_ref()
                .map_or("gpu", |decoder| decoder.name())
        } else {
            "libde265"
        };
        let Some(since) = self.mismatch_since else {
            self.mismatch_since = Some(now);
            self.scope.event(
                "media.hevc.canvas.mismatch",
                Level::Warn,
                json!({
                    "media.width":size.width,"media.height":size.height,
                    "media.canvas.width":self.encoded.width,
                    "media.canvas.height":self.encoded.height,
                    "media.decoder":decoder,
                }),
            )?;
            return self.recovery("decoded picture size differs from the Mac's canvas");
        };
        if now.saturating_duration_since(since) < CANVAS_MISMATCH_GRACE {
            return self.recovery("decoded picture size differs from the Mac's canvas");
        }
        let message = format!(
            "decoded picture {}x{} does not match the negotiated {}x{} canvas",
            size.width, size.height, self.encoded.width, self.encoded.height
        );
        if !hardware || self.hardware.is_none() {
            return Err(failed(message));
        }
        self.scope.event(
            "media.hevc.hardware.fallback",
            Level::Warn,
            json!({"media.decoder":"libde265","error.message":message}),
        )?;
        self.hardware = None;
        self.decoder = native_hevc::Decoder::new().map_err(failed)?;
        self.mismatch_since = None;
        self.recovery("hardware pictures did not match the Mac's canvas")
    }

    pub fn poll(&mut self) -> Result<Option<Frame>> {
        let now = Instant::now();
        let stats_interval = if self.decoded == 0 { 3 } else { 60 };
        if self.last_stats.elapsed() >= Duration::from_secs(stats_interval) {
            self.scope.event("media.hevc.status",Level::Info,json!({
                "media.packets.authenticated":self.authenticated,"media.packets.ignored":self.rejected,
                "media.rtp.retransmitted":self.retransmitted,
                "media.rtcp.sr_received":self.rtcp_sr_received,
                "media.rtcp.nacks_sent":self.nacks_sent,"media.rtcp.firs_sent":self.firs_sent,
                "media.nal.packet_types":self.nal_types,"media.frames.decoded":self.decoded,
                "media.pending.groups":self.assembler.pending(),"media.rtp.donl":self.assembler.donl(),"media.keyframe.required":self.need_keyframe,
                "media.selected.ssrc":self.selected,"media.proposal.bank":if self.alternate_bank{123}else{100},
            }))?;
            self.last_stats = now;
        }
        self.channel.tick_scroll(self.backing)?;
        for notice in self.channel.poll()? {
            match notice {
                Notice::Canvas(size) if size != self.encoded => {
                    self.scope.event(
                        "media.hevc.canvas.changed",
                        Level::Info,
                        json!({
                            "media.width":size.width,"media.height":size.height,
                            "media.previous.width":self.encoded.width,
                            "media.previous.height":self.encoded.height,
                        }),
                    )?;
                    self.encoded = size;
                    self.recovery("Mac video canvas changed")?;
                }
                Notice::Canvas(_) => (),
                Notice::Layout { scaled, backing } => {
                    let changed = self.backing != backing;
                    self.scaled = scaled;
                    self.backing = backing;
                    if changed {
                        self.channel.send(&self.configuration)?;
                        self.receiver.reset();
                        self.selected = None;
                        self.highest = 0;
                        self.reception.reset_stream();
                        self.selection_at = now + Duration::from_millis(400);
                        self.candidates.clear();
                        self.counts.clear();
                        self.candidate_bytes = 0;
                        self.assembler.reset();
                        self.recovery("Mac display geometry changed")?;
                        self.scope.event(
                            "media.hevc.geometry.changed",
                            Level::Info,
                            json!({
                                "media.width":backing.width,"media.height":backing.height,
                                "rfb.input.width":scaled.width,"rfb.input.height":scaled.height,
                            }),
                        )?;
                    }
                    self.channel.send(&control::refresh(backing))?;
                }
                Notice::Unsupported(encoding) if self.warned.insert(encoding) => {
                    self.scope.event(
                        "media.control.ignored",
                        Level::Warn,
                        json!({"rfb.control.encoding":encoding}),
                    )?;
                }
                Notice::Unsupported(_) => (),
            }
        }
        self.record_file_audit()?;
        while let Some(packet) = self.early.pop_front() {
            if packet.len() >= 2 && (192..=223).contains(&packet[1]) {
                self.incoming_rtcp(&packet, now);
            } else {
                self.media(&packet, now)?;
            }
        }
        let mut units = self.assembler.ready(now)?;
        let mut buffer = [0; 65_536];
        for _ in 0..1024 {
            if !units.is_empty() {
                break;
            }
            match self.video_socket.recv_from(&mut buffer) {
                Ok((length, peer)) if peer == self.video_peer => {
                    self.counters
                        .received
                        .fetch_add(length as u64, Ordering::Relaxed);
                    if length >= 2 && (192..=223).contains(&buffer[1]) {
                        self.incoming_rtcp(&buffer[..length], now);
                    } else if length >= 2 {
                        self.media(&buffer[..length], now)?;
                    }
                }
                Ok(_) => (),
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => break,
                Err(error) if error.kind() == std::io::ErrorKind::ConnectionReset => break,
                Err(error) => return Err(error.into()),
            }
            units.extend(self.assembler.ready(Instant::now())?);
        }
        if self.audio.as_ref().is_none_or(|audio| !audio.receiving()) {
            for _ in 0..128 {
                match self.control_socket.recv_from(&mut buffer) {
                    Ok((length, peer)) if peer == self.control_peer => {
                        self.counters
                            .received
                            .fetch_add(length as u64, Ordering::Relaxed);
                        if length >= 2 && (192..=223).contains(&buffer[1]) {
                            self.incoming_rtcp(&buffer[..length], now);
                        }
                    }
                    Ok(_) => (),
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => break,
                    Err(error) if error.kind() == std::io::ErrorKind::ConnectionReset => break,
                    Err(error) => return Err(error.into()),
                }
            }
        }
        if self.selected.is_none() && now >= self.selection_at && !self.counts.is_empty() {
            let mut ids: Vec<_> = self.counts.keys().copied().collect();
            ids.sort_unstable();
            let mut cohorts: Vec<Vec<u32>> = Vec::new();
            for id in ids {
                if let Some(cohort) = cohorts.last_mut()
                    && cohort.len() < 4
                    && cohort
                        .last()
                        .is_some_and(|last| last.checked_add(1) == Some(id))
                {
                    cohort.push(id);
                } else {
                    cohorts.push(vec![id]);
                }
            }
            let cohort = cohorts
                .iter()
                .max_by_key(|group| group.iter().map(|id| self.counts[id]).sum::<usize>())
                .expect("nonempty streams");
            let selected = cohort[0];
            self.scope.event(
                "media.hevc.ssrc.selected",
                Level::Info,
                json!({
                    "media.selected.ssrc":selected,"media.stream.cohort":cohort,
                    "media.stream.packet_bytes":self.counts,
                }),
            )?;
            self.selected = Some(selected);
            self.reception.reset_stream();
            let mut candidates: Vec<_> = self
                .candidates
                .drain(..)
                .filter(|packet| packet.ssrc == selected)
                .collect();
            candidates.sort_by_key(|packet| packet.index);
            for packet in candidates {
                self.highest = self.highest.max(packet.index);
                self.reception.record_packet(packet.index);
                self.assembler.push(packet, now)?;
            }
            self.candidate_bytes = 0;
            self.request_keyframe()?;
        }
        if self.last_cursor_keepalive.elapsed() >= Duration::from_secs(1) {
            self.channel.send(&[3, 1, 0, 0, 0, 0, 0, 1, 0, 1])?;
            self.last_cursor_keepalive = now;
        }
        if self.last_feedback.elapsed() >= Duration::from_millis(500) {
            let mut report = rtp::sender_report(self.offers.video_ssrc)?;
            report.extend_from_slice(&rtp::report(
                self.offers.video_ssrc,
                self.selected.map(|ssrc| self.reception.snapshot(ssrc, now)),
            ));
            let protected = self.feedback.protect(&report)?;
            send_udp(
                &self.video_socket,
                self.video_peer,
                &protected,
                &self.counters,
            )?;
            let heartbeat = self
                .heartbeat
                .heartbeat((self.started.elapsed().as_millis() as u32).wrapping_mul(90))?;
            send_udp(
                &self.control_socket,
                self.control_peer,
                &heartbeat,
                &self.counters,
            )?;
            self.last_feedback = now;
        }
        let missing = self.assembler.missing(now);
        if !missing.is_empty() && self.last_nack.elapsed() >= Duration::from_millis(25) {
            if let Some(selected) = self.selected {
                let mut packet = rtp::report(
                    self.offers.video_ssrc,
                    Some(self.reception.peek(selected, now)),
                );
                packet.extend_from_slice(&rtp::nack(self.offers.video_ssrc, selected, &missing));
                let protected = self.feedback.protect(&packet)?;
                send_udp(
                    &self.video_socket,
                    self.video_peer,
                    &protected,
                    &self.counters,
                )?;
                self.nacks_sent = self.nacks_sent.saturating_add(1);
            }
            self.last_nack = now;
        }
        units.extend(self.assembler.ready(Instant::now())?);
        if let Some(loss) = self.assembler.take_loss() {
            self.burst.loss(&loss.reason);
            self.scope.event(
                "media.hevc.rtp.loss",
                Level::Warn,
                json!({"media.rtp.loss":&loss}),
            )?;
            self.recovery(&loss.reason)?;
        }
        for unit in units {
            self.watchdog.expect_picture(now);
            if self.need_keyframe && !unit.random_access {
                continue;
            }
            if unit.random_access {
                self.need_keyframe = false;
            }
            match self.decode_video(&unit) {
                Ok(frames) => {
                    for frame in frames {
                        let size = frame.size();
                        if size != self.encoded {
                            self.canvas_mismatch(size, matches!(&frame, Frame::Gpu(_)), now)?;
                            continue;
                        }
                        self.mismatch_since = None;
                        self.backing = size;
                        self.decoded += 1;
                        self.last_frame = now;
                        self.watchdog.decoded();
                        self.burst.decoded();
                        self.counters
                            .encoding
                            .store(COUNTER_ENCODING, Ordering::Relaxed);
                        self.counters.decoder.store(
                            if matches!(&frame, Frame::Gpu(_)) {
                                self.hardware
                                    .as_ref()
                                    .map_or(0, |decoder| decoder.counter())
                            } else {
                                0
                            },
                            Ordering::Relaxed,
                        );
                        self.pacer.submit(frame);
                    }
                }
                Err(error) => {
                    self.scope.event(
                        "media.hevc.decode.failed",
                        Level::Warn,
                        json!({"error.type":"hevc_decode"}),
                    )?;
                    self.recovery("HEVC decoder requested a new reference picture")?;
                    if self.decoded == 0 && self.started.elapsed() > Duration::from_secs(12) {
                        return Err(failed(format!(
                            "could not decode the Mac's HEVC stream: {error}"
                        )));
                    }
                }
            }
        }
        if self.need_keyframe && self.assembler.pending() == 0 {
            self.send_keyframe_request(Duration::from_millis(1000))?;
        }
        if self.decoded == 0 {
            if self
                .burst
                .next_startup_bitrate(now.saturating_duration_since(self.video_started))
                .is_some()
            {
                self.adapt_for_burst_loss("startup", now)?;
            } else if self.video_started.elapsed() > Duration::from_secs(20)
                || self.started.elapsed() > Duration::from_secs(28)
            {
                return Err(Error::ConnectionLost(
                    if self.authenticated > 0 && self.burst.saw_burst_loss() {
                        BURST_LOSS_MESSAGE.into()
                    } else {
                        "no decodable HEVC video arrived. Check UDP ports 5900/5901, the Mac's High Performance support, and its active desktop.".into()
                    },
                ));
            }
        }
        if self.decoded != 0 {
            match self.watchdog.action(now) {
                VideoAction::Wait => (),
                VideoAction::Recover => {
                    if self.burst.next_recovery_bitrate().is_some() {
                        self.adapt_for_burst_loss("recovery", now)?;
                    } else {
                        self.recovery("HEVC video is arriving without a complete picture")?;
                    }
                }
                VideoAction::Reconnect => {
                    return Err(Error::ConnectionLost(if self.burst.saw_burst_loss() {
                        BURST_LOSS_MESSAGE.into()
                    } else {
                        "HEVC video could not recover a complete picture".into()
                    }));
                }
            }
        }
        Ok(self.pacer.take(Instant::now()))
    }
}
