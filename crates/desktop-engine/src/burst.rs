//! `do` burst tool: queued input actions in one round-trip.
//!
//! Wire- and behavior-parity with `puppet.py:do` (2614-3418). Real-input
//! The default path is posted/UIA to a locked target only. Two top-level
//! flags buy real input, never implicitly: `allow_cursor:true` unlocks the
//! guarded pointer path (SetCursorPos/SendInput, point_not_target when the
//! point is not on the locked window or its descendants, cursor restore
//! after the burst) and `allow_foreground:true` unlocks a single explicit
//! `focus_window` SetForegroundWindow. The live tests need an interactive
//! desktop and are `#[ignore]`gated; the headless harness proves the policy.

use crate::cap::{bitblt_grab, resolve_selector};
use crate::pointer_io::{self, PointerMoveKind};
use crate::shot::element_model;
use crate::{
    enum_child_windows, py_repr_str, py_repr_value, py_round_n, virtual_rect, wrapped_text,
};
use base64::Engine as _;
use serde_json::{Map, Value};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};
use windows_sys::Win32::Foundation::{GetLastError, GlobalFree, HWND, LPARAM, POINT, RECT};
use windows_sys::Win32::Graphics::Gdi::ScreenToClient;
use windows_sys::Win32::System::DataExchange::{
    CloseClipboard, CountClipboardFormats, EmptyClipboard, EnumClipboardFormats, GetClipboardData,
    IsClipboardFormatAvailable, OpenClipboard, SetClipboardData,
};
use windows_sys::Win32::System::Memory::{
    GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock, GMEM_MOVEABLE,
};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::*;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

// Process-wide and never reset; callers read deltas around one tool call.
pub static EXPECT_FP_REFUSAL_COUNT: AtomicU64 = AtomicU64::new(0);
pub static AMBIGUOUS_REFUSAL_COUNT: AtomicU64 = AtomicU64::new(0);

const M_WHEEL: u32 = 0x0800;
const M_HWHEEL: u32 = 0x1000;

const BG_NOTE: &str = "background PostMessage delivery is best-effort: it is NOT honoured by every app and is never equivalent to foreground input.";
const BG_SUFFIX: &str = ""; // Retained for message shape; there is no foreground delivery to omit to.
const MAX_CLICK_COUNT: i64 = 100;
const MAX_STABLE_EDGE: i64 = 4096;
/// Hard ceiling on one burst. Every action runs under the global input lock,
/// so a huge batch can hold the desktop for hours; 256 is far past any real
/// UI flow and small enough that a stuck burst is a bounded stall.
pub const BURST_MAX_ACTIONS: usize = 256;
/// Total wall-clock budget for one burst call. Checked before every action,
/// inside every pacing loop (chunked `type` pacing, `key` hold/gap repeats)
/// and against the trailing settle, so no sleep chain can hold the lock past
/// it.
pub const BURST_BUDGET: std::time::Duration = std::time::Duration::from_secs(300);
/// Test-only budget override, same idiom as `PUPPET_TEST_STALL_*_MS`: the
/// suite proves the pacing loops are bounded without a five-minute run. It
/// can only shorten the budget (clamped up to 500 ms, never past
/// `BURST_BUDGET`), so a test can never make a real burst run longer.
const BUDGET_TEST_VAR: &str = "PUPPET_TEST_BURST_BUDGET_MS";
const BUDGET_TEST_MIN: std::time::Duration = std::time::Duration::from_millis(500);

/// The burst budget in force for this call.
fn burst_budget() -> std::time::Duration {
    match std::env::var(BUDGET_TEST_VAR)
        .ok()
        .and_then(|v| v.trim().parse::<u64>().ok())
    {
        Some(ms) => std::time::Duration::from_millis(ms).clamp(BUDGET_TEST_MIN, BURST_BUDGET),
        None => BURST_BUDGET,
    }
}

/// What is left of the burst budget `t_all` elapsed ago (never negative).
fn budget_left_ms(t_all: &Instant, budget: std::time::Duration) -> i64 {
    budget.saturating_sub(t_all.elapsed()).as_millis() as i64
}

/// One pacing pause (`chunk_ms`, `hold_ms`, `gap_ms`, `settle_ms`) clamped to
/// what is left of the burst budget. `None` means the budget is spent: the
/// caller must stop with a typed `burst_budget_exceeded` result instead of
/// sleeping, so a 1 MiB text at `chunk_chars:1, chunk_ms:60000` cannot hold
/// the global input lock for a million minutes.
fn bounded_pause(t_all: &Instant, budget: std::time::Duration, want_ms: u64) -> Option<u64> {
    if want_ms == 0 {
        return Some(0);
    }
    let left = budget_left_ms(t_all, budget);
    if left <= 0 {
        return None;
    }
    Some(want_ms.min(left as u64))
}

/// The typed per-action failure a pacing loop returns when the budget stops
/// it: same `burst_budget_exceeded` code every other budget refusal uses.
fn budget_stop(
    i: usize,
    typ_v: &Value,
    t0: &Instant,
    budget: std::time::Duration,
    what: &str,
) -> Map<String, Value> {
    let mut d = base_entry(i, typ_v, false, elapsed_ms(t0));
    d.insert("code".to_string(), Value::from("burst_budget_exceeded"));
    d.insert(
        "error".to_string(),
        Value::from(format!(
            "burst_budget_exceeded: the {}-second burst budget expired during {what}; the rest of the action was not sent",
            budget.as_secs_f64()
        )),
    );
    d
}

/// Whole-call typed refusal for a target that could not be locked (nothing
/// ran): rendered as an MCP tool error carrying `{ok:false, code, error,
/// candidates?}` so the caller can act on the code, not parse prose.
/// Private-desktop permission is EARNED, never requested: it holds only when
/// THIS call created the desktop (so the server owns it) AND the action target
/// actually lives on that desktop. An explicit `target` wins over hidden
/// desktop creation, so a caller could otherwise pass
/// `target:{hwnd:<ordinary window>}, desktop:"hidden"` and inherit
/// private-desktop rights (posted keyboard) over the owner's session.
fn private_desktop_earned(
    desktop_created: bool,
    created_name: &str,
    target_desktop: Option<&str>,
) -> bool {
    desktop_created && !created_name.is_empty() && target_desktop == Some(created_name)
}

fn target_refusal_blocks(e: &crate::target::TargetError) -> String {
    let text = crate::py_dumps(&Value::Object(e.to_map()));
    crate::tool_err_blocks(&[crate::text_block(&text)])
}

/// Default stable-watch region: the foreground window's monitor, not the
/// whole virtual desktop ÔÇö a full-span grab every poll is the memory win
/// this avoids. Falls back to the virtual desktop with no foreground
/// window. The 4096 cap still applies downstream.
fn default_stable_region() -> Vec<i64> {
    let mons = crate::display_monitors();
    let fg = fg_now();
    if fg != 0 {
        unsafe {
            let mut rc = RECT::default();
            if GetWindowRect(fg as HWND, &mut rc) != 0 {
                let cx = (rc.left as i64 + rc.right as i64) / 2;
                let cy = (rc.top as i64 + rc.bottom as i64) / 2;
                if let Some(m) = monitor_for_point(&mons, cx, cy) {
                    return vec![m[0] as i64, m[1] as i64, m[2] as i64, m[3] as i64];
                }
            }
        }
    }
    let (vx, vy, vr, vb) = virtual_rect();
    vec![vx as i64, vy as i64, vr as i64, vb as i64]
}
fn bg_non_postable(typ: &str) -> Option<&'static str> {
    match typ {
        "move" => Some(
            "background_unavailable: move has no window-message equivalent (the pointer is not \
             part of a window's message stream; use click x/y for a posted click)",
        ),
        _ => None,
    }
}

fn py_type_name(v: &Value) -> &'static str {
    match v {
        Value::Null => "NoneType",
        Value::Bool(_) => "bool",
        Value::Number(n) => {
            if n.is_i64() || n.is_u64() {
                "int"
            } else {
                "float"
            }
        }
        Value::String(_) => "str",
        Value::Array(_) => "list",
        Value::Object(_) => "dict",
    }
}

/// Python str(x): None->None, True/False, numbers, strings raw, containers repr.
fn py_str(v: &Value) -> String {
    match v {
        Value::Null => "None".to_string(),
        Value::Bool(true) => "True".to_string(),
        Value::Bool(false) => "False".to_string(),
        Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                i.to_string()
            } else if let Some(u) = n.as_u64() {
                u.to_string()
            } else {
                n.to_string()
            }
        }
        Value::String(s) => s.clone(),
        Value::Array(_) | Value::Object(_) => py_repr_value(v),
    }
}

fn py_truthy(v: &Value) -> bool {
    match v {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                i != 0
            } else if let Some(u) = n.as_u64() {
                u != 0
            } else {
                n.as_f64().map(|f| f != 0.0).unwrap_or(false)
            }
        }
        Value::String(s) => !s.is_empty(),
        Value::Array(a) => !a.is_empty(),
        Value::Object(m) => !m.is_empty(),
    }
}

/// CPython int(x) with CPython-shaped error texts (puppet.py int(...) sites).
/// Overflow policy (F4): REJECT via the shared `crate::is_int_overflow`
/// gate with the shared `crate::int_overflow_err` message ÔÇö never clamp.
fn py_int(v: &Value) -> Result<i64, String> {
    if crate::is_int_overflow(v) {
        return Err(crate::int_overflow_err(v));
    }
    match v {
        Value::Bool(b) => Ok(if *b { 1 } else { 0 }),
        Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                Ok(i)
            } else if let Some(u) = n.as_u64() {
                Ok(u as i64)
            } else if let Some(f) = n.as_f64() {
                if f.is_nan() {
                    Err("cannot convert float NaN to integer".to_string())
                } else if f.is_infinite() {
                    Err("cannot convert float infinity to integer".to_string())
                } else {
                    Ok(f.trunc() as i64)
                }
            } else {
                Err("int() argument must be a real number".to_string())
            }
        }
        Value::String(s) => {
            let t = s.trim();
            let (neg, body) = match t.strip_prefix(['+', '-']) {
                Some(b) => (t.starts_with('-'), b),
                None => (false, t),
            };
            let digits = body.replace('_', "");
            let underscores_ok = !body.is_empty()
                && !body.starts_with('_')
                && !body.ends_with('_')
                && !body.contains("__");
            if !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()) && underscores_ok {
                let mut val: i128 = 0;
                for b in digits.bytes() {
                    val = val * 10 + (b - b'0') as i128;
                }
                if neg {
                    val = -val;
                }
                Ok(i64::try_from(val).map_err(|_| crate::int_overflow_err(v))?)
            } else {
                Err(format!(
                    "invalid literal for int() with base 10: {}",
                    py_repr_str(s)
                ))
            }
        }
        Value::Null => Err(
            "int() argument must be a string, a bytes-like object or a real number, not 'NoneType'"
                .to_string(),
        ),
        Value::Array(_) => Err(format!(
            "int() argument must be a string, a bytes-like object or a real number, not '{}'",
            py_type_name(v)
        )),
        Value::Object(_) => Err(format!(
            "int() argument must be a string, a bytes-like object or a real number, not '{}'",
            py_type_name(v)
        )),
    }
}

fn opt_py_int(a: &Map<String, Value>, key: &str, dflt: i64) -> Result<i64, String> {
    match a.get(key) {
        None => Ok(dflt),
        Some(v) => py_int(v),
    }
}

fn elapsed_ms(t: &Instant) -> f64 {
    t.elapsed().as_secs_f64() * 1000.0
}

/// Cancellable sleep in <=50ms slices. Returns true when the current
/// `tools/call` was cancelled mid-sleep so the caller can return promptly
/// (the worker drops the response; no late reply is sent).
fn sleep_cancellable(ms: u64) -> bool {
    let mut left = ms;
    while left > 0 {
        if crate::cancel::cancelled() {
            return true;
        }
        let s = left.min(50);
        std::thread::sleep(Duration::from_millis(s));
        left = left.saturating_sub(s);
    }
    crate::cancel::cancelled()
}

fn scroll_wheel(axis: &str, amt: i64) -> Result<(u32, u32), String> {
    let flag = match axis {
        "v" => M_WHEEL,
        "h" => M_HWHEEL,
        _ => return Err(format!("unknown scroll axis \"{axis}\" (want v|h)")),
    };
    if !(-1000..=1000).contains(&amt) {
        return Err(format!(
            "scroll amount out of range -1000..1000 (got {amt})"
        ));
    }
    Ok((flag, (amt as i32).wrapping_mul(120) as u32))
}

fn utf16_units(s: &str) -> Vec<u16> {
    s.encode_utf16().collect()
}

/// Resolved key: a virtual-key code (plus whether Shift must be held for the
/// layout's high byte) or a Unicode fallback when VkKeyScanW has no
/// translation (`sc == -1`) or the char needs Ctrl/Alt.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum KeyCode {
    Vk(u16, bool),
    Uni(char),
}

fn vk_of(name: &str) -> Result<KeyCode, String> {
    let key = name.to_lowercase();
    let named: Option<u16> = match key.as_str() {
        "enter" | "return" => Some(0x0D),
        "tab" => Some(0x09),
        "esc" | "escape" => Some(0x1B),
        "space" => Some(0x20),
        "backspace" | "back" => Some(0x08),
        "delete" | "del" => Some(0x2E),
        "insert" | "ins" => Some(0x2D),
        "home" => Some(0x24),
        "end" => Some(0x23),
        "pageup" | "pgup" => Some(0x21),
        "pagedown" | "pgdn" => Some(0x22),
        "up" => Some(0x26),
        "down" => Some(0x28),
        "left" => Some(0x25),
        "right" => Some(0x27),
        "printscreen" | "prtsc" => Some(0x2C),
        "pause" => Some(0x13),
        "break" => Some(0x03),
        "capslock" | "caps" => Some(0x14),
        "numlock" => Some(0x90),
        "scrolllock" => Some(0x91),
        "shift" => Some(0x10),
        "ctrl" | "control" => Some(0x11),
        "alt" | "menu" => Some(0x12),
        "lwin" => Some(0x5B),
        "rwin" => Some(0x5C),
        "win" => Some(0x5B),
        "apps" => Some(0x5D),
        _ => None,
    };
    if let Some(v) = named {
        return Ok(KeyCode::Vk(v, false));
    }
    if let Some(vk) = key
        .strip_prefix('f')
        .and_then(|r| r.parse::<u32>().ok())
        .filter(|i| (1..=24).contains(i))
    {
        return Ok(KeyCode::Vk((0x6F + vk) as u16, false));
    }
    if name.chars().count() == 1 {
        let ch = name.chars().next().unwrap();
        unsafe {
            let sc = VkKeyScanW(ch as u16);
            if sc == -1 {
                return Ok(KeyCode::Uni(ch));
            }
            let vk = (sc as u16) & 0xFF;
            let mods = ((sc as u16) >> 8) as u8;
            if mods & 0x06 != 0 {
                return Ok(KeyCode::Uni(ch));
            }
            return Ok(KeyCode::Vk(vk, mods & 0x01 != 0));
        }
    }
    Err(key_name_error("key/hotkey", "name|keys[]", name))
}

const BAD_KEY_NAME: &str = "bad_key_name";
const TARGET_NOT_FOREGROUND: &str = "target_not_foreground";
const KEY_NAMES: &str = "enter, return, tab, esc, escape, space, backspace, back, delete, del, insert, ins, home, end, pageup, pgup, pagedown, pgdn, up, down, left, right, printscreen, prtsc, pause, break, capslock, caps, numlock, scrolllock, shift, ctrl, control, alt, menu, lwin, rwin, win, apps, f1..f24, or one character";

/// One key-name error for both key verbs. Names the accepted argument and
/// the valid set so a caller never has to probe the grammar by trial.
fn key_name_error(verb: &str, arg: &str, got: &str) -> String {
    format!(
        "{BAD_KEY_NAME}: {verb} needs a non-empty string \"{arg}\" (valid: {KEY_NAMES}; aliases: enter=return, esc=escape, back=backspace, del=delete, ins=insert, pgup=pageup, pgdn=pagedown, ctrl=control, alt=menu, win=lwin); got \"{got}\""
    )
}

fn key_name_refusal(
    i: usize,
    typ_v: &Value,
    arg: &str,
    got: &str,
    t0: &Instant,
) -> Map<String, Value> {
    let mut m = base_entry(i, typ_v, false, elapsed_ms(t0));
    m.insert("code".to_string(), Value::from(BAD_KEY_NAME));
    m.insert("arg".to_string(), Value::from(arg));
    let verb = if arg == "keys[]" { "hotkey" } else { "key" };
    m.insert(
        "error".to_string(),
        Value::from(key_name_error(verb, arg, got)),
    );
    m
}

/// Verify is opt-in for type/scroll/drag and defaults on for key/hotkey,
/// which already published that default. A non-boolean is a typed refusal.
fn verify_arg(a: &Map<String, Value>, default: bool) -> Result<bool, String> {
    match a.get("verify") {
        None | Some(Value::Null) => Ok(default),
        Some(Value::Bool(b)) => Ok(*b),
        Some(v) => Err(format!(
            "verify must be a boolean (got {})",
            crate::py_repr_value(v)
        )),
    }
}

/// Echo the exact resolved point and the frame it was resolved in.
fn echo_point(m: &mut Map<String, Value>, point: (i64, i64)) {
    m.insert(
        "point".to_string(),
        Value::from(vec![Value::from(point.0), Value::from(point.1)]),
    );
    m.insert("coordSpace".to_string(), Value::from("client"));
}

/// Shared pixel-diff readback. A delivered action is never promoted to a
/// verified effect: the before/after capture decides changed vs unchanged,
/// and a failed capture reports unverified instead of guessing.
fn apply_pixel_verify(m: &mut Map<String, Value>, target: i64, before: &crate::cap::Img) {
    match verify_capture(target) {
        Ok(after) => match crate::cap::pixel_diff(before, &after, 0, None) {
            Ok(diff) => {
                m.insert(
                    "effect".to_string(),
                    Value::from(if diff.identical {
                        "unchanged"
                    } else {
                        "changed"
                    }),
                );
                m.insert("changed".to_string(), Value::from(diff.changed));
                m.insert(
                    "bbox".to_string(),
                    match diff.bbox {
                        Some(b) => Value::from(vec![
                            Value::from(b[0]),
                            Value::from(b[1]),
                            Value::from(b[2]),
                            Value::from(b[3]),
                        ]),
                        None => Value::Null,
                    },
                );
            }
            Err(e) => {
                m.insert("ok".to_string(), Value::from(false));
                m.insert("effect".to_string(), Value::from("unverified"));
                m.insert("error".to_string(), Value::from(e));
            }
        },
        Err(e) => {
            m.insert("ok".to_string(), Value::from(false));
            m.insert("effect".to_string(), Value::from("unverified"));
            m.insert("error".to_string(), Value::from(e));
        }
    }
}

fn before_verify(
    i: usize,
    typ_v: &Value,
    target: i64,
    verify: bool,
    t0: &Instant,
) -> Result<Option<crate::cap::Img>, Map<String, Value>> {
    if !verify {
        return Ok(None);
    }
    match verify_capture(target) {
        Ok(im) => Ok(Some(im)),
        Err(e) => {
            let mut m = base_entry(i, typ_v, false, elapsed_ms(t0));
            m.insert("delivered".to_string(), Value::from("none"));
            m.insert("effect".to_string(), Value::from("unverified"));
            m.insert("error".to_string(), Value::from(e));
            Err(m)
        }
    }
}

fn keyboard_input(vk: u16, scan: u16, flags: u32) -> INPUT {
    let mut input: INPUT = unsafe { std::mem::zeroed() };
    input.r#type = INPUT_KEYBOARD;
    input.Anonymous = INPUT_0 {
        ki: KEYBDINPUT {
            wVk: vk,
            wScan: scan,
            dwFlags: flags,
            time: 0,
            dwExtraInfo: 0,
        },
    };
    input
}

/// Real input goes only to the locked target. Without the explicit
/// foreground opt-in this is a typed refusal; with it, focus is re-acquired
/// at most once and only the same locked hwnd may receive the events.
fn ensure_keyboard_foreground(target: i64, allow_foreground: bool) -> Result<bool, String> {
    if fg_now() == target {
        return Ok(false);
    }
    if !allow_foreground || target == 0 {
        return Err(format!(
            "{}: keyboard SendInput needs the locked target to be foreground; pass allow_foreground:true and focus_window for that target. No input was sent.",
            crate::gate::NO_FOREGROUND_POLICY
        ));
    }
    unsafe { SetForegroundWindow(target as HWND) };
    if fg_now() != target {
        return Err(format!(
            "{TARGET_NOT_FOREGROUND}: the locked target hwnd={target} could not be re-focused; no input was sent"
        ));
    }
    Ok(true)
}

/// Pure, hardware-free decision for the instant of injection. The foreground
/// opt-in is checked earlier too, but a window can take the foreground between
/// that check and SendInput; this second check makes the injection itself
/// refuse instead of spraying into whichever window is foreground now.
fn sendinput_target_ok(locked: i64, foreground: i64) -> Result<(), String> {
    if locked != 0 && foreground == locked {
        Ok(())
    } else {
        Err(format!(
            "{TARGET_NOT_FOREGROUND}: foreground hwnd={foreground} is not the locked target hwnd={locked}; no input was sent"
        ))
    }
}

/// Once-only re-lock accounting. A vanished target earns exactly one
/// re-lock attempt for the whole burst, even when several later actions
/// also observe the loss.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct RelockState {
    attempts: u8,
    relocked: bool,
    retargets: u8,
}

fn retarget_allows(typ: &str) -> bool {
    matches!(
        typ,
        "retarget"
            | "wait"
            | "clipboard_set"
            | "clipboard_get"
            | "clipboard_set_image"
            | "clipboard_get_image"
            | "file_copy"
            | "file_move"
            | "file_rename"
    )
}

fn relock_after_gone<R>(state: &mut RelockState, code: &str, relock: R) -> bool
where
    R: FnOnce() -> bool,
{
    if code != crate::target::GONE || state.attempts >= 1 {
        return false;
    }
    state.attempts += 1;
    if relock() {
        state.relocked = true;
        true
    } else {
        false
    }
}

/// Monitor containing a virtual-desktop point, for defaulting a watch
/// region to the foreground window's monitor instead of the whole
/// virtual desktop. Pure and unit-tested; `None` when no monitor
/// contains the point (caller falls back to the virtual desktop).
fn monitor_for_point(mons: &[[i32; 4]], x: i64, y: i64) -> Option<[i32; 4]> {
    mons.iter()
        .find(|m| x >= m[0] as i64 && x < m[2] as i64 && y >= m[1] as i64 && y < m[3] as i64)
        .copied()
}

/// Clipboard text budget: 1 MiB of characters. Reads truncate, writes
/// fail typed ÔÇö never silently, never unbounded.
pub(crate) const MAX_CLIP_CHARS: usize = 1_048_576;
pub(crate) const MAX_CLIP_IMAGE_BYTES: usize = 33_554_432;
pub(crate) const MAX_CLIP_IMAGE_PIXELS: i64 = 8_388_608;

/// Typed bound check shared by clipboard_set (before OpenClipboard, so a
/// rejection never touches the clipboard).
fn check_clip_len(n_chars: usize) -> Result<(), String> {
    if n_chars > MAX_CLIP_CHARS {
        return Err(format!(
            "clipboard text too large ({n_chars} chars, max {MAX_CLIP_CHARS})"
        ));
    }
    Ok(())
}

fn check_clip_image_len(n_bytes: usize) -> Result<(), String> {
    if n_bytes > MAX_CLIP_IMAGE_BYTES {
        return Err(format!(
            "clipboard image too large ({n_bytes} bytes, max {MAX_CLIP_IMAGE_BYTES})"
        ));
    }
    Ok(())
}

fn check_clip_image_dims(width: i64, height: i64) -> Result<(), String> {
    if width <= 0 || height <= 0 {
        return Err(format!(
            "bad_image_format: image dimensions must be positive (got {width}x{height})"
        ));
    }
    match width.checked_mul(height) {
        Some(n) if n <= MAX_CLIP_IMAGE_PIXELS => Ok(()),
        _ => Err(format!(
            "too_large: clipboard image {width}x{height} exceeds the {MAX_CLIP_IMAGE_PIXELS}-pixel cap"
        )),
    }
}

/// A typed clipboard failure: stage, Win32 last-error code and the number of
/// `OpenClipboard` attempts made. Callers emit one `clipboard_unavailable`
/// wire error from this, never a bare string and never a panic.
#[derive(Clone, Debug, PartialEq, Eq)]
struct ClipboardError {
    stage: &'static str,
    code: u32,
    attempts: u32,
}

impl ClipboardError {
    fn new(stage: &'static str, code: u32, attempts: u32) -> Self {
        ClipboardError {
            stage,
            code,
            attempts,
        }
    }

    /// Canonical wire text: the Win32 code and attempt count are always named.
    fn text(&self) -> String {
        format!(
            "clipboard_unavailable: stage={} win32_error={} attempts={}",
            self.stage, self.code, self.attempts
        )
    }
}

impl std::fmt::Display for ClipboardError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.text())
    }
}

/// A clipboard_get failure has two kinds. NoTextFormat is a normal
/// clipboard state (empty, or holding a non-text format), not a failed
/// read: it never reports an attempt count because no OpenClipboard was
/// needed. Unavailable is a failed OpenClipboard/GlobalLock/SetClipboardData
/// after the bounded retry and is the only kind emitted as
/// clipboard_unavailable.
#[derive(Clone, Debug, PartialEq, Eq)]
enum ClipboardGetError {
    NoTextFormat,
    Unavailable(ClipboardError),
}

impl From<ClipboardError> for ClipboardGetError {
    fn from(e: ClipboardError) -> Self {
        ClipboardGetError::Unavailable(e)
    }
}

impl ClipboardGetError {
    /// (wire code, wire error prose) for the action result.
    fn wire(&self) -> (&'static str, String) {
        match self {
            ClipboardGetError::NoTextFormat => (
                "no_text_format",
                "no_text_format: the clipboard holds no CF_UNICODETEXT (it may be empty or hold another format)".to_string(),
            ),
            ClipboardGetError::Unavailable(e) => ("clipboard_unavailable", e.text()),
        }
    }
}

/// Read GetLastError immediately after the Win32 call that failed, before
/// any other Win32 call (including CloseClipboard) can overwrite it.
unsafe fn clip_last_error(stage: &'static str, attempts: u32) -> ClipboardError {
    ClipboardError::new(stage, GetLastError(), attempts)
}

/// `OpenClipboard` takes an exclusive global lock. A few milliseconds of
/// contention are normal, so retry with a 2 ms backoff; 30 attempts and a
/// 60 ms total cap keep the worst case far below the 300 ms burst budget.
const CLIP_OPEN_MAX_ATTEMPTS: u32 = 30;
const CLIP_OPEN_BACKOFF: Duration = Duration::from_millis(2);
const CLIP_OPEN_WAIT_CAP: Duration = Duration::from_millis(60);

/// Open the clipboard, returning the number of attempts used on success.
fn clipboard_open() -> Result<u32, ClipboardError> {
    let start = Instant::now();
    let mut attempts = 0u32;
    loop {
        attempts += 1;
        if unsafe { OpenClipboard(std::ptr::null_mut()) } != 0 {
            return Ok(attempts);
        }
        let code = unsafe { GetLastError() };
        let elapsed = start.elapsed();
        if attempts >= CLIP_OPEN_MAX_ATTEMPTS || elapsed >= CLIP_OPEN_WAIT_CAP {
            return Err(ClipboardError::new("OpenClipboard", code, attempts));
        }
        std::thread::sleep(CLIP_OPEN_BACKOFF.min(CLIP_OPEN_WAIT_CAP - elapsed));
    }
}

/// Bounded NUL-terminated UTF-16 read: scans at most `max_units` for the
/// terminator (the GlobalSize bound), then decodes lossily. A missing NUL
/// is an error, never an over-read.
unsafe fn clip_read_u16(
    ptr: *const u16,
    max_units: usize,
    attempts: u32,
) -> Result<String, ClipboardError> {
    let mut len = 0usize;
    while len < max_units {
        if *ptr.add(len) == 0 {
            break;
        }
        len += 1;
    }
    if len == max_units {
        return Err(ClipboardError::new("clip_read_u16", 0, attempts));
    }
    let slice = std::slice::from_raw_parts(ptr, len);
    Ok(String::from_utf16_lossy(slice))
}

/// Read at most MAX_CLIP_CHARS, and report the ORIGINAL length plus whether
/// truncation happened. The 1 MiB cap stays; the claim in claims.rs is now
/// observable on the action result instead of being a promise without a field.
fn clipboard_get() -> Result<(String, usize, bool, u32), ClipboardGetError> {
    // IsClipboardFormatAvailable needs no open handle. An empty clipboard,
    // or one holding only non-text formats, is a normal state: return the
    // distinct no_text_format BEFORE any OpenClipboard attempt, so the wire
    // result never reports attempts as if a retry happened.
    if unsafe { IsClipboardFormatAvailable(CF_UNICODETEXT) } == 0 {
        return Err(ClipboardGetError::NoTextFormat);
    }
    unsafe {
        let attempts = clipboard_open()?;
        let r = (|| -> Result<(String, usize, bool), ClipboardGetError> {
            // Recheck under the handle: the format can change between the
            // pre-check above and OpenClipboard. Still no_text_format: the
            // clipboard is readable, it simply holds no text right now.
            if IsClipboardFormatAvailable(CF_UNICODETEXT) == 0 {
                return Err(ClipboardGetError::NoTextFormat);
            }
            let h = GetClipboardData(CF_UNICODETEXT);
            if h.is_null() {
                return Err(clip_last_error("GetClipboardData", attempts).into());
            }
            let bytes = GlobalSize(h) as usize;
            if bytes < 2 {
                return Err(ClipboardError::new("GlobalSize", 0, attempts).into());
            }
            let max_units = bytes / 2;
            let p = GlobalLock(h);
            if p.is_null() {
                return Err(clip_last_error("GlobalLock", attempts).into());
            }
            let s = clip_read_u16(p as *const u16, max_units, attempts)?;
            GlobalUnlock(h);
            let chars = s.chars().count();
            if chars > MAX_CLIP_CHARS {
                Ok((s.chars().take(MAX_CLIP_CHARS).collect(), chars, true))
            } else {
                Ok((s, chars, false))
            }
        })();
        let close_ok = CloseClipboard() != 0;
        let close_code = if close_ok { 0 } else { GetLastError() };
        let (text, chars, truncated) = r?;
        if !close_ok {
            return Err(ClipboardError::new("CloseClipboard", close_code, attempts).into());
        }
        Ok((text, chars, truncated, attempts))
    }
}

/// CF_UNICODETEXT, the one text format the reader and writer use.
const CF_UNICODETEXT: u32 = 13;
const CF_DIB: u32 = 8;
const CF_TEXT: u32 = 1;
const CF_BITMAP: u32 = 2;
const CF_OEMTEXT: u32 = 7;
const CF_LOCALE: u32 = 16;

/// The owner's clipboard before the first write of a burst. `non_text`
/// means another format was present: those bytes cannot be copied back, so
/// a restore clears the clipboard instead of inventing content.
#[derive(Clone, Debug, PartialEq, Eq)]
enum ClipboardPrevious {
    Empty,
    Text(String),
    Image(Vec<u8>),
    TextImage(String, Vec<u8>),
    NonText,
    Incomplete(String),
}

impl ClipboardPrevious {
    fn label(&self) -> &'static str {
        match self {
            ClipboardPrevious::Empty => "empty",
            ClipboardPrevious::Text(_) => "text",
            ClipboardPrevious::Image(_) => "image",
            ClipboardPrevious::TextImage(_, _) => "text+image",
            ClipboardPrevious::NonText => "non_text",
            ClipboardPrevious::Incomplete(_) => "incomplete",
        }
    }
}

/// Read the current clipboard state while the handle is already open.
/// Shared by the snapshot and the reader; every failure is typed.
unsafe fn clipboard_snapshot_open(attempts: u32) -> Result<ClipboardPrevious, ClipboardError> {
    let mut formats: Vec<u32> = Vec::new();
    let mut fmt = EnumClipboardFormats(0);
    while fmt != 0 {
        formats.push(fmt);
        fmt = EnumClipboardFormats(fmt);
    }
    let mut text: Option<String> = None;
    let mut text_truncated = false;
    if IsClipboardFormatAvailable(CF_UNICODETEXT) != 0 {
        let h = GetClipboardData(CF_UNICODETEXT);
        if h.is_null() {
            return Err(clip_last_error("GetClipboardData", attempts));
        }
        let bytes = GlobalSize(h) as usize;
        if bytes >= 2 {
            let p = GlobalLock(h);
            if p.is_null() {
                return Err(clip_last_error("GlobalLock", attempts));
            }
            let s = clip_read_u16(p as *const u16, bytes / 2, attempts);
            GlobalUnlock(h);
            let s = s?;
            text_truncated = s.chars().count() > MAX_CLIP_CHARS;
            text = Some(if text_truncated {
                s.chars().take(MAX_CLIP_CHARS).collect()
            } else {
                s
            });
        }
    }
    let mut image: Option<Vec<u8>> = None;
    if IsClipboardFormatAvailable(CF_DIB) != 0 {
        let h = GetClipboardData(CF_DIB);
        if h.is_null() {
            return Err(clip_last_error("GetClipboardData", attempts));
        }
        let bytes = GlobalSize(h) as usize;
        if (40..=MAX_CLIP_IMAGE_BYTES).contains(&bytes) {
            let p = GlobalLock(h);
            if p.is_null() {
                return Err(clip_last_error("GlobalLock", attempts));
            }
            let dib = std::slice::from_raw_parts(p as *const u8, bytes).to_vec();
            GlobalUnlock(h);
            image = Some(dib);
        }
    }
    let mut missing: Vec<String> = Vec::new();
    for present in &formats {
        match *present {
            CF_UNICODETEXT if text.is_some() && !text_truncated => {}
            CF_TEXT | CF_OEMTEXT | CF_LOCALE if text.is_some() && !text_truncated => {}
            CF_DIB if image.is_some() => {}
            CF_BITMAP if image.is_some() => {}
            CF_UNICODETEXT => missing.push(format!(
                "CF_UNICODETEXT (not fully snapshotable: empty or over the {MAX_CLIP_CHARS}-char snapshot cap)"
            )),
            CF_DIB => missing.push(format!(
                "CF_DIB (not fully snapshotable: outside the 40..{MAX_CLIP_IMAGE_BYTES}-byte snapshot bounds)"
            )),
            other => missing.push(format!("clipboard format {other}")),
        }
    }
    if !missing.is_empty() {
        return Ok(ClipboardPrevious::Incomplete(format!(
            "present clipboard formats not captured: {}",
            missing.join(", ")
        )));
    }
    match (text, image) {
        (Some(t), Some(d)) => Ok(ClipboardPrevious::TextImage(t, d)),
        (Some(t), None) => Ok(ClipboardPrevious::Text(t)),
        (None, Some(d)) => Ok(ClipboardPrevious::Image(d)),
        (None, None) => {
            if formats.is_empty() && CountClipboardFormats() == 0 {
                Ok(ClipboardPrevious::Empty)
            } else {
                Ok(ClipboardPrevious::NonText)
            }
        }
    }
}

/// Snapshot the clipboard before the first write. A failed snapshot refuses
/// the write: never destroy contents that could not be read first.
fn clipboard_snapshot() -> Result<ClipboardPrevious, ClipboardError> {
    unsafe {
        let attempts = clipboard_open()?;
        let r = clipboard_snapshot_open(attempts);
        let close_ok = CloseClipboard() != 0;
        let close_code = if close_ok { 0 } else { GetLastError() };
        let previous = r?;
        if !close_ok {
            return Err(ClipboardError::new("CloseClipboard", close_code, attempts));
        }
        Ok(previous)
    }
}

/// Write UTF-16 text as CF_UNICODETEXT through the Win32 clipboard chain:
/// GlobalAlloc(GMEM_MOVEABLE) -> GlobalLock -> copy -> GlobalUnlock ->
/// OpenClipboard -> EmptyClipboard -> SetClipboardData -> CloseClipboard.
/// The 1 MiB cap is checked before the clipboard is opened, so a rejected
/// write touches nothing. Every failure is a typed error, never a panic;
/// the allocation is freed unless SetClipboardData took ownership of it.
fn clipboard_set_text(text: &str) -> Result<(usize, u32), ClipboardError> {
    // Cap stays before any Win32 interaction; the action layer already
    // returns the distinct too_large code before reaching this defence.
    check_clip_len(text.chars().count()).map_err(|_| ClipboardError::new("clip_len", 0, 0))?;
    let units: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
    let bytes = units.len() * std::mem::size_of::<u16>();
    unsafe {
        let h = GlobalAlloc(GMEM_MOVEABLE, bytes);
        if h.is_null() {
            return Err(clip_last_error("GlobalAlloc", 0));
        }
        let p = GlobalLock(h);
        if p.is_null() {
            let e = clip_last_error("GlobalLock", 0);
            GlobalFree(h);
            return Err(e);
        }
        std::ptr::copy_nonoverlapping(units.as_ptr(), p as *mut u16, units.len());
        GlobalUnlock(h);
        let attempts = match clipboard_open() {
            Ok(n) => n,
            Err(e) => {
                GlobalFree(h);
                return Err(e);
            }
        };
        let mut handed_off = false;
        let r = (|| -> Result<(), ClipboardError> {
            if EmptyClipboard() == 0 {
                return Err(clip_last_error("EmptyClipboard", attempts));
            }
            if SetClipboardData(CF_UNICODETEXT, h).is_null() {
                return Err(clip_last_error("SetClipboardData", attempts));
            }
            handed_off = true; // the system owns h from here on
            Ok(())
        })();
        let close_ok = CloseClipboard() != 0;
        let close_code = if close_ok { 0 } else { GetLastError() };
        let outcome = match r {
            Err(e) => Err(e),
            Ok(()) if !close_ok => Err(ClipboardError::new("CloseClipboard", close_code, attempts)),
            Ok(()) => Ok(()),
        };
        if !handed_off {
            GlobalFree(h);
        }
        outcome.map(|_| (bytes, attempts))
    }
}

/// Clear the clipboard when the previous state was `empty` or `non_text`.
fn clipboard_clear() -> Result<u32, ClipboardError> {
    unsafe {
        let attempts = clipboard_open()?;
        let empty_ok = EmptyClipboard() != 0;
        let empty_code = if empty_ok { 0 } else { GetLastError() };
        let close_ok = CloseClipboard() != 0;
        let close_code = if close_ok { 0 } else { GetLastError() };
        if !empty_ok {
            Err(ClipboardError::new("EmptyClipboard", empty_code, attempts))
        } else if !close_ok {
            Err(ClipboardError::new("CloseClipboard", close_code, attempts))
        } else {
            Ok(attempts)
        }
    }
}

#[derive(Debug)]
struct ClipImageFile {
    dib: Vec<u8>,
    width: i64,
    height: i64,
    format: &'static str,
    sha256: String,
    source_bytes: usize,
}

#[derive(Clone, Copy)]
struct DibLayout {
    width: i64,
    height: i64,
    bits: u16,
    top_down: bool,
    pixel_offset: usize,
    row_bytes: usize,
    total: usize,
}

fn dib_layout(dib: &[u8]) -> Result<DibLayout, String> {
    let bad = |m: String| format!("bad_image_format: {m}");
    if dib.len() < 40 {
        return Err(bad(format!("dib too short ({} bytes)", dib.len())));
    }
    let u32le = |i: usize| u32::from_le_bytes([dib[i], dib[i + 1], dib[i + 2], dib[i + 3]]);
    let header_size = u32le(0) as usize;
    if header_size < 40 {
        return Err(bad(format!("unsupported dib header size {header_size}")));
    }
    let width = i32::from_le_bytes([dib[4], dib[5], dib[6], dib[7]]) as i64;
    let raw_height = i32::from_le_bytes([dib[8], dib[9], dib[10], dib[11]]) as i64;
    let planes = u16::from_le_bytes([dib[12], dib[13]]);
    let bits = u16::from_le_bytes([dib[14], dib[15]]);
    let compression = u32le(16);
    let clr_used = u32le(32) as usize;
    if planes != 1 {
        return Err(bad(format!("unsupported dib planes {planes}")));
    }
    if compression != 0 {
        return Err(bad(format!("unsupported dib compression {compression}")));
    }
    if bits != 24 && bits != 32 {
        return Err(bad(format!(
            "unsupported dib bit count {bits} (want 24 or 32)"
        )));
    }
    if width <= 0 || raw_height == 0 {
        return Err(bad(format!("bad dib dimensions {width}x{raw_height}")));
    }
    let height = raw_height.abs();
    check_clip_image_dims(width, height)?;
    let row_bytes = ((width as usize) * (bits as usize) / 8).div_ceil(4) * 4;
    let pixel_offset = header_size
        .checked_add(clr_used.saturating_mul(4))
        .ok_or_else(|| bad("dib palette offset overflow".to_string()))?;
    let total = pixel_offset
        .checked_add(row_bytes.saturating_mul(height as usize))
        .ok_or_else(|| bad("dib size overflow".to_string()))?;
    check_clip_image_len(total).map_err(|e| format!("too_large: {e}"))?;
    if dib.len() < total {
        return Err(bad(format!(
            "dib truncated ({} bytes available, {total} required)",
            dib.len()
        )));
    }
    Ok(DibLayout {
        width,
        height,
        bits,
        top_down: raw_height < 0,
        pixel_offset,
        row_bytes,
        total,
    })
}

fn dib_to_rgba(dib: &[u8]) -> Result<crate::cap::RgbaImg, String> {
    let layout = dib_layout(dib)?;
    let w = layout.width as usize;
    let h = layout.height as usize;
    let bpp = (layout.bits / 8) as usize;
    let mut rgba = vec![0u8; w * h * 4];
    for y in 0..h {
        let src_row = if layout.top_down { y } else { h - 1 - y };
        let row_start = layout.pixel_offset + src_row * layout.row_bytes;
        for x in 0..w {
            let s = row_start + x * bpp;
            let d = (y * w + x) * 4;
            rgba[d] = dib[s + 2];
            rgba[d + 1] = dib[s + 1];
            rgba[d + 2] = dib[s];
            rgba[d + 3] = if bpp >= 4 { dib[s + 3] } else { 255 };
        }
    }
    Ok(crate::cap::RgbaImg {
        w: layout.width as i32,
        h: layout.height as i32,
        rgba,
    })
}

fn rgba_to_dib(img: &crate::cap::RgbaImg) -> Result<Vec<u8>, String> {
    let bad = |m: String| format!("bad_image_format: {m}");
    let width = img.w as i64;
    let height = img.h as i64;
    check_clip_image_dims(width, height)?;
    let w = width as usize;
    let h = height as usize;
    if img.rgba.len() < w * h * 4 {
        return Err(bad(format!(
            "short pixel buffer ({} bytes for {width}x{height} RGBA)",
            img.rgba.len()
        )));
    }
    let pixel_bytes = w * h * 4;
    let total = 40 + pixel_bytes;
    check_clip_image_len(total).map_err(|e| format!("too_large: {e}"))?;
    let mut dib = vec![0u8; total];
    dib[0..4].copy_from_slice(&40u32.to_le_bytes());
    dib[4..8].copy_from_slice(&(width as i32).to_le_bytes());
    dib[8..12].copy_from_slice(&(height as i32).to_le_bytes());
    dib[12..14].copy_from_slice(&1u16.to_le_bytes());
    dib[14..16].copy_from_slice(&32u16.to_le_bytes());
    dib[20..24].copy_from_slice(&(pixel_bytes as u32).to_le_bytes());
    for y in 0..h {
        let src_row = h - 1 - y;
        for x in 0..w {
            let s = (src_row * w + x) * 4;
            let d = 40 + (y * w + x) * 4;
            dib[d] = img.rgba[s + 2];
            dib[d + 1] = img.rgba[s + 1];
            dib[d + 2] = img.rgba[s];
            dib[d + 3] = img.rgba[s + 3];
        }
    }
    Ok(dib)
}

#[cfg(test)]
fn dib_to_img(dib: &[u8]) -> Result<crate::cap::Img, String> {
    let layout = dib_layout(dib)?;
    let w = layout.width as usize;
    let h = layout.height as usize;
    let bytes_per_pixel = (layout.bits / 8) as usize;
    let mut px = vec![0u8; w * h * 3];
    for y in 0..h {
        let src_row = if layout.top_down { y } else { h - 1 - y };
        let row_start = layout.pixel_offset + src_row * layout.row_bytes;
        for x in 0..w {
            let s = row_start + x * bytes_per_pixel;
            let d = (y * w + x) * 3;
            px[d] = dib[s + 2];
            px[d + 1] = dib[s + 1];
            px[d + 2] = dib[s];
        }
    }
    Ok(crate::cap::Img {
        w: layout.width as i32,
        h: layout.height as i32,
        px,
    })
}

#[cfg(test)]
fn img_to_dib(img: &crate::cap::Img) -> Result<Vec<u8>, String> {
    let bad = |m: String| format!("bad_image_format: {m}");
    let width = img.w as i64;
    let height = img.h as i64;
    check_clip_image_dims(width, height)?;
    let w = width as usize;
    let h = height as usize;
    if img.px.len() < w * h * 3 {
        return Err(bad(format!(
            "short pixel buffer ({} bytes for {width}x{height} RGB)",
            img.px.len()
        )));
    }
    let pixel_bytes = w * h * 4;
    let total = 40 + pixel_bytes;
    check_clip_image_len(total).map_err(|e| format!("too_large: {e}"))?;
    let mut dib = vec![0u8; total];
    dib[0..4].copy_from_slice(&40u32.to_le_bytes());
    dib[4..8].copy_from_slice(&(width as i32).to_le_bytes());
    dib[8..12].copy_from_slice(&(height as i32).to_le_bytes());
    dib[12..14].copy_from_slice(&1u16.to_le_bytes());
    dib[14..16].copy_from_slice(&32u16.to_le_bytes());
    dib[20..24].copy_from_slice(&(pixel_bytes as u32).to_le_bytes());
    for y in 0..h {
        let src_row = h - 1 - y;
        for x in 0..w {
            let s = (src_row * w + x) * 3;
            let d = 40 + (y * w + x) * 4;
            dib[d] = img.px[s + 2];
            dib[d + 1] = img.px[s + 1];
            dib[d + 2] = img.px[s];
            dib[d + 3] = 255;
        }
    }
    Ok(dib)
}

fn png_dimensions(bytes: &[u8]) -> Result<(i64, i64), String> {
    let bad = |m: String| format!("bad_image_format: {m}");
    if bytes.len() < 24 || bytes[12..16] != *b"IHDR" {
        return Err(bad("png missing IHDR".to_string()));
    }
    let be =
        |i: usize| u32::from_be_bytes([bytes[i], bytes[i + 1], bytes[i + 2], bytes[i + 3]]) as i64;
    let (w, h) = (be(16), be(20));
    check_clip_image_dims(w, h)?;
    Ok((w, h))
}

fn parse_clip_image_file(bytes: &[u8]) -> Result<ClipImageFile, String> {
    let bad = |m: String| format!("bad_image_format: {m}");
    check_clip_image_len(bytes.len()).map_err(|e| format!("too_large: {e}"))?;
    let sha256 = crate::cap::sha256_hex(bytes);
    let source_bytes = bytes.len();
    let done = |dib: Vec<u8>, width: i64, height: i64, format: &'static str| ClipImageFile {
        dib,
        width,
        height,
        format,
        sha256: sha256.clone(),
        source_bytes,
    };
    if bytes.len() >= 8 && bytes[0..8] == [0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a] {
        let _ = png_dimensions(bytes)?;
        let img = crate::cap::decode_png_rgba(bytes).map_err(&bad)?;
        let dib = rgba_to_dib(&img)?;
        return Ok(done(dib, img.w as i64, img.h as i64, "png"));
    }
    if bytes.len() >= 18 && bytes[0] == b'B' && bytes[1] == b'M' {
        let dib = &bytes[14..];
        let layout = dib_layout(dib)?;
        return Ok(done(
            dib[..layout.total].to_vec(),
            layout.width,
            layout.height,
            "bmp",
        ));
    }
    if bytes.len() >= 4 {
        let hs = u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
        if (40..=124).contains(&hs) {
            let layout = dib_layout(bytes)?;
            return Ok(done(
                bytes[..layout.total].to_vec(),
                layout.width,
                layout.height,
                "dib",
            ));
        }
    }
    Err(bad(format!(
        "unsupported image file ({} bytes; want PNG, BMP or DIB)",
        bytes.len()
    )))
}

fn clipboard_image_path_arg(ad: &Map<String, Value>) -> Result<String, String> {
    match ad.get("path").and_then(|v| v.as_str()) {
        Some(s) if !s.trim().is_empty() => Ok(s.to_string()),
        _ => Err("clipboard_set_image needs a path string".to_string()),
    }
}

fn read_clip_image_file(path: &str) -> Result<ClipImageFile, (&'static str, String)> {
    let meta = std::fs::metadata(path).map_err(|e| {
        (
            "bad_image_path",
            format!("bad_image_path: cannot read image file {path}: {e}"),
        )
    })?;
    if !meta.is_file() {
        return Err((
            "bad_image_path",
            format!("bad_image_path: image path is not a file: {path}"),
        ));
    }
    if meta.len() > MAX_CLIP_IMAGE_BYTES as u64 {
        return Err((
            "too_large",
            format!(
                "too_large: clipboard image too large ({} bytes, max {MAX_CLIP_IMAGE_BYTES})",
                meta.len()
            ),
        ));
    }
    let bytes = std::fs::read(path).map_err(|e| {
        (
            "bad_image_path",
            format!("bad_image_path: cannot read image file {path}: {e}"),
        )
    })?;
    parse_clip_image_file(&bytes).map_err(|e| {
        if e.starts_with("too_large:") {
            ("too_large", e)
        } else {
            ("bad_image_format", e)
        }
    })
}

unsafe fn clip_alloc_copy(data: &[u8]) -> Result<*mut std::ffi::c_void, ClipboardError> {
    let h = GlobalAlloc(GMEM_MOVEABLE, data.len());
    if h.is_null() {
        return Err(clip_last_error("GlobalAlloc", 0));
    }
    let p = GlobalLock(h);
    if p.is_null() {
        let e = clip_last_error("GlobalLock", 0);
        GlobalFree(h);
        return Err(e);
    }
    std::ptr::copy_nonoverlapping(data.as_ptr(), p as *mut u8, data.len());
    GlobalUnlock(h);
    Ok(h)
}

fn clipboard_set_formats(formats: &[(u32, Vec<u8>)]) -> Result<(usize, u32), ClipboardError> {
    let total: usize = formats.iter().map(|(_, b)| b.len()).sum();
    let mut handles: Vec<(*mut std::ffi::c_void, bool)> = Vec::new();
    for (_, bytes) in formats {
        match unsafe { clip_alloc_copy(bytes) } {
            Ok(h) => handles.push((h, false)),
            Err(e) => {
                for (h, _) in &handles {
                    unsafe { GlobalFree(*h) };
                }
                return Err(e);
            }
        }
    }
    let attempts = match clipboard_open() {
        Ok(n) => n,
        Err(e) => {
            for (h, _) in &handles {
                unsafe { GlobalFree(*h) };
            }
            return Err(e);
        }
    };
    let outcome = unsafe {
        let mut oc: Result<(), ClipboardError> = Ok(());
        if EmptyClipboard() == 0 {
            oc = Err(clip_last_error("EmptyClipboard", attempts));
        } else {
            for (idx, (fmt, _)) in formats.iter().enumerate() {
                if SetClipboardData(*fmt, handles[idx].0).is_null() {
                    oc = Err(clip_last_error("SetClipboardData", attempts));
                    break;
                }
                handles[idx].1 = true;
            }
        }
        let close_ok = CloseClipboard() != 0;
        let close_code = if close_ok { 0 } else { GetLastError() };
        if oc.is_ok() && !close_ok {
            oc = Err(ClipboardError::new("CloseClipboard", close_code, attempts));
        }
        for (h, handed) in &handles {
            if !handed {
                GlobalFree(*h);
            }
        }
        oc
    };
    outcome.map(|_| (total, attempts))
}

fn clipboard_set_dib(dib: &[u8]) -> Result<(usize, u32), ClipboardError> {
    check_clip_image_len(dib.len()).map_err(|_| ClipboardError::new("clip_dib_len", 0, 0))?;
    clipboard_set_formats(&[(CF_DIB, dib.to_vec())])
}

fn clipboard_restore_previous(previous: &ClipboardPrevious) -> Result<(), ClipboardError> {
    match previous {
        ClipboardPrevious::Text(s) => clipboard_set_text(s).map(|_| ()),
        ClipboardPrevious::Image(d) => clipboard_set_dib(d).map(|_| ()),
        ClipboardPrevious::TextImage(s, d) => {
            check_clip_len(s.chars().count()).map_err(|_| ClipboardError::new("clip_len", 0, 0))?;
            check_clip_image_len(d.len()).map_err(|_| ClipboardError::new("clip_dib_len", 0, 0))?;
            let units: Vec<u16> = s.encode_utf16().chain(std::iter::once(0)).collect();
            let mut text_bytes = Vec::with_capacity(units.len() * 2);
            for u in &units {
                text_bytes.extend_from_slice(&u.to_le_bytes());
            }
            clipboard_set_formats(&[(CF_UNICODETEXT, text_bytes), (CF_DIB, d.clone())]).map(|_| ())
        }
        ClipboardPrevious::Empty | ClipboardPrevious::NonText => clipboard_clear().map(|_| ()),
        ClipboardPrevious::Incomplete(_) => Ok(()),
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum ClipboardGetImageError {
    NoImageFormat,
    TooLarge(usize),
    Unavailable(ClipboardError),
}

impl From<ClipboardError> for ClipboardGetImageError {
    fn from(e: ClipboardError) -> Self {
        ClipboardGetImageError::Unavailable(e)
    }
}

impl ClipboardGetImageError {
    fn wire(&self) -> (&'static str, String) {
        match self {
            ClipboardGetImageError::NoImageFormat => (
                "no_image_format",
                "no_image_format: the clipboard holds no CF_DIB (it may be empty or hold text or another format)".to_string(),
            ),
            ClipboardGetImageError::TooLarge(n) => (
                "too_large",
                format!("too_large: clipboard image too large ({n} bytes, max {MAX_CLIP_IMAGE_BYTES})"),
            ),
            ClipboardGetImageError::Unavailable(e) => ("clipboard_unavailable", e.text()),
        }
    }
}

fn clipboard_get_image_dib() -> Result<(Vec<u8>, u32), ClipboardGetImageError> {
    if unsafe { IsClipboardFormatAvailable(CF_DIB) } == 0 {
        return Err(ClipboardGetImageError::NoImageFormat);
    }
    unsafe {
        let attempts = clipboard_open()?;
        let r = (|| -> Result<Vec<u8>, ClipboardGetImageError> {
            if IsClipboardFormatAvailable(CF_DIB) == 0 {
                return Err(ClipboardGetImageError::NoImageFormat);
            }
            let h = GetClipboardData(CF_DIB);
            if h.is_null() {
                return Err(clip_last_error("GetClipboardData", attempts).into());
            }
            let bytes = GlobalSize(h) as usize;
            if bytes > MAX_CLIP_IMAGE_BYTES {
                return Err(ClipboardGetImageError::TooLarge(bytes));
            }
            if bytes < 40 {
                return Err(ClipboardError::new("GlobalSize", 0, attempts).into());
            }
            let p = GlobalLock(h);
            if p.is_null() {
                return Err(clip_last_error("GlobalLock", attempts).into());
            }
            let dib = std::slice::from_raw_parts(p as *const u8, bytes).to_vec();
            GlobalUnlock(h);
            Ok(dib)
        })();
        let close_ok = CloseClipboard() != 0;
        let close_code = if close_ok { 0 } else { GetLastError() };
        let dib = r?;
        if !close_ok {
            return Err(ClipboardError::new("CloseClipboard", close_code, attempts).into());
        }
        Ok((dib, attempts))
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum ClipboardWriteError {
    Unavailable(ClipboardError),
    RestoreUnsafe(String),
}

impl ClipboardWriteError {
    fn wire(&self) -> (&'static str, String) {
        match self {
            ClipboardWriteError::Unavailable(e) => ("clipboard_unavailable", e.text()),
            ClipboardWriteError::RestoreUnsafe(reason) => (
                "clipboard_restore_unsafe",
                format!(
                    "clipboard_restore_unsafe: restore_clipboard:true but the current clipboard cannot be fully snapshot, so nothing was written and the clipboard was left untouched ({reason})"
                ),
            ),
        }
    }
}

/// Per-burst clipboard ledger: one snapshot before the first write, one
/// restore after the last action, with typed failures reported and never
/// panicking. No clipboard handle is held between actions, so the owner is
/// never blocked from using their own clipboard for the length of a burst.
struct ClipboardLedger {
    restore: bool,
    previous: Option<ClipboardPrevious>,
    writes: i64,
    restores: i64,
    bytes: i64,
    error: Option<ClipboardError>,
}

impl ClipboardLedger {
    fn new(restore: bool) -> Self {
        ClipboardLedger {
            restore,
            previous: None,
            writes: 0,
            restores: 0,
            bytes: 0,
            error: None,
        }
    }

    fn before_write(&mut self) -> Result<(), ClipboardWriteError> {
        if self.previous.is_none() {
            let snap = clipboard_snapshot().map_err(ClipboardWriteError::Unavailable)?;
            self.previous = Some(snap);
        }
        if self.restore {
            if let Some(ClipboardPrevious::Incomplete(reason)) = &self.previous {
                return Err(ClipboardWriteError::RestoreUnsafe(reason.clone()));
            }
        }
        Ok(())
    }

    fn wrote(&mut self, bytes: usize) {
        self.writes += 1;
        self.bytes += bytes as i64;
    }

    /// Run after the last action, including a partial or failed burst. The
    /// snapshot stays in place so the report keeps saying what was found.
    fn finish(&mut self) {
        if !self.restore || self.writes == 0 {
            return;
        }
        let Some(previous) = self.previous.clone() else {
            return;
        };
        let r = clipboard_restore_previous(&previous);
        match r {
            Ok(()) => self.restores += 1,
            Err(e) => self.error = Some(e),
        }
    }

    fn to_map(&self) -> Map<String, Value> {
        let mut m = Map::new();
        m.insert("writes".to_string(), Value::from(self.writes));
        m.insert("restores".to_string(), Value::from(self.restores));
        m.insert(
            "previous".to_string(),
            Value::from(self.previous.as_ref().map(|p| p.label()).unwrap_or("none")),
        );
        m.insert("bytes".to_string(), Value::from(self.bytes));
        if let Some(e) = &self.error {
            m.insert("error".to_string(), Value::from(e.text()));
        }
        m
    }
}

/// Signed 16-bit range a window message can carry in one lParam half.
const MSG_COORD_MIN: i64 = -32768;
const MSG_COORD_MAX: i64 = 32767;

fn bg_lparam(x: i64, y: i64) -> LPARAM {
    (((y as u32 & 0xFFFF) << 16) | (x as u32 & 0xFFFF)) as i32 as isize
}

/// Refuse coordinates a message lParam cannot carry. `bg_lparam` packs each
/// axis into 16 bits, so 40000 would silently become -25536 and the posting
/// would report success at the wrong point. Typed, before any message.
fn msg_coords(x: i64, y: i64) -> Result<(i64, i64), String> {
    if !(MSG_COORD_MIN..=MSG_COORD_MAX).contains(&x)
        || !(MSG_COORD_MIN..=MSG_COORD_MAX).contains(&y)
    {
        return Err(format!(
            "bad_coordinates: message coordinates are signed 16-bit (got x={x}, y={y}; allowed \
             {}..={}); nothing was posted",
            MSG_COORD_MIN, MSG_COORD_MAX
        ));
    }
    Ok((x, y))
}

fn bg_client(hwnd: i64, x: &Value, y: &Value) -> Result<(i64, i64), String> {
    let xi = py_int(x).map_err(|e| format!("ScreenToClient failed: {e}"))?;
    let yi = py_int(y).map_err(|e| format!("ScreenToClient failed: {e}"))?;
    for (v, name) in [(xi, "x"), (yi, "y")] {
        if v < i32::MIN as i64 || v > i32::MAX as i64 {
            return Err(format!(
                "bad_coordinates: screen {name} out of i32 range (got {v}; allowed {}..={}); a \
                 cast would wrap and post at the wrong point, so nothing was posted",
                i32::MIN,
                i32::MAX
            ));
        }
    }
    unsafe {
        let mut pt = POINT {
            x: xi as i32,
            y: yi as i32,
        };
        if ScreenToClient(hwnd as HWND, &mut pt) != 0 {
            Ok((pt.x as i64, pt.y as i64))
        } else {
            Err("ScreenToClient failed: ScreenToClient returned FALSE".to_string())
        }
    }
}

fn bg_key_lparam(vk: u16, keyup: bool) -> LPARAM {
    unsafe {
        let sc = MapVirtualKeyW(vk as u32, MAPVK_VK_TO_VSC) & 0xFF;
        let mut lp: u32 = 1 | (sc << 16);
        if keyup {
            lp |= (1 << 30) | (1 << 31);
        }
        lp as i32 as isize
    }
}

fn bg_post(hwnd: i64, msg: u32, w: u64, l: LPARAM) -> bool {
    unsafe { PostMessageW(hwnd as HWND, msg, w as usize, l) != 0 }
}

/// Virtual keys whose key messages carry the extended bit (bit 24) in
/// lParam: navigation/edit block, Win keys, Apps, Divide, NumLock and the
/// right-hand Ctrl/Menu.
fn is_extended_vk(vk: u16) -> bool {
    matches!(
        vk,
        0x21..=0x28 | 0x2D | 0x2E | 0x5B..=0x5D | 0x6F | 0x90 | 0xA3 | 0xA5
    )
}

/// lParam for one posted key message: repeat 1, scan code from
/// `MapVirtualKeyW`, extended bit for the extended set, context code when
/// Alt is held, previous-state + transition bits on key-up. Proven against
/// a live PotPlayer: Space down is `1 | (0x39 << 16)` = `0x00390001`,
/// Space up ORs bits 30/31 = `0xC0390001`.
fn posted_key_lparam(vk: u16, keyup: bool, alt: bool) -> LPARAM {
    let sc = unsafe { MapVirtualKeyW(vk as u32, MAPVK_VK_TO_VSC) } & 0xFF;
    let mut lp: u32 = 1 | (sc << 16);
    if is_extended_vk(vk) {
        lp |= 1 << 24;
    }
    if alt {
        lp |= 1 << 29;
    }
    if keyup {
        lp |= (1 << 30) | (1 << 31);
    }
    lp as i32 as isize
}

/// Key-down half of one posted key: (msg, wparam, lparam) triples. Alt
/// travels as WM_SYSKEYDOWN/UP; a layout Shift wraps the key.
fn posted_key_downs(code: &KeyCode) -> Vec<(u32, u64, LPARAM)> {
    match code {
        KeyCode::Vk(vk, shift) => {
            let alt = *vk == 0x12;
            let dm = if alt { 0x0104 } else { 0x0100 };
            let mut v = Vec::new();
            if *shift {
                v.push((dm, VK_SHIFT as u64, posted_key_lparam(VK_SHIFT, false, alt)));
            }
            v.push((dm, *vk as u64, posted_key_lparam(*vk, false, alt)));
            v
        }
        KeyCode::Uni(ch) => utf16_units(&ch.to_string())
            .into_iter()
            .map(|u| (0x0102, u as u64, 1))
            .collect(),
    }
}

/// Key-up half of one posted key, in release order.
fn posted_key_ups(code: &KeyCode) -> Vec<(u32, u64, LPARAM)> {
    match code {
        KeyCode::Vk(vk, shift) => {
            let alt = *vk == 0x12;
            let um = if alt { 0x0105 } else { 0x0101 };
            let mut v = Vec::new();
            v.push((um, *vk as u64, posted_key_lparam(*vk, true, alt)));
            if *shift {
                v.push((um, VK_SHIFT as u64, posted_key_lparam(VK_SHIFT, true, alt)));
            }
            v
        }
        KeyCode::Uni(ch) => utf16_units(&ch.to_string())
            .into_iter()
            .map(|u| (0x0102, u as u64, 1))
            .collect(),
    }
}

/// Capture the locked target at native pixels for posted-key verify:
/// the same window lock, lossless PNG, no grid, no elements. A capture
/// failure is an error, never a guessed effect. One bounded retry rides
/// out a transient render race (a window that has not finished painting
/// reads back blank once); a persistent failure stays an error.
fn verify_capture(hwnd: i64) -> Result<crate::cap::Img, String> {
    match verify_capture_once(hwnd) {
        Ok(im) => Ok(im),
        Err(first) => {
            std::thread::sleep(std::time::Duration::from_millis(300));
            verify_capture_once(hwnd).map_err(|second| format!("{second} (first attempt: {first})"))
        }
    }
}

/// One verify capture attempt.
fn verify_capture_once(hwnd: i64) -> Result<crate::cap::Img, String> {
    let args = crate::screen::ShotArgs {
        element: None,
        allow_blank: false,
        display: -1,
        region: None,
        window: None,
        max_px: None,
        fmt: "png".to_string(),
        quality: None,
        grid: false,
        allow_crop_fallback: false,
        elements: false,
        out: None,
        target: Some(serde_json::json!({ "hwnd": hwnd })),
        privacy_masks: vec![],
    };
    let reply: Value = serde_json::from_str(&crate::screen::dispatch_screenshot(&args))
        .map_err(|e| format!("verify capture unparseable: {e}"))?;
    if reply.get("isError") == Some(&Value::from(true)) {
        let detail = reply
            .get("content")
            .and_then(|c| c.as_array())
            .map(|blocks| {
                blocks
                    .iter()
                    .filter_map(|b| b.get("text").and_then(|t| t.as_str()))
                    .collect::<Vec<_>>()
                    .join(" | ")
            })
            .unwrap_or_else(|| "capture failed".to_string());
        return Err(detail);
    }
    let b64 = reply
        .get("content")
        .and_then(|c| c.as_array())
        .and_then(|blocks| {
            blocks
                .iter()
                .find_map(|b| b.get("data").and_then(|d| d.as_str()))
        })
        .ok_or_else(|| "verify capture returned no image".to_string())?;
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(b64)
        .map_err(|e| format!("verify capture is not base64: {e}"))?;
    crate::cap::decode_png(&bytes).map_err(|e| format!("verify capture: {e}"))
}

/// Class probe for text-input controls (classic EDIT plus RichEdit
/// flavors such as RichEditD2DPT backing the Win11 Notepad document).
fn bg_is_text_control(h: HWND) -> bool {
    unsafe {
        let mut buf = vec![0u16; 256];
        let n = GetClassNameW(h, buf.as_mut_ptr(), buf.len() as i32);
        if n <= 0 {
            return false;
        }
        let cls = String::from_utf16_lossy(&buf[..n as usize]).to_lowercase();
        cls.contains("edit") || cls.contains("rich")
    }
}

/// Writable-text probe: a text-input control that is not read-only.
/// Typing into a read-only control is a silent no-op, so the descendant
/// walk prefers a control that can actually receive the text.
fn bg_is_writable_text_control(h: HWND) -> bool {
    if !bg_is_text_control(h) {
        return false;
    }
    unsafe {
        const GWL_STYLE: i32 = -16;
        const ES_READONLY: u32 = 0x0800;
        let style =
            windows_sys::Win32::UI::WindowsAndMessaging::GetWindowLongPtrW(h, GWL_STYLE) as u32;
        style & ES_READONLY == 0
    }
}

fn bg_descend(h: HWND, out: &mut Vec<HWND>) {
    if let Ok(kids) = crate::enum_child_windows(h) {
        for k in kids {
            out.push(k);
            bg_descend(k, out);
        }
    }
}

/// Text-input target under background delivery (plain `background` and
/// `desktop:"hidden"` share `bg_execute`): keyboard messages posted to a
/// top-level frame are dispatched to the frame's own window proc, which for
/// editors (Notepad) never reaches the child EDIT control ÔÇö so the hidden
/// readback comes back empty. Resolve the control that would actually
/// receive typed text: the thread's focused control when it is itself
/// writable text input (GetGUIThreadInfo, the caret owner), else the first
/// visible + enabled + writable text control in the descendant tree (the
/// document), else the window itself. A bare focus window (tab strip,
/// toolbar) would swallow WM_CHAR, so focus only counts when it is text
/// input; a read-only control would swallow it silently, so writable wins.
/// The descendant walk is recursive because modern editors nest the document
/// deeper than one level. Never activates or focuses; PostMessage-only, so
/// the owner's desktop is untouched.
fn bg_text_target(hwnd: i64) -> i64 {
    unsafe {
        let target = hwnd as HWND;
        if IsWindow(target) == 0 {
            return hwnd;
        }
        let thread = GetWindowThreadProcessId(target, std::ptr::null_mut());
        if thread != 0 {
            let mut info: GUITHREADINFO = std::mem::zeroed();
            info.cbSize = std::mem::size_of::<GUITHREADINFO>() as u32;
            if GetGUIThreadInfo(thread, &mut info) != 0 {
                let f = info.hwndFocus;
                if !f.is_null()
                    && f as i64 != hwnd
                    && IsChild(target, f) != 0
                    && bg_is_writable_text_control(f)
                {
                    return f as i64;
                }
            }
        }
        let mut descendants: Vec<HWND> = Vec::new();
        bg_descend(target, &mut descendants);
        for k in descendants {
            if IsWindowVisible(k) == 0 || IsWindowEnabled(k) == 0 {
                continue;
            }
            if bg_is_writable_text_control(k) {
                return k as i64;
            }
        }
        hwnd
    }
}

/// Posted input the target refuses: a typed `background_unavailable`, never
/// an escalation to foreground input.
const BG_POST_FAILED: &str = "background_unavailable: PostMessage failed (the target may have \
                              closed, or its message queue refuses messages); nothing escalated \
                              to foreground input";

/// Client point for a posted message. `client_coords` is the target-lock
/// convention (x/y are client-area physical pixels, used as given); false is
/// the legacy `background` convention (x/y are virtual-desktop screen pixels,
/// converted with ScreenToClient). Both end in the same exact integer pair.
fn bg_point(hwnd: i64, a: &Map<String, Value>, client_coords: bool) -> Result<(i64, i64), String> {
    let xv = a.get("x").ok_or_else(|| "needs x and y".to_string())?;
    let yv = a.get("y").ok_or_else(|| "needs x and y".to_string())?;
    let xi = py_int(xv).map_err(|e| format!("bad x: {e}"))?;
    let yi = py_int(yv).map_err(|e| format!("bad y: {e}"))?;
    let (cx, cy) = if client_coords {
        (xi, yi)
    } else {
        bg_client(hwnd, xv, yv)?
    };
    msg_coords(cx, cy)
}

fn bg_buttons(btn: &str) -> Option<(u32, u32, u64)> {
    match btn {
        "left" => Some((0x0201, 0x0202, 0x0001)),
        "right" => Some((0x0204, 0x0205, 0x0002)),
        "middle" => Some((0x0207, 0x0208, 0x0010)),
        _ => None,
    }
}

fn posted_click_messages(btn: &str, count: i64) -> Option<Vec<(u32, u64)>> {
    let (dn, up, held) = bg_buttons(btn)?;
    let dbl = dn + 2;
    let mut out = Vec::new();
    for i in 0..count.max(1) {
        out.push((if i == 1 { dbl } else { dn }, held));
        out.push((up, 0));
    }
    Some(out)
}

fn element_click_needs_posted(a: &Map<String, Value>) -> bool {
    let count = opt_py_int(a, "count", 1).unwrap_or(0);
    bg_btn_name(a) != "left" || count != 1
}

fn bg_btn_name(a: &Map<String, Value>) -> String {
    match a.get("button") {
        None => "left".to_string(),
        Some(v) => py_str(v).to_lowercase(),
    }
}

fn bg_btn_raw(a: &Map<String, Value>) -> String {
    match a.get("button") {
        None => "None".to_string(),
        Some(v) => py_str(v),
    }
}

/// Returns (ok, error, posted_count). Never activates/focuses/raises.
fn bg_execute(
    hwnd: i64,
    a: &Map<String, Value>,
    client_coords: bool,
    allow_keyboard: bool,
) -> (bool, Option<String>, i64) {
    let typ = a.get("type").and_then(|v| v.as_str()).unwrap_or("");
    let hover = matches!(a.get("hover"), Some(v) if py_truthy(v));
    if typ == "hover" {
        let (cx, cy) = match bg_point(hwnd, a, client_coords) {
            Ok(p) => p,
            Err(e) => return (false, Some(e), 0),
        };
        if !bg_post(hwnd, 0x0200, 0, bg_lparam(cx, cy)) {
            return (false, Some(BG_POST_FAILED.to_string()), 0);
        }
        return (true, None, 1);
    }
    if typ == "click" {
        let btn = bg_btn_name(a);
        if bg_buttons(&btn).is_none() {
            return (
                false,
                Some(format!("unknown button \"{}\"", bg_btn_raw(a))),
                0,
            );
        }
        if !a.contains_key("x") || !a.contains_key("y") {
            return (false, Some("click needs x and y".to_string()), 0);
        }
        let count = match opt_py_int(a, "count", 1) {
            Ok(c) => c.max(1),
            Err(_) => return (false, Some("click count must be an int".to_string()), 0),
        };
        if count > MAX_CLICK_COUNT {
            return (
                false,
                Some(format!("click count absurd (>{MAX_CLICK_COUNT}): {count}")),
                0,
            );
        }
        let (cx, cy) = match bg_point(hwnd, a, client_coords) {
            Ok(p) => p,
            Err(e) => return (false, Some(e), 0),
        };
        let lp = bg_lparam(cx, cy);
        let mut n = 0i64;
        if hover {
            if !bg_post(hwnd, 0x0200, 0, lp) {
                return (false, Some(BG_POST_FAILED.to_string()), n);
            }
            n += 1;
        }
        let plan = posted_click_messages(&btn, count).unwrap_or_default();
        for (msg, w) in plan {
            if !bg_post(hwnd, msg, w, lp) {
                return (false, Some(BG_POST_FAILED.to_string()), n);
            }
            n += 1;
        }
        return (true, None, n);
    }
    if typ == "down" || typ == "up" {
        let btn = bg_btn_name(a);
        let Some((dn, up, held)) = bg_buttons(&btn) else {
            return (
                false,
                Some(format!("unknown button \"{}\"", bg_btn_raw(a))),
                0,
            );
        };
        let lp = match bg_point(hwnd, a, client_coords) {
            Ok((cx, cy)) => bg_lparam(cx, cy),
            Err(e) => return (false, Some(e), 0),
        };
        let msg = if typ == "down" { dn } else { up };
        let w = if typ == "down" { held } else { 0 };
        if !bg_post(hwnd, msg, w, lp) {
            return (false, Some(BG_POST_FAILED.to_string()), 0);
        }
        return (true, None, 1);
    }
    if typ == "drag" {
        let btn = bg_btn_name(a);
        let Some((dn, up, held)) = bg_buttons(&btn) else {
            return (
                false,
                Some(format!("unknown button \"{}\"", bg_btn_raw(a))),
                0,
            );
        };
        let pt = |key: &str| -> Result<(i64, i64), String> {
            let v = a.get(key).ok_or_else(|| format!("drag needs {key}"))?;
            match v {
                Value::Array(arr) if arr.len() == 2 => {
                    let mut m = Map::new();
                    m.insert("x".to_string(), arr[0].clone());
                    m.insert("y".to_string(), arr[1].clone());
                    bg_point(hwnd, &m, client_coords)
                }
                _ => Err(format!("drag {key} must be [x,y]")),
            }
        };
        let (fx, fy) = match pt("from") {
            Ok(p) => p,
            Err(e) => return (false, Some(e), 0),
        };
        let (tx, ty) = match pt("to") {
            Ok(p) => p,
            Err(e) => return (false, Some(e), 0),
        };
        let from = bg_lparam(fx, fy);
        let to = bg_lparam(tx, ty);
        let mut n = 0i64;
        for (msg, w, lp) in [(dn, held, from), (0x0200u32, 0u64, to), (up, 0u64, to)] {
            if !bg_post(hwnd, msg, w, lp) {
                return (false, Some(BG_POST_FAILED.to_string()), n);
            }
            n += 1;
        }
        return (true, None, n);
    }
    if typ == "scroll" {
        let amount = match opt_py_int(a, "amount", 1) {
            Ok(v) => v,
            Err(e) => return (false, Some(e), 0),
        };
        let axis = match a.get("axis") {
            None | Some(Value::Null) => "v".to_string(),
            Some(v) => py_str(v).to_lowercase(),
        };
        let (msg, delta) = match scroll_wheel(&axis, amount) {
            Ok((flag, data)) => (
                if flag == M_WHEEL {
                    0x020Au32
                } else {
                    0x020Eu32
                },
                data as u16 as u64,
            ),
            Err(e) => return (false, Some(e), 0),
        };
        let (cx, cy) = match bg_point(hwnd, a, client_coords) {
            Ok(p) => p,
            Err(e) => return (false, Some(e), 0),
        };
        let (sx, sy) = if client_coords {
            match crate::target::client_point_to_screen(hwnd, cx, cy) {
                Some(p) => p,
                None => return (false, Some("ClientToScreen failed".to_string()), 0),
            }
        } else {
            (cx, cy)
        };
        let (sx, sy) = match msg_coords(sx, sy) {
            Ok(p) => p,
            Err(e) => return (false, Some(e), 0),
        };
        let lp = bg_lparam(sx, sy);
        if !bg_post(hwnd, msg, delta << 16, lp) {
            return (false, Some(BG_POST_FAILED.to_string()), 0);
        }
        return (true, None, 1);
    }
    if matches!(typ, "type" | "key" | "hotkey") && !allow_keyboard {
        return (
            false,
            Some(
                "no_foreground_policy: keyboard input is never posted to the owner's desktop \
                 (WM_CHAR/WM_KEYDOWN bypass the input queue and are ignored by many controls), \
                 and no flag buys a foreground act: this cannot be done under the background-only \
                 policy. type with an element works only on the server's own hidden desktop. \
                 Nothing was posted."
                    .to_string(),
            ),
            0,
        );
    }
    if typ == "type" {
        let text = match a.get("text") {
            None => String::new(),
            Some(v) => py_str(v),
        };
        let tgt = bg_text_target(hwnd);
        let mut n = 0i64;
        for unit in utf16_units(&text) {
            if !bg_post(tgt, 0x0102, unit as u64, 1) {
                return (false, Some(BG_POST_FAILED.to_string()), n);
            }
            n += 1;
        }
        return (true, None, n);
    }
    if typ == "key" {
        let name = match a.get("name") {
            None => String::new(),
            Some(v) => py_str(v),
        };
        let code = match vk_of(&name) {
            Ok(v) => v,
            Err(e) => return (false, Some(e), 0),
        };
        let tgt = bg_text_target(hwnd);
        match code {
            KeyCode::Vk(vk, shift) => {
                let (dm, um) = if vk == 0x12 {
                    (0x0104, 0x0105)
                } else {
                    (0x0100, 0x0101)
                };
                let mut n = 0i64;
                if shift && !bg_post(tgt, dm, VK_SHIFT as u64, bg_key_lparam(VK_SHIFT, false)) {
                    return (false, Some(BG_POST_FAILED.to_string()), n);
                }
                if shift {
                    n += 1;
                }
                if !bg_post(tgt, dm, vk as u64, bg_key_lparam(vk, false)) {
                    return (false, Some(BG_POST_FAILED.to_string()), n);
                }
                n += 1;
                if !bg_post(tgt, um, vk as u64, bg_key_lparam(vk, true)) {
                    return (false, Some(BG_POST_FAILED.to_string()), n);
                }
                n += 1;
                if shift && !bg_post(tgt, um, VK_SHIFT as u64, bg_key_lparam(VK_SHIFT, true)) {
                    return (false, Some(BG_POST_FAILED.to_string()), n);
                }
                if shift {
                    n += 1;
                }
                return (true, None, n);
            }
            KeyCode::Uni(ch) => {
                let mut n = 0i64;
                for unit in utf16_units(&ch.to_string()) {
                    if !bg_post(tgt, 0x0102, unit as u64, 1) {
                        return (false, Some(BG_POST_FAILED.to_string()), n);
                    }
                    n += 1;
                }
                return (true, None, n);
            }
        }
    }
    if typ == "hotkey" {
        let keys: Result<Vec<String>, String> = match a.get("keys") {
            None => Ok(vec![]),
            Some(Value::Array(arr)) => Ok(arr.iter().map(py_str).collect()),
            Some(Value::String(s)) => Ok(s.chars().map(|c| c.to_string()).collect()),
            Some(v) => Err(format!("'{}' object is not iterable", py_type_name(v))),
        };
        let keys = match keys {
            Ok(k) => k,
            Err(e) => return (false, Some(e), 0),
        };
        if keys.is_empty() {
            return (false, Some("hotkey needs non-empty keys".to_string()), 0);
        }
        let mut codes = Vec::with_capacity(keys.len());
        for k in &keys {
            match vk_of(k) {
                Ok(v) => codes.push(v),
                Err(e) => return (false, Some(e), 0),
            }
        }
        let has_alt = codes
            .iter()
            .any(|c| matches!(c, KeyCode::Vk(vk, _) if *vk == 0x12));
        let (dm, um) = if has_alt {
            (0x0104, 0x0105)
        } else {
            (0x0100, 0x0101)
        };
        let mut n = 0i64;
        let tgt = bg_text_target(hwnd);
        for c in &codes {
            match c {
                KeyCode::Vk(vk, shift) => {
                    if *shift {
                        if !bg_post(tgt, dm, VK_SHIFT as u64, bg_key_lparam(VK_SHIFT, false)) {
                            return (false, Some(BG_POST_FAILED.to_string()), n);
                        }
                        n += 1;
                    }
                    if !bg_post(tgt, dm, *vk as u64, bg_key_lparam(*vk, false)) {
                        return (false, Some(BG_POST_FAILED.to_string()), n);
                    }
                    n += 1;
                }
                KeyCode::Uni(ch) => {
                    for unit in utf16_units(&ch.to_string()) {
                        if !bg_post(tgt, 0x0102, unit as u64, 1) {
                            return (false, Some(BG_POST_FAILED.to_string()), n);
                        }
                        n += 1;
                    }
                }
            }
        }
        for c in codes.iter().rev() {
            match c {
                KeyCode::Vk(vk, shift) => {
                    if !bg_post(tgt, um, *vk as u64, bg_key_lparam(*vk, true)) {
                        return (false, Some(BG_POST_FAILED.to_string()), n);
                    }
                    n += 1;
                    if *shift {
                        if !bg_post(tgt, um, VK_SHIFT as u64, bg_key_lparam(VK_SHIFT, true)) {
                            return (false, Some(BG_POST_FAILED.to_string()), n);
                        }
                        n += 1;
                    }
                }
                KeyCode::Uni(ch) => {
                    for unit in utf16_units(&ch.to_string()) {
                        if !bg_post(tgt, 0x0102, unit as u64, 1) {
                            return (false, Some(BG_POST_FAILED.to_string()), n);
                        }
                        n += 1;
                    }
                }
            }
        }
        return (true, None, n);
    }
    (
        false,
        Some(format!(
            "unknown action type \"{typ}\" for background delivery"
        )),
        0,
    )
}

/// Pure element-wait decision: given whether a matching control was found
/// and (when found) whether it is enabled, decide per `state`. Unit-tested;
/// the polling loop only feeds it live observations.
fn element_wait_satisfied(state: &str, found: bool, enabled: Option<bool>) -> bool {
    match state {
        "disappear" => !found,
        "appear" => found,
        "enabled" => found && enabled == Some(true),
        "disabled" => found && enabled == Some(false),
        _ => false,
    }
}

/// Enabled state for a matched entry: UIA CurrentIsEnabled by path on the
/// uia backend, Win32 IsWindowEnabled on the entry hwnd otherwise. None on
/// any failure (unreadable, unhosted, stale) ÔÇö the waiter treats that as
/// unsatisfied and keeps polling rather than failing the burst.
fn wf_element_enabled(tgt: i64, backend: &str, entry: &Map<String, Value>) -> Option<bool> {
    if backend == "uia" {
        let path = entry_str(entry, "path");
        crate::uia::uia_is_enabled(tgt as HWND, &path).ok()
    } else {
        let h = entry.get("hwnd").and_then(|v| v.as_i64()).unwrap_or(0);
        if h == 0 {
            return None;
        }
        unsafe { Some(IsWindowEnabled(h as HWND) != 0) }
    }
}

/// W2.3: is the control about to be reported still the one the selector
/// matches, with the same identity? The enabled read and the reported entry
/// are two separate UIA reads, so without this a control replaced between them
/// is reported as the winner while its successor satisfied the condition. One
/// fresh paged scan makes the report name a control that existed when it was
/// named; the scan pages exactly like the polling loop, so a control past the
/// first page is confirmed where it was found.
fn wf_winner_current(hwnd: HWND, elem: &Value, winner: &Map<String, Value>) -> bool {
    let model = crate::shot::fresh_model(hwnd, 20);
    match match_element(&model.entries, Some(elem), None).0 {
        Some(e) => entry_str(&e, "fp") == entry_str(winner, "fp"),
        None => false,
    }
}

fn resolve_model_entry(
    hwnd: i64,
    prefer_depth: i64,
    spec: Option<&Value>,
    index: Option<&Value>,
) -> (crate::shot::ElementModel, MatchOut) {
    fn model_of(whole: &crate::shot::ElementModel) -> crate::shot::ElementModel {
        crate::shot::ElementModel {
            entries: whole.entries.clone(),
            truncated: whole.truncated,
            backend: whole.backend.clone(),
            detail: whole.detail.clone(),
            next_offset: None,
        }
    }
    let mut depth = prefer_depth.clamp(1, 20);
    loop {
        let whole = crate::shot::cached_model(hwnd as HWND, depth);
        let model = model_of(&whole);
        let out = match_element(&model.entries, spec, index);
        if out.0.is_some() || out.2.is_some() {
            return (model, out);
        }
        if depth >= 20 {
            let fresh = crate::shot::refresh_model(hwnd as HWND, 20);
            let fmodel = model_of(&fresh);
            let fout = match_element(&fmodel.entries, spec, index);
            return (fmodel, fout);
        }
        depth = (depth * 2).min(20);
    }
}

fn apply_postcondition(m: &mut Map<String, Value>, satisfied: bool, waited_ms: f64) {
    let mut pc = Map::new();
    pc.insert("kind".to_string(), Value::from("stable"));
    pc.insert("satisfied".to_string(), Value::from(satisfied));
    pc.insert("waited_ms".to_string(), Value::from(waited_ms));
    m.insert("postcondition".to_string(), Value::Object(pc));
    if !satisfied {
        m.insert("ok".to_string(), Value::from(false));
        m.insert("code".to_string(), Value::from("effect_unverified"));
        m.insert("effect".to_string(), Value::from("effect_unverified"));
        m.insert("next_action".to_string(), Value::from("effect_unverified: the posted click was delivered but the target window did not settle within the postcondition timeout; re-snapshot with elements or screenshot to confirm the effect before retrying (pass auto_postcondition:false to skip the wait)."));
    }
}

fn run_click_postcondition(
    m: &mut Map<String, Value>,
    target: i64,
    ad: &Map<String, Value>,
    enabled: bool,
) {
    if !enabled {
        return;
    }
    if ad.get("auto_postcondition").is_some_and(|v| !py_truthy(v)) {
        return;
    }
    let timeout_ms = opt_py_int(ad, "postcondition_timeout_ms", 2000)
        .unwrap_or(2000)
        .clamp(100, 10000);
    let (dwm, _fb) = crate::dwm_rect(target as HWND);
    let mut a = Map::new();
    a.insert("kind".to_string(), Value::from("stable"));
    a.insert(
        "region".to_string(),
        Value::from(vec![
            Value::from(dwm[0]),
            Value::from(dwm[1]),
            Value::from(dwm[2]),
            Value::from(dwm[3]),
        ]),
    );
    a.insert("timeout_ms".to_string(), Value::from(timeout_ms));
    a.insert("poll_ms".to_string(), Value::from(50));
    let t0 = Instant::now();
    let wr = wait_for(&a, &t0);
    let satisfied = wr.get("satisfied") == Some(&Value::from(true));
    let waited = wr.get("waited_ms").and_then(Value::as_f64).unwrap_or(0.0);
    apply_postcondition(m, satisfied, waited);
}

fn wf_done(t0: &Instant, ok: bool, sat: bool, err: Option<String>) -> Map<String, Value> {
    let mut d = Map::new();
    d.insert("ok".to_string(), Value::from(ok));
    d.insert("satisfied".to_string(), Value::from(sat));
    d.insert(
        "waited_ms".to_string(),
        Value::from(py_round_n(elapsed_ms(t0), 3)),
    );
    if let Some(e) = err {
        d.insert("error".to_string(), Value::from(e));
    }
    d
}

/// `wf_done` for an element wait, which is the only kind that reports which
/// control satisfied it (W2.3).
///
/// `satisfied_by` is the winner ÔÇö `{selector, fp, path}` for a satisfied wait
/// that found a control, `null` when nothing won (a timeout, or a `disappear`
/// satisfied by the control being gone). A caller that passed `expect_fp` also
/// gets `fp_matched`, and a mismatch is a report, never an error: a wait has to
/// survive a churning UI, so it says what it found instead of refusing.
fn wf_done_element(
    t0: &Instant,
    ok: bool,
    sat: bool,
    by: Option<Map<String, Value>>,
    err: Option<String>,
) -> Map<String, Value> {
    let mut d = wf_done(t0, ok, sat, err);
    d.insert(
        "satisfied_by".to_string(),
        by.map(Value::Object).unwrap_or(Value::Null),
    );
    d
}

/// The control that satisfied an element wait, as `satisfied_by` reports it.
fn wf_satisfied_by(selector: &str, entry: &Map<String, Value>) -> Map<String, Value> {
    let mut by = Map::new();
    by.insert("selector".to_string(), Value::from(selector));
    by.insert("fp".to_string(), Value::from(entry_str(entry, "fp")));
    by.insert("path".to_string(), Value::from(entry_str(entry, "path")));
    by
}

fn wf_nap(t0: &Instant, timeout_s: f64, poll_s: f64) -> bool {
    let remain = timeout_s - t0.elapsed().as_secs_f64();
    let nap = if remain > 0.001 {
        poll_s.min(remain)
    } else {
        0.001
    };
    let mut left = nap.max(0.0);
    while left > 0.0 {
        if crate::cancel::cancelled() {
            return true;
        }
        let s = left.min(0.05);
        std::thread::sleep(Duration::from_secs_f64(s));
        left -= s;
    }
    crate::cancel::cancelled()
}

fn wait_for(a: &Map<String, Value>, t0: &Instant) -> Map<String, Value> {
    let state_raw = match a.get("state") {
        None | Some(Value::Null) => String::new(),
        Some(v) => py_str(v).trim().to_lowercase(),
    };
    let mut kind = match a.get("kind") {
        None | Some(Value::Null) => String::new(),
        Some(v) => py_str(v).trim().to_lowercase(),
    };
    if kind.is_empty() {
        if state_raw == "window_appear" || state_raw == "window_disappear" {
            kind = state_raw.clone();
        } else if a
            .get("element")
            .is_some_and(|v| py_truthy(v) && !py_str(v).trim().is_empty())
        {
            kind = "element".to_string();
        }
    }
    let (timeout_ms, poll_ms) = match (
        opt_py_int(a, "timeout_ms", 5000),
        opt_py_int(a, "poll_ms", 50),
    ) {
        (Ok(t), Ok(p)) => (t, p),
        _ => {
            return wf_done(
                t0,
                false,
                false,
                Some("timeout_ms/poll_ms must be ints".to_string()),
            );
        }
    };
    if timeout_ms < 0 || poll_ms <= 0 {
        return wf_done(
            t0,
            false,
            false,
            Some("timeout_ms must be >= 0 and poll_ms > 0".to_string()),
        );
    }
    if timeout_ms > 300000 {
        return wf_done(
            t0,
            false,
            false,
            Some(format!("timeout_ms absurd (>300000): {timeout_ms}")),
        );
    }
    let timeout_s = timeout_ms as f64 / 1000.0;
    let poll_s = poll_ms as f64 / 1000.0;
    if kind == "window_appear" || kind == "window_disappear" {
        let raw_sel: Option<&Value> = match a.get("selector") {
            Some(v) => Some(v),
            None => a.get("title"),
        };
        let mut sel: Option<String> = None;
        if let Some(v) = raw_sel {
            if py_truthy(v) {
                sel = Some(py_str(v));
            }
        }
        if sel.is_none() {
            if let Some(h) = a.get("hwnd") {
                sel = Some(format!("hwnd:{}", py_str(h)));
            }
        }
        let sel = match sel {
            Some(s) if !s.is_empty() => s,
            _ => {
                let baseline: Vec<i64> = match a.get("_appear_baseline") {
                    Some(Value::Array(arr)) => arr.iter().filter_map(|v| v.as_i64()).collect(),
                    _ => crate::enum_windows().iter().map(|h| *h as i64).collect(),
                };
                loop {
                    if crate::cancel::cancelled() {
                        return wf_done(t0, false, false, Some("cancelled".to_string()));
                    }
                    let current: Vec<i64> =
                        crate::enum_windows().iter().map(|h| *h as i64).collect();
                    let hit = if kind == "window_appear" {
                        current.iter().any(|h| !baseline.contains(h))
                    } else {
                        baseline.iter().any(|h| !current.contains(h))
                    };
                    if hit {
                        return wf_done(t0, true, true, None);
                    }
                    if t0.elapsed().as_secs_f64() >= timeout_s {
                        return wf_done(t0, true, false, None);
                    }
                    if wf_nap(t0, timeout_s, poll_s) {
                        return wf_done(t0, false, false, Some("cancelled".to_string()));
                    }
                }
            }
        };
        let want_present = kind == "window_appear";
        loop {
            if crate::cancel::cancelled() {
                return wf_done(t0, false, false, Some("cancelled".to_string()));
            }
            let (h, _, _) = resolve_selector(&sel);
            if h.is_some() == want_present {
                return wf_done(t0, true, true, None);
            }
            if t0.elapsed().as_secs_f64() >= timeout_s {
                return wf_done(t0, true, false, None);
            }
            if wf_nap(t0, timeout_s, poll_s) {
                return wf_done(t0, false, false, Some("cancelled".to_string()));
            }
        }
    }
    if kind == "pixel" {
        let parsed: Result<(i64, i64, [i64; 3], i64), ()> = (|| {
            let x = py_int(a.get("x").unwrap_or(&Value::Null)).map_err(|_| ())?;
            let y = py_int(a.get("y").unwrap_or(&Value::Null)).map_err(|_| ())?;
            let color = match a.get("color") {
                Some(Value::Array(c)) if c.len() == 3 => {
                    let mut rgb = [0i64; 3];
                    for (k, v) in c.iter().enumerate() {
                        rgb[k] = py_int(v).map_err(|_| ())?;
                    }
                    rgb
                }
                _ => return Err(()),
            };
            let tol = match a.get("tolerance") {
                None => 12,
                Some(v) => py_int(v).map_err(|_| ())?,
            };
            Ok((x, y, color, tol))
        })();
        let (x, y, color, tol) = match parsed {
            Ok(p) => p,
            Err(_) => {
                return wf_done(
                    t0,
                    false,
                    false,
                    Some(
                        "wait_for kind=pixel needs x, y, color:[r,g,b] (ints) and optional tolerance"
                            .to_string(),
                    ),
                );
            }
        };
        if color.iter().any(|v| *v < 0 || *v > 255) || tol < 0 {
            return wf_done(
                t0,
                false,
                false,
                Some("color values must be 0-255 and tolerance >= 0".to_string()),
            );
        }
        loop {
            if crate::cancel::cancelled() {
                return wf_done(t0, false, false, Some("cancelled".to_string()));
            }
            if let Ok(img) = bitblt_grab(x as i32, y as i32, 1, 1) {
                if img.px.len() >= 3 && (0..3).all(|k| (img.px[k] as i64 - color[k]).abs() <= tol) {
                    return wf_done(t0, true, true, None);
                }
            }
            if t0.elapsed().as_secs_f64() >= timeout_s {
                return wf_done(t0, true, false, None);
            }
            if wf_nap(t0, timeout_s, poll_s) {
                return wf_done(t0, false, false, Some("cancelled".to_string()));
            }
        }
    }
    if kind == "stable" {
        let region = match a.get("region") {
            None => default_stable_region(),
            Some(Value::Array(r)) if r.len() == 4 => {
                let mut out = [0i64; 4];
                let mut ok = true;
                for (k, v) in r.iter().enumerate() {
                    match py_int(v) {
                        Ok(n) => out[k] = n,
                        Err(_) => {
                            ok = false;
                            break;
                        }
                    }
                }
                if !ok {
                    return wf_done(
                        t0,
                        false,
                        false,
                        Some("region must be [left,top,right,bottom] ints".to_string()),
                    );
                }
                out.to_vec()
            }
            _ => {
                return wf_done(
                    t0,
                    false,
                    false,
                    Some("region must be [left,top,right,bottom] ints".to_string()),
                );
            }
        };
        let (rl, rt, rr, rb) = (region[0], region[1], region[2], region[3]);
        let (rw, rh) = match crate::validate_region(rl, rt, rr, rb, MAX_STABLE_EDGE) {
            Ok(wh) => wh,
            Err(crate::RegionReject::Order) => {
                return wf_done(
                    t0,
                    false,
                    false,
                    Some("region must have right>left and bottom>top".to_string()),
                );
            }
            Err(crate::RegionReject::Extreme) => {
                return wf_done(
                    t0,
                    false,
                    false,
                    Some(
                        "region coordinates outside i32 range (would truncate on cast)".to_string(),
                    ),
                );
            }
            Err(crate::RegionReject::OverCap(w, h)) => {
                return wf_done(
                    t0,
                    false,
                    false,
                    Some(format!(
                        "region must be at most {MAX_STABLE_EDGE}x{MAX_STABLE_EDGE} (got {w}x{h})"
                    )),
                );
            }
        };
        let mut prev: Option<Vec<u8>> = None;
        loop {
            if crate::cancel::cancelled() {
                return wf_done(t0, false, false, Some("cancelled".to_string()));
            }
            match bitblt_grab(rl as i32, rt as i32, rw as i32, rh as i32) {
                Ok(img) => {
                    if prev.as_ref() == Some(&img.px) {
                        return wf_done(t0, true, true, None);
                    }
                    prev = Some(img.px);
                }
                Err(_) => {
                    prev = None;
                }
            }
            if t0.elapsed().as_secs_f64() >= timeout_s {
                return wf_done(t0, true, false, None);
            }
            if wf_nap(t0, timeout_s, poll_s) {
                return wf_done(t0, false, false, Some("cancelled".to_string()));
            }
        }
    }
    if kind == "element" {
        let win_sel: Option<String> = match a.get("window") {
            None | Some(Value::Null) => None,
            Some(v) => {
                let s = py_str(v);
                if s.trim().is_empty() {
                    None
                } else {
                    Some(s)
                }
            }
        };
        let elem_v = a.get("element").cloned().unwrap_or(Value::Null);
        let want_fp: Option<String> = match a.get("expect_fp") {
            None | Some(Value::Null) => None,
            Some(v) => {
                let s = py_str(v);
                if s.trim().is_empty() {
                    None
                } else {
                    Some(s)
                }
            }
        };
        let done = |sat: bool, by: Option<Map<String, Value>>| {
            let mut d = wf_done_element(t0, true, sat, by.clone(), None);
            if let Some(want) = want_fp.as_deref() {
                let matched = by
                    .as_ref()
                    .and_then(|b| b.get("fp"))
                    .and_then(|v| v.as_str())
                    == Some(want);
                d.insert("fp_matched".to_string(), Value::from(matched));
            }
            d
        };
        if !py_truthy(&elem_v) || py_str(&elem_v).trim().is_empty() {
            return wf_done(
                t0,
                false,
                false,
                Some(
                    "wait_for kind=element needs \"element\" (e.g. \"name:OK\", \"path:0\")"
                        .to_string(),
                ),
            );
        }
        let elem_s = py_str(&elem_v);
        let (ekind, _) = match elem_s.find(':') {
            Some(p) => (
                elem_s[..p].trim().to_lowercase(),
                elem_s[p + 1..].trim().to_string(),
            ),
            None => ("name".to_string(), elem_s.trim().to_string()),
        };
        if ![
            "name",
            "auto_id",
            "autoid",
            "automationid",
            "id",
            "path",
            "ref",
            "key",
            "role",
        ]
        .contains(&ekind.as_str())
        {
            return wf_done(
                t0,
                false,
                false,
                Some(format!(
                    "unknown element selector kind \"{ekind}\" (want name:|auto_id:|path:|ref:|key:) or role:<Role>[;<body>]"
                )),
            );
        }
        let state = match a.get("state") {
            None | Some(Value::Null) => "appear".to_string(),
            Some(v) => match py_str(v).trim().to_lowercase().as_str() {
                "exists" | "present" | "visible" => "appear".to_string(),
                other => other.to_string(),
            },
        };
        if !["appear", "disappear", "enabled", "disabled"].contains(&state.as_str()) {
            return wf_done(
                t0,
                false,
                false,
                Some(
                    "wait_for kind=element state must be appear|disappear|enabled|disabled"
                        .to_string(),
                ),
            );
        }
        if let Some(sel) = win_sel.as_deref() {
            let (kind, val) = crate::parse_selector(sel);
            let bad = match kind.as_str() {
                "hwnd" | "pid" => crate::parse_int_loose(&val).is_none(),
                "exe" | "title" | "class" => val.is_empty(),
                _ => false,
            };
            if bad {
                return wf_done(
                    t0,
                    false,
                    false,
                    Some(format!(
                        "wait_for kind=element: bad window selector {sel:?}"
                    )),
                );
            }
        }
        loop {
            if crate::cancel::cancelled() {
                return wf_done(t0, false, false, Some("cancelled".to_string()));
            }
            let tgt: Option<HWND> = match win_sel.as_deref() {
                Some(sel) => resolve_selector(sel).0,
                None => {
                    let injected = a
                        .get("_target_hwnd")
                        .and_then(|v| v.as_i64())
                        .filter(|h| *h > 0);
                    if let Some(h) = injected {
                        Some(h as HWND)
                    } else {
                        let f = fg_now();
                        if f == 0 {
                            return wf_done(
                                t0,
                                true,
                                false,
                                Some("wait_for kind=element: no foreground window".to_string()),
                            );
                        }
                        Some(f as HWND)
                    }
                }
            };
            let alive = tgt.is_some_and(|h| unsafe { IsWindow(h) != 0 });
            if !alive {
                if state == "disappear" {
                    return done(true, None);
                }
            } else {
                let h = tgt.unwrap() as i64;
                let mut hits: Vec<(Map<String, Value>, String)> = Vec::new();
                let mut refused: Option<String> = None;
                {
                    let model = crate::shot::fresh_model(h as HWND, 20);
                    let (entry, merr, mcands) = match_element(&model.entries, Some(&elem_v), None);
                    if let Some(me) = merr {
                        if mcands.is_some() || me.contains("unknown element selector kind") {
                            refused = Some(me);
                        }
                    } else if let Some(e) = entry {
                        hits.push((e, model.backend));
                    }
                }
                if let Some(me) = refused {
                    return wf_done(t0, false, false, Some(me));
                }
                match hits.pop() {
                    None => {
                        if state == "disappear" {
                            return done(true, None);
                        }
                    }
                    Some((e, backend)) => {
                        let enabled = if state == "enabled" || state == "disabled" {
                            wf_element_enabled(h, &backend, &e)
                        } else {
                            None
                        };
                        if element_wait_satisfied(&state, true, enabled) {
                            let current =
                                enabled.is_none() || wf_winner_current(h as HWND, &elem_v, &e);
                            if current {
                                return done(true, Some(wf_satisfied_by(&elem_s, &e)));
                            }
                        }
                    }
                }
            }
            if t0.elapsed().as_secs_f64() >= timeout_s {
                return done(false, None);
            }
            if wf_nap(t0, timeout_s, poll_s) {
                return wf_done(t0, false, false, Some("cancelled".to_string()));
            }
        }
    }
    wf_done(
        t0,
        false,
        false,
        Some(format!(
            "unknown wait_for kind \"{kind}\" (want window_appear|window_disappear|pixel|stable|element)"
        )),
    )
}

fn cursor_now() -> (i64, i64) {
    unsafe {
        let mut pt = POINT { x: 0, y: 0 };
        if GetCursorPos(&mut pt) != 0 {
            (pt.x as i64, pt.y as i64)
        } else {
            (-1, -1)
        }
    }
}

fn fg_now() -> i64 {
    unsafe {
        let h = GetForegroundWindow();
        if h.is_null() {
            0
        } else {
            h as i64
        }
    }
}

/// Element-match outcome: the entry, a typed error, or disambiguation
/// candidates when the selector matches several controls.
type MatchOut = (
    Option<Map<String, Value>>,
    Option<String>,
    Option<Vec<Map<String, Value>>>,
);

fn resolution_label(mcands: &Option<Vec<Map<String, Value>>>) -> &'static str {
    if mcands.is_some() {
        // Every ambiguous emit resolves through this function exactly once; the collision
        // and multi-hit paths only build candidates, so no other site may count them.
        AMBIGUOUS_REFUSAL_COUNT.fetch_add(1, Ordering::Relaxed);
        "ambiguous"
    } else {
        "not-found"
    }
}

/// `focus_window`'s legacy `title`/`hwnd` arguments resolved to the SAME
/// `TargetLock` every other verb uses. A bare hwnd is a recyclable handle:
/// `IsWindow` on it can be true for a *different* window than the caller
/// meant, so focus goes through the lock (pid + process creation time +
/// image + class) and is revalidated immediately before the focus call ÔÇö
/// the same seam `screenshot`'s legacy `window:` selector uses.
fn retarget_spec(
    ad: &Map<String, Value>,
) -> Result<crate::target::TargetSpec, crate::target::TargetError> {
    if let Some(v) = ad.get("target").filter(|v| !v.is_null()) {
        return crate::target::TargetSpec::parse(v);
    }
    if let Some(v) = ad.get("selector").filter(|v| !v.is_null() && py_truthy(v)) {
        return crate::target::TargetSpec::parse(&Value::String(py_str(v)));
    }
    if let Some(v) = ad.get("title").filter(|v| !v.is_null() && py_truthy(v)) {
        let mut obj = Map::new();
        obj.insert("titleContains".to_string(), Value::String(py_str(v)));
        return crate::target::TargetSpec::parse(&Value::Object(obj));
    }
    let mut obj = Map::new();
    for k in ["hwnd", "pid", "exe", "appId", "titleContains", "className"] {
        if let Some(v) = ad.get(k).filter(|v| !v.is_null()) {
            obj.insert(k.to_string(), v.clone());
        }
    }
    if !obj.is_empty() {
        return crate::target::TargetSpec::parse(&Value::Object(obj));
    }
    Err(crate::target::TargetError {
        code: crate::target::BAD,
        message: "retarget needs target {hwnd?,pid?,exe?,appId?,titleContains?,className?} or a selector string".to_string(),
        candidates: None,
    })
}

fn retarget_lock_poll(
    spec: &crate::target::TargetSpec,
    timeout_ms: i64,
    poll_ms: i64,
    t0: &Instant,
) -> Result<crate::target::TargetLock, crate::target::TargetError> {
    let timeout_s = timeout_ms.max(0) as f64 / 1000.0;
    let poll_s = poll_ms.max(1) as f64 / 1000.0;
    loop {
        match crate::target::lock(spec) {
            Ok(l) => return Ok(l),
            Err(e) => {
                if crate::cancel::cancelled() {
                    return Err(crate::target::TargetError {
                        code: "cancelled",
                        message: format!("retarget cancelled while locking ({})", e.text()),
                        candidates: None,
                    });
                }
                if timeout_ms <= 0 || t0.elapsed().as_secs_f64() >= timeout_s {
                    return Err(e);
                }
                if wf_nap(t0, timeout_s, poll_s) {
                    return Err(crate::target::TargetError {
                        code: "cancelled",
                        message: format!("retarget cancelled while locking ({})", e.text()),
                        candidates: None,
                    });
                }
            }
        }
    }
}

fn focus_lock(
    title: Option<&Value>,
    hwnd: Option<&Value>,
) -> Result<crate::target::TargetLock, crate::target::TargetError> {
    let h = match hwnd {
        None | Some(Value::Null) => None,
        Some(v) => Some(py_int(v).map_err(|e| crate::target::TargetError {
            code: crate::target::BAD,
            message: format!("bad_window: bad hwnd {}: {e}", py_str(v)),
            candidates: None,
        })?),
    };
    let t = title.filter(|v| py_truthy(v)).map(py_str);
    crate::cap::lock_legacy(h, t.as_deref())
}

/// A `focus_window` refusal in the per-action shape: the target error's own
/// fields (`code`, `error`, `candidates`) inside the action envelope.
fn target_failure(
    i: usize,
    typ_v: &Value,
    t0: &Instant,
    e: &crate::target::TargetError,
) -> Map<String, Value> {
    let mut d = base_entry(i, typ_v, false, elapsed_ms(t0));
    for (k, v) in e.to_map() {
        if k != "ok" {
            d.insert(k, v);
        }
    }
    d.insert("via".to_string(), Value::from("none"));
    d
}

fn entry_str(e: &Map<String, Value>, key: &str) -> String {
    match e.get(key) {
        Some(Value::String(s)) => s.clone(),
        Some(v) => py_str(v),
        None => String::new(),
    }
}

fn element_public(e: &Map<String, Value>) -> Map<String, Value> {
    let mut m = Map::new();
    m.insert("name".to_string(), Value::from(entry_str(e, "name")));
    m.insert("role".to_string(), Value::from(entry_str(e, "role")));
    m.insert("auto_id".to_string(), Value::from(entry_str(e, "auto_id")));
    m.insert("ref".to_string(), Value::from(entry_str(e, "ref")));
    m.insert("fp".to_string(), Value::from(entry_str(e, "fp")));
    m.insert(
        "rect".to_string(),
        e.get("rect")
            .cloned()
            .unwrap_or(Value::from(vec![0, 0, 0, 0])),
    );
    m
}

/// Both snapshot-local selectors are positional: key ordinals are per-walk
/// and ref paths are raw child indices. When the fresh walk holds the same
/// fingerprint twice, neither names one control and expect_fp accepts either,
/// so refuse with candidates instead of retargeting silently.
fn colliding_selector_refusal(
    entries: &[Map<String, Value>],
    selector: &str,
    kind: &str,
    fp: &str,
) -> Option<MatchOut> {
    if fp.is_empty() {
        return None;
    }
    let same: Vec<&Map<String, Value>> = entries
        .iter()
        .filter(|e| entry_str(e, "fp") == fp)
        .collect();
    if same.len() < 2 {
        return None;
    }
    // One walk assigns each control one path/ref, so equal-fp entries are distinct controls.
    let collisions = same.len();
    let candidates: Vec<Map<String, Value>> = same.into_iter().map(element_public).collect();
    EXPECT_FP_REFUSAL_COUNT.fetch_add(1, Ordering::Relaxed);
    Some((
        None,
        Some(format!(
            "ambiguous {kind} \"{selector}\": fingerprint {fp} occurs {collisions} times in \
             this fresh walk. {kind}: is snapshot-local and cannot name one control; fp is \
             identity, not position, so expect_fp cannot disambiguate identical controls. Use \
             name: with an explicit index, or a selector that matches one control. Nothing was sent."
        )),
        Some(candidates),
    ))
}
fn positional_collision_refusal(
    entries: &[Map<String, Value>],
    selector: &str,
    kind: &str,
    chosen: &Map<String, Value>,
) -> Option<MatchOut> {
    if kind == "path" || ["auto_id", "autoid", "automationid", "id"].contains(&kind) {
        let fp = entry_str(chosen, "fp");
        if fp.is_empty() {
            return None;
        }
        // fp binds rect and geometry generation, so identical controls at
        // different rects carry different fps. Positional selectors are
        // snapshot-local: a twin with the same fp identity inputs
        // (role/name/auto_id/invokable) makes path/auto_id name no single
        // control, exactly as a repeated fp does for ref:/key:.
        let identity = |e: &Map<String, Value>| {
            (
                entry_str(e, "role"),
                entry_str(e, "name"),
                entry_str(e, "auto_id"),
                e.get("invokable").and_then(Value::as_bool).unwrap_or(false),
            )
        };
        let chosen_id = identity(chosen);
        let same: Vec<&Map<String, Value>> = entries
            .iter()
            .filter(|e| entry_str(e, "fp") == fp || identity(e) == chosen_id)
            .collect();
        if same.len() < 2 {
            return None;
        }
        let collisions = same.len();
        let candidates: Vec<Map<String, Value>> = same.into_iter().map(element_public).collect();
        EXPECT_FP_REFUSAL_COUNT.fetch_add(1, Ordering::Relaxed);
        return Some((
            None,
            Some(format!(
                "ambiguous {kind} \"{selector}\": fingerprint {fp} identity occurs {collisions} times in this fresh walk. {kind}: is snapshot-local and cannot name one control; expect_fp cannot disambiguate identical controls. Use name: with an explicit index, or a selector that matches one control. Nothing was sent."
            )),
            Some(candidates),
        ));
    }
    None
}

fn match_element(
    entries: &[Map<String, Value>],
    spec: Option<&Value>,
    index: Option<&Value>,
) -> MatchOut {
    let s = match spec {
        None => String::new(),
        Some(v) => {
            if py_truthy(v) {
                py_str(v)
            } else {
                String::new()
            }
        }
    };
    if s.trim().is_empty() {
        return (
            None,
            Some("invoke needs \"element\" (e.g. \"name:OK\")".to_string()),
            None,
        );
    }
    let (role_prefix, body) = crate::shot::split_role_prefix(&s);
    let (kind, val) = if role_prefix.is_some() && body.trim().is_empty() {
        ("role".to_string(), String::new())
    } else {
        match body.find(':') {
            Some(p) => (
                body[..p].trim().to_lowercase(),
                body[p + 1..].trim().to_string(),
            ),
            None => ("name".to_string(), body.trim().to_string()),
        }
    };
    let mut hits: Vec<Map<String, Value>> = if kind == "role" {
        entries.to_vec()
    } else if kind == "path" {
        entries
            .iter()
            .filter(|e| entry_str(e, "path") == val)
            .cloned()
            .collect()
    } else if ["auto_id", "autoid", "automationid", "id"].contains(&kind.as_str()) {
        entries
            .iter()
            .filter(|e| entry_str(e, "auto_id") == val)
            .cloned()
            .collect()
    } else if kind == "name" {
        let exact: Vec<Map<String, Value>> = entries
            .iter()
            .filter(|e| entry_str(e, "name") == val)
            .cloned()
            .collect();
        if exact.is_empty() {
            let low = val.to_lowercase();
            entries
                .iter()
                .filter(|e| entry_str(e, "name").to_lowercase().contains(&low))
                .cloned()
                .collect()
        } else {
            exact
        }
    } else if kind == "ref" || kind == "key" {
        let keys = crate::shot::element_keys(entries);
        let fp = if kind == "key" {
            val.split('#').next().unwrap_or("").to_string()
        } else {
            entries
                .iter()
                .find(|e| entry_str(e, "ref") == val)
                .map(|e| entry_str(e, "fp").to_string())
                .unwrap_or_default()
        };
        if let Some(refusal) = colliding_selector_refusal(entries, &s, &kind, &fp) {
            return refusal;
        }
        entries
            .iter()
            .zip(keys.iter())
            .filter(|(e, k)| {
                if kind == "ref" {
                    entry_str(e, "ref") == val
                } else {
                    k.as_str() == val
                }
            })
            .map(|(e, _)| e.clone())
            .collect()
    } else {
        return (
            None,
            Some(format!(
                "unknown element selector kind \"{kind}\" (want name:|auto_id:|path:|ref:|key:) or role:<Role>[;<body>]{}",
                match role_prefix {
                    Some(r) if !r.is_empty() => format!(" (role \"{r}\")"),
                    _ => String::new(),
                }
            )),
            None,
        );
    };
    if let Some(role) = role_prefix {
        if !role.is_empty() {
            hits.retain(|e| crate::shot::entry_matches(e, None, Some(role)));
        }
    }
    if hits.is_empty() {
        return (
            None,
            Some(format!(
                "no element matching \"{s}\" ({} elements listed)",
                entries.len()
            )),
            None,
        );
    }
    if index.is_none() {
        if hits.len() > 1 {
            let cands: Vec<Map<String, Value>> = hits.iter().map(element_public).collect();
            return (
                None,
                Some(format!(
                    "ambiguous element: {} elements match \"{s}\" (pass \"index\" 0..{} to choose)",
                    hits.len(),
                    hits.len() - 1
                )),
                Some(cands),
            );
        }
        if let Some(refusal) = positional_collision_refusal(entries, &s, &kind, &hits[0]) {
            return refusal;
        }
        return (Some(hits[0].clone()), None, None);
    }
    let n = match py_int(index.unwrap()) {
        Ok(n) => n,
        Err(_) => return (None, Some("element index must be an int".to_string()), None),
    };
    if n < 0 || n >= hits.len() as i64 {
        return (
            None,
            Some(format!(
                "element index {n} out of range: {} element(s) match \"{s}\"",
                hits.len()
            )),
            None,
        );
    }
    if let Some(refusal) = positional_collision_refusal(entries, &s, &kind, &hits[n as usize]) {
        return refusal;
    }
    (Some(hits[n as usize].clone()), None, None)
}

fn element_pub_full(entry: &Map<String, Value>) -> Map<String, Value> {
    let mut m = Map::new();
    for k in [
        "win",
        "role",
        "name",
        "auto_id",
        "rect",
        "offscreen",
        "invokable",
        "path",
        "fp",
    ] {
        if let Some(v) = entry.get(k) {
            m.insert(k.to_string(), v.clone());
        }
    }
    m
}

/// Why an element rect cannot become an injection point.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum RectRefusal {
    /// No area: the control is scrolled away, virtualized or collapsed, so
    /// its "centre" would be the target's client origin.
    Offscreen,
    /// Real geometry, but `ScreenToClient` failed (window moved or closed).
    Unconvertible,
}

/// The rect as `(left, top, width, height)`; a missing or short field reads 0.
fn element_rect(entry: &Map<String, Value>) -> (i64, i64, i64, i64) {
    let rect: Vec<i64> = match entry.get("rect") {
        Some(Value::Array(r)) => r.iter().map(|v| v.as_i64().unwrap_or(0)).collect(),
        _ => Vec::new(),
    };
    (
        rect.first().copied().unwrap_or(0),
        rect.get(1).copied().unwrap_or(0),
        rect.get(2).copied().unwrap_or(0),
        rect.get(3).copied().unwrap_or(0),
    )
}

/// The ONE gate between an element's rect and a pixel the server may inject
/// into, in SCREEN pixels. UIA reports `[0,0,0,0]` for a control with no
/// on-screen rectangle; `left + 0/2, top + 0/2` is then a real screen point ÔÇö
/// the target's client origin ÔÇö so a click posted at that "centre" lands on
/// the window frame instead of the control. Every verb that turns an element
/// rect into an injection point converts through here, so the guard cannot be
/// forgotten by a verb added later.
pub(crate) fn element_rect_centre(entry: &Map<String, Value>) -> Result<(i64, i64), RectRefusal> {
    let (rl, rt, rw, rh) = element_rect(entry);
    if rw <= 0 || rh <= 0 {
        return Err(RectRefusal::Offscreen);
    }
    Ok((rl + rw / 2, rt + rh / 2))
}

/// `element_rect_centre` plus the documented target convention: the rect is
/// SCREEN pixels and the click point is CLIENT pixels (physical).
pub(crate) fn element_centre_client(
    target_hwnd: i64,
    entry: &Map<String, Value>,
) -> Result<(i64, i64), RectRefusal> {
    let (sx, sy) = element_rect_centre(entry)?;
    crate::target::screen_point_to_client(target_hwnd, sx, sy).ok_or(RectRefusal::Unconvertible)
}

/// The typed refusal text for a rect that cannot be aimed at, flag and
/// recovery named (never a silent skip, never a guess).
pub(crate) fn rect_refusal_message(entry: &Map<String, Value>, r: RectRefusal) -> String {
    match r {
        RectRefusal::Offscreen => {
            let (rl, rt, rw, rh) = element_rect(entry);
            format!(
                "offscreen_element: the matched control has no on-screen rectangle \
                 (rect [{rl},{rt},{rw},{rh}]), so it has no pixel to click; scroll it into \
                 view, or use invoke, which acts through the UIA pattern and needs no \
                 geometry. Nothing was sent."
            )
        }
        RectRefusal::Unconvertible => "element rect is not convertible to client pixels \
                                        (window moved or closed mid-call)"
            .to_string(),
    }
}

/// W2.1: an element mutation with no fingerprint. Typed, and carrying the
/// fresh value so the retry costs one call.
const EXPECT_FP_REQUIRED: &str = "expect_fp_required";

/// One typed refusal from the fingerprint gate.
struct FpRefusal {
    code: &'static str,
    resolution: &'static str,
    text: String,
}

/// The re-walked entry's fingerprint must equal `expect_fp`. Returns the typed
/// refusal when it does not, None when the gate passes. `required` refuses an
/// absent fingerprint too: a mutation without one may act on a different
/// control than the one the caller saw (W2.1). Applies live and under dry_run
/// alike: a stale ref never acts.
fn check_expect_fp(
    a: &Map<String, Value>,
    entry: &Map<String, Value>,
    sel: &str,
    required: bool,
) -> Option<FpRefusal> {
    let got = entry_str(entry, "fp");
    let want = match a.get("expect_fp") {
        None | Some(Value::Null) => String::new(),
        Some(v) => py_str(v),
    };
    if want.trim().is_empty() {
        if !required {
            return None;
        }
        EXPECT_FP_REFUSAL_COUNT.fetch_add(1, Ordering::Relaxed);
        return Some(FpRefusal {
            code: EXPECT_FP_REQUIRED,
            resolution: "expect_fp_required",
            text: format!(
                "expect_fp_required: element \"{sel}\" was resolved fresh (fp {got}). Pass expect_fp \
                 with the fingerprint from your elements snapshot; a mutation without one may act \
                 on a different control."
            ),
        });
    }
    if got == want {
        return None;
    }
    EXPECT_FP_REFUSAL_COUNT.fetch_add(1, Ordering::Relaxed);
    Some(FpRefusal {
        code: "stale_ref",
        resolution: "stale",
        text: format!(
            "stale_ref: element \"{sel}\" changed since its snapshot (expected fp {want}, now {got}). Take a fresh `elements` snapshot and retry with the new ref/fp."
        ),
    })
}

/// BM_CLICK a Win32 button child. No mouse, no focus change (puppet.py:1442-1462).
fn win32_activate(entry: &Map<String, Value>) -> (bool, String, Option<String>) {
    let inv = entry
        .get("invokable")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    if !inv {
        return (
            false,
            String::new(),
            Some(
                "element is not invokable under the Win32 backend: there is no pixel fallback, \
                 because fallback:\"click\" is refused with no_cursor_policy and the pointer is \
                 never moved"
                    .to_string(),
            ),
        );
    }
    let root = entry.get("win").and_then(|v| v.as_i64()).unwrap_or(0);
    let path = entry_str(entry, "path");
    let seg = path.split('.').next().unwrap_or("0");
    let idx = match py_int(&Value::String(seg.to_string())) {
        Ok(n) => n,
        Err(e) => {
            return (
                false,
                String::new(),
                Some(format!("win32-click failed: {e}")),
            )
        }
    };
    let kids = match enum_child_windows(root as HWND) {
        Ok(k) => k,
        Err(e) => {
            return (
                false,
                String::new(),
                Some(format!("win32-click failed: {e}")),
            )
        }
    };
    if idx < 0 || idx >= kids.len() as i64 {
        return (
            false,
            String::new(),
            Some(format!("Win32 path {} went stale", py_repr_str(&path))),
        );
    }
    unsafe {
        let mut _res: usize = 0;
        let r = SendMessageTimeoutW(
            kids[idx as usize],
            0x00F5,
            0,
            0,
            SMTO_ABORTIFHUNG,
            2000,
            &mut _res,
        );
        if r == 0 {
            return (
                false,
                String::new(),
                Some("win32-click failed: target did not respond within 2s".to_string()),
            );
        }
    }
    (true, "win32-click".to_string(), None)
}

/// Pure refusal text (gap 2): the typed, actionable error naming the
/// elevated target. Separated from the live reader below for testability;
/// essentials are pinned by `uipi_refusal_text_names_target_and_recovery`.
fn format_uipi_refusal(exe: &str, pid: u32, hwnd: i64) -> String {
    format!(
        "uipi_blocked: target \"{exe}\" (pid {pid}, hwnd {hwnd}) runs elevated; input from this unelevated process would be silently dropped by UIPI. Relaunch this server elevated and retry; under dry_run this refusal is reported without injecting anything."
    )
}

/// Typed, actionable UIPI refusal naming the elevated target (gap 2). None
/// when input may proceed: zero hwnd, non-elevated target, elevated self, or
/// unreadable elevation (fail-open). Never injects, never switches modes.
fn uipi_refusal(hwnd: i64) -> Option<String> {
    if hwnd == 0 {
        return None;
    }
    if !crate::uipi_blocked(crate::window_elevated(hwnd as HWND), crate::self_elevated()) {
        return None;
    }
    let pid = crate::pid_of(hwnd as HWND);
    Some(format_uipi_refusal(&crate::exe_of_pid(pid), pid, hwnd))
}

fn window_at(x: i64, y: i64) -> Option<i64> {
    let (x, y) = (
        x.clamp(i32::MIN as i64, i32::MAX as i64) as i32,
        y.clamp(i32::MIN as i64, i32::MAX as i64) as i32,
    );
    unsafe {
        let h = WindowFromPoint(POINT { x, y });
        if h.is_null() {
            None
        } else {
            Some(h as i64)
        }
    }
}

/// The screen point's real input recipient, with the facts the point guard
/// needs. Kept as data so the guard decision is unit-testable with a stub
/// instead of a desktop: nothing here is trusted from the action's own text.
#[derive(Clone, Debug, PartialEq, Eq)]
struct PointOwner {
    /// Window `WindowFromPoint` found at the point.
    hit: i64,
    /// Its root owner (`GA_ROOTOWNER`), which is where a click lands.
    root: i64,
    /// Whether the point is inside the locked target's screen rect.
    inside_target_rect: bool,
    /// Whether `hit` is a descendant of the locked target.
    descendant: bool,
    /// One-line identity of the window actually under the point.
    actual: String,
}

/// Pure point guard. Real pointer input is delivered only when the point is
/// inside the locked target's rect AND the window under it is the target, a
/// descendant, or has the target as its root owner. Every other point names
/// the window that WOULD have received the input and delivers nothing.
fn point_guard(
    target: i64,
    verb: &str,
    x: i64,
    y: i64,
    owner: &PointOwner,
) -> Result<(), crate::gate::GateError> {
    let on_target =
        target != 0 && (owner.hit == target || owner.descendant || owner.root == target);
    if on_target && owner.inside_target_rect {
        Ok(())
    } else {
        Err(crate::gate::point_not_target(verb, x, y, &owner.actual))
    }
}

/// Readable identity for a refusal: the window the caller actually aimed at.
fn describe_window(hwnd: i64) -> String {
    if hwnd == 0 {
        return "hwnd=0 (no window under the point)".to_string();
    }
    unsafe {
        let mut cls = [0u16; 128];
        let nc = GetClassNameW(hwnd as HWND, cls.as_mut_ptr(), cls.len() as i32);
        let mut ttl = [0u16; 128];
        let nt = GetWindowTextW(hwnd as HWND, ttl.as_mut_ptr(), ttl.len() as i32);
        let class = String::from_utf16_lossy(&cls[..nc.max(0) as usize]);
        let title = String::from_utf16_lossy(&ttl[..nt.max(0) as usize]);
        format!(
            "hwnd={hwnd} class={class:?} title={title:?} pid={}",
            crate::pid_of(hwnd as HWND)
        )
    }
}

/// Resolve one screen point against the locked target. This is the ONLY
/// source of the guard's facts: the action cannot name its own recipient.
fn point_owner_at(target: i64, x: i64, y: i64) -> PointOwner {
    let hit = window_at(x, y).unwrap_or(0);
    let root = if hit == 0 {
        0
    } else {
        unsafe { GetAncestor(hit as HWND, GA_ROOTOWNER) as i64 }
    };
    let descendant =
        target != 0 && hit != 0 && unsafe { IsChild(target as HWND, hit as HWND) != 0 };
    let inside_target_rect = if target == 0 {
        false
    } else {
        let mut rc = RECT {
            left: 0,
            top: 0,
            right: 0,
            bottom: 0,
        };
        unsafe {
            GetWindowRect(target as HWND, &mut rc) != 0
                && x >= rc.left as i64
                && x <= rc.right as i64
                && y >= rc.top as i64
                && y <= rc.bottom as i64
        }
    };
    PointOwner {
        hit,
        root,
        inside_target_rect,
        descendant,
        actual: describe_window(hit),
    }
}

/// ABSOLUTE coordinates are relative to the PRIMARY monitor unless
/// VIRTUALDESK is set; mouse_normalized uses the whole virtual screen, so
/// every absolute event must carry both flags or a secondary monitor is
/// driven at the wrong point.
const ABS_MOVE_FLAGS: u32 = MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK;

/// One real mouse INPUT. Pointer delivery is the sole reason this helper
/// exists; it is reachable only from the opt-in real-pointer branch.
fn mouse_ev(dx: i32, dy: i32, data: u32, flags: u32) -> INPUT {
    let mut input: INPUT = unsafe { std::mem::zeroed() };
    input.r#type = INPUT_MOUSE;
    input.Anonymous = INPUT_0 {
        mi: MOUSEINPUT {
            dx,
            dy,
            mouseData: data,
            dwFlags: flags,
            time: 0,
            dwExtraInfo: 0,
        },
    };
    input
}

/// `SendInput` absolute mouse coordinates are normalised over the whole
/// virtual desktop, not just the primary monitor.
fn mouse_normalized(x: i64, y: i64) -> (i32, i32) {
    unsafe {
        let sx = GetSystemMetrics(SM_XVIRTUALSCREEN) as i64;
        let sy = GetSystemMetrics(SM_YVIRTUALSCREEN) as i64;
        let sw = (GetSystemMetrics(SM_CXVIRTUALSCREEN) as i64).max(1);
        let sh = (GetSystemMetrics(SM_CYVIRTUALSCREEN) as i64).max(1);
        let nx = (((x - sx) as f64 * 65535.0) / (sw - 1).max(1) as f64)
            .round()
            .clamp(0.0, 65535.0) as i32;
        let ny = (((y - sy) as f64 * 65535.0) / (sh - 1).max(1) as f64)
            .round()
            .clamp(0.0, 65535.0) as i32;
        (nx, ny)
    }
}

/// One absolute mouse event at a screen point, with the virtual-desktop
/// flags on EVERY event (move, button and wheel), not just the move.
fn mouse_at(x: i64, y: i64, data: u32, extra: u32) -> INPUT {
    let (nx, ny) = mouse_normalized(x, y);
    mouse_ev(nx, ny, data, ABS_MOVE_FLAGS | extra)
}

/// The INPUT sequence for a click/down/up at one screen point. Every event
/// carries ABSOLUTE|VIRTUALDESK; only the first is a MOVE.
fn click_inputs(sx: i64, sy: i64, verb: &str, btn: &str, count: i64) -> Result<Vec<INPUT>, String> {
    let (down, up) = mouse_button_flags(btn).ok_or_else(|| format!("unknown button \"{btn}\""))?;
    let mut out = vec![mouse_at(sx, sy, 0, MOUSEEVENTF_MOVE)];
    match verb {
        "down" => out.push(mouse_at(sx, sy, 0, down)),
        "up" => out.push(mouse_at(sx, sy, 0, up)),
        "click" => {
            if count > MAX_CLICK_COUNT {
                return Err(format!("click count absurd (>{MAX_CLICK_COUNT}): {count}"));
            }
            for _ in 0..count.max(1) {
                out.push(mouse_at(sx, sy, 0, down));
                out.push(mouse_at(sx, sy, 0, up));
            }
        }
        _ => return Err(format!("unknown click verb \"{verb}\"")),
    }
    Ok(out)
}

fn mouse_button_flags(btn: &str) -> Option<(u32, u32)> {
    match btn {
        "left" => Some((MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP)),
        "right" => Some((MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP)),
        "middle" => Some((MOUSEEVENTF_MIDDLEDOWN, MOUSEEVENTF_MIDDLEUP)),
        _ => None,
    }
}

/// Real-pointer state for one opt-in burst. Absent when the caller did not
/// pass `allow_cursor:true`, so a default burst cannot reach SendInput at all.
struct RealInput {
    dry_run: bool,
    /// The hwnd locked for the whole burst. Queued pointer events are
    /// re-checked against it at flush time, never sent on a stale lock.
    target: i64,
    /// Screen points already guarded at queue time, re-guarded at flush.
    points: Vec<(i64, i64)>,
    queued: Vec<INPUT>,
    moves: i64,
}

/// Windows that would receive one foreground input action (gap 2): the real
/// recipient, not the cursor heuristic -- WindowFromPoint for coordinate
/// actions, the foreground window for keyboard/scroll-without-coords. Empty
/// when the action injects into no process (move), is unreadable, or is not
/// foreground input at all. Parse failures yield no targets here; the action
/// handler below reports its own argument error.
fn uipi_targets_for_action(typ: &str, a: &Map<String, Value>) -> Vec<i64> {
    let mut out = Vec::new();
    let mut push_opt = |h: Option<i64>| {
        if let Some(v) = h {
            out.push(v);
        }
    };
    match typ {
        "click" | "down" | "up" | "hover" => match (a.get("x"), a.get("y")) {
            (Some(xv), Some(yv)) => {
                if let (Ok(x), Ok(y)) = (py_int(xv), py_int(yv)) {
                    push_opt(window_at(x, y));
                }
            }
            _ => {
                let (cx, cy) = cursor_now();
                push_opt(window_at(cx, cy));
            }
        },
        "drag" => {
            for key in ["from", "to"] {
                if let Some(v) = a.get(key) {
                    if let Ok((x, y)) = unpack2(v) {
                        push_opt(window_at(x, y));
                    }
                }
            }
        }
        "scroll" => match (a.get("x"), a.get("y")) {
            (Some(xv), Some(yv)) => {
                if let (Ok(x), Ok(y)) = (py_int(xv), py_int(yv)) {
                    push_opt(window_at(x, y));
                }
            }
            _ => {
                let f = fg_now();
                if f != 0 {
                    out.push(f);
                }
            }
        },
        "type" | "key" | "hotkey" | "paste" => {
            let f = fg_now();
            if f != 0 {
                out.push(f);
            }
        }
        _ => {}
    }
    out
}

struct Burst {
    pending: Vec<INPUT>,
    marked: Vec<usize>,
    results: Vec<Map<String, Value>>,
    calls: i64,
    events: i64,
    sendinput_ms: f64,
    /// Gap 2: set when the last flush short-sent against an elevated
    /// foreground (UIPI-suspected). Read by fail_since_flush at the call site.
    flush_uipi: bool,
    /// Present only for an `allow_cursor:true` burst. When absent, no real
    /// pointer INPUT can be queued or sent on any path.
    real: Option<RealInput>,
}

impl Burst {
    /// Flush the queue. Without an opt-in, or under dry_run, this remains a
    /// no-op: no input is queued and nothing is injected. With the opt-in it
    /// sends the queued pointer INPUTs in one `SendInput` call, counts the
    /// call, and reports a short send as a typed failure rather than claiming
    /// delivery.
    fn flush(&mut self) -> (f64, Option<String>) {
        self.flush_uipi = false;
        self.pending.clear();
        self.marked.clear();
        let Some(real) = self.real.as_mut() else {
            return (0.0, None);
        };
        let inputs = std::mem::take(&mut real.queued);
        let points = std::mem::take(&mut real.points);
        if inputs.is_empty() || real.dry_run {
            return (0.0, None);
        }
        // The guard ran when each point was queued. Run it again at the
        // instant of injection: a window that moved under the point, or a
        // re-lock that changed the target, must receive nothing at all.
        for &(x, y) in &points {
            let owner = point_owner_at(real.target, x, y);
            if let Err(e) = point_guard(real.target, "pointer", x, y, &owner) {
                real.queued.clear();
                return (0.0, Some(e.text()));
            }
        }
        let t = Instant::now();
        let sent = pointer_io::send_input(&inputs);
        self.calls += 1;
        let ms = t.elapsed().as_secs_f64() * 1000.0;
        self.sendinput_ms += ms;
        self.events += sent as i64;
        let err = if sent == inputs.len() {
            None
        } else {
            Some(format!(
                "sendinput_failed: {sent} of {} pointer events were injected; the rest were not sent",
                inputs.len()
            ))
        };
        (ms, err)
    }

    /// Send one real keyboard event batch. The caller has already checked
    /// the foreground opt-in and the locked target; no implicit path exists.
    /// The target is checked again here, at the instant of injection, so a
    /// focus change between the two checks cannot spray events into another
    /// window.
    fn send_keyboard(&mut self, inputs: &[INPUT], target: i64) -> Result<(), String> {
        sendinput_target_ok(target, fg_now())?;
        let t = Instant::now();
        let sent = pointer_io::send_input(inputs);
        self.calls += 1;
        self.sendinput_ms += t.elapsed().as_secs_f64() * 1000.0;
        self.events += sent as i64;
        if sent == inputs.len() {
            Ok(())
        } else {
            Err(format!(
                "sendinput_failed: {sent} of {} keyboard events were injected; the rest were not sent",
                inputs.len()
            ))
        }
    }

    /// Queue one pointer event for the opt-in path. Never called from the
    /// default path: real is None there.
    fn queue_pointer(&mut self, input: INPUT, is_move: bool) {
        if let Some(real) = self.real.as_mut() {
            real.queued.push(input);
            if is_move {
                real.moves += 1;
            }
        }
    }

    /// Whether a real pointer move was queued on this call.
    fn pointer_moved(&self) -> bool {
        self.real.as_ref().is_some_and(|r| r.moves > 0)
    }
}

/// Deliver one coordinate pointer verb through the real input queue. Called
/// ONLY after the gate returned `Delivery::Cursor`, which requires both the
/// `allow_cursor:true` opt-in and a locked HWND. Every screen point is
/// guarded against the target BEFORE anything is queued; a refusal names the
/// window actually found. Never calls `SetForegroundWindow`.
#[expect(
    clippy::too_many_arguments,
    reason = "burst args are passed as explicit validated fields so the gate's refusal path stays readable"
)]
fn real_pointer_step(
    i: usize,
    typ_v: &Value,
    ad: &Map<String, Value>,
    t0: &Instant,
    target: i64,
    client_coords: bool,
    st: &mut Burst,
    dry_run: bool,
) -> Result<Map<String, Value>, String> {
    let verb = typ_v.as_str().unwrap_or("");
    let to_screen = |x: i64, y: i64| -> Result<(i64, i64), String> {
        if client_coords {
            crate::target::client_point_to_screen(target, x, y)
                .ok_or_else(|| "ClientToScreen failed for the locked target".to_string())
        } else {
            Ok((x, y))
        }
    };
    let mut points: Vec<(i64, i64)> = Vec::new();
    let mut inputs: Vec<INPUT> = Vec::new();
    let move_count: i64;
    let mut absolute_move = false;
    match verb {
        "move" => {
            let has_abs = ad.contains_key("x") || ad.contains_key("y");
            let has_rel = ad.contains_key("dx")
                || ad.contains_key("dy")
                || ad.get("relative").is_some_and(py_truthy);
            if has_abs && has_rel {
                return Err(
                    "move takes x/y or dx/dy, not both (absolute or relative, never mixed)"
                        .to_string(),
                );
            }
            if has_abs {
                let xv = ad
                    .get("x")
                    .ok_or_else(|| "move needs x and y".to_string())?;
                let yv = ad
                    .get("y")
                    .ok_or_else(|| "move needs x and y".to_string())?;
                let (x, y) = (py_int(xv)?, py_int(yv)?);
                points.push(to_screen(x, y)?);
                absolute_move = true;
            } else {
                let dx = opt_py_int(ad, "dx", 0)?;
                let dy = opt_py_int(ad, "dy", 0)?;
                let (cx, cy) = cursor_now();
                points.push((cx.saturating_add(dx), cy.saturating_add(dy)));
            }
            move_count = 1;
        }
        "click" | "down" | "up" => {
            let xv = ad.get("x").ok_or_else(|| format!("{verb} needs x and y"))?;
            let yv = ad.get("y").ok_or_else(|| format!("{verb} needs x and y"))?;
            let (sx, sy) = to_screen(py_int(xv)?, py_int(yv)?)?;
            points.push((sx, sy));
            let count = opt_py_int(ad, "count", 1)?;
            inputs = click_inputs(sx, sy, verb, &bg_btn_name(ad), count)?;
            move_count = 1;
        }
        "drag" => {
            let from = unpack2(
                ad.get("from")
                    .ok_or_else(|| "drag needs from".to_string())?,
            )?;
            let to = unpack2(ad.get("to").ok_or_else(|| "drag needs to".to_string())?)?;
            let (fx, fy) = to_screen(from.0, from.1)?;
            let (tx, ty) = to_screen(to.0, to.1)?;
            points.push((fx, fy));
            points.push((tx, ty));
            let btn = bg_btn_name(ad);
            let Some((down, up)) = mouse_button_flags(&btn) else {
                return Err(format!("unknown button \"{btn}\""));
            };
            inputs.push(mouse_at(fx, fy, 0, MOUSEEVENTF_MOVE));
            inputs.push(mouse_at(fx, fy, 0, down));
            inputs.push(mouse_at(tx, ty, 0, MOUSEEVENTF_MOVE));
            inputs.push(mouse_at(tx, ty, 0, up));
            move_count = 2;
        }
        "scroll" => {
            let xv = ad
                .get("x")
                .ok_or_else(|| "scroll needs x and y".to_string())?;
            let yv = ad
                .get("y")
                .ok_or_else(|| "scroll needs x and y".to_string())?;
            let (sx, sy) = to_screen(py_int(xv)?, py_int(yv)?)?;
            points.push((sx, sy));
            let amount = opt_py_int(ad, "amount", 1)?;
            let axis = match ad.get("axis") {
                None | Some(Value::Null) => "v".to_string(),
                Some(v) => py_str(v).to_lowercase(),
            };
            let (flag, data) = scroll_wheel(&axis, amount)?;
            inputs.push(mouse_at(sx, sy, 0, MOUSEEVENTF_MOVE));
            inputs.push(mouse_at(sx, sy, data, flag));
            move_count = 1;
        }
        _ => return Err(format!("unknown real-pointer verb \"{verb}\"")),
    }

    // Guard EVERY point before a single event is queued. A refusal names the
    // window that would really have received the input.
    let mut guarded: Vec<(i64, i64)> = Vec::new();
    for &(sx, sy) in &points {
        let owner = point_owner_at(target, sx, sy);
        if let Err(e) = point_guard(target, verb, sx, sy, &owner) {
            let mut d = base_entry(i, typ_v, false, elapsed_ms(t0));
            d.insert("code".to_string(), Value::from(e.code));
            d.insert("error".to_string(), Value::from(e.text()));
            echo_point(
                &mut d,
                crate::target::screen_point_to_client(target, sx, sy).unwrap_or((sx, sy)),
            );
            d.insert(
                "screenPoint".to_string(),
                Value::from(vec![Value::from(sx), Value::from(sy)]),
            );
            d.insert("actualWindow".to_string(), Value::from(owner.actual));
            d.insert("via".to_string(), Value::from("none"));
            return Ok(d);
        }
        guarded.push((sx, sy));
    }
    // Keep the guarded points on the opt-in state so flush can re-check them
    // at the instant of injection. The default path carries no real state.
    if let Some(real) = st.real.as_mut() {
        real.points.extend_from_slice(&guarded);
    }

    let verify = if matches!(verb, "drag" | "scroll") {
        verify_arg(ad, false)?
    } else {
        false
    };
    let before = match before_verify(i, typ_v, target, verify, t0) {
        Ok(b) => b,
        Err(m) => return Ok(m),
    };

    let mut d = base_entry(i, typ_v, true, elapsed_ms(t0));
    d.insert("delivered".to_string(), Value::from("cursor"));
    d.insert("delivery".to_string(), Value::from("sendinput"));
    d.insert("via".to_string(), Value::from("sendinput"));
    d.insert("guarded".to_string(), Value::from(true));
    let client_points: Vec<(i64, i64)> = guarded
        .iter()
        .map(|&(x, y)| crate::target::screen_point_to_client(target, x, y).unwrap_or((x, y)))
        .collect();
    if let Some(&(cx, cy)) = client_points.first() {
        echo_point(&mut d, (cx, cy));
    }
    d.insert(
        "points".to_string(),
        Value::from(
            client_points
                .iter()
                .map(|&(x, y)| Value::from(vec![Value::from(x), Value::from(y)]))
                .collect::<Vec<_>>(),
        ),
    );
    d.insert(
        "screenPoints".to_string(),
        Value::from(
            guarded
                .iter()
                .map(|&(x, y)| Value::from(vec![Value::from(x), Value::from(y)]))
                .collect::<Vec<_>>(),
        ),
    );
    if dry_run {
        d.insert("dry_run".to_string(), Value::from(true));
        return Ok(d);
    }

    if verb == "move" && absolute_move {
        let (sx, sy) = guarded[0];
        if !(i32::MIN as i64..=i32::MAX as i64).contains(&sx)
            || !(i32::MIN as i64..=i32::MAX as i64).contains(&sy)
        {
            d.insert("ok".to_string(), Value::from(false));
            d.insert(
                "error".to_string(),
                Value::from(format!(
                    "bad_coordinates: screen point ({sx},{sy}) is outside i32 range; nothing was sent"
                )),
            );
            return Ok(d);
        }
        // Second guard, immediately before the pointer moves: the point must
        // still belong to the locked target, or no hardware event is sent.
        let owner = point_owner_at(target, sx, sy);
        if let Err(e) = point_guard(target, verb, sx, sy, &owner) {
            d.insert("ok".to_string(), Value::from(false));
            d.insert("code".to_string(), Value::from(e.code));
            d.insert("error".to_string(), Value::from(e.text()));
            d.insert("delivered".to_string(), Value::from("none"));
            d.insert("delivery".to_string(), Value::from("none"));
            d.insert("via".to_string(), Value::from("none"));
            return Ok(d);
        }
        let ok = pointer_io::set_cursor_pos(sx as i32, sy as i32, PointerMoveKind::Delivery);
        if !ok {
            d.insert("ok".to_string(), Value::from(false));
            d.insert(
                "error".to_string(),
                Value::from("SetCursorPos failed: the pointer was not moved".to_string()),
            );
            return Ok(d);
        }
        if let Some(real) = st.real.as_mut() {
            real.moves += move_count;
        }
    } else {
        for input in inputs {
            st.queue_pointer(input, false);
        }
        if let Some(real) = st.real.as_mut() {
            real.moves += move_count;
        }
        let (_, ferr) = st.flush();
        if let Some(fe) = ferr {
            d.insert("ok".to_string(), Value::from(false));
            d.insert("error".to_string(), Value::from(fe));
        }
    }
    if let Some(before) = &before {
        apply_pixel_verify(&mut d, target, before);
    }
    Ok(d)
}

/// Typed code carried by a refusal, so the retro-marked action exposes
/// the same machine-readable code an in-branch refusal would.
fn gate_code_of(msg: &str) -> Option<&'static str> {
    [
        crate::gate::NO_FOREGROUND_POLICY,
        crate::gate::NO_CURSOR_POLICY,
        crate::gate::NO_CLIPBOARD_POLICY,
        crate::gate::POINT_NOT_TARGET,
        crate::gate::BACKGROUND_UNAVAILABLE,
        crate::gate::TARGET_REQUIRED,
    ]
    .into_iter()
    .find(|code| msg.starts_with(code))
}

fn set_value_code_of(msg: &str) -> Option<&'static str> {
    if msg.starts_with("write_may_land_late") {
        Some("write_may_land_late")
    } else if msg.starts_with("focus_moved") {
        Some("focus_moved")
    } else if msg.starts_with("stale_ref") {
        Some("stale_ref")
    } else if msg.starts_with(crate::gate::BACKGROUND_UNAVAILABLE) {
        Some(crate::gate::BACKGROUND_UNAVAILABLE)
    } else if msg.contains("uia_timeout") {
        Some("uia_timeout")
    } else {
        None
    }
}

fn insert_set_value_error(d: &mut Map<String, Value>, e: &str) {
    if let Some(code) = set_value_code_of(e) {
        d.insert("code".to_string(), Value::from(code));
    }
    if e.starts_with("write_may_land_late") {
        d.insert("write_may_land_late".to_string(), Value::from(true));
    }
    d.insert("error".to_string(), Value::from(e.to_string()));
}

/// Readable control state used as posted-click proof: the ExpandCollapse
/// state, the RangeValue, the TextPattern text and the enabled bit. `None`
/// when the control exposes none of them ÔÇö in that case a posted click is
/// delivered but its effect is honestly reported `unverified`.
fn element_state(hwnd: i64, path: &str) -> Option<String> {
    let mut parts: Vec<String> = Vec::new();
    if let Ok(s) = crate::uia::uia_expand_state(hwnd, path) {
        parts.push(format!("expand={}", crate::uia::expand_state_name(s)));
    }
    if let Ok(v) = crate::uia::uia_range_value(hwnd, path) {
        parts.push(redacted_state("value", &v.to_string()));
    }
    if let Ok(t) = crate::uia::uia_element_text(hwnd, path) {
        let (t, _) = crate::shot::cap_text(&t);
        parts.push(redacted_state("text", &t));
    }
    if let Ok(e) = crate::uia::uia_is_enabled(hwnd as HWND, path) {
        parts.push(format!("enabled={e}"));
    }
    if parts.is_empty() {
        None
    } else {
        Some(parts.join(";"))
    }
}

/// Bounded poll for a state change after a posted click (controls process
/// posted messages on their own loop, so the read is not instant).
fn wait_state_change(hwnd: i64, path: &str, before: &str) -> bool {
    let t0 = Instant::now();
    let timeout = Duration::from_millis(400);
    while t0.elapsed() < timeout {
        match element_state(hwnd, path) {
            Some(now) if now != before => return true,
            _ => std::thread::sleep(Duration::from_millis(20)),
        }
    }
    element_state(hwnd, path).is_some_and(|now| now != before)
}

/// D3: the readable state a UIA pattern act can actually change. Text and the
/// enabled bit are deliberately absent: Invoke, Toggle, Select and SetValue do
/// not move them, so counting them would report a false `unchanged`. `None`
/// means the control exposes no such state, which is `pattern-returned`, never
/// a guessed `verified`.
fn state_hash(s: &str) -> String {
    let mut h: u64 = 0xcbf29ce484222325;
    for b in s.bytes() {
        h ^= b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    format!("{h:016x}")
}

fn redacted_state(label: &str, v: &str) -> String {
    format!(
        "{label}_len={} {label}_hash={}",
        v.chars().count(),
        state_hash(v)
    )
}

fn action_state(hwnd: i64, path: &str) -> Option<String> {
    let mut parts: Vec<String> = Vec::new();
    if let Ok(s) = crate::uia::uia_expand_state(hwnd, path) {
        parts.push(format!("expand={}", crate::uia::expand_state_name(s)));
    }
    if let Ok(v) = crate::uia::uia_value(hwnd, path) {
        parts.push(redacted_state("value", &v));
    }
    if let Ok(v) = crate::uia::uia_range_value(hwnd, path) {
        parts.push(redacted_state("range", &v.to_string()));
    }
    if let Ok(s) = crate::uia::uia_toggle_state(hwnd, path) {
        parts.push(format!("toggle={s}"));
    }
    if let Ok(s) = crate::uia::uia_is_selected(hwnd, path) {
        parts.push(format!("selected={s}"));
    }
    if parts.is_empty() {
        None
    } else {
        Some(parts.join(";"))
    }
}

/// Pure D3 classifier, kept separate so the three effects have a unit test.
/// Readable-and-moved is `verified`; unreadable on either side is
/// `pattern-returned`; readable-and-still is `unchanged`.
fn effect_of(before: Option<String>, after: Option<String>) -> &'static str {
    match (before, after) {
        (None, _) | (Some(_), None) => "pattern-returned",
        (Some(b), Some(a)) if b == a => "unchanged",
        (Some(_), Some(_)) => "verified",
    }
}

/// Bounded readback after a UIA pattern act. Providers apply synchronously;
/// the poll covers the ones that post to their own loop. `before` must come
/// from `action_state` BEFORE the pattern fired.
fn effect_after(hwnd: i64, path: &str, before: Option<String>) -> &'static str {
    let Some(b) = before else {
        return "pattern-returned";
    };
    let t0 = Instant::now();
    let mut after = action_state(hwnd, path);
    while after.as_deref() == Some(b.as_str()) && t0.elapsed() < Duration::from_millis(400) {
        std::thread::sleep(Duration::from_millis(20));
        after = action_state(hwnd, path);
    }
    effect_of(Some(b), after)
}

/// `unchanged` is a result, not an unproven success: ok:false with the typed
/// policy code and the before-state named in the error.
fn mark_unchanged(d: &mut Map<String, Value>, before: &str) {
    d.insert("ok".to_string(), Value::from(false));
    d.insert(
        "code".to_string(),
        Value::from(crate::gate::BACKGROUND_UNAVAILABLE),
    );
    d.insert(
        "error".to_string(),
        Value::from(format!(
            "background_unavailable: the UIA pattern was accepted but the control's readable state did not change ({before}); nothing was verified"
        )),
    );
}

fn fail_since_flush(
    results: &mut [Map<String, Value>],
    marked: &mut Vec<usize>,
    msg: &str,
    uipi: bool,
) {
    for &i in marked.iter() {
        if let Some(r) = results.get_mut(i) {
            let is_false = r.get("ok") == Some(&Value::from(false));
            if !is_false {
                r.insert("ok".to_string(), Value::from(false));
                r.insert("error".to_string(), Value::from(msg.to_string()));
                if let Some(code) = gate_code_of(msg) {
                    r.insert("code".to_string(), Value::from(code));
                }
                if uipi {
                    r.insert("blocked_by_uipi".to_string(), Value::from(true));
                }
            }
        }
    }
    marked.clear();
}

fn base_entry(index: usize, typ: &Value, ok: bool, ms: f64) -> Map<String, Value> {
    let mut m = Map::new();
    m.insert("index".to_string(), Value::from(index as i64));
    m.insert("type".to_string(), typ.clone());
    m.insert("ok".to_string(), Value::from(ok));
    m.insert("ms".to_string(), Value::from(ms));
    m
}

/// A dry run delivers nothing. Normalize EVERY result at the end of the
/// burst, so no early-return path can leak a delivery claim into the reply:
/// some branches used to report delivered:"posted" with posted:0 and an
/// effect:"unverified" that read as "it may have acted". Only the four
/// delivery fields are forced; ok, mode, bg_hwnd, codes and errors are left
/// exactly as the branch produced them (mode/bg_hwnd describe the resolved
/// target, not what was delivered).
fn normalize_dry_results(results: &mut [Map<String, Value>]) {
    for r in results.iter_mut() {
        r.insert("delivered".to_string(), Value::from("none"));
        r.insert("posted".to_string(), Value::from(0));
        r.insert("effect".to_string(), Value::from("none"));
        r.insert("dry_run".to_string(), Value::from(true));
    }
}

fn unpack2(v: &Value) -> Result<(i64, i64), String> {
    match v {
        Value::Array(a) if a.len() == 2 => Ok((py_int(&a[0])?, py_int(&a[1])?)),
        Value::Array(a) if a.len() < 2 => Err(format!(
            "not enough values to unpack (expected 2, got {})",
            a.len()
        )),
        Value::Array(_) => Err("too many values to unpack (expected 2)".to_string()),
        _ => Err(format!(
            "cannot unpack non-iterable {} object",
            py_type_name(v)
        )),
    }
}

/// Optional ExpandCollapse directive for `invoke`: `state` "expand" /
/// "collapse" (or absent for plain activation). Anything else is a typed
/// argument error. Pure; unit-tested.
fn expand_arg(v: Option<&Value>) -> Result<Option<bool>, String> {
    match v {
        None | Some(Value::Null) => Ok(None),
        Some(x) => match py_str(x).to_lowercase().as_str() {
            "expand" => Ok(Some(true)),
            "collapse" => Ok(Some(false)),
            s => Err(format!(
                "unknown invoke state \"{s}\" (want expand|collapse)"
            )),
        },
    }
}

/// `do` call arguments. Explicit struct (not a 10-positional-args function)
/// so every call site names what it is asking for: a target lock, and the
/// two no-steal permissions the gate mints permits from.
pub struct DoArgs<'a> {
    pub actions: &'a [Value],
    pub background: Option<String>,
    pub background_args: Option<Vec<String>>,
    pub focus_guard: bool,
    pub settle_ms: i64,
    pub dry_run: bool,
    pub desktop: Option<String>,
    /// Structured target lock: `{hwnd?,pid?,exe?,appId?,titleContains?,
    /// className?}` or a selector string. Resolved once, revalidated before
    /// every action.
    pub target: Option<Value>,
    /// Explicit permission for the SendInput / SetForegroundWindow family.
    pub allow_foreground: bool,
    /// Explicit permission to move the owner's pointer.
    pub allow_cursor: bool,
    /// Explicit permission to overwrite the owner's global clipboard (a side
    /// effect outside the target window).
    pub allow_clipboard: bool,
    /// Snapshot the prior clipboard text before the first write and put it
    /// back after the last action, including a partial or failed burst.
    pub restore_clipboard: bool,
    /// Restore the entry pointer after the last action of an
    /// `allow_cursor:true` burst, including a partial or failed one. Default
    /// true; false leaves the pointer wherever the real input put it.
    pub cursor_restore: bool,
    pub auto_postcondition: bool,
    pub max_depth: i64,
}

impl<'a> DoArgs<'a> {
    /// Background-safe defaults: no target, no permissions.
    pub fn new(actions: &'a [Value]) -> Self {
        DoArgs {
            actions,
            background: None,
            background_args: None,
            focus_guard: false,
            settle_ms: 0,
            dry_run: false,
            desktop: None,
            target: None,
            allow_foreground: false,
            allow_cursor: false,
            allow_clipboard: false,
            restore_clipboard: false,
            cursor_restore: true,
            auto_postcondition: false,
            max_depth: 0,
        }
    }

    /// Dry-run (assembles events, never injects).
    pub fn dry(actions: &'a [Value]) -> Self {
        DoArgs {
            dry_run: true,
            ..DoArgs::new(actions)
        }
    }

    /// Test-only opt-in batch (dry_run). Flags buy real input only with a
    /// locked target; without one every acting verb still refuses.
    pub fn foreground(actions: &'a [Value]) -> Self {
        DoArgs {
            dry_run: true,
            allow_foreground: true,
            allow_cursor: true,
            ..DoArgs::new(actions)
        }
    }
}

pub fn do_burst(args: &DoArgs) -> String {
    let actions: &[Value] = if args.actions.len() > BURST_MAX_ACTIONS {
        &[]
    } else {
        args.actions
    };
    let background = args.background.clone();
    let background_args = args.background_args.clone();
    let focus_guard = args.focus_guard;
    let cursor_restore = args.cursor_restore;
    let settle_ms = args.settle_ms;
    let dry_run = args.dry_run;
    let desktop = args.desktop.clone();
    // Clipboard writes are opt-in and ledgered; the ledger lives for the
    // whole call so finish() runs even when actions fail or the burst stops.
    let mut clip = ClipboardLedger::new(args.restore_clipboard);
    let t_all = Instant::now();
    let appear_baseline: Vec<i64> = crate::enum_windows().iter().map(|h| *h as i64).collect();
    let budget = burst_budget();
    let resolve_depth: i64 = if args.max_depth > 0 {
        args.max_depth.clamp(1, 20)
    } else {
        8
    };
    let focus_before = fg_now();
    let cursor_before = cursor_now();
    let tick_before = crate::no_steal::input_tick();
    let delivery_mark = crate::no_steal::delivery_mark();

    let mut boot_errors: Vec<Map<String, Value>> = Vec::new();
    if args.actions.len() > BURST_MAX_ACTIONS {
        let mut m = Map::new();
        m.insert("index".to_string(), Value::from(0));
        m.insert("type".to_string(), Value::from("burst"));
        m.insert("ok".to_string(), Value::from(false));
        m.insert("ms".to_string(), Value::from(0.0));
        m.insert("code".to_string(), Value::from("burst_budget_exceeded"));
        m.insert(
            "error".to_string(),
            Value::from(format!(
                "burst_budget_exceeded: {} actions exceed the {BURST_MAX_ACTIONS}-action burst cap; nothing was run",
                args.actions.len()
            )),
        );
        boot_errors.push(m);
    }
    let mut settle_n = settle_ms;
    if settle_n < 0 {
        settle_n = 0;
    } else if settle_n > 60000 {
        let mut m = Map::new();
        m.insert("index".to_string(), Value::from(0));
        m.insert("type".to_string(), Value::from("settle"));
        m.insert("ok".to_string(), Value::from(false));
        m.insert("ms".to_string(), Value::from(0.0));
        m.insert(
            "error".to_string(),
            Value::from(format!("settle_ms absurd (>60000): {settle_n}")),
        );
        boot_errors.push(m);
        settle_n = 0;
    }
    let hidden_mode = desktop
        .as_deref()
        .map(|d| d.trim().eq_ignore_ascii_case("hidden"))
        .unwrap_or(false);

    let mut target_lock: Option<crate::target::TargetLock> = match args.target.as_ref() {
        None | Some(Value::Null) => None,
        Some(v) => {
            let spec = match crate::target::TargetSpec::parse(v) {
                Ok(s) => s,
                Err(e) => return target_refusal_blocks(&e),
            };
            match crate::target::lock(&spec) {
                Ok(l) => Some(l),
                Err(e) => return target_refusal_blocks(&e),
            }
        }
    };
    let mut hidden_owner: Option<crate::hidden::Hidden> = None;
    let mut hidden_created = false;
    let hidden_launch_requested = hidden_mode && target_lock.is_none();
    let mut hidden_set_desktop = false;
    let mut hidden_pid: Option<u32> = None;
    let mut hidden_name = String::new();
    let mut hidden_hwnd: Option<i64> = None;
    let mut hidden_class = String::new();
    let mut hidden_title = String::new();
    let mut hidden_win_pid: u32 = 0;

    let mut bg_mode = background.is_some() || hidden_mode || target_lock.is_some();
    let (mut bg_hwnd, mut bg_error): (Option<i64>, Option<String>) = if let Some(l) = &target_lock {
        (Some(l.hwnd), None)
    } else if hidden_mode {
        let prog = match background.as_deref() {
            None => Err(
                "bad_window: desktop=\"hidden\" needs background to name the program to launch (e.g. exe:notepad.exe)"
                    .to_string(),
            ),
            Some(s) => crate::hidden::program_from_background(s),
        };
        match prog {
            Err(e) => (None, Some(e)),
            Ok(p) => {
                let empty: Vec<String> = Vec::new();
                let h = crate::hidden::spawn(&p, background_args.as_ref().unwrap_or(&empty));
                hidden_created = h.ready.created;
                hidden_set_desktop = h.ready.set_desktop;
                hidden_pid = h.ready.pid;
                hidden_hwnd = h.ready.hwnd;
                hidden_class = h.ready.hwnd_class.clone();
                hidden_title = h.ready.hwnd_title.clone();
                hidden_win_pid = h.ready.hwnd_pid;
                hidden_name = h.ready.desktop_name.clone();
                let err = h.ready.error.clone();
                hidden_owner = Some(h);
                match err {
                    Some(e) => (None, Some(e)),
                    None => (hidden_hwnd, None),
                }
            }
        }
    } else if !bg_mode {
        (None, None)
    } else {
        let s = background.unwrap();
        if s.trim().is_empty() {
            (
                None,
                Some(
                    "bad_window: background must be a selector string (hwnd:|pid:|exe:|title:)"
                        .to_string(),
                ),
            )
        } else {
            let (h, err, _) = resolve_selector(&s);
            match h {
                Some(x) => (Some(x as i64), None),
                None => (
                    None,
                    Some(err.unwrap_or("bad_window: cannot resolve background target".to_string())),
                ),
            }
        }
    };
    let mut private_desktop = if hidden_mode {
        let created = hidden_owner
            .as_ref()
            .map(|h| h.ready.created && !h.ready.desktop_name.is_empty())
            .unwrap_or(false);
        let target_desktop = bg_hwnd.and_then(|h| crate::window_desktop_name(h as HWND));
        let earned =
            private_desktop_earned(created, hidden_name.as_str(), target_desktop.as_deref());
        if hidden_mode && !earned {
            debug_eprintln!(
                "puppet: desktop:'hidden' did not earn private-desktop permission \
                 (created={created}, target_desktop={target_desktop:?}, expected={:?}); \
                 using ordinary target rules",
                hidden_name
            );
        }
        earned
    } else {
        false
    };
    let mut posted_total: i64 = 0;
    let mut relock_state = RelockState::default();
    let mut failed_retarget_index: Option<usize> = None;

    let mut st = Burst {
        pending: Vec::new(),
        marked: Vec::new(),
        results: boot_errors,
        calls: 0,
        events: 0,
        sendinput_ms: 0.0,
        flush_uipi: false,
        real: args.allow_cursor.then(|| RealInput {
            dry_run,
            target: bg_hwnd.unwrap_or(0),
            points: Vec::new(),
            queued: Vec::new(),
            moves: 0,
        }),
    };

    for (i, a) in actions.iter().enumerate() {
        if t_all.elapsed() >= budget {
            let mut m = base_entry(i, &Value::from("burst"), false, 0.0);
            m.insert("code".to_string(), Value::from("burst_budget_exceeded"));
            m.insert(
                "error".to_string(),
                Value::from(format!(
                    "burst_budget_exceeded: the {}-second burst budget expired before action {i}; {} action(s) not run",
                    budget.as_secs_f64(),
                    actions.len() - i
                )),
            );
            st.results.push(m);
            break;
        }
        if crate::cancel::cancelled() {
            let mut m = base_entry(i, &Value::from("cancelled"), false, 0.0);
            m.insert("error".to_string(), Value::from("cancelled"));
            st.results.push(m);
            break;
        }
        let t0 = Instant::now();
        let mut healed_relock = false;
        let ad = match a {
            Value::Object(m) if m.contains_key("type") => m,
            _ => {
                let typ = match a {
                    Value::Object(m) => m.get("type").cloned().unwrap_or(Value::Null),
                    _ => Value::Null,
                };
                let mut m = base_entry(i, &typ, false, 0.0);
                m.insert(
                    "error".to_string(),
                    Value::from("action must be a dict with 'type'"),
                );
                st.results.push(m);
                continue;
            }
        };
        let typ_v = ad["type"].clone();
        let typ = typ_v.as_str().unwrap_or("\u{0}");
        let has_element =
            matches!(ad.get("element"), Some(v) if py_truthy(v) && !py_str(v).trim().is_empty());
        if let Some(failed_at) = failed_retarget_index {
            if !retarget_allows(typ) {
                let mut m = base_entry(i, &typ_v, false, elapsed_ms(&t0));
                m.insert("code".to_string(), Value::from("retarget_failed"));
                m.insert("retarget_failed".to_string(), Value::from(true));
                m.insert(
                    "retarget_failed_index".to_string(),
                    Value::from(failed_at as i64),
                );
                m.insert(
                    "error".to_string(),
                    Value::from(format!(
                        "retarget_failed: retarget at action {failed_at} failed, so action {i} ({typ}) was not run against the prior locked window; no fingerprint or result from that window is reported"
                    )),
                );
                if typ == "wait_for" {
                    m.insert("satisfied".to_string(), Value::from(false));
                    m.insert("satisfied_by".to_string(), Value::Null);
                    m.insert("waited_ms".to_string(), Value::from(0.0));
                }
                if dry_run {
                    m.insert("dry_run".to_string(), Value::from(true));
                }
                st.results.push(m);
                continue;
            }
        }
        let key_name_check: Option<(&str, String)> = if typ == "key" {
            match ad.get("name") {
                Some(Value::String(s)) if !s.trim().is_empty() && vk_of(s).is_ok() => None,
                Some(Value::String(s)) => Some(("name", s.clone())),
                other => Some(("name", other.map(py_str).unwrap_or_default())),
            }
        } else if typ == "hotkey" {
            let strings: Option<Vec<String>> = match ad.get("keys") {
                Some(Value::Array(a)) if !a.is_empty() => {
                    Some(a.iter().map(py_str).collect::<Vec<_>>())
                }
                Some(Value::String(s)) if !s.trim().is_empty() => {
                    Some(s.chars().map(|c| c.to_string()).collect::<Vec<_>>())
                }
                _ => None,
            };
            match strings {
                Some(v) if v.iter().all(|s| !s.trim().is_empty() && vk_of(s).is_ok()) => None,
                Some(v) => Some((
                    "keys[]",
                    v.into_iter()
                        .find(|s| s.trim().is_empty() || vk_of(s).is_err())
                        .unwrap_or_default(),
                )),
                None => Some(("keys[]", ad.get("keys").map(py_str).unwrap_or_default())),
            }
        } else {
            None
        };
        if let Some((arg, got)) = key_name_check {
            let m = key_name_refusal(i, &typ_v, arg, &got, &t0);
            st.results.push(m);
            continue;
        }
        let delivery = match ad.get("delivery") {
            None | Some(Value::Null) => "auto".to_string(),
            Some(Value::String(s)) => s.to_lowercase(),
            Some(v) => {
                let mut m = base_entry(i, &typ_v, false, elapsed_ms(&t0));
                m.insert(
                    "error".to_string(),
                    Value::from(format!(
                        "unknown delivery {} (want auto|posted|sendinput)",
                        crate::py_repr_value(v)
                    )),
                );
                st.results.push(m);
                continue;
            }
        };
        if !["auto", "posted", "sendinput"].contains(&delivery.as_str()) {
            let mut m = base_entry(i, &typ_v, false, elapsed_ms(&t0));
            m.insert(
                "error".to_string(),
                Value::from(format!(
                    "unknown delivery \"{delivery}\" (want auto|posted|sendinput)"
                )),
            );
            st.results.push(m);
            continue;
        }
        // Real input is never implicit: the pointer needs allow_cursor and
        // the keyboard needs allow_foreground, each with a locked target.
        // Default auto stays posted even when either flag is present.
        let keyboard_sendinput_opted = args.allow_foreground
            && target_lock.is_some()
            && matches!(typ, "type" | "key" | "hotkey")
            && !has_element
            && delivery == "sendinput";
        let sendinput_opted = keyboard_sendinput_opted
            || (args.allow_cursor
                && bg_hwnd.is_some()
                && matches!(typ, "move" | "click" | "down" | "up" | "drag" | "scroll"));
        if delivery == "sendinput" && !sendinput_opted {
            let e = crate::gate::no_foreground_policy(&format!("{typ} delivery:\"sendinput\""));
            let mut m = base_entry(i, &typ_v, false, elapsed_ms(&t0));
            m.insert("code".to_string(), Value::from(e.code));
            m.insert("error".to_string(), Value::from(e.text()));
            if bg_mode {
                m.insert("mode".to_string(), Value::from("background"));
                m.insert(
                    "bg_hwnd".to_string(),
                    bg_hwnd.map(Value::from).unwrap_or(Value::Null),
                );
            }
            if dry_run {
                m.insert("dry_run".to_string(), Value::from(true));
            }
            st.results.push(m);
            continue;
        }
        let revalidate_error = if typ == "retarget" {
            None
        } else {
            target_lock.as_ref().and_then(|l| l.revalidate().err())
        };
        if let Some(e) = revalidate_error {
            let spec = target_lock.as_ref().unwrap().spec.clone();
            let relocked_now = relock_after_gone(&mut relock_state, e.code, || {
                match crate::target::lock(&spec) {
                    Ok(next) if next.revalidate().is_ok() => {
                        target_lock = Some(next.clone());
                        bg_hwnd = Some(next.hwnd);
                        true
                    }
                    _ => false,
                }
            });
            if relocked_now {
                healed_relock = true;
            } else {
                let mut m = base_entry(i, &typ_v, false, elapsed_ms(&t0));
                m.insert("code".to_string(), Value::from(e.code));
                m.insert("error".to_string(), Value::from(e.text()));
                m.insert("relocked".to_string(), Value::from(false));
                m.insert(
                    "relock_attempts".to_string(),
                    Value::from(relock_state.attempts as i64),
                );
                if let Some(c) = e.candidates {
                    m.insert(
                        "candidates".to_string(),
                        Value::Array(c.into_iter().map(Value::Object).collect()),
                    );
                }
                st.results.push(m);
                continue;
            }
        }
        let has_scroll_element = typ == "scroll" && has_element;
        let has_coords = ad.contains_key("x") && ad.contains_key("y");
        let gate = crate::gate::Gate::new(
            bg_hwnd.is_some() || bg_mode,
            args.allow_foreground,
            args.allow_cursor,
        )
        .locked_hwnd(bg_hwnd.is_some() || (typ == "focus_window" && ad.get("hwnd").is_some()))
        .private_desktop(private_desktop)
        .allow_clipboard(args.allow_clipboard);
        let gate_delivery = match gate.decide(typ, has_coords, has_element) {
            Err(e) => {
                let mut m = base_entry(i, &typ_v, false, elapsed_ms(&t0));
                m.insert("code".to_string(), Value::from(e.code));
                m.insert("error".to_string(), Value::from(e.text()));
                if bg_mode {
                    m.insert("mode".to_string(), Value::from("background"));
                    m.insert(
                        "bg_hwnd".to_string(),
                        bg_hwnd.map(Value::from).unwrap_or(Value::Null),
                    );
                }
                if dry_run {
                    m.insert("dry_run".to_string(), Value::from(true));
                }
                st.results.push(m);
                continue;
            }
            Ok(d) => d,
        };
        let keyboard_postable = private_desktop && matches!(typ, "type" | "key" | "hotkey");
        let is_bg_postable = bg_mode
            && !matches!(
                gate_delivery,
                crate::gate::Delivery::Cursor | crate::gate::Delivery::Foreground
            )
            && ((matches!(typ, "click" | "down" | "up" | "move" | "drag" | "hover")
                || keyboard_postable
                || (typ == "scroll" && !has_scroll_element))
                && !(has_element && matches!(typ, "type" | "click" | "hover")));
        let selected_delivery = if gate_delivery == crate::gate::Delivery::Cursor {
            "sendinput"
        } else if gate_delivery == crate::gate::Delivery::Foreground {
            "foreground"
        } else if gate_delivery == crate::gate::Delivery::Uia {
            "uia"
        } else if keyboard_sendinput_opted {
            "sendinput"
        } else if gate_delivery == crate::gate::Delivery::Posted {
            "posted"
        } else {
            "none"
        };

        let step: Result<Option<Map<String, Value>>, String> = (|| {
            if gate_delivery == crate::gate::Delivery::Cursor {
                return Ok(Some(real_pointer_step(
                    i,
                    &typ_v,
                    ad,
                    &t0,
                    bg_hwnd.unwrap_or(0),
                    target_lock.is_some(),
                    &mut st,
                    dry_run,
                )?));
            }
            if !bg_mode {
                for t in uipi_targets_for_action(typ, ad) {
                    if let Some(msg) = uipi_refusal(t) {
                        let mut m = base_entry(i, &typ_v, false, elapsed_ms(&t0));
                        m.insert("error".to_string(), Value::from(msg));
                        m.insert("blocked_by_uipi".to_string(), Value::from(true));
                        return Ok(Some(m));
                    }
                }
            }
            if is_bg_postable {
                if let Some(note) = bg_non_postable(typ) {
                    let mut m = base_entry(i, &typ_v, false, elapsed_ms(&t0));
                    m.insert("mode".to_string(), Value::from("background"));
                    m.insert(
                        "bg_hwnd".to_string(),
                        bg_hwnd.map(Value::from).unwrap_or(Value::Null),
                    );
                    m.insert(
                        "error".to_string(),
                        Value::from(format!("{note}{BG_SUFFIX}")),
                    );
                    m.insert("note".to_string(), Value::from(BG_NOTE));
                    return Ok(Some(m));
                }
                if let Some(be) = bg_error.clone() {
                    let mut m = base_entry(i, &typ_v, false, elapsed_ms(&t0));
                    m.insert("mode".to_string(), Value::from("background"));
                    m.insert("bg_hwnd".to_string(), Value::Null);
                    m.insert("error".to_string(), Value::from(be));
                    m.insert("note".to_string(), Value::from(BG_NOTE));
                    return Ok(Some(m));
                }
                if let Some(bh) = bg_hwnd {
                    if let Some(msg) = uipi_refusal(bh) {
                        let mut m = base_entry(i, &typ_v, false, elapsed_ms(&t0));
                        m.insert("mode".to_string(), Value::from("background"));
                        m.insert("bg_hwnd".to_string(), Value::from(bh));
                        m.insert("posted".to_string(), Value::from(0));
                        m.insert("error".to_string(), Value::from(msg));
                        m.insert("blocked_by_uipi".to_string(), Value::from(true));
                        m.insert("note".to_string(), Value::from(BG_NOTE));
                        if dry_run {
                            m.insert("dry_run".to_string(), Value::from(true));
                        }
                        return Ok(Some(m));
                    }
                }
                if dry_run {
                    let mut m = base_entry(i, &typ_v, true, elapsed_ms(&t0));
                    m.insert("mode".to_string(), Value::from("background"));
                    m.insert(
                        "bg_hwnd".to_string(),
                        bg_hwnd.map(Value::from).unwrap_or(Value::Null),
                    );
                    m.insert("posted".to_string(), Value::from(0));
                    m.insert("dry_run".to_string(), Value::from(true));
                    m.insert("note".to_string(), Value::from(BG_NOTE));
                    if typ == "click" || typ == "hover" {
                        if let Ok(point) = bg_point(bg_hwnd.unwrap_or(0), ad, target_lock.is_some())
                        {
                            echo_point(&mut m, point);
                        }
                    }
                    return Ok(Some(m));
                }
                let verify = if matches!(typ, "scroll" | "drag") {
                    verify_arg(ad, false)?
                } else {
                    false
                };
                let target = bg_hwnd.unwrap_or(0);
                let before = match before_verify(i, &typ_v, target, verify, &t0) {
                    Ok(b) => b,
                    Err(m) => return Ok(Some(m)),
                };
                let (ok_b, err_b, n_b) =
                    bg_execute(target, ad, target_lock.is_some(), private_desktop);
                posted_total += n_b;
                let mut m = base_entry(i, &typ_v, ok_b, elapsed_ms(&t0));
                m.insert("mode".to_string(), Value::from("background"));
                m.insert(
                    "bg_hwnd".to_string(),
                    bg_hwnd.map(Value::from).unwrap_or(Value::Null),
                );
                m.insert("posted".to_string(), Value::from(n_b));
                m.insert("note".to_string(), Value::from(BG_NOTE));
                if typ == "click" || typ == "hover" {
                    m.insert("delivered".to_string(), Value::from("posted"));
                    m.insert("effect".to_string(), Value::from("unverified"));
                    if let Ok(point) = bg_point(target, ad, target_lock.is_some()) {
                        echo_point(&mut m, point);
                    }
                }
                if let Some(before) = &before {
                    apply_pixel_verify(&mut m, target, before);
                }
                if typ == "click" && n_b > 0 {
                    run_click_postcondition(
                        &mut m,
                        target,
                        ad,
                        args.auto_postcondition && !dry_run,
                    );
                }
                if let Some(e) = err_b {
                    m.insert("error".to_string(), Value::from(e));
                }
                return Ok(Some(m));
            }
            if typ == "move" {
                let has_abs = ad.contains_key("x") || ad.contains_key("y");
                let has_rel = ad.contains_key("dx")
                    || ad.contains_key("dy")
                    || ad.get("relative").is_some_and(py_truthy);
                if has_abs && has_rel {
                    return Err(
                        "move takes x/y or dx/dy, not both (absolute or relative, never mixed)"
                            .to_string(),
                    );
                }
                let e = crate::gate::no_cursor_policy("move");
                let mut m = base_entry(i, &typ_v, false, elapsed_ms(&t0));
                m.insert("code".to_string(), Value::from(e.code));
                m.insert("error".to_string(), Value::from(e.text()));
                return Ok(Some(m));
            }
            if typ == "hover" && has_element {
                let (_, ferr) = st.flush();
                if let Some(fe) = ferr {
                    fail_since_flush(&mut st.results, &mut st.marked, &fe, st.flush_uipi);
                } else {
                    st.marked.clear();
                }
                let mut d = base_entry(i, &typ_v, false, 0.0);
                let sel = py_str(ad.get("element").unwrap_or(&Value::Null));
                let Some(tgt) = bg_hwnd else {
                    d.insert(
                        "code".to_string(),
                        Value::from(crate::gate::TARGET_REQUIRED),
                    );
                    d.insert("error".to_string(), Value::from("target_required: hover on an element needs a locked target window; nothing was sent"));
                    d.insert("via".to_string(), Value::from("none"));
                    d.insert("ms".to_string(), Value::from(elapsed_ms(&t0)));
                    return Ok(Some(d));
                };
                if let Some(msg) = uipi_refusal(tgt) {
                    d.insert("error".to_string(), Value::from(msg));
                    d.insert("blocked_by_uipi".to_string(), Value::from(true));
                    d.insert("resolution".to_string(), Value::from("uipi_blocked"));
                    d.insert("via".to_string(), Value::from("none"));
                    d.insert("ms".to_string(), Value::from(elapsed_ms(&t0)));
                    return Ok(Some(d));
                }
                let (model, (entry, merr, mcands)) =
                    resolve_model_entry(tgt, resolve_depth, ad.get("element"), ad.get("index"));
                d.insert("backend".to_string(), Value::from(model.backend.clone()));
                if let Some(me) = merr {
                    d.insert("error".to_string(), Value::from(me));
                    d.insert(
                        "resolution".to_string(),
                        Value::from(resolution_label(&mcands)),
                    );
                    if let Some(c) = mcands {
                        d.insert(
                            "candidates".to_string(),
                            Value::from(c.into_iter().map(Value::Object).collect::<Vec<_>>()),
                        );
                    }
                    d.insert("via".to_string(), Value::from("none"));
                    d.insert("ms".to_string(), Value::from(elapsed_ms(&t0)));
                    return Ok(Some(d));
                }
                let entry = entry.unwrap();
                if let Some(se) = check_expect_fp(ad, &entry, &sel, false) {
                    d.insert("code".to_string(), Value::from(se.code));
                    d.insert("error".to_string(), Value::from(se.text));
                    d.insert("resolution".to_string(), Value::from(se.resolution));
                    d.insert("via".to_string(), Value::from("none"));
                    d.insert("ms".to_string(), Value::from(elapsed_ms(&t0)));
                    return Ok(Some(d));
                }
                d.insert("element".to_string(), Value::from(element_pub_full(&entry)));
                d.insert("resolution".to_string(), Value::from("found"));
                match element_centre_client(tgt, &entry) {
                    Ok((cx, cy)) => {
                        echo_point(&mut d, (cx, cy));
                        d.insert("via".to_string(), Value::from("posted-hover"));
                        d.insert("delivered".to_string(), Value::from("posted"));
                        d.insert("effect".to_string(), Value::from("unverified"));
                        if dry_run {
                            d.insert("ok".to_string(), Value::from(true));
                            d.insert("posted".to_string(), Value::from(0));
                        } else if bg_post(tgt, 0x0200, 0, bg_lparam(cx, cy)) {
                            d.insert("ok".to_string(), Value::from(true));
                            d.insert("posted".to_string(), Value::from(1));
                            posted_total += 1;
                        } else {
                            d.insert("error".to_string(), Value::from(BG_POST_FAILED));
                            d.insert("posted".to_string(), Value::from(0));
                        }
                    }
                    Err(r) => {
                        d.insert("via".to_string(), Value::from("none"));
                        d.insert("delivered".to_string(), Value::from("none"));
                        d.insert("effect".to_string(), Value::from("unverified"));
                        d.insert(
                            "code".to_string(),
                            Value::from(if r == RectRefusal::Offscreen {
                                crate::gate::OFFSCREEN_ELEMENT
                            } else {
                                crate::gate::BACKGROUND_UNAVAILABLE
                            }),
                        );
                        d.insert(
                            "error".to_string(),
                            Value::from(rect_refusal_message(&entry, r)),
                        );
                    }
                }
                d.insert("ms".to_string(), Value::from(elapsed_ms(&t0)));
                return Ok(Some(d));
            }
            if typ == "click" && !has_element {
                let e = crate::gate::no_cursor_policy("click x/y");
                let mut m = base_entry(i, &typ_v, false, elapsed_ms(&t0));
                m.insert("code".to_string(), Value::from(e.code));
                m.insert("error".to_string(), Value::from(e.text()));
                return Ok(Some(m));
            }
            if typ == "down" || typ == "up" {
                let e = crate::gate::no_cursor_policy(typ);
                let mut m = base_entry(i, &typ_v, false, elapsed_ms(&t0));
                m.insert("code".to_string(), Value::from(e.code));
                m.insert("error".to_string(), Value::from(e.text()));
                return Ok(Some(m));
            }
            if typ == "drag" {
                let e = crate::gate::no_cursor_policy("drag");
                let mut m = base_entry(i, &typ_v, false, elapsed_ms(&t0));
                m.insert("code".to_string(), Value::from(e.code));
                m.insert("error".to_string(), Value::from(e.text()));
                return Ok(Some(m));
            }
            if typ == "scroll" {
                let elem_sel: Option<Value> = match ad.get("element") {
                    None | Some(Value::Null) => None,
                    Some(v) if !py_truthy(v) || py_str(v).trim().is_empty() => None,
                    Some(v) => Some(v.clone()),
                };
                let has_xy = ad.contains_key("x") || ad.contains_key("y");
                if elem_sel.is_some() && has_xy {
                    return Err(
                        "scroll takes x/y or element, not both (element scroll never moves the mouse)"
                            .to_string(),
                    );
                }
                if elem_sel.is_none() && ad.contains_key("x") && ad.contains_key("y") {
                    let e = crate::gate::no_cursor_policy("scroll x/y");
                    let mut m = base_entry(i, &typ_v, false, elapsed_ms(&t0));
                    m.insert("code".to_string(), Value::from(e.code));
                    m.insert("error".to_string(), Value::from(e.text()));
                    return Ok(Some(m));
                }
                let amt = opt_py_int(ad, "amount", 1)?;
                let axis = match ad.get("axis") {
                    None | Some(Value::Null) => "v".to_string(),
                    Some(v) => py_str(v).to_lowercase(),
                };
                if let Some(elem_v) = elem_sel {
                    let (_, ferr) = st.flush();
                    if let Some(fe) = ferr {
                        fail_since_flush(&mut st.results, &mut st.marked, &fe, st.flush_uipi);
                    } else {
                        st.marked.clear();
                    }
                    let mut d = base_entry(i, &typ_v, false, 0.0);
                    if bg_mode && (bg_error.is_some() || bg_hwnd.is_none()) {
                        d.insert(
                            "error".to_string(),
                            Value::from(
                                bg_error
                                    .clone()
                                    .unwrap_or("bad_window: no background target".to_string()),
                            ),
                        );
                        d.insert("ms".to_string(), Value::from(elapsed_ms(&t0)));
                        return Ok(Some(d));
                    }
                    let tgt = match (bg_mode, bg_hwnd) {
                        (true, Some(h)) => h,
                        _ => fg_now(),
                    };
                    d.insert("target_hwnd".to_string(), Value::from(tgt));
                    if tgt == 0 {
                        d.insert(
                            "error".to_string(),
                            Value::from(
                                "bad_window: scroll element needs a background target or a foreground window",
                            ),
                        );
                        d.insert("ms".to_string(), Value::from(elapsed_ms(&t0)));
                        return Ok(Some(d));
                    }
                    if let Some(msg) = uipi_refusal(tgt) {
                        d.insert("ok".to_string(), Value::from(false));
                        d.insert("error".to_string(), Value::from(msg));
                        d.insert("blocked_by_uipi".to_string(), Value::from(true));
                        d.insert("resolution".to_string(), Value::from("uipi_blocked"));
                        d.insert("via".to_string(), Value::from("none"));
                        if dry_run {
                            d.insert("dry_run".to_string(), Value::from(true));
                        }
                        d.insert("ms".to_string(), Value::from(elapsed_ms(&t0)));
                        return Ok(Some(d));
                    }
                    let (model, (entry, merr, mcands)) =
                        resolve_model_entry(tgt, resolve_depth, Some(&elem_v), ad.get("index"));
                    if dry_run {
                        d.insert("dry_run".to_string(), Value::from(true));
                    }
                    d.insert("backend".to_string(), Value::from(model.backend.clone()));
                    if let Some(me) = merr {
                        d.insert("error".to_string(), Value::from(me));
                        d.insert(
                            "resolution".to_string(),
                            Value::from(resolution_label(&mcands)),
                        );
                        if let Some(c) = mcands {
                            d.insert(
                                "candidates".to_string(),
                                Value::from(c.into_iter().map(Value::Object).collect::<Vec<_>>()),
                            );
                        }
                        if dry_run {
                            d.insert("via".to_string(), Value::from("none"));
                        }
                        d.insert("ms".to_string(), Value::from(elapsed_ms(&t0)));
                        return Ok(Some(d));
                    }
                    let entry = entry.unwrap();
                    if let Some(se) = check_expect_fp(ad, &entry, &py_str(&elem_v), false) {
                        d.insert("ok".to_string(), Value::from(false));
                        d.insert("code".to_string(), Value::from(se.code));
                        d.insert("error".to_string(), Value::from(se.text));
                        d.insert("resolution".to_string(), Value::from(se.resolution));
                        d.insert("via".to_string(), Value::from("none"));
                        d.insert("ms".to_string(), Value::from(elapsed_ms(&t0)));
                        return Ok(Some(d));
                    }
                    if dry_run {
                        d.insert("ok".to_string(), Value::from(true));
                        d.insert("resolution".to_string(), Value::from("found"));
                        d.insert("element".to_string(), Value::from(element_pub_full(&entry)));
                        d.insert("via".to_string(), Value::from("none"));
                        d.insert("ms".to_string(), Value::from(elapsed_ms(&t0)));
                        return Ok(Some(d));
                    }
                    d.insert("element".to_string(), Value::from(element_pub_full(&entry)));
                    d.insert("resolution".to_string(), Value::from("found"));
                    if model.backend != "uia" {
                        d.insert("ok".to_string(), Value::from(false));
                        d.insert(
                            "error".to_string(),
                            Value::from(
                                "scroll element needs the UIA backend (Win32 fallback has no ScrollPattern)",
                            ),
                        );
                        d.insert("via".to_string(), Value::from("none"));
                        d.insert("ms".to_string(), Value::from(elapsed_ms(&t0)));
                        return Ok(Some(d));
                    }
                    let (h, v) = match crate::uia::scroll_pattern_args(&axis, amt) {
                        Ok(p) => p,
                        Err(e) => {
                            d.insert("ok".to_string(), Value::from(false));
                            d.insert("error".to_string(), Value::from(e));
                            d.insert("via".to_string(), Value::from("none"));
                            d.insert("ms".to_string(), Value::from(elapsed_ms(&t0)));
                            return Ok(Some(d));
                        }
                    };
                    let (ok_v, via, verr) =
                        crate::uia::uia_scroll(tgt, &entry_str(&entry, "path"), h, v);
                    d.insert(
                        "via".to_string(),
                        Value::from(if via.is_empty() {
                            "none".to_string()
                        } else {
                            via
                        }),
                    );
                    d.insert("ok".to_string(), Value::from(ok_v));
                    if let Some(e) = verr {
                        if !ok_v {
                            d.insert("error".to_string(), Value::from(e));
                        }
                    }
                    d.insert("ms".to_string(), Value::from(elapsed_ms(&t0)));
                    return Ok(Some(d));
                }
                let e = crate::gate::no_cursor_policy("scroll");
                let mut m = base_entry(i, &typ_v, false, elapsed_ms(&t0));
                m.insert("code".to_string(), Value::from(e.code));
                m.insert("error".to_string(), Value::from(e.text()));
                return Ok(Some(m));
            }
            if typ == "click" && has_element {
                let (_, ferr) = st.flush();
                if let Some(fe) = ferr {
                    fail_since_flush(&mut st.results, &mut st.marked, &fe, st.flush_uipi);
                } else {
                    st.marked.clear();
                }
                let mut d = base_entry(i, &typ_v, false, 0.0);
                let Some(tgt) = bg_hwnd else {
                    d.insert(
                        "error".to_string(),
                        Value::from(
                            "target_required: click on an element needs a target window \
                             (target:{\"hwnd\":..}); this server never falls back to the \
                             foreground window",
                        ),
                    );
                    d.insert("ms".to_string(), Value::from(elapsed_ms(&t0)));
                    return Ok(Some(d));
                };
                if let Some(msg) = uipi_refusal(tgt) {
                    d.insert("error".to_string(), Value::from(msg));
                    d.insert("blocked_by_uipi".to_string(), Value::from(true));
                    d.insert("resolution".to_string(), Value::from("uipi_blocked"));
                    d.insert("via".to_string(), Value::from("none"));
                    d.insert("ms".to_string(), Value::from(elapsed_ms(&t0)));
                    return Ok(Some(d));
                }
                let (model, (entry, merr, mcands)) =
                    resolve_model_entry(tgt, resolve_depth, ad.get("element"), ad.get("index"));
                if dry_run {
                    d.insert("dry_run".to_string(), Value::from(true));
                }
                d.insert("target_hwnd".to_string(), Value::from(tgt));
                d.insert("backend".to_string(), Value::from(model.backend.clone()));
                if let Some(me) = merr {
                    d.insert("error".to_string(), Value::from(me));
                    d.insert(
                        "resolution".to_string(),
                        Value::from(resolution_label(&mcands)),
                    );
                    if let Some(c) = mcands {
                        d.insert(
                            "candidates".to_string(),
                            Value::from(c.into_iter().map(Value::Object).collect::<Vec<_>>()),
                        );
                    }
                    d.insert("via".to_string(), Value::from("none"));
                    d.insert("ms".to_string(), Value::from(elapsed_ms(&t0)));
                    return Ok(Some(d));
                }
                let entry = entry.unwrap();
                if let Some(se) = check_expect_fp(
                    ad,
                    &entry,
                    &py_str(ad.get("element").unwrap_or(&Value::Null)),
                    true,
                ) {
                    d.insert("ok".to_string(), Value::from(false));
                    d.insert("code".to_string(), Value::from(se.code));
                    d.insert("error".to_string(), Value::from(se.text));
                    d.insert("resolution".to_string(), Value::from(se.resolution));
                    d.insert("via".to_string(), Value::from("none"));
                    d.insert("ms".to_string(), Value::from(elapsed_ms(&t0)));
                    return Ok(Some(d));
                }
                d.insert("element".to_string(), Value::from(element_pub_full(&entry)));
                d.insert("resolution".to_string(), Value::from("found"));
                let centre = element_centre_client(tgt, &entry);
                if let Ok((cx, cy)) = centre {
                    echo_point(&mut d, (cx, cy));
                }
                if dry_run {
                    if let Err(r) = centre {
                        if model.backend != "uia" || element_click_needs_posted(ad) {
                            d.insert("ok".to_string(), Value::from(false));
                            d.insert("via".to_string(), Value::from("none"));
                            d.insert(
                                "code".to_string(),
                                Value::from(if r == RectRefusal::Offscreen {
                                    crate::gate::OFFSCREEN_ELEMENT
                                } else {
                                    crate::gate::BACKGROUND_UNAVAILABLE
                                }),
                            );
                            d.insert(
                                "error".to_string(),
                                Value::from(rect_refusal_message(&entry, r)),
                            );
                            d.insert("ms".to_string(), Value::from(elapsed_ms(&t0)));
                            return Ok(Some(d));
                        }
                    }
                    let dry_via = if model.backend == "uia" && !element_click_needs_posted(ad) {
                        "uia-pattern"
                    } else {
                        "posted-click"
                    };
                    d.insert("via".to_string(), Value::from(dry_via));
                    d.insert(
                        "click_path".to_string(),
                        Value::from(if dry_via == "uia-pattern" {
                            "pattern"
                        } else {
                            "posted"
                        }),
                    );
                    d.insert("ok".to_string(), Value::from(true));
                    d.insert("ms".to_string(), Value::from(elapsed_ms(&t0)));
                    return Ok(Some(d));
                }
                let mut via = "posted-click".to_string();
                let needs_posted = element_click_needs_posted(ad);
                let mut click_path = "posted";
                let mut ok_v = false;
                let mut verr: Option<String> = None;
                let mut delivered = "none";
                let mut effect = "unverified";
                let path = entry_str(&entry, "path");
                if model.backend == "uia" && !needs_posted {
                    let (ok_a, via_a, err_a) = crate::uia::uia_activate(tgt, &path);
                    if ok_a {
                        ok_v = true;
                        click_path = "pattern";
                        via = via_a;
                        delivered = "uia";
                        let pre = element_state(tgt, &path);
                        effect = match pre {
                            Some(pre) if wait_state_change(tgt, &path, &pre) => "verified",
                            Some(_) => "pattern-returned",
                            None => "pattern-returned",
                        };
                    } else {
                        verr = err_a;
                    }
                }
                if !ok_v {
                    match centre {
                        Ok((cx, cy)) => {
                            let pre = element_state(tgt, &path);
                            let mut m = Map::new();
                            m.insert("type".to_string(), Value::from("click"));
                            m.insert("x".to_string(), Value::from(cx));
                            m.insert("y".to_string(), Value::from(cy));
                            if let Some(b) = ad.get("button") {
                                m.insert("button".to_string(), b.clone());
                            }
                            if let Some(c) = ad.get("count") {
                                m.insert("count".to_string(), c.clone());
                            }
                            let (ok_b, err_b, n_b) = bg_execute(tgt, &m, true, false);
                            posted_total += n_b;
                            ok_v = ok_b;
                            via = "posted-click".to_string();
                            delivered = "posted";
                            if let Some(e) = err_b {
                                verr = Some(e);
                            }
                            if ok_b {
                                effect = match pre {
                                    Some(pre) => {
                                        if wait_state_change(tgt, &path, &pre) {
                                            "verified"
                                        } else {
                                            ok_v = false;
                                            verr = Some(format!(
                                                "background_unavailable: the posted click was \
                                             delivered to the control but its state did not \
                                             change ({pre}); controls that ignore posted button \
                                             messages report exactly this. Use invoke for the \
                                             UIA pattern; when the control has no pattern there \
                                             is no pixel fallback, and allow_foreground:true is \
                                             refused with no_foreground_policy."
                                            ));
                                            "unchanged"
                                        }
                                    }
                                    None => "unverified",
                                };
                            } else {
                                effect = "unverified";
                            }
                        }
                        Err(r) => {
                            d.insert("ok".to_string(), Value::from(false));
                            d.insert("via".to_string(), Value::from("none"));
                            d.insert("click_path".to_string(), Value::from("none"));
                            d.insert("delivered".to_string(), Value::from("none"));
                            d.insert("effect".to_string(), Value::from("unverified"));
                            d.insert(
                                "code".to_string(),
                                Value::from(if r == RectRefusal::Offscreen {
                                    crate::gate::OFFSCREEN_ELEMENT
                                } else {
                                    crate::gate::BACKGROUND_UNAVAILABLE
                                }),
                            );
                            d.insert(
                                "error".to_string(),
                                Value::from(rect_refusal_message(&entry, r)),
                            );
                            d.insert("ms".to_string(), Value::from(elapsed_ms(&t0)));
                            return Ok(Some(d));
                        }
                    }
                }
                if effect == "unverified" && ok_v {
                    run_click_postcondition(&mut d, tgt, ad, args.auto_postcondition && !dry_run);
                }
                d.insert("ok".to_string(), Value::from(ok_v));
                d.insert("via".to_string(), Value::from(via));
                d.insert("delivered".to_string(), Value::from(delivered));
                d.insert("click_path".to_string(), Value::from(click_path));
                d.insert("effect".to_string(), Value::from(effect));
                if !ok_v {
                    if let Some(e) = verr {
                        d.insert(
                            "code".to_string(),
                            Value::from(crate::gate::BACKGROUND_UNAVAILABLE),
                        );
                        d.insert("error".to_string(), Value::from(e));
                    }
                }
                d.insert("ms".to_string(), Value::from(elapsed_ms(&t0)));
                return Ok(Some(d));
            }
            if typ == "type" && has_element {
                #[allow(unreachable_code)]
                {
                    let (_, ferr) = st.flush();
                    if let Some(fe) = ferr {
                        fail_since_flush(&mut st.results, &mut st.marked, &fe, st.flush_uipi);
                    } else {
                        st.marked.clear();
                    }
                    let mut d = base_entry(i, &typ_v, false, 0.0);
                    let Some(tgt) = bg_hwnd else {
                        d.insert(
                            "error".to_string(),
                            Value::from(
                                "target_required: type on an element needs a target window; this \
                             server never falls back to the foreground window",
                            ),
                        );
                        d.insert("ms".to_string(), Value::from(elapsed_ms(&t0)));
                        return Ok(Some(d));
                    };
                    if let Some(msg) = uipi_refusal(tgt) {
                        d.insert("error".to_string(), Value::from(msg));
                        d.insert("blocked_by_uipi".to_string(), Value::from(true));
                        d.insert("resolution".to_string(), Value::from("uipi_blocked"));
                        d.insert("via".to_string(), Value::from("none"));
                        d.insert("ms".to_string(), Value::from(elapsed_ms(&t0)));
                        return Ok(Some(d));
                    }
                    let text = ad.get("text").map(py_str).unwrap_or_default();
                    let (model, (entry, merr, mcands)) =
                        resolve_model_entry(tgt, resolve_depth, ad.get("element"), ad.get("index"));
                    if dry_run {
                        d.insert("dry_run".to_string(), Value::from(true));
                    }
                    d.insert("target_hwnd".to_string(), Value::from(tgt));
                    d.insert("backend".to_string(), Value::from(model.backend.clone()));
                    if let Some(me) = merr {
                        d.insert("error".to_string(), Value::from(me));
                        d.insert(
                            "resolution".to_string(),
                            Value::from(resolution_label(&mcands)),
                        );
                        if let Some(c) = mcands {
                            d.insert(
                                "candidates".to_string(),
                                Value::from(c.into_iter().map(Value::Object).collect::<Vec<_>>()),
                            );
                        }
                        d.insert("via".to_string(), Value::from("none"));
                        d.insert("ms".to_string(), Value::from(elapsed_ms(&t0)));
                        return Ok(Some(d));
                    }
                    let entry = entry.unwrap();
                    if let Some(se) = check_expect_fp(
                        ad,
                        &entry,
                        &py_str(ad.get("element").unwrap_or(&Value::Null)),
                        !private_desktop,
                    ) {
                        d.insert("ok".to_string(), Value::from(false));
                        d.insert("code".to_string(), Value::from(se.code));
                        d.insert("error".to_string(), Value::from(se.text));
                        d.insert("resolution".to_string(), Value::from(se.resolution));
                        d.insert("via".to_string(), Value::from("none"));
                        d.insert("ms".to_string(), Value::from(elapsed_ms(&t0)));
                        return Ok(Some(d));
                    }
                    d.insert("element".to_string(), Value::from(element_pub_full(&entry)));
                    d.insert("resolution".to_string(), Value::from("found"));
                    d.insert(
                        "value_len".to_string(),
                        Value::from(text.chars().count() as i64),
                    );
                    let path = entry_str(&entry, "path");
                    let expected = crate::uia::ExpectedElement::from_entry(&entry);
                    if model.backend != "uia" {
                        d.insert("ok".to_string(), Value::from(false));
                        d.insert(
                            "code".to_string(),
                            Value::from(crate::gate::BACKGROUND_UNAVAILABLE),
                        );
                        d.insert("via".to_string(), Value::from("none"));
                        d.insert("delivered".to_string(), Value::from("uia"));
                        d.insert("effect".to_string(), Value::from("unverified"));
                        d.insert(
                            "error".to_string(),
                            Value::from(
                                "background_unavailable: element has no ValuePattern under the Win32 backend (type needs the UIA backend). Nothing was written.",
                            ),
                        );
                        d.insert("ms".to_string(), Value::from(elapsed_ms(&t0)));
                        return Ok(Some(d));
                    }
                    if dry_run {
                        d.insert("via".to_string(), Value::from("none"));
                        d.insert("delivered".to_string(), Value::from("uia"));
                        d.insert("effect".to_string(), Value::from("unverified"));
                        match crate::uia::uia_set_value_precheck(tgt, &path, &text, Some(&expected))
                        {
                            Ok(()) => {
                                d.insert("ok".to_string(), Value::from(true));
                            }
                            Err(e) => {
                                d.insert("ok".to_string(), Value::from(false));
                                insert_set_value_error(&mut d, &e);
                            }
                        }
                        d.insert("ms".to_string(), Value::from(elapsed_ms(&t0)));
                        return Ok(Some(d));
                    }
                    let before = action_state(tgt, &path);
                    let already_present = crate::uia::uia_value(tgt, &path)
                        .map(|v| v == text)
                        .unwrap_or(false)
                        || crate::uia::uia_range_value(tgt, &path)
                            .map(|v| {
                                text.trim()
                                    .parse::<f64>()
                                    .map(|t| (v - t).abs() <= 1e-9)
                                    .unwrap_or(false)
                            })
                            .unwrap_or(false);
                    let (ok_v, via, verr) =
                        crate::uia::uia_set_value_expected(tgt, &path, &text, Some(expected));
                    d.insert("ok".to_string(), Value::from(ok_v));
                    d.insert(
                        "via".to_string(),
                        Value::from(if via.is_empty() {
                            "uia-set-value".to_string()
                        } else {
                            via
                        }),
                    );
                    d.insert("delivered".to_string(), Value::from("uia"));
                    let effect = if ok_v && already_present {
                        "verified"
                    } else if ok_v {
                        effect_after(tgt, &path, before.clone())
                    } else {
                        "unverified"
                    };
                    d.insert("effect".to_string(), Value::from(effect));
                    if effect == "unchanged" && !already_present {
                        let b = before.unwrap_or_default();
                        mark_unchanged(&mut d, &b);
                    }
                    if let Some(e) = verr {
                        if !ok_v {
                            insert_set_value_error(&mut d, &e);
                        }
                    }
                    d.insert("ms".to_string(), Value::from(elapsed_ms(&t0)));
                    return Ok(Some(d));
                }
            }
            if typ == "type" {
                let text = match ad.get("text") {
                    None => String::new(),
                    Some(v) => py_str(v),
                };
                if let Err(e) = check_clip_len(text.chars().count()) {
                    let mut m = base_entry(i, &typ_v, false, elapsed_ms(&t0));
                    m.insert("error".to_string(), Value::from(e));
                    return Ok(Some(m));
                }
                let Some(lock) = target_lock.as_ref() else {
                    let e = crate::gate::GateError {
                        code: crate::gate::TARGET_REQUIRED,
                        message: "type needs an explicit target window; this server never \
                                  falls back to the foreground window. Nothing was sent."
                            .to_string(),
                    };
                    let mut d = base_entry(i, &typ_v, false, elapsed_ms(&t0));
                    d.insert("code".to_string(), Value::from(e.code));
                    d.insert("error".to_string(), Value::from(e.text()));
                    return Ok(Some(d));
                };
                let tgt = lock.hwnd;
                if let Some(msg) = uipi_refusal(tgt) {
                    let mut d = base_entry(i, &typ_v, false, elapsed_ms(&t0));
                    d.insert("error".to_string(), Value::from(msg));
                    d.insert("blocked_by_uipi".to_string(), Value::from(true));
                    return Ok(Some(d));
                }
                let verify = verify_arg(ad, false)?;
                let sendinput = keyboard_sendinput_opted;
                if dry_run {
                    let mut d = base_entry(i, &typ_v, true, elapsed_ms(&t0));
                    d.insert("dry_run".to_string(), Value::from(true));
                    d.insert("delivered".to_string(), Value::from("posted"));
                    d.insert(
                        "delivery".to_string(),
                        Value::from(if sendinput { "sendinput" } else { "posted" }),
                    );
                    d.insert("effect".to_string(), Value::from("unverified"));
                    d.insert("posted".to_string(), Value::from(0));
                    return Ok(Some(d));
                }
                let before = match before_verify(i, &typ_v, tgt, verify, &t0) {
                    Ok(b) => b,
                    Err(m) => return Ok(Some(m)),
                };
                if sendinput {
                    let reacquired = match ensure_keyboard_foreground(tgt, args.allow_foreground) {
                        Ok(v) => v,
                        Err(e) => {
                            let mut d = base_entry(i, &typ_v, false, elapsed_ms(&t0));
                            let code = if e.starts_with(crate::gate::NO_FOREGROUND_POLICY) {
                                crate::gate::NO_FOREGROUND_POLICY
                            } else {
                                TARGET_NOT_FOREGROUND
                            };
                            d.insert("code".to_string(), Value::from(code));
                            d.insert("error".to_string(), Value::from(e));
                            d.insert("delivery".to_string(), Value::from("none"));
                            return Ok(Some(d));
                        }
                    };
                    if crate::cancel::cancelled() {
                        let mut d = base_entry(i, &typ_v, false, elapsed_ms(&t0));
                        d.insert("delivered".to_string(), Value::from("sendinput"));
                        d.insert("effect".to_string(), Value::from("unverified"));
                        d.insert("error".to_string(), Value::from("cancelled"));
                        d.insert("posted".to_string(), Value::from(0));
                        return Ok(Some(d));
                    }
                    let mut events = Vec::with_capacity(text.chars().count() * 2);
                    for unit in utf16_units(&text) {
                        events.push(keyboard_input(0, unit, KEYEVENTF_UNICODE));
                        events.push(keyboard_input(0, unit, KEYEVENTF_UNICODE | KEYEVENTF_KEYUP));
                    }
                    let sent = events.len() as i64;
                    let mut d = base_entry(i, &typ_v, true, elapsed_ms(&t0));
                    d.insert("delivered".to_string(), Value::from("sendinput"));
                    d.insert("delivery".to_string(), Value::from("sendinput"));
                    d.insert("via".to_string(), Value::from("sendinput"));
                    d.insert("effect".to_string(), Value::from("unverified"));
                    d.insert("posted".to_string(), Value::from(0));
                    d.insert("focus_reacquired".to_string(), Value::from(reacquired));
                    if let Err(e) = st.send_keyboard(&events, tgt) {
                        d.insert("ok".to_string(), Value::from(false));
                        d.insert("error".to_string(), Value::from(e.clone()));
                        if e.starts_with(TARGET_NOT_FOREGROUND) {
                            // Nothing was injected: never claim sendinput
                            // delivery for a refusal.
                            d.insert("delivered".to_string(), Value::from("none"));
                            d.insert("delivery".to_string(), Value::from("none"));
                            d.insert("via".to_string(), Value::from("none"));
                            d.insert("code".to_string(), Value::from(TARGET_NOT_FOREGROUND));
                            d.insert("events_sent".to_string(), Value::from(0));
                        }
                        return Ok(Some(d));
                    }
                    d.insert("events_sent".to_string(), Value::from(sent));
                    if let Some(before) = &before {
                        apply_pixel_verify(&mut d, tgt, before);
                    }
                    d.insert("ms".to_string(), Value::from(elapsed_ms(&t0)));
                    return Ok(Some(d));
                }
                let dest = bg_text_target(tgt);
                let mut posted = 0i64;
                let mut failed = false;
                for unit in utf16_units(&text) {
                    if crate::cancel::cancelled() {
                        let mut d = base_entry(i, &typ_v, false, elapsed_ms(&t0));
                        d.insert("delivered".to_string(), Value::from("posted"));
                        d.insert("effect".to_string(), Value::from("unverified"));
                        d.insert("error".to_string(), Value::from("cancelled"));
                        d.insert("posted".to_string(), Value::from(posted));
                        return Ok(Some(d));
                    }
                    if !bg_post(dest, 0x0102, unit as u64, 1) {
                        failed = true;
                        break;
                    }
                    posted += 1;
                }
                let mut d = base_entry(i, &typ_v, !failed, elapsed_ms(&t0));
                d.insert("delivered".to_string(), Value::from("posted"));
                d.insert("delivery".to_string(), Value::from("posted"));
                d.insert("effect".to_string(), Value::from("unverified"));
                d.insert("posted".to_string(), Value::from(posted));
                if failed {
                    d.insert(
                        "error".to_string(),
                        Value::from("PostMessage failed: the target did not accept the text"),
                    );
                }
                if !failed {
                    if let Some(before) = &before {
                        apply_pixel_verify(&mut d, tgt, before);
                    }
                }
                d.insert("ms".to_string(), Value::from(elapsed_ms(&t0)));
                return Ok(Some(d));
            }
            if typ == "key" {
                let name = ad.get("name").map(py_str).unwrap_or_default();
                let code = match vk_of(&name) {
                    Ok(c) => c,
                    Err(_) => return Ok(Some(key_name_refusal(i, &typ_v, "name", &name, &t0))),
                };
                let hold_ms = opt_py_int(ad, "hold_ms", 80)?;
                let repeat = opt_py_int(ad, "repeat", 1)?;
                let gap_ms = opt_py_int(ad, "gap_ms", 0)?;
                if !(0..=60000).contains(&hold_ms) {
                    return Err(format!("hold_ms out of range 0..60000 (got {hold_ms})"));
                }
                if !(1..=100).contains(&repeat) {
                    return Err(format!("key repeat out of range 1..100 (got {repeat})"));
                }
                if !(0..=60000).contains(&gap_ms) {
                    return Err(format!("gap_ms out of range 0..60000 (got {gap_ms})"));
                }
                let verify = verify_arg(ad, true)?;
                let Some(lock) = target_lock.as_ref() else {
                    let e = crate::gate::GateError {
                        code: crate::gate::TARGET_REQUIRED,
                        message: "key needs an explicit target window; this server never \
                                  falls back to the foreground window. Nothing was sent."
                            .to_string(),
                    };
                    let mut d = base_entry(i, &typ_v, false, elapsed_ms(&t0));
                    d.insert("code".to_string(), Value::from(e.code));
                    d.insert("error".to_string(), Value::from(e.text()));
                    return Ok(Some(d));
                };
                let tgt = lock.hwnd;
                if let Some(msg) = uipi_refusal(tgt) {
                    let mut d = base_entry(i, &typ_v, false, elapsed_ms(&t0));
                    d.insert("error".to_string(), Value::from(msg));
                    d.insert("blocked_by_uipi".to_string(), Value::from(true));
                    return Ok(Some(d));
                }
                if dry_run {
                    let mut d = base_entry(i, &typ_v, true, elapsed_ms(&t0));
                    d.insert("dry_run".to_string(), Value::from(true));
                    d.insert("delivered".to_string(), Value::from("posted"));
                    d.insert(
                        "delivery".to_string(),
                        Value::from(if keyboard_sendinput_opted {
                            "sendinput"
                        } else {
                            "posted"
                        }),
                    );
                    d.insert("effect".to_string(), Value::from("unverified"));
                    d.insert("posted".to_string(), Value::from(0));
                    return Ok(Some(d));
                }
                let before = match before_verify(i, &typ_v, tgt, verify, &t0) {
                    Ok(b) => b,
                    Err(m) => return Ok(Some(m)),
                };
                if keyboard_sendinput_opted {
                    let reacquired = match ensure_keyboard_foreground(tgt, args.allow_foreground) {
                        Ok(v) => v,
                        Err(e) => {
                            let mut d = base_entry(i, &typ_v, false, elapsed_ms(&t0));
                            let code = if e.starts_with(crate::gate::NO_FOREGROUND_POLICY) {
                                crate::gate::NO_FOREGROUND_POLICY
                            } else {
                                TARGET_NOT_FOREGROUND
                            };
                            d.insert("code".to_string(), Value::from(code));
                            d.insert("error".to_string(), Value::from(e));
                            d.insert("delivery".to_string(), Value::from("none"));
                            return Ok(Some(d));
                        }
                    };
                    if crate::cancel::cancelled() {
                        let mut d = base_entry(i, &typ_v, false, elapsed_ms(&t0));
                        d.insert("delivered".to_string(), Value::from("sendinput"));
                        d.insert("effect".to_string(), Value::from("unverified"));
                        d.insert("error".to_string(), Value::from("cancelled"));
                        d.insert("posted".to_string(), Value::from(0));
                        return Ok(Some(d));
                    }
                    let mut events = Vec::new();
                    for _ in 0..repeat {
                        match code {
                            KeyCode::Vk(vk, shift) => {
                                if shift {
                                    events.push(keyboard_input(VK_SHIFT, 0, 0));
                                }
                                let scan =
                                    unsafe { MapVirtualKeyW(vk as u32, MAPVK_VK_TO_VSC) as u16 };
                                events.push(keyboard_input(vk, scan, 0));
                                events.push(keyboard_input(vk, scan, KEYEVENTF_KEYUP));
                                if shift {
                                    events.push(keyboard_input(VK_SHIFT, 0, KEYEVENTF_KEYUP));
                                }
                            }
                            KeyCode::Uni(ch) => {
                                for unit in utf16_units(&ch.to_string()) {
                                    events.push(keyboard_input(0, unit, KEYEVENTF_UNICODE));
                                    events.push(keyboard_input(
                                        0,
                                        unit,
                                        KEYEVENTF_UNICODE | KEYEVENTF_KEYUP,
                                    ));
                                }
                            }
                        }
                    }
                    let sent = events.len() as i64;
                    let mut d = base_entry(i, &typ_v, true, elapsed_ms(&t0));
                    d.insert("delivered".to_string(), Value::from("sendinput"));
                    d.insert("delivery".to_string(), Value::from("sendinput"));
                    d.insert("via".to_string(), Value::from("sendinput"));
                    d.insert("effect".to_string(), Value::from("unverified"));
                    d.insert("posted".to_string(), Value::from(0));
                    d.insert("focus_reacquired".to_string(), Value::from(reacquired));
                    if let Err(e) = st.send_keyboard(&events, tgt) {
                        d.insert("ok".to_string(), Value::from(false));
                        d.insert("error".to_string(), Value::from(e.clone()));
                        if e.starts_with(TARGET_NOT_FOREGROUND) {
                            // Nothing was injected: never claim sendinput
                            // delivery for a refusal.
                            d.insert("delivered".to_string(), Value::from("none"));
                            d.insert("delivery".to_string(), Value::from("none"));
                            d.insert("via".to_string(), Value::from("none"));
                            d.insert("code".to_string(), Value::from(TARGET_NOT_FOREGROUND));
                            d.insert("events_sent".to_string(), Value::from(0));
                        }
                        return Ok(Some(d));
                    }
                    d.insert("events_sent".to_string(), Value::from(sent));
                    if let Some(before) = &before {
                        apply_pixel_verify(&mut d, tgt, before);
                    }
                    d.insert("ms".to_string(), Value::from(elapsed_ms(&t0)));
                    return Ok(Some(d));
                }
                let downs = posted_key_downs(&code);
                let ups = posted_key_ups(&code);
                let mut posted = 0i64;
                let mut failed = false;
                for r in 0..repeat {
                    for (msg, w, l) in &downs {
                        if !bg_post(tgt, *msg, *w, *l) {
                            failed = true;
                            break;
                        }
                        posted += 1;
                    }
                    if failed {
                        break;
                    }
                    if hold_ms > 0 {
                        match bounded_pause(&t_all, budget, hold_ms as u64) {
                            Some(h) => {
                                if sleep_cancellable(h) || crate::cancel::cancelled() {
                                    for (msg, w, l) in &ups {
                                        if bg_post(tgt, *msg, *w, *l) {
                                            posted += 1;
                                        }
                                    }
                                    let mut d = base_entry(i, &typ_v, false, elapsed_ms(&t0));
                                    d.insert("delivered".to_string(), Value::from("posted"));
                                    d.insert("effect".to_string(), Value::from("unverified"));
                                    d.insert("error".to_string(), Value::from("cancelled"));
                                    d.insert("posted".to_string(), Value::from(posted));
                                    return Ok(Some(d));
                                }
                            }
                            None => {
                                // The budget-stop entry does not carry `posted`;
                                // the release posts still fire.
                                for (msg, w, l) in &ups {
                                    bg_post(tgt, *msg, *w, *l);
                                }
                                return Ok(Some(budget_stop(i, &typ_v, &t0, budget, "a held key")));
                            }
                        }
                    }
                    for (msg, w, l) in &ups {
                        if !bg_post(tgt, *msg, *w, *l) {
                            failed = true;
                            break;
                        }
                        posted += 1;
                    }
                    if failed {
                        break;
                    }
                    if r + 1 < repeat && gap_ms > 0 && !dry_run {
                        match bounded_pause(&t_all, budget, gap_ms as u64) {
                            Some(g) => {
                                if sleep_cancellable(g) || crate::cancel::cancelled() {
                                    let mut d = base_entry(i, &typ_v, false, elapsed_ms(&t0));
                                    d.insert("delivered".to_string(), Value::from("posted"));
                                    d.insert("effect".to_string(), Value::from("unverified"));
                                    d.insert("error".to_string(), Value::from("cancelled"));
                                    d.insert("posted".to_string(), Value::from(posted));
                                    return Ok(Some(d));
                                }
                            }
                            None => {
                                return Ok(Some(budget_stop(
                                    i,
                                    &typ_v,
                                    &t0,
                                    budget,
                                    "a key repeat gap",
                                )));
                            }
                        }
                    }
                }
                let mut d = base_entry(i, &typ_v, !failed, elapsed_ms(&t0));
                d.insert("delivered".to_string(), Value::from("posted"));
                d.insert("delivery".to_string(), Value::from("posted"));
                d.insert("posted".to_string(), Value::from(posted));
                if failed {
                    d.insert("effect".to_string(), Value::from("unverified"));
                    d.insert(
                        "error".to_string(),
                        Value::from("PostMessage failed: the target did not accept the key"),
                    );
                    return Ok(Some(d));
                }
                if !verify {
                    d.insert("effect".to_string(), Value::from("unverified"));
                    return Ok(Some(d));
                }
                let before = before.expect("verify:true captured before");
                apply_pixel_verify(&mut d, tgt, &before);
                return Ok(Some(d));
            }
            if typ == "hotkey" {
                let keys: Vec<String> = match ad.get("keys") {
                    None => vec![],
                    Some(Value::Array(arr)) => arr.iter().map(py_str).collect(),
                    Some(Value::String(s)) => s.chars().map(|c| c.to_string()).collect(),
                    Some(v) => {
                        return Err(format!("'{}' object is not iterable", py_type_name(v)));
                    }
                };
                if keys.is_empty() {
                    return Err("hotkey needs non-empty keys".to_string());
                }
                let mut codes = Vec::with_capacity(keys.len());
                for k in &keys {
                    match vk_of(k) {
                        Ok(c) => codes.push(c),
                        Err(_) => return Ok(Some(key_name_refusal(i, &typ_v, "keys[]", k, &t0))),
                    }
                }
                let hold_ms = opt_py_int(ad, "hold_ms", 80)?;
                if !(0..=60000).contains(&hold_ms) {
                    return Err(format!("hold_ms out of range 0..60000 (got {hold_ms})"));
                }
                let verify = verify_arg(ad, true)?;
                let Some(lock) = target_lock.as_ref() else {
                    let e = crate::gate::GateError {
                        code: crate::gate::TARGET_REQUIRED,
                        message: "hotkey needs an explicit target window; this server never \
                                  falls back to the foreground window. Nothing was sent."
                            .to_string(),
                    };
                    let mut d = base_entry(i, &typ_v, false, elapsed_ms(&t0));
                    d.insert("code".to_string(), Value::from(e.code));
                    d.insert("error".to_string(), Value::from(e.text()));
                    return Ok(Some(d));
                };
                let tgt = lock.hwnd;
                if let Some(msg) = uipi_refusal(tgt) {
                    let mut d = base_entry(i, &typ_v, false, elapsed_ms(&t0));
                    d.insert("error".to_string(), Value::from(msg));
                    d.insert("blocked_by_uipi".to_string(), Value::from(true));
                    return Ok(Some(d));
                }
                if dry_run {
                    let mut d = base_entry(i, &typ_v, true, elapsed_ms(&t0));
                    d.insert("dry_run".to_string(), Value::from(true));
                    d.insert("delivered".to_string(), Value::from("posted"));
                    d.insert(
                        "delivery".to_string(),
                        Value::from(if keyboard_sendinput_opted {
                            "sendinput"
                        } else {
                            "posted"
                        }),
                    );
                    d.insert("effect".to_string(), Value::from("unverified"));
                    d.insert("posted".to_string(), Value::from(0));
                    return Ok(Some(d));
                }
                let before = match before_verify(i, &typ_v, tgt, verify, &t0) {
                    Ok(b) => b,
                    Err(m) => return Ok(Some(m)),
                };
                if keyboard_sendinput_opted {
                    let reacquired = match ensure_keyboard_foreground(tgt, args.allow_foreground) {
                        Ok(v) => v,
                        Err(e) => {
                            let mut d = base_entry(i, &typ_v, false, elapsed_ms(&t0));
                            let code = if e.starts_with(crate::gate::NO_FOREGROUND_POLICY) {
                                crate::gate::NO_FOREGROUND_POLICY
                            } else {
                                TARGET_NOT_FOREGROUND
                            };
                            d.insert("code".to_string(), Value::from(code));
                            d.insert("error".to_string(), Value::from(e));
                            d.insert("delivery".to_string(), Value::from("none"));
                            return Ok(Some(d));
                        }
                    };
                    if crate::cancel::cancelled() {
                        let mut d = base_entry(i, &typ_v, false, elapsed_ms(&t0));
                        d.insert("delivered".to_string(), Value::from("sendinput"));
                        d.insert("effect".to_string(), Value::from("unverified"));
                        d.insert("error".to_string(), Value::from("cancelled"));
                        d.insert("posted".to_string(), Value::from(0));
                        return Ok(Some(d));
                    }
                    let mut events = Vec::new();
                    for code in &codes {
                        match code {
                            KeyCode::Vk(vk, shift) => {
                                if *shift {
                                    events.push(keyboard_input(VK_SHIFT, 0, 0));
                                }
                                let scan =
                                    unsafe { MapVirtualKeyW(*vk as u32, MAPVK_VK_TO_VSC) as u16 };
                                events.push(keyboard_input(*vk, scan, 0));
                                if *shift {
                                    events.push(keyboard_input(VK_SHIFT, 0, KEYEVENTF_KEYUP));
                                }
                            }
                            KeyCode::Uni(ch) => {
                                for unit in utf16_units(&ch.to_string()) {
                                    events.push(keyboard_input(0, unit, KEYEVENTF_UNICODE));
                                }
                            }
                        }
                    }
                    for code in codes.iter().rev() {
                        match code {
                            KeyCode::Vk(vk, shift) => {
                                let scan =
                                    unsafe { MapVirtualKeyW(*vk as u32, MAPVK_VK_TO_VSC) as u16 };
                                events.push(keyboard_input(*vk, scan, KEYEVENTF_KEYUP));
                                if *shift {
                                    events.push(keyboard_input(VK_SHIFT, 0, KEYEVENTF_KEYUP));
                                }
                            }
                            KeyCode::Uni(ch) => {
                                for unit in utf16_units(&ch.to_string()) {
                                    events.push(keyboard_input(
                                        0,
                                        unit,
                                        KEYEVENTF_UNICODE | KEYEVENTF_KEYUP,
                                    ));
                                }
                            }
                        }
                    }
                    let sent = events.len() as i64;
                    let mut d = base_entry(i, &typ_v, true, elapsed_ms(&t0));
                    d.insert("delivered".to_string(), Value::from("sendinput"));
                    d.insert("delivery".to_string(), Value::from("sendinput"));
                    d.insert("via".to_string(), Value::from("sendinput"));
                    d.insert("effect".to_string(), Value::from("unverified"));
                    d.insert("posted".to_string(), Value::from(0));
                    d.insert("focus_reacquired".to_string(), Value::from(reacquired));
                    if let Err(e) = st.send_keyboard(&events, tgt) {
                        d.insert("ok".to_string(), Value::from(false));
                        d.insert("error".to_string(), Value::from(e.clone()));
                        if e.starts_with(TARGET_NOT_FOREGROUND) {
                            // Nothing was injected: never claim sendinput
                            // delivery for a refusal.
                            d.insert("delivered".to_string(), Value::from("none"));
                            d.insert("delivery".to_string(), Value::from("none"));
                            d.insert("via".to_string(), Value::from("none"));
                            d.insert("code".to_string(), Value::from(TARGET_NOT_FOREGROUND));
                            d.insert("events_sent".to_string(), Value::from(0));
                        }
                        return Ok(Some(d));
                    }
                    d.insert("events_sent".to_string(), Value::from(sent));
                    if let Some(before) = &before {
                        apply_pixel_verify(&mut d, tgt, before);
                    }
                    d.insert("ms".to_string(), Value::from(elapsed_ms(&t0)));
                    return Ok(Some(d));
                }
                let downs: Vec<(u32, u64, LPARAM)> =
                    codes.iter().flat_map(posted_key_downs).collect();
                let ups: Vec<(u32, u64, LPARAM)> =
                    codes.iter().rev().flat_map(posted_key_ups).collect();
                let mut posted = 0i64;
                let mut failed = false;
                for (msg, w, l) in &downs {
                    if !bg_post(tgt, *msg, *w, *l) {
                        failed = true;
                        break;
                    }
                    posted += 1;
                }
                if !failed && hold_ms > 0 {
                    match bounded_pause(&t_all, budget, hold_ms as u64) {
                        Some(h) => {
                            if sleep_cancellable(h) || crate::cancel::cancelled() {
                                for (msg, w, l) in &ups {
                                    if bg_post(tgt, *msg, *w, *l) {
                                        posted += 1;
                                    }
                                }
                                let mut d = base_entry(i, &typ_v, false, elapsed_ms(&t0));
                                d.insert("delivered".to_string(), Value::from("posted"));
                                d.insert("effect".to_string(), Value::from("unverified"));
                                d.insert("error".to_string(), Value::from("cancelled"));
                                d.insert("posted".to_string(), Value::from(posted));
                                return Ok(Some(d));
                            }
                        }
                        None => {
                            // The budget-stop entry does not carry `posted`;
                            // the release posts still fire.
                            for (msg, w, l) in &ups {
                                bg_post(tgt, *msg, *w, *l);
                            }
                            return Ok(Some(budget_stop(i, &typ_v, &t0, budget, "a held hotkey")));
                        }
                    }
                }
                if !failed {
                    for (msg, w, l) in &ups {
                        if !bg_post(tgt, *msg, *w, *l) {
                            failed = true;
                            break;
                        }
                        posted += 1;
                    }
                }
                let mut d = base_entry(i, &typ_v, !failed, elapsed_ms(&t0));
                d.insert("delivered".to_string(), Value::from("posted"));
                d.insert("delivery".to_string(), Value::from("posted"));
                d.insert("posted".to_string(), Value::from(posted));
                if failed {
                    d.insert("effect".to_string(), Value::from("unverified"));
                    d.insert(
                        "error".to_string(),
                        Value::from("PostMessage failed: the target did not accept the hotkey"),
                    );
                    return Ok(Some(d));
                }
                if !verify {
                    d.insert("effect".to_string(), Value::from("unverified"));
                    return Ok(Some(d));
                }
                let before = before.expect("verify:true captured before");
                apply_pixel_verify(&mut d, tgt, &before);
                return Ok(Some(d));
            }
            if typ == "paste" {
                let text_opt: Option<String> = match ad.get("text") {
                    None | Some(Value::Null) => None,
                    Some(v) => Some(py_str(v)),
                };
                if text_opt.is_some() && !args.allow_clipboard {
                    let e = crate::gate::no_clipboard_policy("paste");
                    let mut m = base_entry(i, &typ_v, false, elapsed_ms(&t0));
                    m.insert("code".to_string(), Value::from(e.code));
                    m.insert("error".to_string(), Value::from(e.text()));
                    if dry_run {
                        m.insert("dry_run".to_string(), Value::from(true));
                    }
                    return Ok(Some(m));
                }
                let Some(lock) = target_lock.as_ref() else {
                    let e = crate::gate::GateError {
                        code: crate::gate::TARGET_REQUIRED,
                        message: "paste needs an explicit target window; this server never falls back to the foreground window. Nothing was sent.".to_string(),
                    };
                    let mut d = base_entry(i, &typ_v, false, elapsed_ms(&t0));
                    d.insert("code".to_string(), Value::from(e.code));
                    d.insert("error".to_string(), Value::from(e.text()));
                    return Ok(Some(d));
                };
                let tgt = lock.hwnd;
                if let Some(msg) = uipi_refusal(tgt) {
                    let mut d = base_entry(i, &typ_v, false, elapsed_ms(&t0));
                    d.insert("error".to_string(), Value::from(msg));
                    d.insert("blocked_by_uipi".to_string(), Value::from(true));
                    return Ok(Some(d));
                }
                let mut dest = bg_text_target(tgt);
                let mut element_pub: Option<Value> = None;
                if has_element {
                    let (_, ferr) = st.flush();
                    if let Some(fe) = ferr {
                        fail_since_flush(&mut st.results, &mut st.marked, &fe, st.flush_uipi);
                    } else {
                        st.marked.clear();
                    }
                    let sel = py_str(ad.get("element").unwrap_or(&Value::Null));
                    let (_, (entry, merr, mcands)) =
                        resolve_model_entry(tgt, resolve_depth, ad.get("element"), ad.get("index"));
                    if let Some(me) = merr {
                        let mut d = base_entry(i, &typ_v, false, elapsed_ms(&t0));
                        d.insert("error".to_string(), Value::from(me));
                        d.insert(
                            "resolution".to_string(),
                            Value::from(resolution_label(&mcands)),
                        );
                        if let Some(c) = mcands {
                            d.insert(
                                "candidates".to_string(),
                                Value::from(c.into_iter().map(Value::Object).collect::<Vec<_>>()),
                            );
                        }
                        d.insert("via".to_string(), Value::from("none"));
                        d.insert("ms".to_string(), Value::from(elapsed_ms(&t0)));
                        return Ok(Some(d));
                    }
                    let entry = entry.unwrap();
                    if let Some(se) = check_expect_fp(ad, &entry, &sel, !private_desktop) {
                        let mut d = base_entry(i, &typ_v, false, elapsed_ms(&t0));
                        d.insert("code".to_string(), Value::from(se.code));
                        d.insert("error".to_string(), Value::from(se.text));
                        d.insert("resolution".to_string(), Value::from(se.resolution));
                        d.insert("via".to_string(), Value::from("none"));
                        d.insert("ms".to_string(), Value::from(elapsed_ms(&t0)));
                        return Ok(Some(d));
                    }
                    element_pub = Some(Value::Object(element_pub_full(&entry)));
                    if let Some(h) = entry
                        .get("hwnd")
                        .and_then(|v| v.as_i64())
                        .filter(|h| *h != 0 && *h != tgt)
                    {
                        dest = h;
                    }
                }
                if dry_run {
                    let mut d = base_entry(i, &typ_v, true, elapsed_ms(&t0));
                    d.insert("dry_run".to_string(), Value::from(true));
                    d.insert("delivered".to_string(), Value::from("posted"));
                    d.insert("delivery".to_string(), Value::from("posted"));
                    d.insert("via".to_string(), Value::from("clipboard-ctrl-v"));
                    d.insert("effect".to_string(), Value::from("unverified"));
                    d.insert("posted".to_string(), Value::from(0));
                    if let Some(text) = &text_opt {
                        d.insert(
                            "text_chars".to_string(),
                            Value::from(text.chars().count() as i64),
                        );
                    }
                    if let Some(ep) = element_pub {
                        d.insert("element".to_string(), ep);
                        d.insert("resolution".to_string(), Value::from("found"));
                    }
                    return Ok(Some(d));
                }
                let mut bytes_opt: Option<usize> = None;
                if let Some(text) = &text_opt {
                    if let Err(e) = check_clip_len(text.chars().count()) {
                        let mut m = base_entry(i, &typ_v, false, elapsed_ms(&t0));
                        m.insert("code".to_string(), Value::from("too_large"));
                        m.insert("error".to_string(), Value::from(format!("too_large: {e}")));
                        return Ok(Some(m));
                    }
                    if let Err(e) = clip.before_write() {
                        let (code, text) = e.wire();
                        let mut m = base_entry(i, &typ_v, false, elapsed_ms(&t0));
                        m.insert("code".to_string(), Value::from(code));
                        m.insert("error".to_string(), Value::from(text));
                        return Ok(Some(m));
                    }
                    match clipboard_set_text(text) {
                        Ok((bytes, _attempts)) => {
                            clip.wrote(bytes);
                            bytes_opt = Some(bytes);
                        }
                        Err(e) => {
                            let mut m = base_entry(i, &typ_v, false, elapsed_ms(&t0));
                            m.insert("code".to_string(), Value::from("clipboard_unavailable"));
                            m.insert("error".to_string(), Value::from(e.text()));
                            return Ok(Some(m));
                        }
                    }
                }
                let ctrl_down = posted_key_downs(&KeyCode::Vk(0x11, false));
                let v_down = posted_key_downs(&KeyCode::Vk(0x56, false));
                let v_up = posted_key_ups(&KeyCode::Vk(0x56, false));
                let ctrl_up = posted_key_ups(&KeyCode::Vk(0x11, false));
                let mut posted = 0i64;
                let mut failed = false;
                for (msg, w, l) in ctrl_down
                    .iter()
                    .chain(v_down.iter())
                    .chain(v_up.iter())
                    .chain(ctrl_up.iter())
                {
                    if !bg_post(dest, *msg, *w, *l) {
                        failed = true;
                        break;
                    }
                    posted += 1;
                }
                let mut d = base_entry(i, &typ_v, !failed, elapsed_ms(&t0));
                d.insert("delivered".to_string(), Value::from("posted"));
                d.insert("delivery".to_string(), Value::from("posted"));
                d.insert("via".to_string(), Value::from("clipboard-ctrl-v"));
                d.insert("effect".to_string(), Value::from("unverified"));
                d.insert("posted".to_string(), Value::from(posted));
                if let Some(text) = &text_opt {
                    d.insert(
                        "text_chars".to_string(),
                        Value::from(text.chars().count() as i64),
                    );
                }
                if let Some(bytes) = bytes_opt {
                    d.insert("bytes".to_string(), Value::from(bytes as i64));
                }
                if let Some(ep) = element_pub {
                    d.insert("element".to_string(), ep);
                    d.insert("resolution".to_string(), Value::from("found"));
                }
                if failed {
                    d.insert(
                        "error".to_string(),
                        Value::from("PostMessage failed: the target did not accept the paste"),
                    );
                }
                return Ok(Some(d));
            }
            if typ == "clipboard_set" {
                // The gate refuses unflagged writes before this branch, so
                // no clipboard API is reached without the opt-in. Keep the
                // check here as defence in depth.
                if !args.allow_clipboard {
                    let e = crate::gate::no_clipboard_policy("clipboard_set");
                    let mut m = base_entry(i, &typ_v, false, elapsed_ms(&t0));
                    m.insert("code".to_string(), Value::from(e.code));
                    m.insert("error".to_string(), Value::from(e.text()));
                    if dry_run {
                        m.insert("dry_run".to_string(), Value::from(true));
                    }
                    return Ok(Some(m));
                }
                let text = match ad.get("text").and_then(|v| v.as_str()) {
                    Some(s) => s,
                    None => {
                        let mut m = base_entry(i, &typ_v, false, elapsed_ms(&t0));
                        m.insert(
                            "error".to_string(),
                            Value::from("clipboard_set needs a text string"),
                        );
                        return Ok(Some(m));
                    }
                };
                let n_chars = text.chars().count();
                if let Err(e) = check_clip_len(n_chars) {
                    let mut m = base_entry(i, &typ_v, false, elapsed_ms(&t0));
                    m.insert("code".to_string(), Value::from("too_large"));
                    m.insert("error".to_string(), Value::from(format!("too_large: {e}")));
                    return Ok(Some(m));
                }
                if dry_run {
                    let mut m = base_entry(i, &typ_v, true, elapsed_ms(&t0));
                    m.insert("dry_run".to_string(), Value::from(true));
                    m.insert("delivered".to_string(), Value::from("none"));
                    m.insert("effect".to_string(), Value::from("unverified"));
                    m.insert("text_chars".to_string(), Value::from(n_chars as i64));
                    return Ok(Some(m));
                }
                // Snapshot before touching the owner's clipboard; a failed
                // snapshot refuses the write instead of losing content.
                if let Err(e) = clip.before_write() {
                    let (code, text) = e.wire();
                    let mut m = base_entry(i, &typ_v, false, elapsed_ms(&t0));
                    m.insert("code".to_string(), Value::from(code));
                    m.insert("error".to_string(), Value::from(text));
                    return Ok(Some(m));
                }
                match clipboard_set_text(text) {
                    Ok((bytes, attempts)) => {
                        clip.wrote(bytes);
                        let mut m = base_entry(i, &typ_v, true, elapsed_ms(&t0));
                        m.insert("delivered".to_string(), Value::from("none"));
                        m.insert("effect".to_string(), Value::from("unverified"));
                        m.insert("bytes".to_string(), Value::from(bytes as i64));
                        m.insert("attempts".to_string(), Value::from(attempts as i64));
                        return Ok(Some(m));
                    }
                    Err(e) => {
                        let mut m = base_entry(i, &typ_v, false, elapsed_ms(&t0));
                        m.insert("code".to_string(), Value::from("clipboard_unavailable"));
                        m.insert("error".to_string(), Value::from(e.text()));
                        return Ok(Some(m));
                    }
                }
            }
            if typ == "clipboard_get" {
                let (_, ferr) = st.flush();
                if let Some(fe) = ferr {
                    fail_since_flush(&mut st.results, &mut st.marked, &fe, st.flush_uipi);
                } else {
                    st.marked.clear();
                }
                if dry_run {
                    // No OpenClipboard/GetClipboardData on a dry run: report
                    // the resolved action without reading the owner's data.
                    let mut m = base_entry(i, &typ_v, true, elapsed_ms(&t0));
                    m.insert("dry_run".to_string(), Value::from(true));
                    return Ok(Some(m));
                }
                match clipboard_get() {
                    Ok((txt, chars, truncated, attempts)) => {
                        let mut m = base_entry(i, &typ_v, true, elapsed_ms(&t0));
                        m.insert("text".to_string(), Value::from(txt));
                        m.insert("chars".to_string(), Value::from(chars as i64));
                        m.insert("truncated".to_string(), Value::from(truncated));
                        m.insert("attempts".to_string(), Value::from(attempts as i64));
                        if dry_run {
                            m.insert("dry_run".to_string(), Value::from(true));
                        }
                        return Ok(Some(m));
                    }
                    Err(e) => {
                        let (code, text) = e.wire();
                        let mut m = base_entry(i, &typ_v, false, elapsed_ms(&t0));
                        m.insert("code".to_string(), Value::from(code));
                        m.insert("error".to_string(), Value::from(text));
                        return Ok(Some(m));
                    }
                }
            }
            if typ == "clipboard_set_image" {
                if !args.allow_clipboard {
                    let e = crate::gate::no_clipboard_policy("clipboard_set_image");
                    let mut m = base_entry(i, &typ_v, false, elapsed_ms(&t0));
                    m.insert("code".to_string(), Value::from(e.code));
                    m.insert("error".to_string(), Value::from(e.text()));
                    if dry_run {
                        m.insert("dry_run".to_string(), Value::from(true));
                    }
                    return Ok(Some(m));
                }
                let path = match clipboard_image_path_arg(ad) {
                    Ok(p) => p,
                    Err(e) => {
                        let mut m = base_entry(i, &typ_v, false, elapsed_ms(&t0));
                        m.insert("code".to_string(), Value::from("bad_image_path"));
                        m.insert("error".to_string(), Value::from(e));
                        return Ok(Some(m));
                    }
                };
                let parsed = match read_clip_image_file(&path) {
                    Ok(p) => p,
                    Err((code, e)) => {
                        let mut m = base_entry(i, &typ_v, false, elapsed_ms(&t0));
                        m.insert("code".to_string(), Value::from(code));
                        m.insert("error".to_string(), Value::from(e));
                        return Ok(Some(m));
                    }
                };
                if dry_run {
                    let mut m = base_entry(i, &typ_v, true, elapsed_ms(&t0));
                    m.insert("dry_run".to_string(), Value::from(true));
                    m.insert("delivered".to_string(), Value::from("none"));
                    m.insert("effect".to_string(), Value::from("unverified"));
                    m.insert("path".to_string(), Value::from(path.clone()));
                    m.insert("width".to_string(), Value::from(parsed.width));
                    m.insert("height".to_string(), Value::from(parsed.height));
                    m.insert("bytes".to_string(), Value::from(parsed.dib.len() as i64));
                    m.insert("sha256".to_string(), Value::from(parsed.sha256.clone()));
                    m.insert("format".to_string(), Value::from(parsed.format));
                    m.insert(
                        "source_bytes".to_string(),
                        Value::from(parsed.source_bytes as i64),
                    );
                    return Ok(Some(m));
                }
                if let Err(e) = clip.before_write() {
                    let (code, text) = e.wire();
                    let mut m = base_entry(i, &typ_v, false, elapsed_ms(&t0));
                    m.insert("code".to_string(), Value::from(code));
                    m.insert("error".to_string(), Value::from(text));
                    return Ok(Some(m));
                }
                match clipboard_set_dib(&parsed.dib) {
                    Ok((bytes, attempts)) => {
                        clip.wrote(bytes);
                        let mut m = base_entry(i, &typ_v, true, elapsed_ms(&t0));
                        m.insert("delivered".to_string(), Value::from("none"));
                        m.insert("effect".to_string(), Value::from("unverified"));
                        m.insert("path".to_string(), Value::from(path.clone()));
                        m.insert("width".to_string(), Value::from(parsed.width));
                        m.insert("height".to_string(), Value::from(parsed.height));
                        m.insert("bytes".to_string(), Value::from(bytes as i64));
                        m.insert("sha256".to_string(), Value::from(parsed.sha256.clone()));
                        m.insert("format".to_string(), Value::from(parsed.format));
                        m.insert(
                            "source_bytes".to_string(),
                            Value::from(parsed.source_bytes as i64),
                        );
                        m.insert("attempts".to_string(), Value::from(attempts as i64));
                        return Ok(Some(m));
                    }
                    Err(e) => {
                        let mut m = base_entry(i, &typ_v, false, elapsed_ms(&t0));
                        m.insert("code".to_string(), Value::from("clipboard_unavailable"));
                        m.insert("error".to_string(), Value::from(e.text()));
                        return Ok(Some(m));
                    }
                }
            }
            if typ == "clipboard_get_image" {
                let (_, ferr) = st.flush();
                if let Some(fe) = ferr {
                    fail_since_flush(&mut st.results, &mut st.marked, &fe, st.flush_uipi);
                } else {
                    st.marked.clear();
                }
                let out_path = match ad
                    .get("out")
                    .and_then(|v| v.as_str())
                    .filter(|s| !s.trim().is_empty())
                {
                    Some(s) => s.to_string(),
                    None => {
                        let mut m = base_entry(i, &typ_v, false, elapsed_ms(&t0));
                        m.insert("code".to_string(), Value::from("bad_out"));
                        m.insert(
                            "error".to_string(),
                            Value::from("bad_out: clipboard_get_image needs an out path string"),
                        );
                        return Ok(Some(m));
                    }
                };
                let overwrite = ad.get("overwrite").is_some_and(py_truthy);
                if !std::path::Path::new(&out_path).is_absolute() {
                    let mut m = base_entry(i, &typ_v, false, elapsed_ms(&t0));
                    m.insert("code".to_string(), Value::from("bad_out"));
                    m.insert(
                        "error".to_string(),
                        Value::from(format!(
                            "bad_out: out must be an absolute path (got {out_path})"
                        )),
                    );
                    return Ok(Some(m));
                }
                if let Err(e) = crate::cap::check_out_overwrite(&out_path, overwrite) {
                    let mut m = base_entry(i, &typ_v, false, elapsed_ms(&t0));
                    m.insert("code".to_string(), Value::from("bad_out"));
                    m.insert("error".to_string(), Value::from(e));
                    return Ok(Some(m));
                }
                if dry_run {
                    let mut m = base_entry(i, &typ_v, true, elapsed_ms(&t0));
                    m.insert("dry_run".to_string(), Value::from(true));
                    m.insert("delivered".to_string(), Value::from("none"));
                    m.insert("path".to_string(), Value::from(out_path.clone()));
                    return Ok(Some(m));
                }
                match clipboard_get_image_dib() {
                    Ok((dib, attempts)) => {
                        let img = match dib_to_rgba(&dib) {
                            Ok(v) => v,
                            Err(e) => {
                                let mut m = base_entry(i, &typ_v, false, elapsed_ms(&t0));
                                m.insert("code".to_string(), Value::from("bad_image_format"));
                                m.insert("error".to_string(), Value::from(e));
                                return Ok(Some(m));
                            }
                        };
                        let png = match crate::cap::encode_png_rgba(&img) {
                            Ok(v) => v,
                            Err(e) => {
                                let mut m = base_entry(i, &typ_v, false, elapsed_ms(&t0));
                                m.insert("code".to_string(), Value::from("bad_image_format"));
                                m.insert(
                                    "error".to_string(),
                                    Value::from(format!("bad_image_format: {e}")),
                                );
                                return Ok(Some(m));
                            }
                        };
                        let width = img.w as i64;
                        let height = img.h as i64;
                        let sha =
                            match crate::cap::write_bytes_out_overwrite(&out_path, &png, overwrite)
                            {
                                Ok(s) => s,
                                Err(e) => {
                                    let mut m = base_entry(i, &typ_v, false, elapsed_ms(&t0));
                                    m.insert("code".to_string(), Value::from("bad_out"));
                                    m.insert("error".to_string(), Value::from(e));
                                    return Ok(Some(m));
                                }
                            };
                        let mut m = base_entry(i, &typ_v, true, elapsed_ms(&t0));
                        m.insert("delivered".to_string(), Value::from("none"));
                        m.insert("path".to_string(), Value::from(out_path.clone()));
                        m.insert("width".to_string(), Value::from(width));
                        m.insert("height".to_string(), Value::from(height));
                        m.insert("bytes".to_string(), Value::from(png.len() as i64));
                        m.insert("dib_bytes".to_string(), Value::from(dib.len() as i64));
                        m.insert("sha256".to_string(), Value::from(sha));
                        m.insert("format".to_string(), Value::from("png"));
                        m.insert("attempts".to_string(), Value::from(attempts as i64));
                        return Ok(Some(m));
                    }
                    Err(e) => {
                        let (code, text) = e.wire();
                        let mut m = base_entry(i, &typ_v, false, elapsed_ms(&t0));
                        m.insert("code".to_string(), Value::from(code));
                        m.insert("error".to_string(), Value::from(text));
                        return Ok(Some(m));
                    }
                }
            }
            if typ == "invoke" {
                let (_, ferr) = st.flush();
                if let Some(fe) = ferr {
                    fail_since_flush(&mut st.results, &mut st.marked, &fe, st.flush_uipi);
                } else {
                    st.marked.clear();
                }
                let mut d = base_entry(i, &typ_v, false, 0.0);
                if bg_mode && (bg_error.is_some() || bg_hwnd.is_none()) {
                    d.insert(
                        "error".to_string(),
                        Value::from(
                            bg_error
                                .clone()
                                .unwrap_or("bad_window: no background target".to_string()),
                        ),
                    );
                    d.insert("ms".to_string(), Value::from(elapsed_ms(&t0)));
                    return Ok(Some(d));
                }
                let tgt = match (bg_mode, bg_hwnd) {
                    (true, Some(h)) => h,
                    _ => {
                        d.insert(
                            "error".to_string(),
                            Value::from(format!(
                                "target_required: {typ} needs an explicit target window \
                                 (target:{{\"hwnd\":..}} or another field); this server never \
                                 falls back to the foreground window"
                            )),
                        );
                        d.insert("ms".to_string(), Value::from(elapsed_ms(&t0)));
                        return Ok(Some(d));
                    }
                };
                d.insert("target_hwnd".to_string(), Value::from(tgt));
                if tgt == 0 {
                    d.insert(
                        "error".to_string(),
                        Value::from(
                            "bad_window: invoke needs a background target or a foreground window",
                        ),
                    );
                    d.insert("ms".to_string(), Value::from(elapsed_ms(&t0)));
                    return Ok(Some(d));
                }
                if let Some(msg) = uipi_refusal(tgt) {
                    d.insert("ok".to_string(), Value::from(false));
                    d.insert("error".to_string(), Value::from(msg));
                    d.insert("blocked_by_uipi".to_string(), Value::from(true));
                    d.insert("resolution".to_string(), Value::from("uipi_blocked"));
                    d.insert("via".to_string(), Value::from("none"));
                    if dry_run {
                        d.insert("dry_run".to_string(), Value::from(true));
                    }
                    d.insert("ms".to_string(), Value::from(elapsed_ms(&t0)));
                    return Ok(Some(d));
                }
                let (model, (entry, merr, mcands)) =
                    resolve_model_entry(tgt, resolve_depth, ad.get("element"), ad.get("index"));
                if dry_run {
                    d.insert("dry_run".to_string(), Value::from(true));
                }
                d.insert("backend".to_string(), Value::from(model.backend.clone()));
                if let Some(me) = merr {
                    d.insert("error".to_string(), Value::from(me));
                    d.insert(
                        "resolution".to_string(),
                        Value::from(resolution_label(&mcands)),
                    );
                    if let Some(c) = mcands {
                        d.insert(
                            "candidates".to_string(),
                            Value::from(c.into_iter().map(Value::Object).collect::<Vec<_>>()),
                        );
                    }
                    if dry_run {
                        d.insert("via".to_string(), Value::from("none"));
                    }
                    d.insert("ms".to_string(), Value::from(elapsed_ms(&t0)));
                    return Ok(Some(d));
                }
                let entry = entry.unwrap();
                if let Some(se) = check_expect_fp(
                    ad,
                    &entry,
                    &py_str(ad.get("element").unwrap_or(&Value::Null)),
                    true,
                ) {
                    d.insert("ok".to_string(), Value::from(false));
                    d.insert("code".to_string(), Value::from(se.code));
                    d.insert("error".to_string(), Value::from(se.text));
                    d.insert("resolution".to_string(), Value::from(se.resolution));
                    d.insert("via".to_string(), Value::from("none"));
                    d.insert("ms".to_string(), Value::from(elapsed_ms(&t0)));
                    return Ok(Some(d));
                }
                let expand_req = match expand_arg(ad.get("state")) {
                    Ok(r) => r,
                    Err(e) => {
                        let mut d = base_entry(i, &typ_v, false, 0.0);
                        d.insert("target_hwnd".to_string(), Value::from(tgt));
                        d.insert("backend".to_string(), Value::from(model.backend.clone()));
                        d.insert("error".to_string(), Value::from(e));
                        d.insert("resolution".to_string(), Value::from("not-found"));
                        d.insert("via".to_string(), Value::from("none"));
                        d.insert("ms".to_string(), Value::from(elapsed_ms(&t0)));
                        return Ok(Some(d));
                    }
                };
                if dry_run {
                    d.insert("ok".to_string(), Value::from(true));
                    d.insert("resolution".to_string(), Value::from("found"));
                    d.insert("element".to_string(), Value::from(element_pub_full(&entry)));
                    d.insert("via".to_string(), Value::from("none"));
                    d.insert("ms".to_string(), Value::from(elapsed_ms(&t0)));
                    return Ok(Some(d));
                }
                d.insert("element".to_string(), Value::from(element_pub_full(&entry)));
                d.insert("resolution".to_string(), Value::from("found"));
                let path = entry_str(&entry, "path");
                let uia_act = model.backend == "uia";
                let before = if uia_act {
                    action_state(tgt, &path)
                } else {
                    None
                };
                let (ok_v, via, verr) = if let Some(want) = expand_req {
                    if !uia_act {
                        (
                            false,
                            "none".to_string(),
                            Some(
                                "invoke state needs the UIA backend (Win32 fallback has no ExpandCollapse)"
                                    .to_string(),
                            ),
                        )
                    } else {
                        let (ok_e, via_e, err_e) =
                            crate::uia::uia_expand_collapse(tgt, &path, want);
                        (ok_e, via_e, err_e)
                    }
                } else if uia_act {
                    crate::uia::uia_activate(tgt, &path)
                } else {
                    win32_activate(&entry)
                };
                let fallback = match ad.get("fallback") {
                    None => String::new(),
                    Some(v) => py_str(v).to_lowercase(),
                };
                if !ok_v && fallback == "click" && expand_req.is_none() {
                    let refusal = crate::gate::no_cursor_policy("fallback:\"click\"");
                    d.insert("ok".to_string(), Value::from(false));
                    d.insert(
                        "code".to_string(),
                        Value::from(crate::gate::NO_CURSOR_POLICY),
                    );
                    d.insert("error".to_string(), Value::from(refusal.text()));
                    d.insert("via".to_string(), Value::from("none"));
                    d.insert("effect".to_string(), Value::from("unverified"));
                    d.insert("ms".to_string(), Value::from(elapsed_ms(&t0)));
                    return Ok(Some(d));
                } else {
                    d.insert("ok".to_string(), Value::from(ok_v));
                }
                d.insert(
                    "via".to_string(),
                    Value::from(if via.is_empty() {
                        "none".to_string()
                    } else {
                        via
                    }),
                );
                let ok_now = d.get("ok").and_then(|v| v.as_bool()).unwrap_or(false);
                if let Some(e) = verr {
                    if !ok_now {
                        d.insert("error".to_string(), Value::from(e));
                    }
                }
                if uia_act {
                    let effect = if ok_now {
                        effect_after(tgt, &path, before.clone())
                    } else {
                        "unverified"
                    };
                    d.insert("effect".to_string(), Value::from(effect));
                    if effect == "unchanged" {
                        let b = before.unwrap_or_default();
                        mark_unchanged(&mut d, &b);
                    }
                }
                if expand_req.is_some() && uia_act {
                    if let Ok(st) = crate::uia::uia_expand_state(tgt, &entry_str(&entry, "path")) {
                        d.insert(
                            "expand_state".to_string(),
                            Value::from(crate::uia::expand_state_name(st)),
                        );
                    }
                }
                d.insert("ms".to_string(), Value::from(elapsed_ms(&t0)));
                return Ok(Some(d));
            }
            if typ == "set_value" {
                #[allow(unreachable_code)]
                {
                    let (_, ferr) = st.flush();
                    if let Some(fe) = ferr {
                        fail_since_flush(&mut st.results, &mut st.marked, &fe, st.flush_uipi);
                    } else {
                        st.marked.clear();
                    }
                    let mut d = base_entry(i, &typ_v, false, 0.0);
                    if bg_mode && (bg_error.is_some() || bg_hwnd.is_none()) {
                        d.insert(
                            "error".to_string(),
                            Value::from(
                                bg_error
                                    .clone()
                                    .unwrap_or("bad_window: no background target".to_string()),
                            ),
                        );
                        d.insert("ms".to_string(), Value::from(elapsed_ms(&t0)));
                        return Ok(Some(d));
                    }
                    let tgt = match (bg_mode, bg_hwnd) {
                        (true, Some(h)) => h,
                        _ => {
                            d.insert(
                                "error".to_string(),
                                Value::from(format!(
                                    "target_required: {typ} needs an explicit target window \
                                 (target:{{\"hwnd\":..}} or another field); this server never \
                                 falls back to the foreground window"
                                )),
                            );
                            d.insert("ms".to_string(), Value::from(elapsed_ms(&t0)));
                            return Ok(Some(d));
                        }
                    };
                    d.insert("target_hwnd".to_string(), Value::from(tgt));
                    if tgt == 0 {
                        d.insert(
                        "error".to_string(),
                        Value::from(
                            "bad_window: set_value needs a background target or a foreground window",
                        ),
                    );
                        d.insert("ms".to_string(), Value::from(elapsed_ms(&t0)));
                        return Ok(Some(d));
                    }
                    if let Some(msg) = uipi_refusal(tgt) {
                        d.insert("ok".to_string(), Value::from(false));
                        d.insert("error".to_string(), Value::from(msg));
                        d.insert("blocked_by_uipi".to_string(), Value::from(true));
                        d.insert("resolution".to_string(), Value::from("uipi_blocked"));
                        d.insert("via".to_string(), Value::from("none"));
                        if dry_run {
                            d.insert("dry_run".to_string(), Value::from(true));
                        }
                        d.insert("ms".to_string(), Value::from(elapsed_ms(&t0)));
                        return Ok(Some(d));
                    }
                    let (model, (entry, merr, mcands)) =
                        resolve_model_entry(tgt, resolve_depth, ad.get("element"), ad.get("index"));
                    if dry_run {
                        d.insert("dry_run".to_string(), Value::from(true));
                    }
                    d.insert("backend".to_string(), Value::from(model.backend.clone()));
                    let elem_ok = matches!(ad.get("element"), Some(v) if py_truthy(v) && !py_str(v).trim().is_empty());
                    if !elem_ok {
                        d.insert(
                            "error".to_string(),
                            Value::from("set_value needs \"element\" (e.g. \"name:OK\")"),
                        );
                        d.insert("resolution".to_string(), Value::from("not-found"));
                        if dry_run {
                            d.insert("via".to_string(), Value::from("none"));
                        }
                        d.insert("ms".to_string(), Value::from(elapsed_ms(&t0)));
                        return Ok(Some(d));
                    }
                    if let Some(me) = merr {
                        d.insert("error".to_string(), Value::from(me));
                        d.insert(
                            "resolution".to_string(),
                            Value::from(resolution_label(&mcands)),
                        );
                        if let Some(c) = mcands {
                            d.insert(
                                "candidates".to_string(),
                                Value::from(c.into_iter().map(Value::Object).collect::<Vec<_>>()),
                            );
                        }
                        if dry_run {
                            d.insert("via".to_string(), Value::from("none"));
                        }
                        d.insert("ms".to_string(), Value::from(elapsed_ms(&t0)));
                        return Ok(Some(d));
                    }
                    let entry = entry.unwrap();
                    if let Some(se) = check_expect_fp(
                        ad,
                        &entry,
                        &py_str(ad.get("element").unwrap_or(&Value::Null)),
                        !private_desktop,
                    ) {
                        d.insert("ok".to_string(), Value::from(false));
                        d.insert("code".to_string(), Value::from(se.code));
                        d.insert("error".to_string(), Value::from(se.text));
                        d.insert("resolution".to_string(), Value::from(se.resolution));
                        d.insert("via".to_string(), Value::from("none"));
                        d.insert("ms".to_string(), Value::from(elapsed_ms(&t0)));
                        return Ok(Some(d));
                    }
                    let text: Option<String> = match ad.get("text") {
                        None | Some(Value::Null) => None,
                        Some(v) => Some(py_str(v)),
                    };
                    let text = match text {
                        Some(t) => t,
                        None => {
                            d.insert("element".to_string(), Value::from(element_pub_full(&entry)));
                            d.insert("resolution".to_string(), Value::from("found"));
                            d.insert("via".to_string(), Value::from("none"));
                            d.insert(
                            "error".to_string(),
                            Value::from(
                                "set_value needs \"text\" (e.g. {\"type\":\"set_value\",\"element\":\"name:OK\",\"text\":\"hello\"})",
                            ),
                        );
                            d.insert("ms".to_string(), Value::from(elapsed_ms(&t0)));
                            return Ok(Some(d));
                        }
                    };
                    let value_len = text.chars().count() as i64;
                    if model.backend != "uia" {
                        d.insert("ok".to_string(), Value::from(false));
                        d.insert(
                            "code".to_string(),
                            Value::from(crate::gate::BACKGROUND_UNAVAILABLE),
                        );
                        d.insert("via".to_string(), Value::from("none"));
                        d.insert(
                            "error".to_string(),
                            Value::from(
                                "background_unavailable: element has no ValuePattern under the Win32 backend (set_value needs the UIA backend). Nothing was written.",
                            ),
                        );
                        d.insert("ms".to_string(), Value::from(elapsed_ms(&t0)));
                        return Ok(Some(d));
                    }
                    let path = entry_str(&entry, "path");
                    let expected = crate::uia::ExpectedElement::from_entry(&entry);
                    if dry_run {
                        d.insert("element".to_string(), Value::from(element_pub_full(&entry)));
                        d.insert("resolution".to_string(), Value::from("found"));
                        d.insert("via".to_string(), Value::from("none"));
                        d.insert("value_len".to_string(), Value::from(value_len));
                        match crate::uia::uia_set_value_precheck(tgt, &path, &text, Some(&expected))
                        {
                            Ok(()) => {
                                d.insert("ok".to_string(), Value::from(true));
                            }
                            Err(e) => {
                                d.insert("ok".to_string(), Value::from(false));
                                insert_set_value_error(&mut d, &e);
                            }
                        }
                        d.insert("ms".to_string(), Value::from(elapsed_ms(&t0)));
                        return Ok(Some(d));
                    }
                    d.insert("element".to_string(), Value::from(element_pub_full(&entry)));
                    d.insert("resolution".to_string(), Value::from("found"));
                    let before = action_state(tgt, &path);
                    let already_present = crate::uia::uia_value(tgt, &path)
                        .map(|v| v == text)
                        .unwrap_or(false)
                        || crate::uia::uia_range_value(tgt, &path)
                            .map(|v| {
                                text.trim()
                                    .parse::<f64>()
                                    .map(|t| (v - t).abs() <= 1e-9)
                                    .unwrap_or(false)
                            })
                            .unwrap_or(false);
                    let (ok_v, via, verr) =
                        crate::uia::uia_set_value_expected(tgt, &path, &text, Some(expected));
                    d.insert("delivered".to_string(), Value::from("uia"));
                    d.insert(
                        "via".to_string(),
                        Value::from(if via.is_empty() {
                            "none".to_string()
                        } else {
                            via
                        }),
                    );
                    d.insert("ok".to_string(), Value::from(ok_v));
                    let effect = if ok_v && already_present {
                        "verified"
                    } else if ok_v {
                        effect_after(tgt, &path, before.clone())
                    } else {
                        "unverified"
                    };
                    d.insert("effect".to_string(), Value::from(effect));
                    if effect == "unchanged" && !already_present {
                        let b = before.unwrap_or_default();
                        mark_unchanged(&mut d, &b);
                    }
                    if ok_v {
                        d.insert("value_len".to_string(), Value::from(value_len));
                    }
                    if let Some(e) = verr {
                        if !ok_v {
                            insert_set_value_error(&mut d, &e);
                        }
                    }
                    d.insert("ms".to_string(), Value::from(elapsed_ms(&t0)));
                    return Ok(Some(d));
                }
            }
            if typ == "retarget" {
                let (_, ferr) = st.flush();
                if let Some(fe) = ferr {
                    fail_since_flush(&mut st.results, &mut st.marked, &fe, st.flush_uipi);
                } else {
                    st.marked.clear();
                }
                let previous_hwnd: Option<i64> = target_lock.as_ref().map(|l| l.hwnd).or(bg_hwnd);
                let with_previous = |mut m: Map<String, Value>| {
                    m.insert(
                        "previous_hwnd".to_string(),
                        previous_hwnd.map(Value::from).unwrap_or(Value::Null),
                    );
                    m.insert(
                        "retargets".to_string(),
                        Value::from(relock_state.retargets as i64),
                    );
                    m
                };
                let (timeout_ms, poll_ms) = match (
                    opt_py_int(ad, "timeout_ms", 0),
                    opt_py_int(ad, "poll_ms", 50),
                ) {
                    (Ok(t), Ok(p)) if t >= 0 && p > 0 && t <= 300000 => (t, p),
                    _ => {
                        let e = crate::target::TargetError {
                            code: crate::target::BAD,
                            message: "retarget timeout_ms/poll_ms must be ints with 0<=timeout_ms<=300000 and poll_ms>0".to_string(),
                            candidates: None,
                        };
                        return Ok(Some(with_previous(target_failure(i, &typ_v, &t0, &e))));
                    }
                };
                let spec = match retarget_spec(ad) {
                    Ok(s) => s,
                    Err(e) => return Ok(Some(with_previous(target_failure(i, &typ_v, &t0, &e)))),
                };
                let left_ms = budget_left_ms(&t_all, budget).max(0);
                let eff_timeout_ms = timeout_ms.min(left_ms);
                let next = match retarget_lock_poll(&spec, eff_timeout_ms, poll_ms, &t0) {
                    Ok(l) => l,
                    Err(e) => {
                        let mut m = with_previous(target_failure(i, &typ_v, &t0, &e));
                        if timeout_ms > left_ms {
                            m.insert("budget_capped".to_string(), Value::from(true));
                        }
                        return Ok(Some(m));
                    }
                };
                if let Err(e) = next.revalidate() {
                    return Ok(Some(with_previous(target_failure(i, &typ_v, &t0, &e))));
                }
                let changed = previous_hwnd != Some(next.hwnd);
                let (snapshot_id, generation, tree_hash, backend, elements_count, truncated, fps) =
                    if dry_run {
                        let model = element_model(next.hwnd as HWND, crate::UIA_DEPTH_LIMIT, 0);
                        (
                            0u64,
                            model
                                .detail
                                .get("generation")
                                .and_then(Value::as_u64)
                                .unwrap_or(0),
                            model
                                .detail
                                .get("tree_hash")
                                .and_then(|v| v.as_str())
                                .unwrap_or("")
                                .to_string(),
                            model.backend.clone(),
                            model.entries.len() as i64,
                            model.truncated,
                            model
                                .entries
                                .iter()
                                .map(|e| Value::from(entry_str(e, "fp")))
                                .collect::<Vec<Value>>(),
                        )
                    } else {
                        crate::shot::retire_snapshots();
                        let (model, sid, _lease) = crate::shot::read_model(
                            next.hwnd as HWND,
                            crate::UIA_DEPTH_LIMIT,
                            0,
                            None,
                            None,
                            None,
                        );
                        (
                            sid,
                            model
                                .detail
                                .get("generation")
                                .and_then(Value::as_u64)
                                .unwrap_or(0),
                            model
                                .detail
                                .get("tree_hash")
                                .and_then(|v| v.as_str())
                                .unwrap_or("")
                                .to_string(),
                            model.backend.clone(),
                            model.entries.len() as i64,
                            model.truncated,
                            model
                                .entries
                                .iter()
                                .map(|e| Value::from(entry_str(e, "fp")))
                                .collect::<Vec<Value>>(),
                        )
                    };
                target_lock = Some(next.clone());
                bg_hwnd = Some(next.hwnd);
                bg_mode = true;
                bg_error = None;
                private_desktop = if hidden_mode {
                    private_desktop_earned(
                        hidden_created,
                        &hidden_name,
                        crate::window_desktop_name(next.hwnd as HWND).as_deref(),
                    )
                } else {
                    false
                };
                if let Some(real) = st.real.as_mut() {
                    real.target = next.hwnd;
                }
                relock_state.attempts = 0;
                relock_state.relocked = false;
                relock_state.retargets = relock_state.retargets.saturating_add(1);
                let mut m = base_entry(i, &typ_v, true, elapsed_ms(&t0));
                m.insert("delivered".to_string(), Value::from("none"));
                m.insert("via".to_string(), Value::from("none"));
                m.insert("hwnd".to_string(), Value::from(next.hwnd));
                m.insert(
                    "previous_hwnd".to_string(),
                    previous_hwnd.map(Value::from).unwrap_or(Value::Null),
                );
                m.insert("changed".to_string(), Value::from(changed));
                m.insert("pid".to_string(), Value::from(next.pid as i64));
                m.insert("exe".to_string(), Value::from(next.exe.clone()));
                m.insert("class".to_string(), Value::from(next.class.clone()));
                m.insert("target_spec".to_string(), Value::from(next.spec.describe()));
                m.insert("snapshot_id".to_string(), Value::from(snapshot_id));
                m.insert("generation".to_string(), Value::from(generation));
                m.insert("tree_hash".to_string(), Value::from(tree_hash));
                m.insert("backend".to_string(), Value::from(backend));
                m.insert("elements".to_string(), Value::from(elements_count));
                m.insert("truncated".to_string(), Value::from(truncated));
                m.insert("fps".to_string(), Value::Array(fps));
                m.insert(
                    "retargets".to_string(),
                    Value::from(relock_state.retargets as i64),
                );
                if dry_run {
                    m.insert("dry_run".to_string(), Value::from(true));
                }
                return Ok(Some(m));
            }
            if typ == "wait" {
                let (_, ferr) = st.flush();
                if let Some(fe) = ferr {
                    fail_since_flush(&mut st.results, &mut st.marked, &fe, st.flush_uipi);
                } else {
                    st.marked.clear();
                }
                let raw = ad.get("ms").cloned().unwrap_or(Value::from(0));
                let mut wait_n = py_int(&raw)
                    .map_err(|_| format!("wait ms must be an int (got {})", py_repr_value(&raw)))?;
                if wait_n < 0 {
                    wait_n = 0;
                } else if wait_n > 60000 {
                    return Err(format!("wait ms absurd (>60000): {wait_n}"));
                }
                let left_ms = budget_left_ms(&t_all, budget);
                if wait_n > left_ms {
                    let mut m = base_entry(i, &typ_v, false, elapsed_ms(&t0));
                    m.insert("code".to_string(), Value::from("burst_budget_exceeded"));
                    m.insert(
                        "error".to_string(),
                        Value::from(format!(
                            "burst_budget_exceeded: wait {wait_n}ms exceeds the remaining {left_ms}ms of the {}-second burst budget",
                            budget.as_secs_f64()
                        )),
                    );
                    return Ok(Some(m));
                }
                if sleep_cancellable(wait_n as u64) {
                    let mut m = base_entry(i, &typ_v, false, elapsed_ms(&t0));
                    m.insert("error".to_string(), Value::from("cancelled"));
                    return Ok(Some(m));
                }
                return Ok(Some(base_entry(i, &typ_v, true, elapsed_ms(&t0))));
            }
            if typ == "wait_for" {
                let (_, ferr) = st.flush();
                if let Some(fe) = ferr {
                    fail_since_flush(&mut st.results, &mut st.marked, &fe, st.flush_uipi);
                } else {
                    st.marked.clear();
                }
                let left_ms = budget_left_ms(&t_all, budget);
                let want_ms = opt_py_int(ad, "timeout_ms", 5000).unwrap_or(5000);
                let mut wf_action: Map<String, Value> = if want_ms > left_ms {
                    let mut m = ad.clone();
                    m.insert("timeout_ms".to_string(), Value::from(left_ms.max(0)));
                    m
                } else {
                    ad.clone()
                };
                wf_action.insert(
                    "_appear_baseline".to_string(),
                    Value::from(
                        appear_baseline
                            .iter()
                            .map(|h| Value::from(*h))
                            .collect::<Vec<_>>(),
                    ),
                );
                if let Some(h) = bg_hwnd.or_else(|| target_lock.as_ref().map(|l| l.hwnd)) {
                    wf_action.insert("_target_hwnd".to_string(), Value::from(h));
                }
                let wr = wait_for(&wf_action, &t0);
                let mut d = Map::new();
                d.insert("index".to_string(), Value::from(i as i64));
                d.insert("type".to_string(), typ_v.clone());
                d.insert("ok".to_string(), wr["ok"].clone());
                d.insert("satisfied".to_string(), wr["satisfied"].clone());
                d.insert("waited_ms".to_string(), wr["waited_ms"].clone());
                d.insert("ms".to_string(), wr["waited_ms"].clone());
                if let Some(e) = wr.get("error") {
                    d.insert("error".to_string(), e.clone());
                }
                if let Some(sb) = wr.get("satisfied_by") {
                    d.insert("satisfied_by".to_string(), sb.clone());
                }
                if let Some(m) = wr.get("fp_matched") {
                    d.insert("fp_matched".to_string(), m.clone());
                }
                if want_ms > left_ms && wr.get("satisfied") != Some(&Value::from(true)) {
                    d.insert("ok".to_string(), Value::from(false));
                    d.insert("code".to_string(), Value::from("burst_budget_exceeded"));
                    d.insert(
                        "error".to_string(),
                        Value::from(format!(
                            "burst_budget_exceeded: wait_for timeout {want_ms}ms exceeds the remaining {left_ms}ms of the {}-second burst budget",
                            budget.as_secs_f64()
                        )),
                    );
                }
                return Ok(Some(d));
            }
            if typ == "focus_window" {
                let lock = match focus_lock(ad.get("title"), ad.get("hwnd")) {
                    Ok(l) => l,
                    Err(e) => return Ok(Some(target_failure(i, &typ_v, &t0, &e))),
                };
                if let Err(e) = lock.revalidate() {
                    return Ok(Some(target_failure(i, &typ_v, &t0, &e)));
                }
                let mut d = base_entry(i, &typ_v, true, elapsed_ms(&t0));
                d.insert("hwnd".to_string(), Value::from(lock.hwnd));
                d.insert("delivered".to_string(), Value::from("foreground"));
                d.insert("via".to_string(), Value::from("setforegroundwindow"));
                if gate_delivery == crate::gate::Delivery::Foreground && !dry_run {
                    // Explicit opt-in only. This is the sole call site of
                    // SetForegroundWindow in a burst; no other verb reaches it.
                    let ok = unsafe { SetForegroundWindow(lock.hwnd as HWND) != 0 };
                    d.insert("ok".to_string(), Value::from(ok));
                    if !ok {
                        d.insert(
                            "error".to_string(),
                            Value::from(
                                "SetForegroundWindow was refused by Windows; no other window was changed".to_string(),
                            ),
                        );
                    }
                } else {
                    d.insert("via".to_string(), Value::from("none"));
                    let e = crate::gate::no_foreground_policy("focus_window");
                    d.insert("ok".to_string(), Value::from(false));
                    d.insert("code".to_string(), Value::from(e.code));
                    d.insert("error".to_string(), Value::from(e.text()));
                }
                if dry_run {
                    d.insert("dry_run".to_string(), Value::from(true));
                }
                return Ok(Some(d));
            }
            if matches!(typ, "file_copy" | "file_move" | "file_rename") {
                let mut d = base_entry(i, &typ_v, false, elapsed_ms(&t0));
                let planned = match crate::fileop::plan(typ, ad) {
                    Ok(p) => p,
                    Err(e) => {
                        let code = if e.contains("destination_exists") {
                            "destination_exists"
                        } else {
                            "bad_path"
                        };
                        d.insert("code".to_string(), Value::from(code));
                        d.insert("error".to_string(), Value::from(e));
                        d.insert("ms".to_string(), Value::from(elapsed_ms(&t0)));
                        return Ok(Some(d));
                    }
                };
                if dry_run {
                    d.insert("ok".to_string(), Value::from(true));
                    d.insert("dry_run".to_string(), Value::from(true));
                    d.insert("delivery".to_string(), Value::from("filesystem"));
                    d.insert("effect".to_string(), Value::from("unverified"));
                    d.insert(
                        "items".to_string(),
                        Value::from(planned.sources.len() as i64),
                    );
                    d.insert("allow_undo".to_string(), Value::from(planned.allow_undo));
                    d.insert("ms".to_string(), Value::from(elapsed_ms(&t0)));
                    return Ok(Some(d));
                }
                match crate::fileop::execute(&planned) {
                    Ok(result) => {
                        for (k, v) in result {
                            d.insert(k, v);
                        }
                        d.insert("ok".to_string(), Value::from(true));
                        d.insert("delivery".to_string(), Value::from("filesystem"));
                        d.insert("effect".to_string(), Value::from("unverified"));
                    }
                    Err(e) => {
                        let code = if e.contains("destination_exists") {
                            "destination_exists"
                        } else if e.contains("bad_path") {
                            "bad_path"
                        } else {
                            "file_operation_failed"
                        };
                        d.insert("code".to_string(), Value::from(code));
                        d.insert("error".to_string(), Value::from(e));
                        d.insert("delivery".to_string(), Value::from("none"));
                    }
                }
                d.insert("ms".to_string(), Value::from(elapsed_ms(&t0)));
                return Ok(Some(d));
            }
            let mut m = base_entry(i, &typ_v, false, elapsed_ms(&t0));
            m.insert(
                "error".to_string(),
                Value::from(format!("unknown action type \"{}\"", py_str(&typ_v))),
            );
            Ok(Some(m))
        })();

        match step {
            Ok(Some(mut m)) => {
                if typ == "retarget" {
                    if m.get("ok") == Some(&Value::from(true)) {
                        failed_retarget_index = None;
                    } else {
                        failed_retarget_index = Some(i);
                    }
                }
                if let Some(failed_at) = failed_retarget_index {
                    m.insert("retarget_failed".to_string(), Value::from(true));
                    m.insert(
                        "retarget_failed_index".to_string(),
                        Value::from(failed_at as i64),
                    );
                }
                if !m.contains_key("delivery") {
                    let d = if m.get("ok") == Some(&Value::from(true)) {
                        selected_delivery
                    } else {
                        "none"
                    };
                    m.insert("delivery".to_string(), Value::from(d));
                }
                if healed_relock {
                    m.insert("relocked".to_string(), Value::from(true));
                }
                st.results.push(m);
            }
            Ok(None) => {}
            Err(e) => {
                let mut m = base_entry(i, &typ_v, false, elapsed_ms(&t0));
                if typ == "retarget" {
                    failed_retarget_index = Some(i);
                }
                if let Some(failed_at) = failed_retarget_index {
                    m.insert("retarget_failed".to_string(), Value::from(true));
                    m.insert(
                        "retarget_failed_index".to_string(),
                        Value::from(failed_at as i64),
                    );
                }
                m.insert("error".to_string(), Value::from(e));
                m.insert("delivery".to_string(), Value::from("none"));
                if healed_relock {
                    m.insert("relocked".to_string(), Value::from(true));
                }
                st.results.push(m);
            }
        }
    }

    let (_, ferr) = st.flush();
    if let Some(fe) = ferr {
        fail_since_flush(&mut st.results, &mut st.marked, &fe, st.flush_uipi);
    } else {
        st.marked.clear();
    }
    let mut settle_applied: i64 = 0;
    if settle_n != 0 && !crate::cancel::cancelled() {
        if let Some(p) = bounded_pause(&t_all, budget, settle_n as u64) {
            settle_applied = p as i64;
            sleep_cancellable(p);
        }
    }
    // Restore after the last action, including a failed or partial burst.
    // Nothing holds a clipboard handle between actions, so the owner is
    // never blocked for the length of the burst.
    clip.finish();
    // The entry pointer is put back after the LAST action, including a
    // partial or failed burst. A refused action never queued input, so no
    // restore is attempted and cursorRestored stays null.
    let cursor_mid = cursor_now();
    let mut cursor_restored: Option<bool> = None;
    let cursor_used = args.allow_cursor && !dry_run && st.pointer_moved();
    let entry_readable = (i32::MIN as i64..=i32::MAX as i64).contains(&cursor_before.0)
        && (i32::MIN as i64..=i32::MAX as i64).contains(&cursor_before.1)
        && cursor_before.0 >= 0
        && cursor_before.1 >= 0;
    // Ambiguous policy: another delivery of ours overlapped this window, so
    // do not restore on a guess. Report the overlap instead.
    if cursor_used && cursor_restore && entry_readable && !delivery_mark.overlapped() {
        let ok = pointer_io::set_cursor_pos(
            cursor_before.0 as i32,
            cursor_before.1 as i32,
            PointerMoveKind::Restore,
        );
        cursor_restored = Some(ok);
    }
    let total_ms = t_all.elapsed().as_secs_f64() * 1000.0;
    let focus_after = fg_now();
    for r in st.results.iter_mut() {
        if !r.contains_key("mode") {
            r.insert(
                "mode".to_string(),
                Value::from(if bg_mode { "background" } else { "foreground" }),
            );
        }
        if bg_mode && !r.contains_key("bg_hwnd") {
            r.insert(
                "bg_hwnd".to_string(),
                bg_hwnd.map(Value::from).unwrap_or(Value::Null),
            );
        }
    }
    let mut focus_restored = true;
    let mut foreground_restored: Option<bool> = None;
    let mut focus_guard_refusal: Option<String> = None;
    if focus_guard && focus_after != focus_before && focus_before != 0 {
        if dry_run || !args.allow_foreground {
            focus_restored = false;
            focus_guard_refusal =
                Some(crate::gate::no_foreground_policy("focus_guard restore").text());
        } else {
            let ok = unsafe { SetForegroundWindow(focus_before as HWND) != 0 };
            foreground_restored = Some(ok);
            focus_restored = ok;
            if !ok {
                focus_guard_refusal = Some(
                    "focus_guard: SetForegroundWindow could not restore the entry window"
                        .to_string(),
                );
            }
        }
    }
    let mut hidden_meta: Option<Map<String, Value>> = None;
    let mut hidden_png: Option<Vec<u8>> = None;
    if let Some(owner) = hidden_owner.take() {
        if !dry_run && bg_error.is_none() && hidden_hwnd.is_some() {
            sleep_cancellable(1000);
        }
        let mut hd = Map::new();
        hd.insert("requested".to_string(), Value::from("hidden"));
        hd.insert("desktop_name".to_string(), Value::from(hidden_name.clone()));
        hd.insert("desktop_created".to_string(), Value::from(hidden_created));
        hd.insert(
            "hard_kill_cover".to_string(),
            Value::from(owner.hard_kill_cover),
        );
        hd.insert(
            "set_thread_desktop".to_string(),
            Value::from(hidden_set_desktop),
        );
        hd.insert(
            "launched_pid".to_string(),
            hidden_pid
                .map(|p| Value::from(p as i64))
                .unwrap_or(Value::Null),
        );
        hd.insert(
            "window_hwnd".to_string(),
            hidden_hwnd.map(Value::from).unwrap_or(Value::Null),
        );
        hd.insert(
            "window_class".to_string(),
            Value::from(hidden_class.clone()),
        );
        hd.insert(
            "window_title".to_string(),
            Value::from(hidden_title.clone()),
        );
        hd.insert("window_pid".to_string(), Value::from(hidden_win_pid as i64));
        hd.insert(
            "window_on_hidden_desktop".to_string(),
            Value::from(hidden_hwnd.is_some()),
        );
        let owner_absent = match hidden_hwnd {
            Some(h) => !crate::enum_windows().iter().any(|w| *w as i64 == h),
            None => false,
        };
        hd.insert(
            "absent_from_owner_enum_windows".to_string(),
            Value::from(owner_absent),
        );
        let done = owner.teardown();
        let cursor_after = cursor_now();
        let fg_end = fg_now();
        hd.insert("window_alive".to_string(), Value::from(done.alive));
        hd.insert(
            "text_readback".to_string(),
            done.text.clone().map(Value::from).unwrap_or(Value::Null),
        );
        hd.insert(
            "pre_drive_text".to_string(),
            done.pre_drive_text
                .clone()
                .map(Value::from)
                .unwrap_or(Value::Null),
        );
        hd.insert(
            "post_revert_text".to_string(),
            done.post_revert_text
                .clone()
                .map(Value::from)
                .unwrap_or(Value::Null),
        );
        hd.insert("reverted".to_string(), Value::from(done.reverted));
        match done.capture.as_ref() {
            Some(c) => {
                let mut cap = Map::new();
                cap.insert("ok".to_string(), Value::from(c.ok));
                cap.insert("print_flags".to_string(), Value::from(c.flags as i64));
                cap.insert("w".to_string(), Value::from(c.w as i64));
                cap.insert("h".to_string(), Value::from(c.h as i64));
                cap.insert("min".to_string(), Value::from(c.min as i64));
                cap.insert("max".to_string(), Value::from(c.max as i64));
                cap.insert("uniform".to_string(), Value::from(c.min == c.max));
                if let Some(png) = c.png.as_ref() {
                    cap.insert("bytes".to_string(), Value::from(png.len() as i64));
                    cap.insert(
                        "png_b64".to_string(),
                        Value::from(base64::engine::general_purpose::STANDARD.encode(png)),
                    );
                    if c.ok && !png.is_empty() {
                        hidden_png = Some(png.clone());
                    }
                }
                if let Some(e) = c.error.as_ref() {
                    cap.insert("error".to_string(), Value::from(e.clone()));
                }
                hd.insert("capture".to_string(), Value::Object(cap));
            }
            None => {
                hd.insert("capture".to_string(), Value::Null);
            }
        }
        let mut td = Map::new();
        td.insert("close_posted".to_string(), Value::from(done.close_posted));
        td.insert(
            "process_exited".to_string(),
            Value::from(done.process_exited),
        );
        td.insert("terminated".to_string(), Value::from(done.terminated));
        td.insert("desktop_empty".to_string(), Value::from(done.desktop_empty));
        td.insert(
            "set_thread_desktop_restored".to_string(),
            Value::from(done.restored_desktop),
        );
        td.insert(
            "close_desktop".to_string(),
            Value::from(done.closed_desktop),
        );
        td.insert(
            "open_after_close_null".to_string(),
            Value::from(done.open_after_close_null),
        );
        td.insert("proven".to_string(), Value::from(done.teardown_proven));
        if let Some(e) = done.error {
            td.insert("error".to_string(), Value::from(e));
        }
        hd.insert("teardown".to_string(), Value::Object(td));
        hd.insert(
            "owner_cursor_delta".to_string(),
            Value::from(if cursor_after == cursor_before { 0 } else { 1 }),
        );
        hd.insert(
            "cursor_before".to_string(),
            Value::from(vec![
                Value::from(cursor_before.0),
                Value::from(cursor_before.1),
            ]),
        );
        hd.insert(
            "cursor_after".to_string(),
            Value::from(vec![
                Value::from(cursor_after.0),
                Value::from(cursor_after.1),
            ]),
        );
        hd.insert(
            "owner_foreground_delta".to_string(),
            Value::from(if fg_end == focus_before { 0 } else { 1 }),
        );
        hd.insert("foreground_before".to_string(), Value::from(focus_before));
        hd.insert("foreground_after".to_string(), Value::from(fg_end));
        hidden_meta = Some(hd);
    } else if hidden_launch_requested {
        let mut hd = Map::new();
        hd.insert("requested".to_string(), Value::from("hidden"));
        hd.insert("desktop_name".to_string(), Value::from(""));
        hd.insert("desktop_created".to_string(), Value::from(false));
        hd.insert("hard_kill_cover".to_string(), Value::from(false));
        hd.insert("launched_pid".to_string(), Value::Null);
        hd.insert("window_hwnd".to_string(), Value::Null);
        hd.insert("teardown".to_string(), Value::Null);
        hidden_meta = Some(hd);
    }
    if dry_run {
        normalize_dry_results(&mut st.results);
        // Defence in depth: the delivery gates already keep these at zero;
        // make the whole-call contract explicit for a dry burst.
        posted_total = 0;
        st.calls = 0;
        st.events = 0;
    }
    for r in &mut st.results {
        if !r.contains_key("delivery") {
            r.insert("delivery".to_string(), Value::from("none"));
        }
    }
    let mut payload = Map::new();
    let failed = st
        .results
        .iter()
        .filter(|r| r.get("ok") != Some(&Value::from(true)))
        .count();
    let launch_failed = hidden_launch_requested && !hidden_created;
    payload.insert("ok".to_string(), Value::from(failed == 0 && !launch_failed));
    payload.insert("failed".to_string(), Value::from(failed as i64));
    payload.insert(
        "results".to_string(),
        Value::from(
            st.results
                .into_iter()
                .map(Value::Object)
                .collect::<Vec<_>>(),
        ),
    );
    payload.insert("total_ms".to_string(), Value::from(py_round_n(total_ms, 3)));
    if settle_n != 0 {
        payload.insert("settle_requested_ms".to_string(), Value::from(settle_n));
        payload.insert("settle_ms".to_string(), Value::from(settle_applied));
    }
    payload.insert("sendinput_calls".to_string(), Value::from(st.calls));
    payload.insert(
        "sendinput_ms".to_string(),
        Value::from(py_round_n(st.sendinput_ms, 3)),
    );
    payload.insert("events".to_string(), Value::from(st.events));
    payload.insert("clipboard".to_string(), Value::Object(clip.to_map()));
    payload.insert("focus_before".to_string(), Value::from(focus_before));
    payload.insert("focus_after".to_string(), Value::from(focus_after));
    if focus_guard {
        payload.insert("focus_restored".to_string(), Value::from(focus_restored));
        payload.insert(
            "foregroundRestored".to_string(),
            foreground_restored.map(Value::from).unwrap_or(Value::Null),
        );
        if let Some(r) = focus_guard_refusal {
            payload.insert("focus_guard_error".to_string(), Value::from(r));
        }
    }
    let cursor_after = cursor_now();
    payload.insert(
        "cursorMoved".to_string(),
        Value::from(cursor_used && cursor_mid != cursor_before),
    );
    payload.insert(
        "cursorRestored".to_string(),
        cursor_restored.map(Value::from).unwrap_or(Value::Null),
    );
    // One assembler, one meaning: cursorUnchanged is "this call did not move
    // the pointer", not raw position equality. Raw positions stay above.
    let pointer_facts =
        crate::no_steal::assemble_pointer_facts(crate::no_steal::PointerEvidence::from_payload(
            &payload,
            Some(cursor_before),
            Some(cursor_after),
            tick_before,
            crate::no_steal::input_tick(),
            delivery_mark.overlapped(),
        ));
    payload.insert(
        "cursorUnchanged".to_string(),
        Value::from(crate::no_steal::pointer_cursor_unchanged(pointer_facts)),
    );
    payload.insert(
        "foregroundUnchanged".to_string(),
        Value::from(fg_now() == focus_before),
    );
    if relock_state.retargets > 0 {
        payload.insert(
            "retargets".to_string(),
            Value::from(relock_state.retargets as i64),
        );
    }
    if let Some(failed_at) = failed_retarget_index {
        payload.insert("retarget_failed".to_string(), Value::from(true));
        payload.insert(
            "retarget_failed_index".to_string(),
            Value::from(failed_at as i64),
        );
    }
    if let Some(l) = &target_lock {
        payload.insert("target_locked".to_string(), Value::from(l.hwnd));
        payload.insert("target_pid".to_string(), Value::from(l.pid as i64));
        payload.insert("target_exe".to_string(), Value::from(l.exe.clone()));
        payload.insert("target_spec".to_string(), Value::from(l.spec.describe()));
        if let Some(id) = &l.app_id {
            payload.insert("appId".to_string(), Value::from(id.clone()));
        }
        if let Some(h) = &l.host {
            payload.insert("hostHwnd".to_string(), Value::from(h.hwnd));
        }
    }
    if bg_mode {
        payload.insert(
            "background_note".to_string(),
            Value::from(format!(
                "{BG_NOTE} The target window was never activated, focused, or raised."
            )),
        );
        payload.insert("posted_messages".to_string(), Value::from(posted_total));
        payload.insert(
            "relocks".to_string(),
            Value::from(relock_state.attempts as i64),
        );
        payload.insert("relocked".to_string(), Value::from(relock_state.relocked));
        if let Some(be) = bg_error {
            payload.insert("background_error".to_string(), Value::from(be));
        }
    }
    if let Some(hd) = hidden_meta {
        payload.insert("hidden_desktop".to_string(), Value::Object(hd));
    }
    let text = crate::py_dumps(&Value::Object(payload));
    match hidden_png {
        Some(png) if !png.is_empty() => crate::wrapped_text_with_image(
            &text,
            &base64::engine::general_purpose::STANDARD.encode(&png),
            "image/png",
        ),
        _ => wrapped_text(&text),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::no_steal::{
        assemble_pointer_facts, classify_pointer, delivery_mark, input_tick, pointer_test_decision,
        PointerAttribution, PointerEvidence, PointerFacts, PointerTestDecision,
    };

    /// The one production assembler, called with the payload the tool published.
    fn pointer_facts(
        payload: &Value,
        cursor_before: (i64, i64),
        tick_before: Option<u32>,
        mark: crate::no_steal::DeliveryMark,
    ) -> PointerFacts {
        assemble_pointer_facts(PointerEvidence::from_payload(
            payload.as_object().expect("payload object"),
            Some(cursor_before),
            Some(cursor_now()),
            tick_before,
            input_tick(),
            mark.overlapped(),
        ))
    }

    /// Assert the observed attribution BEFORE a skip can be returned. An
    /// unasserted skip is a hole, so the allowed set comes from the caller.
    fn decide_or_skip(
        scope: &str,
        facts: PointerFacts,
        allowed: &[PointerAttribution],
    ) -> Option<PointerAttribution> {
        let attribution = classify_pointer(facts);
        let detail = facts.describe();
        eprintln!(
            "{scope}: observed attribution={} {detail}",
            attribution.as_str()
        );
        assert!(
            allowed.contains(&attribution),
            "{scope}: unexpected attribution {}; {detail}",
            attribution.as_str()
        );
        match pointer_test_decision(facts) {
            PointerTestDecision::Skip(reason) => {
                eprintln!("SKIP {scope}: {reason}; {detail}");
                None
            }
            PointerTestDecision::Fail(reason) => {
                panic!(
                    "{scope}: {reason}; {detail}, attribution={}",
                    attribution.as_str()
                )
            }
            PointerTestDecision::Proceed => Some(attribution),
        }
    }

    #[test]
    fn key_name_errors_name_the_argument_and_the_valid_set() {
        for (action, arg, got) in [
            (serde_json::json!({"type": "key"}), "name", ""),
            (
                serde_json::json!({"type": "key", "name": "F99"}),
                "name",
                "F99",
            ),
            (
                serde_json::json!({"type": "hotkey", "keys": []}),
                "keys[]",
                "",
            ),
            (
                serde_json::json!({"type": "hotkey", "keys": ["ctrl", "F99"]}),
                "keys[]",
                "F99",
            ),
        ] {
            let payload = sc(&do_burst(&DoArgs::new(&[action])));
            let r = &payload["results"][0];
            assert_eq!(r["code"], Value::from(BAD_KEY_NAME), "{r}");
            assert_eq!(r["arg"], Value::from(arg), "{r}");
            let error = r["error"].as_str().unwrap_or_default();
            assert!(error.contains(arg), "{error}");
            assert!(
                error.contains("enter") && error.contains("return"),
                "{error}"
            );
            assert!(error.contains(got), "{error}");
            assert!(!error.contains("unknown key name"), "{error}");
        }
        println!("KEY_NAME_ERROR_OK code={BAD_KEY_NAME} arg=name|keys[]");
    }

    #[test]
    fn relock_helper_attempts_once_and_reports_success() {
        let mut state = RelockState::default();
        let mut calls = 0;
        let first = relock_after_gone(&mut state, crate::target::GONE, || {
            calls += 1;
            true
        });
        let second = relock_after_gone(&mut state, crate::target::GONE, || {
            calls += 1;
            true
        });
        assert!(first && state.relocked && state.attempts == 1 && calls == 1);
        assert!(!second && state.attempts == 1 && calls == 1, "exactly once");
        let mut other = RelockState::default();
        assert!(!relock_after_gone(&mut other, "target_gone", || false));
        assert_eq!(other.attempts, 1, "a failed attempt is still consumed");
        println!("RELOCK_ONCE_OK attempts=1 calls=1");
    }

    #[test]
    fn dry_run_selects_sendinput_only_with_the_foreground_opt_in() {
        let _g = crate::fixture::desktop();
        let fx = crate::fixture::Fixture::private();
        let target = serde_json::json!({"hwnd": fx.hwnd_i64()});
        for (delivery, allow, want) in [
            ("auto", false, "posted"),
            ("sendinput", false, "posted"),
            ("auto", true, "posted"),
            ("sendinput", true, "sendinput"),
        ] {
            let actions = [serde_json::json!({
                "type": "key", "name": "a", "delivery": delivery, "verify": false
            })];
            let out = do_burst(&DoArgs {
                dry_run: true,
                target: Some(target.clone()),
                allow_foreground: allow,
                ..DoArgs::new(&actions)
            });
            let payload = sc(&out);
            let r = &payload["results"][0];
            if delivery == "sendinput" && !allow {
                assert_eq!(
                    r["code"],
                    Value::from(crate::gate::NO_FOREGROUND_POLICY),
                    "{r}"
                );
                continue;
            }
            assert_eq!(r["delivery"], Value::from(want), "{r}");
            assert_eq!(
                r["delivered"],
                Value::from("none"),
                "dry run delivers nothing: {r}"
            );
        }
        assert_eq!(
            sc(&do_burst(&DoArgs::dry(&[serde_json::json!({
                "type": "type", "text": "hi", "delivery": "sendinput"
            })])))["results"][0]["code"],
            Value::from(crate::gate::NO_FOREGROUND_POLICY),
            "no target never buys real input"
        );
        println!("DELIVERY_SELECTION_OK posted-default sendinput-opt-in");
    }

    #[test]
    fn type_verify_reports_changed_and_bbox_fields() {
        let _g = crate::fixture::desktop();
        let fx = crate::fixture::Fixture::private();
        let target = serde_json::json!({"hwnd": fx.hwnd_i64()});
        let out = do_burst(&DoArgs {
            target: Some(target.clone()),
            ..DoArgs::new(&[serde_json::json!({
                "type": "type", "text": "hi", "verify": true
            })])
        });
        let payload = sc(&out);
        let r = &payload["results"][0];
        assert_eq!(r["ok"], Value::from(true), "{r}");
        assert_eq!(r["delivered"], Value::from("posted"), "{r}");
        assert_eq!(
            r["effect"],
            Value::from("unchanged"),
            "fixture swallows chars: {r}"
        );
        assert_eq!(r["changed"], Value::from(0), "{r}");
        assert!(r["bbox"].is_null(), "{r}");
        let plain = sc(&do_burst(&DoArgs {
            target: Some(target),
            ..DoArgs::new(&[serde_json::json!({
                "type": "type", "text": "hi", "verify": false
            })])
        }));
        assert_eq!(plain["results"][0]["effect"], Value::from("unverified"));
        assert!(plain["results"][0].get("changed").is_none());
        println!("TYPE_VERIFY_OK changed=0 bbox=null");
    }

    #[test]
    fn postcondition_timeout_is_typed_effect_unverified() {
        let mut m = Map::new();
        m.insert("ok".to_string(), Value::from(true));
        m.insert("effect".to_string(), Value::from("unverified"));
        apply_postcondition(&mut m, false, 2000.0);
        assert_eq!(m.get("ok"), Some(&Value::from(false)));
        assert_eq!(
            m.get("code").and_then(Value::as_str),
            Some("effect_unverified")
        );
        assert_eq!(
            m.get("effect").and_then(Value::as_str),
            Some("effect_unverified")
        );
        assert!(m
            .get("next_action")
            .and_then(Value::as_str)
            .is_some_and(|s| s.contains("auto_postcondition:false")));
        assert_eq!(
            m.get("postcondition").and_then(|p| p.get("satisfied")),
            Some(&Value::from(false))
        );
    }

    #[test]
    fn posted_click_auto_postcondition_runs_stable_wait() {
        let _g = crate::fixture::desktop();
        let fx = crate::fixture::Fixture::private();
        let out = do_burst(&DoArgs {
            target: Some(serde_json::json!({"hwnd": fx.hwnd_i64()})),
            auto_postcondition: true,
            ..DoArgs::new(&[serde_json::json!({"type": "click", "x": 20, "y": 90})])
        });
        let r = sc(&out)["results"][0].clone();
        assert!(
            r.get("postcondition").is_some(),
            "posted click must carry a postcondition: {r}"
        );
        assert_eq!(r["postcondition"]["kind"], Value::from("stable"));
        assert!(
            r["effect"]
                .as_str()
                .is_some_and(|e| e.contains("unverified")),
            "raw click effect is never promoted to verified: {r}"
        );
        println!("POSTCONDITION_OK ok={}", r["ok"]);
    }

    #[test]
    fn click_reply_echoes_the_resolved_client_point() {
        let _g = crate::fixture::desktop();
        let fx = crate::fixture::Fixture::private();
        let out = do_burst(&DoArgs {
            target: Some(serde_json::json!({"hwnd": fx.hwnd_i64()})),
            ..DoArgs::new(&[serde_json::json!({
                "type": "click", "x": 20, "y": 90
            })])
        });
        let r = sc(&out)["results"][0].clone();
        assert_eq!(r["point"], serde_json::json!([20, 90]), "{r}");
        assert_eq!(r["coordSpace"], Value::from("client"), "{r}");
        assert_eq!(r["delivery"], Value::from("posted"), "{r}");
        println!("CLICK_ECHO_OK point=[20,90] coordSpace=client");
    }

    #[test]
    fn scroll_and_drag_verify_report_changed_fields() {
        let _g = crate::fixture::desktop();
        let fx = crate::fixture::Fixture::private();
        let target = serde_json::json!({"hwnd": fx.hwnd_i64()});
        for action in [
            serde_json::json!({"type": "scroll", "x": 100, "y": 180, "verify": true}),
            serde_json::json!({"type": "drag", "from": [20, 140], "to": [60, 140], "verify": true}),
        ] {
            let out = do_burst(&DoArgs {
                target: Some(target.clone()),
                ..DoArgs::new(&[action])
            });
            let r = sc(&out)["results"][0].clone();
            assert_eq!(r["ok"], Value::from(true), "{r}");
            assert!(r["changed"].is_i64(), "{r}");
            assert!(r.get("bbox").is_some(), "{r}");
            assert!(
                matches!(r["effect"].as_str(), Some("changed" | "unchanged")),
                "{r}"
            );
        }
        println!("SCROLL_DRAG_VERIFY_OK changed+bbox");
    }

    #[test]
    fn target_gone_relocks_at_most_once_and_reports_attempts() {
        let _g = crate::fixture::desktop();
        let fx = crate::fixture::Fixture::private();
        let hwnd = fx.hwnd_i64();
        let closer = std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(120));
            unsafe {
                PostMessageW(hwnd as HWND, WM_CLOSE, 0, 0);
            }
        });
        let actions = [
            serde_json::json!({"type": "wait", "ms": 1}),
            serde_json::json!({"type": "wait", "ms": 400}),
            serde_json::json!({"type": "type", "text": "x", "verify": false}),
            serde_json::json!({"type": "type", "text": "y", "verify": false}),
        ];
        let out = do_burst(&DoArgs {
            target: Some(serde_json::json!({"hwnd": hwnd})),
            ..DoArgs::new(&actions)
        });
        let _ = closer.join();
        let payload = sc(&out);
        let results = payload["results"].as_array().unwrap();
        assert_eq!(results[0]["ok"], Value::from(true), "{results:?}");
        assert_eq!(results[1]["ok"], Value::from(true), "{results:?}");
        assert_eq!(
            results[2]["code"],
            Value::from(crate::target::GONE),
            "{results:?}"
        );
        assert_eq!(results[2]["relocked"], Value::from(false), "{results:?}");
        assert_eq!(results[2]["relock_attempts"], Value::from(1), "{results:?}");
        assert_eq!(
            results[3]["relock_attempts"],
            Value::from(1),
            "no second attempt: {results:?}"
        );
        assert_eq!(payload["relocks"], Value::from(1), "{payload}");
        println!("RELOCK_ONCE_OK attempts=1 relocked=false");
    }

    /// The injection-time guard is pure: only the locked hwnd may receive
    /// real keyboard input, and a zero lock never matches any foreground.
    #[test]
    fn sendinput_target_guard_refuses_every_foreground_but_the_lock() {
        assert!(sendinput_target_ok(42, 42).is_ok());
        for (locked, foreground) in [(42, 7), (0, 42), (0, 0), (42, 0)] {
            let e = sendinput_target_ok(locked, foreground).expect_err("must refuse");
            assert!(e.starts_with(TARGET_NOT_FOREGROUND), "{e}");
        }
    }

    /// A queued pointer event is dropped, never sent, when the guard no
    /// longer resolves to the locked target at flush time. No window is
    /// created and no hardware input is injected.
    #[test]
    fn flush_drops_queued_pointer_input_when_the_lock_is_stale() {
        let mut st = Burst {
            pending: Vec::new(),
            marked: Vec::new(),
            results: Vec::new(),
            calls: 0,
            events: 0,
            sendinput_ms: 0.0,
            flush_uipi: false,
            real: Some(RealInput {
                dry_run: false,
                target: 0,
                points: vec![(1, 2)],
                queued: vec![mouse_at(1, 2, 0, 0)],
                moves: 0,
            }),
        };
        let (_, err) = st.flush();
        assert!(
            err.as_ref()
                .is_some_and(|e| e.starts_with(crate::gate::POINT_NOT_TARGET)),
            "a stale lock must refuse with point_not_target: {err:?}"
        );
        assert_eq!(st.calls, 0, "no SendInput call");
        assert_eq!(st.events, 0, "no event injected");
    }

    /// Stub resolver for the pure point guard: no window is created and no
    /// API is called, so the decision is tested without a desktop.
    fn owner(hit: i64, root: i64, inside: bool, descendant: bool) -> PointOwner {
        PointOwner {
            hit,
            root,
            inside_target_rect: inside,
            descendant,
            actual: format!("hwnd={hit} class=Other title=Other pid=9"),
        }
    }

    #[test]
    fn point_guard_accepts_only_the_locked_window_or_its_descendants() {
        let target = 4242;
        // The target itself, and a child inside it, are both deliverable.
        assert!(
            point_guard(target, "click", 10, 20, &owner(target, target, true, false)).is_ok(),
            "a point on the locked window must be deliverable"
        );
        assert!(
            point_guard(target, "click", 10, 20, &owner(9001, target, true, true)).is_ok(),
            "a descendant inside the target must be deliverable"
        );
        // Outside the target's rect: same typed refusal, even at the same hit.
        let e = point_guard(
            target,
            "click",
            10,
            20,
            &owner(target, target, false, false),
        )
        .expect_err("a point outside the rect must be refused");
        assert_eq!(e.code, crate::gate::POINT_NOT_TARGET);
        assert!(e.text().contains("(10,20)"), "{}", e.text());
        assert!(e.text().contains("hwnd=4242"), "{}", e.text());
        // Someone else's top-level window wins the point: refuse, name it.
        let e = point_guard(target, "click", 30, 40, &owner(7777, 7777, true, false))
            .expect_err("another window under the point must be refused");
        assert_eq!(e.code, crate::gate::POINT_NOT_TARGET);
        assert!(
            e.text().contains("hwnd=7777 class=Other"),
            "the refusal must name the actual window: {}",
            e.text()
        );
    }

    #[test]
    fn abs_pointer_events_carry_virtualdesk_on_every_click_event() {
        assert_ne!(ABS_MOVE_FLAGS & MOUSEEVENTF_ABSOLUTE, 0);
        assert_ne!(ABS_MOVE_FLAGS & MOUSEEVENTF_VIRTUALDESK, 0);
        // A click's move, button-down and button-up all carry the absolute
        // virtual-desktop flags, so a secondary monitor lands correctly.
        let seq = click_inputs(100, 200, "click", "left", 2).expect("click INPUTs");
        assert_eq!(seq.len(), 5, "move + two down/up pairs");
        for (k, input) in seq.iter().enumerate() {
            let flags = unsafe { input.Anonymous.mi }.dwFlags;
            assert_ne!(
                flags & MOUSEEVENTF_ABSOLUTE,
                0,
                "event {k} must be absolute"
            );
            assert_ne!(
                flags & MOUSEEVENTF_VIRTUALDESK,
                0,
                "event {k} must use the virtual desktop, not the primary monitor"
            );
        }
        assert_ne!(
            unsafe { seq[0].Anonymous.mi }.dwFlags & MOUSEEVENTF_MOVE,
            0,
            "the first event positions the pointer"
        );
        assert_ne!(
            unsafe { seq[1].Anonymous.mi }.dwFlags & MOUSEEVENTF_LEFTDOWN,
            0,
            "the second event presses the button"
        );
        assert_ne!(
            unsafe { seq[4].Anonymous.mi }.dwFlags & MOUSEEVENTF_LEFTUP,
            0,
            "the last event releases the button"
        );
    }

    /// Raw Win32 writer for the over-cap case: the production writer
    /// correctly refuses >1 MiB, so the test seeds the clipboard itself to
    /// prove the READER reports truncation honestly.
    fn clip_write_raw_over_cap(text: &str) {
        unsafe {
            let units: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
            let h = GlobalAlloc(GMEM_MOVEABLE, units.len() * 2);
            assert!(!h.is_null(), "GlobalAlloc failed");
            let p = GlobalLock(h) as *mut u16;
            assert!(!p.is_null(), "GlobalLock failed");
            std::ptr::copy_nonoverlapping(units.as_ptr(), p, units.len());
            GlobalUnlock(h);
            assert_ne!(
                OpenClipboard(std::ptr::null_mut()),
                0,
                "OpenClipboard failed"
            );
            assert_ne!(EmptyClipboard(), 0, "EmptyClipboard failed");
            assert!(
                !SetClipboardData(13, h).is_null(),
                "SetClipboardData failed"
            );
            CloseClipboard();
        }
    }

    /// The 1 MiB read cap is honest: the action result now reports the
    /// original character count and whether the returned text was cut.
    #[test]
    fn clipboard_get_over_cap_reports_truncated_and_original_chars() {
        let _lock = clip_test_lock();
        let _owner = ClipboardOwnerGuard(clip_snapshot_retry());
        let chars = MAX_CLIP_CHARS + 7;
        clip_write_raw_over_cap(&"x".repeat(chars));
        let payload = do_burst_clip_retry(&DoArgs::new(&[serde_json::json!({
            "type": "clipboard_get"
        })]));
        let first = &payload["results"][0];
        assert_eq!(first["ok"], Value::from(true), "{first}");
        assert_eq!(first["truncated"], Value::from(true), "{first}");
        assert_eq!(first["chars"], Value::from(chars as i64), "{first}");
        assert_eq!(
            first["text"].as_str().unwrap_or("").chars().count(),
            MAX_CLIP_CHARS,
            "the returned text stays capped at 1 MiB"
        );
    }

    #[test]
    fn cursor_restore_defaults_to_true_and_can_be_opted_out() {
        let args = DoArgs::new(&[]);
        assert!(args.cursor_restore, "restore is opt-out, not opt-in");
        let opted_out = DoArgs {
            cursor_restore: false,
            ..DoArgs::new(&[])
        };
        assert!(!opted_out.cursor_restore);
        // A dry-run burst never injects, so there is nothing to restore.
        let out = do_burst(&DoArgs {
            dry_run: true,
            allow_cursor: true,
            ..DoArgs::new(&[serde_json::json!({"type": "move", "x": 1, "y": 1})])
        });
        let payload = sc(&out);
        assert_eq!(payload["cursorRestored"], Value::Null);
        assert_eq!(payload["cursorMoved"], Value::from(false));
        assert_eq!(payload["cursorUnchanged"], Value::from(true));
    }

    #[test]
    fn a_point_outside_the_target_names_the_actual_window_and_injects_nothing() {
        let _g = crate::fixture::desktop();
        let fx = crate::fixture::Fixture::private();
        // The fixture is created offscreen, so a screen point derived from a
        // client coordinate cannot land on it. dry_run proves the refusal
        // happens before any injection would.
        let out = do_burst(&DoArgs {
            dry_run: true,
            allow_cursor: true,
            target: Some(serde_json::json!({ "hwnd": fx.hwnd_i64() })),
            ..DoArgs::new(&[serde_json::json!({"type": "move", "x": 1000, "y": 1000})])
        });
        let payload = sc(&out);
        let first = &payload["results"][0];
        assert_eq!(first["ok"], Value::from(false), "{first}");
        assert_eq!(first["code"], Value::from("point_not_target"), "{first}");
        assert!(
            first["error"]
                .as_str()
                .unwrap_or("")
                .contains("point guard"),
            "the refusal must name the guard: {first}"
        );
        assert_eq!(payload["sendinput_calls"], Value::from(0));
        assert_eq!(payload["events"], Value::from(0));
    }

    /// LIVE (ignored): create a visible test window, move the real pointer
    /// inside it with the flag, then assert the move happened and the entry
    /// pointer was restored. Run only on an interactive Windows desktop with
    /// `cargo test -p desktop-engine live_allow_cursor_moves_and_restores_pointer -- --ignored`.
    #[test]
    #[ignore = "needs an interactive Windows desktop and moves the real pointer"]
    fn live_allow_cursor_moves_and_restores_pointer() {
        let _g = crate::fixture::desktop();
        let fx = crate::fixture::Fixture::private();
        let hwnd = fx.hwnd_i64();
        unsafe {
            SetWindowPos(
                hwnd as HWND,
                HWND_TOPMOST,
                200,
                160,
                400,
                300,
                SWP_NOACTIVATE | SWP_SHOWWINDOW,
            );
        }
        std::thread::sleep(Duration::from_millis(100));
        let (sx, sy) = crate::target::client_point_to_screen(hwnd, 200, 150)
            .expect("ClientToScreen on the visible test window");
        let before = cursor_now();
        let out = do_burst(&DoArgs {
            allow_cursor: true,
            target: Some(serde_json::json!({ "hwnd": hwnd })),
            ..DoArgs::new(&[serde_json::json!({"type": "move", "x": 200, "y": 150})])
        });
        let payload = sc(&out);
        let first = &payload["results"][0];
        assert_eq!(first["ok"], Value::from(true), "real move failed: {first}");
        assert_eq!(first["delivered"], Value::from("cursor"), "{first}");
        assert_eq!(payload["cursorMoved"], Value::from(true), "{payload}");
        assert_eq!(payload["cursorRestored"], Value::from(true), "{payload}");
        assert_eq!(
            cursor_now(),
            before,
            "the entry pointer must be restored (the test moved it to {sx},{sy})"
        );
    }

    /// The one geometry gate (pure): a rect with no area is refused, never
    /// turned into a "centre". On the pre-fix tree `[0,0,0,0]` fed straight
    /// into `screen_point_to_client` and produced a real client point.
    #[test]
    fn element_geometry_gate_refuses_empty_rects() {
        let mut e = Map::new();
        e.insert(
            "rect".to_string(),
            Value::from(vec![
                Value::from(0),
                Value::from(0),
                Value::from(0),
                Value::from(0),
            ]),
        );
        assert_eq!(element_rect_centre(&e), Err(RectRefusal::Offscreen));
        e.insert(
            "rect".to_string(),
            Value::from(vec![
                Value::from(10),
                Value::from(10),
                Value::from(-5),
                Value::from(20),
            ]),
        );
        assert_eq!(element_rect_centre(&e), Err(RectRefusal::Offscreen));
        let bare = Map::new();
        assert_eq!(element_rect_centre(&bare), Err(RectRefusal::Offscreen));
        let msg = rect_refusal_message(&bare, RectRefusal::Offscreen);
        assert!(msg.starts_with("offscreen_element: "), "{msg}");
        assert!(msg.contains("scroll it into view"), "{msg}");
        assert!(msg.contains("invoke"), "{msg}");
        e.insert(
            "rect".to_string(),
            Value::from(vec![
                Value::from(100),
                Value::from(200),
                Value::from(40),
                Value::from(20),
            ]),
        );
        assert_eq!(element_rect_centre(&e), Ok((120, 210)));
    }

    /// The same gate through a real burst: an element whose rect has no area
    /// is refused with `offscreen_element` and nothing is delivered. On the
    /// pre-fix tree this call posted a button at the target's client origin
    /// (`msg_counts().0 == 1`), which is the wrong click the guard closes.
    #[test]
    fn click_on_an_element_without_a_rect_is_refused_and_never_posts() {
        let _g = crate::fixture::desktop();
        let fx = crate::fixture::Fixture::private();
        let hwnd = fx.hwnd_i64();
        let (fp, rect) = {
            let m = element_model(fx.hwnd(), crate::UIA_DEPTH_LIMIT, 0);
            let e = m
                .entries
                .iter()
                .find(|e| entry_str(e, "name") == "Page up")
                .expect("trackbar Page up button must be listed");
            (
                entry_str(e, "fp"),
                e.get("rect").cloned().unwrap_or(Value::Null),
            )
        };
        crate::fixture::reset_msg_counts();
        let actions = vec![
            serde_json::json!({"type": "click", "element": "name:Page up", "index": 0, "button": "right", "expect_fp": fp}),
        ];
        let out = do_burst(&DoArgs {
            target: Some(serde_json::json!({ "hwnd": hwnd })),
            ..DoArgs::new(&actions)
        });
        let payload = sc(&out);
        let r = payload["results"][0].clone();
        assert_eq!(r["ok"], Value::from(false), "refused, not clicked: {r}");
        assert_eq!(r["code"], Value::from("offscreen_element"), "{r}");
        let err = r["error"].as_str().unwrap_or("");
        assert!(err.contains("scroll it into view"), "names the fix: {err}");
        assert_ne!(
            r["via"],
            Value::from("posted-click"),
            "no click may be posted: {r}"
        );
        let (down, up, ..) = crate::fixture::msg_counts();
        assert_eq!((down, up), (0, 0), "no button message may be delivered");
        assert_eq!(
            payload["sendinput_calls"],
            Value::from(0),
            "no synthetic input may be sent"
        );
        println!("OFFSCREEN_CLICK_REFUSED_OK code=offscreen_element posts=0 rect={rect}");
    }

    /// Dry-run honesty: a dry run must report the refusal the live path
    /// gives. It used to return `ok:true` for an element the live click
    /// refuses with `offscreen_element`, so a caller who dry-ran a burst got a
    /// green light for a click that could never land.
    #[test]
    fn dry_run_click_on_an_element_without_a_rect_is_refused_like_the_live_path() {
        let _g = crate::fixture::desktop();
        let fx = crate::fixture::Fixture::private();
        let hwnd = fx.hwnd_i64();
        let fp = {
            let m = element_model(fx.hwnd(), crate::UIA_DEPTH_LIMIT, 0);
            let e = m
                .entries
                .iter()
                .find(|e| entry_str(e, "name") == "Page up")
                .expect("trackbar Page up button must be listed");
            entry_str(e, "fp")
        };
        let actions = vec![
            serde_json::json!({"type": "click", "element": "name:Page up", "index": 0, "button": "right", "expect_fp": fp}),
        ];
        let out = do_burst(&DoArgs {
            dry_run: true,
            target: Some(serde_json::json!({ "hwnd": hwnd })),
            ..DoArgs::new(&actions)
        });
        let payload = sc(&out);
        let r = payload["results"][0].clone();
        assert_eq!(
            r["ok"],
            Value::from(false),
            "a dry run must not report a click the live path would refuse: {r}"
        );
        assert_eq!(r["code"], Value::from("offscreen_element"), "{r}");
        assert_ne!(
            r["via"],
            Value::from("posted-click"),
            "no click may be claimed: {r}"
        );
        assert_eq!(
            payload["sendinput_calls"],
            Value::from(0),
            "a dry run sends nothing either way"
        );
        println!("OFFSCREEN_CLICK_DRY_RUN_REFUSED_OK code=offscreen_element");
    }

    /// Focus_window lock: a `hwnd` that names a window is refused with
    /// the POLICY code (`no_foreground_policy`) ÔÇö focusing IS taking the
    /// foreground, and the gate fires before anything else. No window is
    /// touched, recycled handle or not.
    #[test]
    fn focus_window_refuses_with_the_policy_code() {
        let _g = crate::fixture::desktop();
        let fx = crate::fixture::Fixture::private();
        let hwnd = fx.hwnd_i64();
        let actions = vec![serde_json::json!({"type": "focus_window", "hwnd": hwnd})];
        let out = do_burst(&DoArgs::new(&actions));
        let outer: Value = serde_json::from_str(&out).expect("outer frame");
        let payload = outer["structuredContent"].clone();
        let first = payload["results"][0].clone();
        assert_eq!(
            first.get("ok"),
            Some(&Value::from(false)),
            "nothing may be focused: {first}"
        );
        assert_eq!(
            first.get("code"),
            Some(&Value::from("no_foreground_policy")),
            "the refusal must carry the policy code: {first}"
        );
        assert_eq!(
            payload["focus_before"], payload["focus_after"],
            "a refused focus must not change the foreground window"
        );
    }

    fn burst_first(actions: &[Value]) -> Map<String, Value> {
        let out = do_burst(&DoArgs::dry(actions));
        let outer: Value = serde_json::from_str(&out).expect("outer frame");
        let payload = outer
            .get("structuredContent")
            .cloned()
            .expect("structuredContent is the payload object");
        let results = payload
            .get("results")
            .and_then(|r| r.as_array())
            .expect("results");
        results
            .first()
            .and_then(|r| r.as_object())
            .expect("first result")
            .clone()
    }

    #[test]
    fn click_count_bound_rejected_before_posting() {
        let _g = crate::fixture::desktop();
        let fx = crate::fixture::Fixture::private();
        let hwnd = fx.hwnd_i64();
        crate::fixture::reset_msg_counts();
        let out = do_burst(&DoArgs {
            target: Some(serde_json::json!({ "hwnd": hwnd })),
            ..DoArgs::new(&[serde_json::json!({"type": "click", "count": 101, "x": 5, "y": 5})])
        });
        let payload = sc(&out);
        let first = &payload["results"][0];
        assert_eq!(first.get("ok"), Some(&Value::from(false)));
        let err = first.get("error").and_then(|e| e.as_str()).unwrap_or("");
        assert!(
            err.contains("absurd"),
            "count error should name the bound, got: {err}"
        );
        let (down, up, ..) = crate::fixture::msg_counts();
        assert_eq!((down, up), (0, 0), "no button message may be delivered");
    }

    #[test]
    fn click_count_sane_passes_dry_run() {
        let _g = crate::fixture::desktop();
        let fx = crate::fixture::Fixture::private();
        let hwnd = fx.hwnd_i64();
        let out = do_burst(&DoArgs {
            dry_run: true,
            target: Some(serde_json::json!({ "hwnd": hwnd })),
            ..DoArgs::new(&[serde_json::json!({"type": "click", "count": 2, "x": 5, "y": 5})])
        });
        let payload = sc(&out);
        assert_eq!(payload["results"][0].get("ok"), Some(&Value::from(true)));
    }

    fn burst_payload(actions: &[Value]) -> Map<String, Value> {
        let out = do_burst(&DoArgs::dry(actions));
        let outer: Value = serde_json::from_str(&out).expect("outer frame");
        outer
            .get("structuredContent")
            .and_then(|v| v.as_object())
            .expect("structuredContent is the payload object")
            .clone()
    }

    #[test]
    fn vk_of_reports_shift_from_layout_high_byte() {
        assert_eq!(vk_of("A"), Ok(KeyCode::Vk(0x41, true)));
        assert_eq!(vk_of("!"), Ok(KeyCode::Vk(0x31, true)));
        assert_eq!(vk_of("+"), Ok(KeyCode::Vk(0xBB, true)));
        assert_eq!(vk_of("a"), Ok(KeyCode::Vk(0x41, false)));
        assert_eq!(vk_of("1"), Ok(KeyCode::Vk(0x31, false)));
        assert_eq!(vk_of("="), Ok(KeyCode::Vk(0xBB, false)));
        assert_eq!(vk_of("enter"), Ok(KeyCode::Vk(0x0D, false)));
        assert_eq!(vk_of("F5"), Ok(KeyCode::Vk(0x74, false)));
        assert!(vk_of("not_a_key_xyz").is_err());
    }

    /// Posted-key lParam assembly: Space is the proven pair
    /// (down `0x00390001`, up `0xC0390001`); F5 carries scan `0x3F` with no
    /// extended bit; Right-arrow sets the extended bit; Alt selects the
    /// SYSKEY variants.
    #[test]
    fn posted_key_lparam_assembly() {
        assert_eq!(posted_key_lparam(0x20, false, false) as u32, 0x00390001);
        assert_eq!(posted_key_lparam(0x20, true, false) as u32, 0xC0390001);
        assert!(!is_extended_vk(0x74));
        assert_eq!(posted_key_lparam(0x74, false, false) as u32, 0x003F0001);
        assert_eq!(posted_key_lparam(0x74, true, false) as u32, 0xC03F0001);
        assert!(is_extended_vk(0x27));
        let down = posted_key_lparam(0x27, false, false) as u32;
        assert_ne!(down & (1 << 24), 0, "extended bit must be set: {down:#x}");
        let up = posted_key_lparam(0x27, true, false) as u32;
        assert_ne!(up & (1 << 24), 0, "extended bit survives key-up: {up:#x}");
        assert_ne!(up & (1 << 30), 0);
        assert_ne!(up & (1 << 31), 0);
        let down = posted_key_lparam(0x41, false, false) as u32;
        assert_eq!(down & (1 << 29), 0);
        let down = posted_key_lparam(0x41, false, true) as u32;
        assert_ne!(down & (1 << 29), 0, "Alt sets the context code: {down:#x}");
        assert_eq!(posted_key_downs(&KeyCode::Vk(0x12, false))[0].0, 0x0104);
        assert_eq!(posted_key_ups(&KeyCode::Vk(0x12, false))[0].0, 0x0105);
        assert_eq!(posted_key_downs(&KeyCode::Vk(0x41, false))[0].0, 0x0100);
        assert_eq!(posted_key_ups(&KeyCode::Vk(0x41, false))[0].0, 0x0101);
        println!("POSTED_KEY_LPARAM_OK space+f5+extended+alt-syskey");
    }

    #[test]
    fn key_shift_wraps_in_posted_order() {
        let downs = posted_key_downs(&KeyCode::Vk(0x41, true));
        assert_eq!(
            downs.iter().map(|(m, w, _)| (*m, *w)).collect::<Vec<_>>(),
            vec![(0x0100, VK_SHIFT as u64), (0x0100, 0x41)],
            "shift must wrap the key down"
        );
        let ups = posted_key_ups(&KeyCode::Vk(0x41, true));
        assert_eq!(
            ups.iter().map(|(m, w, _)| (*m, *w)).collect::<Vec<_>>(),
            vec![(0x0101, 0x41), (0x0101, VK_SHIFT as u64)],
            "shift must unwrap the key up"
        );
        let codes = [KeyCode::Vk(0x11, false), KeyCode::Vk(0x41, true)];
        let downs: Vec<(u32, u64)> = codes
            .iter()
            .flat_map(posted_key_downs)
            .map(|(m, w, _)| (m, w))
            .collect();
        assert_eq!(
            downs,
            vec![(0x0100, 0x11), (0x0100, VK_SHIFT as u64), (0x0100, 0x41)],
            "hotkey must press in order, got: {downs:?}"
        );
        let ups: Vec<(u32, u64)> = codes
            .iter()
            .rev()
            .flat_map(posted_key_ups)
            .map(|(m, w, _)| (m, w))
            .collect();
        assert_eq!(
            ups,
            vec![(0x0101, 0x41), (0x0101, VK_SHIFT as u64), (0x0101, 0x11)],
            "hotkey must release in reverse, got: {ups:?}"
        );
    }

    #[test]
    fn expand_arg_parses_state_directive() {
        assert_eq!(expand_arg(None), Ok(None));
        assert_eq!(
            expand_arg(Some(&Value::Null)),
            Ok(None),
            "explicit null state means plain activation"
        );
        assert_eq!(expand_arg(Some(&Value::from("expand"))), Ok(Some(true)));
        assert_eq!(
            expand_arg(Some(&Value::from("Collapse"))),
            Ok(Some(false)),
            "state matching is case-insensitive"
        );
        let e = expand_arg(Some(&Value::from("open"))).unwrap_err();
        assert!(
            e.contains("expand|collapse"),
            "bad state must name the accepted values, got: {e}"
        );
    }

    #[test]
    fn invoke_state_validated_before_dry_run_return() {
        let _g = crate::fixture::desktop();
        let (fx, bg) = fixture_bg();
        let _ = fx.hwnd();
        let fp = live_fp(fx.hwnd(), "name", "OK");
        let actions = vec![
            serde_json::json!({"type": "invoke", "element": "name:OK", "state": "sideways", "expect_fp": fp}),
        ];
        let (_, first) = burst_bg(&actions, &bg, true);
        assert_eq!(
            first.get("ok"),
            Some(&Value::from(false)),
            "dry-run bogus state must fail, got: {first:?}"
        );
        assert!(
            first
                .get("error")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .contains("expand|collapse"),
            "dry-run bogus state must name the accepted values, got: {first:?}"
        );
    }

    #[test]
    fn invoke_state_expand_resolves_under_dry_run() {
        let _g = crate::fixture::desktop();
        let (fx, bg) = fixture_bg();
        let _ = fx.hwnd();
        let fp = live_fp(fx.hwnd(), "name", "OK");
        let actions = vec![
            serde_json::json!({"type": "invoke", "element": "name:OK", "state": "expand", "expect_fp": fp}),
        ];
        let (_, first) = burst_bg(&actions, &bg, true);
        assert_eq!(
            first.get("ok"),
            Some(&Value::from(true)),
            "dry-run valid state must resolve, got: {first:?}"
        );
        assert_eq!(
            first.get("resolution").and_then(|v| v.as_str()),
            Some("found"),
            "dry-run valid state must report found, got: {first:?}"
        );
    }

    #[test]
    fn ref_selector_resolves_under_dry_run_with_expect_fp() {
        let _g = crate::fixture::desktop();
        let (fx, bg) = fixture_bg();
        let _ = fx.hwnd();
        let (r, _, fp) = live_ok_ref_key_fp(fx.hwnd());
        let element = format!("ref:{r}");
        let actions =
            vec![serde_json::json!({"type": "invoke", "element": element, "expect_fp": fp})];
        let (_, first) = burst_bg(&actions, &bg, true);
        assert_eq!(first.get("ok"), Some(&Value::from(true)), "{first:?}");
        assert_eq!(
            first.get("resolution").and_then(|v| v.as_str()),
            Some("found"),
            "{first:?}"
        );
    }

    #[test]
    fn key_selector_resolves_under_dry_run_with_expect_fp() {
        let _g = crate::fixture::desktop();
        let (fx, bg) = fixture_bg();
        let _ = fx.hwnd();
        let (_, key, fp) = live_ok_ref_key_fp(fx.hwnd());
        let element = format!("key:{key}");
        let actions =
            vec![serde_json::json!({"type": "invoke", "element": element, "expect_fp": fp})];
        let (_, first) = burst_bg(&actions, &bg, true);
        assert_eq!(first.get("ok"), Some(&Value::from(true)), "{first:?}");
        assert_eq!(
            first.get("resolution").and_then(|v| v.as_str()),
            Some("found"),
            "{first:?}"
        );
    }

    #[test]
    fn key_selector_with_wrong_expect_fp_is_still_stale() {
        let _g = crate::fixture::desktop();
        let (fx, bg) = fixture_bg();
        let _ = fx.hwnd();
        let (_, key, fp) = live_ok_ref_key_fp(fx.hwnd());
        let wrong = if fp == "0".repeat(16) {
            "1".repeat(16)
        } else {
            "0".repeat(16)
        };
        let element = format!("key:{key}");
        let actions =
            vec![serde_json::json!({"type": "invoke", "element": element, "expect_fp": wrong})];
        let (_, first) = burst_bg(&actions, &bg, true);
        assert_eq!(first.get("ok"), Some(&Value::from(false)), "{first:?}");
        assert_eq!(
            first.get("code").and_then(|v| v.as_str()),
            Some("stale_ref"),
            "{first:?}"
        );
        assert_eq!(
            first.get("resolution").and_then(|v| v.as_str()),
            Some("stale"),
            "{first:?}"
        );
    }

    #[test]
    fn scroll_wheel_flag_data_and_bounds() {
        assert_eq!(scroll_wheel("v", 1), Ok((M_WHEEL, 120)));
        assert_eq!(scroll_wheel("v", -3), Ok((M_WHEEL, (-360i32) as u32)));
        assert_eq!(scroll_wheel("h", 2), Ok((M_HWHEEL, 240)));
        assert_eq!(scroll_wheel("h", -1), Ok((M_HWHEEL, (-120i32) as u32)));
        assert!(scroll_wheel("x", 1).is_err());
        assert!(scroll_wheel("v", 1001).is_err());
        assert!(scroll_wheel("h", -1001).is_err());
        assert!(scroll_wheel("v", 1000).is_ok());
        assert!(scroll_wheel("h", -1000).is_ok());
        assert!(scroll_wheel("v", i64::MIN).is_err());
        assert!(scroll_wheel("h", i64::MIN).is_err());
        assert!(scroll_wheel("v", i64::MAX).is_err());
    }

    #[test]
    fn scroll_axis_h_selects_horizontal_wheel_with_target() {
        let _g = crate::fixture::desktop();
        let fx = crate::fixture::Fixture::private();
        let hwnd = fx.hwnd_i64();
        crate::fixture::reset_msg_counts();
        let out = do_burst(&DoArgs {
            target: Some(serde_json::json!({ "hwnd": hwnd })),
            ..DoArgs::new(&[
                serde_json::json!({"type": "scroll", "x": 5, "y": 5, "amount": 2, "axis": "h"}),
            ])
        });
        let payload = sc(&out);
        let results = payload["results"].as_array().expect("results");
        assert_eq!(results[0].get("ok"), Some(&Value::from(true)));
        let out = do_burst(&DoArgs {
            target: Some(serde_json::json!({ "hwnd": hwnd })),
            ..DoArgs::new(&[
                serde_json::json!({"type": "scroll", "x": 5, "y": 5, "amount": 2, "axis": "bogus"}),
            ])
        });
        let payload = sc(&out);
        assert_eq!(payload["results"][0].get("ok"), Some(&Value::from(false)));
    }

    /// Without the opt-in the pointer is never moved: every move refuses
    /// with the policy code, whatever the coordinates, and sends nothing.
    #[test]
    fn move_without_opt_in_always_refuses_with_no_cursor_policy() {
        for action in [
            serde_json::json!({"type": "move", "dx": 30000, "dy": -30000}),
            serde_json::json!({"type": "move", "x": 10, "y": 10}),
            serde_json::json!({"type": "move", "x": 10, "y": 10, "dx": 1, "dy": 1}),
            serde_json::json!({"type": "move", "dx": 5}),
        ] {
            let first = burst_first(&[action]);
            assert_eq!(first.get("ok"), Some(&Value::from(false)));
            let code = first.get("code").and_then(|c| c.as_str());
            assert!(
                code == Some("no_cursor_policy") || first.get("error").is_some(),
                "move must refuse, got: {first:?}"
            );
        }
        let p = burst_payload(&[serde_json::json!({"type": "move", "x": 10, "y": 10})]);
        assert_eq!(
            p["results"][0]["code"],
            Value::from("no_cursor_policy"),
            "move must name the rule"
        );
        assert_eq!(p.get("sendinput_calls"), Some(&Value::from(0)));
        assert_eq!(p.get("events"), Some(&Value::from(0)));
    }

    #[test]
    fn key_repeat_and_hold_post_without_event_counts() {
        let _g = crate::fixture::desktop();
        let fx = crate::fixture::Fixture::private();
        let hwnd = fx.hwnd_i64();
        let out = do_burst(&DoArgs {
            dry_run: true,
            target: Some(serde_json::json!({ "hwnd": hwnd })),
            ..DoArgs::new(&[
                serde_json::json!({"type": "key", "name": "a", "repeat": 3, "hold_ms": 10}),
            ])
        });
        let payload = sc(&out);
        let results = payload["results"].as_array().expect("results");
        assert_eq!(results[0].get("ok"), Some(&Value::from(true)));
        assert_eq!(results[0].get("delivered"), Some(&Value::from("none")));
        assert_eq!(payload.get("events"), Some(&Value::from(0)));
        assert_eq!(payload.get("sendinput_calls"), Some(&Value::from(0)));
    }

    #[test]
    fn key_hold_repeat_bounds_rejected() {
        let _g = crate::fixture::desktop();
        let fx = crate::fixture::Fixture::private();
        let hwnd = fx.hwnd_i64();
        for bad in [
            serde_json::json!({"type": "key", "name": "a", "repeat": 0}),
            serde_json::json!({"type": "key", "name": "a", "repeat": 101}),
            serde_json::json!({"type": "key", "name": "a", "hold_ms": 60001}),
            serde_json::json!({"type": "key", "name": "a", "gap_ms": 60001}),
            serde_json::json!({"type": "key", "name": "a", "hold_ms": -1}),
        ] {
            let out = do_burst(&DoArgs {
                dry_run: true,
                target: Some(serde_json::json!({ "hwnd": hwnd })),
                ..DoArgs::new(&[bad])
            });
            let payload = sc(&out);
            let first = &payload["results"][0];
            assert_eq!(
                first.get("ok"),
                Some(&Value::from(false)),
                "out-of-range hold/repeat must fail, got: {first:?}"
            );
        }
    }

    #[test]
    fn posted_key_dry_run_reports_nothing_delivered() {
        let _g = crate::fixture::desktop();
        let fx = crate::fixture::Fixture::private();
        let hwnd = fx.hwnd_i64();
        let out = do_burst(&DoArgs {
            dry_run: true,
            target: Some(serde_json::json!({ "hwnd": hwnd })),
            ..DoArgs::new(&[serde_json::json!({"type": "key", "name": "space"})])
        });
        let payload = sc(&out);
        let r = &payload["results"][0];
        assert_eq!(r["ok"], Value::from(true), "dry-run posted key: {r}");
        assert_eq!(r["delivered"], Value::from("none"), "{r}");
        assert_eq!(r["effect"], Value::from("none"), "{r}");
        assert_eq!(r["posted"], Value::from(0), "{r}");
        assert_eq!(r["dry_run"], Value::from(true), "{r}");
        assert_eq!(payload["sendinput_calls"], Value::from(0));
        assert_eq!(payload["events"], Value::from(0));
        println!("POSTED_KEY_DRY_RUN_OK delivered=none effect=none");
    }

    #[test]
    fn scroll_element_dry_run_assembles_no_wheel() {
        let _g = crate::fixture::desktop();
        let (fx, bg) = fixture_bg();
        let _ = fx.hwnd();
        let out = do_burst(&DoArgs {
            background: Some(bg),
            dry_run: true,
            ..DoArgs::new(&[
                serde_json::json!({"type": "scroll", "element": "name:OK", "axis": "h"}),
            ])
        });
        let outer: Value = serde_json::from_str(&out).expect("outer frame");
        let payload = outer
            .get("structuredContent")
            .and_then(|v| v.as_object())
            .expect("payload");
        assert_eq!(payload.get("events"), Some(&Value::from(0)));
        let first = payload
            .get("results")
            .and_then(|v| v.as_array())
            .and_then(|a| a.first())
            .expect("first result");
        assert_eq!(first.get("ok"), Some(&Value::from(true)));
    }

    #[test]
    fn scroll_element_without_pattern_is_typed() {
        let _g = crate::fixture::desktop();
        let fx = crate::fixture::Fixture::private();
        let _ = fx.hwnd();
        let model = crate::shot::element_model(fx.hwnd(), crate::UIA_DEPTH_LIMIT, 0);
        let (entry, merr, _) = match_element(&model.entries, Some(&Value::from("name:OK")), None);
        assert!(merr.is_none(), "fixture must list OK, got: {merr:?}");
        let entry = entry.expect("OK entry");
        let path = entry_str(&entry, "path");
        let (ok, via, err) = crate::uia::uia_scroll(fx.hwnd_i64(), &path, 4, 2);
        assert!(!ok, "scroll without the pattern must fail");
        let err = err.expect("typed error");
        assert!(
            err.contains("no ScrollPattern"),
            "missing pattern must be named, got: {err}"
        );
        assert_eq!(via, "uia-scroll", "failure stays on the pattern path");
    }

    #[test]
    fn scroll_element_bg_error_never_falls_back_to_foreground() {
        let actions = vec![serde_json::json!({"type": "scroll", "element": "name:OK"})];
        let out = do_burst(&DoArgs {
            background: Some("title:NoSuchWindowXYZ".to_string()),
            dry_run: true,
            ..DoArgs::new(&actions)
        });
        let outer: Value = serde_json::from_str(&out).expect("outer frame");
        let first = outer
            .get("structuredContent")
            .and_then(|v| v.get("results"))
            .and_then(|r| r.as_array())
            .and_then(|a| a.first())
            .expect("first result");
        assert_eq!(first.get("ok"), Some(&Value::from(false)));
        let err = first.get("error").and_then(|v| v.as_str()).unwrap_or("");
        assert!(
            err.contains("NoSuchWindowXYZ"),
            "must surface the background failure, not a foreground fallback, got: {err}"
        );
    }

    #[test]
    fn scroll_element_rejects_xy_without_mouse() {
        let _g = crate::fixture::desktop();
        let (fx, bg) = fixture_bg();
        let _ = fx.hwnd();
        let actions =
            vec![serde_json::json!({"type": "scroll", "element": "name:OK", "x": 10, "y": 10})];
        let out = do_burst(&DoArgs {
            background: Some(bg),
            dry_run: true,
            ..DoArgs::new(&actions)
        });
        let outer: Value = serde_json::from_str(&out).expect("outer frame");
        let payload = outer
            .get("structuredContent")
            .and_then(|v| v.as_object())
            .expect("payload");
        let first = payload
            .get("results")
            .and_then(|v| v.as_array())
            .and_then(|a| a.first())
            .expect("first result");
        assert_eq!(first.get("ok"), Some(&Value::from(false)));
        let err = first.get("error").and_then(|v| v.as_str()).unwrap_or("");
        assert!(
            err.contains("never moves the mouse"),
            "x/y with element must be refused as mouse input, got: {err}"
        );
        assert_eq!(
            payload.get("events"),
            Some(&Value::from(0)),
            "refused element scroll must queue nothing, got: {payload:?}"
        );
    }

    #[test]
    fn bg_click_count_bound_rejected_before_post() {
        let mut a = Map::new();
        a.insert("type".to_string(), Value::from("click"));
        a.insert("x".to_string(), Value::from(1));
        a.insert("y".to_string(), Value::from(1));
        a.insert("count".to_string(), Value::from(1_000_000_000_000i64));
        let (ok, err, _) = bg_execute(0, &a, false, true);
        assert!(!ok);
        assert!(
            err.unwrap_or_default().contains("absurd"),
            "bg count error should name the bound"
        );
    }

    #[test]
    fn stable_huge_region_refused_before_grab() {
        let mut a = Map::new();
        a.insert("kind".to_string(), Value::from("stable"));
        a.insert(
            "region".to_string(),
            Value::from(vec![
                Value::from(0),
                Value::from(0),
                Value::from(100000),
                Value::from(100000),
            ]),
        );
        a.insert("timeout_ms".to_string(), Value::from(1000));
        let t0 = Instant::now();
        let r = wait_for(&a, &t0);
        assert_eq!(r.get("ok"), Some(&Value::from(false)));
        let err = r.get("error").and_then(|e| e.as_str()).unwrap_or("");
        assert!(
            err.contains("region must"),
            "huge region should hit the region guard, got: {err}"
        );
    }

    #[test]
    fn stable_region_i64_extremes_typed_error() {
        let mut a = Map::new();
        a.insert("kind".to_string(), Value::from("stable"));
        a.insert(
            "region".to_string(),
            Value::from(vec![
                Value::from(i64::MIN),
                Value::from(0),
                Value::from(5000),
                Value::from(1),
            ]),
        );
        a.insert("timeout_ms".to_string(), Value::from(1000));
        let t0 = Instant::now();
        let r = wait_for(&a, &t0);
        assert_eq!(r.get("ok"), Some(&Value::from(false)));
        let err = r.get("error").and_then(|e| e.as_str()).unwrap_or("");
        assert!(
            err.contains("region"),
            "MIN-edge stable region must be a typed region error, got: {err}"
        );
    }

    #[test]
    fn stable_region_bound_is_4096() {
        let mut a = Map::new();
        a.insert("kind".to_string(), Value::from("stable"));
        a.insert(
            "region".to_string(),
            Value::from(vec![
                Value::from(0),
                Value::from(0),
                Value::from(5000),
                Value::from(5000),
            ]),
        );
        a.insert("timeout_ms".to_string(), Value::from(1000));
        let t0 = Instant::now();
        let r = wait_for(&a, &t0);
        assert_eq!(r.get("ok"), Some(&Value::from(false)));
        let err = r.get("error").and_then(|e| e.as_str()).unwrap_or("");
        assert!(
            err.contains("4096"),
            "5000px region must name the 4096 bound, got: {err}"
        );
    }

    #[test]
    fn monitor_for_point_picks_containing_monitor() {
        let mons = vec![
            [0, 0, 1920, 1080],
            [1920, 0, 3840, 1080],
            [-1920, 0, 0, 1080],
        ];
        assert_eq!(monitor_for_point(&mons, 100, 100), Some([0, 0, 1920, 1080]));
        assert_eq!(
            monitor_for_point(&mons, 2000, 500),
            Some([1920, 0, 3840, 1080])
        );
        assert_eq!(
            monitor_for_point(&mons, -100, 500),
            Some([-1920, 0, 0, 1080]),
            "negative-origin monitors must match"
        );
        assert_eq!(monitor_for_point(&mons, 9000, 9000), None);
        assert_eq!(monitor_for_point(&[], 0, 0), None);
    }

    #[test]
    fn check_clip_len_bounds() {
        assert!(check_clip_len(0).is_ok());
        assert!(check_clip_len(MAX_CLIP_CHARS).is_ok());
        let e = check_clip_len(MAX_CLIP_CHARS + 1).unwrap_err();
        assert!(
            e.contains("1048576"),
            "over-cap text must name the bound, got: {e}"
        );
    }

    #[test]
    fn clip_read_u16_requires_nul_within_bounds() {
        let buf: Vec<u16> = "hi".encode_utf16().chain(std::iter::once(0)).collect();
        let s = unsafe { clip_read_u16(buf.as_ptr(), 10, 0).expect("nul-terminated") };
        assert_eq!(s, "hi");
        let no_nul: Vec<u16> = "hi".encode_utf16().collect();
        assert!(
            unsafe { clip_read_u16(no_nul.as_ptr(), 2, 0) }.is_err(),
            "missing NUL must fail instead of over-reading"
        );
        let mut big = vec!['x' as u16; 100];
        big.push(0);
        assert!(
            unsafe { clip_read_u16(big.as_ptr(), 10, 0) }.is_err(),
            "scan must stop at the GlobalSize bound even with a later NUL"
        );
        let empty: Vec<u16> = vec![0];
        assert_eq!(unsafe { clip_read_u16(empty.as_ptr(), 1, 0).unwrap() }, "");
    }

    #[test]
    fn clipboard_over_cap_set_rejected_before_touch() {
        let big = "x".repeat(1_048_576 + 1);
        let actions = vec![serde_json::json!({"type": "clipboard_set", "text": big})];
        let out = do_burst(&DoArgs {
            allow_clipboard: true,
            ..DoArgs::new(&actions)
        });
        let outer: Value = serde_json::from_str(&out).expect("outer frame");
        let first = outer
            .get("structuredContent")
            .and_then(|v| v.get("results"))
            .and_then(|v| v.as_array())
            .and_then(|a| a.first())
            .expect("first result");
        assert_eq!(first.get("ok"), Some(&Value::from(false)));
        assert_eq!(
            first.get("code").and_then(|c| c.as_str()),
            Some("too_large"),
            "over-cap set must be typed before OpenClipboard, got: {first:?}"
        );
        let outer: Value = serde_json::from_str(&out).expect("outer frame");
        assert_eq!(
            outer["structuredContent"]["clipboard"]["writes"],
            Value::from(0)
        );
    }

    /// A burst over the 256-action cap is refused whole with a typed
    /// per-result failure naming the limit; nothing runs (no wait sleeps).
    #[test]
    fn burst_over_the_action_cap_is_a_typed_refusal() {
        let actions: Vec<Value> = (0..=BURST_MAX_ACTIONS)
            .map(|_| serde_json::json!({"type": "wait", "ms": 0}))
            .collect();
        assert_eq!(actions.len(), BURST_MAX_ACTIONS + 1);
        let out = do_burst(&DoArgs::new(&actions));
        let outer: Value = serde_json::from_str(&out).expect("outer frame");
        let sc = outer.get("structuredContent").expect("payload");
        assert_eq!(sc.get("ok"), Some(&Value::from(false)));
        let results = sc["results"].as_array().expect("results");
        assert_eq!(results.len(), 1, "a refused burst runs nothing");
        assert_eq!(
            results[0].get("code"),
            Some(&Value::from("burst_budget_exceeded")),
            "the cap needs the typed code, got: {:?}",
            results[0]
        );
        assert!(
            results[0]
                .get("error")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .contains("256"),
            "the refusal must name the limit, got: {:?}",
            results[0]
        );
    }

    /// Exactly the cap still runs: the refusal is off-by-one-free.
    #[test]
    fn burst_at_the_action_cap_still_runs() {
        let actions: Vec<Value> = (0..BURST_MAX_ACTIONS)
            .map(|_| serde_json::json!({"type": "wait", "ms": 0}))
            .collect();
        let out = do_burst(&DoArgs {
            settle_ms: 0,
            ..DoArgs::new(&actions)
        });
        let outer: Value = serde_json::from_str(&out).expect("outer frame");
        let sc = outer.get("structuredContent").expect("payload");
        assert_eq!(
            sc["results"].as_array().map(|a| a.len()),
            Some(BURST_MAX_ACTIONS),
            "a burst at the cap must run every action"
        );
        assert_eq!(sc.get("failed"), Some(&Value::from(0)));
    }

    #[test]
    fn clipboard_set_without_flag_is_a_typed_refusal_and_burst_continues() {
        // The follow-up read needs CF_UNICODETEXT present; seed it and
        // serialise instead of depending on another test's clipboard state.
        let _lock = clip_test_lock();
        let _owner = ClipboardOwnerGuard(clip_snapshot_retry());
        clip_write_retry("A");
        let actions = vec![
            serde_json::json!({"type": "clipboard_set", "text": "SHOULD-NOT-LAND"}),
            serde_json::json!({"type": "wait", "ms": 1}),
        ];
        let out = do_burst(&DoArgs::new(&actions));
        let outer: Value = serde_json::from_str(&out).expect("outer frame");
        let results = outer
            .get("structuredContent")
            .and_then(|v| v.get("results"))
            .and_then(|v| v.as_array())
            .expect("results");
        let first = results.first().expect("first result");
        assert_eq!(first.get("ok"), Some(&Value::from(false)));
        assert_eq!(
            first.get("code").and_then(|c| c.as_str()),
            Some("no_clipboard_policy"),
            "clipboard_set is always refused, got: {first:?}"
        );
        assert!(
            first
                .get("error")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .contains("background-only policy"),
            "refusal must name the rule, got: {first:?}"
        );
        assert_eq!(
            results.get(1).and_then(|r| r.get("ok")),
            Some(&Value::from(true)),
            "a refused clipboard_set must not abort the burst: {results:?}"
        );
        let reads = vec![serde_json::json!({"type": "clipboard_get"})];
        let out = do_burst(&DoArgs::new(&reads));
        let outer: Value = serde_json::from_str(&out).expect("outer frame");
        let first = outer
            .get("structuredContent")
            .and_then(|v| v.get("results"))
            .and_then(|v| v.as_array())
            .and_then(|a| a.first())
            .expect("first result");
        assert!(
            first.get("code").is_none(),
            "clipboard_get needs no flag, got: {first:?}"
        );
    }

    /// Clipboard is a single global resource. Serialise the tests that
    /// touch it so one test's write cannot move another's sequence number.
    static CLIPBOARD_TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    fn clip_test_lock() -> std::sync::MutexGuard<'static, ()> {
        CLIPBOARD_TEST_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner())
    }

    /// Retry the clipboard briefly: another application can hold the handle
    /// for a moment. Tests must not fail on that transient contention.
    fn clip_snapshot_retry() -> Option<ClipboardPrevious> {
        for _ in 0..10 {
            if let Ok(p) = clipboard_snapshot() {
                return Some(p);
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        None
    }

    fn clip_write_retry(s: &str) {
        for _ in 0..10 {
            if clipboard_set_text(s).is_ok() {
                return;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        panic!("could not open the clipboard for test setup");
    }

    fn clip_get_retry() -> String {
        for _ in 0..10 {
            if let Ok((s, _, _, _)) = clipboard_get() {
                return s;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        panic!("clipboard stayed unreadable for the test");
    }

    /// A transient OpenClipboard failure is a typed result, not a test
    /// failure: retry the same burst until the OS lets us through.
    fn do_burst_clip_retry(args: &DoArgs) -> Value {
        for _ in 0..10 {
            let payload = sc(&do_burst(args));
            let unavailable = payload["results"]
                .as_array()
                .is_some_and(|rs| rs.iter().any(|r| r["code"] == "clipboard_unavailable"));
            if !unavailable {
                return payload;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        panic!("clipboard stayed unavailable for the test burst");
    }

    fn clip_restore_best_effort(previous: &Option<ClipboardPrevious>) {
        let r = match previous {
            Some(p) => clipboard_restore_previous(p),
            None => Ok(()),
        };
        if let Err(e) = r {
            eprintln!("clipboard test cleanup failed: {e}");
        }
    }

    /// Saves whatever the owner had before the test touches the clipboard
    /// and puts it back in Drop, so even a panic leaves no residue.
    struct ClipboardOwnerGuard(Option<ClipboardPrevious>);

    impl Drop for ClipboardOwnerGuard {
        fn drop(&mut self) {
            clip_restore_best_effort(&self.0);
        }
    }

    #[test]
    fn clipboard_error_names_stage_code_and_attempts() {
        let e = ClipboardError::new("OpenClipboard", 5, 3);
        let text = e.text();
        assert!(text.starts_with("clipboard_unavailable:"), "{text}");
        assert!(text.contains("stage=OpenClipboard"), "{text}");
        assert!(text.contains("win32_error=5"), "{text}");
        assert!(text.contains("attempts=3"), "{text}");
    }

    /// An empty clipboard is a normal state: the read must say that no
    /// text format is present, not that the clipboard could not be opened.
    #[test]
    fn clipboard_get_with_no_text_format_is_typed_and_not_unavailable() {
        let _lock = clip_test_lock();
        let _owner = ClipboardOwnerGuard(clip_snapshot_retry());
        clip_write_retry("owner text");
        let mut cleared = false;
        for _ in 0..10 {
            if clipboard_clear().is_ok() {
                cleared = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(cleared, "could not clear the clipboard for test setup");
        assert_eq!(
            unsafe { IsClipboardFormatAvailable(CF_UNICODETEXT) },
            0,
            "the clipboard must hold no text format for this test"
        );
        let payload = do_burst_clip_retry(&DoArgs::new(&[serde_json::json!({
            "type": "clipboard_get"
        })]));
        let first = &payload["results"][0];
        assert_eq!(first["ok"], Value::from(false), "{first}");
        assert_eq!(first["code"], Value::from("no_text_format"), "{first}");
        let err = first["error"].as_str().unwrap_or("");
        assert_eq!(
            err,
            "no_text_format: the clipboard holds no CF_UNICODETEXT (it may be empty or hold another format)",
            "{err}"
        );
        assert!(!err.contains("attempts="), "no retry was made: {err}");
        assert!(!err.contains("clipboard_unavailable"), "{err}");
    }

    /// Hold the clipboard open from another thread past the bounded retry
    /// cap. Drop releases and joins before the owner guard restores, so a
    /// panic cannot strand the owner's clipboard behind our handle.
    struct ClipboardContentionHold {
        release: Option<std::sync::mpsc::Sender<()>>,
        holder: Option<std::thread::JoinHandle<()>>,
    }

    impl ClipboardContentionHold {
        fn new() -> Self {
            let (opened_tx, opened_rx) = std::sync::mpsc::channel();
            let (release_tx, release_rx) = std::sync::mpsc::channel();
            let holder = std::thread::spawn(move || {
                unsafe {
                    let mut opened = false;
                    for _ in 0..CLIP_OPEN_MAX_ATTEMPTS {
                        if OpenClipboard(GetDesktopWindow()) != 0 {
                            opened = true;
                            break;
                        }
                        std::thread::sleep(CLIP_OPEN_BACKOFF);
                    }
                    if !opened {
                        return; // opened_tx drops: the receiver sees failure
                    }
                    let _ = opened_tx.send(());
                    // Bounded even if the release signal is lost.
                    let _ = release_rx.recv_timeout(Duration::from_secs(2));
                    CloseClipboard();
                }
            });
            opened_rx
                .recv_timeout(Duration::from_secs(2))
                .expect("contention thread never opened the clipboard");
            ClipboardContentionHold {
                release: Some(release_tx),
                holder: Some(holder),
            }
        }
    }

    impl Drop for ClipboardContentionHold {
        fn drop(&mut self) {
            if let Some(tx) = self.release.take() {
                let _ = tx.send(());
            }
            if let Some(h) = self.holder.take() {
                let _ = h.join();
            }
        }
    }

    /// A truly locked clipboard still fails after the bounded retry and
    /// keeps the clipboard_unavailable code, stage and attempt count.
    #[test]
    fn clipboard_get_under_open_contention_stays_clipboard_unavailable() {
        let _lock = clip_test_lock();
        let _owner = ClipboardOwnerGuard(clip_snapshot_retry());
        clip_write_retry("R");
        let hold = ClipboardContentionHold::new();
        let payload = sc(&do_burst(&DoArgs::new(&[serde_json::json!({
            "type": "clipboard_get"
        })])));
        let first = &payload["results"][0];
        assert_eq!(first["ok"], Value::from(false), "{first}");
        assert_eq!(
            first["code"],
            Value::from("clipboard_unavailable"),
            "{first}"
        );
        let err = first["error"].as_str().unwrap_or("");
        assert!(err.starts_with("clipboard_unavailable: "), "{err}");
        assert!(err.contains("stage=OpenClipboard"), "{err}");
        let attempts = err
            .split("attempts=")
            .nth(1)
            .and_then(|s| s.split_whitespace().next())
            .and_then(|s| s.parse::<u32>().ok())
            .unwrap_or(0);
        assert!(attempts > 1, "the bounded retry must be reported: {err}");
        drop(hold);
    }

    /// A second thread holds the global clipboard open for ~10 ms while a
    /// read runs. The bounded retry must ride out that transient contention
    /// and report more than one attempt.
    #[test]
    fn clipboard_get_retries_transient_open_contention() {
        let _lock = clip_test_lock();
        let _owner = ClipboardOwnerGuard(clip_snapshot_retry());
        clip_write_retry("R");
        let (opened_tx, opened_rx) = std::sync::mpsc::channel();
        let holder = std::thread::spawn(move || {
            unsafe {
                // A window-owned open really excludes this process: two
                // OpenClipboard(NULL) calls in one task share ownership.
                // Retry here too: another process can win the lock first.
                let mut opened = false;
                for _ in 0..CLIP_OPEN_MAX_ATTEMPTS {
                    if OpenClipboard(GetDesktopWindow()) != 0 {
                        opened = true;
                        break;
                    }
                    std::thread::sleep(CLIP_OPEN_BACKOFF);
                }
                if !opened {
                    return; // opened_tx drops: the receiver sees a failed holder
                }
                let _ = opened_tx.send(());
                std::thread::sleep(Duration::from_millis(12));
                CloseClipboard();
            }
        });
        opened_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("contention thread never opened the clipboard");
        let (text, _, _, attempts) =
            clipboard_get().expect("read must survive transient OpenClipboard contention");
        holder.join().expect("contention thread panicked");
        assert_eq!(text, "R");
        assert!(attempts > 1, "the read must retry; attempts={attempts}");
    }

    /// LIVE stress: 200 real set/get cycles must all succeed against the
    /// global clipboard. Ignored by default so normal runs stay quick.
    #[test]
    #[ignore = "live clipboard stress: 200 set/get cycles on the global clipboard"]
    fn clipboard_set_get_200_cycles_without_failures() {
        let _lock = clip_test_lock();
        let _owner = ClipboardOwnerGuard(clip_snapshot_retry());
        for i in 0..200 {
            let text = format!("cycle-{i}");
            let (bytes, attempts) =
                clipboard_set_text(&text).expect("stress set failed on cycle {i}");
            assert_eq!(bytes, (text.len() + 1) * 2, "cycle {i}");
            assert!(attempts >= 1, "cycle {i}");
            let (read, _, truncated, read_attempts) =
                clipboard_get().expect("stress get failed on cycle {i}");
            assert_eq!(read, text, "cycle {i}");
            assert!(!truncated, "cycle {i}");
            assert!(read_attempts >= 1, "cycle {i}");
        }
    }

    /// LIVE clipboard round trip: A is on the clipboard before the burst, B
    /// is written by it, and A is back afterwards. The burst itself sees B
    /// on its own clipboard_get; only the post-burst read sees A again.
    #[test]
    fn restore_clipboard_brings_back_previous_text() {
        let _lock = clip_test_lock();
        let _owner = ClipboardOwnerGuard(clip_snapshot_retry());
        clip_write_retry("A");
        let actions = vec![
            serde_json::json!({"type": "clipboard_set", "text": "B"}),
            serde_json::json!({"type": "clipboard_get"}),
        ];
        let payload = do_burst_clip_retry(&DoArgs {
            allow_clipboard: true,
            restore_clipboard: true,
            ..DoArgs::new(&actions)
        });
        assert_eq!(payload["results"][0]["ok"], Value::from(true), "{payload}");
        assert_eq!(
            payload["results"][1]["text"],
            Value::from("B"),
            "the burst must see its own write before the restore: {payload}"
        );
        let clip = &payload["clipboard"];
        assert_eq!(clip["writes"], Value::from(1), "{clip}");
        assert_eq!(clip["restores"], Value::from(1), "{clip}");
        assert_eq!(clip["previous"], Value::from("text"), "{clip}");
        assert!(clip["bytes"].as_i64().unwrap_or(0) > 0, "{clip}");
        assert_eq!(
            clip_get_retry(),
            "A",
            "restore must put the owner's text back"
        );
    }

    /// A partial burst still restores: a refused action after the write
    /// must not strand the owner's clipboard with our text.
    #[test]
    fn restore_runs_after_a_partial_failed_burst() {
        let _lock = clip_test_lock();
        let _owner = ClipboardOwnerGuard(clip_snapshot_retry());
        clip_write_retry("A");
        let actions = vec![
            serde_json::json!({"type": "clipboard_set", "text": "B"}),
            serde_json::json!({"type": "move", "dx": 5, "dy": 5}),
        ];
        let payload = do_burst_clip_retry(&DoArgs {
            allow_clipboard: true,
            restore_clipboard: true,
            ..DoArgs::new(&actions)
        });
        assert_eq!(payload["results"][0]["ok"], Value::from(true), "{payload}");
        assert_eq!(
            payload["results"][1]["code"],
            Value::from("no_cursor_policy"),
            "the later action must still be refused: {payload}"
        );
        assert_eq!(payload["clipboard"]["writes"], Value::from(1), "{payload}");
        assert_eq!(
            payload["clipboard"]["restores"],
            Value::from(1),
            "{payload}"
        );
        assert_eq!(clip_get_retry(), "A", "partial burst must still restore");
    }

    /// The flag alone writes text and reports the ledger; no restore is
    /// attempted, so the burst's write stays on the clipboard.
    #[test]
    fn allowed_clipboard_set_writes_and_reports_ledger() {
        let _lock = clip_test_lock();
        let _owner = ClipboardOwnerGuard(clip_snapshot_retry());
        clip_write_retry("A");
        let actions = vec![serde_json::json!({"type": "clipboard_set", "text": "B"})];
        let payload = do_burst_clip_retry(&DoArgs {
            allow_clipboard: true,
            ..DoArgs::new(&actions)
        });
        assert_eq!(payload["results"][0]["ok"], Value::from(true), "{payload}");
        assert_eq!(
            payload["results"][0]["bytes"].as_i64().unwrap_or(0),
            4,
            "B plus its UTF-16 NUL is four bytes: {payload}"
        );
        assert_eq!(payload["clipboard"]["writes"], Value::from(1), "{payload}");
        assert_eq!(
            payload["clipboard"]["restores"],
            Value::from(0),
            "{payload}"
        );
        assert_eq!(
            payload["clipboard"]["previous"],
            Value::from("text"),
            "{payload}"
        );
        assert_eq!(clip_get_retry(), "B");
    }

    /// Unflagged writes are refused before OpenClipboard: the clipboard
    /// sequence number does not move and the no-steal verdicts stay true.
    #[test]
    fn unflagged_clipboard_set_never_touches_the_clipboard() {
        let _lock = clip_test_lock();
        use windows_sys::Win32::System::DataExchange::GetClipboardSequenceNumber;
        let actions = vec![
            serde_json::json!({"type": "clipboard_set", "text": "SHOULD-NOT-LAND"}),
            serde_json::json!({"type": "wait", "ms": 1}),
        ];
        let before = unsafe { GetClipboardSequenceNumber() };
        let out = do_burst(&DoArgs::new(&actions));
        let after = unsafe { GetClipboardSequenceNumber() };
        let payload = sc(&out);
        assert_eq!(
            before, after,
            "unflagged write must not touch the clipboard"
        );
        assert_eq!(
            payload["results"][0]["code"],
            Value::from("no_clipboard_policy"),
            "{payload}"
        );
        assert_eq!(payload["clipboard"]["writes"], Value::from(0), "{payload}");
        assert!(payload["foregroundUnchanged"].is_boolean(), "{payload}");
        assert!(payload["cursorUnchanged"].is_boolean(), "{payload}");
    }

    #[test]
    fn element_wait_predicate_truth_table() {
        assert!(element_wait_satisfied("appear", true, None));
        assert!(!element_wait_satisfied("appear", false, None));
        assert!(element_wait_satisfied("disappear", false, None));
        assert!(!element_wait_satisfied("disappear", true, None));
        assert!(element_wait_satisfied("enabled", true, Some(true)));
        assert!(!element_wait_satisfied("enabled", true, Some(false)));
        assert!(!element_wait_satisfied("enabled", true, None));
        assert!(!element_wait_satisfied("enabled", false, None));
        assert!(element_wait_satisfied("disabled", true, Some(false)));
        assert!(!element_wait_satisfied("disabled", true, Some(true)));
        assert!(!element_wait_satisfied("disabled", true, None));
        assert!(!element_wait_satisfied("disabled", false, Some(false)));
        assert!(!element_wait_satisfied("bogus", true, Some(true)));
        assert!(!element_wait_satisfied("bogus", false, None));
    }

    #[test]
    fn element_wait_rejects_malformed_arguments() {
        let t0 = Instant::now();
        let mut a = Map::new();
        a.insert("kind".to_string(), Value::from("element"));
        a.insert("timeout_ms".to_string(), Value::from(0));
        let r = wait_for(&a, &t0);
        assert_eq!(r.get("ok"), Some(&Value::from(false)));
        assert!(
            r.get("error")
                .and_then(|e| e.as_str())
                .unwrap_or("")
                .contains("needs \"element\""),
            "missing element must be a typed per-action error, got: {r:?}"
        );
        let mut b = Map::new();
        b.insert("kind".to_string(), Value::from("element"));
        b.insert("element".to_string(), Value::from("bogus:12.3"));
        b.insert("timeout_ms".to_string(), Value::from(0));
        let r2 = wait_for(&b, &t0);
        assert_eq!(r2.get("ok"), Some(&Value::from(false)));
        assert!(
            r2.get("error")
                .and_then(|e| e.as_str())
                .unwrap_or("")
                .contains("unknown element selector kind"),
            "an unknown kind must be rejected, got: {r2:?}"
        );
        let mut c = Map::new();
        c.insert("kind".to_string(), Value::from("element"));
        c.insert("element".to_string(), Value::from("name:OK"));
        c.insert("state".to_string(), Value::from("hovered"));
        c.insert("timeout_ms".to_string(), Value::from(0));
        let r3 = wait_for(&c, &t0);
        assert_eq!(r3.get("ok"), Some(&Value::from(false)));
        let mut d = Map::new();
        d.insert("kind".to_string(), Value::from("nope_not_a_kind"));
        let r4 = wait_for(&d, &t0);
        assert_eq!(r4.get("ok"), Some(&Value::from(false)));
        assert!(
            r4.get("error")
                .and_then(|e| e.as_str())
                .unwrap_or("")
                .contains("stable|element"),
            "unknown kind must name the accepted kinds, got: {r4:?}"
        );
    }

    #[test]
    fn element_wait_rejects_malformed_window_fast() {
        let t0 = Instant::now();
        let mut a = Map::new();
        a.insert("kind".to_string(), Value::from("element"));
        a.insert("element".to_string(), Value::from("path:0"));
        a.insert("window".to_string(), Value::from("hwnd:nope"));
        a.insert("timeout_ms".to_string(), Value::from(0));
        let t_start = Instant::now();
        let r = wait_for(&a, &t0);
        assert_eq!(r.get("ok"), Some(&Value::from(false)));
        assert!(
            r.get("error")
                .and_then(|e| e.as_str())
                .unwrap_or("")
                .contains("bad window selector"),
            "unparseable hwnd must fail fast, got: {r:?}"
        );
        assert!(
            t_start.elapsed() < Duration::from_secs(2),
            "malformed window must not poll, took {:?}",
            t_start.elapsed()
        );
    }

    #[test]
    fn stable_empty_region_still_rejected() {
        let mut a = Map::new();
        a.insert("kind".to_string(), Value::from("stable"));
        a.insert(
            "region".to_string(),
            Value::from(vec![
                Value::from(10),
                Value::from(10),
                Value::from(5),
                Value::from(5),
            ]),
        );
        a.insert("timeout_ms".to_string(), Value::from(0));
        let t0 = Instant::now();
        let r = wait_for(&a, &t0);
        assert_eq!(r.get("ok"), Some(&Value::from(false)));
    }

    #[test]
    fn overflow_string_rejected_with_shared_error() {
        let v = serde_json::json!("9223372036854775808"); // i64::MAX + 1
        assert!(crate::is_int_overflow(&v));
        let err = py_int(&v).expect_err("MAX+1 must be rejected, never clamped");
        assert_eq!(err, crate::int_overflow_err(&v));
    }

    #[test]
    fn overflow_u64_rejected_with_shared_error() {
        let v = Value::from(u64::MAX);
        assert!(crate::is_int_overflow(&v));
        let err = py_int(&v).expect_err("u64::MAX must be rejected, never clamped");
        assert_eq!(err, crate::int_overflow_err(&v));
    }

    #[test]
    fn overflow_float_rejected_with_shared_error() {
        let v = serde_json::json!(1e19);
        assert!(crate::is_int_overflow(&v));
        let err = py_int(&v).expect_err("1e19 must be rejected, never clamped");
        assert_eq!(err, crate::int_overflow_err(&v));
    }

    #[test]
    fn in_range_values_still_accepted() {
        assert_eq!(py_int(&serde_json::json!(42)).unwrap(), 42);
        assert_eq!(
            py_int(&serde_json::json!("-9223372036854775808")).unwrap(),
            i64::MIN
        );
    }

    fn ref_entry(win: i64, path: &str, name: &str) -> Map<String, Value> {
        let mut m = Map::new();
        m.insert("win".to_string(), Value::from(win));
        m.insert("role".to_string(), Value::from("Button"));
        m.insert("name".to_string(), Value::from(name));
        m.insert("auto_id".to_string(), Value::from(""));
        m.insert(
            "rect".to_string(),
            Value::from(vec![
                Value::from(0),
                Value::from(0),
                Value::from(10),
                Value::from(10),
            ]),
        );
        m.insert("invokable".to_string(), Value::from(true));
        m.insert("path".to_string(), Value::from(path));
        m.insert("ref".to_string(), Value::from(format!("{win}.{path}")));
        m.insert(
            "fp".to_string(),
            Value::from(crate::shot::element_fp(
                "Button",
                name,
                "",
                true,
                [0, 0, 10, 10],
            )),
        );
        m
    }

    #[test]
    fn ref_selector_resolves_the_exact_enumeration_ref() {
        let _g = crate::fixture::desktop();
        let entries = vec![
            ref_entry(199210, "0", "Cancel"),
            ref_entry(199210, "0.3.1", "OK"),
        ];
        let (hit, err, _) = match_element(&entries, Some(&Value::from("ref:199210.0.3.1")), None);
        assert!(err.is_none(), "ref must resolve without an error: {err:?}");
        assert_eq!(
            hit.expect("ref hit").get("name").and_then(Value::as_str),
            Some("OK")
        );
        let (miss, err, _) = match_element(&entries, Some(&Value::from("ref:199210.0.9")), None);
        assert!(miss.is_none());
        assert!(
            err.as_deref()
                .expect("a missing ref must be typed")
                .contains("no element matching"),
            "missing ref must be a not-found error, got: {err:?}"
        );
    }

    #[test]
    fn key_selector_resolves_unique_fingerprints() {
        let _g = crate::fixture::desktop();
        let mut ok = ref_entry(199210, "0", "OK");
        ok.insert("fp".to_string(), Value::from("deadbeefdeadbeef"));
        let entries = vec![ok, ref_entry(199210, "0.3.1", "Cancel")];
        let keys = crate::shot::element_keys(&entries);
        assert_eq!(keys[0], "deadbeefdeadbeef#0");
        for (i, key) in keys.iter().enumerate() {
            let (hit, err, _) =
                match_element(&entries, Some(&Value::from(format!("key:{key}"))), None);
            assert!(err.is_none(), "{key} must resolve: {err:?}");
            assert_eq!(
                hit.expect("key hit").get("path").and_then(Value::as_str),
                Some(entries[i]["path"].as_str().unwrap())
            );
        }
        let (miss, err, _) =
            match_element(&entries, Some(&Value::from("key:deadbeefdeadbeef#9")), None);
        assert!(miss.is_none());
        assert!(
            err.as_deref()
                .expect("a missing key must be typed")
                .contains("no element matching"),
            "missing key must be a not-found error, got: {err:?}"
        );
    }

    #[test]
    fn key_selector_refuses_when_a_duplicate_is_inserted_before_the_target() {
        let _g = crate::fixture::desktop();
        let fp = "deadbeefdeadbeef";
        let mut before = vec![
            ref_entry(199210, "0", "OK"),
            ref_entry(199210, "0.3.1", "OK"),
        ];
        for e in &mut before {
            e.insert("fp".to_string(), Value::from(fp));
        }
        let old_key = crate::shot::element_keys(&before)[1].clone();
        // Insert an identical control earlier: the target shifts to a new
        // path and its old ordinal now names the inserted control.
        let mut after = vec![
            ref_entry(199210, "0", "OK"),
            ref_entry(199210, "0.1", "OK"),
            ref_entry(199210, "0.3.1", "OK"),
        ];
        for e in &mut after {
            e.insert("fp".to_string(), Value::from(fp));
        }
        let (hit, err, cands) =
            match_element(&after, Some(&Value::from(format!("key:{old_key}"))), None);
        assert!(
            hit.is_none(),
            "an old key must never silently retarget: {hit:?}"
        );
        let e = err.expect("a shifted fp must be rejected explicitly");
        assert!(e.contains("ambiguous key"), "{e}");
        assert!(cands.is_some(), "the refusal must carry candidates: {e}");
    }

    #[test]
    fn ref_selector_refuses_when_a_duplicate_is_inserted_before_the_target() {
        let _g = crate::fixture::desktop();
        let fp = "deadbeefdeadbeef";
        let snapshot_ref = ref_entry(199210, "0.3.1", "OK");
        let old_ref = entry_str(&snapshot_ref, "ref").to_string();
        // One identical control is inserted ahead of the one the snapshot
        // named: the ref path now names the inserted control while expect_fp
        // would accept either. The fresh walk must refuse, not retarget.
        let mut after = vec![
            ref_entry(199210, "0", "OK"),
            ref_entry(199210, "0.1", "OK"),
            ref_entry(199210, "0.3.1", "OK"),
        ];
        for e in &mut after {
            e.insert("fp".to_string(), Value::from(fp));
        }
        let (hit, err, cands) =
            match_element(&after, Some(&Value::from(format!("ref:{old_ref}"))), None);
        assert!(hit.is_none(), "a shifted ref must never retarget: {hit:?}");
        let e = err.expect("a duplicated fingerprint must be rejected explicitly");
        assert!(e.contains("ambiguous ref"), "{e}");
        assert!(
            !e.contains("only stable selector"),
            "ref is positional, not a stable identity: {e}"
        );
        assert!(
            !e.contains("pass index"),
            "index is not consulted before a collision refusal: {e}"
        );
        assert_eq!(
            cands
                .expect("collision refusal must carry candidates")
                .len(),
            3,
            "all colliding controls must be named: {e}"
        );
    }

    // Production emits one resolution label per MatchOut; mirror that call
    // so the delta measures the counter change caused by that one emission.
    fn emit_label_delta(out: &MatchOut) -> u64 {
        let before = AMBIGUOUS_REFUSAL_COUNT.load(Ordering::Relaxed);
        let label = resolution_label(&out.2);
        let delta = AMBIGUOUS_REFUSAL_COUNT.load(Ordering::Relaxed) - before;
        assert_eq!(
            label,
            if out.2.is_some() {
                "ambiguous"
            } else {
                "not-found"
            }
        );
        delta
    }

    #[test]
    fn ambiguous_counter_counts_each_emitted_ambiguous_refusal_once() {
        let _g = crate::fixture::desktop();
        let fp = "deadbeefdeadbeef";
        let mut colliding = vec![ref_entry(199210, "0", "OK"), ref_entry(199210, "0.1", "OK")];
        for e in &mut colliding {
            e.insert("fp".to_string(), Value::from(fp));
        }
        // ref:/key: collisions return early from colliding_selector_refusal;
        // their label is still emitted once by resolution_label.
        let key_selector = format!("key:{fp}#0");
        for selector in ["ref:199210.0.1", key_selector.as_str()] {
            let out = match_element(&colliding, Some(&Value::from(selector)), None);
            assert_eq!(
                emit_label_delta(&out),
                1,
                "{selector} collision must count once"
            );
            assert!(
                out.1.as_deref().is_some_and(|e| e.contains("ambiguous")),
                "{selector} must be an ambiguous refusal: {:?}",
                out.1
            );
            assert!(out.2.is_some(), "{selector} must carry candidates");
        }

        // name:/auto_id:/path: multi-hit refusals never enter the collision path.
        let mut by_name = vec![ref_entry(199210, "0", "OK"), ref_entry(199210, "1", "OK")];
        by_name[1].insert("auto_id".to_string(), Value::from("100"));
        let mut by_id = vec![
            ref_entry(199210, "0", "OK"),
            ref_entry(199210, "1", "Cancel"),
        ];
        for e in &mut by_id {
            e.insert("auto_id".to_string(), Value::from("100"));
        }
        let by_path = vec![
            ref_entry(199210, "0.3.1", "OK"),
            ref_entry(199211, "0.3.1", "Cancel"),
        ];
        for (selector, entries) in [
            ("name:OK", &by_name),
            ("auto_id:100", &by_id),
            ("path:0.3.1", &by_path),
        ] {
            let out = match_element(entries, Some(&Value::from(selector)), None);
            assert_eq!(
                emit_label_delta(&out),
                1,
                "{selector} multi-hit must count once"
            );
            assert!(
                out.1
                    .as_deref()
                    .is_some_and(|e| e.contains("ambiguous element")),
                "{selector} must be an ambiguous refusal: {:?}",
                out.1
            );
            assert!(out.2.is_some(), "{selector} must carry candidates");
        }

        // Not-found and unique hits emit no ambiguous label, so they do not count.
        for selector in ["name:Nope", "name:Cancel"] {
            let out = match_element(&by_id, Some(&Value::from(selector)), None);
            assert_eq!(
                emit_label_delta(&out),
                0,
                "{selector} must not count as ambiguous"
            );
        }
    }

    #[test]
    fn keys_from_paged_and_depth_limited_walks_resolve_in_the_full_walk() {
        let _g = crate::fixture::desktop();
        let (fx, bg) = fixture_bg();
        let hwnd = fx.hwnd();
        for (depth, offset) in [(crate::UIA_DEPTH_LIMIT, 1usize), (1i64, 0usize)] {
            let page = crate::shot::element_model(hwnd, depth, offset);
            let keys = crate::shot::element_keys(&page.entries);
            let (key, fp) = page
                .entries
                .iter()
                .zip(keys.iter())
                .find(|(e, _)| entry_str(e, "role") == "Button" && entry_str(e, "name") == "OK")
                .map(|(e, k)| (k.clone(), entry_str(e, "fp")))
                .unwrap_or_else(|| {
                    panic!(
                        "walk depth={depth} offset={offset} must list OK: {:?}",
                        page.entries
                    )
                });
            let element = format!("key:{key}");
            let actions =
                vec![serde_json::json!({"type": "invoke", "element": element, "expect_fp": fp})];
            let (_, first) = burst_bg(&actions, &bg, true);
            assert_eq!(
                first.get("ok"),
                Some(&Value::from(true)),
                "depth={depth} offset={offset}: {first:?}"
            );
            assert_eq!(
                first.get("resolution").and_then(Value::as_str),
                Some("found"),
                "depth={depth} offset={offset}: {first:?}"
            );
        }
    }

    #[test]
    fn legacy_selectors_keep_their_precedence_and_matching_rules() {
        let _g = crate::fixture::desktop();
        let mut ok = ref_entry(199210, "0.3.1", "OK");
        ok.insert("auto_id".to_string(), Value::from("100"));
        let entries = vec![ref_entry(199210, "0", "Cancel"), ok];
        for (selector, want) in [
            ("name:OK", "OK"),
            ("name:o", "OK"),
            ("auto_id:100", "OK"),
            ("path:0.3.1", "OK"),
        ] {
            let (hit, err, _) = match_element(&entries, Some(&Value::from(selector)), None);
            assert!(err.is_none(), "{selector} must resolve: {err:?}");
            assert_eq!(
                hit.expect(selector).get("name").and_then(Value::as_str),
                Some(want)
            );
        }
        let unknown = "bogus:OK";
        let (hit, err, _) = match_element(&entries, Some(&Value::from(unknown)), None);
        assert!(hit.is_none());
        let e = err.expect("an unknown kind must stay typed");
        assert!(e.contains("unknown element selector kind"), "got: {e}");
        assert!(
            e.contains("(want name:|auto_id:|path:|ref:|key:)"),
            "the error must name every accepted form, got: {e}"
        );
    }

    #[test]
    fn role_prefix_disambiguates_same_name_by_role() {
        let _g = crate::fixture::desktop();
        let mut entries = vec![
            ref_entry(199210, "0", "Field"),
            ref_entry(199210, "1", "Field"),
            ref_entry(199210, "2", "Field"),
        ];
        for (e, role) in entries.iter_mut().zip(["Text", "ComboBox", "Edit"]) {
            e.insert("role".to_string(), Value::from(role));
            e.insert(
                "fp".to_string(),
                Value::from(crate::shot::element_fp(
                    role,
                    "Field",
                    "",
                    true,
                    [0, 0, 10, 10],
                )),
            );
        }
        let (hit, err, _) =
            match_element(&entries, Some(&Value::from("role:Edit;name:Field")), None);
        assert!(err.is_none(), "role prefix must resolve: {err:?}");
        assert_eq!(
            hit.expect("role hit").get("role").and_then(Value::as_str),
            Some("Edit")
        );
        let (hit, err, _) = match_element(
            &entries,
            Some(&Value::from("ROLE:comboBOX;name:Field")),
            None,
        );
        assert!(
            err.is_none(),
            "role matching must be case-insensitive: {err:?}"
        );
        assert_eq!(
            hit.expect("case-insensitive role hit")
                .get("role")
                .and_then(Value::as_str),
            Some("ComboBox")
        );
        let (hit, err, cands) = match_element(&entries, Some(&Value::from("name:Field")), None);
        assert!(hit.is_none());
        let e = err.expect("plain name: with three roles must stay ambiguous");
        assert!(e.contains("ambiguous element"), "{e}");
        assert_eq!(
            cands.expect("plain name: must carry candidates").len(),
            3,
            "{e}"
        );
        let (hit, err, _) = match_element(&entries, Some(&Value::from("role:Edit")), None);
        assert!(err.is_none(), "bare role: must resolve: {err:?}");
        assert_eq!(
            hit.expect("bare role hit")
                .get("role")
                .and_then(Value::as_str),
            Some("Edit")
        );
        let (miss, err, _) =
            match_element(&entries, Some(&Value::from("role:Edit;bogus:Field")), None);
        assert!(miss.is_none());
        let e = err.expect("role plus unknown kind must refuse");
        assert!(e.contains("unknown element selector kind"), "{e}");
        assert!(e.contains("bogus"), "{e}");
        assert!(e.contains("Edit"), "{e}");
    }

    #[test]
    fn role_prefix_same_role_edits_stay_ambiguous_with_candidates() {
        let _g = crate::fixture::desktop();
        let mut entries = vec![
            ref_entry(199210, "0", "Field"),
            ref_entry(199210, "1", "Field"),
            ref_entry(199210, "2", "Field"),
        ];
        for (e, role) in entries.iter_mut().zip(["Edit", "Edit", "Text"]) {
            e.insert("role".to_string(), Value::from(role));
        }
        entries[0].insert("fp".to_string(), Value::from("fp-edit-0"));
        entries[1].insert("fp".to_string(), Value::from("fp-edit-1"));
        entries[2].insert("fp".to_string(), Value::from("fp-text-2"));
        for selector in ["role:Edit;name:Field", "role:Edit"] {
            let (hit, err, cands) = match_element(&entries, Some(&Value::from(selector)), None);
            assert!(hit.is_none(), "{selector} must not resolve: {hit:?}");
            let e = err.expect("two same-role Edits must stay ambiguous");
            assert!(e.contains("ambiguous element"), "{selector}: {e}");
            assert_eq!(
                cands
                    .expect("same-role refusal must carry candidates")
                    .len(),
                2,
                "{selector}: {e}"
            );
        }
        let (hit, err, _) = match_element(
            &entries,
            Some(&Value::from("role:Edit;name:Field")),
            Some(&Value::from(1)),
        );
        assert!(err.is_none(), "indexed role hit must resolve: {err:?}");
        assert_eq!(
            hit.expect("indexed role hit")
                .get("path")
                .and_then(Value::as_str),
            Some("1")
        );
    }

    fn burst_bg(actions: &[Value], bg: &str, dry_run: bool) -> (String, Map<String, Value>) {
        let out = do_burst(&DoArgs {
            dry_run,
            background: Some(bg.to_string()),
            ..DoArgs::new(actions)
        });
        let outer: Value = serde_json::from_str(&out).expect("outer frame");
        let payload = outer
            .get("structuredContent")
            .cloned()
            .expect("structuredContent is the payload object");
        let first = payload
            .get("results")
            .and_then(|r| r.as_array())
            .expect("results")[0]
            .as_object()
            .expect("first")
            .clone();
        (out, first)
    }

    fn fixture_bg() -> (crate::fixture::Fixture, String) {
        let f = crate::fixture::Fixture::private();
        let bg = format!("hwnd:{}", f.hwnd_i64());
        (f, bg)
    }

    /// Pattern-state refusals are typed background_unavailable and name the
    /// pattern state; the EDIT must stay untouched.
    fn assert_pattern_refused(first: &Map<String, Value>, needle: &str) {
        assert_eq!(first.get("ok"), Some(&Value::from(false)), "{first:?}");
        assert_eq!(
            first.get("code").and_then(|c| c.as_str()),
            Some("background_unavailable"),
            "pattern refusal must be typed, got: {first:?}"
        );
        let e = first.get("error").and_then(|v| v.as_str()).unwrap_or("");
        assert!(e.contains(needle), "refusal must name {needle:?}, got: {e}");
        assert!(e.contains("Nothing was written."), "got: {e}");
    }

    #[test]
    fn set_value_missing_element_rejected() {
        let _g = crate::fixture::desktop();
        let (fx, bg) = fixture_bg();
        let _ = fx.hwnd();
        let actions = vec![serde_json::json!({"type": "set_value", "text": "hi"})];
        let (_, first) = burst_bg(&actions, &bg, true);
        assert_eq!(first.get("ok"), Some(&Value::from(false)), "{first:?}");
        let e = first.get("error").and_then(|v| v.as_str()).unwrap_or("");
        assert!(e.contains("set_value needs \"element\""), "got: {e}");
        assert_eq!(fx.edit_text(), "", "no provider call may have written");
    }

    #[test]
    fn set_value_missing_text_rejected() {
        let _g = crate::fixture::desktop();
        let (fx, bg) = fixture_bg();
        let _ = fx.hwnd();
        let fp = live_fp(fx.hwnd(), "name", "OK");
        let actions =
            vec![serde_json::json!({"type": "set_value", "element": "name:OK", "expect_fp": fp})];
        let (_, first) = burst_bg(&actions, &bg, true);
        assert_eq!(first.get("ok"), Some(&Value::from(false)), "{first:?}");
        let e = first.get("error").and_then(|v| v.as_str()).unwrap_or("");
        assert!(e.contains("set_value needs \"text\""), "got: {e}");
    }

    #[test]
    fn set_value_bad_ref_rejected_on_owner_desktop() {
        let _g = crate::fixture::desktop();
        let (fx, bg) = fixture_bg();
        let _ = fx.hwnd();
        let actions =
            vec![serde_json::json!({"type": "set_value", "element": "ref:123.0", "text": "hi"})];
        let (_, first) = burst_bg(&actions, &bg, true);
        assert_eq!(first.get("ok"), Some(&Value::from(false)), "{first:?}");
        let e = first.get("error").and_then(|v| v.as_str()).unwrap_or("");
        assert!(e.contains("ref:123.0"), "got: {e}");
        assert_eq!(fx.edit_text(), "", "no provider call may have written");
    }

    #[test]
    fn set_value_not_found_typed() {
        let _g = crate::fixture::desktop();
        let (fx, bg) = fixture_bg();
        let _ = fx.hwnd();
        let actions = vec![
            serde_json::json!({"type": "set_value", "element": "name:NoSuchControlXYZ123", "text": "hi"}),
        ];
        let (_, first) = burst_bg(&actions, &bg, true);
        assert_eq!(first.get("ok"), Some(&Value::from(false)), "{first:?}");
        let e = first.get("error").and_then(|v| v.as_str()).unwrap_or("");
        assert!(e.contains("name:NoSuchControlXYZ123"), "got: {e}");
        assert_eq!(fx.edit_text(), "", "no provider call may have written");
    }

    #[test]
    fn set_value_button_has_no_valuepattern() {
        let _g = crate::fixture::desktop();
        let (fx, bg) = fixture_bg();
        let _ = fx.hwnd();
        let fp = live_fp(fx.hwnd(), "name", "OK");
        let actions = vec![
            serde_json::json!({"type": "set_value", "element": "name:OK", "text": "hi", "expect_fp": fp}),
        ];
        let (_, first) = burst_bg(&actions, &bg, false);
        assert_eq!(first.get("ok"), Some(&Value::from(false)), "{first:?}");
        let e = first.get("error").and_then(|v| v.as_str()).unwrap_or("");
        assert!(
            e.contains("no ValuePattern or RangeValuePattern setter pattern"),
            "button is pinned Absent (probe: no TextPattern either), got: {e}"
        );
        assert!(
            !e.contains("TextPattern only"),
            "button must not classify TextOnly, got: {e}"
        );
        assert_eq!(
            first.get("code").and_then(|c| c.as_str()),
            Some("background_unavailable"),
            "{first:?}"
        );
    }

    /// The live fingerprint of one control from a fresh walk. W2.1 makes it
    /// mandatory for every element mutation, so a test that means to prove
    /// something else passes the current value.
    fn live_fp(hwnd: HWND, key: &str, want: &str) -> String {
        let m = element_model(hwnd, crate::UIA_DEPTH_LIMIT, 0);
        m.entries
            .iter()
            .find(|e| entry_str(e, key) == want)
            .map(|e| entry_str(e, "fp"))
            .unwrap_or_else(|| panic!("the walk must list {key}:{want}"))
    }

    fn live_ok_ref_key_fp(hwnd: HWND) -> (String, String, String) {
        let m = element_model(hwnd, crate::UIA_DEPTH_LIMIT, 0);
        let keys = crate::shot::element_keys(&m.entries);
        m.entries
            .iter()
            .zip(keys.iter())
            .find(|(e, _)| entry_str(e, "role") == "Button" && entry_str(e, "name") == "OK")
            .map(|(e, k)| (entry_str(e, "ref"), k.clone(), entry_str(e, "fp")))
            .unwrap_or_else(|| panic!("the walk must list the OK button"))
    }

    fn edit_paths() -> (crate::fixture::Fixture, String, String, String) {
        let f = crate::fixture::Fixture::private();
        let bg = format!("hwnd:{}", f.hwnd_i64());
        let model = element_model(f.hwnd(), crate::UIA_DEPTH_LIMIT, 0);
        let mut edits: Vec<(i64, String)> = Vec::new();
        for e in &model.entries {
            if e.get("role").and_then(|v| v.as_str()).unwrap_or("") == "Edit" {
                let top = e
                    .get("rect")
                    .and_then(|r| r.as_array())
                    .and_then(|a| a.get(1))
                    .and_then(|v| v.as_i64())
                    .unwrap_or(0);
                let path = e
                    .get("path")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                edits.push((top, path));
            }
        }
        edits.sort();
        assert!(
            edits.len() >= 2,
            "fixture must expose 2 Edit controls via UIA, got {}",
            edits.len()
        );
        let w = edits[0].1.clone();
        let r = edits[1].1.clone();
        (f, bg, w, r)
    }

    #[test]
    fn set_value_readonly_typed() {
        let _g = crate::fixture::desktop();
        let (fx, bg, _w, ro) = edit_paths();
        let _ = fx.hwnd();
        let fp = live_fp(fx.hwnd(), "path", &ro);
        let actions = vec![
            serde_json::json!({"type": "set_value", "element": format!("path:{ro}"), "text": "hi", "expect_fp": fp}),
        ];
        let (_, first) = burst_bg(&actions, &bg, false);
        assert_pattern_refused(&first, "ValuePattern.IsReadOnly=true");
        assert_eq!(fx.edit_text(), "", "the EDIT must be untouched");
    }

    fn live_entries_by_aid(hwnd: HWND, aid: &str) -> Vec<Map<String, Value>> {
        let m = element_model(hwnd, crate::UIA_DEPTH_LIMIT, 0);
        m.entries
            .iter()
            .filter(|e| entry_str(e, "auto_id") == aid)
            .cloned()
            .collect()
    }

    #[test]
    fn range_value_writable_set_value_and_dry_run_never_calls_setter() {
        let _g = crate::fixture::desktop();
        let (fx, bg) = fixture_bg();
        let entries = live_entries_by_aid(fx.hwnd(), "104");
        assert_eq!(entries.len(), 1, "one writable trackbar");
        let path = entry_str(&entries[0], "path");
        let fp = entry_str(&entries[0], "fp");
        let pos0 = fx.trackbar_pos();
        let actions = vec![
            serde_json::json!({"type": "set_value", "element": format!("path:{path}"), "text": "77", "expect_fp": fp}),
        ];
        let (_, first) = burst_bg(&actions, &bg, true);
        assert_eq!(
            first.get("ok"),
            Some(&Value::from(true)),
            "dry precheck must pass: {first:?}"
        );
        assert_eq!(
            fx.trackbar_pos(),
            pos0,
            "dry run must never call the setter"
        );
        let actions = vec![
            serde_json::json!({"type": "set_value", "element": format!("path:{path}"), "text": "42", "expect_fp": fp}),
        ];
        let (_, first) = burst_bg(&actions, &bg, false);
        assert_eq!(first.get("ok"), Some(&Value::from(true)), "{first:?}");
        assert_eq!(
            first.get("effect"),
            Some(&Value::from("verified")),
            "{first:?}"
        );
        assert_eq!(fx.trackbar_pos(), 42);
        assert!(
            first.get("value").is_none(),
            "read-back value must never echo: {first:?}"
        );
    }

    #[test]
    fn range_value_disabled_trackbar_refused_live_and_dry() {
        let _g = crate::fixture::desktop();
        let (fx, bg) = fixture_bg();
        let entries = live_entries_by_aid(fx.hwnd(), "105");
        assert_eq!(entries.len(), 1, "one disabled trackbar");
        let path = entry_str(&entries[0], "path");
        let fp = entry_str(&entries[0], "fp");
        for dry in [false, true] {
            let actions = vec![
                serde_json::json!({"type": "set_value", "element": format!("path:{path}"), "text": "42", "expect_fp": fp}),
            ];
            let (_, first) = burst_bg(&actions, &bg, dry);
            assert_pattern_refused(&first, "RangeValuePattern");
            let e = first.get("error").and_then(|v| v.as_str()).unwrap_or("");
            assert!(e.contains("IsEnabled=false"), "got: {e}");
        }
        assert_eq!(fx.trackbar_dis_pos(), 20, "setter never called");
    }

    #[test]
    fn range_value_bounds_and_nonnumeric_refused_live_never_echo() {
        let _g = crate::fixture::desktop();
        let (fx, bg) = fixture_bg();
        let entries = live_entries_by_aid(fx.hwnd(), "104");
        assert_eq!(entries.len(), 1, "one writable trackbar");
        let path = entry_str(&entries[0], "path");
        let fp = entry_str(&entries[0], "fp");
        let pos0 = fx.trackbar_pos();
        for (text, needle) in [
            ("200", "out of range"),
            ("range-sentinel-secret", "not a number"),
        ] {
            let actions = vec![
                serde_json::json!({"type": "set_value", "element": format!("path:{path}"), "text": text, "expect_fp": fp}),
            ];
            let (out, first) = burst_bg(&actions, &bg, false);
            assert_pattern_refused(&first, needle);
            assert!(
                !out.contains(text),
                "range refusal must never echo {text:?}: {out}"
            );
        }
        assert_eq!(fx.trackbar_pos(), pos0, "setter never called");
    }

    #[test]
    fn unchanged_error_never_echoes_the_before_value() {
        let sentinel = "unchanged-sentinel-value";
        let mut d = Map::new();
        mark_unchanged(&mut d, &redacted_state("value", sentinel));
        let out = Value::Object(d).to_string();
        assert!(
            !out.contains(sentinel),
            "unchanged path must never echo: {out}"
        );
        assert!(out.contains("value_len=24"), "{out}");
    }

    #[test]
    fn value_disabled_edit_refused() {
        let _g = crate::fixture::desktop();
        let (fx, bg, wpath, _ro) = edit_paths();
        let fp = live_fp(fx.hwnd(), "path", &wpath);
        unsafe {
            EnableWindow(fx.edit(), 0);
        }
        let actions = vec![
            serde_json::json!({"type": "set_value", "element": format!("path:{wpath}"), "text": "disabled-secret", "expect_fp": fp}),
        ];
        let (out, first) = burst_bg(&actions, &bg, false);
        unsafe {
            EnableWindow(fx.edit(), 1);
        }
        assert_pattern_refused(&first, "IsEnabled=false");
        let e = first.get("error").and_then(|v| v.as_str()).unwrap_or("");
        assert!(e.contains("ValuePattern.SetValue"), "got: {e}");
        assert!(
            !out.contains("disabled-secret"),
            "refusal must never echo: {out}"
        );
        assert_eq!(fx.edit_text(), "");
    }

    #[test]
    fn readback_mismatch_typed_and_never_echoes() {
        let _g = crate::fixture::desktop();
        let (fx, bg) = fixture_bg();
        let entries = live_entries_by_aid(fx.hwnd(), "110");
        assert_eq!(entries.len(), 1, "one password edit");
        let path = entry_str(&entries[0], "path");
        let fp = entry_str(&entries[0], "fp");
        let sentinel = "sentinel-secret-9";
        let actions = vec![
            serde_json::json!({"type": "set_value", "element": format!("path:{path}"), "text": sentinel, "expect_fp": fp}),
        ];
        let (out, first) = burst_bg(&actions, &bg, false);
        assert_eq!(first.get("ok"), Some(&Value::from(false)), "{first:?}");
        assert_eq!(
            first.get("code").and_then(|c| c.as_str()),
            Some("background_unavailable"),
            "{first:?}"
        );
        let e = first.get("error").and_then(|v| v.as_str()).unwrap_or("");
        assert!(e.contains("read-back mismatch"), "got: {e}");
        assert!(
            e.contains(&format!("expected_len={}", sentinel.chars().count())),
            "got: {e}"
        );
        assert!(
            !out.contains(sentinel),
            "mismatch path must never echo the sentinel: {out}"
        );
        assert_eq!(
            fx.pwd_text(),
            sentinel,
            "the write landed; only the masked read-back differs"
        );
    }

    #[test]
    fn static_label_is_absent_not_textonly() {
        let _g = crate::fixture::desktop();
        let (fx, bg) = fixture_bg();
        let entries = live_entries_by_aid(fx.hwnd(), "106");
        assert_eq!(entries.len(), 1, "one static label");
        let path = entry_str(&entries[0], "path");
        let fp = entry_str(&entries[0], "fp");
        let actions = vec![
            serde_json::json!({"type": "set_value", "element": format!("path:{path}"), "text": "hi", "expect_fp": fp}),
        ];
        let (_, first) = burst_bg(&actions, &bg, false);
        assert_pattern_refused(
            &first,
            "no ValuePattern or RangeValuePattern setter pattern",
        );
        let e = first.get("error").and_then(|v| v.as_str()).unwrap_or("");
        assert!(
            !e.contains("TextPattern only"),
            "static is Absent here, got: {e}"
        );
    }

    #[test]
    fn identical_fp_path_and_auto_id_collisions_refused_nothing_written() {
        let _g = crate::fixture::desktop();
        let (fx, bg) = fixture_bg();
        let dups = live_entries_by_aid(fx.hwnd(), "200");
        assert_eq!(dups.len(), 2, "two identical edits");
        for field in ["role", "name", "auto_id"] {
            assert_eq!(
                entry_str(&dups[0], field),
                entry_str(&dups[1], field),
                "dup edits must share fp identity field {field}"
            );
        }
        let fp = entry_str(&dups[0], "fp");
        let path_b = entry_str(&dups[1], "path");
        for element in [
            serde_json::json!(format!("path:{path_b}")),
            serde_json::json!("auto_id:200"),
        ] {
            let mut action = serde_json::json!({"type": "set_value", "element": element, "text": "collision-secret", "expect_fp": fp});
            if element.as_str() == Some("auto_id:200") {
                action["index"] = serde_json::json!(1);
            }
            let (out, first) = burst_bg(&[action], &bg, false);
            assert_eq!(first.get("ok"), Some(&Value::from(false)), "{first:?}");
            let e = first.get("error").and_then(|v| v.as_str()).unwrap_or("");
            assert!(
                e.contains("occurs 2 times") && e.contains("fingerprint"),
                "collision refusal typed, got: {e}"
            );
            assert!(!out.contains("collision-secret"), "{out}");
        }
        assert_eq!(fx.dup_a_text(), "");
        assert_eq!(fx.dup_b_text(), "");
    }

    #[test]
    fn wrong_element_identity_reverified_on_resolved_instance() {
        let _g = crate::fixture::desktop();
        let fx = crate::fixture::Fixture::private();
        let dups = live_entries_by_aid(fx.hwnd(), "200");
        assert_eq!(dups.len(), 2);
        let expected_a = crate::uia::ExpectedElement::from_entry(&dups[0]);
        let path_b = entry_str(&dups[1], "path");
        let sentinel = "wrong-element-secret";
        let (ok, _via, err) = crate::uia::uia_set_value_expected(
            fx.hwnd_i64(),
            &path_b,
            sentinel,
            Some(expected_a.clone()),
        );
        assert!(!ok);
        let e = err.expect("typed identity refusal");
        assert!(e.contains("stale_ref"), "got: {e}");
        assert!(!e.contains(sentinel), "got: {e}");
        assert_eq!(fx.dup_a_text(), "");
        assert_eq!(fx.dup_b_text(), "");
        fx.nudge_dup_a();
        let path_a = entry_str(&dups[0], "path");
        let (ok, _via, err) =
            crate::uia::uia_set_value_expected(fx.hwnd_i64(), &path_a, sentinel, Some(expected_a));
        assert!(!ok, "rect shift after snapshot must refuse");
        let e = err.expect("typed identity refusal");
        assert!(e.contains("stale_ref"), "got: {e}");
        assert_eq!(fx.dup_a_text(), "");
    }

    #[test]
    fn already_present_value_stays_ok_verified() {
        let _g = crate::fixture::desktop();
        let (fx, bg, wpath, _ro) = edit_paths();
        unsafe {
            let t: Vec<u16> = "same-value"
                .encode_utf16()
                .chain(std::iter::once(0))
                .collect();
            SetWindowTextW(fx.edit(), t.as_ptr());
        }
        let fp = live_fp(fx.hwnd(), "path", &wpath);
        let actions = vec![
            serde_json::json!({"type": "set_value", "element": format!("path:{wpath}"), "text": "same-value", "expect_fp": fp}),
        ];
        let (_, first) = burst_bg(&actions, &bg, false);
        assert_eq!(first.get("ok"), Some(&Value::from(true)), "{first:?}");
        assert_eq!(
            first.get("effect"),
            Some(&Value::from("verified")),
            "{first:?}"
        );
    }

    #[test]
    fn dry_run_type_and_set_value_validate_the_gate_writing_nothing() {
        let _g = crate::fixture::desktop();
        let (fx, bg, wpath, ropath) = edit_paths();
        let fp_w = live_fp(fx.hwnd(), "path", &wpath);
        let fp_ro = live_fp(fx.hwnd(), "path", &ropath);
        let fp_btn = live_fp(fx.hwnd(), "name", "OK");
        for (typ, element, fp) in [
            ("set_value", format!("path:{ropath}"), &fp_ro),
            ("type", format!("path:{ropath}"), &fp_ro),
            ("type", "name:OK".to_string(), &fp_btn),
        ] {
            let actions = vec![
                serde_json::json!({"type": typ, "element": element, "text": "dry-secret", "expect_fp": fp}),
            ];
            let (out, first) = burst_bg(&actions, &bg, true);
            assert_eq!(
                first.get("ok"),
                Some(&Value::from(false)),
                "{typ} dry must validate gate: {first:?}"
            );
            assert_eq!(
                first.get("code").and_then(|c| c.as_str()),
                Some("background_unavailable"),
                "{first:?}"
            );
            assert!(!out.contains("dry-secret"), "{out}");
        }
        for typ in ["set_value", "type"] {
            let actions = vec![
                serde_json::json!({"type": typ, "element": format!("path:{wpath}"), "text": "dry-ok", "expect_fp": &fp_w}),
            ];
            let (_, first) = burst_bg(&actions, &bg, true);
            assert_eq!(
                first.get("ok"),
                Some(&Value::from(true)),
                "{typ} dry on writable: {first:?}"
            );
        }
        assert_eq!(fx.edit_text(), "", "dry runs must never call a setter");
        assert_eq!(fx.ro_text(), "");
    }

    #[test]
    #[ignore = "live owner-desktop focus-invariance: run with --ignored on an interactive session"]
    fn owner_desktop_pattern_write_leaves_focus_foreground_and_zorder_unchanged() {
        let _g = crate::fixture::desktop();
        let fg_before = crate::fixture::foreground_now();
        if fg_before == 0 {
            println!(
                "SKIP no interactive desktop: foreground window is 0; no owner session to protect"
            );
            return;
        }
        let fx = crate::fixture::Fixture::new();
        let hwnd = fx.hwnd_i64();
        let focus_of = |h: HWND| -> i64 {
            unsafe {
                let thread = GetWindowThreadProcessId(h, std::ptr::null_mut());
                let mut info: GUITHREADINFO = std::mem::zeroed();
                info.cbSize = std::mem::size_of::<GUITHREADINFO>() as u32;
                if thread != 0 && GetGUIThreadInfo(thread, &mut info) != 0 {
                    info.hwndFocus as i64
                } else {
                    0
                }
            }
        };
        let z_neighbours =
            |h: HWND| -> (i64, i64) { unsafe { (GetWindow(h, 3) as i64, GetWindow(h, 2) as i64) } };
        let entry = live_entries_by_aid(fx.hwnd(), "100")[0].clone();
        let path = entry_str(&entry, "path");
        let fp = entry_str(&entry, "fp");
        let focus_before = focus_of(fx.hwnd());
        let z_before = z_neighbours(fx.hwnd());
        crate::fixture::reset_events();
        let actions = vec![
            serde_json::json!({"type": "set_value", "element": format!("path:{path}"), "text": "owner-focus-probe", "expect_fp": fp}),
        ];
        let out = do_burst(&DoArgs {
            target: Some(serde_json::json!({ "hwnd": hwnd })),
            ..DoArgs::new(&actions)
        });
        let payload = sc(&out);
        let results = payload["results"].as_array().expect("results");
        assert_eq!(results[0]["ok"], Value::from(true), "{out}");
        assert_eq!(fx.edit_text(), "owner-focus-probe");
        let fg_after = crate::fixture::foreground_now();
        assert_eq!(
            fg_after, fg_before,
            "owner-desktop foreground changed during pattern write: {fg_before} -> {fg_after}"
        );
        let focus_after = focus_of(fx.hwnd());
        assert_eq!(
            focus_after, focus_before,
            "target-thread keyboard focus changed during pattern write: {focus_before} -> {focus_after}"
        );
        assert_eq!(
            z_neighbours(fx.hwnd()),
            z_before,
            "z-order neighbours changed"
        );
        let activations = crate::fixture::events()
            .iter()
            .filter(|e| {
                matches!(
                    e,
                    crate::fixture::FixtureEvent::Activate { active: true, .. }
                )
            })
            .count();
        assert_eq!(activations, 0, "fixture window activated during the write");
        println!("OWNER_FOCUS_OK fg={fg_before} focus={focus_before} z={z_before:?} activations=0");
    }

    #[test]
    fn redacted_state_never_contains_the_value() {
        let sentinel = "redact-sentinel-value";
        let s = redacted_state("value", sentinel);
        assert!(!s.contains(sentinel), "{s}");
        assert!(
            s.contains(&format!("value_len={}", sentinel.chars().count())),
            "{s}"
        );
        assert_eq!(state_hash("a"), state_hash("a"));
        assert_ne!(state_hash("a"), state_hash("b"));
    }

    /// ROOT-CAUSE REGRESSION: the fixture EDIT refuses real typing.
    ///
    /// `ValuePattern.SetValue` is performed by the UIA provider, which focuses
    /// the control first; the off-screen fixture EDIT then holds keyboard
    /// focus and the owner's keystrokes land in the document at the caret
    /// (observed: "www" prepended to the written value, which made
    /// `set_value_success_writes_and_never_echoes` fail on a real machine).
    /// The fixture guard must make that impossible: inject the same messages
    /// real typing sends and assert the document is untouched, while the
    /// provider write still lands its exact value.
    #[test]
    fn fixture_edit_refuses_external_typing() {
        let _g = crate::fixture::desktop();
        let f = crate::fixture::Fixture::private();
        crate::fixture::reset_swallowed_keys(f.edit());
        unsafe {
            let t: Vec<u16> = "keep".encode_utf16().chain(std::iter::once(0)).collect();
            SetWindowTextW(f.edit(), t.as_ptr());
            for ch in ['w' as u16, 'w' as u16, 'w' as u16] {
                PostMessageW(f.edit(), 0x0102, ch as usize, 1);
            }
            PostMessageW(f.edit(), 0x0302, 0, 0); // WM_PASTE
            std::thread::sleep(std::time::Duration::from_millis(80));
        }
        assert_eq!(
            f.edit_text(),
            "keep",
            "external keyboard input must not reach the fixture document"
        );
        assert!(
            crate::fixture::swallowed_key_count(f.edit()) >= 4,
            "the guard must have seen the injected messages, got {}",
            crate::fixture::swallowed_key_count(f.edit())
        );
        println!(
            "FIXTURE_TYPING_GUARD_OK swallowed={} text={:?}",
            crate::fixture::swallowed_key_count(f.edit()),
            f.edit_text()
        );
    }

    /// `ValuePattern.SetValue` REPLACES and uses no keystroke messages, so
    /// the fixture's typing guard cannot change what the product does.
    #[test]
    fn value_pattern_set_value_replaces_without_keystrokes() {
        let _g = crate::fixture::desktop();
        let f = crate::fixture::Fixture::private();
        let model = crate::shot::element_model(f.hwnd(), crate::UIA_DEPTH_LIMIT, 0);
        let entry = model
            .entries
            .iter()
            .find(|e| e.get("auto_id").and_then(|v| v.as_str()) == Some("100"))
            .expect("writable EDIT");
        let path = entry
            .get("path")
            .and_then(|v| v.as_str())
            .unwrap()
            .to_string();
        unsafe {
            let t: Vec<u16> = "abc".encode_utf16().chain(std::iter::once(0)).collect();
            SetWindowTextW(f.edit(), t.as_ptr());
        }
        println!("SETVALUE_PRE text={:?}", f.edit_text());
        let (ok, via, err) = crate::uia::uia_set_value(f.hwnd_i64(), &path, "xyz");
        println!(
            "SETVALUE_POST ok={ok} via={via} err={err:?} text={:?}",
            f.edit_text()
        );
        assert_eq!(
            f.edit_text(),
            "xyz",
            "SetValue must REPLACE the control text, not append"
        );
        println!(
            "SETVALUE_SWALLOWED_KEYS={} (0 = no external typing during the write)",
            crate::fixture::swallowed_key_count(f.edit())
        );
        unsafe {
            let thread = GetWindowThreadProcessId(f.hwnd(), std::ptr::null_mut());
            let mut info: GUITHREADINFO = std::mem::zeroed();
            info.cbSize = std::mem::size_of::<GUITHREADINFO>() as u32;
            if GetGUIThreadInfo(thread, &mut info) != 0 {
                println!(
                    "SETVALUE_FOCUS edit_focused={} (provider focus is why the fixture guard exists)",
                    info.hwndFocus == f.edit()
                );
            }
        }
        println!("SETVALUE_SEMANTICS_OK replace=xyz keystrokes=0");
    }

    /// Gap-1 proof: a writable EDIT is written through the pattern on the
    /// owner's desktop, read back equal, and the value is never echoed.
    #[test]
    fn set_value_success_writes_and_never_echoes() {
        let _g = crate::fixture::desktop();
        let fg_before = crate::fixture::foreground_now();
        let (fx, bg, wpath, _ro) = edit_paths();
        assert_eq!(
            fx.edit_text(),
            "",
            "the fixture EDIT must start empty (external typing is refused)"
        );
        let secret = "fixture-secret-4821";
        let fp = live_fp(fx.hwnd(), "path", &wpath);
        let actions = vec![
            serde_json::json!({"type": "set_value", "element": format!("path:{wpath}"), "text": secret, "expect_fp": fp}),
        ];
        let (out, first) = burst_bg(&actions, &bg, false);
        assert_eq!(first.get("ok"), Some(&Value::from(true)), "{first:?}");
        assert_eq!(
            first.get("effect"),
            Some(&Value::from("verified")),
            "{first:?}"
        );
        assert!(first.get("code").is_none(), "{first:?}");
        assert!(
            !out.contains(secret),
            "the write must never echo the text value"
        );
        assert_eq!(fx.edit_text(), secret);
        println!("SET_VALUE_READBACK=verified");
        crate::fixture::check_foreground_left_clean(fx.hwnd_i64(), fg_before, "set_value:success");
        println!(
            "FG_INFO: set_value: before={fg_before} after={} fixture={} (written)",
            fg_now(),
            fx.hwnd_i64()
        );
    }

    /// Dry-run on a writable EDIT validates the pattern path and writes
    /// nothing; the foreground contract is stable.
    #[test]
    fn set_value_dry_run_leaves_foreground_clean() {
        let _g = crate::fixture::desktop();
        let fg_before = crate::fixture::foreground_now();
        let (fx, bg, wpath, _ro) = edit_paths();
        let _ = fx.hwnd();
        let fp = live_fp(fx.hwnd(), "path", &wpath);
        let actions = vec![
            serde_json::json!({"type": "set_value", "element": format!("path:{wpath}"), "text": "no-focus-probe", "expect_fp": fp}),
        ];
        let (_, first) = burst_bg(&actions, &bg, true);
        assert_eq!(first.get("ok"), Some(&Value::from(true)), "{first:?}");
        assert_eq!(first.get("dry_run"), Some(&Value::from(true)), "{first:?}");
        assert_eq!(fx.edit_text(), "", "dry_run must write nothing");
        crate::fixture::check_foreground_left_clean(fx.hwnd_i64(), fg_before, "set_value:dry_run");
    }

    /// Gap-1 proof (fails before the fix, passes after): a fingerprint from
    /// an older snapshot must not silently address a different control.
    /// Resolve the live OK button, then invoke it with a WRONG expect_fp:
    /// the burst must refuse with a typed stale_ref (plus fresh-snapshot
    /// recovery advice), never act.
    #[test]
    fn invoke_stale_fp_refused_with_typed_error() {
        let _g = crate::fixture::desktop();
        let (fx, bg, _w, _ro) = edit_paths();
        let _ = fx.hwnd();
        let actions = vec![
            serde_json::json!({"type": "invoke", "element": "name:OK", "expect_fp": "definitely-wrong-fingerprint"}),
        ];
        let (_, first) = burst_bg(&actions, &bg, true);
        assert_eq!(
            first.get("ok"),
            Some(&Value::from(false)),
            "stale fp must refuse, got: {first:?}"
        );
        let e = first.get("error").and_then(|v| v.as_str()).unwrap_or("");
        assert!(
            e.contains("stale_ref"),
            "refusal must be typed stale_ref, got: {e}"
        );
        assert!(
            e.contains("fresh"),
            "refusal must advise a fresh snapshot, got: {e}"
        );
        assert_eq!(first.get("resolution"), Some(&Value::from("stale")));
    }

    /// A stale fingerprint on the owner desktop refuses with typed
    /// stale_ref before any pattern call, exactly like invoke.
    #[test]
    fn set_value_stale_fp_refused_with_typed_error() {
        let _g = crate::fixture::desktop();
        let (fx, bg, wpath, _ro) = edit_paths();
        let _ = fx.hwnd();
        let _ = wpath;
        let actions = vec![
            serde_json::json!({"type": "set_value", "element": "name:OK", "text": "hi", "expect_fp": "definitely-wrong-fingerprint"}),
        ];
        let (_, first) = burst_bg(&actions, &bg, true);
        assert_eq!(first.get("ok"), Some(&Value::from(false)), "{first:?}");
        assert_eq!(
            first.get("code").and_then(|c| c.as_str()),
            Some("stale_ref"),
            "{first:?}"
        );
        let e = first.get("error").and_then(|v| v.as_str()).unwrap_or("");
        assert!(e.contains("stale_ref"), "got: {e}");
        assert!(e.contains("fresh"), "got: {e}");
        assert_eq!(first.get("resolution"), Some(&Value::from("stale")));
    }

    #[test]
    fn invoke_matching_fp_resolves() {
        let _g = crate::fixture::desktop();
        let (fx, bg, _w, _ro) = edit_paths();
        let _ = fx.hwnd();
        let model = crate::shot::element_model(fx.hwnd(), crate::UIA_DEPTH_LIMIT, 0);
        let entry = model
            .entries
            .iter()
            .find(|e| e.get("name").and_then(|v| v.as_str()) == Some("OK"))
            .expect("fixture must list the OK button");
        let fp = entry
            .get("fp")
            .and_then(|v| v.as_str())
            .expect("entry must carry fp");
        let actions =
            vec![serde_json::json!({"type": "invoke", "element": "name:OK", "expect_fp": fp})];
        let (_, first) = burst_bg(&actions, &bg, true);
        assert_eq!(
            first.get("ok"),
            Some(&Value::from(true)),
            "matching fp must resolve, got: {first:?}"
        );
        assert_eq!(first.get("resolution"), Some(&Value::from("found")));
    }

    #[test]
    fn invoke_pre_resize_fp_refused_stale_ref() {
        let _g = crate::fixture::desktop();
        let (fx, bg, _w, _ro) = edit_paths();
        let _ = fx.hwnd();
        let fp_of_ok = |fx: &crate::fixture::Fixture| {
            let model = crate::shot::element_model(fx.hwnd(), crate::UIA_DEPTH_LIMIT, 0);
            model
                .entries
                .iter()
                .find(|e| e.get("name").and_then(|v| v.as_str()) == Some("OK"))
                .expect("fixture must list the OK button")
                .get("fp")
                .and_then(|v| v.as_str())
                .expect("entry must carry fp")
                .to_string()
        };
        let fp_before = fp_of_ok(&fx);
        crate::shot::bump_window_geometry_generation();
        let actions = vec![
            serde_json::json!({"type": "invoke", "element": "name:OK", "expect_fp": fp_before}),
        ];
        let (_, first) = burst_bg(&actions, &bg, true);
        assert_eq!(
            first.get("ok"),
            Some(&Value::from(false)),
            "pre-resize fp must refuse, got: {first:?}"
        );
        assert_eq!(
            first.get("code").and_then(|c| c.as_str()),
            Some("stale_ref"),
            "{first:?}"
        );
        let e = first.get("error").and_then(|v| v.as_str()).unwrap_or("");
        assert!(
            e.contains("stale_ref"),
            "refusal must be typed stale_ref, got: {e}"
        );
        let fp_after = fp_of_ok(&fx);
        assert_ne!(
            fp_before, fp_after,
            "geometry generation bump must change fp"
        );
        let actions = vec![
            serde_json::json!({"type": "invoke", "element": "name:OK", "expect_fp": fp_after}),
        ];
        let (_, second) = burst_bg(&actions, &bg, true);
        assert_eq!(
            second.get("ok"),
            Some(&Value::from(true)),
            "fresh fp must resolve, got: {second:?}"
        );
    }

    #[test]
    fn wait_for_state_aliases_resolve_against_burst_target() {
        let _g = crate::fixture::desktop();
        let (fx, bg, _w, _ro) = edit_paths();
        let _ = fx.hwnd();
        let actions = vec![
            serde_json::json!({"type": "wait_for", "element": "name:OK", "state": "exists", "timeout_ms": 3000, "poll_ms": 50}),
            serde_json::json!({"type": "wait_for", "state": "window_appear", "timeout_ms": 200, "poll_ms": 50}),
        ];
        let (payload, first) = burst_bg(&actions, &bg, true);
        let results: Vec<Value> = serde_json::from_str(&payload)
            .ok()
            .and_then(|v: Value| v.get("structuredContent").cloned())
            .and_then(|sc| sc.get("results").cloned())
            .and_then(|r| r.as_array().cloned())
            .unwrap_or_default();
        assert_eq!(
            results.len(),
            2,
            "both alias waits must report, payload: {payload}"
        );
        assert_eq!(
            first.get("type").and_then(|v| v.as_str()),
            Some("wait_for"),
            "{first:?}"
        );
        assert_eq!(
            results[0].get("ok"),
            Some(&Value::from(true)),
            "element exists alias must satisfy: {:?}",
            results[0]
        );
        assert_eq!(
            results[0].get("satisfied"),
            Some(&Value::from(true)),
            "{:?}",
            results[0]
        );
        assert!(
            results[0].get("satisfied_by").is_some_and(|v| !v.is_null()),
            "alias element wait must name satisfied_by: {:?}",
            results[0]
        );
        assert_eq!(
            results[1].get("ok"),
            Some(&Value::from(true)),
            "window_appear alias must not error: {:?}",
            results[1]
        );
        assert!(
            results[1].get("error").is_none(),
            "window_appear alias must not carry an error: {:?}",
            results[1]
        );
    }

    /// Gap-2 proof: the detection logic under test. Blocked exactly when the
    /// target is determinably elevated and this process is not -- elevated
    /// self may inject, unknown targets fail open.
    #[test]
    fn uipi_predicate_matrix() {
        assert!(crate::uipi_blocked(Some(true), false));
        assert!(!crate::uipi_blocked(Some(true), true));
        assert!(!crate::uipi_blocked(Some(false), false));
        assert!(!crate::uipi_blocked(Some(false), true));
        assert!(!crate::uipi_blocked(None, false));
        assert!(!crate::uipi_blocked(None, true));
        println!("UIPI_PREDICATE_MATRIX_OK=blockediff-target-elevated-and-self-not");
    }

    /// Gap-2 proof: the refusal text names the elevated target and the
    /// recovery, pinned by essentials (never byte-exact). The live
    /// end-to-end (medium server vs elevated target) is unproducible on a
    /// box with EnableLUA=0, where every process token reads elevated;
    /// reproduce it on a UAC-on box by running the server unelevated and
    /// aiming a dry_run background action at an elevated window.
    #[test]
    fn uipi_refusal_text_names_target_and_recovery() {
        let e = format_uipi_refusal("Taskmgr.exe", 1234, 5678);
        assert!(
            e.starts_with("uipi_blocked:"),
            "refusal must be typed, got: {e}"
        );
        for bit in ["Taskmgr.exe", "1234", "5678", "elevated", "dry_run"] {
            assert!(e.contains(bit), "refusal must name {bit}, got: {e}");
        }
    }

    #[test]
    fn uipi_own_process_readable_and_own_window_unblocked() {
        let _g = crate::fixture::desktop();
        let me_pid = std::process::id();
        assert!(
            crate::process_elevated(me_pid).is_some(),
            "own process token must be readable"
        );
        let f = crate::fixture::Fixture::private();
        assert!(
            uipi_refusal(f.hwnd_i64()).is_none(),
            "same-integrity target must never refuse"
        );
    }

    #[test]
    fn uipi_background_dry_run_reports_normally_when_not_elevated() {
        let _g = crate::fixture::desktop();
        let (fx, bg) = fixture_bg();
        let _ = fx.hwnd();
        let actions = vec![serde_json::json!({"type": "click", "x": 1, "y": 1})];
        let (_, first) = burst_bg(&actions, &bg, true);
        assert_eq!(
            first.get("ok"),
            Some(&Value::from(true)),
            "non-elevated dry_run must still report ok, got: {first:?}"
        );
        assert!(
            first.get("blocked_by_uipi").is_none(),
            "non-elevated target must carry no UIPI flag, got: {first:?}"
        );
    }

    #[test]
    fn set_value_reresolve_failure_typed() {
        let _g = crate::fixture::desktop();
        let f = crate::fixture::Fixture::private();
        let (ok, via, err) = crate::uia::uia_set_value(f.hwnd_i64(), "9999", "x");
        assert!(!ok);
        let e = err.expect("stale path must be typed, never silent");
        assert!(
            e.contains("went stale") || e.contains("resolve failed"),
            "re-resolution failure must be typed, got: {e}"
        );
        assert!(
            via.is_empty() || via == "none",
            "resolve failure carries empty via, got: {via}"
        );
    }

    #[test]
    fn set_value_burst_continues_after_failure() {
        let _g = crate::fixture::desktop();
        let (fx, bg, wpath, _ro) = edit_paths();
        let _ = fx.hwnd();
        let fp = live_fp(fx.hwnd(), "path", &wpath);
        let actions = vec![
            serde_json::json!({"type": "set_value", "element": "name:NoSuchXYZ", "text": "x"}),
            serde_json::json!({"type": "set_value", "element": format!("path:{wpath}"), "text": "after-failure", "expect_fp": fp}),
        ];
        let out = do_burst(&DoArgs {
            background: Some(bg.to_string()),
            ..DoArgs::new(&actions)
        });
        let outer: Value = serde_json::from_str(&out).expect("outer");
        let payload = outer["structuredContent"].clone();
        let res = payload["results"].as_array().expect("results");
        assert_eq!(res.len(), 2);
        assert_eq!(res[0].get("ok"), Some(&Value::from(false)), "{res:?}");
        assert_eq!(res[1].get("ok"), Some(&Value::from(true)), "{res:?}");
        assert_eq!(fx.edit_text(), "after-failure");
    }

    fn sc(out: &str) -> Value {
        let outer: Value = serde_json::from_str(out).expect("outer frame");
        outer
            .get("structuredContent")
            .cloned()
            .expect("structuredContent payload")
    }

    /// The foreground handle is the property the tool CAN violate, so a
    /// harness-owned foreground fails strictly ÔÇö with no exemption, and with
    /// both HWNDs plus the new owner's module in the message. A foreground
    /// change onto a window this process does NOT own is a third party taking
    /// focus (owner activity, shell churn, a parallel test binary): the gate
    /// re-baselines and samples again rather than blaming the tool, because
    /// attributing another process's activation to the harness is a false
    /// alarm, not evidence. See `fixture::assert_foreground_held_owned` for
    /// the decision rule, the sample bound and the log lines.
    fn assert_foreground_held(before: i64, owned: &crate::fixture::OwnedWindows, what: &str) {
        crate::fixture::assert_foreground_held_owned(before, owned, what);
    }

    /// Pointer movement is TELEMETRY, never a failure. The tool cannot move
    /// the pointer on these paths (no `SetCursorPos`/`SendInput` outside
    /// `src/gate.rs`, and no cursor permit is passed), while the owner using
    /// the machine moves it constantly ÔÇö a positional assertion here would be
    /// a flaky gate, not evidence. Report the delta and continue.
    fn report_pointer(before: (i64, i64), what: &str) {
        let after = cursor_now();
        if after == before {
            return;
        }
        println!(
            "CURSOR_EXTERNAL: {what}: pointer moved before={before:?} after={after:?} delta=({}, {}); telemetry only (no cursor API on this path)",
            after.0 - before.0,
            after.1 - before.1
        );
    }

    fn wait_until(mut f: impl FnMut() -> bool) -> bool {
        let deadline = Instant::now() + Duration::from_secs(3);
        while Instant::now() < deadline {
            if f() {
                return true;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        f()
    }

    /// LIVE no-steal proof (stronger claim): set_value and type-on-element
    /// write through the pattern on the owner's desktop, read back equal,
    /// and the foreground window does not move. No flags, no pointer, no
    /// SendInput.
    #[test]
    fn uia_text_entry_succeeds_on_owner_desktop_without_steal() {
        let _g = crate::fixture::desktop();
        let fx = crate::fixture::Fixture::private();
        let hwnd = fx.hwnd_i64();
        let fg_before = crate::fixture::foreground_now();
        let fp = live_fp(fx.hwnd(), "auto_id", "100");
        let actions = vec![
            serde_json::json!({"type": "set_value", "element": "auto_id:100", "text": "pattern-text-1", "expect_fp": fp}),
            serde_json::json!({"type": "type", "element": "auto_id:100", "text": "pattern-text-2", "expect_fp": fp}),
        ];
        let out = do_burst(&DoArgs {
            target: Some(serde_json::json!({ "hwnd": hwnd })),
            ..DoArgs::new(&actions)
        });
        let payload = sc(&out);
        let results = payload["results"].as_array().expect("results");
        for (k, r) in results.iter().enumerate() {
            assert_eq!(r["ok"], Value::from(true), "action {k}: {r}");
            assert_eq!(r["via"], Value::from("uia-set-value"), "action {k}: {r}");
            assert_eq!(r["effect"], Value::from("verified"), "action {k}: {r}");
        }
        assert_eq!(fx.edit_text(), "pattern-text-2");
        assert_eq!(payload["sendinput_calls"], Value::from(0));
        assert_eq!(payload["events"], Value::from(0));
        assert_eq!(
            crate::fixture::foreground_now(),
            fg_before,
            "pattern writes must not move the foreground window"
        );
        println!(
            "UIA_TEXT_OWNER_OK writes=2 fg_before={fg_before} fg_after={}",
            crate::fixture::foreground_now()
        );
        let scoped = do_burst(&DoArgs {
            target: Some(serde_json::json!({ "hwnd": hwnd })),
            desktop: Some("hidden".to_string()),
            ..DoArgs::new(&actions)
        });
        let sp = sc(&scoped);
        let sr = sp["results"].as_array().expect("results");
        for (k, r) in sr.iter().enumerate() {
            assert_eq!(r["ok"], Value::from(true), "scoped action {k}: {r}");
        }
        assert!(
            sp.get("hidden_desktop").is_none(),
            "target-wins must not launch a hidden program: {sp}"
        );
        assert_eq!(fx.edit_text(), "pattern-text-2");
        assert_eq!(crate::fixture::foreground_now(), fg_before);
        println!("UIA_TEXT_SCOPE_OK owner writes=2 hidden-with-target writes=2");
    }

    /// SAFETY: `desktop:"hidden"` plus an explicit ordinary target is just
    /// an ordinary target: posted keyboard goes to the locked window (never
    /// SendInput, never the foreground), like any target-locked burst. The
    /// private-desktop permission is still EARNED, never granted by the flag.
    #[test]
    fn hidden_flag_with_an_ordinary_target_earns_nothing() {
        let _g = crate::fixture::desktop();
        let fx = crate::fixture::Fixture::private();
        let hwnd = fx.edit() as i64;
        let actions = vec![
            serde_json::json!({"type": "type", "text": "x"}),
            serde_json::json!({"type": "key", "name": "a"}),
            serde_json::json!({"type": "hotkey", "keys": ["ctrl", "c"]}),
        ];
        let out = do_burst(&DoArgs {
            target: Some(serde_json::json!({ "hwnd": hwnd })),
            desktop: Some("hidden".to_string()),
            ..DoArgs::new(&actions)
        });
        let payload = sc(&out);
        let results = payload["results"].as_array().expect("results");
        for (k, r) in results.iter().enumerate() {
            assert_eq!(r["ok"], Value::from(true), "action {k}: {r}");
            assert_eq!(
                r["delivered"],
                Value::from("posted"),
                "action {k} must post to the locked target: {r}"
            );
        }
        assert_eq!(payload["sendinput_calls"], Value::from(0));
        assert_eq!(
            payload["ok"],
            Value::from(true),
            "a hidden flag with an explicit target must keep the target-win verdict: {payload}"
        );
        assert!(!private_desktop_earned(false, "hidden-x", Some("hidden-x")));
        assert!(!private_desktop_earned(true, "hidden-x", Some("Default")));
        assert!(!private_desktop_earned(true, "", Some("hidden-x")));
        assert!(private_desktop_earned(true, "hidden-x", Some("hidden-x")));
        println!("HIDDEN_BYPASS_CLOSED_OK posted=3 sendinput=0");
    }

    /// The desktop-name read is real: an ordinary fixture lives on the
    /// owner's desktop, never on a made-up private one.
    #[test]
    fn window_desktop_name_reads_a_real_desktop() {
        let _g = crate::fixture::desktop();
        let fx = crate::fixture::Fixture::private();
        let name = crate::window_desktop_name(fx.hwnd()).expect("desktop name readable");
        assert!(!name.is_empty(), "desktop name must not be empty");
        assert_ne!(name, "puppet-hidden-does-not-exist");
        assert_eq!(
            crate::window_desktop_name(std::ptr::null_mut()),
            None,
            "a null window has no desktop"
        );
        println!("WINDOW_DESKTOP_NAME_OK name={name:?}");
    }

    /// LIVE: a target-locked burst delivers a posted click and posted text
    /// to an offscreen fixture window (its own WndProc counts the click, the
    /// EDIT guard counts the swallowed WM_CHAR) while GetForegroundWindow
    /// and GetCursorPos stay exactly where they were. No flags, no pointer,
    /// no focus, no SendInput.
    #[test]
    fn live_target_post_delivers_without_stealing() {
        let _g = crate::fixture::desktop();
        let fx = crate::fixture::Fixture::private();
        let hwnd = fx.hwnd_i64();
        crate::fixture::reset_msg_counts();
        crate::fixture::reset_swallowed_keys(fx.edit());
        crate::fixture::reset_swallowed_keys(fx.edit_ro());
        let fg_before = crate::fixture::foreground_now();
        let owned = crate::fixture::OwnedWindows::new().with_fixture(&fx);
        let cur_before = cursor_now();
        let actions = vec![
            serde_json::json!({"type": "click", "x": 20, "y": 90}),
            serde_json::json!({"type": "type", "text": "hi"}),
        ];
        let out = do_burst(&DoArgs {
            target: Some(serde_json::json!({ "hwnd": hwnd })),
            ..DoArgs::new(&actions)
        });
        let payload = sc(&out);
        let results = payload["results"].as_array().expect("results");
        assert_eq!(results[0]["ok"], Value::from(true), "click: {results:?}");
        assert_eq!(
            results[1]["ok"],
            Value::from(true),
            "plain type posts to the locked target: {results:?}"
        );
        assert_eq!(results[1]["delivered"], Value::from("posted"));
        assert_eq!(results[1]["effect"], Value::from("unverified"));
        assert_eq!(results[1]["posted"], Value::from(2), "h+i = 2 WM_CHAR");
        assert!(
            payload["foregroundUnchanged"].is_boolean(),
            "telemetry must be reported: {payload}"
        );
        assert!(
            payload["cursorUnchanged"].is_boolean(),
            "telemetry must be reported: {payload}"
        );
        assert_eq!(payload["target_locked"], Value::from(hwnd));
        assert!(
            payload["mode"].is_null(),
            "per-action mode lives on results"
        );
        assert_eq!(results[0]["mode"], Value::from("background"));

        assert!(
            wait_until(|| {
                let (down, up, ..) = crate::fixture::msg_counts();
                down >= 1 && up >= 1
            }),
            "posted click pair must reach the target, got: {:?}",
            crate::fixture::msg_counts()
        );
        let (down, up, mv, _kd, _ch) = crate::fixture::msg_counts();
        assert!(
            down >= 1 && up >= 1,
            "down/up pair must arrive: {down}/{up}"
        );
        assert_eq!(mv, 0, "a plain click must not post WM_MOUSEMOVE");
        assert!(
            wait_until(|| {
                crate::fixture::swallowed_key_count(fx.edit())
                    + crate::fixture::swallowed_key_count(fx.edit_ro())
                    >= 2
            }),
            "posted WM_CHAR must reach a text control, swallowed(edit)={} swallowed(ro)={}",
            crate::fixture::swallowed_key_count(fx.edit()),
            crate::fixture::swallowed_key_count(fx.edit_ro())
        );
        assert_eq!(
            fx.edit_text(),
            "",
            "the guard swallows instead of inserting"
        );
        assert_foreground_held(fg_before, &owned, "post-delivery burst");
        report_pointer(cur_before, "post-delivery burst");
        assert_eq!(
            payload["sendinput_calls"],
            Value::from(0),
            "a target burst never calls SendInput"
        );
    }

    /// LIVE: plain `type` posts WM_CHAR to the locked target's text
    /// control ÔÇö delivery, not proof of effect. The fixture guard swallows
    /// the characters (counter proof they arrived) instead of inserting
    /// them, so the EDIT stays empty while the post count is exact.
    #[test]
    fn live_type_posts_wm_char_to_the_locked_target() {
        let _g = crate::fixture::desktop();
        let fx = crate::fixture::Fixture::private();
        let hwnd = fx.hwnd_i64();
        crate::fixture::reset_msg_counts();
        crate::fixture::reset_swallowed_keys(fx.edit());
        crate::fixture::reset_swallowed_keys(fx.edit_ro());
        let actions = vec![serde_json::json!({
            "type": "type", "text": "hi"
        })];
        let out = do_burst(&DoArgs {
            target: Some(serde_json::json!({ "hwnd": hwnd })),
            ..DoArgs::new(&actions)
        });
        let payload = sc(&out);
        let r = &payload["results"][0];
        assert_eq!(r["ok"], Value::from(true), "type posts: {r}");
        assert_eq!(r["delivered"], Value::from("posted"), "{r}");
        assert_eq!(r["effect"], Value::from("unverified"), "{r}");
        assert_eq!(r["posted"], Value::from(2), "h+i = 2 WM_CHAR: {r}");
        assert_eq!(
            fx.edit_text(),
            "",
            "the guard swallows instead of inserting"
        );
        assert!(
            wait_until(|| {
                crate::fixture::swallowed_key_count(fx.edit())
                    + crate::fixture::swallowed_key_count(fx.edit_ro())
                    >= 2
            }),
            "posted WM_CHAR must reach a text control, swallowed(edit)={} swallowed(ro)={}",
            crate::fixture::swallowed_key_count(fx.edit()),
            crate::fixture::swallowed_key_count(fx.edit_ro())
        );
        assert_eq!(payload["sendinput_calls"], Value::from(0));
        println!("TYPE_POSTED_OK text=\"\"");
    }

    /// LIVE: a posted element click is delivery, not proof. The fixture EDIT
    /// has no Invoke pattern, so the click is posted at its centre; its
    /// readable state (text/enabled) does not change, and the action must
    /// report `background_unavailable` with `delivered:"posted"` instead of
    /// claiming success.
    #[test]
    fn live_posted_element_click_with_unchanged_state_is_refused() {
        let _g = crate::fixture::desktop();
        let fx = crate::fixture::Fixture::private();
        let hwnd = fx.hwnd_i64();
        let fp = live_fp(fx.hwnd(), "auto_id", "100");
        let actions = vec![serde_json::json!({
            "type": "click", "element": "auto_id:100", "expect_fp": fp
        })];
        let out = do_burst(&DoArgs {
            target: Some(serde_json::json!({ "hwnd": hwnd })),
            ..DoArgs::new(&actions)
        });
        let payload = sc(&out);
        let r = &payload["results"][0];
        assert_eq!(r["delivered"], Value::from("posted"), "{r}");
        assert_eq!(r["effect"], Value::from("unchanged"), "{r}");
        assert_eq!(r["ok"], Value::from(false), "{r}");
        assert_eq!(r["code"], Value::from("background_unavailable"), "{r}");
        assert!(
            r["error"]
                .as_str()
                .unwrap_or("")
                .contains("state did not change"),
            "the refusal must name the unverified effect: {r}"
        );
        println!("POSTED_CLICK_HONESTY_OK effect=unchanged");
    }

    /// LIVE: hover is opt-in. The same click with `hover:true` posts exactly
    /// one WM_MOUSEMOVE before the pair; without it, none.
    #[test]
    fn live_hover_is_the_only_mouse_move() {
        let _g = crate::fixture::desktop();
        let fx = crate::fixture::Fixture::private();
        let hwnd = fx.hwnd_i64();
        crate::fixture::reset_msg_counts();
        let actions = vec![serde_json::json!({"type": "click", "x": 5, "y": 5, "hover": true})];
        let out = do_burst(&DoArgs {
            target: Some(serde_json::json!({ "hwnd": hwnd })),
            ..DoArgs::new(&actions)
        });
        assert_eq!(sc(&out)["results"][0]["ok"], Value::from(true));
        assert!(wait_until(|| crate::fixture::msg_counts().2 >= 1));
        assert_eq!(
            crate::fixture::msg_counts().2,
            1,
            "one hover move, not a journey"
        );
    }
    #[test]
    fn posted_click_plan_emits_dblclk_on_second_click() {
        let left2 = posted_click_messages("left", 2).expect("left plan");
        assert_eq!(
            left2,
            vec![(0x0201, 0x0001), (0x0202, 0), (0x0203, 0x0001), (0x0202, 0)]
        );
        let right2 = posted_click_messages("right", 2).expect("right plan");
        assert_eq!(right2[2], (0x0206, 0x0002));
        let mid2 = posted_click_messages("middle", 2).expect("middle plan");
        assert_eq!(mid2[2], (0x0209, 0x0010));
        let left1 = posted_click_messages("left", 1).expect("single");
        assert_eq!(left1, vec![(0x0201, 0x0001), (0x0202, 0)]);
        let left3 = posted_click_messages("left", 3).expect("triple");
        assert_eq!(left3[4], (0x0201, 0x0001));
        assert!(posted_click_messages("bogus", 1).is_none());
        println!("POSTED_CLICK_PLAN_OK dblclk=0x0203");
    }

    #[test]
    fn element_click_needs_posted_unless_single_left() {
        let m = |v: Value| v.as_object().unwrap().clone();
        assert!(!element_click_needs_posted(&m(
            serde_json::json!({"button": "left", "count": 1})
        )));
        assert!(!element_click_needs_posted(&m(serde_json::json!({}))));
        assert!(element_click_needs_posted(&m(
            serde_json::json!({"button": "right"})
        )));
        assert!(element_click_needs_posted(&m(
            serde_json::json!({"button": "middle"})
        )));
        assert!(element_click_needs_posted(&m(
            serde_json::json!({"count": 2})
        )));
        assert!(element_click_needs_posted(&m(
            serde_json::json!({"button": "bogus"})
        )));
        println!("ELEMENT_CLICK_POSTED_DECISION_OK");
    }

    #[test]
    fn live_element_right_click_posts_instead_of_invoking() {
        let _g = crate::fixture::desktop();
        let fx = crate::fixture::Fixture::private();
        let hwnd = fx.hwnd_i64();
        let (_reference, _key, fp) = live_ok_ref_key_fp(fx.hwnd());
        crate::fixture::reset_events();
        let actions = vec![serde_json::json!({
            "type": "click", "element": "name:OK", "button": "right", "expect_fp": fp
        })];
        let out = do_burst(&DoArgs {
            target: Some(serde_json::json!({ "hwnd": hwnd })),
            ..DoArgs::new(&actions)
        });
        let payload = sc(&out);
        let r = &payload["results"][0];
        assert_eq!(r["via"], Value::from("posted-click"), "{r}");
        assert_eq!(r["click_path"], Value::from("posted"), "{r}");
        assert_eq!(r["delivered"], Value::from("posted"), "{r}");
        assert!(
            wait_until(|| {
                crate::fixture::events().iter().any(|e| matches!(e, crate::fixture::FixtureEvent::Click { button, .. } if button == "right"))
            }),
            "the fixture must receive a right-button down, got: {:?}",
            crate::fixture::events()
        );
        println!("ELEMENT_RIGHT_CLICK_POSTED_OK");
    }

    #[test]
    fn live_double_click_posts_one_dblclk_not_two_downs() {
        let _g = crate::fixture::desktop();
        let fx = crate::fixture::Fixture::private();
        let hwnd = fx.hwnd_i64();
        crate::fixture::reset_msg_counts();
        let actions = vec![serde_json::json!({"type": "click", "x": 5, "y": 5, "count": 2})];
        let out = do_burst(&DoArgs {
            target: Some(serde_json::json!({ "hwnd": hwnd })),
            ..DoArgs::new(&actions)
        });
        assert_eq!(sc(&out)["results"][0]["ok"], Value::from(true));
        assert!(wait_until(|| crate::fixture::msg_counts().1 >= 2));
        let (down, up, ..) = crate::fixture::msg_counts();
        assert_eq!(
            (down, up),
            (1, 2),
            "second click is DBLCLK, not a second LBUTTONDOWN"
        );
        println!("DOUBLE_CLICK_POSTED_OK down={down} up={up}");
    }

    #[test]
    fn live_hover_action_posts_one_mousemove() {
        let _g = crate::fixture::desktop();
        let fx = crate::fixture::Fixture::private();
        let hwnd = fx.hwnd_i64();
        crate::fixture::reset_msg_counts();
        let actions = vec![serde_json::json!({"type": "hover", "x": 5, "y": 5})];
        let out = do_burst(&DoArgs {
            target: Some(serde_json::json!({ "hwnd": hwnd })),
            ..DoArgs::new(&actions)
        });
        let payload = sc(&out);
        let r = &payload["results"][0];
        assert_eq!(r["ok"], Value::from(true), "{r}");
        assert_eq!(r["posted"], Value::from(1), "{r}");
        assert!(wait_until(|| crate::fixture::msg_counts().2 >= 1));
        let (down, up, mov, ..) = crate::fixture::msg_counts();
        assert_eq!(
            (down, up, mov),
            (0, 0, 1),
            "hover posts one move and no button"
        );
        println!("HOVER_ACTION_OK posted=1");
    }

    #[test]
    fn live_paste_without_text_posts_ctrl_v_to_the_edit() {
        let _g = crate::fixture::desktop();
        let fx = crate::fixture::Fixture::private();
        let hwnd = fx.hwnd_i64();
        crate::fixture::reset_swallowed_keys(fx.edit());
        let actions = vec![serde_json::json!({"type": "paste"})];
        let out = do_burst(&DoArgs {
            target: Some(serde_json::json!({ "hwnd": hwnd })),
            ..DoArgs::new(&actions)
        });
        let payload = sc(&out);
        let r = &payload["results"][0];
        assert_eq!(r["ok"], Value::from(true), "{r}");
        assert_eq!(r["via"], Value::from("clipboard-ctrl-v"), "{r}");
        assert_eq!(r["posted"], Value::from(4), "{r}");
        assert!(
            wait_until(|| crate::fixture::swallowed_key_count(fx.edit()) >= 2),
            "Ctrl+V must reach the EDIT (guard counts swallowed keys), got {}",
            crate::fixture::swallowed_key_count(fx.edit())
        );
        println!("PASTE_CTRL_V_OK");
    }

    /// LIVE: drag is down/move/up at exact points; scroll is one wheel
    /// message at the point. Both delivered by message, never by pointer.
    #[test]
    fn live_drag_and_scroll_are_posted_not_pointer() {
        let _g = crate::fixture::desktop();
        let fx = crate::fixture::Fixture::private();
        let hwnd = fx.hwnd_i64();
        let cur_before = cursor_now();
        crate::fixture::reset_msg_counts();
        let actions = vec![
            serde_json::json!({"type": "drag", "from": [10, 10], "to": [40, 40]}),
            serde_json::json!({"type": "scroll", "x": 10, "y": 10, "amount": 2}),
        ];
        let out = do_burst(&DoArgs {
            target: Some(serde_json::json!({ "hwnd": hwnd })),
            ..DoArgs::new(&actions)
        });
        let payload = sc(&out);
        assert_eq!(payload["results"][0]["ok"], Value::from(true), "{payload}");
        assert_eq!(payload["results"][1]["ok"], Value::from(true), "{payload}");
        assert!(wait_until(|| {
            let (down, up, mv, _, _) = crate::fixture::msg_counts();
            down >= 1 && up >= 1 && mv >= 1
        }));
        let (down, up, mv, _, _) = crate::fixture::msg_counts();
        assert_eq!((down, up, mv), (1, 1, 1), "down, one move, up");
        assert!(wait_until(|| crate::fixture::wheel_count() >= 1));
        report_pointer(cur_before, "posted drag + wheel");
    }

    /// LIVE gate: no target and no flags refuses every injecting verb BEFORE
    /// acting - typed codes, zero events, desktop untouched.
    #[test]
    fn live_gate_refuses_without_target_or_flags() {
        let _g = crate::fixture::desktop();
        let fg_before = crate::fixture::foreground_now();
        let owned = crate::fixture::OwnedWindows::new();
        let cur_before = cursor_now();
        let actions = vec![
            serde_json::json!({"type": "click", "x": 5, "y": 5}),
            serde_json::json!({"type": "type", "text": "x"}),
            serde_json::json!({"type": "hotkey", "keys": ["ctrl", "c"]}),
            serde_json::json!({"type": "move", "dx": 5, "dy": 5}),
            serde_json::json!({"type": "invoke", "element": "name:OK"}),
        ];
        let out = do_burst(&DoArgs::new(&actions));
        let payload = sc(&out);
        let results = payload["results"].as_array().expect("results");
        let codes: Vec<&str> = results
            .iter()
            .map(|r| r["code"].as_str().unwrap_or(""))
            .collect();
        assert_eq!(
            codes,
            vec![
                "no_cursor_policy",
                "target_required",
                "target_required",
                "no_cursor_policy",
                "target_required",
            ],
            "gate matrix, got: {results:?}"
        );
        for r in results {
            assert_eq!(r["ok"], Value::from(false));
        }
        assert_eq!(payload["sendinput_calls"], Value::from(0));
        assert_eq!(payload["events"], Value::from(0));
        assert_foreground_held(fg_before, &owned, "gate refusal");
        report_pointer(cur_before, "gate refusal");
    }

    /// LIVE-safe (dry_run): flags alone buy nothing. Without a locked target
    /// the point guard cannot run and no action is injected; with one the
    /// cursor verb takes the real path (proved by the ignored live test).
    #[test]
    fn live_flags_without_a_target_refuse_dry_run() {
        let actions = vec![
            serde_json::json!({"type": "click", "x": 5, "y": 5}),
            serde_json::json!({"type": "type", "text": "x"}),
        ];
        let out = do_burst(&DoArgs {
            dry_run: true,
            allow_foreground: true,
            allow_cursor: true,
            ..DoArgs::new(&actions)
        });
        let payload = sc(&out);
        assert_eq!(
            payload["results"][0]["code"],
            Value::from("target_required"),
            "a real pointer needs a locked target: {payload:?}"
        );
        assert_eq!(
            payload["results"][1]["code"],
            Value::from("target_required"),
            "no fallback to the foreground window: {payload:?}"
        );
        assert_eq!(payload["sendinput_calls"], Value::from(0));
        assert_eq!(payload["events"], Value::from(0));
        println!("FLAGS_WITHOUT_TARGET_OK codes=target_required events=0");
    }

    /// LIVE: a target that closed mid-call is `target_gone` on the next
    /// action (revalidation), never a retarget and never a foreground fall.
    #[test]
    fn live_target_gone_mid_burst_is_typed() {
        let _g = crate::fixture::desktop();
        let fx = crate::fixture::Fixture::private();
        let hwnd = fx.hwnd_i64();
        let actions = vec![
            serde_json::json!({"type": "wait", "ms": 1}),
            serde_json::json!({"type": "type", "text": "x"}),
        ];
        let args = DoArgs {
            target: Some(serde_json::json!({ "hwnd": hwnd })),
            ..DoArgs::new(&actions)
        };
        let spec = crate::target::TargetSpec::parse(&serde_json::json!({ "hwnd": hwnd })).unwrap();
        let lock = crate::target::lock(&spec).expect("fresh fixture locks");
        drop(fx);
        let e = lock
            .revalidate()
            .expect_err("destroyed target must not validate");
        assert_eq!(e.code, "target_gone", "{}", e.text());
        let outer: Value = serde_json::from_str(&do_burst(&args)).expect("outer frame");
        assert_eq!(outer["isError"], Value::from(true), "{outer}");
        assert!(outer["content"][0]["text"].as_str().is_some());
    }

    /// LIVE, message-only: the harshest delivery case ÔÇö a `HWND_MESSAGE`
    /// window that is never visible and never activatable. A target-locked
    /// posted CLICK arrives in its own WndProc while GetForegroundWindow and
    /// GetCursorPos stay put; posted KEYS arrive too (the route is
    /// posted-only now), proven with verify:false; the default verify:true
    /// honestly reports unverified because a message-only window cannot be
    /// captured for the before/after diff.
    #[test]
    fn live_message_only_click_and_key_post_without_stealing() {
        let _g = crate::fixture::desktop();
        let f = crate::fixture::MessageWindow::private();
        let hwnd = f.hwnd_i64();
        crate::fixture::reset_msg_counts();
        let fg_before = crate::fixture::foreground_now();
        let owned = crate::fixture::OwnedWindows::new().with_top(hwnd);
        let cur_before = cursor_now();
        let actions = vec![
            serde_json::json!({"type": "click", "x": 4, "y": 6}),
            serde_json::json!({"type": "key", "name": "a", "verify": false}),
            serde_json::json!({"type": "hotkey", "keys": ["ctrl", "c"], "verify": false}),
            serde_json::json!({"type": "key", "name": "a"}),
        ];
        let out = do_burst(&DoArgs {
            target: Some(serde_json::json!({ "hwnd": hwnd })),
            ..DoArgs::new(&actions)
        });
        let payload = sc(&out);
        let results = payload["results"].as_array().expect("results");
        assert_eq!(results[0]["ok"], Value::from(true), "click: {results:?}");
        for k in [1, 2] {
            assert_eq!(
                results[k]["ok"],
                Value::from(true),
                "posted keyboard: {results:?}"
            );
            assert_eq!(results[k]["delivered"], Value::from("posted"));
            assert_eq!(results[k]["effect"], Value::from("unverified"));
        }
        assert_eq!(results[3]["ok"], Value::from(false), "verify: {results:?}");
        assert_eq!(results[3]["delivered"], Value::from("none"));
        assert_eq!(results[3]["effect"], Value::from("unverified"));
        assert_eq!(payload["sendinput_calls"], Value::from(0));
        assert!(
            wait_until(|| {
                let (down, up, ..) = crate::fixture::msg_counts();
                down >= 1 && up >= 1
            }),
            "posted click pair must be received: {:?}",
            crate::fixture::msg_counts()
        );
        let (down, up, mv, kd, ch) = crate::fixture::msg_counts();
        assert_eq!((down, up, mv), (1, 1, 0), "one down, one up, no move");
        assert!(
            kd >= 3,
            "posted keys must arrive as WM_KEYDOWN: kd={kd} ch={ch}"
        );
        assert_eq!(
            results[0]["delivered"],
            Value::from("posted"),
            "a raw click reports delivery only: {results:?}"
        );
        assert_eq!(results[0]["effect"], Value::from("unverified"));
        assert_foreground_held(fg_before, &owned, "message-only delivery");
        report_pointer(cur_before, "message-only delivery");
    }

    /// BACKGROUND-ONLY POLICY refusal tests: `delivery:"sendinput"` and
    /// any unknown delivery never act ÔÇö typed refusal, zero events, zero
    /// SendInput calls, under dry_run too.
    #[test]
    fn sendinput_delivery_and_unknown_delivery_are_refused() {
        let _g = crate::fixture::desktop();
        let fx = crate::fixture::Fixture::private();
        let hwnd = fx.hwnd_i64();
        for (action, want) in [
            (
                serde_json::json!({"type": "key", "name": "a", "delivery": "sendinput"}),
                "no_foreground_policy",
            ),
            (
                serde_json::json!({"type": "hotkey", "keys": ["ctrl", "c"], "delivery": "sendinput"}),
                "no_foreground_policy",
            ),
            (
                serde_json::json!({"type": "key", "name": "a", "delivery": "telepathy"}),
                "",
            ),
        ] {
            let out = do_burst(&DoArgs {
                dry_run: true,
                target: Some(serde_json::json!({ "hwnd": hwnd })),
                ..DoArgs::new(&[action])
            });
            let payload = sc(&out);
            let r = &payload["results"][0];
            assert_eq!(r["ok"], Value::from(false), "delivery refusal: {r}");
            if !want.is_empty() {
                assert_eq!(r["code"], Value::from(want), "typed refusal: {r}");
            }
            assert_eq!(payload["events"], Value::from(0));
            assert_eq!(payload["sendinput_calls"], Value::from(0));
        }
        println!("SENDINPUT_DELIVERY_REFUSED_OK code=no_foreground_policy events=0");
    }

    /// D3 classifier: the three effects are exclusive and none assumes a
    /// readback the control never exposed.
    #[test]
    fn uia_effect_classifier_three_states() {
        assert_eq!(
            super::effect_of(Some("value=alpha".into()), Some("value=beta".into())),
            "verified",
            "a readable state that moved is verified"
        );
        assert_eq!(
            super::effect_of(Some("value=alpha".into()), Some("value=alpha".into())),
            "unchanged",
            "a readable state that stayed is unchanged"
        );
        assert_eq!(
            super::effect_of(None, None),
            "pattern-returned",
            "no readable state is the provider accepting it, never verified"
        );
        assert_eq!(
            super::effect_of(None, Some("value=beta".into())),
            "pattern-returned",
            "a state that only appeared after cannot prove the act"
        );
        assert_eq!(
            super::effect_of(Some("value=alpha".into()), None),
            "pattern-returned",
            "a state that vanished after cannot prove the act"
        );
        println!("UIA_EFFECT_CLASSIFIER_OK verified|unchanged|pattern-returned");
    }

    /// LIVE: `verify:true` on a key that changes nothing visible reports
    /// `effect:"unchanged"` ÔÇö a result, not an error ÔÇö with the exact zero
    /// count and a null bbox.
    #[test]
    fn verify_true_on_a_no_op_key_reports_unchanged() {
        let _g = crate::fixture::desktop();
        let fx = crate::fixture::Fixture::private();
        let hwnd = fx.edit() as i64;
        let fg_before = crate::fixture::foreground_now();
        let owned = crate::fixture::OwnedWindows::new().with_fixture(&fx);
        let out = do_burst(&DoArgs {
            target: Some(serde_json::json!({ "hwnd": hwnd })),
            ..DoArgs::new(&[serde_json::json!({"type": "key", "name": "F13", "verify": true})])
        });
        let payload = sc(&out);
        let r = &payload["results"][0];
        assert_eq!(r["ok"], Value::from(true), "verify on a no-op: {r}");
        assert_eq!(r["delivered"], Value::from("posted"), "{r}");
        assert_eq!(r["effect"], Value::from("unchanged"), "{r}");
        assert_eq!(r["changed"], Value::from(0), "{r}");
        assert!(r["bbox"].is_null(), "no pixels changed, no box: {r}");
        assert_eq!(payload["sendinput_calls"], Value::from(0));
        assert_foreground_held(fg_before, &owned, "verified posted key");
        println!("VERIFY_UNCHANGED_OK effect=unchanged changed=0");
    }

    /// LIVE: `click` on an element is UIA-pattern-first on the locked
    /// target (dry_run resolves and names the path without firing).
    #[test]
    fn live_click_on_element_resolves_to_uia_pattern() {
        let _g = crate::fixture::desktop();
        let (fx, bg) = fixture_bg();
        let fp = live_fp(fx.hwnd(), "name", "OK");
        let actions = vec![serde_json::json!({
            "type": "click", "element": "name:OK", "expect_fp": fp
        })];
        let out = do_burst(&DoArgs {
            background: Some(bg),
            dry_run: true,
            ..DoArgs::new(&actions)
        });
        let payload = sc(&out);
        let first = &payload["results"][0];
        assert_eq!(first["ok"], Value::from(true), "{first}");
        assert_eq!(first["resolution"], Value::from("found"), "{first}");
        assert_eq!(first["via"], Value::from("uia-pattern"), "{first}");
        assert_eq!(payload["events"], Value::from(0), "dry run queues nothing");
    }

    /// LIVE-safe: a cursor-only call with NO target cannot run the point
    /// guard, so it refuses with target_required BEFORE anything is posted:
    /// ok:false, typed code, zero events, zero posts, zero injected input.
    #[test]
    fn live_cursor_only_pointer_actions_are_typed_failures() {
        let _g = crate::fixture::desktop();
        let f = crate::fixture::MessageWindow::private();
        let _hwnd = f.hwnd_i64();
        crate::fixture::reset_msg_counts();
        let actions = vec![
            serde_json::json!({"type": "click", "x": 5, "y": 5}),
            serde_json::json!({"type": "drag", "from": [1, 1], "to": [2, 2]}),
            serde_json::json!({"type": "move", "dx": 1, "dy": 1}),
        ];
        let out = do_burst(&DoArgs {
            allow_cursor: true,
            ..DoArgs::new(&actions)
        });
        let payload = sc(&out);
        let results = payload["results"].as_array().expect("results");
        for (k, r) in results.iter().enumerate() {
            assert_eq!(r["ok"], Value::from(false), "action {k} must fail: {r}");
            assert_eq!(
                r["code"],
                Value::from("target_required"),
                "action {k} must name the missing lock: {r}"
            );
        }
        assert_eq!(payload["events"], Value::from(0), "nothing may be queued");
        assert_eq!(payload["sendinput_calls"], Value::from(0));
        assert_eq!(
            crate::fixture::msg_counts(),
            (0, 0, 0, 0, 0),
            "nothing may reach the target"
        );
    }

    /// LIVE-safe: with BOTH flags but no target nothing is injected. The
    /// other half of "refuses or posts, never silent".
    #[test]
    fn live_both_flags_without_a_target_refuse() {
        let actions = vec![serde_json::json!({"type": "click", "x": 5, "y": 5})];
        let out = do_burst(&DoArgs {
            dry_run: true,
            allow_foreground: true,
            allow_cursor: true,
            ..DoArgs::new(&actions)
        });
        let payload = sc(&out);
        assert_eq!(payload["results"][0]["ok"], Value::from(false));
        assert_eq!(
            payload["results"][0]["code"],
            Value::from("target_required"),
            "flags without a lock must refuse: {payload:?}"
        );
        assert_eq!(payload["events"], Value::from(0));
        assert_eq!(payload["sendinput_calls"], Value::from(0));
    }

    /// Without the opt-in there is no queue, so a flush never sends, never
    /// fails and never marks anything ÔÇö posted branches sequence through it
    /// harmlessly. The opt-in queue is proved by the ignored live test.
    #[test]
    fn flush_is_a_noop_and_sends_nothing() {
        let mut st = Burst {
            pending: Vec::new(),
            marked: vec![0],
            results: vec![base_entry(0, &Value::from("click"), true, 0.0)],
            calls: 0,
            events: 0,
            sendinput_ms: 0.0,
            flush_uipi: false,
            real: None,
        };
        let (dt, err) = st.flush();
        assert!(err.is_none(), "a flush never fails: {err:?}");
        assert_eq!(dt, 0.0);
        assert_eq!(st.events, 0, "nothing was sent");
        assert_eq!(st.calls, 0, "no SendInput call was made");
        assert_eq!(st.results[0]["ok"], Value::from(true), "nothing is marked");
    }

    /// LIVE, message-only: coordinates a message lParam cannot carry are a
    /// typed `bad_coordinates` refusal BEFORE posting; the 16-bit boundaries
    /// still post.
    #[test]
    fn live_bad_coordinates_refused_before_posting() {
        let _g = crate::fixture::desktop();
        let f = crate::fixture::MessageWindow::private();
        let hwnd = f.hwnd_i64();
        let target = Some(serde_json::json!({ "hwnd": hwnd }));
        crate::fixture::reset_msg_counts();
        let bad = vec![
            serde_json::json!({"type": "click", "x": 40000, "y": 0}),
            serde_json::json!({"type": "click", "x": 0, "y": 40000}),
            serde_json::json!({"type": "click", "x": 32768, "y": 0}),
            serde_json::json!({"type": "click", "x": 0, "y": -32769}),
            serde_json::json!({"type": "scroll", "x": 40000, "y": 10}),
        ];
        for action in bad {
            let out = do_burst(&DoArgs {
                target: target.clone(),
                ..DoArgs::new(std::slice::from_ref(&action))
            });
            let payload = sc(&out);
            let r = &payload["results"][0];
            assert_eq!(r["ok"], Value::from(false), "{action}: {r}");
            assert!(
                r["error"]
                    .as_str()
                    .unwrap_or("")
                    .contains("bad_coordinates"),
                "{action} must be typed bad_coordinates, got: {r}"
            );
            assert_eq!(
                crate::fixture::msg_counts(),
                (0, 0, 0, 0, 0),
                "{action} must post nothing"
            );
        }
        let action = serde_json::json!({"type": "click", "x": 32767, "y": -32768});
        let out = do_burst(&DoArgs {
            target: target.clone(),
            ..DoArgs::new(std::slice::from_ref(&action))
        });
        let payload = sc(&out);
        assert_eq!(
            payload["results"][0]["ok"],
            Value::from(true),
            "boundary {action}: {payload}"
        );
        assert!(
            wait_until(|| crate::fixture::msg_counts().0 >= 1),
            "the boundary click must be posted"
        );
    }

    /// LIVE (message-only): a legacy `background` screen point wider than i32
    /// must be refused BEFORE the `as i32` cast (4294967296 would otherwise
    /// become 0 and pass the 16-bit check), and an i32-representable point
    /// that leaves the 16-bit range after ScreenToClient is still refused.
    #[test]
    fn live_bg_screen_coords_validated_before_and_after_the_cast() {
        let _g = crate::fixture::desktop();
        let f = crate::fixture::MessageWindow::private();
        let bg = format!("hwnd:{}", f.hwnd_i64());
        crate::fixture::reset_msg_counts();
        for x in [4294967296i64, i32::MAX as i64 + 1, i32::MIN as i64 - 1] {
            let out = do_burst(&DoArgs {
                background: Some(bg.clone()),
                ..DoArgs::new(&[serde_json::json!({"type": "click", "x": x, "y": 0})])
            });
            let payload = sc(&out);
            let r = &payload["results"][0];
            assert_eq!(r["ok"], Value::from(false), "x={x}: {r}");
            assert!(
                r["error"]
                    .as_str()
                    .unwrap_or("")
                    .contains("bad_coordinates"),
                "x={x} must be typed bad_coordinates, got: {r}"
            );
            assert_eq!(
                crate::fixture::msg_counts(),
                (0, 0, 0, 0, 0),
                "x={x} must post nothing"
            );
        }
        let out = do_burst(&DoArgs {
            background: Some(bg.clone()),
            ..DoArgs::new(&[serde_json::json!({"type": "click", "x": i32::MAX as i64, "y": 0})])
        });
        let payload = sc(&out);
        let r = &payload["results"][0];
        assert_eq!(r["ok"], Value::from(false), "i32::MAX: {r}");
        assert!(
            r["error"]
                .as_str()
                .unwrap_or("")
                .contains("bad_coordinates"),
            "the post-conversion 16-bit check must still fire, got: {r}"
        );
        let out = do_burst(&DoArgs {
            background: Some(bg),
            ..DoArgs::new(&[serde_json::json!({"type": "click", "x": 5, "y": 5})])
        });
        let payload = sc(&out);
        assert_eq!(payload["results"][0]["ok"], Value::from(true), "{payload}");
        assert!(
            wait_until(|| crate::fixture::msg_counts().0 >= 1),
            "the in-range click must be posted"
        );
    }

    /// LIVE: an ambiguous target is listed, never guessed.
    #[test]
    #[ignore = "target discovery enumerates owner-desktop windows only"]
    fn live_ambiguous_target_reports_candidates() {
        let _g = crate::fixture::desktop();
        let a = crate::fixture::Fixture::private();
        let b = crate::fixture::Fixture::private();
        let spec = crate::target::TargetSpec::parse(&serde_json::json!({
            "exe": std::env::current_exe()
                .ok()
                .and_then(|p| p.file_name().map(|f| f.to_string_lossy().to_string()))
                .unwrap_or_else(|| "puppet.exe".to_string()),
            "className": "PuppetFixture".to_string(),
        }))
        .unwrap();
        let _ = (&a, &b);
        let class_a = unsafe { crate::win_class(a.hwnd()) };
        let spec_a = crate::target::TargetSpec::parse(&serde_json::json!({
            "exe": std::env::current_exe()
                .ok()
                .and_then(|p| p.file_name().map(|f| f.to_string_lossy().to_string()))
                .unwrap_or_else(|| "puppet.exe".to_string()),
            "className": class_a,
        }))
        .unwrap();
        let l = crate::target::lock(&spec_a).expect("pid-free exe+class target resolves");
        assert_eq!(l.hwnd, a.hwnd_i64());
        let e = crate::target::lock(&spec).expect_err("prefix class must not match");
        assert_eq!(e.code, "target_gone", "{}", e.text());
    }

    /// A dry burst reports nothing delivered. This is the exact shape that
    /// used to answer delivered:"posted", effect:"unverified", posted:0.
    #[test]
    fn dry_run_reports_nothing_delivered() {
        let _g = crate::fixture::desktop();
        let f = crate::fixture::MessageWindow::private();
        let hwnd = f.hwnd_i64();
        let actions = vec![
            serde_json::json!({"type": "type", "text": "hi"}),
            serde_json::json!({"type": "click", "x": 10, "y": 10}),
        ];
        let out = do_burst(&DoArgs {
            dry_run: true,
            target: Some(serde_json::json!({ "hwnd": hwnd })),
            ..DoArgs::new(&actions)
        });
        let payload = sc(&out);
        let results = payload["results"].as_array().expect("results");
        assert_eq!(results.len(), 2, "{payload}");
        for (i, r) in results.iter().enumerate() {
            assert_eq!(r["ok"], Value::from(true), "result {i}: {r}");
            assert_eq!(r["delivered"], Value::from("none"), "result {i}: {r}");
            assert_eq!(r["posted"], Value::from(0), "result {i}: {r}");
            assert_eq!(r["effect"], Value::from("none"), "result {i}: {r}");
            assert_eq!(r["dry_run"], Value::from(true), "result {i}: {r}");
            assert_eq!(r["mode"], Value::from("background"), "result {i}: {r}");
            assert_eq!(r["bg_hwnd"], Value::from(hwnd), "result {i}: {r}");
        }
    }

    /// A dry run makes no delivery call: no PostMessage, no SendInput, no
    /// SetCursorPos, no SetForegroundWindow. The opt-in flags are set here on
    /// purpose: they must not unlock a delivery under dry_run.
    #[test]
    fn dry_run_posts_no_messages_and_keeps_the_pointer() {
        let _g = crate::fixture::desktop();
        let f = crate::fixture::MessageWindow::private();
        let hwnd = f.hwnd_i64();
        crate::fixture::reset_msg_counts();
        let fg_before = fg_now();
        let cur_before = cursor_now();
        let tick_before = input_tick();
        let mark = delivery_mark();
        let actions = vec![
            serde_json::json!({"type": "click", "x": 10, "y": 10}),
            serde_json::json!({"type": "type", "text": "hi"}),
            serde_json::json!({"type": "key", "name": "a"}),
        ];
        let out = do_burst(&DoArgs {
            dry_run: true,
            allow_cursor: true,
            allow_foreground: true,
            target: Some(serde_json::json!({ "hwnd": hwnd })),
            ..DoArgs::new(&actions)
        });
        let payload = sc(&out);
        for (i, r) in payload["results"]
            .as_array()
            .expect("results")
            .iter()
            .enumerate()
        {
            assert_eq!(r["delivered"], Value::from("none"), "result {i}: {r}");
            assert_eq!(r["posted"], Value::from(0), "result {i}: {r}");
            assert_eq!(r["effect"], Value::from("none"), "result {i}: {r}");
            assert_eq!(r["dry_run"], Value::from(true), "result {i}: {r}");
        }
        assert_eq!(payload["posted_messages"], Value::from(0), "{payload}");
        assert_eq!(payload["sendinput_calls"], Value::from(0), "{payload}");
        assert_eq!(payload["events"], Value::from(0), "{payload}");
        assert_eq!(payload["clipboard"]["writes"], Value::from(0), "{payload}");
        assert_eq!(
            payload["clipboard"]["restores"],
            Value::from(0),
            "{payload}"
        );
        assert_eq!(payload["clipboard"]["bytes"], Value::from(0), "{payload}");
        assert_eq!(payload["cursorMoved"], Value::from(false), "{payload}");
        assert!(payload["cursorRestored"].is_null(), "{payload}");
        assert_eq!(
            payload["foregroundUnchanged"],
            Value::from(true),
            "{payload}"
        );
        assert_eq!(
            crate::fixture::msg_counts(),
            (0, 0, 0, 0, 0),
            "a dry run must post no window message"
        );
        let facts = pointer_facts(&payload, cur_before, tick_before, mark);
        let attribution = decide_or_skip(
            "dry_run_posts_no_messages_and_keeps_the_pointer",
            facts,
            &[
                PointerAttribution::Unchanged,
                PointerAttribution::SessionInput,
                PointerAttribution::ForeignMove,
            ],
        );
        if attribution.is_none() {
            return;
        }
        assert_eq!(
            attribution,
            Some(PointerAttribution::Unchanged),
            "a dry run moved the pointer without an external cause"
        );
        assert_eq!(
            cursor_now(),
            cur_before,
            "a dry run must not move the pointer"
        );
        assert_eq!(
            fg_now(),
            fg_before,
            "a dry run must not change the foreground"
        );
    }

    /// The skip branch is reachable and named: the attribution is asserted
    /// before the decision, so it cannot be swallowed as a pass.
    #[test]
    fn dry_run_skips_with_named_reason_when_a_foreign_move_is_detected() {
        let facts = assemble_pointer_facts(PointerEvidence {
            cursor_before: Some((1, 1)),
            cursor_after: Some((2, 2)),
            tick_before: Some(10),
            tick_after: Some(10),
            cursor_moved: None,
            cursor_restored: None,
            delivered: false,
            overlap: false,
        });
        let attribution = classify_pointer(facts);
        assert_eq!(
            attribution,
            PointerAttribution::ForeignMove,
            "the observed attribution must be foreign-move before deciding: {}",
            facts.describe()
        );
        assert_eq!(
            pointer_test_decision(facts),
            PointerTestDecision::Skip(
                "foreign-move: the pointer moved without session input; we did not cause it and the process is unidentified"
            )
        );
        assert_eq!(
            decide_or_skip(
                "dry_run_foreign_move",
                facts,
                &[PointerAttribution::ForeignMove]
            ),
            None,
            "a foreign move must skip, not pass silently and not fail"
        );
    }

    /// Real payload through the ONE assembler: no synthetic facts here. The
    /// dry-run call publishes cursorMoved/cursorRestored and the assembler must
    /// read them with zero counters and return `unchanged`.
    #[test]
    fn dry_run_payload_drives_real_fact_assembler() {
        let _g = crate::fixture::desktop();
        let f = crate::fixture::MessageWindow::private();
        crate::fixture::reset_msg_counts();
        let before = cursor_now();
        let tick_before = input_tick();
        let mark = delivery_mark();
        let out = do_burst(&DoArgs {
            dry_run: true,
            allow_cursor: true,
            target: Some(serde_json::json!({ "hwnd": f.hwnd_i64() })),
            ..DoArgs::new(&[serde_json::json!({"type": "click", "x": 5, "y": 5})])
        });
        let payload = sc(&out);
        assert_eq!(payload["cursorMoved"], Value::from(false), "{payload}");
        let facts = assemble_pointer_facts(PointerEvidence::from_payload(
            payload.as_object().expect("payload object"),
            Some(before),
            Some(cursor_now()),
            tick_before,
            input_tick(),
            mark.overlapped(),
        ));
        assert_eq!(
            classify_pointer(facts),
            PointerAttribution::Unchanged,
            "the real assembler must read the real dry-run payload: {}",
            facts.describe()
        );
        assert_eq!(pointer_test_decision(facts), PointerTestDecision::Proceed);
    }
    /// The control: the same burst without dry_run still reports real
    /// delivery and real posted counts, so the dry-run fix is not a blanket
    /// zeroing of every result.
    #[test]
    fn non_dry_burst_reports_real_delivery() {
        let _g = crate::fixture::desktop();
        let f = crate::fixture::MessageWindow::private();
        let hwnd = f.hwnd_i64();
        crate::fixture::reset_msg_counts();
        let actions = vec![
            serde_json::json!({"type": "type", "text": "hi"}),
            serde_json::json!({"type": "click", "x": 10, "y": 10}),
        ];
        let out = do_burst(&DoArgs {
            target: Some(serde_json::json!({ "hwnd": hwnd })),
            ..DoArgs::new(&actions)
        });
        let payload = sc(&out);
        let results = payload["results"].as_array().expect("results");
        assert_eq!(results[0]["ok"], Value::from(true), "{results:?}");
        assert_eq!(
            results[0]["delivered"],
            Value::from("posted"),
            "{results:?}"
        );
        assert_eq!(results[0]["posted"], Value::from(2), "{results:?}");
        assert!(results[0].get("dry_run").is_none(), "{results:?}");
        assert_eq!(results[1]["ok"], Value::from(true), "{results:?}");
        assert_eq!(
            results[1]["delivered"],
            Value::from("posted"),
            "{results:?}"
        );
        assert_eq!(results[1]["posted"], Value::from(2), "{results:?}");
        assert!(results[1].get("dry_run").is_none(), "{results:?}");
        // The summary counts posted window messages (the click pair); the
        // posted-key count lives on the type result, not in this counter.
        assert_eq!(payload["posted_messages"], Value::from(2), "{payload}");
        assert!(
            wait_until(|| {
                let (down, up, ..) = crate::fixture::msg_counts();
                down >= 1 && up >= 1
            }),
            "a real burst must still post the click pair: {:?}",
            crate::fixture::msg_counts()
        );
    }

    /// A dry run does not even open the clipboard. The sentinel is seeded
    /// first: the old clipboard_get branch would have read it, and the old
    /// clipboard_set branch would have overwritten it.
    #[test]
    fn dry_run_clipboard_actions_never_open_or_write() {
        let _g = crate::fixture::desktop();
        let _lock = clip_test_lock();
        let _owner = ClipboardOwnerGuard(clip_snapshot_retry());
        clip_write_retry("dry-run-sentinel");
        let out = do_burst(&DoArgs {
            dry_run: true,
            allow_clipboard: true,
            restore_clipboard: true,
            ..DoArgs::new(&[
                serde_json::json!({"type": "clipboard_set", "text": "should-not-land"}),
                serde_json::json!({"type": "clipboard_get"}),
            ])
        });
        let payload = sc(&out);
        let results = payload["results"].as_array().expect("results");
        for (i, r) in results.iter().enumerate() {
            assert_eq!(r["ok"], Value::from(true), "result {i}: {r}");
            assert_eq!(r["delivered"], Value::from("none"), "result {i}: {r}");
            assert_eq!(r["posted"], Value::from(0), "result {i}: {r}");
            assert_eq!(r["effect"], Value::from("none"), "result {i}: {r}");
        }
        assert!(
            results[0].get("bytes").is_none(),
            "no clipboard write: {}",
            results[0]
        );
        assert!(
            results[1].get("text").is_none(),
            "no clipboard read: {}",
            results[1]
        );
        assert_eq!(payload["clipboard"]["writes"], Value::from(0), "{payload}");
        assert_eq!(
            payload["clipboard"]["restores"],
            Value::from(0),
            "{payload}"
        );
        assert_eq!(payload["clipboard"]["bytes"], Value::from(0), "{payload}");
        assert_eq!(
            clip_get_retry(),
            "dry-run-sentinel",
            "the clipboard is untouched"
        );
    }

    /// A dry run never sends BM_CLICK (SendMessageTimeoutW in win32_activate)
    /// and never fires a UIA pattern: invoke resolves the control and stops
    /// at via:"none".
    #[test]
    fn dry_run_invoke_resolves_without_sending_bm_click() {
        let _g = crate::fixture::desktop();
        let fx = crate::fixture::Fixture::private();
        let bg = format!("hwnd:{}", fx.hwnd_i64());
        let fp = live_fp(fx.hwnd(), "name", "OK");
        let out = do_burst(&DoArgs {
            background: Some(bg),
            dry_run: true,
            ..DoArgs::new(&[serde_json::json!({
                "type": "invoke", "element": "name:OK", "expect_fp": fp
            })])
        });
        let payload = sc(&out);
        let r = &payload["results"][0];
        assert_eq!(r["ok"], Value::from(true), "{r}");
        assert_eq!(r["resolution"], Value::from("found"), "{r}");
        assert_eq!(r["via"], Value::from("none"), "{r}");
        assert_eq!(r["delivered"], Value::from("none"), "{r}");
        assert_eq!(r["effect"], Value::from("none"), "{r}");
        assert_eq!(payload["sendinput_calls"], Value::from(0), "{payload}");
        assert_eq!(payload["events"], Value::from(0), "{payload}");
    }

    fn clip_image_tmp(name: &str) -> std::path::PathBuf {
        std::env::temp_dir().join(format!("hand-clip-image-{}-{name}", std::process::id()))
    }

    #[test]
    fn clip_rgba_png_dib_roundtrip_preserves_alpha() {
        let mut rgba = vec![0u8; 16 * 16 * 4];
        for i in 0..16 * 16 {
            rgba[4 * i] = (i % 251) as u8;
            rgba[4 * i + 1] = ((i * 7) % 253) as u8;
            rgba[4 * i + 2] = ((i * 13) % 255) as u8;
            rgba[4 * i + 3] = [0u8, 128, 255, 64][i % 4];
        }
        let img = crate::cap::RgbaImg {
            w: 16,
            h: 16,
            rgba: rgba.clone(),
        };
        let dib = rgba_to_dib(&img).expect("rgba to dib");
        assert_eq!(dib[43], 0, "first pixel alpha 0 must survive into CF_DIB");
        assert_eq!(
            dib[47], 128,
            "second pixel alpha 128 must survive into CF_DIB"
        );
        assert_eq!(dib[51], 255);
        let back = dib_to_rgba(&dib).expect("dib to rgba");
        assert_eq!(
            back.rgba, rgba,
            "CF_DIB round-trip must preserve alpha exactly"
        );
        let png = crate::cap::encode_png_rgba(&img).expect("encode rgba png");
        let parsed = parse_clip_image_file(&png).expect("parse rgba png");
        assert_eq!(parsed.format, "png");
        let back2 = dib_to_rgba(&parsed.dib).expect("parsed dib to rgba");
        assert_eq!(
            back2.rgba, rgba,
            "PNG file to CF_DIB must preserve alpha exactly"
        );
        let png2 = crate::cap::encode_png_rgba(&back).expect("re-encode");
        assert_eq!(
            crate::cap::decode_png_rgba(&png2).expect("decode").rgba,
            rgba
        );
        println!("CLIP_RGBA_ALPHA_OK 16x16");
    }

    #[test]
    fn clip_image_dib_png_bmp_roundtrip_pure() {
        let img = crate::cap::Img {
            w: 2,
            h: 1,
            px: vec![255, 0, 0, 0, 0, 255],
        };
        let dib = img_to_dib(&img).expect("img to dib");
        assert_eq!(dib.len(), 48);
        let back = dib_to_img(&dib).expect("dib to img");
        assert_eq!((back.w, back.h), (2, 1));
        assert_eq!(back.px, img.px);
        let png = crate::cap::encode_png(&img).expect("encode png");
        assert_eq!(png_dimensions(&png).expect("png dims"), (2, 1));
        let parsed_png = parse_clip_image_file(&png).expect("parse png");
        assert_eq!(parsed_png.format, "png");
        assert_eq!(
            dib_to_img(&parsed_png.dib).expect("png dib pixels").px,
            img.px
        );
        let parsed_dib = parse_clip_image_file(&dib).expect("parse raw dib");
        assert_eq!(parsed_dib.format, "dib");
        let mut bmp = vec![0u8; 14];
        bmp[0] = b'B';
        bmp[1] = b'M';
        bmp[2..6].copy_from_slice(&((14 + dib.len()) as u32).to_le_bytes());
        bmp[10..14].copy_from_slice(&54u32.to_le_bytes());
        bmp.extend_from_slice(&dib);
        let parsed_bmp = parse_clip_image_file(&bmp).expect("parse bmp");
        assert_eq!(parsed_bmp.format, "bmp");
        assert_eq!((parsed_bmp.width, parsed_bmp.height), (2, 1));
        assert_eq!(
            dib_to_img(&parsed_bmp.dib).expect("bmp dib pixels").px,
            img.px
        );
        let mut dib24 = vec![0u8; 48];
        dib24[0..4].copy_from_slice(&40u32.to_le_bytes());
        dib24[4..8].copy_from_slice(&2i32.to_le_bytes());
        dib24[8..12].copy_from_slice(&1i32.to_le_bytes());
        dib24[12..14].copy_from_slice(&1u16.to_le_bytes());
        dib24[14..16].copy_from_slice(&24u16.to_le_bytes());
        dib24[40..48].copy_from_slice(&[0, 0, 255, 255, 0, 0, 0, 0]);
        let img24 = dib_to_img(&dib24).expect("24bpp dib");
        assert_eq!(img24.px, img.px);
        println!("CLIP_IMAGE_ROUNDTRIP_OK png=bmp=dib=24bpp");
    }

    #[test]
    fn clip_image_rejects_bad_and_oversize_pure() {
        let e = parse_clip_image_file(b"hello world, not an image").unwrap_err();
        assert!(e.contains("bad_image_format"), "{e}");
        assert!(e.contains("unsupported image file"), "{e}");
        let mut fake_png = vec![0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a];
        fake_png.extend_from_slice(&[0, 0, 0, 13]);
        fake_png.extend_from_slice(b"IHDR");
        fake_png.extend_from_slice(&9000u32.to_be_bytes());
        fake_png.extend_from_slice(&9000u32.to_be_bytes());
        let e = png_dimensions(&fake_png).unwrap_err();
        assert!(e.contains("too_large"), "{e}");
        let img = crate::cap::Img {
            w: 1,
            h: 1,
            px: vec![1, 2, 3],
        };
        let dib = img_to_dib(&img).expect("dib");
        assert!(dib_to_img(&dib[..20]).is_err(), "truncated dib must refuse");
        assert!(check_clip_image_len(MAX_CLIP_IMAGE_BYTES).is_ok());
        let e = check_clip_image_len(MAX_CLIP_IMAGE_BYTES + 1).unwrap_err();
        assert!(e.contains("33554432"), "{e}");
        let ad: Map<String, Value> = serde_json::json!({"type": "clipboard_set_image"})
            .as_object()
            .unwrap()
            .clone();
        assert!(clipboard_image_path_arg(&ad).is_err());
        let ad: Map<String, Value> =
            serde_json::json!({"type": "clipboard_set_image", "path": "  "})
                .as_object()
                .unwrap()
                .clone();
        assert!(clipboard_image_path_arg(&ad).is_err());
        let ad: Map<String, Value> =
            serde_json::json!({"type": "clipboard_set_image", "path": "C:\\tmp\\a.png"})
                .as_object()
                .unwrap()
                .clone();
        assert_eq!(
            clipboard_image_path_arg(&ad).expect("path arg"),
            "C:\\tmp\\a.png"
        );
        println!("CLIP_IMAGE_REJECT_OK");
    }

    #[test]
    fn clipboard_set_image_without_flag_refused_before_touch() {
        let _lock = clip_test_lock();
        use windows_sys::Win32::System::DataExchange::GetClipboardSequenceNumber;
        let missing = clip_image_tmp("never-created-for-refusal.png");
        let actions = vec![
            serde_json::json!({"type": "clipboard_set_image", "path": missing.to_string_lossy()}),
            serde_json::json!({"type": "wait", "ms": 1}),
        ];
        let before = unsafe { GetClipboardSequenceNumber() };
        let payload = sc(&do_burst(&DoArgs::new(&actions)));
        let after = unsafe { GetClipboardSequenceNumber() };
        assert_eq!(
            before, after,
            "unflagged image write must not touch the clipboard"
        );
        let r = &payload["results"][0];
        assert_eq!(r["ok"], Value::from(false), "{r}");
        assert_eq!(r["code"], Value::from("no_clipboard_policy"), "{r}");
        assert_eq!(payload["results"][1]["ok"], Value::from(true), "{payload}");
        assert_eq!(payload["clipboard"]["writes"], Value::from(0), "{payload}");
        println!("CLIP_SET_IMAGE_GATE_OK");
    }

    #[test]
    fn clipboard_set_image_bad_file_typed_refusal_no_write() {
        let missing = clip_image_tmp("does-not-exist-12345.png");
        let _ = std::fs::remove_file(&missing);
        let actions = vec![
            serde_json::json!({"type": "clipboard_set_image", "path": missing.to_string_lossy()}),
            serde_json::json!({"type": "wait", "ms": 1}),
        ];
        let payload = sc(&do_burst(&DoArgs {
            allow_clipboard: true,
            ..DoArgs::new(&actions)
        }));
        let r = &payload["results"][0];
        assert_eq!(r["ok"], Value::from(false), "{r}");
        assert_eq!(r["code"], Value::from("bad_image_path"), "{r}");
        assert_eq!(payload["results"][1]["ok"], Value::from(true), "{payload}");
        assert_eq!(payload["clipboard"]["writes"], Value::from(0), "{payload}");
        println!("CLIP_SET_IMAGE_BAD_FILE_OK");
    }

    #[test]
    fn clipboard_get_image_dry_and_bad_out_typed() {
        let out_path = clip_image_tmp("dry-out.png");
        let _ = std::fs::remove_file(&out_path);
        let actions = vec![
            serde_json::json!({"type": "clipboard_get_image", "out": out_path.to_string_lossy()}),
            serde_json::json!({"type": "clipboard_get_image", "out": "relative-out.png"}),
            serde_json::json!({"type": "clipboard_get_image"}),
            serde_json::json!({"type": "wait", "ms": 1}),
        ];
        let payload = sc(&do_burst(&DoArgs::dry(&actions)));
        let results = payload["results"].as_array().expect("results");
        assert_eq!(results[0]["ok"], Value::from(true), "{results:?}");
        assert_eq!(results[0]["dry_run"], Value::from(true), "{results:?}");
        assert!(!out_path.exists(), "dry get_image must not write a file");
        assert_eq!(results[1]["code"], Value::from("bad_out"), "{results:?}");
        assert_eq!(results[2]["code"], Value::from("bad_out"), "{results:?}");
        assert_eq!(results[3]["ok"], Value::from(true), "{results:?}");
        println!("CLIP_GET_IMAGE_DRY_OK");
    }

    #[test]
    fn retarget_spec_parse_pure() {
        let ad = serde_json::json!({"type": "retarget", "target": {"hwnd": 123}})
            .as_object()
            .unwrap()
            .clone();
        assert_eq!(retarget_spec(&ad).expect("object spec").hwnd, Some(123));
        let ad = serde_json::json!({"type": "retarget", "target": "hwnd:42"})
            .as_object()
            .unwrap()
            .clone();
        assert_eq!(retarget_spec(&ad).expect("string spec").hwnd, Some(42));
        let ad = serde_json::json!({"type": "retarget", "hwnd": 7})
            .as_object()
            .unwrap()
            .clone();
        assert_eq!(retarget_spec(&ad).expect("direct spec").hwnd, Some(7));
        let ad = serde_json::json!({"type": "retarget", "selector": "title:Dialog"})
            .as_object()
            .unwrap()
            .clone();
        assert_eq!(
            retarget_spec(&ad)
                .expect("selector spec")
                .title_contains
                .as_deref(),
            Some("Dialog")
        );
        let ad = serde_json::json!({"type": "retarget"})
            .as_object()
            .unwrap()
            .clone();
        let e = retarget_spec(&ad).unwrap_err();
        assert_eq!(e.code, crate::target::BAD, "{e:?}");
        let ad = serde_json::json!({"type": "retarget", "target": {"bogus": 1}})
            .as_object()
            .unwrap()
            .clone();
        assert!(retarget_spec(&ad).is_err());
        println!("RETARGET_PARSE_OK");
    }

    #[test]
    fn retarget_missing_and_bogus_are_typed_and_burst_continues() {
        let actions = vec![
            serde_json::json!({"type": "retarget"}),
            serde_json::json!({"type": "retarget", "target": {"hwnd": 987654321}}),
            serde_json::json!({"type": "wait", "ms": 1}),
        ];
        let payload = sc(&do_burst(&DoArgs::new(&actions)));
        let results = payload["results"].as_array().expect("results");
        assert_eq!(results[0]["ok"], Value::from(false), "{results:?}");
        assert_eq!(
            results[0]["code"],
            Value::from(crate::target::BAD),
            "{results:?}"
        );
        assert_eq!(results[1]["ok"], Value::from(false), "{results:?}");
        assert_eq!(
            results[1]["code"],
            Value::from(crate::target::GONE),
            "{results:?}"
        );
        assert_eq!(results[2]["ok"], Value::from(true), "{results:?}");
        assert!(payload.get("target_locked").is_none(), "{payload}");
        println!("RETARGET_REFUSAL_OK");
    }

    #[test]
    fn retarget_poll_waits_then_refuses_typed() {
        let started = Instant::now();
        let actions = vec![serde_json::json!({
            "type": "retarget", "target": {"hwnd": 987654321}, "timeout_ms": 150, "poll_ms": 30
        })];
        let payload = sc(&do_burst(&DoArgs::new(&actions)));
        let elapsed = started.elapsed();
        let r = &payload["results"][0];
        assert_eq!(r["ok"], Value::from(false), "{r}");
        assert_eq!(r["code"], Value::from(crate::target::GONE), "{r}");
        assert!(
            elapsed >= Duration::from_millis(130),
            "polling retarget must wait for its timeout, took {elapsed:?}"
        );
        println!("RETARGET_POLL_OK elapsed_ms={}", elapsed.as_millis());
    }

    #[test]
    fn retarget_locks_new_window_and_retires_previous_memo() {
        let _g = crate::fixture::desktop();
        let fx1 = crate::fixture::Fixture::private();
        let fx2 = crate::fixture::Fixture::private();
        let h1 = fx1.hwnd_i64();
        let h2 = fx2.hwnd_i64();
        let id_old = {
            let (_m, id, _lease) =
                crate::shot::read_model(fx1.hwnd(), crate::UIA_DEPTH_LIMIT, 0, None, None, None);
            id
        };
        assert!(id_old > 0, "fixture walk must issue a snapshot id");
        let actions = vec![
            serde_json::json!({"type": "retarget", "target": {"hwnd": h2}}),
            serde_json::json!({"type": "wait", "ms": 1}),
        ];
        let payload = sc(&do_burst(&DoArgs {
            target: Some(serde_json::json!({"hwnd": h1})),
            ..DoArgs::new(&actions)
        }));
        let r = &payload["results"][0];
        assert_eq!(r["ok"], Value::from(true), "{r}");
        assert_eq!(r["hwnd"], Value::from(h2), "{r}");
        assert_eq!(r["previous_hwnd"], Value::from(h1), "{r}");
        assert_eq!(r["changed"], Value::from(true), "{r}");
        let sid = r["snapshot_id"].as_u64().expect("snapshot_id");
        assert!(sid > 0, "{r}");
        assert!(r["generation"].as_u64().unwrap_or(0) > 0, "{r}");
        assert!(r["fps"].is_array(), "{r}");
        assert_eq!(payload["target_locked"], Value::from(h2), "{payload}");
        assert_eq!(payload["retargets"], Value::from(1), "{payload}");
        let id_hit = {
            let (_m2, id, _lease2) = crate::shot::read_model(
                fx2.hwnd(),
                crate::UIA_DEPTH_LIMIT,
                0,
                None,
                None,
                Some(sid),
            );
            id
        };
        assert_eq!(
            id_hit, sid,
            "fresh snapshot must be stored for the new window"
        );
        let id_rewalk = {
            let (_m3, id, _lease3) = crate::shot::read_model(
                fx1.hwnd(),
                crate::UIA_DEPTH_LIMIT,
                0,
                None,
                None,
                Some(id_old),
            );
            id
        };
        assert_ne!(
            id_rewalk, id_old,
            "previous memo must be retired by retarget"
        );
        println!("RETARGET_LIVE_OK h1={h1} h2={h2} snapshot={sid}");
    }

    /// The latch is a burst-level gate: once a retarget fails, later element
    /// waits and actions must refuse before they resolve a model or touch a
    /// window. No fixture and no window is needed: a retarget to a
    /// nonexistent hwnd is the failure, and a plain `wait` plus a second
    /// `retarget` prove the allowlist still admits the retry path.
    #[test]
    fn failed_retarget_blocks_later_element_wait_and_action_fingerprints() {
        let actions = vec![
            serde_json::json!({"type": "retarget", "target": {"hwnd": 987654321}, "timeout_ms": 0, "poll_ms": 50}),
            serde_json::json!({"type": "wait_for", "element": "name:OK", "state": "exists", "timeout_ms": 2000, "poll_ms": 50}),
            serde_json::json!({"type": "invoke", "element": "name:OK"}),
            serde_json::json!({"type": "wait", "ms": 1}),
            serde_json::json!({"type": "retarget", "target": {"hwnd": 987654322}, "timeout_ms": 0, "poll_ms": 50}),
        ];
        let payload = sc(&do_burst(&DoArgs {
            dry_run: true,
            ..DoArgs::new(&actions)
        }));
        let results = payload["results"].as_array().expect("results");
        assert_eq!(results.len(), 5, "{results:?}");
        assert_eq!(results[0]["ok"], Value::from(false), "{results:?}");
        assert_eq!(
            results[0]["code"],
            Value::from(crate::target::GONE),
            "{results:?}"
        );
        assert_eq!(
            results[0]["retarget_failed"],
            Value::from(true),
            "{results:?}"
        );
        assert_eq!(
            results[0]["retarget_failed_index"],
            Value::from(0),
            "{results:?}"
        );
        assert_eq!(results[1]["ok"], Value::from(false), "{results:?}");
        assert_eq!(
            results[1]["code"],
            Value::from("retarget_failed"),
            "{results:?}"
        );
        assert_eq!(
            results[1]["retarget_failed"],
            Value::from(true),
            "{results:?}"
        );
        assert_eq!(
            results[1]["retarget_failed_index"],
            Value::from(0),
            "{results:?}"
        );
        assert_eq!(results[1]["satisfied"], Value::from(false), "{results:?}");
        assert!(results[1]["satisfied_by"].is_null(), "{results:?}");
        assert!(results[1].get("fp").is_none(), "{results:?}");
        assert!(results[1].get("fp_matched").is_none(), "{results:?}");
        assert!(results[1].get("element").is_none(), "{results:?}");
        assert!(results[1].get("candidates").is_none(), "{results:?}");
        assert_eq!(results[2]["ok"], Value::from(false), "{results:?}");
        assert_eq!(
            results[2]["code"],
            Value::from("retarget_failed"),
            "{results:?}"
        );
        assert_eq!(
            results[2]["retarget_failed_index"],
            Value::from(0),
            "{results:?}"
        );
        assert!(results[2].get("fp").is_none(), "{results:?}");
        assert!(results[2].get("element").is_none(), "{results:?}");
        assert!(results[2].get("candidates").is_none(), "{results:?}");
        assert_eq!(results[3]["ok"], Value::from(true), "{results:?}");
        assert_eq!(
            results[3]["retarget_failed"],
            Value::from(true),
            "{results:?}"
        );
        assert_eq!(
            results[3]["retarget_failed_index"],
            Value::from(0),
            "{results:?}"
        );
        // A retry is still allowed while latched; its own failure becomes the
        // new latch index, so the gate never hides the latest failure.
        assert_eq!(results[4]["ok"], Value::from(false), "{results:?}");
        assert_eq!(
            results[4]["code"],
            Value::from(crate::target::GONE),
            "{results:?}"
        );
        assert_eq!(
            results[4]["retarget_failed_index"],
            Value::from(4),
            "{results:?}"
        );
        assert_eq!(payload["retarget_failed"], Value::from(true), "{payload}");
        assert_eq!(
            payload["retarget_failed_index"],
            Value::from(4),
            "{payload}"
        );
        assert!(payload.get("target_locked").is_none(), "{payload}");
        // Policy control, pure: only the retry-capable verbs survive the latch.
        assert!(retarget_allows("retarget"), "a retry must be admitted");
        assert!(retarget_allows("wait"), "a plain wait must be admitted");
        assert!(
            !retarget_allows("wait_for"),
            "an element wait must be blocked"
        );
        assert!(!retarget_allows("invoke"), "an action must be blocked");
        println!("FAILED_RETARGET_FAILCLOSED_OK");
    }

    #[test]
    fn clipboard_image_roundtrip_live_restores_owner_text() {
        let _lock = clip_test_lock();
        let _owner = ClipboardOwnerGuard(clip_snapshot_retry());
        clip_write_retry("A");
        let src = crate::cap::Img {
            w: 3,
            h: 2,
            px: vec![
                255, 0, 0, 0, 255, 0, 0, 0, 255, 10, 20, 30, 40, 50, 60, 70, 80, 90,
            ],
        };
        let png = crate::cap::encode_png(&src).expect("source png");
        let src_path = clip_image_tmp("roundtrip-src.png");
        let out_path = clip_image_tmp("roundtrip-out.png");
        std::fs::write(&src_path, &png).expect("write source png");
        let _ = std::fs::remove_file(&out_path);
        let actions = vec![
            serde_json::json!({"type": "clipboard_set_image", "path": src_path.to_string_lossy()}),
            serde_json::json!({"type": "clipboard_get_image", "out": out_path.to_string_lossy(), "overwrite": true}),
        ];
        let payload = do_burst_clip_retry(&DoArgs {
            allow_clipboard: true,
            restore_clipboard: true,
            ..DoArgs::new(&actions)
        });
        let results = payload["results"].as_array().expect("results");
        assert_eq!(results[0]["ok"], Value::from(true), "{results:?}");
        assert_eq!(results[0]["width"], Value::from(3), "{results:?}");
        assert_eq!(results[0]["height"], Value::from(2), "{results:?}");
        assert_eq!(results[0]["format"], Value::from("png"), "{results:?}");
        assert_eq!(
            results[0]["sha256"],
            Value::from(crate::cap::sha256_hex(&png)),
            "{results:?}"
        );
        assert!(
            results[0].get("text").is_none(),
            "no pixel bytes in reply: {results:?}"
        );
        assert!(results[0].get("px").is_none(), "{results:?}");
        assert_eq!(results[1]["ok"], Value::from(true), "{results:?}");
        assert_eq!(results[1]["width"], Value::from(3), "{results:?}");
        assert_eq!(results[1]["height"], Value::from(2), "{results:?}");
        assert!(results[1].get("text").is_none(), "{results:?}");
        let written = std::fs::read(&out_path).expect("get_image wrote the png");
        assert_eq!(
            results[1]["sha256"],
            Value::from(crate::cap::sha256_hex(&written)),
            "{results:?}"
        );
        let decoded = crate::cap::decode_png(&written).expect("decode written png");
        assert_eq!(
            decoded.px, src.px,
            "clipboard image round trip must keep pixels"
        );
        assert_eq!(
            payload["clipboard"]["previous"],
            Value::from("text"),
            "{payload}"
        );
        assert_eq!(
            payload["clipboard"]["restores"],
            Value::from(1),
            "{payload}"
        );
        assert_eq!(
            clip_get_retry(),
            "A",
            "restore verified: owner text must be back"
        );
        let _ = std::fs::remove_file(&src_path);
        let _ = std::fs::remove_file(&out_path);
        println!("CLIP_IMAGE_LIVE_OK");
    }

    #[test]
    fn restore_clipboard_refuses_when_snapshot_incomplete_live() {
        let _lock = clip_test_lock();
        let owner_snap = clip_snapshot_retry();
        let _owner = ClipboardOwnerGuard(owner_snap.clone());
        use windows_sys::Win32::System::DataExchange::{
            IsClipboardFormatAvailable, RegisterClipboardFormatW,
        };
        fn utf16_bytes(s: &str) -> Vec<u8> {
            let mut out = Vec::new();
            for u in s.encode_utf16().chain(std::iter::once(0)) {
                out.extend_from_slice(&u.to_le_bytes());
            }
            out
        }
        fn seed_formats(formats: &[(u32, Vec<u8>)]) {
            for _ in 0..10 {
                if clipboard_set_formats(formats).is_ok() {
                    return;
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            panic!("could not seed clipboard formats for test setup");
        }
        let custom_name: Vec<u16> = "HAND_TEST_EXTRA_FORMAT"
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();
        let custom = unsafe { RegisterClipboardFormatW(custom_name.as_ptr()) };
        assert!(custom != 0, "custom clipboard format registration failed");
        seed_formats(&[(CF_UNICODETEXT, utf16_bytes("A")), (custom, vec![9, 9, 9])]);
        let snap = clipboard_snapshot().expect("snapshot of seeded clipboard");
        assert!(
            matches!(snap, ClipboardPrevious::Incomplete(_)),
            "text beside an uncaptured format must snapshot incomplete, got {snap:?}"
        );
        let actions = vec![serde_json::json!({"type": "clipboard_set", "text": "B"})];
        let payload = do_burst_clip_retry(&DoArgs {
            allow_clipboard: true,
            restore_clipboard: true,
            ..DoArgs::new(&actions)
        });
        let r = &payload["results"][0];
        assert_eq!(r["ok"], Value::from(false), "{r}");
        assert_eq!(r["code"], Value::from("clipboard_restore_unsafe"), "{r}");
        assert_eq!(
            payload["clipboard"]["previous"],
            Value::from("incomplete"),
            "{payload}"
        );
        assert_eq!(payload["clipboard"]["writes"], Value::from(0), "{payload}");
        assert_eq!(
            payload["clipboard"]["restores"],
            Value::from(0),
            "{payload}"
        );
        assert_eq!(
            clip_get_retry(),
            "A",
            "refused write must leave owner text untouched"
        );
        assert_ne!(
            unsafe { IsClipboardFormatAvailable(custom) },
            0,
            "refused write must leave the extra format untouched"
        );
        seed_formats(&[(CF_UNICODETEXT, utf16_bytes("A")), (CF_DIB, vec![0u8; 10])]);
        let payload = do_burst_clip_retry(&DoArgs {
            allow_clipboard: true,
            restore_clipboard: true,
            ..DoArgs::new(&actions)
        });
        let r = &payload["results"][0];
        assert_eq!(r["code"], Value::from("clipboard_restore_unsafe"), "{r}");
        assert_eq!(
            payload["clipboard"]["previous"],
            Value::from("incomplete"),
            "{payload}"
        );
        assert_eq!(
            clip_get_retry(),
            "A",
            "tiny-DIB refusal must leave owner text untouched"
        );
        seed_formats(&[(CF_UNICODETEXT, utf16_bytes("A")), (custom, vec![9, 9, 9])]);
        let payload = do_burst_clip_retry(&DoArgs {
            allow_clipboard: true,
            restore_clipboard: false,
            ..DoArgs::new(&actions)
        });
        let r = &payload["results"][0];
        assert_eq!(r["ok"], Value::from(true), "{r}");
        assert_eq!(
            payload["clipboard"]["previous"],
            Value::from("incomplete"),
            "{payload}"
        );
        assert_eq!(payload["clipboard"]["writes"], Value::from(1), "{payload}");
        assert_eq!(
            payload["clipboard"]["restores"],
            Value::from(0),
            "{payload}"
        );
        assert_eq!(clip_get_retry(), "B");
        clip_restore_best_effort(&owner_snap);
        println!("CLIP_RESTORE_UNSAFE_OK");
    }

    #[test]
    fn clipboard_previous_none_when_never_observed_and_empty_when_observed_empty() {
        let dry = sc(&do_burst(&DoArgs {
            allow_clipboard: true,
            ..DoArgs::dry(&[serde_json::json!({"type": "clipboard_set", "text": "X"})])
        }));
        assert_eq!(dry["clipboard"]["previous"], Value::from("none"), "{dry}");
        assert_eq!(dry["clipboard"]["writes"], Value::from(0), "{dry}");
        let read_only = sc(&do_burst(&DoArgs::new(&[
            serde_json::json!({"type": "wait", "ms": 1}),
        ])));
        assert_eq!(
            read_only["clipboard"]["previous"],
            Value::from("none"),
            "{read_only}"
        );
        let _lock = clip_test_lock();
        let _owner = ClipboardOwnerGuard(clip_snapshot_retry());
        let mut cleared = false;
        for _ in 0..10 {
            if clipboard_clear().is_ok() {
                cleared = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(cleared, "could not clear the clipboard for test setup");
        let payload = do_burst_clip_retry(&DoArgs {
            allow_clipboard: true,
            restore_clipboard: true,
            ..DoArgs::new(&[serde_json::json!({"type": "clipboard_set", "text": "X"})])
        });
        assert_eq!(payload["results"][0]["ok"], Value::from(true), "{payload}");
        assert_eq!(
            payload["clipboard"]["previous"],
            Value::from("empty"),
            "{payload}"
        );
        assert_eq!(
            payload["clipboard"]["restores"],
            Value::from(1),
            "{payload}"
        );
        println!("CLIP_PREVIOUS_NONE_VS_EMPTY_OK");
    }
}
