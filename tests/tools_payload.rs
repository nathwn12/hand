//! The tool-definition payload is injected into every model request. Guard it
//! through the shipped stdio server, not an in-process catalog copy: this is
//! the exact body a client receives from tools/list.
//!
//! Size alone is not the contract. Each asserted schema fact below once let a
//! call succeed with different semantics than the tool appeared to promise.

mod common;

use common::Session;
use serde_json::{json, Value};

/// Measured: 31,499 before rung 2b, 31,784 after its snapshot_id field,
/// 32,129 after the first historical-token prose, 32,134 after the full pin
/// contract; 38,096 at 46 tools (desktop_assert_layout body plus sibling
/// lanes' schema growth); 38,461 after the IU3 do verbs. Limit set from
/// that measurement, 104 bytes left; 39,422 after the browser catalog
/// deltas (screenshot purpose/out/max_px, run result_mode/out). Limit set
/// from that measurement, 104 bytes left.
/// 29,026 at the 11-tool v2 surface (union schemas, one description per
/// tool); 0.11.0 reduces the published surface to 9 tools. Limit unchanged.
const PAYLOAD_LIMIT: usize = 39_526;

/// C59: drift limit recomputed from the captured baseline payload
/// (+5% headroom) so sanctioned schema growth re-baselines through
/// the capture/build scripts instead of freezing a magic number;
/// the legacy constant stands when no baseline is present.
fn derived_payload_limit() -> usize {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/baseline/catalog/hand-token-compact.tools.json"
    );
    let Ok(text) = std::fs::read_to_string(path) else {
        return PAYLOAD_LIMIT;
    };
    let Ok(v) = serde_json::from_str::<Value>(&text) else {
        return PAYLOAD_LIMIT;
    };
    let Some(tools) = v.get("tools").and_then(|t| t.as_array()) else {
        return PAYLOAD_LIMIT;
    };
    let payload = serde_json::to_string(tools).unwrap_or_default();
    if payload.is_empty() {
        return PAYLOAD_LIMIT;
    }
    payload.len() * 105 / 100
}

fn tool<'a>(tools: &'a [Value], name: &str) -> &'a Value {
    tools
        .iter()
        .find(|tool| tool["name"].as_str() == Some(name))
        .unwrap_or_else(|| panic!("{name} is missing"))
}

fn contains_all(actual: &Value, expected: &[&str]) {
    let values: Vec<&str> = actual
        .as_array()
        .expect("required is an array")
        .iter()
        .filter_map(Value::as_str)
        .collect();
    for key in expected {
        assert!(values.contains(key), "required is missing {key}: {actual}");
    }
}

#[test]
fn tools_list_stays_within_the_measured_budget_with_the_nine_tools() {
    let mut session = Session::spawn();
    let frame = session.request("tools/list", json!({}));
    let tools = frame["result"]["tools"]
        .as_array()
        .expect("tools/list returned a tools array");

    assert_eq!(
        tools.len(),
        9,
        "the published catalog is the 9-tool surface"
    );

    let payload = serde_json::to_string(tools).expect("tools serialize");
    eprintln!("TOOLS_LIST_PAYLOAD_BYTES={}", payload.len());
    let payload_limit = derived_payload_limit();
    assert!(
        payload.len() <= payload_limit,
        "tools/list payload grew to {} chars (limit {payload_limit})",
        payload.len()
    );
}

#[test]
fn restored_schema_facts_stay_published() {
    let mut session = Session::spawn();
    let frame = session.request("tools/list", json!({}));
    let tools = frame["result"]["tools"].as_array().expect("tools array");

    // A missing mask coordinate is coerced to zero by the visual engine; without
    // this required[] the mask is silently dropped and compare still succeeds.
    let visual = tool(tools, "browser_shot");
    contains_all(
        &visual["inputSchema"]["properties"]["maskRects"]["items"]["required"],
        &["x", "y", "w", "h"],
    );

    let clip = &visual["inputSchema"]["properties"]["clip"];
    for field in ["x", "y", "width", "height"] {
        assert_eq!(
            clip["properties"][field]["type"],
            json!("number"),
            "browser_shot clip.{field} must stay published"
        );
    }
    contains_all(&clip["required"], &["x", "y", "width", "height"]);
    assert_eq!(
        visual["inputSchema"]["properties"]["element"]["type"],
        json!("string"),
        "browser_shot element must stay published"
    );
    let visual_desc = visual["description"]
        .as_str()
        .expect("browser_shot description");
    for needle in [
        "element=",
        "clip={x,y,width,height}",
        "save/compare",
        "fullPage",
        "frame",
    ] {
        assert!(
            visual_desc.contains(needle),
            "browser_shot description must name {needle:?}: {visual_desc}"
        );
    }

    let shot = tool(tools, "browser_shot");
    assert_eq!(
        shot["inputSchema"]["properties"]["max_px"]["minimum"],
        json!(1)
    );
    assert!(
        shot["inputSchema"]["properties"]["max_px"]
            .get("maximum")
            .is_none(),
        "max_px carries no fixed ceiling (C05): {}",
        shot["inputSchema"]["properties"]["max_px"]
    );
    for needle in ["purpose", "out", "max_px", "sha256"] {
        let d = shot["description"]
            .as_str()
            .expect("browser_shot description");
        assert!(
            d.contains(needle),
            "browser_shot description must name {needle:?}: {d}"
        );
    }
    let snap = tool(tools, "browser_observe")["description"]
        .as_str()
        .expect("browser_observe description");
    assert!(
        snap.contains("role=/name=/label=/text="),
        "browser_observe description must name AX selectors: {snap}"
    );
    let run = tool(tools, "browser_act")["description"]
        .as_str()
        .expect("browser_act description");
    for needle in ["result_mode", "out"] {
        assert!(
            run.contains(needle),
            "browser_act description must name {needle:?}: {run}"
        );
    }

    // Waiting is an action on browser_act, not a separate published tool.
    let act = tool(tools, "browser_act");
    let actions = act["inputSchema"]["properties"]["action"]["enum"]
        .as_array()
        .expect("browser_act action enum");
    assert!(
        actions.iter().any(|a| a.as_str() == Some("wait")),
        "browser_act must publish the wait action: {actions:?}"
    );

    // 0.12.0 is additive: new grammar on the same 9 published tools.
    let desktop_act = tool(tools, "desktop_act");
    let dprops = &desktop_act["inputSchema"]["properties"];
    assert!(
        dprops.get("interrupt_on").is_some(),
        "desktop_act must publish interrupt_on"
    );
    assert_eq!(
        dprops["pace"]["enum"],
        json!(["deliberate", "balanced", "fast"]),
        "desktop_act must publish pace"
    );
    assert_eq!(dprops["allow_overlay"]["type"], json!("boolean"));
    assert_eq!(
        dprops["presence"]["enum"],
        json!(["auto", "strict", "afk"]),
        "desktop_act must publish presence"
    );
    let desktop_session = tool(tools, "desktop_session");
    let sprops = &desktop_session["inputSchema"]["properties"];
    let session_actions = sprops["action"]["enum"]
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
            session_actions.iter().any(|a| a.as_str() == Some(action)),
            "desktop_session must publish {action}: {session_actions:?}"
        );
    }
    for key in ["ocr", "interval_ms", "text", "memory_reset"] {
        assert!(
            sprops.get(key).is_some(),
            "desktop_session must publish {key}"
        );
    }

    // A cookie needs a value and an origin; two empty anyOf branches would make
    // the published origin rule vacuously true.
    let cookies = &tool(tools, "browser_session")["inputSchema"]["properties"]["cookies"]["items"];
    contains_all(&cookies["required"], &["name", "value"]);
    let branches = cookies["anyOf"].as_array().expect("cookie origin anyOf");
    assert_eq!(
        branches.len(),
        2,
        "cookie origin has url and domain branches"
    );
    for branch in branches {
        assert!(
            branch["required"]
                .as_array()
                .is_some_and(|keys| !keys.is_empty()),
            "every cookie origin branch must require a key: {branch}"
        );
    }

    // Batch items and pointer endpoints must still name their mandatory fields.
    for (name, path, keys) in [
        (
            "browser_act",
            &["properties", "fromPoint", "required"][..],
            &["x", "y"][..],
        ),
        (
            "browser_act",
            &["properties", "toPoint", "required"][..],
            &["x", "y"][..],
        ),
        (
            "browser_act",
            &["properties", "steps", "items", "required"][..],
            &["tool"][..],
        ),
        (
            "browser_act",
            &["properties", "fields", "items", "required"][..],
            &["field", "action"][..],
        ),
    ] {
        let mut node = &tool(tools, name)["inputSchema"];
        for segment in path {
            node = &node[*segment];
        }
        contains_all(node, keys);
    }
}

#[test]
fn every_tool_keeps_its_safety_annotations() {
    let mut session = Session::spawn();
    let frame = session.request("tools/list", json!({}));
    let tools = frame["result"]["tools"].as_array().expect("tools array");
    for entry in tools {
        let name = entry["name"].as_str().unwrap_or("<unnamed>");
        let hints = &entry["annotations"];
        for key in [
            "readOnlyHint",
            "destructiveHint",
            "idempotentHint",
            "openWorldHint",
        ] {
            assert!(
                hints[key].is_boolean(),
                "{name} must publish the {key} hint (the MCP default would mislabel it)"
            );
        }
    }
}
