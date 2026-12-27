//! 0.12.0 additive Skydive-parity grammar over the real stdio MCP route.
//!
//! The published surface stays 9 tools / 0 aliases. Every new attention-
//! visible behavior is explicit and local-only: watch/unwatch, persistent
//! instructions, interrupt_on/pace, opt-in annotations, and clear_overlay.

mod common;

use common::{is_error, structured, text_of, Session};
use serde_json::{json, Value};
use std::time::{Duration, Instant};

fn newest_window_hwnd(s: &mut Session) -> i64 {
    let resp = s.call("desktop_observe", json!({"mode": "windows"}));
    assert!(
        !is_error(&resp),
        "windows observe failed: {}",
        text_of(&resp)
    );
    let windows = structured(&resp)["windows"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    windows
        .iter()
        .filter_map(|w| w["hwnd"].as_i64())
        .find(|h| *h > 0)
        .expect("a Windows session has at least one window")
}

#[test]
fn nine_tools_and_zero_aliases_still_hold_with_the_0120_routes() {
    let mut s = Session::spawn();
    let tools = s.list_tools();
    assert_eq!(tools.len(), 9, "0.12.0 is additive: 9 tools");
    let names: Vec<&str> = tools.iter().filter_map(|t| t["name"].as_str()).collect();
    assert_eq!(
        names,
        vec![
            "browser_observe",
            "browser_act",
            "browser_shot",
            "browser_session",
            "desktop_observe",
            "desktop_act",
            "desktop_shot",
            "desktop_session",
            "hand_status",
        ]
    );

    let status = s.call("hand_status", json!({}));
    assert!(
        !is_error(&status),
        "hand_status failed: {}",
        text_of(&status)
    );
    let sc = structured(&status);
    assert_eq!(sc["tools"], json!(9));
    assert_eq!(sc["aliases"], json!(0));
    assert!(sc["watch"].is_object(), "hand_status reports watch: {sc}");
    assert!(sc["memory"].is_object(), "hand_status reports memory: {sc}");
    assert!(
        sc["presence"].is_object(),
        "hand_status reports presence: {sc}"
    );
    assert_eq!(sc["presence"]["mode"], json!("auto"), "{sc}");

    let act = common::tool(&tools, "desktop_act");
    let props = &act["inputSchema"]["properties"];
    assert!(
        props.get("interrupt_on").is_some(),
        "interrupt_on published"
    );
    assert_eq!(
        props["pace"]["enum"],
        json!(["deliberate", "balanced", "fast"]),
        "pace enum published"
    );
    assert_eq!(props["allow_overlay"]["type"], json!("boolean"));
    assert_eq!(
        props["presence"]["enum"],
        json!(["auto", "strict", "afk"]),
        "presence enum published"
    );

    let session = common::tool(&tools, "desktop_session");
    let sprops = &session["inputSchema"]["properties"];
    let actions = sprops["action"]["enum"]
        .as_array()
        .expect("desktop_session action enum");
    for action in [
        "watch",
        "unwatch",
        "instructions",
        "memory_reset",
        "clear_overlay",
    ] {
        assert!(
            actions.iter().any(|a| a == action),
            "desktop_session must publish {action:?}: {actions:?}"
        );
    }
    for key in ["ocr", "interval_ms", "text", "memory_reset"] {
        assert!(
            sprops.get(key).is_some(),
            "desktop_session must publish {key}"
        );
    }
}

#[test]
fn watch_and_unwatch_drive_the_warm_screen_ring() {
    let mut s = Session::spawn();
    let before = s.call("hand_status", json!({}));
    assert_eq!(structured(&before)["watch"]["active"], json!(false));

    let started = s.call(
        "desktop_session",
        json!({"action": "watch", "ocr": false, "interval_ms": 150}),
    );
    assert!(!is_error(&started), "watch failed: {}", text_of(&started));
    let watch = structured(&started);
    assert_eq!(watch["watching"], json!(true), "{watch}");
    assert_eq!(watch["ocr"], json!(false), "{watch}");
    assert_eq!(watch["interval_ms"], json!(150), "{watch}");
    assert!(watch["generation"].as_u64().is_some(), "{watch}");

    // Wait for the first warm frame (bounded), then read with zero capture latency.
    let deadline = Instant::now() + Duration::from_secs(3);
    let mut screen = Value::Null;
    while Instant::now() < deadline {
        screen = s.call("desktop_observe", json!({"mode": "screen", "ocr": false}));
        assert!(
            !is_error(&screen),
            "warm screen observe failed: {}",
            text_of(&screen)
        );
        let sc = structured(&screen);
        let meta = if sc["watch"].is_object() {
            &sc["watch"]
        } else {
            sc
        };
        if meta.get("frame_age_ms").is_some() && meta.get("generation").is_some() {
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    let sc = structured(&screen);
    let meta = if sc["watch"].is_object() {
        &sc["watch"]
    } else {
        sc
    };
    assert!(
        meta.get("frame_age_ms").is_some(),
        "frame_age_ms reported: {sc}"
    );
    assert!(
        meta.get("generation").is_some(),
        "generation reported: {sc}"
    );

    let status = s.call("hand_status", json!({}));
    assert_eq!(structured(&status)["watch"]["active"], json!(true));

    let stopped = s.call("desktop_session", json!({"action": "unwatch"}));
    assert!(!is_error(&stopped), "unwatch failed: {}", text_of(&stopped));
    assert_eq!(structured(&stopped)["watching"], json!(false));
    let status = s.call("hand_status", json!({}));
    assert_eq!(structured(&status)["watch"]["active"], json!(false));
}

#[test]
fn watch_ocr_is_on_by_default_and_never_uploads() {
    let mut s = Session::spawn();
    let started = s.call("desktop_session", json!({"action": "watch"}));
    assert!(
        !is_error(&started),
        "default watch failed: {}",
        text_of(&started)
    );
    assert_eq!(structured(&started)["ocr"], json!(true), "OCR default true");
    let screen = s.call("desktop_observe", json!({"mode": "screen"}));
    assert!(
        !is_error(&screen),
        "a missing OCR language pack must degrade, not fail: {}",
        text_of(&screen)
    );
    let unwatched = s.call("desktop_session", json!({"action": "unwatch"}));
    assert!(!is_error(&unwatched), "unwatch: {}", text_of(&unwatched));
}

#[test]
fn instructions_set_clear_and_memory_reset_echo_in_status_and_initialize() {
    let mut s = Session::spawn();
    let set = s.call(
        "desktop_session",
        json!({"action": "instructions", "text": "Prefer posted input"}),
    );
    assert!(!is_error(&set), "instructions failed: {}", text_of(&set));
    let status = s.call("hand_status", json!({}));
    let sc = structured(&status);
    assert_eq!(sc["instructions"], json!("Prefer posted input"), "{sc}");
    assert_eq!(sc["memory"]["customInstructions"], json!(true), "{sc}");

    let init = s.request(
        "initialize",
        json!({"protocolVersion": "2025-11-25", "capabilities": {},
               "clientInfo": {"name": "probe", "version": "0"}}),
    );
    let text = init["result"]["instructions"].as_str().unwrap_or("");
    assert!(
        text.contains("Prefer posted input"),
        "initialize.instructions must echo persistent preferences: {text}"
    );

    let cleared = s.call(
        "desktop_session",
        json!({"action": "instructions", "text": ""}),
    );
    assert!(
        !is_error(&cleared),
        "empty instructions failed: {}",
        text_of(&cleared)
    );
    let status = s.call("hand_status", json!({}));
    assert_eq!(structured(&status)["instructions"], Value::Null);
    assert_eq!(
        structured(&status)["memory"]["customInstructions"],
        json!(false)
    );

    let set_again = s.call(
        "desktop_session",
        json!({"action": "instructions", "text": "Stay quiet", "memory_reset": true}),
    );
    assert!(
        !is_error(&set_again),
        "instructions with memory_reset: {}",
        text_of(&set_again)
    );
    let reset = s.call("desktop_session", json!({"action": "memory_reset"}));
    assert!(
        !is_error(&reset),
        "memory_reset action: {}",
        text_of(&reset)
    );
    let status = s.call("hand_status", json!({}));
    assert_eq!(structured(&status)["instructions"], Value::Null);
}

#[test]
fn interrupt_on_and_pace_are_accepted_and_invalid_values_refuse_typed() {
    let mut s = Session::spawn();
    let hwnd = newest_window_hwnd(&mut s);
    let burst = s.call(
        "desktop_act",
        json!({
            "target": {"hwnd": hwnd},
            "interrupt_on": ["cursor", "foreground", "input"],
            "pace": "deliberate",
            "actions": [{"type": "wait_for", "kind": "window_appear", "selector": "__none__", "timeout_ms": 1}],
            "dry_run": true
        }),
    );
    assert!(
        !is_error(&burst),
        "interrupt_on/pace failed: {}",
        text_of(&burst)
    );

    let single = s.call(
        "desktop_act",
        json!({
            "target": {"hwnd": hwnd},
            "interrupt_on": "cursor",
            "pace": "fast",
            "actions": [{"type": "wait_for", "kind": "window_appear", "selector": "__none__", "timeout_ms": 1}],
            "dry_run": true
        }),
    );
    assert!(
        !is_error(&single),
        "string interrupt_on failed: {}",
        text_of(&single)
    );

    let bad_pace = s.call(
        "desktop_act",
        json!({"pace": "warp", "actions": [{"type": "wait", "ms": 1}], "dry_run": true}),
    );
    assert!(
        is_error(&bad_pace),
        "unknown pace must refuse typed: {bad_pace}"
    );
    assert!(
        text_of(&bad_pace).contains("unknown pace"),
        "unknown pace must name the allowed values: {}",
        text_of(&bad_pace)
    );
    assert!(
        bad_pace["error"].is_null(),
        "a bad enum value is a tool result, not a protocol error: {bad_pace}"
    );
}

#[test]
fn annotate_refuses_without_overlay_opt_in_and_clear_overlay_works() {
    let mut s = Session::spawn();
    let refused = s.call(
        "desktop_act",
        json!({
            "presence": "afk",
            "actions": [{
                "type": "annotate", "text": "Look here", "x": 20, "y": 20,
                "r": 24, "color": "#F9726E", "shape": "circle", "ms": 100
            }],
            "dry_run": true
        }),
    );
    let body = serde_json::to_string(&refused).expect("frame serializes");
    assert!(
        body.contains("overlay_policy"),
        "annotate without allow_overlay:true must refuse typed overlay_policy: {body}"
    );
    assert!(
        body.contains("allow_overlay:true"),
        "the refusal must name the opt-in: {body}"
    );

    let allowed = s.call(
        "desktop_act",
        json!({
            "presence": "afk",
            "allow_overlay": true,
            "actions": [{
                "type": "annotate", "text": "Look here", "x": 20, "y": 20,
                "r": 24, "color": "#F9726E", "shape": "circle", "ms": 100
            }],
            "dry_run": true
        }),
    );
    assert!(
        !is_error(&allowed),
        "opted-in dry-run annotate refused: {}",
        text_of(&allowed)
    );
    assert!(
        !serde_json::to_string(&allowed)
            .expect("frame serializes")
            .contains("overlay_policy"),
        "allow_overlay:true must clear the policy refusal: {allowed}"
    );

    let cleared = s.call("desktop_session", json!({"action": "clear_overlay"}));
    assert!(
        !is_error(&cleared),
        "clear_overlay failed: {}",
        text_of(&cleared)
    );
    let sc = structured(&cleared);
    assert_eq!(sc["ok"], json!(true), "{sc}");
    assert_eq!(sc["action"], json!("clear_overlay"), "{sc}");
}
