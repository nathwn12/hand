//! Seam A: keyboard delivery, key-name errors and verification through the
//! production MCP entry point. No live desktop flags: every claim here is
//! proved through a real stdio MCP session, with a hermetic environment.

mod common;

use common::{structured, Session};
use serde_json::{json, Value};

fn burst(s: &mut Session, actions: Value, extra: Value) -> Value {
    let mut args = json!({"actions": actions});
    if let Some(obj) = extra.as_object() {
        for (k, v) in obj {
            args[k] = v.clone();
        }
    }
    structured(&s.call("desktop_do", args)).clone()
}

fn first(payload: &Value) -> &Value {
    &payload["results"][0]
}

#[test]
fn key_name_errors_name_the_argument_and_the_valid_set() {
    let mut s = Session::spawn();
    for (action, arg) in [
        (json!({"type": "key"}), "name"),
        (json!({"type": "key", "name": "F99"}), "name"),
        (json!({"type": "hotkey", "keys": []}), "keys[]"),
        (json!({"type": "hotkey", "keys": ["F99"]}), "keys[]"),
    ] {
        let payload = burst(&mut s, json!([action]), json!({}));
        let r = first(&payload);
        assert_eq!(r["ok"], Value::from(false), "{r}");
        assert_eq!(r["code"], Value::from("bad_key_name"), "{r}");
        let error = r["error"].as_str().unwrap_or_default();
        assert!(error.contains(arg), "error must name {arg}: {error}");
        assert!(
            error.contains("enter"),
            "error must list valid names: {error}"
        );
        assert!(error.contains("return"), "error must list aliases: {error}");
        assert!(
            !error.contains("unknown key name \"\""),
            "empty-name legacy text is gone: {error}"
        );
    }
    assert_eq!(
        payload_of(&mut s, json!([json!({"type": "key"})]), json!({}))["sendinput_calls"],
        Value::from(0)
    );
}

fn payload_of(s: &mut Session, actions: Value, extra: Value) -> Value {
    burst(s, actions, extra)
}

#[test]
fn published_schema_declares_delivery_verify_and_required_key_name() {
    let mut s = Session::spawn();
    let tools = s.list_tools();
    // tools/list carries the compact catalog blurb and a compacted schema;
    // the full contract lives in the published schema constant. Assert both
    // routes exist, then check the published contract itself.
    let _do_tool = common::tool(&tools, "desktop_act");
    let published: Value = serde_json::from_str(desktop_engine::schemas::TOOL_DO).unwrap();
    let desc = published["description"].as_str().unwrap_or_default();
    for phrase in [
        "delivery:\"sendinput\"",
        "allow_foreground:true",
        "verify:true",
        "coordSpace:\"client\"",
        "bad_key_name",
        "relocked",
    ] {
        assert!(
            desc.contains(phrase),
            "description missing {phrase}: {desc}"
        );
    }
    let actions = &published["inputSchema"]["properties"]["actions"]["items"]["oneOf"];
    let key = actions
        .as_array()
        .unwrap()
        .iter()
        .find(|a| a["properties"]["type"]["const"] == json!("key"))
        .expect("key action schema");
    assert!(
        key["required"].as_array().unwrap().contains(&json!("name")),
        "key must require name: {key}"
    );
    for verb in ["type", "scroll", "drag"] {
        let a = actions
            .as_array()
            .unwrap()
            .iter()
            .find(|a| a["properties"]["type"]["const"] == json!(verb))
            .unwrap_or_else(|| panic!("{verb} action schema"));
        assert_eq!(a["properties"]["verify"]["type"], json!("boolean"), "{a}");
    }
    let out = &published["outputSchema"]["properties"];
    for field in [
        "delivery",
        "point",
        "coordSpace",
        "changed",
        "bbox",
        "relocked",
    ] {
        assert!(
            out.get(field).is_some(),
            "outputSchema missing {field}: {out}"
        );
    }
}

#[test]
fn default_never_takes_foreground_or_injects_real_input() {
    let mut s = Session::spawn();
    let payload = burst(
        &mut s,
        json!([
            {"type": "focus_window"},
            {"type": "move", "x": 10, "y": 10},
            {"type": "type", "text": "hi", "delivery": "sendinput"},
            {"type": "key", "name": "a", "delivery": "sendinput"},
            {"type": "hotkey", "keys": ["ctrl", "c"], "delivery": "sendinput"}
        ]),
        json!({}),
    );
    let results = payload["results"].as_array().unwrap();
    assert_eq!(results.len(), 5);
    for (i, r) in results.iter().enumerate() {
        assert_eq!(r["ok"], Value::from(false), "refusal {i}: {r}");
        assert_eq!(r["delivery"], Value::from("none"), "refusal {i}: {r}");
    }
    for i in [0, 2, 3, 4] {
        assert_eq!(
            results[i]["code"],
            Value::from("no_foreground_policy"),
            "refusal {i}: {}",
            results[i]
        );
    }
    assert_eq!(results[1]["code"], Value::from("no_cursor_policy"));
    assert_eq!(payload["sendinput_calls"], Value::from(0));
    assert_eq!(payload["events"], Value::from(0));
    assert_eq!(
        payload["foregroundUnchanged"],
        Value::from(true),
        "{payload}"
    );
}

#[test]
fn posted_is_the_default_delivery_even_with_allow_foreground_opted_in() {
    let mut s = Session::spawn();
    let payload = burst(
        &mut s,
        json!([{"type": "key", "name": "a", "verify": false}]),
        json!({"allow_foreground": true}),
    );
    assert_eq!(first(&payload)["code"], Value::from("target_required"));
    assert_eq!(first(&payload)["delivery"], Value::from("none"));
    assert_eq!(payload["foregroundUnchanged"], Value::from(true));
}

#[test]
fn published_schema_declares_paste_hover_and_dblclick() {
    let published: Value = serde_json::from_str(desktop_engine::schemas::TOOL_DO).unwrap();
    let desc = published["description"].as_str().unwrap_or_default();
    for phrase in ["WM_LBUTTONDBLCLK", "paste", "hover"] {
        assert!(
            desc.contains(phrase),
            "description missing {phrase}: {desc}"
        );
    }
    let actions = &published["inputSchema"]["properties"]["actions"]["items"]["oneOf"];
    let verbs: Vec<&str> = actions
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|a| a["properties"]["type"]["const"].as_str())
        .collect();
    for verb in ["paste", "hover"] {
        assert!(verbs.contains(&verb), "missing {verb} in {verbs:?}");
    }
    let paste = actions
        .as_array()
        .unwrap()
        .iter()
        .find(|a| a["properties"]["type"]["const"] == json!("paste"))
        .unwrap();
    for prop in ["text", "element", "index", "expect_fp"] {
        assert!(
            paste["properties"].get(prop).is_some(),
            "paste missing {prop}: {paste}"
        );
    }
    let hover = actions
        .as_array()
        .unwrap()
        .iter()
        .find(|a| a["properties"]["type"]["const"] == json!("hover"))
        .unwrap();
    for prop in ["x", "y", "element", "index", "expect_fp"] {
        assert!(
            hover["properties"].get(prop).is_some(),
            "hover missing {prop}: {hover}"
        );
    }
    println!("SCHEMA_PASTE_HOVER_OK verbs={}", verbs.len());
}
