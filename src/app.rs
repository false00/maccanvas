mod files_ui;

use std::{
    cell::RefCell,
    collections::HashMap,
    path::PathBuf,
    rc::Rc,
    sync::atomic::{AtomicBool, Ordering},
    sync::{Arc, Mutex, mpsc},
    time::{Duration, Instant},
};

use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use serde_json::json;
use slint::{
    ComponentHandle, ModelRc, Rgba8Pixel, SharedPixelBuffer, SharedString, VecModel,
    language::{PointerEventButton, PointerEventKind},
    winit_030::{
        EventResult, WinitWindowAccessor,
        winit::{dpi::PhysicalPosition, event::WindowEvent},
    },
};
use uuid::Uuid;

use maccanvas::{
    audit::{Level, Scope},
    auth::Credentials,
    clipboard::{Content, native},
    credentials::{AuditedVault, CredentialSource, CredentialStore},
    drag_out::{self, NativeDrag},
    error::{Error, Result},
    framebuffer::Framebuffer,
    geometry::{Extent, Viewport},
    input::{self, Command},
    profiles::{self, AuthMode, Profile, Settings},
    render::{Job, Renderer},
    session::{Event, Frames, Request, Session},
    streaming::{
        DecoderGpu, Encoding, StreamSettings, encoding_name, parse_hevc_bitrate_mbps, raw_estimate,
    },
    telemetry::{self, Monitor},
    theme,
    updates::{self, Updater},
};

use crate::{App, CodecGuide, Machine, TrafficBar};

struct Reconnect {
    profile: Profile,
    credentials: CredentialSource,
    retry_at: Instant,
}

fn reconnect_delay(attempt: u32) -> Duration {
    Duration::from_secs((1_u64 << attempt.saturating_sub(1).min(5)).min(30))
}

struct State {
    settings: Settings,
    path: PathBuf,
    restart_data_directory: Option<PathBuf>,
    selected: Option<usize>,
    session: Option<Session>,
    connection_profile: Option<Profile>,
    connection_credentials: Option<CredentialSource>,
    reconnect: Option<Reconnect>,
    reconnect_attempt: u32,
    files: files_ui::Files,
    retired: Vec<Session>,
    audit: Scope,
    audit_reported: bool,
    audio_install: Option<mpsc::Receiver<Result<PathBuf>>>,
    settings_persist_at: Option<Instant>,
    audio_restart: bool,
    network_logged: Instant,
    clipboard: native::Watcher,
    pending_clipboard: Option<(u32, Content)>,
    clipboard_copy_until: Option<(Instant, u32)>,
    generation: u64,
    frames: Frames,
    frame: Option<Arc<Framebuffer>>,
    gpu_frame: Option<Arc<maccanvas::render::gpu::nvdec::Frame>>,
    gpu_renderer: bool,
    source_size: Option<Extent>,
    viewport: Option<Viewport>,
    renderer: Renderer,
    ticket: u64,
    layout: (f32, f32, f32),
    buttons: u8,
    remote_drag_name: Option<String>,
    pointer: (u16, u16),
    pending_pointer: Option<(u16, u16)>,
    scroll_scale: input::ScrollScale,
    keys: HashMap<String, u32>,
    modifiers: [bool; 4],
    mission_control_shortcut: input::MissionControlShortcut,
    monitor: Monitor,
    frame_number: u64,
    last_displayed_frame: u64,
    theme_checked: Instant,
    updater: Updater,
    pointer_clip: Option<windows::Win32::Foundation::RECT>,
}

impl State {
    fn persist(&self) -> Result<()> {
        self.audit.critical(
            "configuration.save.requested",
            Level::Info,
            json!({"configuration.file.path":self.path}),
        )?;
        if let Err(error) = self.settings.save(&self.path) {
            self.audit.critical(
                "configuration.save.failed",
                Level::Error,
                maccanvas::audit::error_attributes(&error),
            )?;
            return Err(error);
        }
        self.audit.event("configuration.saved", Level::Info, json!({
            "profile.count":self.settings.profiles.len(), "ui.sidebar_open":self.settings.sidebar_open,
            "ui.show_fps":self.settings.show_fps, "input.ctrl_as_command":self.settings.ctrl_as_command,
            "input.windows_word_editing":self.settings.windows_word_editing,
            "input.confine_pointer":self.settings.confine_pointer,
            "ui.fit_smaller_desktops":self.settings.fit_smaller_desktops,
            "input.scroll_speed_percent":self.settings.scroll_speed_percent,
            "input.reverse_scroll":self.settings.reverse_scroll,
            "rfb.streaming":self.settings.streaming,
            "audio.playback":self.settings.audio,
        }))
    }

    fn send(&self, command: Command) -> Result<()> {
        self.session
            .as_ref()
            .ok_or_else(|| Error::Protocol("No active connection".into()))?
            .send(command)
    }

    fn flush_pointer(&mut self) -> Result<()> {
        if let Some((x, y)) = self.pending_pointer.take() {
            self.pointer = (x, y);
            self.send(Command::Pointer {
                x,
                y,
                buttons: self.buttons,
            })?;
        }
        Ok(())
    }

    fn release(&mut self) -> Result<()> {
        self.mission_control_shortcut.reset();
        self.release_remote()
    }

    fn release_remote(&mut self) -> Result<()> {
        self.pending_pointer = None;
        self.remote_drag_name = None;
        let keys: Vec<_> = self.keys.drain().map(|(_, value)| value).collect();
        let modifiers = std::mem::take(&mut self.modifiers);
        let buttons = std::mem::take(&mut self.buttons);
        if self.session.as_ref().is_none_or(Session::is_closed) {
            return Ok(());
        }
        for keysym in keys {
            self.send(Command::Key {
                keysym,
                down: false,
            })?;
        }
        for (pressed, keysym) in
            modifiers
                .into_iter()
                .zip([input::SHIFT, input::CONTROL, input::OPTION, input::COMMAND])
        {
            if pressed {
                self.send(Command::Key {
                    keysym,
                    down: false,
                })?;
            }
        }
        if buttons != 0 {
            self.send(Command::Pointer {
                x: self.pointer.0,
                y: self.pointer.1,
                buttons: 0,
            })?;
        }
        Ok(())
    }
}

fn notify(app: &App, error: impl std::fmt::Display) {
    app.set_error_text(error.to_string().into());
}

fn model(app: &App, state: &State) {
    let last = state
        .settings
        .last_profile_index()
        .and_then(|index| state.settings.profiles.get(index));
    app.set_last_connection_name(
        last.map_or_else(SharedString::default, |profile| profile.name.clone().into()),
    );
    app.set_last_connection_detail(last.map_or_else(SharedString::default, |profile| {
        format!("{}:{}", profile.host, profile.port).into()
    }));
    app.set_last_connection_saved(last.is_some_and(|profile| profile.has_saved_credentials));
    let indices = filtered_indices(app, state);
    let rows: Vec<_> = state
        .settings
        .profiles
        .iter()
        .enumerate()
        .filter(|(index, _)| indices.contains(index))
        .map(|(_, profile)| Machine {
            name: profile.name.clone().into(),
            detail: format!("{}:{}", profile.host, profile.port).into(),
            saved: profile.has_saved_credentials,
        })
        .collect();
    app.set_machines(ModelRc::from(Rc::new(VecModel::from(rows))));
    app.set_selected(
        state
            .selected
            .and_then(|selected| indices.iter().position(|&index| index == selected))
            .map_or(-1, |index| index as i32),
    );
}

fn filtered_indices(app: &App, state: &State) -> Vec<usize> {
    let query = app.get_machine_filter().trim().to_lowercase();
    state
        .settings
        .profiles
        .iter()
        .enumerate()
        .filter(|(_, profile)| {
            profile.name.to_lowercase().contains(&query)
                || profile.host.to_lowercase().contains(&query)
        })
        .map(|(index, _)| index)
        .collect()
}

fn row_index(app: &App, state: &State, index: i32) -> Result<usize> {
    usize::try_from(index)
        .ok()
        .and_then(|index| filtered_indices(app, state).get(index).copied())
        .ok_or_else(|| Error::Configuration("The selected Mac is no longer in this list".into()))
}

fn profile_from_form(app: &App, state: &State) -> Result<Profile> {
    let host = app.get_host().trim().to_owned();
    let name = app.get_machine_name().trim().to_owned();
    let port = app
        .get_port()
        .parse::<u16>()
        .map_err(|_| Error::Configuration("Port must be between 1 and 65535".into()))?;
    let authentication = match app.get_auth_mode() {
        0 => AuthMode::MacLogin,
        1 => AuthMode::VncPassword,
        _ => {
            return Err(Error::Configuration(
                "Choose a supported login method".into(),
            ));
        }
    };
    let previous = state
        .selected
        .and_then(|index| state.settings.profiles.get(index));
    if let Some(previous) = previous
        && previous.has_saved_credentials
        && (previous.host != host
            || previous.port != port
            || previous.authentication != authentication)
    {
        return Err(Error::Configuration(
                "This saved login is tied to the original address and login method. Create a new machine rather than sending it to a different endpoint.".into()
            ));
    }
    let profile = Profile {
        id: previous.map_or_else(Uuid::new_v4, |profile| profile.id),
        name: if name.is_empty() { host.clone() } else { name },
        host,
        port,
        authentication,
        has_saved_credentials: previous.is_some_and(|profile| profile.has_saved_credentials),
    };
    profile.validate()?;
    Ok(profile)
}

fn select(app: &App, state: &Rc<RefCell<State>>, index: Option<usize>) -> Result<()> {
    let profile = {
        let mut state = state.borrow_mut();
        state.selected = index;
        index
            .map(|index| {
                state.settings.profiles.get(index).cloned().ok_or_else(|| {
                    Error::Configuration("The selected machine no longer exists".into())
                })
            })
            .transpose()?
    };
    if let Some(profile) = profile {
        app.set_machine_name(profile.name.into());
        app.set_host(profile.host.into());
        app.set_port(profile.port.to_string().into());
        app.set_auth_mode(if profile.authentication == AuthMode::MacLogin {
            0
        } else {
            1
        });
        app.set_has_saved(profile.has_saved_credentials);
        app.set_use_saved(profile.has_saved_credentials);
    } else {
        app.set_machine_name("".into());
        app.set_host("".into());
        app.set_port("5900".into());
        app.set_auth_mode(0);
        app.set_has_saved(false);
        app.set_use_saved(false);
    }
    app.set_username("".into());
    app.set_password("".into());
    app.set_remember_password(false);
    app.set_editor_open(true);
    app.set_sidebar_open(true);
    app.set_confirm_delete(false);
    app.set_error_text("".into());
    model(app, &state.borrow());
    Ok(())
}

fn quick_connect(app: &App, state: &Rc<RefCell<State>>, index: usize) -> Result<()> {
    select(app, state, Some(index))?;
    if app.get_has_saved() {
        app.invoke_connect_requested();
    } else {
        app.set_status(
            format!(
                "Enter your login for {} in the sidebar.",
                app.get_machine_name()
            )
            .into(),
        );
    }
    Ok(())
}

fn preferences(app: &App, state: &Rc<RefCell<State>>) -> Result<()> {
    let mut state = state.borrow_mut();
    state.settings.ctrl_as_command = app.get_ctrl_as_command();
    state.settings.windows_word_editing = app.get_word_editing();
    state.settings.confine_pointer = app.get_confine_pointer();
    state.settings.fit_smaller_desktops = app.get_fit_smaller_desktops();
    state.settings.reverse_scroll = app.get_reverse_scroll();
    state.settings.sidebar_open = app.get_sidebar_open();
    state.settings.show_fps = app.get_show_fps();
    state.persist()
}

fn open_mission_control(app: &App, state: &mut State) -> Result<()> {
    state.flush_pointer()?;
    state.release()?;
    state.send(Command::MissionControl)?;
    app.invoke_focus_canvas();
    Ok(())
}

fn over_fullscreen_reveal_area(window: &slint::Window, position: PhysicalPosition<f64>) -> bool {
    let scale = f64::from(window.scale_factor());
    let center = f64::from(window.size().width) / 2.0;
    (0.0..24.0 * scale).contains(&position.y) && (position.x - center).abs() <= 100.0 * scale
}

fn refresh_layout(app: &App, state: &Rc<RefCell<State>>) -> Result<()> {
    let width = app.get_canvas_width();
    let height = app.get_canvas_height();
    let dpi = app.window().scale_factor();
    if width <= 0.0 || height <= 0.0 {
        return Ok(());
    }
    let viewport = {
        let mut state = state.borrow_mut();
        let Some(size) = state.source_size else {
            return Ok(());
        };
        let viewport = Viewport::fit_to(
            size,
            width,
            height,
            dpi,
            state.settings.fit_smaller_desktops,
        )?;
        state.layout = (width, height, dpi);
        state.viewport = Some(viewport);
        state.ticket += 1;
        if let Some(frame) = state.frame.clone() {
            if state.gpu_renderer {
                let mut pixels =
                    SharedPixelBuffer::<Rgba8Pixel>::new(frame.size.width, frame.size.height);
                pixels.make_mut_bytes().copy_from_slice(&frame.rgba);
                app.set_frame_image(slint::Image::from_rgba8(pixels));
            } else {
                state.renderer.request(Job {
                    frame,
                    viewport,
                    generation: state.generation,
                    ticket: state.ticket,
                    frame_number: state.frame_number,
                })?;
            }
        }
        viewport
    };
    app.set_draw_left(viewport.left);
    app.set_draw_top(viewport.top);
    app.set_draw_width(viewport.width);
    app.set_draw_height(viewport.height);
    let (summary, details) = describe_view(viewport, state.borrow().gpu_renderer);
    app.set_desktop_description(summary.into());
    app.set_desktop_details(details.into());
    Ok(())
}

/// The Mac's screen size and how large it appears in this window, in plain words.
fn describe_view(viewport: Viewport, gpu: bool) -> (String, String) {
    let (source, shown) = (viewport.source, viewport.pixels);
    let percent =
        (u64::from(shown.width) * 100 + u64::from(source.width) / 2) / u64::from(source.width);
    let size = format!("{} × {}", source.width, source.height);
    let scaled = format!("{} × {}", shown.width, shown.height);
    let by = if gpu {
        "by your graphics card"
    } else {
        "with sharp Lanczos scaling on the processor"
    };
    if shown == source {
        (
            format!("Mac screen {size}, actual size"),
            format!("The Mac's screen is {size} pixels, shown pixel for pixel."),
        )
    } else if shown.width < source.width {
        let percent = percent.clamp(1, 99);
        (
            format!("Mac screen {size}, scaled to {percent}%"),
            format!(
                "The Mac's screen is {size} pixels, scaled down to {scaled} ({percent}%) {by} to fit this window."
            ),
        )
    } else {
        let percent = percent.max(101);
        (
            format!("Mac screen {size}, enlarged to {percent}%"),
            format!(
                "The Mac's screen is {size} pixels, enlarged to {scaled} ({percent}%) {by} to fill this window."
            ),
        )
    }
}

/// How the picture arrives, in plain words, or `None` to keep the current wording: CopyRect only
/// moves pixels the Mac already sent, so naming it would just flicker while you scroll.
fn describe_stream(
    encoding: i32,
    decoder: i32,
    adapter: &str,
    adapted_bitrate_bps: u32,
    settings: StreamSettings,
) -> Option<(String, String)> {
    let fps = settings.max_fps.min(settings.encoding.fps_ceiling());
    Some(match encoding {
        maccanvas::apple_hps::COUNTER_ENCODING => {
            let video = "High Performance mode streams the Mac's screen as HEVC (H.265) video.";
            let gpu = if adapter.is_empty() {
                "your graphics card"
            } else {
                adapter
            };
            let choice = match settings.decoder_gpu {
                DecoderGpu::Auto => "the GPU Windows chooses for MacCanvas",
                DecoderGpu::Integrated => "your integrated GPU, as chosen in Quality",
                DecoderGpu::Dedicated => "your dedicated GPU, as chosen in Quality",
            };
            let (rate_tag, rate_note) = if adapted_bitrate_bps != 0 {
                let rate = telemetry::rate(f64::from(adapted_bitrate_bps));
                (
                    format!(" ({rate})"),
                    format!(
                        " Bitrate was automatically lowered to {rate} because the network dropped large UDP bursts (common over WireGuard/VPN gateways with small UDP buffers)."
                    ),
                )
            } else {
                (String::new(), String::new())
            };
            match decoder {
                1 | 2 => (
                    format!("HEVC video up to {fps} FPS{rate_tag}, decoded by {gpu}"),
                    format!(
                        "{video} It is decoded by {gpu}, {choice}, {}.{rate_note}",
                        if decoder == 1 {
                            "with NVIDIA NVDEC"
                        } else {
                            "through Direct3D 11"
                        }
                    ),
                ),
                _ => (
                    format!("HEVC video up to {fps} FPS{rate_tag}, decoded in software"),
                    format!(
                        "{video} It is decoded in software on the processor, because no GPU decoder is available for it.{rate_note}"
                    ),
                ),
            }
        }
        1 => return None,
        0 => (
            format!("Standard VNC, uncompressed, up to {fps} updates/s"),
            "Standard VNC sends only the parts of the Mac's screen that change, without compression."
                .into(),
        ),
        2 | 4 | 5 | 6 | 7 | 16 => {
            let name = encoding_name(encoding);
            (
                format!("Standard VNC, {name} compression, up to {fps} updates/s"),
                format!(
                    "Standard VNC sends only the parts of the Mac's screen that change, compressed with {name}."
                ),
            )
        }
        _ => ("Waiting for the first picture".into(), String::new()),
    })
}

/// The streaming settings in plain words, for the status line and its tooltip.
fn settings_text(settings: StreamSettings) -> String {
    let fps = settings.max_fps.min(settings.encoding.fps_ceiling());
    if settings.encoding.is_hevc() {
        let bitrate = if settings.hevc_bitrate_bps == 0 {
            "adaptive bitrate".to_owned()
        } else {
            format!(
                "bitrate up to {}",
                telemetry::rate(f64::from(settings.hevc_bitrate_bps))
            )
        };
        format!(
            "High Performance HEVC  ·  up to {fps} FPS  ·  {bitrate}  ·  decoding GPU: {}",
            settings.decoder_gpu.label()
        )
    } else {
        let target = if settings.target_kbps == 0 {
            "no bandwidth target".to_owned()
        } else {
            format!(
                "{} bandwidth target",
                telemetry::rate(f64::from(settings.target_kbps) * 1000.0)
            )
        };
        let jpeg = if settings.encoding == Encoding::TightJpeg {
            format!("  ·  JPEG quality {}", settings.jpeg_quality)
        } else {
            String::new()
        };
        format!(
            "Standard VNC, {}  ·  compression effort {}{jpeg}  ·  {target}  ·  up to {fps} updates/s",
            settings.encoding.label(),
            settings.compression
        )
    }
}

/// Labels and a note for the decoding-GPU choice, naming the GPU each choice uses.
fn gpu_choice_text(choices: &maccanvas::render::gpu::Choices) -> (Vec<SharedString>, String) {
    let single = choices.integrated.is_some() && choices.integrated == choices.dedicated;
    let options = match (&choices.windows, &choices.integrated, &choices.dedicated) {
        (Some(windows), Some(integrated), Some(dedicated)) if !single => [
            format!("Automatic (Windows chooses {windows})"),
            format!("Integrated GPU: {integrated}"),
            format!("Dedicated GPU: {dedicated}"),
        ],
        _ => [
            "Automatic (follow Windows)".to_owned(),
            "Integrated GPU (power saving)".to_owned(),
            "Dedicated GPU (high performance)".to_owned(),
        ],
    };
    let note = if let Some(decoder) = &choices.decoder_override {
        format!("MACCANVAS_VIDEO_DECODER={decoder} is set and overrides this choice.")
    } else if single && let (Some(windows), Some(gpu)) = (&choices.windows, &choices.integrated) {
        format!(
            "Power-saving and high-performance choices both use {gpu}. Windows currently chooses {windows} for Automatic."
        )
    } else if let Some(windows) = &choices.windows {
        format!(
            "Windows currently chooses {windows} for MacCanvas. Automatic follows Windows Settings > System > Display > Graphics. If the chosen GPU can't decode the Mac's video, the processor decodes it instead."
        )
    } else {
        "Windows reported no GPU, so the processor decodes the Mac's video.".into()
    };
    (options.into_iter().map(SharedString::from).collect(), note)
}

fn log_gpu_choices(scope: &Scope, choices: &Result<maccanvas::render::gpu::Choices>) -> Result<()> {
    match choices {
        Ok(choices) => scope.event(
            "application.gpu.choices",
            Level::Info,
            json!({
                "gpu.windows.adapter.name":choices.windows,
                "gpu.integrated.adapter.name":choices.integrated,
                "gpu.dedicated.adapter.name":choices.dedicated,
                "gpu.decoder.override":choices.decoder_override.is_some(),
            }),
        ),
        Err(error) => scope.event(
            "application.gpu.choices.failed",
            Level::Warn,
            maccanvas::audit::error_attributes(error),
        ),
    }
}

/// Lists the GPUs off the UI thread, since Windows may take a moment to answer.
fn refresh_gpu_choices(app: &App, scope: Scope) {
    let weak = app.as_weak();
    let worker_scope = scope.clone();
    let spawned = std::thread::Builder::new()
        .name("maccanvas-gpu-choices".into())
        .spawn(move || {
            let choices = maccanvas::render::gpu::choices();
            let recorded = log_gpu_choices(&worker_scope, &choices);
            let choices = recorded.and(choices);
            let _ = weak.upgrade_in_event_loop(move |app| {
                let (options, note) = match &choices {
                    Ok(choices) => gpu_choice_text(choices),
                    Err(error) => (
                        gpu_choice_text(&Default::default()).0,
                        format!("Could not list this PC's GPUs. {error}"),
                    ),
                };
                app.set_decoder_gpu_options(ModelRc::from(Rc::new(VecModel::from(options))));
                app.set_decoder_gpu_note(note.into());
            });
        });
    if let Err(error) = spawned {
        app.set_decoder_gpu_note(format!("Could not list this PC's GPUs. {error}").into());
        if let Err(error) = log_gpu_choices(&scope, &Err(error.into())) {
            notify(app, error);
        }
    }
}

fn disconnect(app: &App, state: &Rc<RefCell<State>>) -> Result<()> {
    let result = close_stream(app, state);
    {
        let mut state = state.borrow_mut();
        state.connection_profile = None;
        state.files.stop(app);
    }
    app.set_files_open(false);
    result
}

fn tick_video(app: &App, state: &Rc<RefCell<State>>) -> Result<()> {
    let gpu = state
        .borrow()
        .session
        .as_ref()
        .map(Session::take_gpu_frame)
        .transpose()?
        .flatten();
    let gpu_changed = gpu.is_some();
    if let Some(frame) = gpu {
        let mut state = state.borrow_mut();
        let size_changed = state.source_size != Some(frame.size);
        app.set_remote_cursor_frame_width(frame.size.width as f32);
        state.source_size = Some(frame.size);
        state.frame = None;
        state.frame_number += 1;
        if state.gpu_renderer {
            state.gpu_frame = Some(frame);
        } else {
            let rgba = frame.read_rgba()?;
            state.frame = Some(Arc::new(Framebuffer {
                size: frame.size,
                rgba,
            }));
            state.gpu_frame = None;
        }
        if size_changed {
            guide(app, state.source_size);
        }
        app.window().request_redraw();
    }
    let frame = state
        .borrow()
        .frames
        .lock()
        .map_err(|_| Error::Display("Frame queue is unavailable".into()))?
        .take();
    let changed = frame.is_some() || gpu_changed;
    if let Some(frame) = frame {
        let mut state = state.borrow_mut();
        let size_changed = state.source_size != Some(frame.size);
        app.set_remote_cursor_frame_width(frame.size.width as f32);
        state.source_size = Some(frame.size);
        state.gpu_frame = None;
        state.frame = Some(frame);
        state.frame_number += 1;
        if size_changed {
            guide(app, state.source_size);
        }
    }
    let layout = (
        app.get_canvas_width(),
        app.get_canvas_height(),
        app.window().scale_factor(),
    );
    if changed || layout != state.borrow().layout {
        refresh_layout(app, state)?;
    }
    if changed && state.borrow().frame_number == 1 {
        let state = state.borrow();
        state.audit.event(
            "media.hevc.presentation.frame_ready",
            Level::Info,
            json!({
                "media.frame.width":state.source_size.map(|size| size.width),
                "media.frame.height":state.source_size.map(|size| size.height),
                "media.renderer.gpu":state.gpu_renderer,
                "media.frame.gpu":state.gpu_frame.is_some(),
                "media.draw.width":app.get_draw_width(),
                "media.draw.height":app.get_draw_height(),
            }),
        )?;
    }
    let rendered = state.borrow().renderer.take()?;
    if let Some(rendered) = rendered {
        let valid = {
            let state = state.borrow();
            rendered.generation == state.generation
                && !state.gpu_renderer
                && rendered.ticket <= state.ticket
                && state.viewport == Some(rendered.viewport)
        };
        if valid {
            let mut pixels = SharedPixelBuffer::<Rgba8Pixel>::new(
                rendered.viewport.pixels.width,
                rendered.viewport.pixels.height,
            );
            pixels.make_mut_bytes().copy_from_slice(&rendered.rgba);
            app.set_frame_image(slint::Image::from_rgba8(pixels));
            let mut state = state.borrow_mut();
            if rendered.frame_number != state.last_displayed_frame {
                state.last_displayed_frame = rendered.frame_number;
                state.monitor.displayed();
            }
        }
    }
    Ok(())
}

fn close_stream(app: &App, state: &Rc<RefCell<State>>) -> Result<()> {
    let result = {
        let mut state = state.borrow_mut();
        let release = state.release();
        let session = state.session.take();
        state.generation += 1;
        state.frame = None;
        state.gpu_frame = None;
        state.source_size = None;
        state.viewport = None;
        state.monitor = Monitor::new(Instant::now());
        state.frame_number = 0;
        state.last_displayed_frame = 0;
        state.connection_credentials = None;
        state.reconnect = None;
        state.reconnect_attempt = 0;
        state.audio_restart = false;
        state.clipboard = native::Watcher::default();
        state.pending_clipboard = None;
        state.clipboard_copy_until = None;
        state
            .frames
            .lock()
            .map_err(|_| Error::Display("Frame queue is unavailable".into()))?
            .take();
        let close = if let Some(session) = session {
            let recorded =
                session
                    .scope()
                    .critical("session.disconnect.requested", Level::Info, json!({}));
            let close = session.close();
            state.retired.push(session);
            recorded.and(close)
        } else {
            Ok(())
        };
        release.and(close)
    };
    app.set_connected(false);
    app.set_hevc_active(false);
    app.set_clipboard_shared(state.borrow().settings.clipboard_for(false));
    app.set_connecting(false);
    app.set_clipboard_open(false);
    app.set_audio_open(false);
    app.set_audio_status("Audio is available with HEVC.".into());
    app.set_frame_image(slint::Image::default());
    app.set_active_encoding("Waiting for the first picture".into());
    app.set_encoding_details("".into());
    app.set_notice_title("".into());
    app.set_notice_text("".into());
    app.set_status("Disconnected".into());
    app.set_desktop_description("".into());
    app.set_desktop_details("".into());
    app.set_download_rate("0.0 kbps".into());
    app.set_upload_rate("0.0 kbps".into());
    app.set_fps_text("0 FPS".into());
    app.set_traffic(ModelRc::from(Rc::new(VecModel::from(
        vec![TrafficBar::default(); telemetry::HISTORY],
    ))));
    result
}

fn start_connection(
    app: &App,
    state: &mut State,
    profile: Profile,
    credentials: CredentialSource,
    remember: bool,
    events: &mpsc::Sender<(u64, Event)>,
) -> Result<()> {
    if state.updater.installing {
        return Err(Error::Update(
            "Finish the application update before connecting".into(),
        ));
    }
    if state.session.is_some() || state.reconnect.is_some() {
        return Err(Error::Protocol("A connection is already active".into()));
    }
    if state.retired.len() >= 8 {
        return Err(Error::Protocol(
            "Wait for the previous connections to finish closing".into(),
        ));
    }
    profile.validate()?;
    state
        .settings
        .streaming
        .validate_authentication(profile.authentication)?;
    let hwnd = window_handle(app)?;
    let reconnect_credentials = credentials.clone();
    state.generation += 1;
    state.frames = Arc::new(Mutex::new(None));
    state.gpu_frame = None;
    app.set_remote_cursor_ready(false);
    app.set_remote_cursor_hidden(false);
    state.monitor = Monitor::new(Instant::now());
    state.frame_number = 0;
    state.last_displayed_frame = 0;
    state.clipboard = native::Watcher::default();
    state.pending_clipboard = None;
    state.clipboard_copy_until = None;
    state.network_logged = Instant::now();
    state.files.reset_network();
    let request = Request {
        audit: state.audit.child(json!({
            "profile.id":profile.id, "server.address":profile.host, "server.port":profile.port,
            "vnc.session.generation":state.generation,
        })),
        clipboard: state
            .settings
            .clipboard_for(state.settings.streaming.encoding.is_hevc()),
        profile: profile.clone(),
        credentials,
        streaming: state.settings.streaming,
        audio: state.settings.audio,
        remember,
        window: hwnd,
        generation: state.generation,
    };
    let session = Session::start(request, events.clone(), state.frames.clone())?;
    let weak = Arc::new(Mutex::new(app.as_weak()));
    let queued = Arc::new(AtomicBool::new(false));
    session.set_frame_notifier(Arc::new(move || {
        if queued.swap(true, Ordering::AcqRel) {
            return;
        }
        let Ok(weak) = weak.lock() else {
            queued.store(false, Ordering::Release);
            return;
        };
        let pending = queued.clone();
        if weak
            .clone()
            .upgrade_in_event_loop(move |app| {
                pending.store(false, Ordering::Release);
                app.invoke_video_frame_ready();
            })
            .is_err()
        {
            queued.store(false, Ordering::Release);
        }
    }))?;
    state.connection_profile = Some(profile);
    state.connection_credentials = Some(reconnect_credentials);
    state.session = Some(session);
    app.set_error_text("".into());
    app.set_notice_title("".into());
    app.set_notice_text("".into());
    app.set_connecting(true);
    app.set_status("Verifying and connecting...".into());
    Ok(())
}

fn apply_streaming(
    app: &App,
    state: &Rc<RefCell<State>>,
    settings: StreamSettings,
    restart_audio: bool,
) -> Result<()> {
    if app.get_connecting() {
        return Err(Error::Configuration(
            "Finish or cancel the current connection before applying stream settings".into(),
        ));
    }
    let reconnect = {
        let mut state = state.borrow_mut();
        let reconnect = if state
            .session
            .as_ref()
            .is_some_and(|session| session.requires_reconnect(settings) || restart_audio)
        {
            let profile = state.connection_profile.clone().ok_or_else(|| {
                Error::Protocol("The active connection profile is unavailable".into())
            })?;
            settings.validate_authentication(profile.authentication)?;
            let credentials = state.connection_credentials.clone().ok_or_else(|| {
                Error::Credential("The active connection cannot be restarted".into())
            })?;
            state.audit.critical(
                "session.reconnect.requested",
                Level::Info,
                json!({
                    "profile.id":profile.id, "rfb.streaming.previous":state.settings.streaming,
                    "rfb.streaming":settings, "vnc.session.generation":state.generation,
                    "session.reconnect.reason":if restart_audio { "audio" } else { "stream_settings" },
                }),
            )?;
            Some(Reconnect {
                profile,
                credentials,
                retry_at: Instant::now(),
            })
        } else {
            None
        };
        let previous = state.settings.streaming;
        state.settings.streaming = settings;
        if let Err(error) = state.persist() {
            state.settings.streaming = previous;
            return Err(error);
        }
        if reconnect.is_none()
            && let Some(session) = &state.session
        {
            session.send(Command::Configure(settings))?;
        }
        reconnect
    };
    if let Some(reconnect) = reconnect {
        close_stream(app, state)?;
        {
            let mut state = state.borrow_mut();
            state.reconnect = Some(reconnect);
            state.reconnect_attempt = 1;
        }
        app.set_connecting(true);
        app.set_status(format!("Switching to {}...", settings.encoding.label()).into());
    }
    stream_summary(app, settings);
    app.set_quality_open(false);
    app.set_error_text("".into());
    Ok(())
}

fn connection_ended(app: &App, state: &Rc<RefCell<State>>, retryable: bool) -> Result<()> {
    let pending = {
        let state = state.borrow();
        if retryable
            && (app.get_connected() || state.reconnect_attempt != 0)
            && state.session.as_ref().is_some_and(Session::uses_hevc)
            && state.audit.audit().failure().is_none()
        {
            let attempt = state.reconnect_attempt.saturating_add(1);
            let delay = reconnect_delay(attempt);
            let profile = state.connection_profile.clone().ok_or_else(|| {
                Error::Protocol("The interrupted connection profile is unavailable".into())
            })?;
            let credentials = state.connection_credentials.clone().ok_or_else(|| {
                Error::Credential("The interrupted connection cannot be restarted".into())
            })?;
            state.audit.critical(
                "session.reconnect.scheduled",
                Level::Warn,
                json!({
                    "profile.id":profile.id, "session.reconnect.reason":"connection_interrupted",
                    "session.reconnect.attempt":attempt, "session.reconnect.delay_ms":delay.as_millis() as u64,
                }),
            )?;
            Some((
                Reconnect {
                    profile,
                    credentials,
                    retry_at: Instant::now() + delay,
                },
                attempt,
                delay,
            ))
        } else {
            None
        }
    };
    disconnect(app, state)?;
    if let Some((pending, attempt, delay)) = pending {
        {
            let mut state = state.borrow_mut();
            state.reconnect = Some(pending);
            state.reconnect_attempt = attempt;
        }
        app.set_connecting(true);
        app.set_status(
            format!(
                "Connection interrupted. Reconnecting in {}s (attempt {attempt}); Cancel to stop.",
                delay.as_secs()
            )
            .into(),
        );
    }
    Ok(())
}

fn tick_reconnect(
    app: &App,
    state: &Rc<RefCell<State>>,
    events: &mpsc::Sender<(u64, Event)>,
) -> Result<()> {
    let pending = {
        let mut state = state.borrow_mut();
        if state.retired.is_empty()
            && state
                .reconnect
                .as_ref()
                .is_some_and(|pending| Instant::now() >= pending.retry_at)
        {
            state.reconnect.take()
        } else {
            None
        }
    };
    if let Some(pending) = pending {
        let result = start_connection(
            app,
            &mut state.borrow_mut(),
            pending.profile,
            pending.credentials,
            false,
            events,
        );
        if let Err(error) = result {
            disconnect(app, state)?;
            return Err(error);
        }
    }
    Ok(())
}

fn paste_windows(app: &App, state: &mut State, explicit: bool) -> Result<()> {
    let owner = window_handle(app)?;
    let session = state
        .session
        .as_ref()
        .ok_or_else(|| Error::Clipboard("Connect to your Mac first".into()))?;
    let clipboard = if session.uses_hevc() {
        state.clipboard.changed_content(owner, explicit)?
    } else {
        state
            .clipboard
            .paste(owner)?
            .map(|(sequence, text)| (sequence, Content::text(text)))
    };
    if let Some((sequence, content)) = clipboard {
        session.send_clipboard_content(content)?;
        state.clipboard.sent(sequence);
    }
    Ok(())
}

fn tick_clipboard(app: &App, state: &mut State) -> Result<()> {
    let Some(session) = &state.session else {
        return Ok(());
    };
    let hevc = session.uses_hevc();
    if !hevc {
        app.set_clipboard_mode(
            if session.clipboard_utf8() {
                "UTF-8 negotiated: Unicode plain text is available."
            } else {
                "Standard VNC: Latin-1 text only. Use SSH for other Unicode characters."
            }
            .into(),
        );
    }
    if !state.settings.clipboard_for(hevc) {
        return Ok(());
    }
    if let Some(content) = session.take_clipboard()? {
        state.pending_clipboard = Some((native::sequence(), content));
    }
    let owner = window_handle(app)?;
    let active = native::foreground(owner) && app.get_canvas_focused();
    let explicit_copy = hevc
        && state.clipboard_copy_until.is_some_and(|(until, sequence)| {
            Instant::now() < until && sequence == native::sequence()
        });
    if app.get_modal_open() || (!active && !explicit_copy) {
        return Ok(());
    }
    if let Some((sequence, content)) = state.pending_clipboard.take() {
        state.clipboard_copy_until = None;
        if sequence != native::sequence() {
            session.scope().event(
                "clipboard.superseded",
                Level::Info,
                json!({"clipboard.reason":"windows_clipboard_changed"}),
            )?;
        } else {
            state.clipboard.receive_content(owner, &content)?;
            session.scope().event(
                "clipboard.applied",
                Level::Info,
                content.audit("mac_to_windows"),
            )?;
        }
    }
    Ok(())
}

fn stream_form(app: &App, settings: StreamSettings) {
    app.set_encoding_index(settings.encoding.index());
    app.set_compression_level(f32::from(settings.compression));
    app.set_jpeg_quality(f32::from(settings.jpeg_quality));
    app.set_manual_bandwidth(settings.target_kbps != 0);
    app.set_manual_hevc_bitrate(settings.hevc_bitrate_bps != 0);
    app.set_hevc_mbps(
        if settings.hevc_bitrate_bps == 0 {
            "60".to_owned()
        } else {
            (f64::from(settings.hevc_bitrate_bps) / 1_000_000.0).to_string()
        }
        .into(),
    );
    app.set_target_mbps(
        if settings.target_kbps == 0 {
            "10".to_owned()
        } else {
            (f64::from(settings.target_kbps) / 1000.0).to_string()
        }
        .into(),
    );
    app.set_max_fps(settings.max_fps.to_string().into());
    app.set_decoder_gpu_index(settings.decoder_gpu.index());
    app.set_encoding_description(settings.encoding.description().into());
}

fn read_stream_form(app: &App) -> Result<StreamSettings> {
    if !app.get_compression_level().is_finite()
        || !app.get_jpeg_quality().is_finite()
        || !(0.0..=9.0).contains(&app.get_compression_level())
        || !(0.0..=9.0).contains(&app.get_jpeg_quality())
    {
        return Err(Error::Configuration(
            "Compression and JPEG quality must be between 0 and 9".into(),
        ));
    }
    let encoding = Encoding::from_index(app.get_encoding_index())?;
    let target_kbps = if app.get_manual_bandwidth() && !encoding.is_hevc() {
        let value = app.get_target_mbps().parse::<f64>().map_err(|_| {
            Error::Configuration("Enter a bandwidth target in Mbps, for example 10 or 0.5".into())
        })?;
        if !value.is_finite() || !(0.1..=1000.0).contains(&value) {
            return Err(Error::Configuration(
                "Bandwidth target must be 0.1-1000 Mbps".into(),
            ));
        }
        (value * 1000.0).round() as u32
    } else {
        0
    };
    let settings = StreamSettings {
        encoding,
        compression: app.get_compression_level().round() as u8,
        jpeg_quality: app.get_jpeg_quality().round() as u8,
        target_kbps,
        hevc_bitrate_bps: if encoding.is_hevc() && app.get_manual_hevc_bitrate() {
            parse_hevc_bitrate_mbps(&app.get_hevc_mbps())?
        } else {
            0
        },
        max_fps: app
            .get_max_fps()
            .parse::<u16>()
            .map_err(|_| Error::Configuration("Maximum update rate must be 1-120".into()))?,
        decoder_gpu: DecoderGpu::from_index(app.get_decoder_gpu_index())?,
    };
    settings.validate()?;
    Ok(settings)
}

fn stream_summary(app: &App, settings: StreamSettings) {
    app.set_bandwidth_description(settings_text(settings).into());
}

fn guide(app: &App, size: Option<Extent>) {
    let (width, height) = size.map_or((3840, 2160), |size| (size.width, size.height));
    let baseline = raw_estimate(width, height, 30) * 0.1;
    app.set_estimate_context(format!(
        "Planning illustration, not benchmarks: {width} x {height}, 30 updates/s, 10% of pixels changing each time. Raw is {}. The ranges use the explicit example ratios below; real usage depends on content, the Mac, and motion. Video/noise can exceed them. Idle screens use almost no pixel traffic.",
        telemetry::rate(baseline)
    ).into());
    let rows = Encoding::ALL
        .into_iter()
        .map(|encoding| {
            if encoding.is_hevc() {
                return CodecGuide {
                    name: encoding.label().into(),
                    detail: encoding.description().into(),
                    estimate: "HEVC video is adaptive by default, with an optional custom bitrate ceiling. Use the live traffic meter: static screens and encoder limits can lower the actual rate. 60 FPS generally costs more bandwidth and CPU than 30 FPS; VNC rectangle-compression ratios do not apply.".into(),
                };
            }
            let (low, high) = match encoding {
                Encoding::Auto | Encoding::Zrle => (2.0, 12.0),
                Encoding::Tight => (3.0, 20.0),
                Encoding::TightJpeg => (5.0, 50.0),
                Encoding::Hextile => (1.0, 4.0),
                Encoding::Zlib => (2.0, 6.0),
                Encoding::Rre | Encoding::Corre => (0.5, 4.0),
                Encoding::Raw => (1.0, 1.0),
                Encoding::Hevc30 | Encoding::Hevc60 => unreachable!("handled HEVC guide"),
            };
            CodecGuide {
                name: encoding.label().into(),
                detail: encoding.description().into(),
                estimate: format!(
                    "Illustration: {} - {}, assuming {low}x - {high}x size reduction.",
                    telemetry::rate(baseline / high),
                    telemetry::rate(baseline / low)
                )
                .into(),
            }
        })
        .collect::<Vec<_>>();
    app.set_codec_guide(ModelRc::from(Rc::new(VecModel::from(rows))));
}

fn window_handle(app: &App) -> Result<isize> {
    let provider = app.window().window_handle();
    let handle = provider
        .window_handle()
        .map_err(|error| Error::Consent(error.to_string()))?;
    match handle.as_raw() {
        RawWindowHandle::Win32(handle) => Ok(handle.hwnd.get()),
        _ => Err(Error::Consent("A native Windows window is required".into())),
    }
}

fn begin_explorer_drag(app: &App, state: &mut State) -> Result<Option<NativeDrag>> {
    if state.remote_drag_name.is_none()
        || state.buttons != 1
        || !app.get_connected()
        || app.get_modal_open()
    {
        return Ok(None);
    }
    let owner = window_handle(app)?;
    if !drag_out::pointer_left_window(owner) {
        return Ok(None);
    }
    let Some(name) = state.remote_drag_name.take() else {
        return Ok(None);
    };
    let (drag, request) = NativeDrag::new(name).map_err(|error| {
        Error::Display(format!("Could not start the Windows file drag. {error}"))
    })?;
    let (x, y) = state.pointer;
    state
        .session
        .as_ref()
        .ok_or_else(|| Error::Configuration("Connect to your Mac first".into()))?
        .export_drag(request, x, y)?;
    state.pending_pointer = None;
    state.buttons = 0;
    Ok(Some(drag))
}

/// Lifts the pointer clip only while it is still the one MacCanvas set: `ClipCursor` is global,
/// and an app that has just come to the front may already have set its own.
fn release_pointer_clip(
    clip: &mut Option<windows::Win32::Foundation::RECT>,
) -> windows::core::Result<()> {
    use windows::Win32::{
        Foundation::RECT,
        UI::WindowsAndMessaging::{ClipCursor, GetClipCursor},
    };

    if let Some(ours) = clip.take() {
        let mut current = RECT::default();
        unsafe { GetClipCursor(&mut current) }?;
        if current == ours {
            unsafe { ClipCursor(None) }?;
        }
    }
    Ok(())
}

/// Keeps the Windows pointer on the full-screen Mac, if the user asked for it, while MacCanvas is
/// in front. A Mac file drag frees it so the file can be dropped onto Explorer.
fn confine_pointer(app: &App, state: &mut State) -> Result<()> {
    use windows::Win32::{
        Foundation::{HWND, POINT, RECT},
        Graphics::Gdi::ClientToScreen,
        UI::WindowsAndMessaging::{ClipCursor, GetClientRect, GetClipCursor},
    };

    if !app.get_confine_pointer() && state.pointer_clip.is_none() {
        return Ok(());
    }
    let failed = |error: windows::core::Error| {
        Error::Display(format!(
            "Could not keep the pointer on the Mac screen. {error}"
        ))
    };
    let owner = window_handle(app)?;
    let wanted = app.get_confine_pointer()
        && app.get_immersive()
        && state.remote_drag_name.is_none()
        && native::foreground(owner);
    if !wanted {
        return release_pointer_clip(&mut state.pointer_clip).map_err(failed);
    }
    let window = HWND(owner as *mut _);
    let mut client = RECT::default();
    let mut origin = POINT::default();
    // SAFETY: Windows writes into valid RECT and POINT values for this window.
    unsafe { GetClientRect(window, &mut client) }.map_err(failed)?;
    if !unsafe { ClientToScreen(window, &mut origin) }.as_bool() {
        return Err(failed(windows::core::Error::from_thread()));
    }
    let bounds = RECT {
        left: origin.x,
        top: origin.y,
        right: origin.x + client.right,
        bottom: origin.y + client.bottom,
    };
    let mut current = RECT::default();
    unsafe { GetClipCursor(&mut current) }.map_err(failed)?;
    // Windows drops the clip on some focus changes, so reapply it whenever it differs.
    if current != bounds {
        unsafe { ClipCursor(Some(&bounds)) }.map_err(failed)?;
    }
    state.pointer_clip = Some(bounds);
    Ok(())
}

fn drop_windows_file(app: &App, state: &State, path: &std::path::Path) -> Result<()> {
    use windows::Win32::{Foundation::POINT, UI::WindowsAndMessaging::GetCursorPos};

    if !app.get_connected() || app.get_modal_open() || !app.get_hevc_active() {
        return Ok(());
    }
    let (Some(viewport), Some(session)) = (state.viewport, state.session.as_ref()) else {
        return Ok(());
    };
    let origin = app
        .window()
        .with_winit_window(|window| window.inner_position())
        .ok_or_else(|| Error::Display("The native window is unavailable.".into()))?
        .map_err(|error| Error::Display(error.to_string()))?;
    let mut cursor = POINT::default();
    // SAFETY: Windows writes the screen position to a valid POINT.
    unsafe { GetCursorPos(&mut cursor) }.map_err(|error| Error::Display(error.to_string()))?;
    let scale = app.window().scale_factor();
    let x = (cursor.x - origin.x) as f32 / scale - app.get_canvas_origin_x();
    let y = (cursor.y - origin.y) as f32 / scale - app.get_canvas_origin_y();
    if let Some((x, y)) = viewport.to_remote(x, y, false) {
        session.drop_file(path.to_owned(), x, y)?;
    }
    Ok(())
}

fn tick_audio(app: &App, state: &Rc<RefCell<State>>) -> Result<()> {
    let result = {
        let mut state = state.borrow_mut();
        if state
            .settings_persist_at
            .is_some_and(|deadline| Instant::now() >= deadline)
        {
            state.settings_persist_at = None;
            state.persist()?;
        }
        match state.audio_install.as_ref().map(mpsc::Receiver::try_recv) {
            Some(Ok(result)) => {
                state.audio_install = None;
                Some(result)
            }
            Some(Err(mpsc::TryRecvError::Disconnected)) => {
                state.audio_install = None;
                Some(Err(Error::Audio {
                    code: None,
                    message: "Audio installation stopped unexpectedly".into(),
                }))
            }
            _ => None,
        }
    };
    if let Some(result) = result {
        app.set_audio_installing(false);
        match result {
            Ok(_) => {
                app.set_audio_codec_missing(false);
                app.set_audio_status("Audio codec installed.".into());
                if app.get_connected() && app.get_hevc_active() {
                    let settings = state.borrow().settings.streaming;
                    apply_streaming(app, state, settings, true)?;
                } else if app.get_connecting() {
                    state.borrow_mut().audio_restart = true;
                }
            }
            Err(error) => {
                state.borrow().audit.critical(
                    "component.audio.install.failed",
                    Level::Error,
                    maccanvas::audit::error_attributes(&error),
                )?;
                app.set_audio_status(error.to_string().into());
                app.set_audio_codec_missing(true);
                return Err(error);
            }
        }
    }
    Ok(())
}

fn release_notes(release: &updates::Release) -> slint::StyledText {
    slint::StyledText::from_markdown(&updates::notes_markdown(&release.notes)).unwrap_or_else(
        |_| slint::StyledText::from_plain_text(&updates::notes_text(&release.notes)),
    )
}

fn tick_updates(app: &App, state: &Rc<RefCell<State>>) -> Result<()> {
    loop {
        let event = state.borrow().updater.event()?;
        let Some(event) = event else { break };
        let mut state = state.borrow_mut();
        match event {
            updates::Event::Checked(result) => {
                state.updater.checking = false;
                app.set_update_checking(false);
                match result {
                    Ok(Some(release)) => {
                        app.set_update_available(true);
                        app.set_update_version(release.version.to_string().into());
                        app.set_update_notes(release_notes(&release));
                        app.set_update_notes_text(updates::notes_text(&release.notes).into());
                        app.set_update_status("A new version is available. The download will be verified before installation. Saved Macs and logins stay.".into());
                        app.set_update_banner(true);
                        state.updater.release = Some(release);
                    }
                    Ok(None) => {
                        state.updater.release = None;
                        app.set_update_available(false);
                        app.set_update_notes(slint::StyledText::default());
                        app.set_update_notes_text("".into());
                        app.set_update_notes_open(false);
                        app.set_update_banner(false);
                        app.set_update_status(
                            format!("You're up to date ({}).", maccanvas::VERSION).into(),
                        );
                    }
                    Err(error) => {
                        app.set_update_status(
                            format!("Could not check for updates. {error}").into(),
                        );
                        app.set_update_banner(true);
                    }
                }
            }
            updates::Event::Installed(result) => {
                state.updater.installing = false;
                app.set_update_installing(false);
                match result {
                    Ok(executable) => {
                        let mut command = std::process::Command::new(executable);
                        if let Some(directory) = &state.restart_data_directory {
                            command.arg("--data-dir").arg(directory);
                        }
                        match command.spawn() {
                            Ok(_) => slint::quit_event_loop()
                                .map_err(|error| Error::Update(error.to_string()))?,
                            Err(error) => {
                                app.set_update_available(false);
                                state.updater.restart_required = true;
                                app.set_update_restart_required(true);
                                app.set_update_status(format!("The new version is installed, but could not restart: {error}. Close and reopen MacCanvas.").into());
                                app.set_update_banner(true);
                            }
                        }
                    }
                    Err(error) => {
                        if matches!(&error, Error::UpdateRecovery(_)) {
                            state.updater.restart_required = true;
                            app.set_update_restart_required(true);
                        }
                        app.set_update_status(
                            format!("Could not finish the update. {error}").into(),
                        );
                        app.set_update_banner(true);
                    }
                }
            }
        }
    }
    let state = state.borrow();
    if state.updater.installing {
        let size = state
            .updater
            .release
            .as_ref()
            .map_or(1, |release| release.size.max(1));
        let received = state.updater.progress.load(Ordering::Relaxed);
        let fraction = (received as f64 / size as f64).min(1.0);
        app.set_update_progress(fraction as f32);
        app.set_update_status(
            if received < size {
                format!("Downloading {:.0}%...", fraction * 100.0)
            } else {
                "Verifying and replacing the executable...".into()
            }
            .into(),
        );
    }
    Ok(())
}

fn keysym(text: &str) -> Option<u32> {
    use slint::platform::Key;
    let special = [
        (Key::Backspace, 0xff08),
        (Key::Tab, 0xff09),
        (Key::Return, 0xff0d),
        (Key::Escape, 0xff1b),
        (Key::Delete, 0xffff),
        (Key::Home, 0xff50),
        (Key::End, 0xff57),
        (Key::LeftArrow, 0xff51),
        (Key::UpArrow, 0xff52),
        (Key::RightArrow, 0xff53),
        (Key::DownArrow, 0xff54),
        (Key::PageUp, 0xff55),
        (Key::PageDown, 0xff56),
        (Key::Insert, 0xff63),
        (Key::F1, 0xffbe),
        (Key::F2, 0xffbf),
        (Key::F3, 0xffc0),
        (Key::F4, 0xffc1),
        (Key::F5, 0xffc2),
        (Key::F6, 0xffc3),
        (Key::F7, 0xffc4),
        (Key::F8, 0xffc5),
        (Key::F9, 0xffc6),
        (Key::F10, 0xffc7),
        (Key::F11, 0xffc8),
        (Key::F12, 0xffc9),
    ];
    for (key, symbol) in special {
        let character: char = key.into();
        if text == character.to_string() {
            return Some(symbol);
        }
    }
    let mut characters = text.chars();
    let character = characters.next()?;
    if characters.next().is_some() {
        return None;
    }
    let code = character as u32;
    // Slint uses control characters for named keys, including Control itself.
    if character.is_control() || (0xe000..=0xf8ff).contains(&code) {
        return None;
    }
    Some(input::character_keysym(character))
}

pub fn run(
    data_directory: Option<PathBuf>,
    preview_theme: Option<bool>,
    preview_update: bool,
    audit: Scope,
) -> Result<()> {
    let restart_data_directory = data_directory.clone();
    let directory = match data_directory {
        Some(directory) => directory,
        None => profiles::default_directory()?,
    };
    let path = directory.join("settings.json");
    let settings = Settings::load(&path)?;
    // Direct3D presentation stays in Windows' SDR/HDR compositor instead of switching the
    // monitor's color mode through the legacy OpenGL full-screen path.
    let mut backend = slint::BackendSelector::new()
        .backend_name("winit".into())
        .with_winit_window_attributes_hook(|attributes| attributes.with_transparent(false));
    let renderer_override = std::env::var("SLINT_BACKEND").ok().and_then(|backend| {
        match backend.to_lowercase().as_str() {
            "winit-software" => Some("software"),
            "winit-femtovg" => Some("opengl"),
            _ => None,
        }
    });
    let requested_renderer = renderer_override.unwrap_or("direct3d12");
    audit.critical(
        "application.renderer.requested",
        Level::Info,
        json!({
            "media.renderer":requested_renderer,
            "media.renderer.override":renderer_override.is_some(),
        }),
    )?;
    if renderer_override.is_none() {
        let mut graphics = slint::wgpu_30::WGPUSettings::default();
        graphics.backends = slint::wgpu_30::wgpu::Backends::DX12;
        backend = backend.require_wgpu_30(slint::wgpu_30::WGPUConfiguration::Automatic(graphics));
    }
    if let Err(error) = backend.select() {
        let error = Error::Display(error.to_string());
        let mut attributes = maccanvas::audit::error_attributes(&error);
        attributes["media.renderer"] = json!(requested_renderer);
        audit.critical("application.renderer.failed", Level::Error, attributes)?;
        return Err(error);
    }
    let app = App::new().map_err(|error| Error::Display(error.to_string()))?;
    app.set_dark_theme(match preview_theme {
        Some(dark) => dark,
        None => theme::system_dark()?,
    });
    app.set_motion_enabled(theme::motion_enabled()?);
    app.set_glass_enabled(theme::glass_enabled()?);
    app.set_ctrl_as_command(settings.ctrl_as_command);
    app.set_word_editing(settings.windows_word_editing);
    app.set_confine_pointer(settings.confine_pointer);
    app.set_fit_smaller_desktops(settings.fit_smaller_desktops);
    app.set_scroll_speed(f32::from(settings.scroll_speed_percent));
    app.set_reverse_scroll(settings.reverse_scroll);
    app.set_sidebar_open(settings.sidebar_open || settings.profiles.is_empty());
    app.set_show_fps(settings.show_fps);
    app.set_clipboard_shared(settings.clipboard_for(settings.streaming.encoding.is_hevc()));
    app.set_audio_muted(settings.audio.muted);
    app.set_audio_volume(f32::from(settings.audio.volume));
    match maccanvas::audio::codec_available() {
        Ok(path) => app.set_audio_codec_missing(path.is_none()),
        Err(error) => {
            app.set_audio_codec_missing(true);
            app.set_audio_status(error.to_string().into());
            notify(&app, error);
        }
    }
    app.set_editor_open(settings.profiles.is_empty());
    app.set_app_version(maccanvas::VERSION.into());
    app.set_build_date(maccanvas::BUILD_UTC.into());
    app.set_build_revision(maccanvas::REVISION.into());
    app.set_build_target(maccanvas::TARGET.into());
    app.set_build_compiler(maccanvas::RUSTC.into());
    app.set_author_name(maccanvas::AUTHOR.into());
    app.set_log_path(audit.audit().path().to_string_lossy().as_ref().into());
    if let Err(error) = updates::maintain_shortcuts(&audit) {
        notify(
            &app,
            format!("Could not refresh application shortcuts. {error}"),
        );
    }
    let mut updater = Updater::new();
    #[cfg(debug_assertions)]
    if preview_update {
        updater.preview_available()?;
    }
    if preview_theme.is_none() && !(cfg!(debug_assertions) && preview_update) {
        updater.check(&audit)?;
    } else {
        app.set_update_status("Checks for updates on every launch.".into());
    }
    app.set_update_checking(updater.checking);
    app.set_traffic(ModelRc::from(Rc::new(VecModel::from(
        vec![TrafficBar::default(); telemetry::HISTORY],
    ))));
    stream_form(&app, settings.streaming);
    stream_summary(&app, settings.streaming);
    guide(&app, None);
    let (events, receiver) = mpsc::channel::<(u64, Event)>();
    let state = Rc::new(RefCell::new(State {
        settings,
        path,
        restart_data_directory,
        selected: None,
        session: None,
        connection_profile: None,
        connection_credentials: None,
        reconnect: None,
        reconnect_attempt: 0,
        files: files_ui::Files::default(),
        retired: Vec::new(),
        audit,
        audit_reported: false,
        audio_install: None,
        settings_persist_at: None,
        audio_restart: false,
        network_logged: Instant::now(),
        clipboard: native::Watcher::default(),
        pending_clipboard: None,
        clipboard_copy_until: None,
        generation: 0,
        frames: Arc::new(Mutex::new(None)),
        frame: None,
        gpu_frame: None,
        gpu_renderer: false,
        source_size: None,
        viewport: None,
        renderer: Renderer::new(),
        ticket: 0,
        layout: (0.0, 0.0, 0.0),
        buttons: 0,
        remote_drag_name: None,
        pointer: (0, 0),
        pending_pointer: None,
        scroll_scale: input::ScrollScale::system()?,
        keys: HashMap::new(),
        modifiers: [false; 4],
        mission_control_shortcut: input::MissionControlShortcut::default(),
        monitor: Monitor::new(Instant::now()),
        frame_number: 0,
        last_displayed_frame: 0,
        theme_checked: Instant::now(),
        updater,
        pointer_clip: None,
    }));
    let render_state = state.clone();
    let render_audit = state.borrow().audit.clone();
    let notification_audit = render_audit.clone();
    let render_app = app.as_weak();
    let mut shared_gpu: Option<maccanvas::render::gpu::interop::Interop> = None;
    let readback_requested = !maccanvas::render::gpu::direct_sharing_enabled();
    let mut sharing_failed = readback_requested;
    let mut sharing_reported = false;
    let mut fallback_image: Option<(Arc<maccanvas::render::gpu::nvdec::Frame>, slint::Image)> =
        None;
    let mut presented = None;
    let mut render_generation = 0;
    let rendering_notifier = app.window().set_rendering_notifier(move |phase, api| {
        let app = render_app.upgrade();
        if matches!(phase, slint::RenderingState::RenderingTeardown)
            && let Err(error) = render_audit.event("application.renderer.stopped", Level::Info, json!({}))
        {
            if let Some(app) = &app {
                notify(app, error);
            } else {
                eprintln!("MacCanvas renderer shutdown logging failed: {error}");
            }
        }
        let Some(app) = app else { return };
        match phase {
            slint::RenderingState::RenderingSetup => {
                render_state.borrow_mut().gpu_renderer = matches!(api,
                    slint::GraphicsAPI::NativeOpenGL { .. } | slint::GraphicsAPI::WGPU30 { .. });
                let renderer = match api {
                    slint::GraphicsAPI::WGPU30 { .. } => "direct3d12",
                    slint::GraphicsAPI::NativeOpenGL { .. } => "opengl",
                    _ => "software",
                };
                if let Err(error) = render_audit.event("application.renderer.selected", Level::Info,
                    json!({"media.renderer":renderer})) {
                    notify(&app, error);
                }
            }
            slint::RenderingState::BeforeRendering => {
                let layout = (app.get_canvas_width(), app.get_canvas_height(), app.window().scale_factor());
                let (frame, generation, number, has_frame, previous_layout) = {
                    let state = render_state.borrow();
                    (state.gpu_frame.clone(), state.generation, state.frame_number, state.source_size.is_some(), state.layout)
                };
                // A native full-screen/DPI resize can request a draw before the next video tick.
                if has_frame && layout != previous_layout
                    && let Err(error) = refresh_layout(&app, &render_state)
                {
                    notify(&app, error);
                }
                if generation != render_generation {
                    shared_gpu = None;
                    fallback_image = None;
                    sharing_failed = readback_requested;
                    sharing_reported = false;
                    render_generation = generation;
                }
                if let Some(frame) = frame {
                    if let slint::GraphicsAPI::NativeOpenGL { get_proc_address } = api
                        && shared_gpu.is_none() && !sharing_failed
                    {
                        match unsafe { maccanvas::render::gpu::interop::Interop::new(get_proc_address) } {
                            Ok(interop) => shared_gpu = Some(interop),
                            Err(error) => {
                                sharing_failed = true;
                                if let Err(error) = render_audit.event("media.hevc.presentation.fallback", Level::Info,
                                    json!({"media.presentation":"gpu_readback","error.message":error.to_string()})) {
                                    notify(&app, error);
                                }
                            }
                        }
                    }
                    let direct = if let Some(interop) = shared_gpu.as_mut() {
                        match interop.image(&frame) {
                            Ok(image) => Some(image),
                            Err(error) => {
                                interop.finish();
                                sharing_failed = true;
                                if let Err(error) = render_audit.event("media.hevc.presentation.fallback", Level::Info,
                                    json!({"media.presentation":"gpu_readback","error.message":error.to_string()})) {
                                    notify(&app, error);
                                }
                                None
                            }
                        }
                    } else { None };
                    if let Some(image) = direct {
                        if !sharing_reported {
                            if let Err(error) = render_audit.event("media.hevc.presentation.selected", Level::Info,
                                json!({"media.presentation":"d3d11_opengl_shared","media.cpu.readback":false})) {
                                notify(&app, error);
                            }
                            sharing_reported = true;
                        }
                        fallback_image = None;
                        app.set_frame_image(image);
                    } else {
                        if sharing_failed { shared_gpu = None; }
                        let unchanged = fallback_image.as_ref().is_some_and(|(previous, _)| Arc::ptr_eq(previous, &frame));
                        if !unchanged {
                            match frame.read_rgba() {
                                Ok(rgba) => {
                                    let mut pixels = SharedPixelBuffer::<Rgba8Pixel>::new(frame.size.width, frame.size.height);
                                    pixels.make_mut_bytes().copy_from_slice(&rgba);
                                    fallback_image = Some((frame, slint::Image::from_rgba8(pixels)));
                                }
                                Err(error) => notify(&app, error),
                            }
                        }
                        if let Some((_, image)) = &fallback_image {
                            if !sharing_reported {
                                if let Err(error) = render_audit.event("media.hevc.presentation.selected", Level::Info,
                                    json!({"media.presentation":"gpu_readback","media.cpu.readback":true})) {
                                    notify(&app, error);
                                }
                                sharing_reported = true;
                            }
                            app.set_frame_image(image.clone());
                        }
                    }
                }
                presented = has_frame.then_some((generation, number));
            }
            slint::RenderingState::AfterRendering => {
                if let Some(interop) = shared_gpu.as_mut() { interop.finish(); }
                if let Some((generation, number)) = presented.take() {
                    let mut state = render_state.borrow_mut();
                    if state.generation == generation && state.last_displayed_frame != number {
                        state.last_displayed_frame = number;
                        state.monitor.displayed();
                    }
                }
            }
            slint::RenderingState::RenderingTeardown => {
                let _ = app.as_weak().upgrade_in_event_loop(|app| {
                    app.set_frame_image(slint::Image::default());
                });
                shared_gpu = None;
                fallback_image = None;
                render_state.borrow_mut().gpu_renderer = false;
            }
            _ => (),
        }
    });
    if let Err(error) = rendering_notifier {
        if matches!(error, slint::SetRenderingNotifierError::Unsupported)
            && renderer_override == Some("software")
        {
            notification_audit.event(
                "application.renderer.selected",
                Level::Info,
                json!({"media.renderer":"software"}),
            )?;
        } else {
            let error = Error::Display(error.to_string());
            let mut attributes = maccanvas::audit::error_attributes(&error);
            attributes["media.renderer"] = json!(requested_renderer);
            notification_audit.critical("application.renderer.failed", Level::Error, attributes)?;
            return Err(error);
        }
    }
    model(&app, &state.borrow());
    let frame_state = state.clone();
    let frame_app = app.as_weak();
    app.on_video_frame_ready(move || {
        let Some(app) = frame_app.upgrade() else {
            return;
        };
        if let Err(error) = tick_video(&app, &frame_state) {
            notify(&app, error);
        }
    });
    let weak = app.as_weak();
    let connection_state = state.clone();
    let connection_events = events.clone();
    app.on_connect_requested(move || {
        let Some(app) = weak.upgrade() else { return };
        let result = (|| -> Result<()> {
            let mut state = connection_state.borrow_mut();
            let profile = profile_from_form(&app, &state)?;
            let source = if app.get_use_saved() {
                CredentialSource::Saved
            } else {
                let credentials = Credentials::new(
                    app.get_username().to_string(),
                    app.get_password().to_string(),
                );
                credentials.validate(profile.authentication)?;
                CredentialSource::Manual(credentials)
            };
            start_connection(
                &app,
                &mut state,
                profile,
                source,
                app.get_remember_password() && !app.get_use_saved(),
                &connection_events,
            )
        })();
        app.set_password("".into());
        app.set_username("".into());
        match result {
            Ok(()) => {
                app.set_error_text("".into());
                app.set_connecting(true);
                app.set_status("Verifying and connecting...".into());
            }
            Err(error) => notify(&app, error),
        }
    });
    let weak = app.as_weak();
    let check_state = state.clone();
    app.on_check_updates(move || {
        let Some(app) = weak.upgrade() else { return };
        let mut state = check_state.borrow_mut();
        if state.updater.release.is_some() && !state.updater.checking && !state.updater.installing {
            app.set_update_banner(true);
            return;
        }
        let audit = state.audit.clone();
        if let Err(error) = state.updater.check(&audit) {
            notify(&app, error);
            return;
        }
        app.set_update_checking(state.updater.checking);
        app.set_update_status("Checking the latest official release...".into());
    });
    let weak = app.as_weak();
    let update_state = state.clone();
    app.on_install_update(move || {
        let Some(app) = weak.upgrade() else { return };
        let result = (|| -> Result<()> {
            let mut state = update_state.borrow_mut();
            if state.session.is_some() || state.reconnect.is_some() || state.files.active() || state.audio_install.is_some() {
                return Err(Error::Update(
                    "Disconnect from the Mac and wait for SSH cleanup before updating and restarting".into(),
                ));
            }
            state.persist()?;
            let audit = state.audit.clone();
            state.updater.install(&audit)
        })();
        match result {
            Ok(()) => {
                app.set_update_installing(true);
                app.set_update_progress(0.0);
                app.set_update_status("Starting the verified download...".into());
            }
            Err(error) => {
                app.set_update_status(error.to_string().into());
                app.set_update_banner(true);
            }
        }
    });
    let weak = app.as_weak();
    app.on_dismiss_update(move || {
        if let Some(app) = weak.upgrade() {
            app.set_update_banner(false);
        }
    });
    let weak = app.as_weak();
    let about_state = state.clone();
    app.on_about_link(move |index| {
        if let Some(app) = weak.upgrade() {
            let result = (|| -> Result<()> {
                about_state.borrow().audit.event(
                    "ui.about.link_opened",
                    Level::Info,
                    json!({"ui.link.index":index}),
                )?;
                maccanvas::links::open_about_link(index)
            })();
            if let Err(error) = result {
                notify(&app, error);
            }
        }
    });
    let weak = app.as_weak();
    let log_state = state.clone();
    app.on_open_logs(move || {
        if let Some(app) = weak.upgrade() {
            let result = (|| -> Result<()> {
                let state = log_state.borrow();
                let path = state.audit.audit().path();
                let audit = state.audit.clone();
                drop(state);
                let recorded = audit.event("audit.folder.open_requested", Level::Info, json!({}));
                let opened = maccanvas::links::open_directory(
                    path.parent()
                        .ok_or_else(|| Error::Audit("Missing audit directory".into()))?,
                );
                opened.and(recorded)
            })();
            if let Err(error) = result {
                notify(&app, error);
            }
        }
    });
    let weak = app.as_weak();
    let clipboard_state = state.clone();
    app.on_clipboard_changed(move || {
        if let Some(app) = weak.upgrade() {
            let result = (|| -> Result<()> {
                let mut state = clipboard_state.borrow_mut();
                let enabled = app.get_clipboard_shared();
                if let Some(session) = &state.session {
                    session.share_clipboard(enabled)?;
                }
                if state.session.as_ref().is_some_and(Session::uses_hevc) {
                    state.settings.hevc_clipboard_enabled = enabled;
                } else {
                    state.settings.clipboard_enabled = enabled;
                }
                state.pending_clipboard = None;
                state.clipboard_copy_until = None;
                state.clipboard = native::Watcher::default();
                state.persist()
            })();
            if let Err(error) = result {
                notify(&app, error);
            }
        }
    });
    let weak = app.as_weak();
    let paste_state = state.clone();
    app.on_paste_windows_text(move || {
        if let Some(app) = weak.upgrade() {
            let result = (|| -> Result<()> {
                let mut state = paste_state.borrow_mut();
                paste_windows(&app, &mut state, true)?;
                state.release()?;
                for command in [
                    Command::Key {
                        keysym: input::COMMAND,
                        down: true,
                    },
                    Command::Key {
                        keysym: u32::from(b'v'),
                        down: true,
                    },
                    Command::Key {
                        keysym: u32::from(b'v'),
                        down: false,
                    },
                    Command::Key {
                        keysym: input::COMMAND,
                        down: false,
                    },
                ] {
                    state.send(command)?;
                }
                app.set_clipboard_open(false);
                app.invoke_focus_canvas();
                Ok(())
            })();
            if let Err(error) = result {
                notify(&app, error);
            }
        }
    });
    let close_state = state.clone();
    app.window().on_close_requested(move || {
        if close_state.borrow().updater.installing || close_state.borrow().audio_install.is_some() {
            slint::CloseRequestResponse::KeepWindowShown
        } else {
            slint::CloseRequestResponse::HideWindow
        }
    });
    let weak = app.as_weak();
    let disconnect_state = state.clone();
    app.on_disconnect_requested(move || {
        if let Some(app) = weak.upgrade()
            && let Err(error) = disconnect(&app, &disconnect_state)
        {
            notify(&app, error);
        }
    });
    let weak = app.as_weak();
    let new_state = state.clone();
    app.on_new_machine(move || {
        if let Some(app) = weak.upgrade()
            && let Err(error) = select(&app, &new_state, None)
        {
            notify(&app, error);
        }
    });
    let weak = app.as_weak();
    let selected_state = state.clone();
    app.on_select_machine(move |index| {
        if let Some(app) = weak.upgrade() {
            let selected = row_index(&app, &selected_state.borrow(), index);
            match selected {
                Ok(index) => {
                    if let Err(error) = select(&app, &selected_state, Some(index)) {
                        notify(&app, error);
                    }
                }
                Err(error) => notify(&app, error),
            }
        }
    });
    let weak = app.as_weak();
    let quick_state = state.clone();
    app.on_quick_connect(move |index| {
        let Some(app) = weak.upgrade() else { return };
        let index = row_index(&app, &quick_state.borrow(), index);
        if let Err(error) = index.and_then(|index| quick_connect(&app, &quick_state, index)) {
            notify(&app, error);
        }
    });
    let weak = app.as_weak();
    let last_state = state.clone();
    app.on_reconnect_last(move || {
        let Some(app) = weak.upgrade() else { return };
        let index = last_state
            .borrow()
            .settings
            .last_profile_index()
            .ok_or_else(|| Error::Configuration("There is no saved Mac to reconnect to".into()));
        if let Err(error) = index.and_then(|index| quick_connect(&app, &last_state, index)) {
            notify(&app, error);
        }
    });
    let weak = app.as_weak();
    let filter_state = state.clone();
    app.on_filter_machines(move || {
        if let Some(app) = weak.upgrade() {
            model(&app, &filter_state.borrow());
        }
    });
    let weak = app.as_weak();
    app.on_quality_changed(move || {
        if let Some(app) = weak.upgrade() {
            match Encoding::from_index(app.get_encoding_index()) {
                Ok(encoding) => {
                    app.set_encoding_description(encoding.description().into());
                    if app.get_quality_open() && encoding.is_hevc() {
                        app.set_max_fps(encoding.fps_ceiling().to_string().into());
                        app.set_manual_bandwidth(false);
                    }
                }
                Err(error) => notify(&app, error),
            }
        }
    });
    let weak = app.as_weak();
    let quality_state = state.clone();
    app.on_apply_streaming(move || {
        let Some(app) = weak.upgrade() else { return };
        let result = read_stream_form(&app)
            .and_then(|settings| apply_streaming(&app, &quality_state, settings, false));
        if let Err(error) = result {
            notify(&app, error);
        }
    });
    let weak = app.as_weak();
    let gpu_choices_scope = state.borrow().audit.clone();
    app.on_quality_opened(move || {
        if let Some(app) = weak.upgrade() {
            refresh_gpu_choices(&app, gpu_choices_scope.clone());
        }
    });
    let weak = app.as_weak();
    app.on_reset_streaming(move || {
        if let Some(app) = weak.upgrade() {
            stream_form(&app, StreamSettings::default());
        }
    });
    let weak = app.as_weak();
    let save_state = state.clone();
    app.on_save_machine(move || {
        let Some(app) = weak.upgrade() else { return };
        let result = (|| -> Result<()> {
            let mut state = save_state.borrow_mut();
            let profile = profile_from_form(&app, &state)?;
            if let Some(index) = state.selected {
                state.settings.profiles[index] = profile;
            } else {
                state.settings.profiles.push(profile);
                state.selected = Some(state.settings.profiles.len() - 1);
            }
            state.persist()
        })();
        match result {
            Ok(()) => {
                model(&app, &save_state.borrow());
                app.set_status("Machine saved; no password was written to a file".into());
            }
            Err(error) => notify(&app, error),
        }
    });
    let weak = app.as_weak();
    let delete_state = state.clone();
    app.on_delete_machine(move || {
        let Some(app) = weak.upgrade() else { return };
        let result = (|| -> Result<()> {
            let mut state = delete_state.borrow_mut();
            let index = state
                .selected
                .ok_or_else(|| Error::Configuration("Select a machine first".into()))?;
            let id = state.settings.profiles[index].id;
            (AuditedVault {
                scope: &state.audit,
            })
            .delete(id)?;
            state.settings.profiles.remove(index);
            if state.settings.last_connected_profile == Some(id) {
                state.settings.last_connected_profile = None;
            }
            state.selected = None;
            state
                .audit
                .critical("profile.removed", Level::Info, json!({"profile.id":id}))?;
            state.persist()
        })();
        match result {
            Ok(()) => {
                if let Err(error) = select(&app, &delete_state, None) {
                    notify(&app, error);
                } else {
                    app.set_editor_open(false);
                }
            }
            Err(error) => notify(&app, error),
        }
    });
    let weak = app.as_weak();
    let forget_state = state.clone();
    app.on_forget_login(move || {
        let Some(app) = weak.upgrade() else { return };
        let result = (|| -> Result<()> {
            let mut state = forget_state.borrow_mut();
            let index = state
                .selected
                .ok_or_else(|| Error::Configuration("Select a machine first".into()))?;
            let id = state.settings.profiles[index].id;
            (AuditedVault {
                scope: &state.audit,
            })
            .delete(id)?;
            state.settings.profiles[index].has_saved_credentials = false;
            state.persist()
        })();
        match result {
            Ok(()) => {
                app.set_has_saved(false);
                app.set_use_saved(false);
                app.set_remember_password(false);
                model(&app, &forget_state.borrow());
                app.set_status(
                    "Saved login removed. This Mac's address and login method can be changed."
                        .into(),
                );
            }
            Err(error) => notify(&app, error),
        }
    });
    let weak = app.as_weak();
    let preference_state = state.clone();
    app.on_save_preferences(move || {
        if let Some(app) = weak.upgrade()
            && let Err(error) = preferences(&app, &preference_state)
        {
            notify(&app, error);
        }
    });
    let weak = app.as_weak();
    let scroll_speed_state = state.clone();
    app.on_scroll_speed_changed(move || {
        let Some(app) = weak.upgrade() else { return };
        let result = (|| -> Result<()> {
            let percent = input::validate_scroll_speed(app.get_scroll_speed().round() as u16)?;
            let mut state = scroll_speed_state.borrow_mut();
            if state.settings.scroll_speed_percent != percent {
                state.settings.scroll_speed_percent = percent;
                state.settings_persist_at = Some(Instant::now() + Duration::from_millis(300));
            }
            Ok(())
        })();
        if let Err(error) = result {
            notify(&app, error);
        }
    });
    let weak = app.as_weak();
    let layout_state = state.clone();
    app.on_canvas_resized(move || {
        if let Some(app) = weak.upgrade()
            && let Err(error) = refresh_layout(&app, &layout_state)
        {
            notify(&app, error);
        }
    });
    let weak = app.as_weak();
    let refresh_state = state.clone();
    app.on_refresh_desktop(move || {
        if let Some(app) = weak.upgrade() {
            let state = refresh_state.borrow();
            if let Some(size) = state.source_size
                && let Err(error) = state.send(Command::Refresh {
                    size,
                    incremental: false,
                })
            {
                notify(&app, error);
            }
        }
    });
    let weak = app.as_weak();
    let mission_control_state = state.clone();
    app.on_mission_control(move || {
        let Some(app) = weak.upgrade() else { return };
        if !app.get_connected() || app.get_modal_open() {
            return;
        }
        let mut state = mission_control_state.borrow_mut();
        if let Err(error) = open_mission_control(&app, &mut state) {
            notify(&app, error);
        }
    });
    let weak = app.as_weak();
    let fullscreen_state = state.clone();
    app.on_fullscreen_requested(move || {
        if let Some(app) = weak.upgrade() {
            let fullscreen = !app.window().is_fullscreen();
            app.set_fullscreen_reveal_hovered(false);
            app.set_immersive(fullscreen);
            app.window().set_fullscreen(fullscreen);
            if app.get_connected() {
                app.invoke_focus_canvas();
            }
            if let Err(error) = fullscreen_state.borrow().audit.event(
                "application.fullscreen.changed",
                Level::Info,
                json!({"ui.fullscreen":fullscreen}),
            ) {
                notify(&app, error);
            }
        }
    });
    let weak = app.as_weak();
    let release_state = state.clone();
    app.on_release_input(move || {
        if let Some(app) = weak.upgrade()
            && let Err(error) = release_state.borrow_mut().release()
        {
            notify(&app, error);
        }
    });
    let weak = app.as_weak();
    let drop_state = state.clone();
    app.window().on_winit_window_event(move |window, event| {
        let Some(app) = weak.upgrade() else {
            return EventResult::Propagate;
        };
        match event {
            WindowEvent::CursorMoved { position, .. } if app.get_immersive() => {
                app.set_fullscreen_reveal_hovered(over_fullscreen_reveal_area(window, *position));
            }
            WindowEvent::CursorLeft { .. } | WindowEvent::Focused(false) if app.get_immersive() => {
                app.set_fullscreen_reveal_hovered(false);
            }
            WindowEvent::DroppedFile(path) => {
                if let Err(error) = drop_windows_file(&app, &drop_state.borrow(), path) {
                    notify(&app, error);
                }
            }
            _ => {}
        }
        EventResult::Propagate
    });
    let weak = app.as_weak();
    let pointer_state = state.clone();
    app.on_pointer_event(move |x, y, event| {
        let Some(app) = weak.upgrade() else { return };
        let result = (|| -> Result<()> {
            let mut state = pointer_state.borrow_mut();
            let Some(viewport) = state.viewport else {
                return Ok(());
            };
            if event.kind == PointerEventKind::Cancel {
                return state.release();
            }
            let button = match event.button {
                PointerEventButton::Left => 1,
                PointerEventButton::Middle => 2,
                PointerEventButton::Right => 4,
                _ => 0,
            };
            if let Some((x, y)) = viewport.to_remote(x, y, state.buttons != 0) {
                if event.kind == PointerEventKind::Move {
                    state.pending_pointer = Some((x, y));
                } else if button != 0 {
                    state.flush_pointer()?;
                    if event.kind == PointerEventKind::Down {
                        state.buttons |= button;
                    }
                    if event.kind == PointerEventKind::Up {
                        if button == 1 {
                            state.remote_drag_name = None;
                        }
                        state.buttons &= !button;
                    }
                    state.pointer = (x, y);
                    state.send(Command::Pointer {
                        x,
                        y,
                        buttons: state.buttons,
                    })?;
                }
            }
            Ok(())
        })();
        if let Err(error) = result {
            notify(&app, error);
        }
    });
    let weak = app.as_weak();
    let wheel_state = state.clone();
    app.on_wheel_event(move |x, y, event| {
        let Some(app) = weak.upgrade() else { return };
        let result = (|| -> Result<()> {
            let mut state = wheel_state.borrow_mut();
            let Some(viewport) = state.viewport else {
                return Ok(());
            };
            let Some((x, y)) = viewport.to_remote(x, y, false) else {
                return Ok(());
            };
            state.flush_pointer()?;
            state.pointer = (x, y);
            let input = state
                .scroll_scale
                .with_speed(state.settings.scroll_speed_percent)
                .with_reverse(state.settings.reverse_scroll)
                .input(x, y, state.buttons, event.delta_x, event.delta_y)?;
            state.send(Command::Wheel(input))
        })();
        if let Err(error) = result {
            notify(&app, error);
        }
    });
    let weak = app.as_weak();
    let key_state = state.clone();
    app.on_keyboard_event(move |event, down| {
        let Some(app) = weak.upgrade() else {
            return false;
        };
        if !app.get_connected() || app.get_modal_open() {
            return false;
        }
        let result = (|| -> Result<()> {
            let mut state = key_state.borrow_mut();
            let symbol = keysym(event.text.as_str());
            let windows_modifiers = input::WindowsModifiers {
                shift: event.modifiers.shift,
                control: event.modifiers.control,
                alt: event.modifiers.alt,
                windows: event.modifiers.meta,
            };
            match state.mission_control_shortcut.handle(
                symbol,
                windows_modifiers,
                down,
                event.repeat,
            ) {
                input::ShortcutAction::TriggerMissionControl => {
                    state.flush_pointer()?;
                    state.release_remote()?;
                    state.send(Command::MissionControl)?;
                    return Ok(());
                }
                input::ShortcutAction::Swallow => return Ok(()),
                input::ShortcutAction::Forward => (),
            }
            state.flush_pointer()?;
            if down
                && app.get_clipboard_shared()
                && (event.modifiers.meta || (event.modifiers.control && app.get_ctrl_as_command()))
                && !event.modifiers.alt
            {
                match event.text.as_str() {
                    "v" | "V" => paste_windows(&app, &mut state, false)?,
                    "c" | "C" | "x" | "X"
                        if state.session.as_ref().is_some_and(Session::uses_hevc) =>
                    {
                        state.clipboard_copy_until =
                            Some((Instant::now() + Duration::from_secs(2), native::sequence()));
                    }
                    _ => (),
                }
            }
            // A word key keeps Option while it is held, so its auto-repeat and release match.
            let word_key = if down {
                symbol.is_some_and(input::word_edit_key)
            } else {
                state.keys.values().copied().any(input::word_edit_key)
            };
            let modifiers = input::mac_modifiers(
                windows_modifiers,
                app.get_ctrl_as_command(),
                app.get_word_editing(),
                word_key,
            );
            for (index, keysym) in [input::SHIFT, input::CONTROL, input::OPTION, input::COMMAND]
                .into_iter()
                .enumerate()
            {
                if state.modifiers[index] != modifiers[index] {
                    state.send(Command::Key {
                        keysym,
                        down: modifiers[index],
                    })?;
                    state.modifiers[index] = modifiers[index];
                }
            }
            if let Some(symbol) = symbol {
                let identifier = if symbol <= 255 {
                    char::from_u32(symbol)
                        .unwrap_or('\0')
                        .to_ascii_lowercase()
                        .to_string()
                } else {
                    event.text.to_string()
                };
                if down {
                    state.keys.insert(identifier, symbol);
                    state.send(Command::Key {
                        keysym: symbol,
                        down: true,
                    })?;
                } else if let Some(symbol) = state.keys.remove(&identifier) {
                    state.send(Command::Key {
                        keysym: symbol,
                        down: false,
                    })?;
                }
            }
            Ok(())
        })();
        if let Err(error) = result {
            notify(&app, error);
        }
        true
    });
    let weak = app.as_weak();
    let audio_state = state.clone();
    app.on_audio_changed(move || {
        let Some(app) = weak.upgrade() else { return };
        let result = (|| -> Result<()> {
            let volume = app.get_audio_volume();
            if !volume.is_finite() || !(0.0..=100.0).contains(&volume) {
                return Err(Error::Configuration(
                    "Audio volume must be between 0 and 100".into(),
                ));
            }
            let settings = maccanvas::audio::Settings {
                muted: app.get_audio_muted(),
                volume: volume.round() as u8,
            };
            settings.validate()?;
            let mut state = audio_state.borrow_mut();
            state.settings.audio = settings;
            state.settings_persist_at = Some(Instant::now() + Duration::from_millis(300));
            if let Some(session) = &state.session
                && session.uses_hevc()
            {
                session.send(Command::Audio(settings))?;
            }
            Ok(())
        })();
        if let Err(error) = result {
            notify(&app, error);
        }
    });
    let weak = app.as_weak();
    let install_audio_state = state.clone();
    app.on_audio_install(move || {
        let Some(app) = weak.upgrade() else { return };
        let result = (|| -> Result<()> {
            let mut state = install_audio_state.borrow_mut();
            if state.audio_install.is_some() || state.updater.installing {
                return Err(Error::Configuration(
                    "Wait for the current installation to finish".into(),
                ));
            }
            let scope = state.audit.clone();
            scope.critical(
                "component.audio.install.requested",
                Level::Info,
                json!({
                    "artifact.hash.sha256":audio_codec_tool::SHA256,
                    "artifact.size":audio_codec_tool::size(),
                }),
            )?;
            let (sender, receiver) = mpsc::channel();
            let _worker = std::thread::Builder::new()
                .name("maccanvas-audio-install".into())
                .spawn(move || {
                    let result = maccanvas::audio::install_codec(&scope);
                    if sender.send(result).is_err() {
                        eprintln!("MacCanvas audio installer window closed");
                    }
                })?;
            state.audio_install = Some(receiver);
            app.set_audio_installing(true);
            app.set_audio_status("Downloading and verifying the audio codec...".into());
            Ok(())
        })();
        if let Err(error) = result {
            notify(&app, error);
        }
    });
    let weak = app.as_weak();
    let retry_audio_state = state.clone();
    app.on_audio_retry(move || {
        let Some(app) = weak.upgrade() else { return };
        let result = (|| -> Result<()> {
            if !app.get_connected() || !app.get_hevc_active() {
                return Err(Error::Configuration(
                    "Connect with HEVC before retrying audio".into(),
                ));
            }
            let settings = retry_audio_state.borrow().settings.streaming;
            apply_streaming(&app, &retry_audio_state, settings, true)
        })();
        if let Err(error) = result {
            notify(&app, error);
        }
    });
    files_ui::wire(&app, state.clone());
    let timer = slint::Timer::default();
    let weak = app.as_weak();
    let timer_state = state.clone();
    timer.start(
        slint::TimerMode::Repeated,
        Duration::from_millis(16),
        move || {
            let Some(app) = weak.upgrade() else { return };
            if let Err(error) = tick_updates(&app, &timer_state) {
                app.set_update_status(error.to_string().into());
                app.set_update_banner(true);
            }
            if let Err(error) = tick_audio(&app, &timer_state) {
                notify(&app, error);
            }
            for (generation, event) in receiver.try_iter() {
                if generation != timer_state.borrow().generation {
                    continue;
                }
                match event {
                    Event::Retrying { attempt, delay } => {
                        let message = if delay.is_zero() {
                            format!("Retrying connection (attempt {attempt})... Cancel to stop.")
                        } else {
                            format!(
                                "Connection not ready. Retrying in {}s (attempt {attempt}); Cancel to stop.",
                                delay.as_secs(),
                            )
                        };
                        app.set_status(message.into());
                    }
                    Event::Connected {
                        profile,
                        server_name,
                        credentials_saved,
                    } => {
                        let saved = {
                            let mut state = timer_state.borrow_mut();
                            if credentials_saved {
                                state.connection_credentials = Some(CredentialSource::Saved);
                            }
                            state.reconnect_attempt = 0;
                            state.connection_profile = Some(profile.clone());
                            let index = state.settings.record_connection(profile.clone());
                            state.selected = Some(index);
                            state.persist()
                        };
                        app.set_connecting(false);
                        app.set_connected(true);
                        let hevc = timer_state.borrow().session.as_ref().is_some_and(Session::uses_hevc);
                        app.set_hevc_active(hevc);
                        app.set_clipboard_shared(timer_state.borrow().settings.clipboard_for(hevc));
                        app.set_status(
                            format!("Connected to {} ({server_name})", profile.name).into(),
                        );
                        app.set_has_saved(profile.has_saved_credentials);
                        app.set_use_saved(profile.has_saved_credentials);
                        model(&app, &timer_state.borrow());
                        if let Err(error) = saved {
                            notify(&app, error);
                        }
                        app.set_editor_open(false);
                        app.invoke_focus_canvas();
                        let restart_audio = {
                            let mut state = timer_state.borrow_mut();
                            std::mem::take(&mut state.audio_restart)
                        };
                        if restart_audio && hevc {
                            let settings = timer_state.borrow().settings.streaming;
                            if let Err(error) = apply_streaming(&app, &timer_state, settings, true) {
                                notify(&app, error);
                            }
                        }
                    }
                    Event::Warning(message) => notify(&app, message),
                    Event::Notice { title, detail } => {
                        app.set_notice_title(title.into());
                        app.set_notice_text(detail.into());
                        if app.get_connecting() {
                            app.set_status(
                                "Network dropped large UDP bursts; lowering HEVC bitrate to connect..."
                                    .into(),
                            );
                        }
                    }
                    Event::FileTransfer(message) => app.set_status(message.into()),
                    Event::RemoteFileDrag(name) => {
                        let mut state = timer_state.borrow_mut();
                        state.remote_drag_name = name.filter(|_| state.buttons & 1 != 0);
                    }
                    Event::Cursor { update, point_scale } => {
                        app.set_remote_cursor_scale(point_scale);
                        match update {
                            maccanvas::apple_hps::cursor::Update::Image(cursor) => {
                                let mut pixels = SharedPixelBuffer::<Rgba8Pixel>::new(
                                    u32::from(cursor.width), u32::from(cursor.height),
                                );
                                pixels.make_mut_bytes().copy_from_slice(&cursor.rgba);
                                app.set_remote_cursor_image(slint::Image::from_rgba8(pixels));
                                app.set_remote_cursor_width(f32::from(cursor.width));
                                app.set_remote_cursor_height(f32::from(cursor.height));
                                app.set_remote_cursor_hotspot_x(f32::from(cursor.hotspot_x));
                                app.set_remote_cursor_hotspot_y(f32::from(cursor.hotspot_y));
                                app.set_remote_cursor_hidden(false);
                                app.set_remote_cursor_ready(true);
                            }
                            maccanvas::apple_hps::cursor::Update::Hidden => {
                                app.set_remote_cursor_ready(false);
                                app.set_remote_cursor_hidden(true);
                            }
                        }
                    }
                    Event::Audio(status) => {
                        let missing = matches!(status, maccanvas::audio::Status::CodecMissing(_));
                        app.set_audio_codec_missing(missing);
                        let description = match status {
                            maccanvas::audio::Status::Waiting => "Waiting for Mac audio...".to_owned(),
                            maccanvas::audio::Status::CodecMissing(message) => message,
                            maccanvas::audio::Status::Playing => "Mac system audio - 48 kHz stereo".to_owned(),
                            maccanvas::audio::Status::Unavailable(message) => {
                                notify(&app, &message);
                                message
                            }
                        };
                        app.set_audio_status(description.into());
                    }
                    Event::Error(message) => notify(&app, message),
                    Event::Disconnected { reconnect } => {
                        if let Err(error) = connection_ended(&app, &timer_state, reconnect) {
                            notify(&app, error);
                        }
                    }
                }
            }
            let result = (|| -> Result<()> {
                {
                    let mut state = timer_state.borrow_mut();
                    while let Some(index) = state.retired.iter().position(Session::is_finished) {
                        if let Err(error) = state.retired.remove(index).finish() {
                            state.reconnect = None;
                            state.reconnect_attempt = 0;
                            app.set_connecting(false);
                            return Err(error);
                        }
                    }
                    if let Some(error) = state.audit.audit().failure()
                        && !state.audit_reported
                    {
                        state.audit_reported = true;
                        let closed = state.session.as_ref().map(Session::close).transpose();
                        state.reconnect = None;
                        state.reconnect_attempt = 0;
                        state.connection_credentials = None;
                        app.set_connecting(false);
                        state.files.stop(&app);
                        let mut message = format!("Security logging failed. Connections are disabled until MacCanvas is restarted. {error}");
                        if let Err(error) = closed { message.push_str(&format!(" Socket cleanup also reported: {error}")); }
                        app.set_audit_error(message.clone().into());
                        notify(&app, Error::Audit(message));
                    }
                }
                tick_reconnect(&app, &timer_state, &events)?;
                tick_clipboard(&app, &mut timer_state.borrow_mut())?;
                files_ui::tick(&app,&mut timer_state.borrow_mut())?;
                tick_video(&app, &timer_state)?;
                confine_pointer(&app, &mut timer_state.borrow_mut())?;
                let explorer_drag = begin_explorer_drag(&app, &mut timer_state.borrow_mut())?;
                if let Some(drag) = explorer_drag {
                    let weak = app.as_weak();
                    slint::Timer::single_shot(Duration::ZERO, move || {
                        // OLE runs a nested Windows message loop. The viewer
                        // state is no longer borrowed when that loop starts.
                        if let Err(error) = drag.run()
                            && let Some(app) = weak.upgrade()
                        {
                            notify(&app, format!("Windows could not complete the file drag. {error}"));
                        }
                    });
                }
                if app.get_connected() {
                    let mut state = timer_state.borrow_mut();
                    state.flush_pointer()?;
                }
                let mut state = timer_state.borrow_mut();
                let now = Instant::now();
                if now.saturating_duration_since(state.theme_checked) >= Duration::from_secs(1) {
                    app.set_dark_theme(match preview_theme {
                        Some(dark) => dark,
                        None => theme::system_dark()?,
                    });
                    app.set_motion_enabled(theme::motion_enabled()?);
                    app.set_glass_enabled(theme::glass_enabled()?);
                    state.scroll_scale = input::ScrollScale::system()?;
                    state.theme_checked = now;
                    app.set_pulse(!app.get_pulse());
                }
                if let Some(counters) = state
                    .session
                    .as_ref()
                    .map(|session| session.counters.clone())
                {
                    let adapter = counters
                        .decoder_adapter
                        .lock()
                        .map_err(|_| Error::Display("Decoder adapter information is unavailable".into()))?
                        .clone();
                    if let Some((summary, details)) = describe_stream(
                        counters.encoding.load(Ordering::Relaxed),
                        counters.decoder.load(Ordering::Relaxed),
                        &adapter,
                        counters.adapted_bitrate_bps.load(Ordering::Relaxed),
                        state.settings.streaming,
                    ) {
                        app.set_active_encoding(summary.into());
                        app.set_encoding_details(details.into());
                    }
                    let (ssh_received,ssh_sent) = state.files.network();
                    let combined = telemetry::Counters::default();
                    combined.received.store(counters.received.load(Ordering::Relaxed).saturating_add(ssh_received),Ordering::Relaxed);
                    combined.sent.store(counters.sent.load(Ordering::Relaxed).saturating_add(ssh_sent),Ordering::Relaxed);
                    if let Some(sample) = state.monitor.sample(&combined, now) {
                        app.set_download_rate(telemetry::rate(sample.download_bps).into());
                        app.set_upload_rate(telemetry::rate(sample.upload_bps).into());
                        app.set_fps_text(format!("{:.0} FPS", sample.fps).into());
                        let bars = state
                            .monitor
                            .bars()
                            .into_iter()
                            .map(|(download, upload)| TrafficBar { download, upload })
                            .collect::<Vec<_>>();
                        app.set_traffic(ModelRc::from(Rc::new(VecModel::from(bars))));
                        if now.saturating_duration_since(state.network_logged) >= Duration::from_secs(60) {
                            if state.session.is_some() {
                                state.audit.event("application.network.summary", Level::Info, json!({
                                    "network.protocol.name":"rfb+ssh",
                                    "vnc.session.generation":state.generation,
                                    "network.io.received":combined.received.load(Ordering::Relaxed),
                                    "network.io.sent":combined.sent.load(Ordering::Relaxed),
                                    "network.receive.bits_per_second":sample.download_bps,
                                    "network.send.bits_per_second":sample.upload_bps,
                                    "rfb.displayed.fps":sample.fps, "rfb.encoding":counters.encoding.load(Ordering::Relaxed),
                                }))?;
                            }
                            state.network_logged = now;
                        }
                    }
                }
                Ok(())
            })();
            if let Err(error) = result {
                notify(&app, error);
            }
        },
    );
    let ran = app.run();
    // Never leave the Windows pointer trapped after the window closes.
    if let Err(error) = release_pointer_clip(&mut state.borrow_mut().pointer_clip) {
        eprintln!("MacCanvas pointer release failed: {error}");
    }
    if let Err(error) = ran {
        let error = Error::Display(error.to_string());
        let mut attributes = maccanvas::audit::error_attributes(&error);
        attributes["media.renderer"] = json!(requested_renderer);
        notification_audit.critical("application.window.failed", Level::Error, attributes)?;
        return Err(error);
    }
    let save_pending = state.borrow_mut().settings_persist_at.take().is_some();
    if save_pending {
        state.borrow().persist()?;
    }
    state.borrow_mut().files.stop(&app);
    if let Some(session) = state.borrow_mut().session.take() {
        session.finish()?;
    }
    state.borrow_mut().files.finish(&app)?;
    for session in std::mem::take(&mut state.borrow_mut().retired) {
        session.finish()?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gpu_probe_logging_records_outcomes_without_environment_values_or_error_payloads() {
        let directory = tempfile::tempdir().unwrap();
        let mut guard = maccanvas::audit::Audit::start(directory.path().join("audit")).unwrap();
        let scope = guard.audit().scope(json!({}));
        let choices = Ok(maccanvas::render::gpu::Choices {
            windows: Some("Windows GPU".into()),
            integrated: Some("Integrated GPU".into()),
            dedicated: Some("Dedicated GPU".into()),
            decoder_override: Some("PRIVATE_OVERRIDE_VALUE".into()),
        });
        log_gpu_choices(&scope, &choices).unwrap();
        log_gpu_choices(&scope, &Err(Error::Display("PRIVATE_ERROR_PAYLOAD".into()))).unwrap();
        guard.shutdown().unwrap();

        let text = std::fs::read_to_string(guard.audit().path()).unwrap();
        assert!(!text.contains("PRIVATE_OVERRIDE_VALUE"));
        assert!(!text.contains("PRIVATE_ERROR_PAYLOAD"));
        let records = text
            .lines()
            .map(|line| serde_json::from_str::<serde_json::Value>(line).unwrap())
            .filter(|record| {
                record["event_name"]
                    .as_str()
                    .unwrap()
                    .starts_with("application.gpu.choices")
            })
            .collect::<Vec<_>>();
        assert_eq!(records.len(), 2);
        assert_eq!(
            records[0]["attributes"]["gpu.windows.adapter.name"],
            "Windows GPU"
        );
        assert_eq!(
            records[0]["attributes"]["gpu.integrated.adapter.name"],
            "Integrated GPU"
        );
        assert_eq!(
            records[0]["attributes"]["gpu.dedicated.adapter.name"],
            "Dedicated GPU"
        );
        assert_eq!(records[0]["attributes"]["gpu.decoder.override"], true);
        assert_eq!(records[1]["event_name"], "application.gpu.choices.failed");
        assert_eq!(records[1]["severity_text"], "WARN");
        assert_eq!(records[1]["attributes"]["error.type"], "display");
    }

    #[test]
    fn wrapped_shortcut_hint_keeps_a_clear_gap_before_the_pointer_option_at_windows_scaling() {
        use slint::{
            PhysicalSize, Rgb8Pixel,
            platform::{
                Platform, WindowAdapter, WindowEvent,
                software_renderer::{MinimalSoftwareWindow, RepaintBufferType},
                update_timers_and_animations,
            },
        };

        struct Headless(Rc<MinimalSoftwareWindow>);
        impl Platform for Headless {
            fn create_window_adapter(
                &self,
            ) -> std::result::Result<Rc<dyn WindowAdapter>, slint::PlatformError> {
                Ok(self.0.clone())
            }
        }
        let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
        slint::platform::set_platform(Box::new(Headless(window.clone()))).unwrap();
        let app = App::new().unwrap();
        app.show().unwrap();
        app.set_motion_enabled(false);
        app.set_dark_theme(true);
        app.set_editor_open(false);
        let checked = Rgb8Pixel::new(10, 132, 255);
        for scale in [1.5, 1.0, 2.0] {
            window.dispatch_event(WindowEvent::ScaleFactorChanged {
                scale_factor: scale,
            });
            let width = (1240.0 * scale) as usize;
            let height = (900.0 * scale) as usize;
            window.set_size(PhysicalSize::new(width as u32, height as u32));
            update_timers_and_animations();
            let mut pixels = vec![Rgb8Pixel::default(); width * height];
            window.request_redraw();
            assert!(window.draw_if_needed(|renderer| {
                renderer.render(&mut pixels, width);
            }));
            let x = (62.0 * scale) as usize;
            let word_top = (0..height)
                .find(|&y| pixels[y * width + x] == checked)
                .unwrap();
            let text = |y: usize| {
                &pixels[y * width + (84.0 * scale) as usize..y * width + (310.0 * scale) as usize]
            };
            let start = word_top + (30.0 * scale).ceil() as usize;
            let mut lines: Vec<(usize, usize)> = Vec::new();
            for y in start..height {
                if text(y)
                    .iter()
                    .any(|pixel| pixel.r.max(pixel.g).max(pixel.b) > 100)
                {
                    if let Some(line) = lines.last_mut()
                        && line.1 + 1 == y
                    {
                        line.1 = y;
                    } else {
                        lines.push((y, y));
                    }
                }
            }
            assert!(
                lines.len() >= 3,
                "two hint lines followed by the pointer label"
            );
            let hint_bottom = lines[1].1;
            let pointer_top = lines[2].0;
            let gap = (pointer_top - hint_bottom - 1) as f32 / scale;
            assert!(
                (12.0..=16.0).contains(&gap),
                "the wrapped hint needs a compact 12-16 logical pixel gap: {gap}px at {scale}x"
            );
        }
    }

    #[test]
    fn home_connects_to_a_known_mac_and_only_offers_new_connection_for_an_empty_history() {
        use slint::{
            LogicalPosition, PhysicalSize, Rgb8Pixel,
            platform::{
                Platform, PointerEventButton, WindowAdapter, WindowEvent,
                software_renderer::{MinimalSoftwareWindow, RepaintBufferType},
                update_timers_and_animations,
            },
        };
        use std::cell::Cell;

        struct Headless(Rc<MinimalSoftwareWindow>);
        impl Platform for Headless {
            fn create_window_adapter(
                &self,
            ) -> std::result::Result<Rc<dyn WindowAdapter>, slint::PlatformError> {
                Ok(self.0.clone())
            }
        }
        let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
        slint::platform::set_platform(Box::new(Headless(window.clone()))).unwrap();
        let app = App::new().unwrap();
        app.show().unwrap();
        window.set_size(PhysicalSize::new(1280, 720));
        app.set_motion_enabled(false);
        let new_requests = Rc::new(Cell::new(0));
        let count = new_requests.clone();
        app.on_new_machine(move || count.set(count.get() + 1));
        let reconnects = Rc::new(Cell::new(0));
        let count = reconnects.clone();
        app.on_reconnect_last(move || count.set(count.get() + 1));
        let draw = || {
            update_timers_and_animations();
            let mut pixels = vec![Rgb8Pixel::default(); 1280 * 720];
            window.request_redraw();
            assert!(window.draw_if_needed(|renderer| {
                renderer.render(&mut pixels, 1280);
            }));
        };
        let click = || {
            let position = LogicalPosition::new(640.0, 92.0 + app.get_canvas_height() / 2.0 + 80.0);
            let button = PointerEventButton::Left;
            window.dispatch_event(WindowEvent::PointerPressed { position, button });
            window.dispatch_event(WindowEvent::PointerReleased { position, button });
        };

        for (name, saved, expected) in [
            ("", false, (1, 0)),
            ("Mac mini", false, (1, 1)),
            ("Mac mini", true, (1, 2)),
        ] {
            app.set_sidebar_open(false);
            app.set_last_connection_name(name.into());
            app.set_last_connection_detail("mini.local:5900".into());
            app.set_last_connection_saved(saved);
            draw();
            click();
            assert_eq!(
                (new_requests.get(), reconnects.get()),
                expected,
                "{name}, saved={saved}"
            );
        }
        app.set_connecting(true);
        draw();
        click();
        assert_eq!(
            (new_requests.get(), reconnects.get()),
            (1, 2),
            "no duplicate connection"
        );
    }

    #[test]
    fn fullscreen_keeps_the_picture_and_changes_layout_without_a_sidebar_animation() {
        use slint::{
            PhysicalSize, Rgb8Pixel,
            platform::{
                Platform, WindowAdapter,
                software_renderer::{MinimalSoftwareWindow, RepaintBufferType},
                update_timers_and_animations,
            },
        };
        use std::cell::Cell;

        struct Headless(Rc<MinimalSoftwareWindow>, Rc<Cell<Duration>>);
        impl Platform for Headless {
            fn create_window_adapter(
                &self,
            ) -> std::result::Result<Rc<dyn WindowAdapter>, slint::PlatformError> {
                Ok(self.0.clone())
            }

            fn duration_since_start(&self) -> Duration {
                self.1.get()
            }
        }

        let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
        let clock = Rc::new(Cell::new(Duration::ZERO));
        slint::platform::set_platform(Box::new(Headless(window.clone(), clock.clone()))).unwrap();
        let app = App::new().unwrap();
        app.show().unwrap();
        window.set_size(PhysicalSize::new(1280, 720));
        app.set_motion_enabled(true);
        app.set_connected(true);
        app.set_notice_title("Lowered HEVC bitrate to 5.00 Mbps".into());
        app.set_notice_text("Network dropped large UDP bursts.".into());
        let video = Rgb8Pixel::new(50, 100, 150);
        let mut frame = SharedPixelBuffer::new(2, 2);
        frame.make_mut_slice().fill(video);
        app.set_frame_image(slint::Image::from_rgb8(frame));

        let weak = app.as_weak();
        app.on_canvas_resized(move || {
            if let Some(app) = weak.upgrade() {
                app.set_draw_width(app.get_canvas_width());
                app.set_draw_height(app.get_canvas_height());
            }
        });
        let draw = || {
            update_timers_and_animations();
            let size = window.size();
            let mut pixels = vec![Rgb8Pixel::default(); (size.width * size.height) as usize];
            window.request_redraw();
            assert!(window.draw_if_needed(|renderer| {
                renderer.render(&mut pixels, size.width as usize);
            }));
            pixels
        };
        draw();
        let windowed = (app.get_canvas_width(), app.get_canvas_height());
        app.set_immersive(true);
        for elapsed in [0, 16, 100, 200] {
            clock.set(Duration::from_millis(elapsed));
            let pixels = draw();
            assert_eq!(
                (app.get_canvas_width(), app.get_canvas_height()),
                (1280.0, 720.0),
                "the first full-screen picture must already fill the window at {elapsed}ms"
            );
            for x in [5, 640, 1275] {
                assert_eq!(pixels[400 * 1280 + x], video, "picture at x={x}");
            }
        }
        window.set_size(PhysicalSize::new(1600, 900));
        let pixels = draw();
        assert_eq!(
            (app.get_canvas_width(), app.get_canvas_height()),
            (1600.0, 900.0)
        );
        for x in [5, 800, 1595] {
            assert_eq!(pixels[500 * 1600 + x], video, "resized picture at x={x}");
        }
        window.set_size(PhysicalSize::new(1280, 720));
        app.set_immersive(false);
        draw();
        assert_eq!((app.get_canvas_width(), app.get_canvas_height()), windowed);
        assert!(
            app.get_sidebar_open(),
            "full screen preserves the sidebar preference"
        );

        app.set_sidebar_open(false);
        draw();
        clock.set(Duration::from_millis(300));
        draw();
        assert!(
            app.get_canvas_width() > windowed.0 && app.get_canvas_width() < 1256.0,
            "ordinary sidebar toggles still animate"
        );
        clock.set(Duration::from_millis(400));
        draw();
        assert_eq!(app.get_canvas_width(), 1256.0);
        app.set_immersive(true);
        draw();
        assert_eq!(
            (app.get_canvas_width(), app.get_canvas_height()),
            (1280.0, 720.0)
        );
        app.set_immersive(false);
        draw();
        assert_eq!(app.get_canvas_width(), 1256.0);
        assert!(!app.get_sidebar_open(), "a closed sidebar stays closed");
    }

    #[test]
    fn fullscreen_ripple_and_controls_hide_without_blocking_remote_input() {
        use slint::{
            LogicalPosition, PhysicalSize, Rgb8Pixel,
            platform::{
                Platform, PointerEventButton, WindowAdapter, WindowEvent,
                software_renderer::{MinimalSoftwareWindow, RepaintBufferType},
                update_timers_and_animations,
            },
        };
        use std::cell::Cell;

        struct Headless(Rc<MinimalSoftwareWindow>, Rc<Cell<Duration>>);

        impl Platform for Headless {
            fn create_window_adapter(
                &self,
            ) -> std::result::Result<Rc<dyn WindowAdapter>, slint::PlatformError> {
                Ok(self.0.clone())
            }

            fn duration_since_start(&self) -> Duration {
                self.1.get()
            }
        }

        let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
        let clock = Rc::new(Cell::new(Duration::ZERO));
        slint::platform::set_platform(Box::new(Headless(window.clone(), clock.clone()))).unwrap();
        let app = App::new().unwrap();
        app.show().unwrap();
        let scale = 1.25;
        window.dispatch_event(WindowEvent::ScaleFactorChanged {
            scale_factor: scale,
        });
        window.set_size(PhysicalSize::new(1280, 720));
        app.set_motion_enabled(false);
        app.set_connected(true);
        app.set_draw_width(1280.0 / scale);
        app.set_draw_height(720.0 / scale);
        let video = Rgb8Pixel::new(50, 100, 150);
        let mut frame = SharedPixelBuffer::new(2, 2);
        frame.make_mut_slice().fill(video);
        app.set_frame_image(slint::Image::from_rgb8(frame));

        let remote_presses = Rc::new(Cell::new(0));
        let presses = remote_presses.clone();
        app.on_pointer_event(move |_, _, event| {
            if event.kind == PointerEventKind::Down {
                presses.set(presses.get() + 1);
            }
        });
        let exit_requests = Rc::new(Cell::new(0));
        let requests = exit_requests.clone();
        app.on_fullscreen_requested(move || requests.set(requests.get() + 1));
        let mission_controls = Rc::new(Cell::new(0));
        let counter = mission_controls.clone();
        app.on_mission_control(move || counter.set(counter.get() + 1));

        // The top pixel row from the center outward, where the ripple meets the camera edge.
        let overlays = |controls| {
            update_timers_and_animations();
            let mut pixels = vec![Rgb8Pixel::default(); 1280 * 720];
            window.request_redraw();
            assert!(window.draw_if_needed(|renderer| {
                renderer.render(&mut pixels, 1280);
            }));
            assert_eq!(
                pixels[40 * 1280 + 25] != video,
                controls,
                "fullscreen stats"
            );
            assert_eq!(
                pixels[40 * 1280 + 1250] != video,
                controls,
                "fullscreen exit"
            );
            pixels[2 * 1280 + 640..2 * 1280 + 800].to_vec()
        };
        let reach = |row: &[Rgb8Pixel]| {
            row.iter()
                .rposition(|pixel| *pixel != video)
                .map_or(0, |last| last + 1)
        };
        let advance = |millis| clock.set(clock.get() + Duration::from_millis(millis));
        let move_to = |position: LogicalPosition| {
            let physical = position.to_physical(scale);
            app.set_fullscreen_reveal_hovered(over_fullscreen_reveal_area(
                app.window(),
                PhysicalPosition::new(f64::from(physical.x), f64::from(physical.y)),
            ));
            window.dispatch_event(WindowEvent::PointerMoved { position });
        };
        let click = |position| {
            let button = PointerEventButton::Left;
            window.dispatch_event(WindowEvent::PointerPressed { position, button });
            window.dispatch_event(WindowEvent::PointerReleased { position, button });
        };

        app.set_immersive(true);
        assert_eq!(reach(&overlays(true)), 0);
        advance(1499);
        assert_eq!(reach(&overlays(true)), 0);
        advance(1);
        let still = overlays(true);
        assert!(reach(&still) > 40, "reduced motion shows a still ripple");
        let ripple = LogicalPosition::new(512.0, 30.0);
        move_to(ripple);
        click(ripple);
        assert_eq!((remote_presses.get(), exit_requests.get()), (1, 0));
        advance(1499);
        assert_eq!(
            overlays(true),
            still,
            "reduced motion keeps the ripple still"
        );
        advance(1);
        assert_eq!(reach(&overlays(false)), 0);

        let exit = LogicalPosition::new(970.0, 30.0);
        move_to(exit);
        overlays(false);
        click(exit);
        assert_eq!((remote_presses.get(), exit_requests.get()), (2, 0));
        move_to(LogicalPosition::new(613.0, 20.0));
        overlays(false);
        move_to(LogicalPosition::new(512.0, 25.0));
        overlays(false);

        let reveal = LogicalPosition::new(608.0, 20.0);
        // Passing through the top center doesn't reveal the controls; resting there does.
        move_to(reveal);
        overlays(false);
        advance(200);
        overlays(false);
        move_to(LogicalPosition::new(700.0, 20.0));
        overlays(false);
        advance(300);
        overlays(false);
        move_to(reveal);
        overlays(false);
        advance(249);
        overlays(false);
        advance(1);
        overlays(true);
        click(reveal);
        assert_eq!((remote_presses.get(), exit_requests.get()), (3, 0));
        advance(3000);
        assert_eq!(reach(&overlays(true)), 0, "no ripple while revealed");
        move_to(exit);
        overlays(true);
        advance(3000);
        assert_eq!(reach(&overlays(true)), 0, "no ripple while on exit");
        move_to(LogicalPosition::new(512.0, 300.0));
        app.set_motion_enabled(true);
        overlays(true);
        advance(1500);
        let splash = reach(&overlays(true));
        advance(400);
        let spreading = reach(&overlays(true));
        advance(500);
        let wide = reach(&overlays(true));
        assert!(
            0 < splash && splash < spreading && spreading < wide,
            "ripple should spread outward: {splash}, {spreading}, {wide}"
        );
        advance(600);
        assert_eq!(
            reach(&overlays(true)),
            0,
            "the ripple ends as the controls start sliding away"
        );
        advance(180);
        overlays(false);

        move_to(reveal);
        overlays(false);
        advance(250);
        overlays(false);
        advance(180);
        overlays(true);
        // Hovering Mission Control keeps the full-screen HUD open; clicking it opens Mission
        // Control and hides the HUD immediately so the Mac's top Spaces bar stays clear.
        let mission_control = LogicalPosition::new(866.0, 32.0);
        move_to(mission_control);
        overlays(true);
        advance(3000);
        assert_eq!(
            reach(&overlays(true)),
            0,
            "no ripple while on Mission Control"
        );
        click(mission_control);
        assert_eq!(mission_controls.get(), 1);
        advance(180);
        overlays(false);

        move_to(reveal);
        overlays(false);
        advance(250);
        overlays(false);
        advance(180);
        overlays(true);
        move_to(exit);
        click(exit);
        assert_eq!((remote_presses.get(), exit_requests.get()), (3, 1));
    }

    #[test]
    fn narrow_windows_keep_disconnect_on_screen_and_tooltips_keep_buttons_clickable() {
        use slint::{
            LogicalPosition, PhysicalSize, Rgb8Pixel,
            platform::{
                Platform, PointerEventButton, WindowAdapter, WindowEvent,
                software_renderer::{MinimalSoftwareWindow, RepaintBufferType},
                update_timers_and_animations,
            },
        };
        use std::cell::Cell;

        struct Headless(Rc<MinimalSoftwareWindow>);
        impl Platform for Headless {
            fn create_window_adapter(
                &self,
            ) -> std::result::Result<Rc<dyn WindowAdapter>, slint::PlatformError> {
                Ok(self.0.clone())
            }
        }

        let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
        slint::platform::set_platform(Box::new(Headless(window.clone()))).unwrap();
        let app = App::new().unwrap();
        app.show().unwrap();
        app.set_motion_enabled(false);
        app.set_connected(true);
        let disconnects = Rc::new(Cell::new(0));
        let counter = disconnects.clone();
        app.on_disconnect_requested(move || counter.set(counter.get() + 1));
        let full_screens = Rc::new(Cell::new(0));
        let counter = full_screens.clone();
        app.on_fullscreen_requested(move || counter.set(counter.get() + 1));
        let mission_controls = Rc::new(Cell::new(0));
        let counter = mission_controls.clone();
        app.on_mission_control(move || counter.set(counter.get() + 1));
        let click = |x| {
            let position = LogicalPosition::new(x, 46.0);
            let button = PointerEventButton::Left;
            window.dispatch_event(WindowEvent::PointerPressed { position, button });
            window.dispatch_event(WindowEvent::PointerReleased { position, button });
        };

        for (round, hevc) in [false, true].into_iter().enumerate() {
            app.set_hevc_active(hevc);
            window.set_size(PhysicalSize::new(820, 560));
            update_timers_and_animations();
            let mut pixels = vec![Rgb8Pixel::default(); 820 * 560];
            window.request_redraw();
            window.draw_if_needed(|renderer| {
                renderer.render(&mut pixels, 820);
            });
            // At the minimum width, the toolbar's right end must still be Disconnect, with
            // Full screen, Refresh, and Mission Control (each with a tooltip) just before it.
            click(780.0);
            assert_eq!(disconnects.get(), round + 1, "Disconnect, hevc: {hevc}");
            click(678.0);
            assert_eq!(full_screens.get(), round + 1, "Full screen, hevc: {hevc}");
            click(590.0);
            assert_eq!(
                mission_controls.get(),
                round + 1,
                "Mission Control, hevc: {hevc}"
            );
        }
    }

    #[test]
    fn status_line_and_gpu_choices_read_as_plain_words() {
        let view = |source: (u32, u32), canvas: (f32, f32), enlarge| {
            let source = Extent::new(source.0, source.1).unwrap();
            Viewport::fit_to(source, canvas.0, canvas.1, 1.0, enlarge).unwrap()
        };
        let line = |viewport, gpu| describe_view(viewport, gpu).0;
        assert_eq!(
            line(view((3840, 2160), (1920.0, 1080.0), false), true),
            "Mac screen 3840 × 2160, scaled to 50%"
        );
        assert_eq!(
            line(view((1280, 720), (1920.0, 1080.0), false), true),
            "Mac screen 1280 × 720, actual size"
        );
        let enlarged = describe_view(view((1280, 720), (1920.0, 1080.0), true), false);
        assert_eq!(enlarged.0, "Mac screen 1280 × 720, enlarged to 150%");
        assert!(enlarged.1.contains("1920 × 1080") && enlarged.1.contains("Lanczos"));
        // Nearly full size still reads as scaled, never as 100%.
        assert_eq!(
            line(view((3840, 2160), (3839.0, 2160.0), false), true),
            "Mac screen 3840 × 2160, scaled to 99%"
        );

        let hevc = maccanvas::apple_hps::COUNTER_ENCODING;
        let settings = StreamSettings::default();
        let (summary, details) =
            describe_stream(hevc, 2, "Intel(R) UHD Graphics", 0, settings).unwrap();
        assert_eq!(
            summary,
            "HEVC video up to 60 FPS, decoded by Intel(R) UHD Graphics"
        );
        assert!(details.contains("the GPU Windows chooses") && details.contains("Direct3D 11"));
        let (adapted_summary, adapted_details) =
            describe_stream(hevc, 2, "Intel(R) UHD Graphics", 5_000_000, settings).unwrap();
        assert_eq!(
            adapted_summary,
            "HEVC video up to 60 FPS (5.00 Mbps), decoded by Intel(R) UHD Graphics"
        );
        assert!(adapted_details.contains("WireGuard/VPN") && adapted_details.contains("5.00 Mbps"));
        let dedicated = StreamSettings {
            decoder_gpu: DecoderGpu::Dedicated,
            ..settings
        };
        let nvidia = describe_stream(hevc, 1, "NVIDIA", 0, dedicated).unwrap().1;
        assert!(nvidia.contains("dedicated GPU") && nvidia.contains("NVDEC"));
        assert_eq!(
            describe_stream(hevc, 0, "", 0, settings).unwrap().0,
            "HEVC video up to 60 FPS, decoded in software"
        );
        let vnc = StreamSettings {
            encoding: Encoding::Zrle,
            max_fps: 30,
            ..settings
        };
        assert_eq!(
            describe_stream(16, 0, "", 0, vnc).unwrap().0,
            "Standard VNC, ZRLE compression, up to 30 updates/s"
        );
        assert!(
            describe_stream(1, 0, "", 0, vnc).is_none(),
            "CopyRect keeps the current wording"
        );
        assert_eq!(
            describe_stream(i32::MIN, 0, "", 0, settings).unwrap().0,
            "Waiting for the first picture"
        );
        assert_eq!(
            settings_text(settings),
            "High Performance HEVC  ·  up to 60 FPS  ·  adaptive bitrate  ·  decoding GPU: Automatic"
        );

        use maccanvas::render::gpu::Choices;
        let hybrid = Choices {
            windows: Some("Intel(R) UHD Graphics".into()),
            integrated: Some("Intel(R) UHD Graphics".into()),
            dedicated: Some("NVIDIA GeForce RTX 4090 Laptop GPU".into()),
            decoder_override: None,
        };
        let labels = |choices: &Choices| {
            let (options, note) = gpu_choice_text(choices);
            let options: Vec<String> = options.iter().map(ToString::to_string).collect();
            (options, note)
        };
        let (options, note) = labels(&hybrid);
        assert_eq!(
            options,
            [
                "Automatic (Windows chooses Intel(R) UHD Graphics)",
                "Integrated GPU: Intel(R) UHD Graphics",
                "Dedicated GPU: NVIDIA GeForce RTX 4090 Laptop GPU",
            ]
        );
        assert!(note.starts_with("Windows currently chooses Intel(R) UHD Graphics"));
        let single = Choices {
            dedicated: hybrid.integrated.clone(),
            ..hybrid.clone()
        };
        let (options, note) = labels(&single);
        assert_eq!(options[1], "Integrated GPU (power saving)");
        assert_eq!(
            note,
            "Power-saving and high-performance choices both use Intel(R) UHD Graphics. Windows currently chooses Intel(R) UHD Graphics for Automatic."
        );
        let overridden = Choices {
            decoder_override: Some("nvdec".into()),
            ..hybrid
        };
        assert!(
            labels(&overridden)
                .1
                .contains("MACCANVAS_VIDEO_DECODER=nvdec")
        );
    }

    #[test]
    fn named_modifiers_never_become_shortcut_letters() {
        use slint::platform::Key;
        for key in [
            Key::Control,
            Key::ControlR,
            Key::Shift,
            Key::ShiftR,
            Key::Alt,
            Key::AltGr,
            Key::Meta,
            Key::MetaR,
            Key::CapsLock,
        ] {
            let character: char = key.into();
            assert_eq!(keysym(&character.to_string()), None, "{key:?}");
        }
    }

    #[test]
    fn shortcut_letters_and_named_navigation_keys_keep_their_keysyms() {
        use slint::platform::Key;
        for character in ['f', 'c', 'v', 'F', 'C', 'V'] {
            assert_eq!(keysym(&character.to_string()), Some(character as u32));
        }
        for (key, symbol) in [
            (Key::Return, 0xff0d),
            (Key::Tab, 0xff09),
            (Key::Backspace, 0xff08),
            (Key::Escape, 0xff1b),
            (Key::LeftArrow, 0xff51),
            (Key::F1, 0xffbe),
        ] {
            let character: char = key.into();
            assert_eq!(keysym(&character.to_string()), Some(symbol));
        }
    }

    #[test]
    fn continuous_reconnect_backoff_is_capped_but_never_exhausted() {
        for (attempt, seconds) in [(1, 1), (2, 2), (3, 4), (4, 8), (5, 16), (6, 30)] {
            assert_eq!(reconnect_delay(attempt), Duration::from_secs(seconds));
        }
        for attempt in [7, 100, u32::MAX] {
            assert_eq!(reconnect_delay(attempt), Duration::from_secs(30));
        }
    }
}
