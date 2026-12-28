use std::{
    io::Write,
    time::{Duration, Instant},
};

use crate::{
    error::{Error, Result},
    geometry::Extent,
    streaming::StreamSettings,
};

// Slint reports one wheel notch as 60 logical pixels.
const SCROLL_PIXELS_PER_NOTCH: f64 = 60.0;
const SCROLL_BATCH: u16 = 16;
const MAX_PENDING_SCROLL: f64 = 4096.0;
const SCROLL_INTERVAL: Duration = Duration::from_millis(8);
const GLIDE_TIME_CONSTANT: f64 = 0.03;
const GESTURE_IDLE: Duration = Duration::from_millis(150);
// Keep both in sync with the "Mac scroll speed" controls and their Reset in ui/app.slint.
const SCROLL_SPEED_RANGE: std::ops::RangeInclusive<u16> = 1..=500;
pub const DEFAULT_SCROLL_SPEED: u16 = 100;

pub fn validate_scroll_speed(percent: u16) -> Result<u16> {
    if SCROLL_SPEED_RANGE.contains(&percent) {
        Ok(percent)
    } else {
        Err(Error::Configuration(format!(
            "Mac scroll speed must be between {}% and {}%",
            SCROLL_SPEED_RANGE.start(),
            SCROLL_SPEED_RANGE.end()
        )))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ScrollScale {
    horizontal: u32,
    vertical: u32,
    speed_percent: u16,
    reverse: bool,
}

impl ScrollScale {
    pub fn system() -> Result<Self> {
        use windows::Win32::UI::WindowsAndMessaging::{
            SPI_GETWHEELSCROLLCHARS, SPI_GETWHEELSCROLLLINES, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS,
            SystemParametersInfoW,
        };
        let mut horizontal = 0u32;
        let mut vertical = 0u32;
        for (setting, value) in [
            (SPI_GETWHEELSCROLLCHARS, &mut horizontal),
            (SPI_GETWHEELSCROLLLINES, &mut vertical),
        ] {
            unsafe {
                SystemParametersInfoW(
                    setting,
                    0,
                    Some((value as *mut u32).cast()),
                    SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
                )
            }
            .map_err(|error| {
                Error::Configuration(format!("Cannot read Windows wheel sensitivity: {error}"))
            })?;
        }
        Ok(Self {
            horizontal,
            vertical,
            speed_percent: DEFAULT_SCROLL_SPEED,
            reverse: false,
        })
    }

    pub fn with_speed(self, percent: u16) -> Self {
        Self {
            speed_percent: percent,
            ..self
        }
    }

    pub fn with_reverse(self, reverse: bool) -> Self {
        Self { reverse, ..self }
    }

    pub fn input(
        self,
        x: u16,
        y: u16,
        buttons: u8,
        delta_x: f32,
        delta_y: f32,
    ) -> Result<ScrollInput> {
        let notches = (
            f64::from(delta_x) / SCROLL_PIXELS_PER_NOTCH,
            f64::from(delta_y) / SCROLL_PIXELS_PER_NOTCH,
        );
        let direction = |value: f64| {
            if self.reverse && value != 0.0 {
                -value
            } else {
                value
            }
        };
        let input = ScrollInput {
            x,
            y,
            buttons,
            horizontal: direction(notches.0 * self.lines(self.horizontal)),
            vertical: direction(notches.1 * self.lines(self.vertical)),
            // Classic wheels report whole notches; touchpads and free-spinning wheels do not.
            notched: notches.0.fract() == 0.0 && notches.1.fract() == 0.0,
        };
        if !input.horizontal.is_finite() || !input.vertical.is_finite() {
            return Err(Error::Configuration("Scroll input must be finite".into()));
        }
        Ok(input)
    }

    fn lines(self, setting: u32) -> f64 {
        // RFB has no page unit; use a bounded page-like burst for that Windows preference.
        f64::from(if setting == u32::MAX { 20 } else { setting }) * f64::from(self.speed_percent)
            / 100.0
    }
}

/// Wheel input in Windows lines, positive up and left, paced by the session that sends it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ScrollInput {
    pub x: u16,
    pub y: u16,
    pub buttons: u8,
    pub horizontal: f64,
    pub vertical: f64,
    pub notched: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScrollPhase {
    None,
    Began,
    Changed,
    Ended,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ScrollOutput {
    pub x: u16,
    pub y: u16,
    pub buttons: u8,
    pub horizontal: i32,
    pub vertical: i32,
    pub phase: ScrollPhase,
}

impl ScrollOutput {
    pub fn steps(self) -> Result<ScrollSteps> {
        let pulses = |units: i32| {
            i8::try_from(units)
                .map_err(|_| Error::Configuration("Scroll batch exceeds its input budget".into()))
        };
        ScrollSteps::new(pulses(self.horizontal)?, pulses(self.vertical)?)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Axis {
    Horizontal,
    Vertical,
}

/// Turns wheel input into evenly paced scroll output: an eased glide for each wheel notch, and
/// a gesture with phases for touchpad motion when the output supports precise scrolling.
pub struct Scroller {
    units_per_line: f64,
    batch: f64,
    gestures: bool,
    position: (u16, u16),
    buttons: u8,
    glide: (f64, f64),
    carry: (f64, f64),
    advanced: Option<Instant>,
    emitted: Option<Instant>,
    touched: Option<Instant>,
    gesture: Option<Axis>,
    ending: bool,
}

impl Scroller {
    /// Precise scrolling in points, with trackpad-style gesture phases.
    pub fn precise(points_per_line: f64) -> Self {
        Self::new(points_per_line, MAX_PENDING_SCROLL, true)
    }

    /// Wheel-button pulses in bounded batches.
    pub fn pulses(pulses_per_line: f64) -> Self {
        Self::new(pulses_per_line, f64::from(SCROLL_BATCH), false)
    }

    fn new(units_per_line: f64, batch: f64, gestures: bool) -> Self {
        Self {
            units_per_line,
            batch,
            gestures,
            position: (0, 0),
            buttons: 0,
            glide: (0.0, 0.0),
            carry: (0.0, 0.0),
            advanced: None,
            emitted: None,
            touched: None,
            gesture: None,
            ending: false,
        }
    }

    /// Whether output is still owed, so the caller should keep ticking soon.
    pub fn active(&self) -> bool {
        self.ending
            || self.touched.is_some()
            || self.glide != (0.0, 0.0)
            || Self::owed(self.carry.0)
            || Self::owed(self.carry.1)
    }

    fn owed(units: f64) -> bool {
        units.abs() > 0.5
    }

    pub fn push(&mut self, input: ScrollInput, now: Instant) {
        if !input.horizontal.is_finite() || !input.vertical.is_finite() {
            return;
        }
        self.position = (input.x, input.y);
        self.buttons = input.buttons;
        let units = (
            input.horizontal * self.units_per_line,
            input.vertical * self.units_per_line,
        );
        // A touchpad can report a whole notch now and then; keep it in its gesture.
        let touching = self
            .touched
            .is_some_and(|touched| now.saturating_duration_since(touched) < GESTURE_IDLE);
        if input.notched && !touching {
            self.end_gesture();
            self.touched = None;
            if self.glide == (0.0, 0.0) {
                self.advanced = now.checked_sub(SCROLL_INTERVAL);
            }
            self.glide = (
                Self::extend(self.glide.0, units.0),
                Self::extend(self.glide.1, units.1),
            );
        } else {
            self.glide = (0.0, 0.0);
            self.touched = Some(now);
            self.carry = (
                (self.carry.0 + units.0).clamp(-MAX_PENDING_SCROLL, MAX_PENDING_SCROLL),
                (self.carry.1 + units.1).clamp(-MAX_PENDING_SCROLL, MAX_PENDING_SCROLL),
            );
        }
    }

    fn extend(pending: f64, added: f64) -> f64 {
        // Reversing direction drops the rest of the previous glide, as smooth scrolling does.
        let next = if pending * added < 0.0 {
            added
        } else {
            pending + added
        };
        next.clamp(-MAX_PENDING_SCROLL, MAX_PENDING_SCROLL)
    }

    /// Stops scrolling before a click, ending any open gesture first.
    pub fn interrupt(&mut self) -> Option<ScrollOutput> {
        self.glide = (0.0, 0.0);
        self.carry = (0.0, 0.0);
        self.touched = None;
        self.end_gesture();
        self.take_end()
    }

    pub fn tick(&mut self, now: Instant) -> Option<ScrollOutput> {
        if let Some(end) = self.take_end() {
            return Some(end);
        }
        if self
            .emitted
            .is_some_and(|emitted| now.saturating_duration_since(emitted) < SCROLL_INTERVAL)
        {
            return None;
        }
        self.advance(now);
        let phased = self.gestures && self.touched.is_some();
        if phased {
            match self.gesture {
                Some(Axis::Horizontal) => self.carry.1 = 0.0,
                Some(Axis::Vertical) => self.carry.0 = 0.0,
                None => (),
            }
        }
        let finishing = self.touched.is_none() && self.glide == (0.0, 0.0);
        let (mut horizontal, mut vertical) = self.whole(finishing);
        if horizontal == 0 && vertical == 0 {
            if self
                .touched
                .is_some_and(|touched| now.saturating_duration_since(touched) >= GESTURE_IDLE)
            {
                self.touched = None;
                self.carry = (0.0, 0.0);
                self.end_gesture();
                return self.take_end();
            }
            return None;
        }
        let phase = if !phased {
            ScrollPhase::None
        } else if self.gesture.is_none() {
            // AppKit follows each event's larger axis, so a gesture keeps the axis it opened on.
            if horizontal.abs() > vertical.abs() {
                self.gesture = Some(Axis::Horizontal);
                vertical = 0;
                self.carry.1 = 0.0;
            } else {
                self.gesture = Some(Axis::Vertical);
                horizontal = 0;
                self.carry.0 = 0.0;
            }
            ScrollPhase::Began
        } else {
            ScrollPhase::Changed
        };
        self.carry.0 -= f64::from(horizontal);
        self.carry.1 -= f64::from(vertical);
        self.emitted = Some(now);
        Some(self.output(horizontal, vertical, phase))
    }

    fn advance(&mut self, now: Instant) {
        let elapsed = self.advanced.map_or(SCROLL_INTERVAL, |advanced| {
            now.saturating_duration_since(advanced)
        });
        self.advanced = Some(now);
        let share = 1.0 - (-elapsed.as_secs_f64() / GLIDE_TIME_CONSTANT).exp();
        for (glide, carry) in [
            (&mut self.glide.0, &mut self.carry.0),
            (&mut self.glide.1, &mut self.carry.1),
        ] {
            let step = if glide.abs() < 0.5 {
                *glide
            } else {
                *glide * share
            };
            *glide -= step;
            *carry += step;
        }
    }

    fn whole(&self, finishing: bool) -> (i32, i32) {
        // A finished glide sends its last part-unit only when it is more than half a unit.
        let units = |value: f64| match (finishing, Self::owed(value)) {
            (true, true) => value.round(),
            (true, false) => 0.0,
            (false, _) => value.trunc(),
        };
        let (horizontal, vertical) = (units(self.carry.0), units(self.carry.1));
        let vertical_limit = if horizontal != 0.0 && vertical != 0.0 {
            self.batch / 2.0
        } else {
            self.batch
        };
        let vertical = vertical.clamp(-vertical_limit, vertical_limit);
        let horizontal_limit = self.batch - vertical.abs();
        let horizontal = horizontal.clamp(-horizontal_limit, horizontal_limit);
        (horizontal as i32, vertical as i32)
    }

    fn end_gesture(&mut self) {
        if self.gesture.take().is_some() {
            self.ending = true;
        }
    }

    fn take_end(&mut self) -> Option<ScrollOutput> {
        std::mem::take(&mut self.ending).then(|| self.output(0, 0, ScrollPhase::Ended))
    }

    fn output(&self, horizontal: i32, vertical: i32, phase: ScrollPhase) -> ScrollOutput {
        ScrollOutput {
            x: self.position.0,
            y: self.position.1,
            buttons: self.buttons,
            horizontal,
            vertical,
            phase,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ScrollSteps {
    horizontal: i8,
    vertical: i8,
}

impl ScrollSteps {
    pub fn new(horizontal: i8, vertical: i8) -> Result<Self> {
        if u16::from(horizontal.unsigned_abs()) + u16::from(vertical.unsigned_abs()) > SCROLL_BATCH
        {
            return Err(Error::Configuration(
                "Scroll batch exceeds its input budget".into(),
            ));
        }
        Ok(Self {
            horizontal,
            vertical,
        })
    }

    pub fn is_empty(self) -> bool {
        self.horizontal == 0 && self.vertical == 0
    }

    pub(crate) fn pointers(self, x: u16, y: u16, buttons: u8) -> impl Iterator<Item = Command> {
        self.buttons(buttons)
            .map(move |buttons| Command::Pointer { x, y, buttons })
    }

    pub(crate) fn buttons(self, buttons: u8) -> impl Iterator<Item = u8> {
        [(self.vertical, 8, 16), (self.horizontal, 32, 64)]
            .into_iter()
            .flat_map(move |(count, positive, negative)| {
                let pressed = buttons | if count > 0 { positive } else { negative };
                (0..count.unsigned_abs()).flat_map(move |_| [pressed, buttons])
            })
    }
}

#[derive(Clone, Copy, Debug)]
pub enum Command {
    Pointer {
        x: u16,
        y: u16,
        buttons: u8,
    },
    Scroll {
        x: u16,
        y: u16,
        buttons: u8,
        steps: ScrollSteps,
    },
    Wheel(ScrollInput),
    Key {
        keysym: u32,
        down: bool,
    },
    MissionControl,
    Refresh {
        size: Extent,
        incremental: bool,
    },
    Configure(StreamSettings),
    Audio(crate::audio::Settings),
}

impl Command {
    pub fn write(self, writer: &mut impl Write) -> Result<()> {
        match self {
            Self::Audio(_) => {
                return Err(Error::Configuration(
                    "Standard VNC has no audio control message".into(),
                ));
            }
            Self::Wheel(_) => {
                return Err(Error::Configuration(
                    "Wheel input must be paced by its session".into(),
                ));
            }
            Self::Scroll {
                x,
                y,
                buttons,
                steps,
            } => {
                for pointer in steps.pointers(x, y, buttons) {
                    pointer.write(writer)?;
                }
                return Ok(());
            }
            Self::MissionControl => {
                for (keysym, down) in MISSION_CONTROL_KEYS {
                    Self::Key { keysym, down }.write(writer)?;
                }
                return Ok(());
            }
            Self::Configure(settings) => return settings.write_encodings(writer),
            Self::Pointer { x, y, buttons } => {
                writer.write_all(&[5, buttons])?;
                writer.write_all(&x.to_be_bytes())?;
                writer.write_all(&y.to_be_bytes())?;
            }
            Self::Key { keysym, down } => {
                writer.write_all(&[4, u8::from(down), 0, 0])?;
                writer.write_all(&keysym.to_be_bytes())?;
            }
            Self::Refresh { size, incremental } => {
                writer.write_all(&[3, u8::from(incremental), 0, 0, 0, 0])?;
                writer.write_all(&(size.width as u16).to_be_bytes())?;
                writer.write_all(&(size.height as u16).to_be_bytes())?;
            }
        }
        writer.flush()?;
        Ok(())
    }
}

pub const SHIFT: u32 = 0xffe1;
pub const CONTROL: u32 = 0xffe3;
pub const OPTION: u32 = 0xffe9;
pub const COMMAND: u32 = 0xffeb;
pub const UP_ARROW: u32 = 0xff52;

/// Standard RFB key sequence for macOS's default Mission Control shortcut (Control+Up).
pub const MISSION_CONTROL_KEYS: [(u32, bool); 4] = [
    (CONTROL, true),
    (UP_ARROW, true),
    (UP_ARROW, false),
    (CONTROL, false),
];

/// Left, Right, Backspace and Delete: with Ctrl, Windows moves or deletes by word.
pub fn word_edit_key(keysym: u32) -> bool {
    matches!(keysym, 0xff51 | 0xff53 | 0xff08 | 0xffff)
}

#[derive(Clone, Copy, Default)]
pub struct WindowsModifiers {
    pub shift: bool,
    pub control: bool,
    pub alt: bool,
    pub windows: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShortcutAction {
    Forward,
    TriggerMissionControl,
    Swallow,
}

/// Intercepts Ctrl+Alt+Up for remote Mission Control and swallows its key-repeat, key-up, and
/// trailing modifier releases so lifting Ctrl and Alt never sends a stray modifier tap to the Mac.
#[derive(Clone, Copy, Debug, Default)]
pub struct MissionControlShortcut {
    suppress_release: bool,
}

impl MissionControlShortcut {
    pub fn reset(&mut self) {
        self.suppress_release = false;
    }

    pub fn handle(
        &mut self,
        symbol: Option<u32>,
        modifiers: WindowsModifiers,
        down: bool,
        repeat: bool,
    ) -> ShortcutAction {
        let chord = symbol == Some(UP_ARROW)
            && modifiers.control
            && modifiers.alt
            && !modifiers.shift
            && !modifiers.windows;
        if down && chord {
            self.suppress_release = true;
            return if repeat {
                ShortcutAction::Swallow
            } else {
                ShortcutAction::TriggerMissionControl
            };
        }
        if !self.suppress_release {
            return ShortcutAction::Forward;
        }
        if symbol == Some(UP_ARROW) && (!down || repeat) {
            if !down && !modifiers.control && !modifiers.alt {
                self.suppress_release = false;
            }
            return ShortcutAction::Swallow;
        }
        if !down && symbol.is_none() {
            if !modifiers.control && !modifiers.alt {
                self.suppress_release = false;
            }
            return ShortcutAction::Swallow;
        }
        self.suppress_release = false;
        ShortcutAction::Forward
    }
}

/// The Mac modifiers to hold, in `[SHIFT, CONTROL, OPTION, COMMAND]` order. When Ctrl acts as
/// Command, Ctrl with a word-editing key sends Option instead (the Mac's word shortcuts), unless
/// Alt or the Windows key is also held.
pub fn mac_modifiers(
    keys: WindowsModifiers,
    ctrl_as_command: bool,
    word_editing: bool,
    word_key: bool,
) -> [bool; 4] {
    let by_word =
        ctrl_as_command && word_editing && word_key && keys.control && !keys.alt && !keys.windows;
    [
        keys.shift,
        keys.control && !ctrl_as_command,
        keys.alt || by_word,
        keys.windows || (keys.control && ctrl_as_command && !by_word),
    ]
}

pub fn character_keysym(character: char) -> u32 {
    let code = character as u32;
    if code <= 255 {
        code
    } else {
        0x0100_0000 | code
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NORMAL_SCROLL: ScrollScale = ScrollScale {
        horizontal: 3,
        vertical: 3,
        speed_percent: DEFAULT_SCROLL_SPEED,
        reverse: false,
    };

    fn wheel(horizontal: f64, vertical: f64, notched: bool) -> ScrollInput {
        ScrollInput {
            x: 40,
            y: 30,
            buttons: 0,
            horizontal,
            vertical,
            notched,
        }
    }

    fn drive(
        scroller: &mut Scroller,
        start: Instant,
        from: u64,
        to: u64,
    ) -> Vec<(u64, ScrollOutput)> {
        (from..to)
            .filter_map(|ms| {
                scroller
                    .tick(start + Duration::from_millis(ms))
                    .map(|output| (ms, output))
            })
            .collect()
    }

    #[test]
    fn ctrl_word_shortcuts_send_option_and_other_ctrl_shortcuts_stay_command() {
        let ctrl = WindowsModifiers {
            control: true,
            ..Default::default()
        };
        let ctrl_shift = WindowsModifiers {
            shift: true,
            ..ctrl
        };
        // [SHIFT, CONTROL, OPTION, COMMAND]
        assert_eq!(
            mac_modifiers(ctrl, true, true, true),
            [false, false, true, false]
        );
        assert_eq!(
            mac_modifiers(ctrl_shift, true, true, true),
            [true, false, true, false]
        );
        assert_eq!(
            mac_modifiers(ctrl, true, true, false),
            [false, false, false, true]
        );
        assert_eq!(
            mac_modifiers(ctrl, true, false, true),
            [false, false, false, true]
        );
        assert_eq!(
            mac_modifiers(ctrl, false, true, true),
            [false, true, false, false]
        );
        for extra in [
            WindowsModifiers { alt: true, ..ctrl },
            WindowsModifiers {
                windows: true,
                ..ctrl
            },
        ] {
            assert!(mac_modifiers(extra, true, true, true)[3]);
        }
        assert!(
            [0xff51, 0xff53, 0xff08, 0xffff]
                .into_iter()
                .all(word_edit_key)
        );
        assert!(
            ![0xff50, 0xff52, 0xff57, u32::from(b'c')]
                .into_iter()
                .any(word_edit_key)
        );
    }

    #[test]
    fn windows_sensitivity_speed_and_page_settings_map_wheel_input_to_lines() {
        assert_eq!(
            NORMAL_SCROLL.input(1, 2, 4, 0.0, 60.0).unwrap(),
            ScrollInput {
                x: 1,
                y: 2,
                buttons: 4,
                horizontal: 0.0,
                vertical: 3.0,
                notched: true,
            }
        );
        let slower = NORMAL_SCROLL
            .with_speed(50)
            .input(0, 0, 0, -60.0, 0.0)
            .unwrap();
        assert_eq!(
            (slower.horizontal, slower.vertical, slower.notched),
            (-1.5, 0.0, true)
        );
        let page = ScrollScale {
            horizontal: 0,
            vertical: u32::MAX,
            speed_percent: DEFAULT_SCROLL_SPEED,
            reverse: false,
        }
        .input(0, 0, 0, 60.0, 60.0)
        .unwrap();
        assert_eq!((page.horizontal, page.vertical), (0.0, 20.0));
        let reversed = NORMAL_SCROLL
            .with_speed(150)
            .with_reverse(true)
            .input(1, 2, 4, -60.0, 60.0)
            .unwrap();
        assert_eq!(
            reversed,
            ScrollInput {
                x: 1,
                y: 2,
                buttons: 4,
                horizontal: 4.5,
                vertical: -4.5,
                notched: true,
            }
        );
        let reversed_zero = NORMAL_SCROLL
            .with_reverse(true)
            .input(0, 0, 0, 0.0, 60.0)
            .unwrap();
        assert!(reversed_zero.horizontal == 0.0 && reversed_zero.horizontal.is_sign_positive());
        assert_eq!(reversed_zero.vertical, -3.0);
        let touchpad = NORMAL_SCROLL.input(0, 0, 0, 0.0, 15.0).unwrap();
        assert_eq!((touchpad.vertical, touchpad.notched), (0.75, false));
        for delta in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            assert!(NORMAL_SCROLL.input(0, 0, 0, delta, delta).is_err());
        }
    }

    #[test]
    fn wheel_notches_glide_in_eased_paced_steps_without_losing_distance() {
        let start = Instant::now();
        let mut scroller = Scroller::precise(12.0);
        scroller.push(wheel(0.0, 3.0, true), start);
        let glide = drive(&mut scroller, start, 0, 1000);
        let steps: Vec<i32> = glide.iter().map(|(_, output)| output.vertical).collect();
        assert_eq!(steps.iter().sum::<i32>(), 36);
        assert!(steps.len() >= 8, "a notch must be spread out: {steps:?}");
        assert!(steps[0] < 36 && steps[0] > *steps.last().unwrap());
        assert!(glide.iter().all(|(_, output)| {
            output.phase == ScrollPhase::None
                && output.horizontal == 0
                && (output.x, output.y) == (40, 30)
        }));
        assert!(glide.windows(2).all(|pair| pair[1].0 - pair[0].0 >= 8));
        assert!(glide.last().unwrap().0 < 250);
        assert!(!scroller.active());

        let later = start + Duration::from_secs(1);
        scroller.push(wheel(0.0, 3.0, true), later);
        assert!(scroller.tick(later).unwrap().vertical > 0);
        scroller.push(wheel(0.0, -3.0, true), later);
        let reversed: i32 = drive(&mut scroller, later, 1, 1000)
            .iter()
            .map(|(_, output)| output.vertical)
            .sum();
        assert!((-36..=-35).contains(&reversed), "{reversed}");
    }

    #[test]
    fn touchpad_motion_is_one_axis_gesture_that_ends_after_idle() {
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);
        let mut scroller = Scroller::precise(12.0);
        let mut outputs = Vec::new();
        for ms in 0..60 {
            if ms % 10 == 0 {
                // Mostly vertical, with the sideways drift precision touchpads report.
                scroller.push(wheel(0.1, 0.25, false), at(ms));
            }
            if ms == 55 {
                // A touchpad's occasional whole notch stays in its gesture.
                scroller.push(wheel(0.0, 1.0, true), at(ms));
            }
            outputs.extend(scroller.tick(at(ms)));
        }
        outputs.extend(
            drive(&mut scroller, start, 60, 400)
                .into_iter()
                .map(|(_, output)| output),
        );
        let phases: Vec<_> = outputs.iter().map(|output| output.phase).collect();
        assert_eq!(phases.first(), Some(&ScrollPhase::Began));
        assert!(
            phases[1..phases.len() - 1]
                .iter()
                .all(|phase| *phase == ScrollPhase::Changed)
        );
        assert!(outputs.iter().all(|output| output.horizontal == 0));
        assert_eq!(
            outputs.iter().map(|output| output.vertical).sum::<i32>(),
            6 * 3 + 12
        );
        assert_eq!(
            outputs.last(),
            Some(&ScrollOutput {
                x: 40,
                y: 30,
                buttons: 0,
                horizontal: 0,
                vertical: 0,
                phase: ScrollPhase::Ended,
            })
        );
        assert!(!scroller.active());
    }

    #[test]
    fn clicks_end_open_gestures_and_stop_pending_scrolls() {
        let start = Instant::now();
        let mut scroller = Scroller::precise(12.0);
        scroller.push(wheel(0.0, 1.0, false), start);
        assert_eq!(scroller.tick(start).unwrap().phase, ScrollPhase::Began);
        assert_eq!(scroller.interrupt().unwrap().phase, ScrollPhase::Ended);
        let later = start + Duration::from_millis(20);
        scroller.push(wheel(0.0, 3.0, true), later);
        assert_eq!(scroller.tick(later).unwrap().phase, ScrollPhase::None);
        assert_eq!(scroller.interrupt(), None);
        assert!(!scroller.active());
        assert!(drive(&mut scroller, later, 1, 400).is_empty());
    }

    #[test]
    fn pulses_are_paced_in_bounded_fair_batches_and_keep_fractions() {
        let start = Instant::now();
        let mut scroller = Scroller::pulses(12.0);
        scroller.push(wheel(1e9, -1e9, true), start);
        let burst = drive(&mut scroller, start, 0, 5000);
        assert!(burst.iter().all(|(_, output)| {
            output.phase == ScrollPhase::None
                && output.horizontal.abs() <= 8
                && output.vertical.abs() <= 8
                && output.steps().is_ok()
        }));
        assert!(burst.windows(2).all(|pair| pair[1].0 - pair[0].0 >= 8));
        let total = burst.iter().fold((0, 0), |sum, (_, output)| {
            (sum.0 + output.horizontal, sum.1 + output.vertical)
        });
        assert_eq!(total, (4096, -4096));

        let mut lines = Scroller::pulses(1.0);
        for ms in 0..4 {
            lines.push(wheel(0.25, 0.0, false), start + Duration::from_millis(ms));
        }
        let fractions = drive(&mut lines, start, 0, 400);
        assert_eq!(
            fractions
                .iter()
                .map(|(_, output)| output.horizontal)
                .sum::<i32>(),
            1
        );
        assert!(
            ScrollOutput {
                horizontal: 200,
                ..fractions[0].1
            }
            .steps()
            .is_err()
        );
        assert!(ScrollSteps::new(8, 9).is_err());
    }

    #[test]
    fn scroll_packets_keep_position_and_held_buttons_on_every_release() {
        let mut bytes = Vec::new();
        Command::Scroll {
            x: 400,
            y: 300,
            buttons: 4,
            steps: ScrollSteps::new(-2, 3).unwrap(),
        }
        .write(&mut bytes)
        .unwrap();
        assert_eq!(bytes.len(), 5 * 12);
        for (index, pair) in bytes.chunks_exact(12).enumerate() {
            assert_eq!(
                pair,
                [
                    5,
                    4 | if index < 3 { 8 } else { 64 },
                    1,
                    144,
                    1,
                    44,
                    5,
                    4,
                    1,
                    144,
                    1,
                    44,
                ]
            );
        }
    }

    #[test]
    fn reads_current_windows_scroll_settings_without_changing_them() {
        ScrollScale::system().unwrap();
    }

    #[test]
    fn pointer_and_key_packets_are_network_order() {
        let mut bytes = Vec::new();
        Command::Pointer {
            x: 3839,
            y: 2159,
            buttons: 1,
        }
        .write(&mut bytes)
        .unwrap();
        assert_eq!(bytes, [5, 1, 0x0e, 0xff, 0x08, 0x6f]);
        bytes.clear();
        Command::Key {
            keysym: COMMAND,
            down: true,
        }
        .write(&mut bytes)
        .unwrap();
        assert_eq!(bytes, [4, 1, 0, 0, 0, 0, 0xff, 0xeb]);
    }

    #[test]
    fn refresh_never_changes_remote_resolution() {
        let mut bytes = Vec::new();
        Command::Refresh {
            size: Extent::new(3840, 2160).unwrap(),
            incremental: true,
        }
        .write(&mut bytes)
        .unwrap();
        assert_eq!(bytes, [3, 1, 0, 0, 0, 0, 0x0f, 0, 0x08, 0x70]);
    }

    #[test]
    fn unicode_keys_use_the_rfb_unicode_namespace() {
        assert_eq!(character_keysym('c'), 0x63);
        assert_eq!(character_keysym('λ'), 0x0100_03bb);
    }

    #[test]
    fn mission_control_command_writes_control_up_sequence() {
        let mut bytes = Vec::new();
        Command::MissionControl.write(&mut bytes).unwrap();
        assert_eq!(
            bytes,
            [
                4, 1, 0, 0, 0, 0, 0xff, 0xe3, // Control down
                4, 1, 0, 0, 0, 0, 0xff, 0x52, // Up down
                4, 0, 0, 0, 0, 0, 0xff, 0x52, // Up up
                4, 0, 0, 0, 0, 0, 0xff, 0xe3, // Control up
            ]
        );
    }

    #[test]
    fn mission_control_shortcut_triggers_once_and_swallows_release_tail() {
        let mut shortcut = MissionControlShortcut::default();
        let ctrl_alt = WindowsModifiers {
            control: true,
            alt: true,
            ..Default::default()
        };
        let ctrl_only = WindowsModifiers {
            control: true,
            ..Default::default()
        };
        let none = WindowsModifiers::default();

        // Plain Ctrl+Up, Alt+Up, and extra-modifier chords stay forwarded.
        for modifiers in [
            ctrl_only,
            WindowsModifiers {
                alt: true,
                ..Default::default()
            },
            WindowsModifiers {
                shift: true,
                ..ctrl_alt
            },
            WindowsModifiers {
                windows: true,
                ..ctrl_alt
            },
        ] {
            assert_eq!(
                shortcut.handle(Some(UP_ARROW), modifiers, true, false),
                ShortcutAction::Forward
            );
        }

        // Ctrl+Alt+Up triggers once; repeat, Up release, and trailing modifier releases are swallowed.
        assert_eq!(
            shortcut.handle(Some(UP_ARROW), ctrl_alt, true, false),
            ShortcutAction::TriggerMissionControl
        );
        assert_eq!(
            shortcut.handle(Some(UP_ARROW), ctrl_alt, true, true),
            ShortcutAction::Swallow
        );
        assert_eq!(
            shortcut.handle(Some(UP_ARROW), ctrl_alt, false, false),
            ShortcutAction::Swallow
        );
        assert_eq!(
            shortcut.handle(None, ctrl_only, false, false),
            ShortcutAction::Swallow
        );
        assert_eq!(
            shortcut.handle(None, none, false, false),
            ShortcutAction::Swallow
        );
        // Once released, normal modifier releases forward again.
        assert_eq!(
            shortcut.handle(None, none, false, false),
            ShortcutAction::Forward
        );

        // Releasing a modifier before Up still swallows Up's repeat and release, then clears on next key.
        assert_eq!(
            shortcut.handle(Some(UP_ARROW), ctrl_alt, true, false),
            ShortcutAction::TriggerMissionControl
        );
        assert_eq!(
            shortcut.handle(None, ctrl_only, false, false),
            ShortcutAction::Swallow
        );
        assert_eq!(
            shortcut.handle(Some(UP_ARROW), ctrl_only, true, true),
            ShortcutAction::Swallow
        );
        assert_eq!(
            shortcut.handle(Some(UP_ARROW), ctrl_only, false, false),
            ShortcutAction::Swallow
        );
        assert_eq!(
            shortcut.handle(Some(0xff1b), none, true, false),
            ShortcutAction::Forward
        );
    }
}
