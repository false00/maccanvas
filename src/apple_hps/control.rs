// Apple High Performance negotiation adapted from iShareScreen, AGPL-3.0-or-later.
use std::{
    collections::VecDeque,
    io::{Cursor, Read, Write},
    net::TcpStream,
    thread,
    time::{Duration, Instant},
};

use aes::cipher::{BlockEncrypt, KeyInit};
use rsa::{
    Pkcs1v15Encrypt, RsaPublicKey, pkcs1::DecodeRsaPublicKey, pkcs8::DecodePublicKey,
    traits::PublicKeyParts,
};
use zeroize::Zeroizing;

use crate::{
    auth::Credentials,
    clipboard::Content,
    error::{Error, Result},
    geometry::Extent,
    input::{Command, ScrollOutput, ScrollPhase, Scroller},
    protocol::{Decoder, ServerInfo},
    telemetry::Metered,
};

use super::{crypto::Records, cursor, file_transfer, offers, pasteboard};

const ENCODINGS: [i32; 13] = [
    1010, 1011, 1002, 6, 16, 1104, 1100, -223, 1101, 1105, 1107, 1109, 1110,
];
const PRECISE_SCROLL: u8 = 0x17;
const MISSION_CONTROL_KEYSYM: u32 = 0x1008_fd02;
const HEVC_MAX_PIXELS: u64 = 16_777_216;
// One Windows wheel line in Mac points (precise) or one-pixel wheel pulses (fallback).
const SCROLL_UNITS_PER_LINE: f64 = 12.0;
// Scroll waits while this many records are queued, so clicks and keys are never stuck behind it.
const SCROLL_QUEUE_LIMIT: usize = 32;

/// Whether the extended ServerInit's command bitmap lists a client message type.
pub(super) fn accepts(name_field: &[u8], message: u8) -> bool {
    name_field.len() >= 22
        && name_field.starts_with(&[0, 0])
        && name_field[6 + usize::from(message / 8)] & (0x80 >> (message % 8)) != 0
}

/// Whether Apple's VendorKeysymEncoding (1107 / 0x453) payload advertises a vendor keysym.
pub(super) fn advertises_vendor_keysym(data: &[u8], wanted: u32) -> bool {
    if data.len() < 4 || u16::from_be_bytes([data[0], data[1]]) != 1 {
        return false;
    }
    let count = usize::from(u16::from_be_bytes([data[2], data[3]]));
    data.get(4..4 + count.saturating_mul(4))
        .is_some_and(|table| {
            table
                .chunks_exact(4)
                .any(|entry| u32::from_be_bytes([entry[0], entry[1], entry[2], entry[3]]) == wanted)
        })
}

/// Apple's precise scroll-wheel event (type 0x17, version 1, kind 11).
pub(super) fn scroll_wheel(scroll: ScrollOutput, backing: Extent) -> [u8; 58] {
    let mut message = [0; 58];
    message[..8].copy_from_slice(&[PRECISE_SCROLL, 0, 0, 54, 0, 1, 0, 11]);
    for (axis, points) in [scroll.horizontal, scroll.vertical].into_iter().enumerate() {
        // Line deltas are a tenth of the point distance, as tested viewers send them.
        let lines = f64::from(points) / 10.0;
        message[8 + 2 * axis..10 + 2 * axis].copy_from_slice(&(lines as i16).to_be_bytes());
        message[14 + 4 * axis..18 + 4 * axis]
            .copy_from_slice(&((lines * 65_536.0) as i32).to_be_bytes());
        message[26 + 4 * axis..30 + 4 * axis].copy_from_slice(&points.to_be_bytes());
    }
    let phase: u32 = match scroll.phase {
        ScrollPhase::None => 0,
        ScrollPhase::Began => 1,
        ScrollPhase::Changed => 2,
        ScrollPhase::Ended => 4,
    };
    message[38..42].copy_from_slice(&phase.to_be_bytes());
    // Continuous: applications read the point distance as a precise, trackpad-like scroll.
    message[50..54].copy_from_slice(&2_u32.to_be_bytes());
    message[54..56].copy_from_slice(&scroll.x.min((backing.width - 1) as u16).to_be_bytes());
    message[56..58].copy_from_slice(&scroll.y.min((backing.height - 1) as u16).to_be_bytes());
    message
}

fn failed(message: &str) -> Error {
    Error::Protocol(format!("Apple HEVC: {message}"))
}
fn word(reader: &mut impl Read) -> Result<u16> {
    let mut bytes = [0; 2];
    reader.read_exact(&mut bytes)?;
    Ok(u16::from_be_bytes(bytes))
}
fn integer(reader: &mut impl Read) -> Result<u32> {
    let mut bytes = [0; 4];
    reader.read_exact(&mut bytes)?;
    Ok(u32::from_be_bytes(bytes))
}
fn read_bytes(reader: &mut impl Read, size: usize, maximum: usize) -> Result<Vec<u8>> {
    if size > maximum {
        return Err(failed("server message exceeds its limit"));
    }
    let mut data = vec![0; size];
    reader.read_exact(&mut data)?;
    Ok(data)
}

pub(super) fn authenticate(
    stream: &mut (impl Read + Write),
    credentials: &Credentials,
) -> Result<Zeroizing<[u8; 16]>> {
    credentials.validate(crate::profiles::AuthMode::MacLogin)?;
    let mut version = [0; 12];
    stream.read_exact(&mut version)?;
    if &version != b"RFB 003.889\n" {
        return Err(failed(
            "this server does not offer Apple's High Performance protocol",
        ));
    }
    stream.write_all(b"RFB 003.889\n")?;
    let mut count = [0];
    stream.read_exact(&mut count)?;
    if count[0] == 0 {
        return Err(failed("the Mac rejected the protocol connection"));
    }
    let methods = read_bytes(stream, usize::from(count[0]), 255)?;
    if !methods.contains(&33) {
        return Err(failed("Apple RSA account authentication is unavailable"));
    }
    stream.write_all(b"\x21\x00\x00\x00\x0a\x01\x00RSA1\x00\x00\x00\x00")?;
    stream.flush()?;
    let length = integer(stream)? as usize;
    let packet = read_bytes(stream, length, 16_384)?;
    if packet.len() < 6 {
        return Err(failed("truncated RSA authentication challenge"));
    }
    let length = u32::from_be_bytes(packet[2..6].try_into().expect("checked RSA header")) as usize;
    let der = packet
        .get(6..6 + length)
        .ok_or_else(|| failed("invalid RSA public-key length"))?;
    let public = match RsaPublicKey::from_public_key_der(der) {
        Ok(public) => public,
        Err(_) => RsaPublicKey::from_pkcs1_der(der)
            .map_err(|_| failed("invalid RSA authentication key"))?,
    };
    if !(2048..=4096).contains(&public.n().bits()) {
        return Err(failed("unsupported RSA authentication key size"));
    }
    let mut key = Zeroizing::new([0; 16]);
    getrandom::fill(&mut *key).map_err(|_| failed("secure authentication randomness failed"))?;
    let mut credential_data = Zeroizing::new([0; 128]);
    getrandom::fill(&mut *credential_data)
        .map_err(|_| failed("secure credential padding failed"))?;
    let username = credentials.username().as_bytes();
    let password = credentials.password().as_bytes();
    credential_data[..username.len()].copy_from_slice(username);
    credential_data[username.len()] = 0;
    credential_data[64..64 + password.len()].copy_from_slice(password);
    credential_data[64 + password.len()] = 0;
    let cipher = aes::Aes128::new((&*key).into());
    for block in credential_data.as_chunks_mut::<16>().0 {
        cipher.encrypt_block(block.into());
    }
    let wrapped = public
        .encrypt(&mut rand::rngs::OsRng, Pkcs1v15Encrypt, &*key)
        .map_err(|_| failed("could not encrypt Apple authentication key"))?;
    let mut response = Zeroizing::new(Vec::new());
    response.extend_from_slice(b"\x01\x00RSA1\x00\x01");
    response.extend_from_slice(&*credential_data);
    response.extend_from_slice(&[0, 1]);
    response.extend_from_slice(&wrapped);
    stream.write_all(&(response.len() as u32).to_be_bytes())?;
    stream.write_all(&response)?;
    stream.flush()?;
    let _padding = integer(stream)?;
    if integer(stream)? != 0 {
        return Err(Error::Authentication(
            "The Mac rejected this account login for HEVC screen sharing".into(),
        ));
    }
    Ok(key)
}

fn viewer_info() -> Vec<u8> {
    let mut data = vec![0x21, 0, 0, 62, 0, 1];
    for value in [2_u32, 6, 1, 0, 15, 3, 0] {
        data.extend_from_slice(&value.to_be_bytes());
    }
    let mut mask = [0; 32];
    mask[0] = 0xb0;
    mask[2] = 0x0c;
    mask[3] = 3;
    mask[4] = 0x90;
    mask[10] = 0x40;
    for message in [
        file_transfer::UPLOAD_REQUEST,
        file_transfer::DRAG,
        file_transfer::COPY,
    ] {
        mask[usize::from(message / 8)] |= 0x80 >> (message % 8);
    }
    data.extend_from_slice(&mask);
    data
}

pub(super) fn set_encodings() -> Vec<u8> {
    let mut data = vec![2, 0, 0, ENCODINGS.len() as u8];
    for encoding in ENCODINGS {
        data.extend_from_slice(&encoding.to_be_bytes());
    }
    data
}

pub(super) fn refresh(_size: Extent) -> Vec<u8> {
    // Cursor metadata is region-independent; full-frame requests disturb UDP video.
    vec![3, 0, 0, 0, 0, 0, 0, 1, 0, 1]
}

pub(super) enum Notice {
    Canvas(Extent),
    Layout { scaled: Extent, backing: Extent },
    Unsupported(i32),
}

pub(super) struct Channel {
    stream: Metered<TcpStream>,
    cipher: Records,
    wire: Vec<u8>,
    output: VecDeque<Vec<u8>>,
    output_offset: usize,
    fallback: Decoder,
    cursor_cache: cursor::Cache,
    cursor: Option<cursor::Update>,
    pasteboard: pasteboard::Incoming,
    clipboard_enabled: bool,
    clipboard_requested: Option<Instant>,
    clipboard: Option<Content>,
    pub(super) files: file_transfer::Transfer,
    file_wire: Vec<u8>,
    file_remaining: usize,
    scroller: Scroller,
    precise_scroll: bool,
    mission_control_keysym: bool,
    buttons: u8,
}

impl Channel {
    pub fn bootstrap(mut stream: Metered<TcpStream>, key: &[u8; 16]) -> Result<(Self, ServerInfo)> {
        stream.write_all(&[0xc1])?;
        stream.flush()?;
        let width = word(&mut stream)?;
        let height = word(&mut stream)?;
        let size = Extent::new(u32::from(width), u32::from(height))?;
        if u64::from(size.width) * u64::from(size.height) > HEVC_MAX_PIXELS {
            return Err(failed("physical display exceeds the HEVC pixel limit"));
        }
        let mut format = [0; 16];
        stream.read_exact(&mut format)?;
        let name_size = integer(&mut stream)? as usize;
        let name_field = read_bytes(&mut stream, name_size, 1_048_576)?;
        let file_capabilities = file_transfer::Capabilities::parse(&name_field);
        let precise_scroll = accepts(&name_field, PRECISE_SCROLL);
        let name = crate::protocol::desktop_name(&name_field, true)?;
        stream.write_all(&viewer_info())?;
        stream.write_all(&[0x12, 0, 0, 1, 0, 1, 0, 1, 0, 0, 0, 1])?;
        stream.flush()?;
        thread::sleep(Duration::from_millis(100));
        stream.write_all(&set_encodings())?;
        stream.flush()?;
        let mut cipher = None;
        for _ in 0..32 {
            let mut first = [0];
            stream.read_exact(&mut first)?;
            match first[0] {
                0x14 => {
                    read_bytes(&mut stream, 7, 7)?;
                }
                0 => {
                    let mut padding = [0];
                    stream.read_exact(&mut padding)?;
                    let count = word(&mut stream)?;
                    if count > 256 {
                        return Err(failed("oversized pre-encryption update"));
                    }
                    for _ in 0..count {
                        let header = read_bytes(&mut stream, 12, 12)?;
                        let encoding = i32::from_be_bytes(
                            header[8..12].try_into().expect("fixed rectangle header"),
                        );
                        match encoding {
                            1103 => {
                                let rekey = Zeroizing::new(read_bytes(&mut stream, 36, 36)?);
                                cipher = Some(Records::new(key, &rekey)?);
                            }
                            1010 | 1011 => {
                                let length = usize::from(word(&mut stream)?);
                                read_bytes(&mut stream, length, 65_535)?;
                            }
                            _ => {
                                return Err(failed("unexpected message before control encryption"));
                            }
                        }
                    }
                    if cipher.is_some() {
                        break;
                    }
                }
                _ => {
                    return Err(failed(
                        "the Mac requires a session choice; use the account logged into its desktop",
                    ));
                }
            }
        }
        let cipher =
            cipher.ok_or_else(|| failed("the Mac did not enable encrypted HEVC control"))?;
        stream.write_all(&[0x12, 0, 0, 2, 0, 1, 0, 0])?;
        stream.flush()?;
        thread::sleep(Duration::from_millis(200));
        stream.inner.set_nonblocking(true)?;
        Ok((
            Self::new(stream, cipher, size, file_capabilities, precise_scroll),
            ServerInfo { size, name },
        ))
    }

    fn new(
        stream: Metered<TcpStream>,
        cipher: Records,
        size: Extent,
        file_capabilities: file_transfer::Capabilities,
        precise_scroll: bool,
    ) -> Self {
        Self {
            stream,
            cipher,
            wire: Vec::new(),
            output: VecDeque::new(),
            output_offset: 0,
            fallback: Decoder::new(size),
            cursor_cache: cursor::Cache::default(),
            cursor: None,
            pasteboard: pasteboard::Incoming::default(),
            clipboard_enabled: false,
            clipboard_requested: None,
            clipboard: None,
            files: file_transfer::Transfer::new(file_capabilities),
            file_wire: Vec::new(),
            file_remaining: 0,
            scroller: if precise_scroll {
                Scroller::precise(SCROLL_UNITS_PER_LINE)
            } else {
                Scroller::pulses(SCROLL_UNITS_PER_LINE)
            },
            precise_scroll,
            mission_control_keysym: false,
            buttons: 0,
        }
    }

    /// Follows the Mac's display size. The fallback decoder only keeps the Mac's zlib streams in
    /// step (its pixels are never shown), so a stale size would end the session on a larger rectangle.
    fn resize_fallback(&mut self, size: Extent) {
        if u64::from(size.width) * u64::from(size.height) <= HEVC_MAX_PIXELS
            && self.fallback.frame.size != size
        {
            self.fallback.frame.resize(size);
        }
    }

    pub fn precise_scroll(&self) -> bool {
        self.precise_scroll
    }

    pub fn take_cursor(&mut self) -> Option<cursor::Update> {
        self.cursor.take()
    }

    pub fn share_clipboard(&mut self, enabled: bool) -> Result<()> {
        if self.clipboard_enabled == enabled {
            return Ok(());
        }
        self.send(&pasteboard::monitor(enabled))?;
        self.clipboard_enabled = enabled;
        self.clipboard_requested = None;
        if !enabled {
            self.clipboard = None;
            self.pasteboard.discard();
        }
        Ok(())
    }

    pub fn request_clipboard(&mut self) -> Result<()> {
        if self.clipboard_enabled
            && !self.pasteboard.in_progress()
            && self
                .clipboard_requested
                .is_none_or(|time| time.elapsed() >= Duration::from_secs(2))
        {
            self.send(&pasteboard::FETCH)?;
            self.clipboard_requested = Some(Instant::now());
        }
        Ok(())
    }

    pub fn take_clipboard(&mut self) -> Option<Content> {
        self.clipboard.take()
    }

    pub fn drop_file(
        &mut self,
        path: &std::path::Path,
        x: u16,
        y: u16,
        backing: Extent,
    ) -> Result<()> {
        if let Some(offer) = self.files.offer(path) {
            self.pointer(x, y, 0, backing)?;
            self.send(&offer)?;
            self.pointer(x, y, 1, backing)?;
            self.pointer(x, y, 0, backing)?;
        }
        Ok(())
    }

    pub fn export_drag(
        &mut self,
        request: crate::drag_out::ExportRequest,
        x: u16,
        y: u16,
        backing: Extent,
    ) -> Result<()> {
        if let Some(packet) = self.files.request_export(request) {
            self.send(&packet)?;
        }
        self.files.pointer(0);
        self.pointer(x, y, 0, backing)
    }

    fn receive_file_packet(&mut self, packet: &[u8]) -> Result<()> {
        for response in self.files.receive(packet) {
            self.send(&response)?;
        }
        Ok(())
    }

    pub fn send_clipboard(&mut self, content: &Content) -> Result<()> {
        if !self.clipboard_enabled {
            return Err(Error::Clipboard(
                "Text clipboard sharing is disabled".into(),
            ));
        }
        let wire = pasteboard::send_content(content)?;
        let records = wire.chunks(60_000);
        if self.output.len() + records.len() > 256 {
            return Err(Error::Clipboard(
                "The Mac clipboard send queue is full".into(),
            ));
        }
        for record in records {
            self.output.push_back(self.cipher.encrypt(record)?);
        }
        self.flush()
    }

    pub fn send(&mut self, data: &[u8]) -> Result<()> {
        if self.output.len() >= 256 {
            return Err(failed("encrypted input queue is full"));
        }
        self.output.push_back(self.cipher.encrypt(data)?);
        self.flush()
    }

    fn flush(&mut self) -> Result<()> {
        while let Some(bytes) = self.output.front() {
            match self.stream.write(&bytes[self.output_offset..]) {
                Ok(0) => {
                    return Err(Error::ConnectionLost(
                        "the encrypted HEVC control connection closed while writing".into(),
                    ));
                }
                Ok(count) => {
                    self.output_offset += count;
                    if self.output_offset == bytes.len() {
                        self.output.pop_front();
                        self.output_offset = 0;
                    }
                }
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => break,
                Err(error) => return Err(error.into()),
            }
        }
        Ok(())
    }

    fn pointer(&mut self, x: u16, y: u16, buttons: u8, backing: Extent) -> Result<()> {
        let mask = (buttons & !6) | ((buttons & 2) << 1) | ((buttons & 4) >> 1);
        let data = self.cipher.pointer(
            x.min((backing.width - 1) as u16),
            y.min((backing.height - 1) as u16),
            mask,
        );
        self.send(&data)
    }

    pub fn input(&mut self, command: Command, _scaled: Extent, backing: Extent) -> Result<()> {
        if let Command::Wheel(scroll) = command {
            self.scroller.push(scroll, Instant::now());
            return self.tick_scroll(backing);
        }
        if let Command::Scroll {
            x,
            y,
            buttons,
            steps,
        } = command
        {
            for buttons in steps.buttons(buttons) {
                self.pointer(x, y, buttons, backing)?;
            }
            return Ok(());
        }
        if let Command::Pointer { x, y, buttons } = command {
            if buttons != self.buttons {
                self.buttons = buttons;
                // A click ends an open scroll gesture first, as the Mac's own trackpad does.
                if let Some(end) = self.scroller.interrupt() {
                    self.send_scroll(end, backing)?;
                }
            }
            self.files.pointer(buttons);
            return self.pointer(x, y, buttons, backing);
        }
        if matches!(command, Command::MissionControl) {
            if let Some(end) = self.scroller.interrupt() {
                self.send_scroll(end, backing)?;
            }
            if self.mission_control_keysym {
                let data = self.cipher.vendor_keysym(MISSION_CONTROL_KEYSYM);
                return self.send(&data);
            }
            // Apple's record layer carries one RFB message per encrypted record.
            for (keysym, down) in crate::input::MISSION_CONTROL_KEYS {
                let mut data = Zeroizing::new(Vec::new());
                Command::Key { keysym, down }.write(&mut *data)?;
                self.send(&data)?;
            }
            return Ok(());
        }
        let mut data = Zeroizing::new(Vec::new());
        command.write(&mut *data)?;
        self.send(&data)
    }

    pub fn tick_scroll(&mut self, backing: Extent) -> Result<()> {
        let now = Instant::now();
        while self.output.len() < SCROLL_QUEUE_LIMIT
            && let Some(scroll) = self.scroller.tick(now)
        {
            self.send_scroll(scroll, backing)?;
        }
        Ok(())
    }

    fn send_scroll(&mut self, scroll: ScrollOutput, backing: Extent) -> Result<()> {
        if self.precise_scroll {
            return self.send(&scroll_wheel(scroll, backing));
        }
        for buttons in scroll.steps()?.buttons(scroll.buttons) {
            self.pointer(scroll.x, scroll.y, buttons, backing)?;
        }
        Ok(())
    }

    pub fn poll(&mut self) -> Result<Vec<Notice>> {
        self.flush()?;
        let mut notices = Vec::new();
        let mut buffer = [0; 16_384];
        for _ in 0..16 {
            match self.stream.read(&mut buffer) {
                Ok(0) => {
                    return Err(Error::ConnectionLost(
                        "the Mac closed encrypted HEVC control".into(),
                    ));
                }
                Ok(count) => self.wire.extend_from_slice(&buffer[..count]),
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => break,
                Err(error) => return Err(error.into()),
            }
            self.decode(&mut notices)?;
            if self.wire.len() > 131_072 {
                return Err(failed("control buffering exceeded its limit"));
            }
        }
        self.decode(&mut notices)?;
        for packet in self.files.tick(self.output.len() < 4) {
            self.send(&packet)?;
        }
        Ok(notices)
    }

    fn decode(&mut self, notices: &mut Vec<Notice>) -> Result<()> {
        let mut consumed = 0;
        while self.wire.len() - consumed >= 2 {
            let length = usize::from(u16::from_be_bytes([
                self.wire[consumed],
                self.wire[consumed + 1],
            ]));
            if length < 32 || !length.is_multiple_of(16) {
                return Err(failed("invalid encrypted control framing"));
            }
            if self.wire.len() - consumed < length + 2 {
                break;
            }
            let body = self
                .cipher
                .decrypt(&self.wire[consumed + 2..consumed + 2 + length])?;
            consumed += length + 2;
            self.message(&body, notices)?;
        }
        if consumed != 0 {
            self.wire.drain(..consumed);
        }
        Ok(())
    }

    fn message(&mut self, mut body: &[u8], notices: &mut Vec<Notice>) -> Result<()> {
        if self.file_remaining != 0 {
            let count = self.file_remaining.min(body.len());
            self.file_wire.extend_from_slice(&body[..count]);
            self.file_remaining -= count;
            body = &body[count..];
            if self.file_remaining != 0 {
                return Ok(());
            }
            let packet = std::mem::take(&mut self.file_wire);
            self.receive_file_packet(&packet)?;
        }
        while !self.pasteboard.in_progress()
            && let Some(length) = file_transfer::packet_size(body)
        {
            if let Some((packet, remainder)) = body.split_at_checked(length) {
                self.receive_file_packet(packet)?;
                body = remainder;
            } else {
                self.file_wire.extend_from_slice(body);
                self.file_remaining = length - body.len();
                return Ok(());
            }
        }
        if body.is_empty() {
            return Ok(());
        }
        if self.pasteboard.in_progress() || body.first() == Some(&pasteboard::SEND) {
            if let Some(content) = self.pasteboard.push(body, self.clipboard_enabled) {
                self.clipboard = Some(content);
            }
            if !self.pasteboard.in_progress() {
                self.clipboard_requested = None;
            }
            return Ok(());
        }
        let Some(&kind) = body.first() else {
            return Err(failed("empty authenticated control message"));
        };
        match kind {
            0 => {
                let mut reader = Cursor::new(body);
                let _ = word(&mut reader)?;
                let count = word(&mut reader)?;
                if count > 4096 {
                    return Err(failed("too many control rectangles"));
                }
                for _ in 0..count {
                    let header = read_bytes(&mut reader, 12, 12)?;
                    let encoding = i32::from_be_bytes(
                        header[8..12].try_into().expect("fixed rectangle header"),
                    );
                    match encoding {
                        1103 => {
                            if !self.output.is_empty() {
                                return Err(failed("control rekey interrupted pending input"));
                            }
                            let rekey = Zeroizing::new(read_bytes(&mut reader, 36, 36)?);
                            self.cipher.rekey(&rekey)?;
                        }
                        1010 | 1011 | 1002 | 1107 | 1109 | 1110 | 1105 => {
                            let length = usize::from(word(&mut reader)?);
                            let data = Zeroizing::new(read_bytes(&mut reader, length, 65_535)?);
                            if encoding == 1105 && data.len() >= 10 {
                                let scaled = Extent::new(
                                    u32::from(u16::from_be_bytes([data[2], data[3]])),
                                    u32::from(u16::from_be_bytes([data[4], data[5]])),
                                )?;
                                let backing = Extent::new(
                                    u32::from(u16::from_be_bytes([data[6], data[7]])),
                                    u32::from(u16::from_be_bytes([data[8], data[9]])),
                                )?;
                                self.resize_fallback(backing);
                                notices.push(Notice::Layout { scaled, backing });
                            } else if encoding == 1107 {
                                if advertises_vendor_keysym(&data, MISSION_CONTROL_KEYSYM) {
                                    self.mission_control_keysym = true;
                                }
                            } else if let Some(size) = offers::canvas(&data)? {
                                notices.push(Notice::Canvas(size));
                            }
                        }
                        1104 => {
                            let id = integer(&mut reader)?;
                            let size = integer(&mut reader)? as usize;
                            let pixels = read_bytes(&mut reader, size, 1_048_576)?;
                            let rectangle = [0, 2, 4, 6].map(|offset| {
                                u16::from_be_bytes([header[offset], header[offset + 1]])
                            });
                            if let Some(cursor) =
                                self.cursor_cache.receive(id, rectangle, &pixels)?
                            {
                                self.cursor = Some(cursor);
                            }
                            self.send(&[3, 1, 0, 0, 0, 0, 0, 1, 0, 1])?;
                        }
                        -223 => {
                            let size = Extent::new(
                                u32::from(u16::from_be_bytes([header[4], header[5]])),
                                u32::from(u16::from_be_bytes([header[6], header[7]])),
                            )?;
                            self.resize_fallback(size);
                            notices.push(Notice::Layout {
                                scaled: size,
                                backing: size,
                            });
                        }
                        6 | 16 => {
                            let length = integer(&mut reader)? as usize;
                            let compressed = read_bytes(&mut reader, length, 16 * 1024 * 1024)?;
                            let mut message = vec![0, 0, 0, 1];
                            message.extend_from_slice(&header);
                            message.extend_from_slice(&(length as u32).to_be_bytes());
                            message.extend_from_slice(&compressed);
                            self.fallback.read_message(&mut Cursor::new(message))?;
                        }
                        unknown => {
                            notices.push(Notice::Unsupported(unknown));
                            break;
                        }
                    }
                }
            }
            0x14 if body.get(6..8) == Some(&[0, 2]) => self.request_clipboard()?,
            1 | 2 | 3 | 0x14 => (),
            _ => notices.push(Notice::Unsupported(i32::from(kind))),
        }
        Ok(())
    }
}

pub(super) fn wait_canvas(
    channel: &mut Channel,
    configuration: &[u8],
    mut punch: impl FnMut() -> Result<()>,
) -> Result<(Extent, Option<(Extent, Extent)>)> {
    channel.send(&set_encodings())?;
    channel.send(configuration)?;
    let deadline = Instant::now() + Duration::from_secs(12);
    let mut layout = None;
    let mut last_offer = Instant::now();
    while Instant::now() < deadline {
        punch()?;
        for notice in channel.poll()? {
            match notice {
                Notice::Canvas(size) => return Ok((size, layout)),
                Notice::Layout { scaled, backing } => layout = Some((scaled, backing)),
                Notice::Unsupported(_) => (),
            }
        }
        if last_offer.elapsed() > Duration::from_secs(2) {
            channel.send(configuration)?;
            last_offer = Instant::now();
        }
        thread::sleep(Duration::from_millis(10));
    }
    Err(Error::ConnectionLost(
        "the Mac did not accept HEVC streaming; this requires a compatible Mac with an active desktop"
            .into(),
    ))
}

#[cfg(test)]
mod tests {
    use std::net::TcpListener;

    use flate2::{Compression, write::ZlibEncoder};

    use super::*;

    fn update(rectangles: &[([u16; 4], i32, &[u8])]) -> Vec<u8> {
        let mut body = vec![0, 0];
        body.extend_from_slice(&(rectangles.len() as u16).to_be_bytes());
        for ([x, y, width, height], encoding, data) in rectangles {
            for value in [x, y, width, height] {
                body.extend_from_slice(&value.to_be_bytes());
            }
            body.extend_from_slice(&encoding.to_be_bytes());
            body.extend_from_slice(data);
        }
        body
    }

    #[test]
    fn fallback_rectangles_follow_the_macs_display_size() {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let stream = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let mut channel = Channel::new(
            Metered {
                inner: stream,
                counters: crate::telemetry::Counters::new(),
            },
            Records::new(&[0; 16], &[0; 36]).unwrap(),
            Extent::new(32, 24).unwrap(),
            file_transfer::Capabilities::default(),
            false,
        );
        // Like the Mac, keep one zlib stream across rectangles.
        let mut zlib = ZlibEncoder::new(Vec::new(), Compression::fast());
        let mut rectangle = |width: u16, height: u16| {
            zlib.write_all(&vec![7; usize::from(width) * usize::from(height) * 4])
                .unwrap();
            zlib.flush().unwrap();
            let compressed = std::mem::take(zlib.get_mut());
            let mut data = (compressed.len() as u32).to_be_bytes().to_vec();
            data.extend_from_slice(&compressed);
            data
        };
        let mut notices = Vec::new();

        let mut layout = vec![0; 20];
        layout[..10].copy_from_slice(&[0, 1, 0, 32, 0, 24, 0, 64, 0, 48]);
        let mut message = 20_u16.to_be_bytes().to_vec();
        message.extend_from_slice(&layout);
        channel
            .message(&update(&[([0; 4], 1105, &message)]), &mut notices)
            .unwrap();
        let wide = rectangle(64, 48);
        channel
            .message(&update(&[([0, 0, 64, 48], 6, &wide)]), &mut notices)
            .unwrap();

        channel
            .message(&update(&[([0, 0, 80, 60], -223, &[])]), &mut notices)
            .unwrap();
        let wider = rectangle(80, 60);
        channel
            .message(&update(&[([0, 0, 80, 60], 6, &wider)]), &mut notices)
            .unwrap();
        assert_eq!(channel.fallback.frame.size, Extent::new(80, 60).unwrap());
        assert_eq!(notices.len(), 2);
    }

    #[test]
    fn mission_control_uses_advertised_vendor_keysym_and_falls_back_to_control_up_records() {
        use aes::cipher::BlockDecrypt;

        assert!(!advertises_vendor_keysym(&[], MISSION_CONTROL_KEYSYM));
        assert!(!advertises_vendor_keysym(
            &[0, 2, 0, 1, 0x10, 0x08, 0xfd, 0x02],
            MISSION_CONTROL_KEYSYM
        ));
        assert!(!advertises_vendor_keysym(
            &[0, 1, 0, 2, 0x10, 0x08, 0xfd, 0x02],
            MISSION_CONTROL_KEYSYM
        ));

        let mut rekey = [0u8; 36];
        rekey[3] = 1;
        rekey[4..20].fill(21);
        rekey[20..36].fill(31);
        let aes = aes::Aes128::new((&[0; 16]).into());
        for block in rekey[4..].as_chunks_mut::<16>().0 {
            aes.encrypt_block(block.into());
        }

        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let client_stream = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let (mut peer, _) = listener.accept().unwrap();
        peer.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
        let mut peer_cipher = Records::new(&[0; 16], &rekey).unwrap();
        let mut channel = Channel::new(
            Metered {
                inner: client_stream,
                counters: crate::telemetry::Counters::new(),
            },
            Records::new(&[0; 16], &rekey).unwrap(),
            Extent::new(64, 48).unwrap(),
            file_transfer::Capabilities::default(),
            false,
        );
        let backing = Extent::new(64, 48).unwrap();
        let read_next = |stream: &mut TcpStream, cipher: &mut Records| {
            let mut length = [0; 2];
            stream.read_exact(&mut length).unwrap();
            let mut ciphertext = vec![0; usize::from(u16::from_be_bytes(length))];
            stream.read_exact(&mut ciphertext).unwrap();
            cipher.decrypt(&ciphertext).unwrap().to_vec()
        };

        // Before VendorKeysymEncoding (1107), fallback sends four individual RFB KeyEvent records.
        channel
            .input(Command::MissionControl, backing, backing)
            .unwrap();
        let mut fallback = Vec::new();
        for _ in 0..4 {
            fallback.push(read_next(&mut peer, &mut peer_cipher));
        }
        assert_eq!(
            fallback,
            vec![
                vec![4, 1, 0, 0, 0, 0, 0xff, 0xe3],
                vec![4, 1, 0, 0, 0, 0, 0xff, 0x52],
                vec![4, 0, 0, 0, 0, 0, 0xff, 0x52],
                vec![4, 0, 0, 0, 0, 0, 0xff, 0xe3],
            ]
        );

        // Once 1107 advertises 0x1008fd02, Mission Control uses Apple's 0x10 vendor keysym event.
        let mut vendor = Vec::new();
        vendor.extend_from_slice(&20_u16.to_be_bytes());
        vendor.extend_from_slice(&1_u16.to_be_bytes());
        vendor.extend_from_slice(&4_u16.to_be_bytes());
        for keysym in [0x1008_fd00_u32, 0x1008_fd01, 0x1008_fd02, 0x1008_fd03] {
            vendor.extend_from_slice(&keysym.to_be_bytes());
        }
        let mut notices = Vec::new();
        channel
            .message(&update(&[([0; 4], 1107, &vendor)]), &mut notices)
            .unwrap();
        channel
            .input(Command::MissionControl, backing, backing)
            .unwrap();
        let message = read_next(&mut peer, &mut peer_cipher);
        assert_eq!(message.len(), 18);
        assert_eq!(&message[..2], &[0x10, 0]);
        let mut block: [u8; 16] = message[2..].try_into().unwrap();
        aes::Aes128::new((&[21; 16]).into()).decrypt_block((&mut block).into());
        assert_eq!(block[0], 0xff);
        assert_eq!(block[1], 1);
        assert_eq!(
            u32::from_be_bytes([block[2], block[3], block[4], block[5]]),
            MISSION_CONTROL_KEYSYM
        );
    }
}
