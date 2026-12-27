//! User-priority interrupt sampling and action pacing for bursts.
//!
//! All probes are read-only Win32 state queries (`GetCursorPos`,
//! `GetForegroundWindow`, `GetAsyncKeyState`, `GetLastInputInfo`). Nothing here
//! injects input, activates windows, or touches the clipboard. Empty modes mean
//! the observer is inert and keeps 0.11.0 behaviour byte-for-byte.

use serde_json::Value;
use std::cell::Cell;
use windows_sys::Win32::Foundation::POINT;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::GetAsyncKeyState;
use windows_sys::Win32::UI::WindowsAndMessaging::{GetCursorPos, GetForegroundWindow};

/// Threshold in screen pixels: the owner must move the pointer by more than
/// this distance from the burst baseline to count as a deliberate interruption.
pub const CURSOR_DELTA_PX: i64 = 4;
pub const DELIBERATE_PAUSE_MS: u64 = 40;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    Cursor,
    Foreground,
    Input,
}

impl Mode {
    pub fn as_str(self) -> &'static str {
        match self {
            Mode::Cursor => "cursor",
            Mode::Foreground => "foreground",
            Mode::Input => "input",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "cursor" => Some(Mode::Cursor),
            "foreground" => Some(Mode::Foreground),
            "input" => Some(Mode::Input),
            _ => None,
        }
    }
}

/// Parse `interrupt_on` from a string or an array of strings. Unknown modes are
/// refused rather than ignored so a typo never silently disables the guard.
pub fn parse_modes(v: Option<&Value>) -> Result<Vec<Mode>, String> {
    let items: Vec<&Value> = match v {
        None | Some(Value::Null) => return Ok(Vec::new()),
        Some(v @ Value::String(_)) => vec![v],
        Some(Value::Array(a)) => a.iter().collect(),
        Some(other) => {
            return Err(format!(
                "interrupt_on must be a string or an array of strings (got {})",
                crate::py_repr_value(other)
            ));
        }
    };
    let mut modes: Vec<Mode> = Vec::new();
    for item in items {
        let s = item.as_str().ok_or_else(|| {
            format!(
                "interrupt_on entries must be strings (got {})",
                crate::py_repr_value(item)
            )
        })?;
        let mode = Mode::parse(s).ok_or_else(|| {
            format!("unknown interrupt_on mode \"{s}\" (want cursor|foreground|input)")
        })?;
        if !modes.contains(&mode) {
            modes.push(mode);
        }
    }
    Ok(modes)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pace {
    Deliberate,
    Balanced,
    Fast,
}

impl Pace {
    pub fn parse(s: Option<&str>) -> Result<Self, String> {
        match s.map(str::trim).unwrap_or("").to_ascii_lowercase().as_str() {
            "" | "balanced" => Ok(Pace::Balanced),
            "deliberate" => Ok(Pace::Deliberate),
            "fast" => Ok(Pace::Fast),
            other => Err(format!(
                "unknown pace \"{other}\" (want deliberate|balanced|fast)"
            )),
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Pace::Deliberate => "deliberate",
            Pace::Balanced => "balanced",
            Pace::Fast => "fast",
        }
    }

    /// Sleep between actions only; posted delivery timing is never altered.
    pub fn between_actions_ms(self) -> u64 {
        match self {
            Pace::Deliberate => DELIBERATE_PAUSE_MS,
            Pace::Balanced | Pace::Fast => 0,
        }
    }

    /// `fast` skips optional settle sleeps (verify settle), not correctness waits.
    pub fn skips_optional_settles(self) -> bool {
        matches!(self, Pace::Fast)
    }
}

thread_local! {
    /// Latched reason on the current thread, read by long waits inside a burst.
    static ACTIVE_INTERRUPT: Cell<Option<&'static str>> = const { Cell::new(None) };
    /// `pace:"fast"` skips optional verify settles without touching delivery.
    static FAST_PACE: Cell<bool> = const { Cell::new(false) };
}

pub fn active_interrupt() -> Option<&'static str> {
    ACTIVE_INTERRUPT.with(Cell::get)
}

pub fn set_fast_pace(active: bool) {
    FAST_PACE.set(active);
}

pub fn fast_pace_active() -> bool {
    FAST_PACE.get()
}

#[derive(Clone, Copy, Debug)]
pub struct Snapshot {
    cursor: Option<(i64, i64)>,
    foreground: i64,
    tick: Option<u32>,
    keys: [u16; 256],
}

fn snapshot() -> Snapshot {
    let mut pt = POINT { x: 0, y: 0 };
    let cursor = unsafe { (GetCursorPos(&mut pt) != 0).then_some((pt.x as i64, pt.y as i64)) };
    let foreground = unsafe { GetForegroundWindow() } as i64;
    let tick = crate::no_steal::input_tick();
    let mut keys = [0u16; 256];
    for (i, slot) in keys.iter_mut().enumerate() {
        *slot = unsafe { GetAsyncKeyState(i as i32) as u16 };
    }
    Snapshot {
        cursor,
        foreground,
        tick,
        keys,
    }
}

/// True when the pointer moved more than `CURSOR_DELTA_PX` from `baseline`.
pub fn cursor_moved(baseline: Option<(i64, i64)>, current: Option<(i64, i64)>) -> bool {
    match (baseline, current) {
        (Some((bx, by)), Some((cx, cy))) => {
            let dx = cx - bx;
            let dy = cy - by;
            (dx as i128) * (dx as i128) + (dy as i128) * (dy as i128)
                > (CURSOR_DELTA_PX as i128) * (CURSOR_DELTA_PX as i128)
        }
        _ => false,
    }
}

pub fn tick_changed(before: Option<u32>, after: Option<u32>) -> bool {
    crate::no_steal::input_tick_change(before, after) == Some(true)
}

/// True when any virtual key is down now that was not down at `baseline`.
pub fn key_activity(baseline: &[u16; 256], current: &[u16; 256]) -> bool {
    baseline
        .iter()
        .zip(current.iter())
        .any(|(b, c)| (c & 0x8000) != 0 && (b & 0x8000) == 0)
}

/// Compare a baseline and current snapshot under `modes`, returning the first
/// triggered mode name in canonical order (cursor, foreground, input).
pub fn classify(baseline: &Snapshot, current: &Snapshot, modes: &[Mode]) -> Option<&'static str> {
    let moved = cursor_moved(baseline.cursor, current.cursor);
    let fg_changed = baseline.foreground != 0
        && current.foreground != 0
        && baseline.foreground != current.foreground;
    let input = moved
        || fg_changed
        || tick_changed(baseline.tick, current.tick)
        || key_activity(&baseline.keys, &current.keys);
    for mode in [Mode::Cursor, Mode::Foreground, Mode::Input] {
        if !modes.contains(&mode) {
            continue;
        }
        match mode {
            Mode::Cursor if moved => return Some("cursor"),
            Mode::Foreground if fg_changed => return Some("foreground"),
            Mode::Input if input => return Some("input"),
            _ => {}
        }
    }
    None
}

/// Captures the baseline at burst entry and latches the first observed trigger.
pub struct Observer {
    modes: Vec<Mode>,
    baseline: Snapshot,
    latched: Cell<Option<&'static str>>,
}

impl Observer {
    /// `modes` accepts `&[String]`, `&[&str]`, or any slice of `AsRef<str>`.
    /// An empty slice disables all sampling.
    pub fn new<S: AsRef<str>>(modes: &[S]) -> Self {
        let parsed: Vec<Mode> = modes
            .iter()
            .filter_map(|s| Mode::parse(s.as_ref()))
            .collect();
        Self::from_modes(&parsed)
    }

    pub fn from_modes(modes: &[Mode]) -> Self {
        let mut unique: Vec<Mode> = Vec::new();
        for &m in modes {
            if !unique.contains(&m) {
                unique.push(m);
            }
        }
        ACTIVE_INTERRUPT.set(None);
        Observer {
            modes: unique,
            baseline: snapshot(),
            latched: Cell::new(None),
        }
    }

    pub fn none() -> Self {
        Self::from_modes(&[])
    }

    pub fn enabled(&self) -> bool {
        !self.modes.is_empty()
    }

    pub fn modes(&self) -> &[Mode] {
        &self.modes
    }

    /// Sample between actions (and before long waits). Once the owner wins,
    /// the reason stays latched so every later sample agrees.
    pub fn interrupted(&self) -> Option<&'static str> {
        if self.modes.is_empty() {
            return None;
        }
        if let Some(reason) = self.latched.get() {
            return Some(reason);
        }
        let current = snapshot();
        let reason = classify(&self.baseline, &current, &self.modes);
        if let Some(r) = reason {
            self.latched.set(Some(r));
            ACTIVE_INTERRUPT.set(Some(r));
        }
        reason
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn snap(cursor: Option<(i64, i64)>, foreground: i64, tick: Option<u32>) -> Snapshot {
        Snapshot {
            cursor,
            foreground,
            tick,
            keys: [0; 256],
        }
    }

    #[test]
    fn interrupt_on_parses_string_array_and_defaults_off() {
        assert_eq!(parse_modes(None).unwrap(), Vec::<Mode>::new());
        assert_eq!(parse_modes(Some(&Value::Null)).unwrap(), Vec::<Mode>::new());
        assert_eq!(
            parse_modes(Some(&Value::from("cursor"))).unwrap(),
            vec![Mode::Cursor]
        );
        let arr = Value::Array(vec![
            Value::from("FOREGROUND"),
            Value::from("cursor"),
            Value::from("foreground"),
            Value::from("input"),
        ]);
        assert_eq!(
            parse_modes(Some(&arr)).unwrap(),
            vec![Mode::Foreground, Mode::Cursor, Mode::Input]
        );
        assert!(parse_modes(Some(&Value::from("bogus")))
            .unwrap_err()
            .contains("cursor|foreground|input"));
        assert!(parse_modes(Some(&Value::from(42))).is_err());
        assert!(parse_modes(Some(&Value::Array(vec![Value::from(1)]))).is_err());
    }

    #[test]
    fn disabled_observer_never_fires_and_enabled_observer_exposes_modes() {
        let off = Observer::none();
        assert!(!off.enabled());
        assert_eq!(off.interrupted(), None);
        let on = Observer::new(&["cursor".to_string(), "foreground".to_string()]);
        assert!(on.enabled());
        assert_eq!(on.modes(), &[Mode::Cursor, Mode::Foreground]);
        // The baseline is read live; other tests do not move the pointer, so
        // this only asserts the API is callable and does not panic.
        let _ = on.interrupted();
    }

    #[test]
    fn cursor_threshold_is_strictly_greater_than_four_pixels() {
        let base = Some((100, 100));
        assert!(!cursor_moved(base, None));
        assert!(!cursor_moved(base, Some((104, 100))));
        assert!(!cursor_moved(base, Some((102, 102))));
        assert!(cursor_moved(base, Some((105, 100))));
        assert!(cursor_moved(base, Some((100, 95))));
        assert!(!cursor_moved(base, base));
    }

    #[test]
    fn classify_respects_selected_modes_and_input_activity() {
        let b = snap(Some((100, 100)), 10, Some(50));
        let c = snap(Some((110, 100)), 20, Some(51));
        assert_eq!(classify(&b, &c, &[Mode::Cursor]), Some("cursor"));
        assert_eq!(classify(&b, &c, &[Mode::Foreground]), Some("foreground"));
        assert_eq!(classify(&b, &c, &[Mode::Input]), Some("input"));
        assert_eq!(
            classify(&b, &c, &[Mode::Foreground, Mode::Cursor]),
            Some("cursor")
        );
        // Input tick alone counts as activity for "input", not for cursor/fg.
        let t = snap(Some((100, 100)), 10, Some(51));
        assert_eq!(classify(&b, &t, &[Mode::Input]), Some("input"));
        assert_eq!(classify(&b, &t, &[Mode::Cursor, Mode::Foreground]), None);
        // A wrap in GetLastInputInfo is ambiguous and must not trigger.
        let w = snap(Some((100, 100)), 10, Some(5));
        assert_eq!(classify(&b, &w, &[Mode::Input]), None);
        // Zero foreground (no window) is never a change.
        let z = snap(Some((100, 100)), 0, Some(50));
        assert_eq!(classify(&b, &z, &[Mode::Foreground]), None);
    }

    #[test]
    fn key_activity_detects_newly_pressed_virtual_keys() {
        let mut b = [0u16; 256];
        let mut c = [0u16; 256];
        assert!(!key_activity(&b, &c));
        c[0x41] = 0x8001;
        assert!(key_activity(&b, &c));
        b[0x41] = 0x0001; // low bit toggles, key was not down at baseline
        assert!(key_activity(&b, &c));
        b[0x41] = 0x8001; // key was already down at baseline
        assert!(!key_activity(&b, &c));
    }

    #[test]
    fn pace_derives_pause_and_settle_policy() {
        assert_eq!(Pace::parse(None).unwrap(), Pace::Balanced);
        assert_eq!(Pace::parse(Some("")).unwrap(), Pace::Balanced);
        assert_eq!(Pace::parse(Some("BALANCED")).unwrap(), Pace::Balanced);
        assert_eq!(Pace::parse(Some("deliberate")).unwrap(), Pace::Deliberate);
        assert_eq!(Pace::parse(Some("fast")).unwrap(), Pace::Fast);
        assert!(Pace::parse(Some("turbo")).is_err());
        assert_eq!(Pace::Deliberate.between_actions_ms(), 40);
        assert_eq!(Pace::Balanced.between_actions_ms(), 0);
        assert_eq!(Pace::Fast.between_actions_ms(), 0);
        assert!(Pace::Fast.skips_optional_settles());
        assert!(!Pace::Deliberate.skips_optional_settles());
        assert!(!Pace::Balanced.skips_optional_settles());
    }
}
