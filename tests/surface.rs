mod common;

use common::{is_error, structured, text_of, Session};
use serde_json::{json, Value};

const NEW_TOOLS: [&str; 9] = [
    "browser_observe",
    "browser_act",
    "browser_shot",
    "browser_session",
    "desktop_observe",
    "desktop_act",
    "desktop_shot",
    "desktop_session",
    "hand_status",
];

#[test]
fn tools_list_publishes_only_the_nine_tools() {
    let mut s = Session::spawn();
    let tools = s.list_tools();
    let names: Vec<&str> = tools.iter().filter_map(|t| t["name"].as_str()).collect();
    assert_eq!(names, NEW_TOOLS.to_vec(), "published tools: {names:?}");
}

#[test]
fn hand_status_reports_the_surface_without_launching_anything() {
    let mut s = Session::spawn();
    let resp = s.call("hand_status", json!({}));
    assert!(!is_error(&resp), "hand_status failed: {}", text_of(&resp));
    let sc = structured(&resp);
    assert_eq!(sc["tools"], json!(9), "{sc}");
    assert_eq!(sc["aliases"], json!(0), "{sc}");
    assert_eq!(sc["watch"]["active"], json!(false), "{sc}");
    assert!(sc["memory"].is_object(), "{sc}");
    assert!(sc["presence"].is_object(), "{sc}");
    assert_eq!(sc["presence"]["mode"], json!("auto"), "{sc}");
    assert!(sc["browser"]["backend"].is_string(), "{sc}");
    assert!(sc["chromiumProvisioned"].is_boolean(), "{sc}");
    for key in ["GLADIUS_CHROMIUM", "GLADIUS_CDP_URL", "GLADIUS_OBSCURA_EXE"] {
        assert!(sc["env"][key].is_boolean(), "env presence for {key}: {sc}");
    }
}

#[test]
fn removed_tools_and_legacy_aliases_are_unknown_tool_protocol_errors() {
    let mut s = Session::spawn();
    for removed in [
        "browser_wait",
        "desktop_wait",
        "browser_snapshot",
        "browser_click",
        "browser_navigate",
        "browser_wait_for",
        "desktop_do",
        "desktop_elements",
        "desktop_cursor",
        "desktop_list_windows",
        "browser_assert_layout",
    ] {
        let resp = s.request("tools/call", json!({"name": removed, "arguments": {}}));
        assert_eq!(
            resp["error"]["code"],
            json!(-32602),
            "{removed} must be unknown: {resp}"
        );
        assert_eq!(
            resp["error"]["data"]["reason"].as_str(),
            Some("unknown_tool"),
            "{removed}: {resp}"
        );
        let message = resp["error"]["message"].as_str().unwrap_or("");
        assert!(
            !message.contains("deprecated alias"),
            "{removed} must not be routed as a deprecated alias: {message}"
        );
    }
}

#[test]
fn attach_without_confirm_is_refused_before_any_attach() {
    let mut s = Session::spawn();
    let resp = s.call(
        "browser_session",
        json!({"action": "attach", "endpoint": "http://127.0.0.1:9"}),
    );
    assert!(
        is_error(&resp),
        "attach must refuse without confirm: {resp}"
    );
    let sc = structured(&resp);
    assert_eq!(sc["reason"], json!("confirm_required"), "{sc}");
}

#[test]
fn bad_verbs_are_typed_errors_not_protocol_errors() {
    let mut s = Session::spawn();
    let resp = s.call("browser_act", json!({}));
    assert!(is_error(&resp), "missing action must fail typed: {resp}");
    assert_eq!(structured(&resp)["code"], json!("invalid_args"));
    let resp = s.call("browser_observe", json!({"mode": "bogus"}));
    assert!(is_error(&resp), "unknown mode must fail typed: {resp}");
    assert_eq!(structured(&resp)["code"], json!("invalid_args"));
    let resp = s.call("desktop_session", json!({"action": "bogus"}));
    assert!(
        is_error(&resp),
        "unknown desktop_session action must fail typed: {resp}"
    );
    assert_eq!(structured(&resp)["code"], json!("invalid_args"));
}

#[test]
fn observe_act_by_bare_ref_round_trip() {
    let mut s = Session::spawn();
    let launched = s.call("browser_session", json!({"action": "launch"}));
    assert!(
        !is_error(&launched),
        "session launch failed: {}",
        text_of(&launched)
    );
    let page = r#"data:text/html,<html><head><title>Surface Fixture</title></head><body><h1>Head</h1><button id=go onclick="document.getElementById('out').textContent='clicked'">Act</button><p id=out>idle</p></body></html>"#;
    let nav = s.call("browser_act", json!({"action": "goto", "url": page}));
    assert!(!is_error(&nav), "goto failed: {}", text_of(&nav));

    let snap = s.call("browser_observe", json!({}));
    assert!(!is_error(&snap), "observe failed: {}", text_of(&snap));
    let text = text_of(&snap);
    assert!(
        text.starts_with("page url="),
        "pseudo-eye header must lead: {text}"
    );
    assert!(text.contains("channel=cdp-ax"), "{text}");
    assert!(text.contains("button \"Act\""), "{text}");
    let sc = structured(&snap);
    let nodes = sc["nodes"].as_array().expect("snapshot nodes");
    let button = nodes
        .iter()
        .find(|n| n["role"].as_str() == Some("button") && n["name"].as_str() == Some("Act"))
        .expect("Act button in AX tree");
    let bare_ref = button["ref"].as_str().expect("button ref").to_string();
    assert!(
        text.contains(&format!("{bare_ref} button \"Act\"")),
        "line for the button ref must be present: {text}"
    );

    let clicked = s.call(
        "browser_act",
        json!({"action": "click", "element": bare_ref}),
    );
    assert!(
        !is_error(&clicked),
        "bare-ref click failed: {}",
        text_of(&clicked)
    );
    let out = s.call(
        "browser_act",
        json!({"action": "eval", "expression": "document.getElementById('out').textContent"}),
    );
    assert_eq!(structured(&out)["value"], json!("clicked"), "{out}");

    let closed = s.call("browser_session", json!({"action": "detach"}));
    assert!(!is_error(&closed), "detach failed: {}", text_of(&closed));
    let _: Value = closed;
}

#[test]
fn browser_wait_action_round_trips_a_text_wait() {
    let mut s = Session::spawn();
    let launched = s.call("browser_session", json!({"action": "launch"}));
    assert!(
        !is_error(&launched),
        "launch failed: {}",
        text_of(&launched)
    );
    let page = "data:text/html,<html><body><p id=out>idle</p><script>setTimeout(()=>{document.getElementById('out').textContent='done'},50)</script></body></html>";
    let nav = s.call("browser_act", json!({"action": "goto", "url": page}));
    assert!(!is_error(&nav), "goto failed: {}", text_of(&nav));
    let waited = s.call(
        "browser_act",
        json!({"action": "wait", "text": "done", "ms": 2000}),
    );
    assert!(
        !is_error(&waited),
        "wait action failed: {}",
        text_of(&waited)
    );
    let closed = s.call("browser_session", json!({"action": "detach"}));
    assert!(!is_error(&closed), "detach failed: {}", text_of(&closed));
}

#[test]
fn desktop_observe_screen_and_cursor_and_session_pin_status() {
    let mut s = Session::spawn();
    let screen = s.call("desktop_observe", json!({"mode": "screen", "ocr": false}));
    assert!(
        !is_error(&screen),
        "screen observe failed: {}",
        text_of(&screen)
    );
    let cursor = s.call("desktop_observe", json!({"mode": "cursor"}));
    assert!(
        !is_error(&cursor),
        "cursor observe failed: {}",
        text_of(&cursor)
    );
    let sc = structured(&cursor);
    assert_eq!(sc["deprecated"], Value::Null, "{sc}");
    assert_eq!(sc["replacement"], Value::Null, "{sc}");

    let status = s.call("desktop_session", json!({"action": "status"}));
    assert!(
        !is_error(&status),
        "pin status failed: {}",
        text_of(&status)
    );
    assert_eq!(structured(&status)["pinned"], json!(false), "{status}");

    let windows = s.call("desktop_observe", json!({"mode": "windows"}));
    assert!(
        !is_error(&windows),
        "windows observe failed: {}",
        text_of(&windows)
    );
    let list = structured(&windows)["windows"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    let hwnd = list
        .iter()
        .filter_map(|w| w["hwnd"].as_i64())
        .find(|h| *h > 0)
        .expect("a Windows session has at least one window");
    let pin = s.call(
        "desktop_session",
        json!({"action": "pin", "target": {"hwnd": hwnd}}),
    );
    assert!(!is_error(&pin), "pin failed: {}", text_of(&pin));
    assert_eq!(structured(&pin)["pinned"], json!(true), "{pin}");
    let pinned = s.call("desktop_session", json!({"action": "status"}));
    assert_eq!(structured(&pinned)["pinned"], json!(true), "{pinned}");
    assert_eq!(structured(&pinned)["hwnd"], json!(hwnd), "{pinned}");
    let tree = s.call("desktop_observe", json!({"mode": "tree", "format": "json"}));
    assert!(
        !is_error(&tree),
        "targetless tree observe must use the pin: {}",
        text_of(&tree)
    );
    let unpin = s.call("desktop_session", json!({"action": "unpin"}));
    assert!(!is_error(&unpin), "pin unpin failed: {}", text_of(&unpin));
    assert_eq!(structured(&unpin)["pinned"], json!(false), "{unpin}");
}
