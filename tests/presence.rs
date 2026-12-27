//! 0.13.0 presence-aware zero-steal over the real stdio MCP route.
//!
//! Presence is read-only owner detection; it never injects input. When the
//! owner is present (or presence:"strict" forces that state), the cursor,
//! foreground and overlay consent gates are neutralized, annotate refuses
//! typed owner_present with next_action, and normal posted/UIA/OCR/verify work
//! continues with an input interrupt guard.

mod common;

use common::{is_error, structured, text_of, Session};
use serde_json::{json, Value};
use std::time::{Duration, Instant};

const PRESENCE_FIELDS: [&str; 8] = [
    "state",
    "idle_ms",
    "threshold_ms",
    "last_signal",
    "foreground_hwnd",
    "typing",
    "owner_present",
    "mode",
];

fn assert_presence(p: &Value) {
    assert!(p.is_object(), "presence must be an object: {p}");
    for key in PRESENCE_FIELDS {
        assert!(p.get(key).is_some(), "presence is missing {key}: {p}");
    }
    let state = p["state"].as_str().unwrap_or("");
    assert!(
        state == "active" || state == "afk",
        "presence.state must be active|afk: {p}"
    );
    assert!(p["idle_ms"].as_u64().is_some(), "presence.idle_ms: {p}");
    assert!(
        p["threshold_ms"].as_u64().is_some(),
        "presence.threshold_ms: {p}"
    );
    assert!(
        p["last_signal"].is_string() || p["last_signal"].is_null(),
        "presence.last_signal: {p}"
    );
    assert!(
        p["foreground_hwnd"].is_number() || p["foreground_hwnd"].is_null(),
        "presence.foreground_hwnd: {p}"
    );
    assert!(p["typing"].is_boolean(), "presence.typing: {p}");
    assert!(
        p["owner_present"].is_boolean(),
        "presence.owner_present: {p}"
    );
    let mode = p["mode"].as_str().unwrap_or("");
    assert!(
        matches!(mode, "auto" | "strict" | "afk"),
        "presence.mode must be auto|strict|afk: {p}"
    );
}

fn newest_window_hwnd(s: &mut Session) -> i64 {
    let resp = s.call("desktop_observe", json!({"mode": "windows"}));
    assert!(
        !is_error(&resp),
        "windows observe failed: {}",
        text_of(&resp)
    );
    structured(&resp)["windows"]
        .as_array()
        .cloned()
        .unwrap_or_default()
        .iter()
        .filter_map(|w| w["hwnd"].as_i64())
        .find(|h| *h > 0)
        .expect("a Windows session has at least one window")
}

#[test]
fn hand_status_publishes_presence_with_auto_default() {
    let mut s = Session::spawn();
    let status = s.call("hand_status", json!({}));
    assert!(
        !is_error(&status),
        "hand_status failed: {}",
        text_of(&status)
    );
    let sc = structured(&status);
    assert_eq!(sc["tools"], json!(9), "{sc}");
    assert_eq!(sc["aliases"], json!(0), "{sc}");
    assert_presence(&sc["presence"]);
    assert_eq!(sc["presence"]["mode"], json!("auto"), "{sc}");
    assert_eq!(sc["presence"]["threshold_ms"], json!(15000), "{sc}");
}

#[test]
fn desktop_act_accepts_presence_modes_and_refuses_invalid_enum_typed() {
    let mut s = Session::spawn();
    let tools = s.list_tools();
    let props = &common::tool(&tools, "desktop_act")["inputSchema"]["properties"];
    assert_eq!(
        props["presence"]["enum"],
        json!(["auto", "strict", "afk"]),
        "desktop_act must publish the presence enum"
    );

    for mode in ["auto", "strict", "afk"] {
        let resp = s.call(
            "desktop_act",
            json!({
                "presence": mode,
                "actions": [{"type": "wait", "ms": 1}],
                "dry_run": true
            }),
        );
        assert!(
            !is_error(&resp),
            "presence={mode} failed: {}",
            text_of(&resp)
        );
        assert!(resp["error"].is_null(), "presence={mode}: {resp}");
        let sc = structured(&resp);
        assert_presence(&sc["presence"]);
        assert_eq!(sc["presence"]["mode"], json!(mode), "{sc}");
    }

    let bad = s.call(
        "desktop_act",
        json!({
            "presence": "bogus",
            "actions": [{"type": "wait", "ms": 1}],
            "dry_run": true
        }),
    );
    assert!(is_error(&bad), "invalid presence must refuse typed: {bad}");
    assert!(
        bad["error"].is_null(),
        "a bad enum value is a tool result, not a protocol error: {bad}"
    );
    let text = text_of(&bad);
    assert!(
        text.contains("presence") && text.contains("'auto', 'strict' or 'afk'"),
        "the refusal must name presence and the allowed values: {text}"
    );
}

#[test]
fn presence_strict_neutralizes_gated_flags_and_refuses_annotate_owner_present() {
    let mut s = Session::spawn();
    let hwnd = newest_window_hwnd(&mut s);
    let target = json!({"hwnd": hwnd});

    // Normal dry_run posted work still succeeds under strict.
    let plain = s.call(
        "desktop_act",
        json!({
            "presence": "strict",
            "target": target,
            "actions": [{"type": "wait", "ms": 1}],
            "dry_run": true
        }),
    );
    assert!(
        !is_error(&plain),
        "strict dry_run wait failed: {}",
        text_of(&plain)
    );
    let sc = structured(&plain);
    assert_presence(&sc["presence"]);
    assert_eq!(sc["presence"]["mode"], json!("strict"), "{sc}");
    assert_eq!(sc["sendinput_calls"], json!(0), "{sc}");
    assert_eq!(sc["events"], json!(0), "{sc}");

    // allow_cursor / allow_foreground / allow_overlay are neutralized when
    // !allows_input(): each gated action still hits its policy refusal.
    for (flag, action) in [
        ("allow_cursor", json!({"type": "move", "x": 10, "y": 10})),
        (
            "allow_foreground",
            json!({"type": "focus_window", "hwnd": hwnd}),
        ),
        (
            "allow_overlay",
            json!({"type": "annotate", "text": "Look here", "x": 20, "y": 20, "color": "#F9726E", "shape": "circle", "ms": 100}),
        ),
    ] {
        let mut args = json!({
            "presence": "strict",
            "target": target,
            "actions": [action],
            "dry_run": true
        });
        args[flag] = json!(true);
        let resp = s.call("desktop_act", args);
        assert!(
            resp["error"].is_null(),
            "{flag} under strict must be a tool result, not a protocol error: {resp}"
        );
        let sc = structured(&resp);
        assert_presence(&sc["presence"]);
        assert_eq!(sc["presence"]["mode"], json!("strict"), "{flag}: {sc}");
        assert_eq!(sc["sendinput_calls"], json!(0), "{flag}: {sc}");
        assert_eq!(sc["events"], json!(0), "{flag}: {sc}");
        let first = &sc["results"][0];
        assert_eq!(first["ok"], json!(false), "{flag}: {first}");
        assert!(
            first["code"].is_string(),
            "{flag} must carry a policy refusal code: {first}"
        );
        // The gate receipt names the neutralised flags and the next_action.
        let gate = &sc["presenceGate"];
        assert_eq!(gate["code"], json!("owner_present"), "{flag}: {gate}");
        assert!(gate["next_action"].is_string(), "{flag}: {gate}");
        assert!(
            gate["gated"]
                .as_array()
                .is_some_and(|g| g.iter().any(|x| x == flag)),
            "{flag} must be named in the receipt: {gate}"
        );
    }

    // annotate explicitly refuses typed owner_present with next_action.
    let annotated = s.call(
        "desktop_act",
        json!({
            "presence": "strict",
            "allow_overlay": true,
            "target": target,
            "actions": [{"type": "annotate", "text": "Look here", "x": 20, "y": 20, "color": "#F9726E", "shape": "circle", "ms": 100}],
            "dry_run": true
        }),
    );
    let first = &structured(&annotated)["results"][0];
    assert_eq!(first["code"], json!("owner_present"), "{first}");
    assert!(first["next_action"].is_string(), "{first}");
    assert_eq!(first["ok"], json!(false), "{first}");
}

#[test]
fn presence_strict_forces_input_interrupt_and_interrupt_is_a_verdict() {
    let mut s = Session::spawn();
    let resp = s.call(
        "desktop_act",
        json!({
            "presence": "strict",
            "interrupt_on": [],
            "pace": "deliberate",
            "actions": [
                {"type": "wait", "ms": 5},
                {"type": "wait", "ms": 5},
                {"type": "wait", "ms": 5}
            ],
            "dry_run": true
        }),
    );
    assert!(!is_error(&resp), "strict burst failed: {}", text_of(&resp));
    assert!(
        resp["error"].is_null(),
        "an owner-input interrupt is a verdict, never a protocol error: {resp}"
    );
    let sc = structured(&resp);
    assert_presence(&sc["presence"]);
    assert_eq!(sc["presence"]["mode"], json!("strict"), "{sc}");
    // An explicit empty interrupt_on cannot unlock input under strict.
    // The burst engine arms ["input"] by default and forces it whenever
    // presence::forced_interrupt() holds; the live check below confirms the
    // verdict path stays a tool result.
    let burst = std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("crates/desktop-engine/src/burst.rs"),
    )
    .expect("read burst.rs");
    assert!(
        burst.contains("interrupt_on: vec![\"input\".to_string()]"),
        "burst default interrupt_on must be [\"input\"]"
    );
    assert!(
        burst.contains("crate::presence::forced_interrupt()"),
        "strict presence must force the input interrupt guard"
    );
    assert!(
        burst.contains("fn effective_interrupt_modes")
            && burst.contains("crate::presence::forced_interrupt()")
            && burst.contains("out.push(\"input\".to_string())"),
        "forced_interrupt must arm input even when interrupt_on was overridden"
    );
    if let Some(interrupt) = sc.get("interrupted") {
        assert_eq!(interrupt["triggered"], json!(true), "{interrupt}");
        assert!(interrupt["reason"].is_string(), "{interrupt}");
        assert_eq!(sc["ok"], json!(false), "{sc}");
    } else {
        assert_eq!(sc["ok"], json!(true), "{sc}");
    }
}

#[test]
fn presence_afk_respects_measured_activity_and_auto_omits_presence_when_afk() {
    let mut s = Session::spawn();
    let afk = s.call(
        "desktop_act",
        json!({
            "presence": "afk",
            "allow_cursor": true,
            "allow_clipboard": true,
            "allow_overlay": true,
            "actions": [{"type": "annotate", "text": "Look here", "x": 20, "y": 20, "color": "#F9726E", "shape": "circle", "ms": 100}],
            "dry_run": true
        }),
    );
    assert!(afk["error"].is_null(), "{afk}");
    let sc = structured(&afk);
    if sc["presence"]["owner_present"] == true {
        assert!(is_error(&afk));
        assert!(sc["presenceGate"]["gated"]
            .as_array()
            .unwrap()
            .contains(&json!("allow_clipboard")));
        assert_eq!(sc["presenceGate"]["code"], "owner_present", "{sc}");
        assert_eq!(sc["results"][0]["code"], "owner_present", "{sc}");
    } else {
        assert!(!is_error(&afk));
        assert!(sc.get("presenceGate").is_none(), "{sc}");
        assert_eq!(sc["results"][0]["ok"], true, "{sc}");
    }
    assert_presence(&sc["presence"]);
    assert_eq!(sc["presence"]["mode"], json!("afk"), "{sc}");
    assert_eq!(
        sc["presence"]["owner_present"],
        json!(sc["presence"]["state"] == "active"),
        "{sc}"
    );
    assert_eq!(
        sc["sendinput_calls"],
        json!(0),
        "dry_run injects nothing: {sc}"
    );
    assert_eq!(sc["events"], json!(0), "dry_run queues nothing: {sc}");

    // Auto mode attaches presence only when owner_present; when AFK, normal
    // replies stay clean.
    let status = s.call("hand_status", json!({}));
    let owner_present = structured(&status)["presence"]["owner_present"]
        .as_bool()
        .expect("owner_present is bool");
    let normal = s.call(
        "desktop_act",
        json!({"actions": [{"type": "wait", "ms": 1}], "dry_run": true}),
    );
    assert!(
        !is_error(&normal),
        "auto burst failed: {}",
        text_of(&normal)
    );
    let nsc = structured(&normal);
    if owner_present {
        assert_presence(&nsc["presence"]);
        assert_eq!(nsc["presence"]["owner_present"], json!(true), "{nsc}");
        assert_eq!(nsc["presence"]["mode"], json!("auto"), "{nsc}");
    } else {
        assert!(
            nsc.get("presence").is_none(),
            "auto+afk must not attach presence: {nsc}"
        );
    }
}

#[test]
fn hand_afk_ms_override_and_clamp_echo_in_hand_status() {
    for (env_value, expected) in [
        ("42000", 42000u64),
        ("1", 1000),
        ("9999999", 600000),
        ("not-a-number", 15000),
    ] {
        let mut s = Session::spawn_with_env(&[("HAND_AFK_MS", env_value)]);
        let status = s.call("hand_status", json!({}));
        assert!(
            !is_error(&status),
            "HAND_AFK_MS={env_value}: {}",
            text_of(&status)
        );
        let p = &structured(&status)["presence"];
        assert_presence(p);
        assert_eq!(
            p["threshold_ms"],
            json!(expected),
            "HAND_AFK_MS={env_value}: {p}"
        );
    }
}

#[test]
fn auto_mode_omits_presence_when_owner_goes_afk() {
    let mut s = Session::spawn_with_env(&[("HAND_AFK_MS", "1000")]);
    let deadline = Instant::now() + Duration::from_secs(4);
    let mut afk = false;
    while Instant::now() < deadline {
        let status = s.call("hand_status", json!({}));
        let p = &structured(&status)["presence"];
        assert_presence(p);
        assert_eq!(p["threshold_ms"], json!(1000), "{p}");
        if p["state"] == "afk" {
            afk = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    if !afk {
        eprintln!("SKIP auto+afk omission: owner stayed active during the 4s idle window");
        return;
    }
    let normal = s.call(
        "desktop_act",
        json!({"actions": [{"type": "wait", "ms": 1}], "dry_run": true}),
    );
    assert!(
        !is_error(&normal),
        "auto burst failed: {}",
        text_of(&normal)
    );
    let sc = structured(&normal);
    assert!(
        sc.get("presence").is_none(),
        "auto+afk normal responses must not carry presence: {sc}"
    );
}

#[test]
fn strict_refuses_disruptive_window_changes_before_dispatch() {
    let mut s = Session::spawn();
    for action in [
        "move", "resize", "minimize", "restore", "close", "topmost", "ToPmOsT",
    ] {
        let response = s.call(
            "desktop_act",
            json!({
                "action":"window", "subAction":action, "target":{"hwnd":1}, "presence":"strict"
            }),
        );
        assert_eq!(structured(&response)["code"], "owner_present", "{response}");
    }
}
