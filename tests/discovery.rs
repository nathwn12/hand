//! One MCP server, both engine catalogs, honest availability.
//!
//! These tests use the real executable over stdio and compare every published
//! floor tool body against the committed baseline (`baseline/hand-catalog.json`).
//! The only allowed differences are the domain prefix, the properties listed
//! under `inputSchema`/`outputSchema` in `baseline/declared-additions.json`, and
//! the descriptions listed under `metadata.description` there, and the
//! property-level rewrites listed under `metadata.rewrites` there. A changed
//! schema, annotation, title or undeclared description fails here.

mod common;

use std::collections::HashMap;

use common::{text_of, tool, Session};
use serde_json::{json, Value};

const BROWSER_TOOLS: [&str; 36] = [
    "navigate",
    "snapshot",
    "screenshot",
    "click",
    "type",
    "evaluate",
    "wait_for",
    "targets",
    "dialog",
    "history",
    "network",
    "console",
    "storage",
    "tabs",
    "viewport",
    "select",
    "hover",
    "key",
    "upload",
    "layout",
    "assert_layout",
    "visual",
    "cdp",
    "close",
    "fetch_text",
    "context",
    "wheel",
    "drag",
    "form",
    "download",
    "assert",
    "audit",
    "trace",
    "metrics",
    "run",
    "clipboard",
];

const DESKTOP_TOOLS: [&str; 10] = [
    "screenshot",
    "diff",
    "list_windows",
    "window",
    "do",
    "cursor",
    "elements",
    "assert_layout",
    "record",
    "text",
];

#[test]
fn initialize_identifies_version_platform_and_both_engines() {
    let mut s = Session::spawn();
    let resp = s.request(
        "initialize",
        json!({"protocolVersion": "2025-11-25", "capabilities": {},
               "clientInfo": {"name": "probe", "version": "0"}}),
    );
    let result = resp.get("result").expect("initialize result");
    assert_eq!(
        result.get("protocolVersion").and_then(|v| v.as_str()),
        Some("2025-11-25")
    );
    let info = &result["serverInfo"];
    assert_eq!(info["name"].as_str(), Some("hand"));
    assert!(!info["version"].as_str().unwrap_or("").is_empty());
    assert_eq!(info["platform"].as_str(), Some("windows-x64"));
    assert_eq!(
        info["count"].as_u64(),
        Some((BROWSER_TOOLS.len() + DESKTOP_TOOLS.len()) as u64)
    );

    let browser = &info["engines"]["browser"];
    assert_eq!(browser["engine"].as_str(), Some("gladius"));
    assert_eq!(browser["sourcePin"].as_str(), Some("59c6d77"));
    assert_eq!(browser["version"].as_str(), Some("0.8.0"));
    assert_eq!(
        browser["toolCount"].as_u64(),
        Some((BROWSER_TOOLS.len() - 1) as u64),
        "the browser engine counts its own list, one below the published browser_* bodies"
    );
    assert!(
        browser["backend"].is_string(),
        "browser backend must be named: {browser}"
    );

    let desktop = &info["engines"]["desktop"];
    assert_eq!(desktop["engine"].as_str(), Some("puppet"));
    assert_eq!(desktop["sourcePin"].as_str(), Some("0f790be"));
    assert_eq!(desktop["version"].as_str(), Some("8.0.0"));
    assert_eq!(desktop["available"].as_bool(), Some(true));
    assert_eq!(desktop["toolCount"].as_u64(), Some(10));

    let instructions = result["instructions"].as_str().expect("instructions");
    for needle in [
        "browser_snapshot",
        "desktop_",
        "never the foreground window",
        "outcome:unknown, retry:unsafe",
        "typed tool results",
        "Unknown tools return tool-level isError",
        "_budgetMs",
        "2000..600000",
        "90000",
    ] {
        assert!(
            instructions.contains(needle),
            "instructions must name {needle:?}: {instructions}"
        );
    }
}

/// `initialize.instructions` is a runtime parameter index, not a stale copy of
/// the tool names: every published tool gets one compact line and every
/// required key is named on that line.
#[test]
fn instructions_index_every_catalog_tool_and_its_required_keys() {
    let mut s = Session::spawn();
    let tools = s.list_tools();
    let resp = s.request(
        "initialize",
        json!({"protocolVersion": "2025-11-25", "capabilities": {},
               "clientInfo": {"name": "probe", "version": "0"}}),
    );
    let text = resp["result"]["instructions"]
        .as_str()
        .expect("instructions");
    let lines: HashMap<&str, &str> = text
        .lines()
        .filter_map(|line| line.split_once(':').map(|(name, _)| (name, line)))
        .collect();
    for t in &tools {
        let name = t["name"].as_str().expect("tool name");
        let line = lines
            .get(name)
            .unwrap_or_else(|| panic!("instructions omit a line for {name}: {text}"));
        let required = t["inputSchema"]["required"].as_array();
        for key in required.into_iter().flatten().filter_map(|v| v.as_str()) {
            assert!(
                line.contains(key),
                "{name}: required key {key} is not on its parameter line: {line}"
            );
        }
    }
}

/// The locator additions are a published contract, not a raw `tools/call`
/// implementation detail. `tools/list` declares query/role and documents key
/// and the 200-entry page; `initialize.instructions` derives its parameter
/// line for desktop_elements from that same published schema.
#[test]
fn elements_contract_is_published_in_tools_list_and_instructions() {
    let mut s = Session::spawn();
    let tools = s.list_tools();
    let t = tool(&tools, "desktop_elements");
    let props = t["inputSchema"]["properties"]
        .as_object()
        .expect("desktop_elements inputSchema.properties");
    for name in ["query", "role"] {
        let p = props
            .get(name)
            .unwrap_or_else(|| panic!("desktop_elements must publish {name}: {t:?}"));
        // compact_schema folds a two-variant anyOf[type] into one type[] array.
        let types: Vec<&str> = if let Some(variants) = p["anyOf"].as_array() {
            variants.iter().filter_map(|v| v["type"].as_str()).collect()
        } else {
            p["type"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .collect()
        };
        assert!(
            types.contains(&"string") && types.contains(&"null"),
            "{name} must be a nullable string in the published schema: {p}"
        );
    }
    let d = t["description"].as_str().expect("compact description");
    for needle in [
        "query",
        "role",
        "key",
        "{fp}#{ordinal}",
        "200-entry",
        "no_matching_elements",
        "page_past_end",
        "ref:",
        "desktop_do",
    ] {
        assert!(
            d.contains(needle),
            "desktop_elements description must name {needle:?}: {d}"
        );
    }
    let resp = s.request(
        "initialize",
        json!({"protocolVersion": "2025-11-25", "capabilities": {},
               "clientInfo": {"name": "probe", "version": "0"}}),
    );
    let text = resp["result"]["instructions"]
        .as_str()
        .expect("instructions");
    let line = text
        .lines()
        .find(|l| l.starts_with("desktop_elements:"))
        .unwrap_or_else(|| panic!("instructions omit desktop_elements: {text}"));
    for key in ["query", "role"] {
        assert!(
            line.contains(key),
            "instructions must index {key} for desktop_elements: {line}"
        );
    }
}

#[test]
fn catalog_is_the_floor_plus_hand_additions() {
    let mut s = Session::spawn();
    let tools = s.list_tools();
    let expected = BROWSER_TOOLS.len() + DESKTOP_TOOLS.len();
    assert_eq!(
        tools.len(),
        expected,
        "catalog must publish all {expected} tools"
    );
    let mut names: Vec<String> = tools
        .iter()
        .filter_map(|t| t["name"].as_str().map(str::to_string))
        .collect();
    names.sort();
    names.dedup();
    assert_eq!(names.len(), expected, "tool names must be unique");

    for legacy in BROWSER_TOOLS {
        let name = format!("browser_{legacy}");
        assert!(names.contains(&name), "missing {name}");
        let t = tool(&tools, &name);
        assert_eq!(t["name"].as_str(), Some(name.as_str()));
        assert!(t["description"].as_str().unwrap_or("").len() > 10);
        assert!(t["inputSchema"].is_object(), "{name} inputSchema");
    }
    for legacy in DESKTOP_TOOLS {
        let name = format!("desktop_{legacy}");
        assert!(names.contains(&name), "missing {name}");
        let t = tool(&tools, &name);
        assert!(t["inputSchema"].is_object(), "{name} inputSchema");
    }
    assert!(
        !names
            .iter()
            .any(|n| !n.starts_with("browser_") && !n.starts_with("desktop_")),
        "every name must be namespaced: {names:?}"
    );
}

#[test]
fn served_annotations_schemas_and_desktop_do_text_are_honest() {
    let mut s = Session::spawn();
    let tools = s.list_tools();
    for (name, ro, de, idem) in [
        ("browser_screenshot", false, true, false),
        ("desktop_screenshot", false, true, false),
        ("desktop_diff", false, true, false),
        ("browser_assert_layout", false, false, false),
    ] {
        let t = tool(&tools, name);
        let a = &t["annotations"];
        assert_eq!(a["readOnlyHint"], json!(ro), "{name} annotations: {a}");
        assert_eq!(a["destructiveHint"], json!(de), "{name} annotations: {a}");
        assert_eq!(a["idempotentHint"], json!(idem), "{name} annotations: {a}");
        assert!(
            a["openWorldHint"].is_boolean(),
            "{name} openWorldHint present: {a}"
        );
    }
    for t in &tools {
        assert_eq!(
            t["inputSchema"]["additionalProperties"],
            json!(false),
            "{} top-level inputSchema additionalProperties",
            t["name"]
        );
    }
    let desc = tool(&tools, "desktop_do")["description"]
        .as_str()
        .expect("desktop_do description");
    for needle in [
        "ValuePattern",
        "RangeValuePattern",
        "AutoSetFocus",
        "read back",
        "background_unavailable",
        "stale_ref",
        "focus_moved",
        "write_may_land_late",
        "hidden (private) desktop",
        "file_rename",
        "no allow_undo",
        "destination_exists",
    ] {
        assert!(
            desc.contains(needle),
            "desktop_do served text must name {needle:?}: {desc}"
        );
    }
    assert!(
        !desc.contains("element mutations need expect_fp."),
        "the false absolute expect_fp claim must not be served: {desc}"
    );
}

#[test]
fn protocol_errors_for_null_id_and_unknown_resource() {
    let mut s = Session::spawn();
    s.send(&json!({"jsonrpc": "2.0", "id": null, "method": "ping", "params": {}}));
    let r = s.recv();
    assert_eq!(r["error"]["code"], json!(-32600), "null id: {r}");
    let r = s.request("resources/read", json!({"uri": "nope://missing"}));
    assert_eq!(r["error"]["code"], json!(-32002), "unknown resource: {r}");
    assert_eq!(r["error"]["data"]["uri"], json!("nope://missing"), "{r}");
}

#[test]
fn tools_list_order_is_deterministic_and_matches_the_floor() {
    let mut s = Session::spawn();
    let names_of = |tools: &Vec<Value>| -> Vec<String> {
        tools
            .iter()
            .filter_map(|t| t["name"].as_str().map(str::to_string))
            .collect()
    };
    let first = names_of(&s.list_tools());
    let second = names_of(&s.list_tools());
    assert_eq!(
        first, second,
        "two tools/list calls must return identical order"
    );
    let first_tools = s.list_tools();
    let second_tools = s.list_tools();
    assert_eq!(
        first_tools, second_tools,
        "two tools/list calls must return byte-identical tool bodies"
    );
    let expected: Vec<String> = [
        "navigate",
        "snapshot",
        "screenshot",
        "click",
        "type",
        "evaluate",
        "wait_for",
        "targets",
        "dialog",
        "history",
        "network",
        "cdp",
        "console",
        "upload",
        "fetch_text",
        "hover",
        "select",
        "key",
        "viewport",
        "tabs",
        "storage",
        "assert_layout",
        "layout",
        "visual",
        "drag",
        "wheel",
        "close",
        "download",
        "assert",
        "audit",
        "trace",
        "metrics",
        "clipboard",
        "run",
        "form",
        "context",
    ]
    .iter()
    .map(|n| format!("browser_{n}"))
    .chain(DESKTOP_TOOLS.iter().map(|n| format!("desktop_{n}")))
    .collect();
    assert_eq!(
        first, expected,
        "served order must equal the catalog floor order"
    );
}

#[test]
fn cache_hints_and_result_type_by_family() {
    let mut s = Session::spawn();
    let check = |resp: &Value, ttl: u64, what: &str| {
        let r = resp
            .get("result")
            .unwrap_or_else(|| panic!("{what} result: {resp}"));
        assert_eq!(r["ttlMs"], json!(ttl), "{what} ttlMs: {r}");
        assert_eq!(r["cacheScope"], json!("private"), "{what} cacheScope: {r}");
        assert_eq!(r["resultType"], json!("complete"), "{what} resultType: {r}");
    };
    check(
        &s.request("prompts/list", json!({})),
        3600000,
        "prompts/list",
    );
    let list = s.request("resources/list", json!({}));
    check(&list, 3600000, "resources/list");
    let uri = list["result"]["resources"][0]["uri"]
        .as_str()
        .expect("resources/list carries a uri")
        .to_string();
    check(
        &s.request("resources/read", json!({"uri": uri})),
        3600000,
        "resources/read",
    );
    check(
        &s.request("resources/templates/list", json!({})),
        3600000,
        "resources/templates/list",
    );
    check(&s.request("skills/list", json!({})), 0, "skills/list");
    let ping = s.request("ping", json!({}));
    assert_eq!(
        ping["result"]["resultType"],
        json!("complete"),
        "legacy ping resultType: {ping}"
    );

    let mut m = Session::spawn_modern();
    let checkm = |resp: &Value, ttl: u64, what: &str| {
        let r = resp
            .get("result")
            .unwrap_or_else(|| panic!("{what} result: {resp}"));
        assert_eq!(r["ttlMs"], json!(ttl), "{what} ttlMs: {r}");
        assert_eq!(r["cacheScope"], json!("private"), "{what} cacheScope: {r}");
        assert_eq!(r["resultType"], json!("complete"), "{what} resultType: {r}");
    };
    checkm(&m.request("tools/list", json!({})), 3600000, "tools/list");
    checkm(
        &m.request("server/discover", json!({})),
        0,
        "server/discover",
    );
    let gone = m.request("resources/read", json!({"uri": "nope://modern"}));
    assert_eq!(
        gone["error"]["code"],
        json!(-32602),
        "modern unknown resource: {gone}"
    );
    assert_eq!(
        gone["error"]["data"]["uri"],
        json!("nope://modern"),
        "{gone}"
    );
}

/// The pinned compatibility floor as committed by the baseline generator, and
/// the one machine-readable list of properties `hand` adds on purpose. The
/// executable gate reads the same two files as `baseline/scripts/compare-catalog.mjs`,
/// so the script and the test cannot disagree about what is allowed.
const FLOOR_CATALOG: &str = include_str!("../baseline/hand-catalog.json");
const DECLARED_ADDITIONS: &str = include_str!("../baseline/declared-additions.json");

fn declared_paths(declared: &Value, schema: &str, tool: &str) -> Vec<String> {
    declared[schema][tool]
        .as_array()
        .map(|paths| {
            paths
                .iter()
                .filter_map(|path| path.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default()
}

/// Tool names whose `description` this tree deliberately rewrote, as declared
/// under `metadata.description`. A declared name must DIFFER from the pin: the
/// declaration says the rewrite happened, so an unchanged string is stale.
fn declared_descriptions(declared: &Value) -> Vec<String> {
    declared["metadata"]["description"]
        .as_array()
        .map(|names| {
            names
                .iter()
                .filter_map(|name| name.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default()
}

/// One property-level description rewrite declared under `metadata.rewrites`.
/// The published value at `<schema>.<path>` was deliberately changed in place;
/// the floor value is substituted before the structural equality check.
struct Rewrite {
    tool: String,
    schema: String,
    path: String,
}

/// Property-level rewrites declared under `metadata.rewrites`. A malformed
/// entry fails loudly instead of being silently skipped.
fn declared_rewrites(declared: &Value) -> Vec<Rewrite> {
    let Some(entries) = declared["metadata"]["rewrites"].as_array() else {
        return Vec::new();
    };
    entries
        .iter()
        .map(|entry| {
            let tool = entry["tool"].as_str().unwrap_or_else(|| {
                panic!("metadata.rewrites entry has no bare tool name: {entry}")
            });
            let schema = entry["schema"]
                .as_str()
                .unwrap_or_else(|| panic!("metadata.rewrites {tool} has no schema: {entry}"));
            assert!(
                schema == "inputSchema" || schema == "outputSchema",
                "metadata.rewrites {tool} has an unknown schema: {schema}"
            );
            let path = entry["path"].as_str().unwrap_or_else(|| {
                panic!("metadata.rewrites {tool} {schema} has no path: {entry}")
            });
            assert!(
                path.split('.').count() >= 2,
                "metadata.rewrites {tool} {schema} has a path that is not dotted: {path}"
            );
            Rewrite {
                tool: tool.to_string(),
                schema: schema.to_string(),
                path: path.to_string(),
            }
        })
        .collect()
}

/// Resolve a dotted path to a value in `schema`, or None when absent.
fn value_at<'a>(schema: &'a Value, path: &str) -> Option<&'a Value> {
    let mut node = schema;
    for segment in path.split('.') {
        node = node.get(segment)?;
    }
    Some(node)
}

/// Replace the value at a dotted path in a cloned schema.
fn set_path(root: &mut Value, path: &str, value: Value) {
    let segments: Vec<&str> = path.split('.').collect();
    let Some((key, parents)) = segments.split_last() else {
        return;
    };
    if let Some(parent) = chain_mut(root, parents) {
        if let Some(object) = parent.as_object_mut() {
            object.insert((*key).to_string(), value);
        }
    }
}

/// True when the dotted path resolves to a key that exists in `schema`.
fn has_path(schema: &Value, path: &str) -> bool {
    let mut node = schema;
    for segment in path.split('.') {
        match node.get(segment) {
            Some(next) => node = next,
            None => return false,
        }
    }
    true
}

fn chain_mut<'a>(mut node: &'a mut Value, segments: &[&str]) -> Option<&'a mut Value> {
    for segment in segments {
        node = node.as_object_mut()?.get_mut(*segment)?;
    }
    Some(node)
}

/// Remove one declared addition from a copy of the published schema.
fn strip_path(schema: &mut Value, path: &str) {
    let segments: Vec<&str> = path.split('.').collect();
    let Some((key, parents)) = segments.split_last() else {
        return;
    };
    if let Some(parent) = chain_mut(schema, parents) {
        if let Some(object) = parent.as_object_mut() {
            object.remove(*key);
        }
    }
    if parents.last() == Some(&"properties") {
        if let Some(holder) = chain_mut(schema, &parents[..parents.len() - 1]) {
            if let Some(required) = holder
                .get_mut("required")
                .and_then(|value| value.as_array_mut())
            {
                required.retain(|entry| entry.as_str() != Some(*key));
            }
        }
    }
}

/// Every field of every floor tool body is the pinned one, except `name` (which
/// gained the prefix), the properties listed under `inputSchema`/`outputSchema`
/// in `baseline/declared-additions.json`, and the descriptions listed under
/// `metadata.description` there, and the property rewrites listed under
/// `metadata.rewrites` there. This is the executable compatibility inventory
/// for the catalog.
///
/// The reference is the committed floor, not `browser_engine::list()`: the
/// engine is the same source that publishes hand's bodies, so it cannot go red
/// on a schema change. The floor can, and a deleted allowance must.
#[test]
fn tool_bodies_are_engine_bodies_under_the_prefix() {
    let mut s = Session::spawn();
    let published = s.list_tools();

    let floor: Value =
        serde_json::from_str(FLOOR_CATALOG).expect("baseline/hand-catalog.json parses");
    let declared: Value =
        serde_json::from_str(DECLARED_ADDITIONS).expect("baseline/declared-additions.json parses");
    assert_eq!(
        declared["version"],
        json!(1),
        "the allowance file is versioned"
    );

    if let Some(metadata) = declared["metadata"].as_object() {
        for key in metadata.keys() {
            assert!(
                key == "description" || key == "rewrites",
                "baseline/declared-additions.json: metadata may only declare description and rewrites, not {key}"
            );
        }
    }
    let declared_descriptions = declared_descriptions(&declared);
    let declared_rewrites = declared_rewrites(&declared);

    let floor_tools = floor["tools"].as_array().expect("floor tools");
    assert_eq!(floor_tools.len(), 32, "the committed floor is 32 tools");

    for want in floor_tools {
        let name = want["name"].as_str().expect("floor tool name");
        let got = tool(&published, name);
        assert_eq!(
            got["name"].as_str(),
            Some(name),
            "{name} body drifted: name"
        );

        for key in ["inputSchema", "outputSchema"] {
            let paths = declared_paths(&declared, key, name);
            for path in &paths {
                assert!(
                    has_path(&got[key], path),
                    "{name} {key}: {path} is declared in baseline/declared-additions.json \
                     but absent from the published body"
                );
            }
            let mut stripped = got.get(key).cloned().unwrap_or(Value::Null);
            for rewrite in &declared_rewrites {
                if rewrite.tool != name || rewrite.schema != key {
                    continue;
                }
                let path = &rewrite.path;
                let floor_value = value_at(want.get(key).unwrap_or(&Value::Null), path)
                    .unwrap_or_else(|| {
                        panic!(
                            "{name} {key} {path}: declared rewrite path is absent from the floor"
                        )
                    });
                let published_value = value_at(got.get(key).unwrap_or(&Value::Null), path).unwrap_or_else(|| {
                    panic!("{name} {key} {path}: declared rewrite path is absent from the published body")
                });
                assert_ne!(
                    published_value, floor_value,
                    "{name} {key} {path}: published value is identical to the pin: a stale declaration"
                );
                set_path(&mut stripped, path, floor_value.clone());
            }
            for path in &paths {
                strip_path(&mut stripped, path);
            }
            assert_eq!(
                stripped,
                want.get(key).cloned().unwrap_or(Value::Null),
                "{name} {key} drifted from baseline/hand-catalog.json beyond the declared additions"
            );
        }

        // The compact catalog does not publish optional MCP metadata; the
        // regenerated floor records exactly that absence for both sides.
        assert_eq!(
            got.get("annotations").cloned().unwrap_or(Value::Null),
            want.get("annotations").cloned().unwrap_or(Value::Null),
            "{name} annotations drifted"
        );
        assert_eq!(
            got.get("title").cloned().unwrap_or(Value::Null),
            want.get("title").cloned().unwrap_or(Value::Null),
            "{name} title drifted from baseline/hand-catalog.json"
        );

        if declared_descriptions
            .iter()
            .any(|declared| declared == name)
        {
            assert_ne!(
                got["description"], want["description"],
                "{name} description is declared as rewritten in \
                 baseline/declared-additions.json but is identical to the pin: a stale declaration"
            );
        } else {
            assert_eq!(
                got["description"], want["description"],
                "{name} description drifted from baseline/hand-catalog.json and is not \
                 declared in baseline/declared-additions.json"
            );
        }
    }

    let floor_names: Vec<&str> = floor_tools
        .iter()
        .filter_map(|tool| tool["name"].as_str())
        .collect();
    for name in &declared_descriptions {
        assert!(
            floor_names.contains(&name.as_str()),
            "{name} is declared as a rewritten description but is not a floor tool"
        );
    }
    for rewrite in &declared_rewrites {
        assert!(
            floor_names.contains(&rewrite.tool.as_str()),
            "{} is declared as a rewritten property but is not a floor tool",
            rewrite.tool
        );
    }
}

#[test]
fn ping_is_an_empty_result_and_unknown_methods_are_protocol_errors() {
    let mut s = Session::spawn();
    let pong = s.request("ping", json!({}));
    assert_eq!(
        pong["result"],
        json!({"resultType": "complete"}),
        "ping result carries only the completeness marker"
    );

    let missing = s.request("no/such/method", json!({}));
    assert_eq!(missing["error"]["code"], json!(-32601));
    assert!(missing.get("result").is_none());
}

#[test]
fn unknown_tool_is_a_typed_tool_error_and_the_session_survives() {
    let mut s = Session::spawn();
    let resp = s.request(
        "tools/call",
        json!({"name": "navigate", "arguments": {"url": "about:blank"}}),
    );
    assert!(
        resp.get("result").is_some(),
        "an unnamespaced tool must be a tool result, never a dropped request: {resp}"
    );
    assert_eq!(resp["result"]["isError"], json!(true));
    assert_eq!(
        resp["result"]["structuredContent"]["code"].as_str(),
        Some("invalid_args")
    );
    assert_eq!(
        resp["result"]["structuredContent"]["reason"].as_str(),
        Some("unknown_tool")
    );
    let text = text_of(&resp);
    assert!(
        text.contains("browser_") && text.contains("desktop_"),
        "{text}"
    );

    let pong = s.request("ping", json!({}));
    assert_eq!(pong["result"]["resultType"], json!("complete"));
}

#[test]
fn modern_peer_gets_result_type_and_a_bad_version_is_refused_before_dispatch() {
    let mut s = Session::spawn();
    let modern = s.request(
        "tools/list",
        json!({"_meta": {"io.modelcontextprotocol/protocolVersion": "2026-07-28"}}),
    );
    assert_eq!(modern["result"]["resultType"].as_str(), Some("complete"));
    assert_eq!(
        modern["result"]["tools"].as_array().map(Vec::len),
        Some(BROWSER_TOOLS.len() + DESKTOP_TOOLS.len())
    );

    let refused = s.request(
        "tools/list",
        json!({"_meta": {"io.modelcontextprotocol/protocolVersion": "1999-01-01"}}),
    );
    assert_eq!(refused["error"]["code"], json!(-32022));
    let supported = refused["error"]["data"]["supported"]
        .as_array()
        .expect("supported versions");
    assert_eq!(supported.len(), 3);
    assert_eq!(
        refused["error"]["data"]["requested"].as_str(),
        Some("1999-01-01")
    );
}

/// OpenCode 2.4.1 validates 2026-07-28 `tools/list` and `server/discover`
/// results against a schema that requires `ttlMs` (a non-negative integer) and
/// `cacheScope` (`public` or `private`) beside `resultType`. hand sent only
/// `resultType`, which OpenCode rejected. Private scope is the conservative
/// value: the body is never shared across authorization contexts. The static
/// catalog carries a one-hour TTL; `server/discover` keeps zero TTL.
/// A peer without the modern marker keeps the original result, byte for byte.
#[test]
fn modern_tools_list_and_discover_carry_cache_hints_and_legacy_does_not() {
    let mut s = Session::spawn();

    let modern = s.request(
        "tools/list",
        json!({"_meta": {"io.modelcontextprotocol/protocolVersion": "2026-07-28"}}),
    );
    assert_eq!(modern["result"]["resultType"].as_str(), Some("complete"));
    assert_eq!(modern["result"]["ttlMs"].as_u64(), Some(3600000));
    assert_eq!(modern["result"]["cacheScope"].as_str(), Some("private"));

    let discover = s.request(
        "server/discover",
        json!({"_meta": {"io.modelcontextprotocol/protocolVersion": "2026-07-28"}}),
    );
    assert_eq!(discover["result"]["resultType"].as_str(), Some("complete"));
    assert_eq!(discover["result"]["ttlMs"].as_u64(), Some(0));
    assert_eq!(discover["result"]["cacheScope"].as_str(), Some("private"));

    let legacy = s.request("tools/list", json!({}));
    assert!(
        legacy["result"].get("ttlMs").is_none(),
        "a legacy tools/list must not gain cache hints: {legacy}"
    );
    assert!(
        legacy["result"].get("cacheScope").is_none(),
        "a legacy tools/list must not gain cache hints: {legacy}"
    );

    let legacy_discover = s.request("server/discover", json!({}));
    assert_eq!(
        legacy_discover["result"]["resultType"].as_str(),
        Some("complete")
    );
    assert!(
        legacy_discover["result"].get("ttlMs").is_none(),
        "a legacy server/discover must not gain cache hints: {legacy_discover}"
    );
    assert!(
        legacy_discover["result"].get("cacheScope").is_none(),
        "a legacy server/discover must not gain cache hints: {legacy_discover}"
    );
}

#[test]
fn discovery_reports_supported_versions_and_the_same_identity() {
    let mut s = Session::spawn();
    let resp = s.request("server/discover", json!({}));
    let result = resp.get("result").expect("discover result");
    assert_eq!(result["resultType"].as_str(), Some("complete"));
    assert_eq!(result["serverInfo"]["name"].as_str(), Some("hand"));
    let versions = result["supportedVersions"]
        .as_array()
        .expect("supported versions");
    assert_eq!(versions.len(), 3);
    assert!(versions.contains(&json!("2026-07-28")));
}
