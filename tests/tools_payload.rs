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
const PAYLOAD_LIMIT: usize = 39_526;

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
fn tools_list_stays_within_the_measured_budget_with_all_46_tools() {
    let mut session = Session::spawn();
    let frame = session.request("tools/list", json!({}));
    let tools = frame["result"]["tools"]
        .as_array()
        .expect("tools/list returned a tools array");

    assert_eq!(
        tools.len(),
        46,
        "the published catalog must keep all 46 tools"
    );

    let payload = serde_json::to_string(tools).expect("tools serialize");
    eprintln!("TOOLS_LIST_PAYLOAD_BYTES={}", payload.len());
    assert!(
        payload.len() <= PAYLOAD_LIMIT,
        "tools/list payload grew to {} chars (limit {PAYLOAD_LIMIT})",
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
    let visual = tool(tools, "browser_visual");
    contains_all(
        &visual["inputSchema"]["properties"]["maskRects"]["items"]["required"],
        &["x", "y", "w", "h"],
    );

    let clip = &visual["inputSchema"]["properties"]["clip"];
    for field in ["x", "y", "width", "height"] {
        assert_eq!(
            clip["properties"][field]["type"],
            json!("number"),
            "browser_visual clip.{field} must stay published"
        );
    }
    contains_all(&clip["required"], &["x", "y", "width", "height"]);
    assert_eq!(
        visual["inputSchema"]["properties"]["element"]["type"],
        json!("string"),
        "browser_visual element must stay published"
    );
    let visual_desc = visual["description"]
        .as_str()
        .expect("browser_visual description");
    for needle in [
        "element=",
        "clip={x,y,width,height}",
        "save/compare",
        "fullPage",
        "frame",
    ] {
        assert!(
            visual_desc.contains(needle),
            "browser_visual description must name {needle:?}: {visual_desc}"
        );
    }

    let shot = tool(tools, "browser_screenshot");
    assert_eq!(
        shot["inputSchema"]["properties"]["max_px"]["minimum"],
        json!(1)
    );
    assert_eq!(
        shot["inputSchema"]["properties"]["max_px"]["maximum"],
        json!(8192)
    );
    for needle in ["purpose", "out", "max_px", "sha256"] {
        let d = shot["description"]
            .as_str()
            .expect("browser_screenshot description");
        assert!(
            d.contains(needle),
            "browser_screenshot description must name {needle:?}: {d}"
        );
    }
    let snap = tool(tools, "browser_snapshot")["description"]
        .as_str()
        .expect("browser_snapshot description");
    assert!(
        snap.contains("selector"),
        "browser_snapshot description must name selector: {snap}"
    );
    let run = tool(tools, "browser_run")["description"]
        .as_str()
        .expect("browser_run description");
    for needle in ["result_mode", "out"] {
        assert!(
            run.contains(needle),
            "browser_run description must name {needle:?}: {run}"
        );
    }

    // Without minProperties, {} runs no condition and returns ok:true.
    let wait = tool(tools, "browser_wait_for");
    assert_eq!(wait["inputSchema"]["minProperties"], json!(1));

    // A cookie needs a value and an origin; two empty anyOf branches would make
    // the published origin rule vacuously true.
    let cookies = &tool(tools, "browser_context")["inputSchema"]["properties"]["cookies"]["items"];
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
            "browser_drag",
            &["properties", "fromPoint", "required"][..],
            &["x", "y"][..],
        ),
        (
            "browser_drag",
            &["properties", "toPoint", "required"][..],
            &["x", "y"][..],
        ),
        (
            "browser_run",
            &["properties", "steps", "items", "required"][..],
            &["tool"][..],
        ),
        (
            "browser_form",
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
