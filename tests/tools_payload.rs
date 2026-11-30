//! The tool-definition payload is injected into every model request. Guard it
//! through the shipped stdio server, not an in-process catalog copy: this is
//! the exact body a client receives from tools/list.

mod common;

use common::Session;
use serde_json::json;

#[test]
fn tools_list_stays_under_25k_chars_with_all_44_tools() {
    let mut session = Session::spawn();
    let frame = session.request("tools/list", json!({}));
    let tools = frame["result"]["tools"]
        .as_array()
        .expect("tools/list returned a tools array");

    assert_eq!(tools.len(), 44, "the published catalog must keep all 44 tools");

    let payload = serde_json::to_string(tools).expect("tools serialize");
    assert!(
        payload.len() <= 25_000,
        "tools/list payload grew to {} chars (limit 25000)",
        payload.len()
    );

    let names: Vec<&str> = tools
        .iter()
        .filter_map(|tool| tool["name"].as_str())
        .collect();
    assert_eq!(names.len(), tools.len(), "every tool must have a name");
    for name in ["browser_click", "browser_screenshot", "desktop_do", "desktop_record"] {
        assert!(names.contains(&name), "{name} is missing");
    }
}
