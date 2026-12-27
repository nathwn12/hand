//! Persistent focused-window pin.
//!
//! A pin stores a full `TargetLock` so later engine calls can revalidate
//! process identity before using the window. Alt-tab, background/foreground
//! changes and title edits are harmless: capture and posted delivery are
//! already background-safe, and `revalidate` catches hwnd recycling and pid
//! reuse. Nothing here ever activates, raises, or focuses a window.

use crate::target::{TargetLock, TargetSpec};
use serde_json::{json, Map, Value};
use std::sync::{LazyLock, Mutex};

const SURVIVES: &str = "alt-tab, background, foreground, title change";
const PIN_GONE_CODE: &str = "focus_pin_gone";
const NEXT_PIN: &str = "desktop_session action:\"pin\" with a fresh target";

static PIN: LazyLock<Mutex<Option<TargetLock>>> = LazyLock::new(|| Mutex::new(None));

fn guard() -> std::sync::MutexGuard<'static, Option<TargetLock>> {
    PIN.lock().unwrap_or_else(|p| p.into_inner())
}

fn lock_json(lock: &TargetLock) -> Value {
    let mut m = Map::new();
    m.insert("hwnd".to_string(), Value::from(lock.hwnd));
    m.insert("pid".to_string(), Value::from(lock.pid as i64));
    m.insert("exe".to_string(), Value::from(lock.exe.clone()));
    let title = unsafe { crate::win_text(lock.hwnd as windows_sys::Win32::Foundation::HWND) };
    if !title.is_empty() {
        m.insert("title".to_string(), Value::from(title));
    }
    Value::Object(m)
}

/// Resolve and store a pin. Returns the compact pin receipt.
pub fn pin(spec: &Value) -> Result<Value, String> {
    let parsed = TargetSpec::parse(spec).map_err(|e| e.text())?;
    let resolved = crate::target::lock(&parsed).map_err(|e| e.text())?;
    let mut out = lock_json(&resolved);
    let m = out.as_object_mut().expect("object");
    m.insert("ok".to_string(), Value::from(true));
    m.insert("action".to_string(), Value::from("pin"));
    m.insert("pinned".to_string(), Value::from(true));
    m.insert("survives".to_string(), Value::from(SURVIVES));
    *guard() = Some(resolved);
    Ok(out)
}

/// Clear the pin. Safe when no pin is present.
pub fn unpin() -> Value {
    *guard() = None;
    json!({"ok": true, "action": "unpin", "pinned": false})
}

/// Compact attribution for an active pin: `{hwnd,pid,pinned}`.
/// Returns `None` when no pin is active, so callers can leave their
/// responses byte-identical. Never calls any focus/activation API.
pub fn attribution_value() -> Option<Value> {
    let g = guard();
    g.as_ref().map(|lock| {
        json!({
            "hwnd": lock.hwnd,
            "pid": lock.pid as i64,
            "pinned": true,
        })
    })
}

/// Current pin status (never calls any focus/activation API).
pub fn status_value() -> Value {
    let g = guard();
    match g.as_ref() {
        None => json!({"ok": true, "action": "status", "pinned": false}),
        Some(lock) => {
            let mut out = lock_json(lock);
            let m = out.as_object_mut().expect("object");
            m.insert("ok".to_string(), Value::from(true));
            m.insert("action".to_string(), Value::from("status"));
            m.insert("pinned".to_string(), Value::from(true));
            m.insert("survives".to_string(), Value::from(SURVIVES));
            out
        }
    }
}

fn gone_payload(reason: &str) -> Value {
    json!({
        "ok": false,
        "code": PIN_GONE_CODE,
        "error": format!("focus pin no longer valid: {reason}"),
        "cleared": true,
        "next_action": NEXT_PIN,
    })
}

/// Called centrally in `serve.rs::tools_call` before dispatch for
/// target-accepting engine tools. If a pin exists and the call carries no
/// explicit target selector, revalidate the lock and inject `target`.
/// On revalidation failure the pin is auto-cleared and a typed
/// `focus_pin_gone` JSON error is returned (see `gone_payload`).
pub fn apply(args: &mut Map<String, Value>) -> Result<(), String> {
    let lock = match guard().clone() {
        Some(l) => l,
        None => return Ok(()),
    };
    let explicit = ["target", "window", "title", "hwnd"]
        .iter()
        .any(|k| args.get(*k).is_some_and(|v| !v.is_null()));
    if explicit {
        return Ok(());
    }
    if let Err(e) = lock.revalidate() {
        *guard() = None;
        return Err(crate::py_dumps_compact(&gone_payload(&e.text())));
    }
    // diff takes base/next operands, not target; revalidate only, do not inject.
    if args.contains_key("base") || args.contains_key("next") {
        return Ok(());
    }
    args.insert("target".to_string(), json!({"hwnd": lock.hwnd}));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn status_and_unpin_when_no_pin() {
        let _ = unpin();
        let s = status_value();
        assert_eq!(s["ok"], json!(true));
        assert_eq!(s["action"], json!("status"));
        assert_eq!(s["pinned"], json!(false));
        assert!(s.get("hwnd").is_none());
        let u = unpin();
        assert_eq!(u["ok"], json!(true));
        assert_eq!(u["action"], json!("unpin"));
        assert_eq!(u["pinned"], json!(false));
        assert_eq!(status_value()["pinned"], json!(false));
    }

    #[test]
    fn apply_is_a_noop_without_a_pin() {
        let _ = unpin();
        let mut args = Map::new();
        apply(&mut args).expect("no pin means no injection");
        assert!(args.is_empty());
    }

    #[test]
    fn pin_status_apply_and_unpin_through_the_engine_dispatch() {
        let _g = crate::fixture::desktop();
        let fixture = crate::fixture::Fixture::private();
        let hwnd = fixture.hwnd() as i64;
        let call = |tool: &str, args: Value| -> Value {
            let frame =
                crate::serve::hand_call(json!(1), "1", json!({"name": tool, "arguments": args}))
                    .expect("tool reply");
            frame["result"]["structuredContent"].clone()
        };
        let pinned = call("focus", json!({"action": "pin", "hwnd": hwnd}));
        assert_eq!(pinned["ok"], json!(true), "{pinned}");
        assert_eq!(pinned["hwnd"], json!(hwnd), "{pinned}");
        assert_eq!(pinned["pinned"], json!(true), "{pinned}");
        assert_eq!(
            pinned["survives"],
            json!("alt-tab, background, foreground, title change")
        );
        assert_eq!(
            call("focus", json!({"action": "status"}))["pinned"],
            json!(true)
        );
        let mut args = Map::new();
        apply(&mut args).expect("pinned window must revalidate");
        assert_eq!(args["target"], json!({"hwnd": hwnd}));
        let unpinned = call("focus", json!({"action": "unpin"}));
        assert_eq!(unpinned["pinned"], json!(false), "{unpinned}");
        assert_eq!(
            call("focus", json!({"action": "status"}))["pinned"],
            json!(false)
        );
    }
}
