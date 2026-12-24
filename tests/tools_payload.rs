mod common;

use common::Session;
use serde_json::{json, Value};

const PAYLOAD_LIMIT: usize = 39_526;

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
fn tools_list_stays_within_the_measured_budget_with_the_eleven_tools() {
    let mut session = Session::spawn();
    let frame = session.request("tools/list", json!({}));
    let tools = frame["result"]["tools"]
        .as_array()
        .expect("tools/list returned a tools array");

    assert_eq!(
        tools.len(),
        11,
        "the published catalog is the 11-tool v2 surface"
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
        snap.contains("selector"),
        "browser_observe description must name selector: {snap}"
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

    let wait = tool(tools, "browser_wait");
    assert_eq!(wait["inputSchema"]["minProperties"], json!(1));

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
