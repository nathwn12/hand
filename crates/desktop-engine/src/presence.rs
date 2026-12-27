//! Read-only owner-presence detection and the opt-in gate for stealing verbs.
//!
//! Every Win32 call in this module is a read-only state query:
//! `GetLastInputInfo`, `GetTickCount64`, `GetCursorPos`, `GetAsyncKeyState`,
//! `GetForegroundWindow` and `GetGUIThreadInfo`. Nothing here injects input,
//! moves the pointer, activates a window, touches the clipboard or draws an
//! overlay. Thread-local call mode overrides make `presence:"afk"` or
//! `presence:"strict"` scoped to a single `tools/call` without a global race.

use serde_json::{Map, Value};
use std::cell::{Cell, RefCell};
use std::sync::{LazyLock, Mutex};
use windows_sys::Win32::Foundation::{HWND, POINT};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, GetLastInputInfo, LASTINPUTINFO,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    GetCursorPos, GetForegroundWindow, GetGUIThreadInfo, GetWindowThreadProcessId, GUITHREADINFO,
};

extern "system" {
    fn GetTickCount64() -> u64;
}

pub const DEFAULT_AFK_MS: u64 = 15_000;
pub const MIN_AFK_MS: u64 = 1_000;
pub const MAX_AFK_MS: u64 = 600_000;
pub const OWNER_PRESENT_NEXT_ACTION: &str =
    "wait for owner idle >= HAND_AFK_MS or use background delivery";

const GATED_FLAGS: &[&str] = &[
    "allow_cursor",
    "allow_foreground",
    "allow_overlay",
    "allow_clipboard",
];

thread_local! {
    static CALL_MODE: Cell<Option<&'static str>> = const { Cell::new(None) };
    static CALL_RECEIPT: RefCell<Option<Value>> = const { RefCell::new(None) };
}

#[derive(Clone, Copy, Default)]
struct Baseline {
    activity_ms: Option<u64>,
    cursor: Option<(i64, i64)>,
    foreground: Option<i64>,
    focus: Option<i64>,
    tick: Option<u32>,
}

static BASELINE: LazyLock<Mutex<Option<Baseline>>> = LazyLock::new(|| Mutex::new(None));

/// RAII guard that clears the per-call mode and receipt even on a panic.
pub struct CallModeGuard;

impl CallModeGuard {
    pub fn new(mode: Option<&str>) -> Self {
        set_call_mode(mode);
        Self
    }
}

impl Drop for CallModeGuard {
    fn drop(&mut self) {
        clear_call_mode();
    }
}

pub fn parse_mode(s: &str) -> Option<&'static str> {
    match s.trim().to_ascii_lowercase().as_str() {
        "auto" => Some("auto"),
        #[cfg(test)]
        "fixture" => Some("fixture"),
        "strict" => Some("strict"),
        "afk" => Some("afk"),
        _ => None,
    }
}

pub fn set_call_mode(mode: Option<&str>) {
    CALL_MODE.set(mode.and_then(parse_mode));
}

pub fn clear_call_mode() {
    CALL_MODE.set(None);
    CALL_RECEIPT.with(|r| *r.borrow_mut() = None);
}

pub fn effective_mode() -> &'static str {
    CALL_MODE.get().unwrap_or("auto")
}

pub fn take_call_receipt() -> Option<Value> {
    CALL_RECEIPT.with(|r| r.borrow_mut().take())
}

/// Wrap-safe idle time from `GetLastInputInfo`'s 32-bit tick against
/// `GetTickCount64`. `SendInput` may supply its own tick count, so a tick
/// ahead of the current low 32 bits is treated as recent activity.
pub(crate) fn idle_from_ticks(now_ms: u64, last_tick: u32) -> u64 {
    let elapsed = (now_ms as u32).wrapping_sub(last_tick) as i32;
    if elapsed < 0 || elapsed as u64 > now_ms {
        0
    } else {
        elapsed as u64
    }
}

pub(crate) fn threshold_for_env(raw: Option<&str>) -> u64 {
    raw.and_then(|s| s.trim().parse::<u64>().ok())
        .unwrap_or(DEFAULT_AFK_MS)
        .clamp(MIN_AFK_MS, MAX_AFK_MS)
}

pub(crate) fn allows_input_for(mode: &str, state: &str) -> bool {
    matches!(mode, "auto" | "afk") && state == "afk"
}

pub(crate) fn forced_interrupt_for(mode: &str, owner_present: bool) -> bool {
    mode == "strict" || (mode == "auto" && owner_present)
}

fn is_typing_vk(vk: i32) -> bool {
    matches!(
        vk,
        0x08 | 0x09 | 0x0D
            | 0x20
            | 0x25..=0x28
            | 0x2E
            | 0x30..=0x39
            | 0x41..=0x5A
            | 0xBA..=0xC0
            | 0xDB..=0xDE
    )
}

fn held_controls() -> (bool, bool) {
    let mut typing = false;
    let mut held = false;
    for vk in 1..=254 {
        if unsafe { GetAsyncKeyState(vk) } < 0 {
            held = true;
            typing |= is_typing_vk(vk);
        }
    }
    (typing, held)
}

fn recent_activity(previous: Option<u64>, now: u64, active: bool, threshold: u64) -> Option<u64> {
    if active {
        Some(now)
    } else {
        previous.filter(|last| now.saturating_sub(*last) < threshold)
    }
}

fn input_tick() -> Option<u32> {
    let mut info = LASTINPUTINFO {
        cbSize: std::mem::size_of::<LASTINPUTINFO>() as u32,
        dwTime: 0,
    };
    unsafe { (GetLastInputInfo(&mut info) != 0).then_some(info.dwTime) }
}

fn foreground_focus(foreground: i64) -> Option<i64> {
    if foreground == 0 {
        return None;
    }
    let mut info = GUITHREADINFO {
        cbSize: std::mem::size_of::<GUITHREADINFO>() as u32,
        ..Default::default()
    };
    let thread = unsafe { GetWindowThreadProcessId(foreground as HWND, std::ptr::null_mut()) };
    if thread != 0 && unsafe { GetGUIThreadInfo(thread, &mut info) } != 0 {
        Some(info.hwndFocus as i64)
    } else {
        None
    }
}

struct Sample {
    cursor: Option<(i64, i64)>,
    foreground: i64,
    focus: Option<i64>,
    tick: Option<u32>,
    typing: bool,
    held: bool,
    now_ms: u64,
}

fn sample() -> Sample {
    let mut pt = POINT { x: 0, y: 0 };
    let cursor = unsafe { (GetCursorPos(&mut pt) != 0).then_some((pt.x as i64, pt.y as i64)) };
    let foreground = unsafe { GetForegroundWindow() } as i64;
    let focus = foreground_focus(foreground);
    let tick = input_tick();
    let (typing, held) = held_controls();
    let now_ms = unsafe { GetTickCount64() };
    Sample {
        cursor,
        foreground,
        focus,
        tick,
        typing,
        held,
        now_ms,
    }
}

/// Read-only owner presence snapshot. Returns exactly the locked contract keys.
pub fn status_value() -> Value {
    let s = sample();
    let threshold_ms = threshold_for_env(std::env::var("HAND_AFK_MS").ok().as_deref());
    let idle_ms = s.tick.map(|t| idle_from_ticks(s.now_ms, t)).unwrap_or(0);
    let mut prev = BASELINE.lock().unwrap_or_else(|p| p.into_inner());
    let (last_signal, fresh_input) = match *prev {
        Some(b) => {
            let tick_changed = match (b.tick, s.tick) {
                (Some(before), Some(after)) => before != after,
                _ => false,
            };
            let cursor_changed = match (b.cursor, s.cursor) {
                (Some(before), Some(after)) => before != after,
                _ => false,
            };
            let focus_changed = b.foreground != Some(s.foreground) || b.focus != s.focus;
            let signal = if s.typing || tick_changed {
                "keyboard"
            } else if cursor_changed {
                "mouse"
            } else if focus_changed {
                "foreground"
            } else {
                "none"
            };
            (
                signal,
                s.typing || tick_changed || cursor_changed || focus_changed,
            )
        }
        None => ("none", false),
    };
    let activity_ms = recent_activity(
        prev.and_then(|b| b.activity_ms),
        s.now_ms,
        s.held || fresh_input,
        threshold_ms,
    );
    *prev = Some(Baseline {
        activity_ms,
        cursor: s.cursor,
        foreground: Some(s.foreground),
        focus: s.focus,
        tick: s.tick,
    });
    drop(prev);
    let state = if activity_ms.is_some() || idle_ms < threshold_ms {
        "active"
    } else {
        "afk"
    };
    let owner_present = state == "active";
    serde_json::json!({
        "state": state,
        "idle_ms": idle_ms,
        "threshold_ms": threshold_ms,
        "last_signal": last_signal,
        "foreground_hwnd": s.foreground,
        "typing": s.typing,
        "owner_present": owner_present,
        "mode": effective_mode(),
    })
}

pub fn owner_present() -> bool {
    status_value()
        .get("owner_present")
        .and_then(Value::as_bool)
        .unwrap_or(true)
}

pub fn allows_input() -> bool {
    #[cfg(test)]
    if effective_mode() == "fixture" {
        return true;
    }
    allows_input_for(
        effective_mode(),
        status_value()["state"].as_str().unwrap_or("active"),
    )
}

pub fn forced_interrupt() -> bool {
    #[cfg(test)]
    if effective_mode() == "fixture" {
        return false;
    }
    forced_interrupt_for(effective_mode(), owner_present())
}

fn is_truthy(v: &Value) -> bool {
    match v {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64().is_some_and(|f| f != 0.0),
        Value::String(s) => !s.is_empty(),
        Value::Array(a) => !a.is_empty(),
        Value::Object(m) => !m.is_empty(),
    }
}

fn gate_receipt(gated: &[&'static str]) -> Value {
    let status = status_value();
    serde_json::json!({
        "code": "owner_present",
        "ok": false,
        "next_action": OWNER_PRESENT_NEXT_ACTION,
        "gated": gated,
        "idle_ms": status["idle_ms"],
        "threshold_ms": status["threshold_ms"],
        "mode": status["mode"],
    })
}

pub(crate) fn gate_args_with(args: &mut Map<String, Value>, allow: bool) -> Option<Value> {
    if allow {
        return None;
    }
    let mut gated: Vec<&'static str> = Vec::new();
    for key in GATED_FLAGS {
        if args.get(*key).is_some_and(is_truthy) {
            args.insert((*key).to_string(), Value::Bool(false));
            gated.push(key);
        }
    }
    if gated.is_empty() {
        return None;
    }
    let receipt = gate_receipt(&gated);
    CALL_RECEIPT.with(|r| *r.borrow_mut() = Some(receipt.clone()));
    Some(receipt)
}

/// Neutralise stealing opt-ins while the owner is present. Normal background
/// delivery is untouched: when no stealing flag was requested this returns
/// `None` and leaves `args` byte-identical. When a flag was truthy it is
/// forced to `false` and a typed `owner_present` receipt is returned (and
/// cached for `with_session_meta`), so the verb proceeds on its background
/// path or raises its existing typed `*_policy` refusal for that action.
pub fn gate_args(args: &mut Map<String, Value>) -> Option<Value> {
    gate_args_with(args, allows_input())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn idle_math_is_wrap_safe_and_caps_future_sendinput_ticks() {
        assert_eq!(idle_from_ticks(1_000, 900), 100);
        // 32-bit wrap: last input just before the tick rolled over.
        assert_eq!(
            idle_from_ticks(u32::MAX as u64 + 1_001, u32::MAX - 295),
            1_296
        );
        // SendInput can supply a future tick: never claim a 49.7-day idle.
        assert_eq!(idle_from_ticks(1_000, 5_000), 0);
    }

    #[test]
    fn activity_survives_repeated_reads_without_extending_idle() {
        let last = recent_activity(None, 100, true, 1000);
        assert_eq!(recent_activity(last, 1099, false, 1000), Some(100));
        assert_eq!(recent_activity(last, 1100, false, 1000), None);
        assert_eq!(recent_activity(last, 1100, true, 1000), Some(1100));
    }

    #[test]
    fn env_threshold_defaults_and_clamps() {
        assert_eq!(threshold_for_env(None), 15_000);
        assert_eq!(threshold_for_env(Some("999")), 1_000);
        assert_eq!(threshold_for_env(Some("30_000")), 15_000);
        assert_eq!(threshold_for_env(Some(" 30000 ")), 30_000);
        assert_eq!(threshold_for_env(Some("999999")), 600_000);
        assert_eq!(threshold_for_env(Some("nope")), 15_000);
    }

    #[test]
    fn mode_resolution_and_decisions() {
        let _g = CallModeGuard::new(None);
        assert_eq!(effective_mode(), "auto");
        assert_eq!(parse_mode("STRICT"), Some("strict"));
        assert_eq!(parse_mode("afk"), Some("afk"));
        assert_eq!(parse_mode("bogus"), None);
        set_call_mode(Some("bogus"));
        assert_eq!(effective_mode(), "auto");
        set_call_mode(Some("afk"));
        assert_eq!(effective_mode(), "afk");
        assert_eq!(take_call_receipt(), None);
        set_call_mode(Some("strict"));
        assert_eq!(effective_mode(), "strict");

        assert!(!allows_input_for("afk", "active"));
        assert!(allows_input_for("afk", "afk"));
        assert!(allows_input_for("auto", "afk"));
        assert!(!allows_input_for("auto", "active"));
        assert!(!allows_input_for("strict", "afk"));

        assert!(forced_interrupt_for("strict", false));
        assert!(forced_interrupt_for("auto", true));
        assert!(!forced_interrupt_for("auto", false));
        assert!(!forced_interrupt_for("afk", true));
    }

    #[test]
    fn gate_args_neutralises_only_stealing_flags_and_returns_typed_receipt() {
        let _g = CallModeGuard::new(Some("strict"));
        let mut args = Map::new();
        args.insert("actions".into(), json!([{"type": "wait", "ms": 0}]));
        args.insert("allow_cursor".into(), json!(true));
        args.insert("allow_foreground".into(), json!(true));
        args.insert("allow_overlay".into(), json!(true));
        args.insert("allow_clipboard".into(), json!(true));
        let receipt = gate_args(&mut args).expect("typed receipt");
        assert_eq!(receipt["code"], json!("owner_present"));
        assert_eq!(receipt["ok"], json!(false));
        assert_eq!(receipt["next_action"], json!(OWNER_PRESENT_NEXT_ACTION));
        assert_eq!(
            receipt["gated"],
            json!([
                "allow_cursor",
                "allow_foreground",
                "allow_overlay",
                "allow_clipboard"
            ])
        );
        assert_eq!(args["allow_cursor"], json!(false));
        assert_eq!(args["allow_foreground"], json!(false));
        assert_eq!(args["allow_overlay"], json!(false));
        assert_eq!(args["allow_clipboard"], json!(false));
        assert_eq!(args["actions"], json!([{"type": "wait", "ms": 0}]));
        assert_eq!(take_call_receipt(), Some(receipt));
        assert_eq!(take_call_receipt(), None);
    }

    #[test]
    fn gate_args_leaves_background_calls_and_afk_mode_untouched() {
        let _g = CallModeGuard::new(Some("strict"));
        let mut args = Map::new();
        args.insert("allow_cursor".into(), json!(false));
        args.insert("allow_foreground".into(), json!(null));
        assert!(gate_args(&mut args).is_none());
        assert_eq!(args["allow_cursor"], json!(false));
        assert_eq!(args["allow_foreground"], json!(null));

        set_call_mode(Some("afk"));
        let mut args = Map::new();
        args.insert("allow_cursor".into(), json!(true));
        assert!(gate_args_with(&mut args, allows_input_for(effective_mode(), "afk")).is_none());
        assert_eq!(args["allow_cursor"], json!(true));
    }
}
