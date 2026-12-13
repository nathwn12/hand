mod common;

use common::{is_error, structured, text_of, Session};
use serde_json::{json, Value};

const NEW_TOOLS: [&str; 11] = [
    "browser_observe",
    "browser_act",
    "browser_wait",
    "browser_shot",
    "browser_session",
    "desktop_observe",
    "desktop_act",
    "desktop_wait",
    "desktop_shot",
    "desktop_session",
    "hand_status",
];

#[test]
fn tools_list_publishes_only_the_eleven_new_tools() {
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
    assert_eq!(sc["tools"], json!(11), "{sc}");
    assert_eq!(sc["aliases"], json!(46), "{sc}");
    assert!(sc["browser"]["backend"].is_string(), "{sc}");
    assert!(sc["chromiumProvisioned"].is_boolean(), "{sc}");
    for key in ["GLADIUS_CHROMIUM", "GLADIUS_CDP_URL", "GLADIUS_OBSCURA_EXE"] {
        assert!(sc["env"][key].is_boolean(), "env presence for {key}: {sc}");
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
}

#[test]
fn observe_act_by_bare_ref_and_alias_deprecation_round_trip() {
    let mut s = Session::spawn();
    let launched = s.call("browser_session", json!({"action": "launch"}));
    assert!(
        !is_error(&launched),
        "session launch failed: {}",
        text_of(&launched)
    );
    let page = "data:text/html,<html><head><title>Surface Fixture</title></head><body><h1>Head</h1><button id=go onclick=\"document.getElementById('out').textContent='clicked'\">Act</button><p id=out>idle</p></body></html>";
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

    let alias = s.call("browser_snapshot", json!({}));
    assert!(!is_error(&alias), "alias failed: {}", text_of(&alias));
    let alias_sc = structured(&alias);
    assert_eq!(alias_sc["deprecated"], json!(true), "{alias_sc}");
    assert_eq!(
        alias_sc["replacement"],
        json!("browser_observe"),
        "{alias_sc}"
    );
    assert_eq!(alias_sc["alias"], json!("browser_snapshot"), "{alias_sc}");
    assert!(
        text_of(&alias).contains("deprecated alias browser_snapshot"),
        "{}",
        text_of(&alias)
    );

    let closed = s.call("browser_session", json!({"action": "detach"}));
    assert!(!is_error(&closed), "detach failed: {}", text_of(&closed));
    let _: Value = closed;
}

#[test]
fn desktop_cursor_alias_routes_to_desktop_observe() {
    let mut s = Session::spawn();
    let cursor = s.call("desktop_observe", json!({"mode": "cursor"}));
    assert!(
        !is_error(&cursor),
        "cursor observe failed: {}",
        text_of(&cursor)
    );
    let alias = s.call("desktop_cursor", json!({}));
    assert!(
        !is_error(&alias),
        "cursor alias failed: {}",
        text_of(&alias)
    );
    let sc = structured(&alias);
    assert_eq!(sc["deprecated"], json!(true), "{sc}");
    assert_eq!(sc["replacement"], json!("desktop_observe"), "{sc}");
}
