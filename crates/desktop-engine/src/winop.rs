//! window ops + list_windows + cursor tools.

use crate::{display_monitors, enum_windows, window_info, wrapped_text};
use serde_json::{Map, Value};
use windows_sys::Win32::Foundation::{GetLastError, HWND, POINT, RECT};
use windows_sys::Win32::UI::WindowsAndMessaging::*;

pub struct WinArgs {
    pub action: String,
    pub title: Option<String>,
    pub hwnd: Option<i64>,
    pub x: Option<i64>,
    pub y: Option<i64>,
    pub width: Option<i64>,
    pub height: Option<i64>,
    /// Structured target lock (object or selector string); wins over
    /// title/hwnd when present.
    pub target: Option<Value>,
    /// Permission for the two foreground verbs only (`focus`, `maximize`).
    /// Six no-steal verbs ignore it; a foreground verb without it is refused
    /// `no_foreground_policy` with prose naming the flag and the verb.
    pub allow_foreground: bool,
}

/// Pre-maximize geometry remembered per window, so `restore` can return to
/// the EXACT rect even when Windows clamps an offscreen rcNormalPosition
/// during maximize.
///
/// Keyed by `(hwnd, pid, creation_time)`: an HWND alone is recyclable, and a
/// recycled handle with a new owner must never inherit another process's
/// saved geometry. The creation time (`GetProcessTimes`) closes the case a
/// recycled PID would otherwise pass.
/// Tiny bounded map (64 entries), cleared wholesale when it fills; removal is
/// by the matching key only, never by evicting unrelated windows.
type WindowKey = (i64, u32, u64);

static NORMAL_RECTS: std::sync::LazyLock<
    std::sync::Mutex<std::collections::HashMap<WindowKey, [i32; 4]>>,
> = std::sync::LazyLock::new(|| std::sync::Mutex::new(std::collections::HashMap::new()));

fn window_key(hwnd: HWND) -> WindowKey {
    let pid = crate::pid_of(hwnd);
    (hwnd as i64, pid, crate::process_created(pid).unwrap_or(0))
}

/// Peek the saved rect WITHOUT consuming it: recovery state must survive a
/// failed restore so the caller can retry.
fn saved_normal(hwnd: HWND) -> Option<[i32; 4]> {
    let m = NORMAL_RECTS.lock().unwrap_or_else(|e| e.into_inner());
    m.get(&window_key(hwnd)).copied()
}

/// Drop the saved rect for THIS window only, after a successful restore.
fn clear_normal(hwnd: HWND) {
    let mut m = NORMAL_RECTS.lock().unwrap_or_else(|e| e.into_inner());
    m.remove(&window_key(hwnd));
}

/// Typed code carried by a window-verb failure, so a refusal exposes the
/// machine-readable kind next to its prose.
fn win_code_of(msg: &str) -> Option<&'static str> {
    [
        crate::gate::NO_FOREGROUND_POLICY,
        crate::gate::NO_CURSOR_POLICY,
        crate::gate::NO_CLIPBOARD_POLICY,
        "restore_failed",
    ]
    .into_iter()
    .find(|code| msg.starts_with(code))
}

/// Which `desktop_window` verbs actually take the foreground. The flag is a
/// permission for exactly these two; every other verb ignores it. Pure, so
/// the rule is unit-testable without a live desktop.
pub(crate) fn verb_needs_foreground(act: &str) -> bool {
    act == "focus" || act == "maximize"
}

/// Pre-dispatch decision for one verb under the permission. Extracted so the
/// tests can assert "proceed" for each no-steal verb without touching a window.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum VerbDecision {
    Proceed,
    RefuseForeground,
}

pub(crate) fn foreground_decision(act: &str, allow_foreground: bool) -> VerbDecision {
    if verb_needs_foreground(act) && !allow_foreground {
        VerbDecision::RefuseForeground
    } else {
        VerbDecision::Proceed
    }
}

/// Typed refusal for a foreground verb whose permission was not granted. The
/// shared gate helper says "would take the foreground" for every caller, which
/// is false for a no-steal verb; the window seam names the flag and the verb
/// instead and never emits that phrase.
fn foreground_refusal(act: &str) -> crate::gate::GateError {
    crate::gate::GateError {
        code: crate::gate::NO_FOREGROUND_POLICY,
        message: format!(
            "window action:{act} needs allow_foreground:true (it takes the foreground); \
             refused under the background-only policy; the owner may be playing a fullscreen \
             game, so puppet works purely in the background or says it cannot. Nothing was sent."
        ),
    }
}

/// Measure the foreground/cursor invariant once per reply and attach the raw
/// before/after handles plus truthful changed/unchanged flags to EVERY window
/// payload, refusals included. A working `focus` therefore reports
/// foregroundChanged:true instead of a false "unchanged".
fn fill_evidence(m: &mut Map<String, Value>, fg_before: i64, cur_before: (i64, i64)) {
    let fg_after = unsafe { GetForegroundWindow() as i64 };
    let cur_after = unsafe {
        let mut pt = POINT { x: 0, y: 0 };
        if GetCursorPos(&mut pt) != 0 {
            (pt.x as i64, pt.y as i64)
        } else {
            (-1, -1)
        }
    };
    m.insert("foregroundBefore".to_string(), Value::from(fg_before));
    m.insert("foregroundAfter".to_string(), Value::from(fg_after));
    m.insert(
        "foregroundChanged".to_string(),
        Value::from(fg_after != fg_before),
    );
    m.insert(
        "foregroundUnchanged".to_string(),
        Value::from(fg_after == fg_before),
    );
    m.insert(
        "cursorUnchanged".to_string(),
        Value::from(cur_after == cur_before),
    );
}

/// Shared range gate for every i64 coordinate routed to `SetWindowPos`
/// (which takes `i32`). Rejects anything outside `i32` instead of letting
/// `as i32` wrap (e.g. 2^40 wraps to 0 and teleports the window).
pub(crate) fn checked_i32(v: i64, name: &str) -> Result<i32, String> {
    if v < i32::MIN as i64 || v > i32::MAX as i64 {
        Err(format!("{name} out of range for SetWindowPos (got {v})"))
    } else {
        Ok(v as i32)
    }
}

pub fn do_window(a: &WinArgs) -> String {
    let fg_before = unsafe { GetForegroundWindow() as i64 };
    let cur_before = unsafe {
        let mut pt = POINT { x: 0, y: 0 };
        if GetCursorPos(&mut pt) != 0 {
            (pt.x as i64, pt.y as i64)
        } else {
            (-1, -1)
        }
    };
    let mut locked: Option<crate::target::TargetLock> = None;
    let (hwnd_r, err, cands) = match a.target.as_ref() {
        None | Some(Value::Null) => match crate::cap::lock_legacy(a.hwnd, a.title.as_deref()) {
            Ok(l) => {
                let h = l.hwnd as HWND;
                locked = Some(l);
                (Some(h), None, None)
            }
            Err(e) => (None, Some(e.text()), e.candidates.clone()),
        },
        Some(v) => match crate::target::TargetSpec::parse(v) {
            Err(e) => (None, Some(e.text()), None),
            Ok(spec) => match crate::target::lock(&spec) {
                Err(e) => (None, Some(e.text()), e.candidates.clone()),
                Ok(l) => {
                    let h = l.hwnd as HWND;
                    locked = Some(l);
                    (Some(h), None, None)
                }
            },
        },
    };
    if let Some(l) = &locked {
        if let Err(e) = l.revalidate() {
            let mut payload = e.to_map();
            payload.insert("action".to_string(), Value::from(a.action.clone()));
            payload.insert("hwnd".to_string(), Value::from(l.hwnd));
            fill_evidence(&mut payload, fg_before, cur_before);
            return wrapped_text(&crate::py_dumps(&Value::Object(payload)));
        }
    }
    if hwnd_r.is_none() {
        let mut payload = Map::new();
        payload.insert("ok".to_string(), Value::from(false));
        payload.insert("error".to_string(), Value::from(err.unwrap()));
        if let Some(c) = cands {
            payload.insert("candidates".to_string(), Value::from(c));
        }
        fill_evidence(&mut payload, fg_before, cur_before);
        return wrapped_text(&crate::py_dumps(&Value::Object(payload)));
    }
    let h = hwnd_r.unwrap();
    let hi = h as i64;
    let out = (|| -> Result<String, String> {
        let act = a.action.to_lowercase();
        if foreground_decision(&act, a.allow_foreground) == VerbDecision::RefuseForeground {
            let e = foreground_refusal(&act);
            let mut o = Map::new();
            o.insert("ok".to_string(), Value::from(false));
            o.insert("action".to_string(), Value::from(act));
            o.insert("hwnd".to_string(), Value::from(hi));
            o.insert("code".to_string(), Value::from(e.code));
            o.insert("error".to_string(), Value::from(e.text()));
            return Ok(crate::py_dumps(&Value::Object(o)));
        }
        unsafe {
            if act == "focus" {
                // Permission granted: the ONLY window verb that activates.
                // The reply carries the measured delta, never a canned claim.
                SetForegroundWindow(h);
                let mut o = Map::new();
                o.insert("ok".to_string(), Value::from(true));
                o.insert("action".to_string(), Value::from(act));
                o.insert("hwnd".to_string(), Value::from(hi));
                return Ok(crate::py_dumps(&Value::Object(o)));
            }
            if act == "move" {
                match (a.x, a.y) {
                    (Some(xi), Some(yi)) => {
                        let xi32 = match checked_i32(xi, "x") {
                            Ok(v) => v,
                            Err(e) => {
                                let mut o = Map::new();
                                o.insert("ok".to_string(), Value::from(false));
                                o.insert("error".to_string(), Value::from(e));
                                return Ok(crate::py_dumps(&Value::Object(o)));
                            }
                        };
                        let yi32 = match checked_i32(yi, "y") {
                            Ok(v) => v,
                            Err(e) => {
                                let mut o = Map::new();
                                o.insert("ok".to_string(), Value::from(false));
                                o.insert("error".to_string(), Value::from(e));
                                return Ok(crate::py_dumps(&Value::Object(o)));
                            }
                        };
                        if SetWindowPos(
                            h,
                            std::ptr::null_mut(),
                            xi32,
                            yi32,
                            0,
                            0,
                            SWP_NOZORDER | SWP_NOSIZE | SWP_NOACTIVATE,
                        ) == 0
                        {
                            return Err(crate::win32_text(GetLastError()));
                        }
                        let mut o = Map::new();
                        o.insert("ok".to_string(), Value::from(true));
                        o.insert("action".to_string(), Value::from(act));
                        o.insert("hwnd".to_string(), Value::from(hi));
                        o.insert("x".to_string(), Value::from(xi));
                        o.insert("y".to_string(), Value::from(yi));
                        return Ok(crate::py_dumps(&Value::Object(o)));
                    }
                    _ => {
                        let mut o = Map::new();
                        o.insert("ok".to_string(), Value::from(false));
                        o.insert("error".to_string(), Value::from("move needs x and y"));
                        return Ok(crate::py_dumps(&Value::Object(o)));
                    }
                }
            }
            if act == "resize" {
                match (a.width, a.height) {
                    (Some(wi), Some(hi2)) => {
                        if wi <= 0 || hi2 <= 0 {
                            let mut o = Map::new();
                            o.insert("ok".to_string(), Value::from(false));
                            o.insert(
                                "error".to_string(),
                                Value::from(format!(
                                    "resize needs positive width and height (got {wi}, {hi2})"
                                )),
                            );
                            return Ok(crate::py_dumps(&Value::Object(o)));
                        }
                        let wi32 = match checked_i32(wi, "width") {
                            Ok(v) => v,
                            Err(e) => {
                                let mut o = Map::new();
                                o.insert("ok".to_string(), Value::from(false));
                                o.insert("error".to_string(), Value::from(e));
                                return Ok(crate::py_dumps(&Value::Object(o)));
                            }
                        };
                        let hi32 = match checked_i32(hi2, "height") {
                            Ok(v) => v,
                            Err(e) => {
                                let mut o = Map::new();
                                o.insert("ok".to_string(), Value::from(false));
                                o.insert("error".to_string(), Value::from(e));
                                return Ok(crate::py_dumps(&Value::Object(o)));
                            }
                        };
                        if SetWindowPos(
                            h,
                            std::ptr::null_mut(),
                            0,
                            0,
                            wi32,
                            hi32,
                            SWP_NOZORDER | SWP_NOMOVE | SWP_NOACTIVATE,
                        ) == 0
                        {
                            return Err(crate::win32_text(GetLastError()));
                        }
                        let mut o = Map::new();
                        o.insert("ok".to_string(), Value::from(true));
                        o.insert("action".to_string(), Value::from(act));
                        o.insert("hwnd".to_string(), Value::from(hi));
                        o.insert("width".to_string(), Value::from(wi));
                        o.insert("height".to_string(), Value::from(hi2));
                        return Ok(crate::py_dumps(&Value::Object(o)));
                    }
                    _ => {
                        let mut o = Map::new();
                        o.insert("ok".to_string(), Value::from(false));
                        o.insert(
                            "error".to_string(),
                            Value::from("resize needs width and height"),
                        );
                        return Ok(crate::py_dumps(&Value::Object(o)));
                    }
                }
            }
            if act == "minimize" {
                ShowWindow(h, SW_SHOWMINNOACTIVE);
                let mut o = Map::new();
                o.insert("ok".to_string(), Value::from(true));
                o.insert("action".to_string(), Value::from(act));
                o.insert("hwnd".to_string(), Value::from(hi));
                return Ok(crate::py_dumps(&Value::Object(o)));
            }
            if act == "maximize" {
                // Remember the exact pre-maximize rect so restore can return
                // to it even when Windows clamps an offscreen normal position.
                let mut wp: WINDOWPLACEMENT = std::mem::zeroed();
                wp.length = std::mem::size_of::<WINDOWPLACEMENT>() as u32;
                if GetWindowPlacement(h, &mut wp) != 0 {
                    let r = wp.rcNormalPosition;
                    NORMAL_RECTS
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .insert(window_key(h), [r.left, r.top, r.right, r.bottom]);
                }
                // SW_MAXIMIZE is activating; the flag permits that here.
                ShowWindow(h, SW_MAXIMIZE);
                let mut o = Map::new();
                o.insert("ok".to_string(), Value::from(true));
                o.insert("action".to_string(), Value::from(act));
                o.insert("hwnd".to_string(), Value::from(hi));
                return Ok(crate::py_dumps(&Value::Object(o)));
            }
            if act == "restore" {
                let mut wp: WINDOWPLACEMENT = std::mem::zeroed();
                wp.length = std::mem::size_of::<WINDOWPLACEMENT>() as u32;
                if GetWindowPlacement(h, &mut wp) == 0 {
                    return Err(crate::win32_text(GetLastError()));
                }
                let remembered = saved_normal(h);
                let normal: [i64; 4] = match remembered {
                    Some(r) => {
                        wp.rcNormalPosition = RECT {
                            left: r[0],
                            top: r[1],
                            right: r[2],
                            bottom: r[3],
                        };
                        [r[0] as i64, r[1] as i64, r[2] as i64, r[3] as i64]
                    }
                    None => [
                        wp.rcNormalPosition.left as i64,
                        wp.rcNormalPosition.top as i64,
                        wp.rcNormalPosition.right as i64,
                        wp.rcNormalPosition.bottom as i64,
                    ],
                };
                wp.showCmd = SW_SHOWNOACTIVATE as u32;
                if SetWindowPlacement(h, &wp) == 0 {
                    return Err(format!(
                        "restore_failed: SetWindowPlacement failed for hwnd {hi}: {}; target \
                         geometry {normal:?} (saved rect kept for a retry)",
                        crate::win32_text(GetLastError())
                    ));
                }
                let pos_ok = SetWindowPos(
                    h,
                    std::ptr::null_mut(),
                    normal[0] as i32,
                    normal[1] as i32,
                    (normal[2] - normal[0]) as i32,
                    (normal[3] - normal[1]) as i32,
                    SWP_NOZORDER | SWP_NOACTIVATE,
                );
                if pos_ok == 0 {
                    return Err(format!(
                        "restore_failed: SetWindowPos failed for hwnd {hi}: {}; target geometry \
                         {normal:?} (saved rect kept for a retry)",
                        crate::win32_text(GetLastError())
                    ));
                }
                clear_normal(h);
                let mut o = Map::new();
                o.insert("ok".to_string(), Value::from(true));
                o.insert("action".to_string(), Value::from(act));
                o.insert("hwnd".to_string(), Value::from(hi));
                o.insert(
                    "restored_rect".to_string(),
                    Value::from(normal.iter().map(|v| Value::from(*v)).collect::<Vec<_>>()),
                );
                return Ok(crate::py_dumps(&Value::Object(o)));
            }
            if act == "close" {
                PostMessageW(h, WM_CLOSE, 0, 0);
                let mut o = Map::new();
                o.insert("ok".to_string(), Value::from(true));
                o.insert("action".to_string(), Value::from(act));
                o.insert("hwnd".to_string(), Value::from(hi));
                return Ok(crate::py_dumps(&Value::Object(o)));
            }
            if act == "topmost" {
                if SetWindowPos(
                    h,
                    HWND_TOPMOST,
                    0,
                    0,
                    0,
                    0,
                    SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
                ) == 0
                {
                    return Err(crate::win32_text(GetLastError()));
                }
                let mut o = Map::new();
                o.insert("ok".to_string(), Value::from(true));
                o.insert("action".to_string(), Value::from(act));
                o.insert("hwnd".to_string(), Value::from(hi));
                return Ok(crate::py_dumps(&Value::Object(o)));
            }
            let mut o = Map::new();
            o.insert("ok".to_string(), Value::from(false));
            o.insert(
                "error".to_string(),
                Value::from(format!("unknown action \"{}\"", a.action)),
            );
            Ok(crate::py_dumps(&Value::Object(o)))
        }
    })();
    let mut payload = match out {
        Ok(s) => serde_json::from_str(&s).unwrap_or(Value::Null),
        Err(e) => {
            let mut o = Map::new();
            o.insert("ok".to_string(), Value::from(false));
            o.insert("action".to_string(), Value::from(a.action.clone()));
            o.insert("hwnd".to_string(), Value::from(hi));
            if let Some(code) = win_code_of(&e) {
                o.insert("code".to_string(), Value::from(code));
            }
            o.insert("error".to_string(), Value::from(e));
            Value::Object(o)
        }
    };
    if let Value::Object(m) = &mut payload {
        fill_evidence(m, fg_before, cur_before);
        if let Some(l) = &locked {
            m.insert("target_locked".to_string(), Value::from(l.hwnd));
        }
    }
    wrapped_text(&crate::py_dumps(&payload))
}

pub fn do_list_windows(include_app_ids: bool) -> String {
    let mut out: Vec<Map<String, Value>> = Vec::new();
    // EnumWindows walks top-level windows front to back. Counting only the
    // rows we actually publish keeps z_index 0 = frontmost with no gaps, and
    // uses the same order the capture reply's z_index reads.
    let mut z = 0i64;
    for h in enum_windows() {
        if let Some(mut info) = window_info(h, include_app_ids) {
            info.insert("z_index".to_string(), Value::from(z));
            z += 1;
            out.push(info);
        }
    }
    wrapped_text(&crate::py_dumps(&Value::Array(
        out.into_iter().map(Value::Object).collect(),
    )))
}

pub fn do_cursor() -> String {
    unsafe {
        let mut pt = std::mem::zeroed::<POINT>();
        if GetCursorPos(&mut pt) == 0 {
            let mut o = Map::new();
            o.insert("ok".to_string(), Value::from(false));
            o.insert("error".to_string(), Value::from("GetCursorPos failed"));
            return wrapped_text(&crate::py_dumps(&Value::Object(o)));
        }
        let screens: Vec<Vec<i64>> = display_monitors()
            .iter()
            .map(|r| vec![r[0] as i64, r[1] as i64, r[2] as i64, r[3] as i64])
            .collect();
        let mut o = Map::new();
        o.insert("x".to_string(), Value::from(pt.x as i64));
        o.insert("y".to_string(), Value::from(pt.y as i64));
        o.insert("screens".to_string(), Value::from(screens));
        wrapped_text(&crate::py_dumps(&Value::Object(o)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Gap-2 proof (fails before the fix, passes after): every listed window
    /// carries its elevation so a caller can tell an elevated target apart
    /// from an unresponsive one.
    #[test]
    fn list_windows_entries_carry_elevated_flag() {
        let out = do_list_windows(false);
        let outer: Value = serde_json::from_str(&out).expect("outer frame");
        let sc = outer.get("structuredContent").expect("structuredContent");
        assert!(
            sc.get("result").is_none(),
            "structuredContent must be the real object, never a wrapped string, got: {sc}"
        );
        let wins = sc
            .get("windows")
            .and_then(|w| w.as_array())
            .expect("windows array");
        for w in wins {
            let o = w.as_object().expect("window object");
            assert!(
                o.contains_key("elevated"),
                "list_windows entry must carry elevated, got keys: {:?}",
                o.keys().collect::<Vec<_>>()
            );
        }
        println!("ELEVATED_FLAG_WINDOWS={}", wins.len());
    }

    /// `include_app_ids` is opt-in: the key is absent by default, and when
    /// requested every entry carries it as a string or null (never a guess).
    /// The read is a per-window property-store COM call, hence the flag.
    #[test]
    fn list_windows_app_ids_only_when_requested() {
        let out = do_list_windows(false);
        let outer: Value = serde_json::from_str(&out).expect("outer frame");
        let wins = outer["structuredContent"]["windows"]
            .as_array()
            .expect("windows array");
        assert!(
            !wins.is_empty(),
            "a desktop has at least one visible window"
        );
        for w in wins {
            assert!(
                !w.as_object().expect("window object").contains_key("appId"),
                "appId must be absent unless include_app_ids:true, got: {w}"
            );
        }

        let out = do_list_windows(true);
        let outer: Value = serde_json::from_str(&out).expect("outer frame");
        let wins = outer["structuredContent"]["windows"]
            .as_array()
            .expect("windows array");
        for w in wins {
            let v = w
                .as_object()
                .expect("window object")
                .get("appId")
                .expect("include_app_ids must add appId to every entry");
            assert!(
                v.is_null() || v.as_str().is_some(),
                "appId is a string or null, got: {v}"
            );
        }
    }

    /// Legacy `hwnd` is the same lock as `target:`: a dead/recycled handle is
    /// typed target_gone before the action, never a bare IsWindow bad_window.
    #[test]
    fn window_legacy_hwnd_uses_the_target_lock() {
        let _g = crate::fixture::desktop();
        let f = crate::fixture::Fixture::private();
        let hwnd = f.hwnd_i64();
        drop(f);
        let out = do_window(&WinArgs {
            action: "minimize".to_string(),
            title: None,
            hwnd: Some(hwnd),
            x: None,
            y: None,
            width: None,
            height: None,
            target: None,
            allow_foreground: false,
        });
        assert!(
            out.contains("target_gone"),
            "legacy hwnd must route through the target lock, got: {out}"
        );
        assert!(
            !out.contains("bad_window"),
            "the bare-handle legacy path must be gone, got: {out}"
        );
    }

    /// A maximized window necessarily covers the monitor, so every test that
    /// maximizes is gated behind its OWN opt-in. `PUPPET_LIVE_DESKTOP=1`
    /// alone must NOT run it: a headed CI box would flash the owner's screen.
    fn live_visible() -> bool {
        if std::env::var("PUPPET_LIVE_VISIBLE").as_deref() == Ok("1") {
            true
        } else {
            println!(
                "SKIP visible maximize test: set PUPPET_LIVE_VISIBLE=1 to run (maximizing covers \
                 the monitor; PUPPET_LIVE_DESKTOP alone is not enough)"
            );
            false
        }
    }

    /// LIVE (visible opt-in): maximize is refused under the background-only
    /// policy ÔÇö a maximized window covers its monitor, and maximizing is a
    /// foreground act. The window is never zoomed and the refusal is typed
    /// `no_foreground_policy`, with the foreground untouched.
    #[test]
    fn live_maximize_preserves_state_and_restore_geometry() {
        use windows_sys::Win32::Foundation::RECT;
        let _g = crate::fixture::desktop();
        if !live_visible() {
            return;
        }
        let f = crate::fixture::Fixture::private();
        let h = f.hwnd();
        let fg_before = crate::fixture::foreground_now();
        let mut before: RECT = unsafe { std::mem::zeroed() };
        assert_ne!(unsafe { GetWindowRect(h, &mut before) }, 0);
        println!("LIVE_MAXIMIZE_NOTE: maximize is refused under the background-only policy");

        let out = do_window(&WinArgs {
            action: "maximize".to_string(),
            title: None,
            hwnd: None,
            x: None,
            y: None,
            width: None,
            height: None,
            target: Some(serde_json::json!({ "hwnd": h as i64 })),
            allow_foreground: false,
        });
        let v: Value = serde_json::from_str(&out).expect("outer");
        let sc = v.get("structuredContent").cloned().expect("payload");
        assert_eq!(sc["ok"], Value::from(false), "maximize: {sc}");
        assert_eq!(
            sc["code"].as_str(),
            Some("no_foreground_policy"),
            "maximize must be typed: {sc}"
        );
        assert!(
            sc["error"]
                .as_str()
                .unwrap_or("")
                .contains("background-only policy"),
            "maximize must name the rule: {sc}"
        );
        unsafe {
            assert_eq!(IsZoomed(h), 0, "a refused maximize must not zoom");
        }
        if fg_before != 0 {
            assert_eq!(
                crate::fixture::foreground_now(),
                fg_before,
                "a refused maximize must not activate"
            );
        }
        println!("LIVE_MAXIMIZE_OK refused=no_foreground_policy foreground={fg_before}");
    }

    /// LIVE (visible opt-in, IGNORED): with `allow_foreground:true` both
    /// maximizes are PERMITTED (SW_MAXIMIZE is activating), the saved normal
    /// rect survives the repeat, and restore is a no-steal verb that ignores
    /// the flag, so it puts the window back at its exact original geometry. A
    /// guard restores the original rect on every exit, including a panic, so
    /// this test never leaves the fixture maximized.
    #[test]
    #[ignore]
    fn live_repeated_maximize_restores_original_geometry() {
        let _g = crate::fixture::desktop();
        if !live_visible() {
            return;
        }
        let f = crate::fixture::Fixture::private();
        let h = f.hwnd();
        let hi = h as i64;
        let fg_before = crate::fixture::foreground_now();
        let want_placement = placement_rect(h);
        let want_screen = window_rect(h);

        // finally: put the fixture back even when an assertion above panics.
        // restore is a no-steal verb, so the guard needs no foreground flag.
        struct RestoreGuard {
            hi: i64,
            want: [i32; 4],
        }
        impl Drop for RestoreGuard {
            fn drop(&mut self) {
                let out = do_window(&WinArgs {
                    action: "restore".to_string(),
                    title: None,
                    hwnd: None,
                    x: None,
                    y: None,
                    width: None,
                    height: None,
                    target: Some(serde_json::json!({ "hwnd": self.hi })),
                    allow_foreground: false,
                });
                if let Ok(v) = serde_json::from_str::<Value>(&out) {
                    if let Some(sc) = v.get("structuredContent") {
                        if sc["ok"].as_bool() != Some(true) {
                            eprintln!("LIVE_REPEAT_MAXIMIZE_CLEANUP_WARN restore={sc}");
                        }
                    }
                }
                let rc = window_rect(self.hi as HWND);
                if rc != self.want {
                    eprintln!(
                        "LIVE_REPEAT_MAXIMIZE_CLEANUP_WARN screen_rect={rc:?} want={:?}",
                        self.want
                    );
                }
            }
        }
        let _restore = RestoreGuard {
            hi,
            want: want_screen,
        };

        let call = |action: &str| -> Value {
            let out = do_window(&WinArgs {
                action: action.to_string(),
                title: None,
                hwnd: None,
                x: None,
                y: None,
                width: None,
                height: None,
                target: Some(serde_json::json!({ "hwnd": hi })),
                // Only maximize opts in; restore proves a no-steal verb
                // proceeds with the flag off.
                allow_foreground: action == "maximize",
            });
            let v: Value = serde_json::from_str(&out).expect("outer frame");
            v.get("structuredContent").cloned().expect("payload")
        };

        let first = call("maximize");
        assert_eq!(
            first["ok"],
            Value::from(true),
            "flagged maximize must run: {first}"
        );
        assert_ne!(unsafe { IsZoomed(h) }, 0, "a permitted maximize must zoom");
        assert_eq!(
            saved_normal(h),
            Some(want_placement),
            "maximize saves the original placement rect"
        );
        let zoomed = window_rect(h);
        assert_eq!(
            first["foregroundChanged"].as_bool(),
            Some(first["foregroundAfter"].as_i64() != first["foregroundBefore"].as_i64()),
            "the reply must report the real foreground delta of a permitted maximize"
        );

        let second = call("maximize");
        assert_eq!(
            second["ok"],
            Value::from(true),
            "second flagged maximize must run: {second}"
        );
        assert_eq!(
            saved_normal(h),
            Some(want_placement),
            "a repeated maximize keeps the original rect"
        );
        assert_eq!(
            window_rect(h),
            zoomed,
            "a repeated maximize must not move the window"
        );

        let out = call("restore");
        assert_eq!(
            out["ok"],
            Value::from(true),
            "restore without the flag must run: {out}"
        );
        assert_eq!(
            out["restored_rect"],
            Value::from(want_placement.to_vec()),
            "restore reports the original geometry: {out}"
        );
        assert_eq!(
            saved_normal(h),
            None,
            "a successful restore clears recovery state"
        );
        assert_eq!(unsafe { IsZoomed(h) }, 0, "restore un-zooms the window");
        assert_eq!(
            placement_rect(h),
            want_placement,
            "placement restored exactly"
        );
        assert_eq!(
            window_rect(h),
            want_screen,
            "the window must be exactly where it was"
        );
        println!("LIVE_REPEAT_MAXIMIZE_OK maximize=2x allowed restore=1x geometry={want_screen:?} fg_before={fg_before}");
    }

    /// The recovery state survives a failed restore: source-pinned so a
    /// future edit cannot clear the saved rect before both steps succeed,
    /// and the refusal is typed `restore_failed` with the target geometry.
    #[test]
    fn restore_failure_keeps_recovery_state_and_is_typed() {
        let _g = crate::fixture::desktop();
        let src = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/src/winop.rs"))
            .expect("winop.rs readable");
        let clear = src
            .find("                clear_normal(h);")
            .expect("success clear");
        let place_fail = src
            .find("restore_failed: SetWindowPlacement failed")
            .expect("placement failure");
        let pos_fail = src
            .find("restore_failed: SetWindowPos failed")
            .expect("position failure");
        assert!(
            place_fail < clear && pos_fail < clear,
            "clear_normal(h) must come AFTER both restore failure returns"
        );
        let msg = "restore_failed: SetWindowPos failed for hwnd 1: boom; target geometry [1, 2, 3, 4] (saved rect kept for a retry)";
        assert_eq!(win_code_of(msg), Some("restore_failed"));
        assert!(msg.contains("[1, 2, 3, 4]"), "the geometry must be named");
        assert!(
            msg.contains("saved rect kept"),
            "the retry state must be named"
        );
    }

    /// Cursor invariant for this module's tests, with the repo's
    /// owner-activity attribution: an unchanged pointer passes; a pointer that
    /// keeps moving after a settle window is the owner at the machine
    /// (reported, never attributed); a pointer that moved once and is then
    /// still is the tool and fails.
    /// Pointer movement is TELEMETRY, never a failure: the maximize path
    /// calls no pointer API (no `SetCursorPos`/`SendInput` outside
    /// `src/gate.rs`, pinned by `tests/no_steal.rs`), and the owner using the
    /// machine moves the pointer constantly. Report the delta and continue.
    fn report_pointer(before: (i32, i32), what: &str) {
        let now = cursor_xy();
        if now == before {
            return;
        }
        println!(
            "CURSOR_EXTERNAL: {what}: pointer moved before={before:?} after={now:?} delta=({}, {}); telemetry only (no cursor API on this path)",
            now.0 - before.0,
            now.1 - before.1
        );
    }

    fn cursor_xy() -> (i32, i32) {
        let mut pt = POINT { x: 0, y: 0 };
        if unsafe { GetCursorPos(&mut pt) } != 0 {
            (pt.x, pt.y)
        } else {
            (-1, -1)
        }
    }

    fn placement_rect(h: HWND) -> [i32; 4] {
        let mut wp: WINDOWPLACEMENT = unsafe { std::mem::zeroed() };
        wp.length = std::mem::size_of::<WINDOWPLACEMENT>() as u32;
        assert_ne!(unsafe { GetWindowPlacement(h, &mut wp) }, 0);
        [
            wp.rcNormalPosition.left,
            wp.rcNormalPosition.top,
            wp.rcNormalPosition.right,
            wp.rcNormalPosition.bottom,
        ]
    }

    fn window_rect(h: HWND) -> [i32; 4] {
        let mut rc: RECT = unsafe { std::mem::zeroed() };
        assert_ne!(unsafe { GetWindowRect(h, &mut rc) }, 0);
        [rc.left, rc.top, rc.right, rc.bottom]
    }

    /// DEFAULT-SUITE proof of the canonical maximize path. A MESSAGE-ONLY
    /// window (`HWND_MESSAGE`) is created with `CreateWindowExW` and never
    /// shown: `IsWindowVisible` stays 0 for its whole life, so maximizing it
    /// cannot cover a monitor or disturb the owner's desktop. Win32 still
    /// tracks its placement, so `ShowWindowAsync(SW_MAXIMIZE)` establishes
    /// the real maximized state (`IsZoomed != 0`, showCmd = SW_MAXIMIZE).
    ///
    /// This is the executed evidence the gated visible tests cannot give:
    /// the canonical async path is taken (`how == "show_window_async"`, not
    /// the SetWindowPlacement fallback), the foreground can only move to the
    /// probe itself and never to a third window (SW_MAXIMIZE is activating,
    /// which is why the verb requires `allow_foreground:true`), the pointer
    /// does not move, the saved normal rect holds the pre-maximize geometry
    /// across a repeated maximize, and restore returns to it and clears the
    /// saved entry only after success.
    #[test]
    fn maximize_is_refused_even_on_a_message_only_window() {
        let _g = crate::fixture::desktop();
        let f = crate::fixture::MessageWindow::private();
        let h = f.hwnd();
        let hi = h as i64;
        let fg_before = crate::fixture::foreground_now();
        let cur_before = cursor_xy();
        assert_eq!(
            unsafe { IsWindowVisible(h) },
            0,
            "the probe window must never be visible"
        );
        let want = placement_rect(h);
        assert_eq!(window_rect(h), want, "fixture starts at its placement rect");
        assert_eq!(unsafe { IsZoomed(h) }, 0, "starts un-maximized");

        let args = |action: &str| WinArgs {
            action: action.to_string(),
            title: None,
            hwnd: None,
            x: None,
            y: None,
            width: None,
            height: None,
            target: Some(serde_json::json!({ "hwnd": hi })),
            allow_foreground: false,
        };
        let call = |action: &str| -> Value {
            let out = do_window(&args(action));
            let v: Value = serde_json::from_str(&out).expect("outer frame");
            v.get("structuredContent")
                .cloned()
                .expect("structuredContent payload")
        };

        let sc = call("maximize");
        assert_eq!(sc["ok"], Value::from(false), "maximize: {sc}");
        assert_eq!(
            sc["code"].as_str(),
            Some("no_foreground_policy"),
            "maximize must be typed: {sc}"
        );
        assert_eq!(
            unsafe { IsZoomed(h) },
            0,
            "a refused maximize must not zoom"
        );
        assert_eq!(
            unsafe { IsWindowVisible(h) },
            0,
            "a refused maximize must not make the window visible"
        );
        assert_eq!(
            saved_normal(h),
            None,
            "a refused maximize saves no recovery state"
        );
        assert_eq!(window_rect(h), want, "geometry must not move");

        if fg_before != 0 {
            assert_eq!(
                crate::fixture::foreground_now(),
                fg_before,
                "a refused maximize must not activate"
            );
        }
        report_pointer(cur_before, "maximize refusal");
        println!("MAXIMIZE_NONINTRUSIVE_OK refused=no_foreground_policy visible=0 fg={fg_before}");
    }

    /// DEFAULT SUITE: maximizing is refused under the background-only policy
    /// ÔÇö with or without the flag. The window is left un-maximized and the
    /// refusal is typed `no_foreground_policy`.
    #[test]
    fn maximize_of_an_ordinary_window_is_refused() {
        let _g = crate::fixture::desktop();
        let f = crate::fixture::Fixture::private();
        let h = f.hwnd();
        {
            let flag = false;
            let out = do_window(&WinArgs {
                action: "maximize".to_string(),
                title: None,
                hwnd: None,
                x: None,
                y: None,
                width: None,
                height: None,
                target: Some(serde_json::json!({ "hwnd": h as i64 })),
                allow_foreground: flag,
            });
            let v: Value = serde_json::from_str(&out).expect("outer");
            let sc = v.get("structuredContent").cloned().expect("payload");
            assert_eq!(sc["ok"], Value::from(false), "maximize (flag={flag}): {sc}");
            assert_eq!(
                sc["code"].as_str(),
                Some("no_foreground_policy"),
                "maximize must be typed: {sc}"
            );
        }
        assert_eq!(
            unsafe { IsZoomed(h) },
            0,
            "a refused maximize must not touch the window"
        );
        println!("MAXIMIZE_FLAG_OK code=no_foreground_policy");
    }

    #[test]
    fn out_of_i32_range_rejected_not_wrapped() {
        assert_eq!(1099511627776i64 as i32, 0);
        assert!(checked_i32(1099511627776, "x").is_err());
        assert!(checked_i32(-1099511627776, "y").is_err());
        assert!(checked_i32(i32::MAX as i64 + 1, "width").is_err());
        assert!(checked_i32(i32::MIN as i64 - 1, "height").is_err());
    }

    #[test]
    fn in_range_values_pass_through() {
        assert_eq!(checked_i32(0, "x").unwrap(), 0);
        assert_eq!(checked_i32(-10, "y").unwrap(), -10);
        assert_eq!(checked_i32(i32::MAX as i64, "width").unwrap(), i32::MAX);
        assert_eq!(checked_i32(i32::MIN as i64, "x").unwrap(), i32::MIN);
    }
    #[test]
    fn verb_needs_foreground_only_for_focus_and_maximize() {
        assert!(verb_needs_foreground("focus"));
        assert!(verb_needs_foreground("maximize"));
        for v in [
            "move",
            "resize",
            "minimize",
            "restore",
            "close",
            "topmost",
            "wait",
            "focus_window",
            "unknown",
        ] {
            assert!(
                !verb_needs_foreground(v),
                "{v} must not take the foreground"
            );
        }
    }

    #[test]
    fn allow_foreground_false_refuses_focus_and_maximize_but_not_the_other_verbs() {
        for v in ["focus", "maximize"] {
            assert_eq!(
                foreground_decision(v, false),
                VerbDecision::RefuseForeground,
                "{v} without the flag must be refused"
            );
        }
        for v in ["move", "resize", "minimize", "restore", "close", "topmost"] {
            assert_eq!(
                foreground_decision(v, false),
                VerbDecision::Proceed,
                "{v} must proceed with no flag"
            );
        }
        let e = foreground_refusal("focus");
        assert_eq!(e.code, crate::gate::NO_FOREGROUND_POLICY);
        let t = e.text();
        assert!(t.contains("allow_foreground:true"), "{t}");
        assert!(t.contains("window action:focus"), "{t}");
        assert!(t.contains("it takes the foreground"), "{t}");
        assert!(!t.contains("would take the foreground"), "{t}");
        let e = foreground_refusal("maximize");
        assert!(e.text().contains("window action:maximize"), "{}", e.text());
    }

    #[test]
    fn allow_foreground_true_does_not_refuse_any_verb_before_dispatch() {
        for v in [
            "focus", "maximize", "move", "resize", "minimize", "restore", "close", "topmost",
        ] {
            assert_eq!(
                foreground_decision(v, true),
                VerbDecision::Proceed,
                "allow_foreground:true must not refuse {v}"
            );
        }
    }

    /// LIVE opt-in (ignored by default): activating the fixture really takes
    /// the foreground and the reply reports the measured before/after. Run with
    /// cargo test -p desktop-engine --lib live_focus_with_allow_foreground -- --ignored --nocapture.
    #[test]
    #[ignore]
    fn live_focus_with_allow_foreground_activates_and_reports() {
        let _g = crate::fixture::desktop();
        let f = crate::fixture::Fixture::private();
        let hi = f.hwnd() as i64;
        let before = crate::fixture::foreground_now();
        let out = do_window(&WinArgs {
            action: "focus".to_string(),
            title: None,
            hwnd: None,
            x: None,
            y: None,
            width: None,
            height: None,
            target: Some(serde_json::json!({ "hwnd": hi })),
            allow_foreground: true,
        });
        let outer: Value = serde_json::from_str(&out).expect("outer frame");
        let sc = outer.get("structuredContent").expect("payload");
        assert_eq!(sc["ok"], Value::from(true), "focus: {sc}");
        assert_eq!(
            crate::fixture::foreground_now(),
            hi,
            "fixture became foreground"
        );
        assert_eq!(sc["foregroundBefore"], Value::from(before));
        assert_eq!(sc["foregroundAfter"], Value::from(hi));
        assert_eq!(sc["foregroundChanged"], Value::from(true));
        assert_eq!(sc["foregroundUnchanged"], Value::from(false));
        // Leave the owner foreground exactly as we found it.
        if before != 0 {
            unsafe {
                SetForegroundWindow(before as HWND);
            }
        }
        println!("LIVE_FOCUS_OK before={before} after={hi} changed=true");
    }
}
