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

use common::{tool, Session};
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
    assert_eq!(info["count"].as_u64(), Some(NEW_TOOLS.len() as u64));

    let browser = &info["engines"]["browser"];
    assert_eq!(browser["engine"].as_str(), Some("gladius"));
    assert_eq!(browser["sourcePin"].as_str(), Some("59c6d77"));
    assert_eq!(browser["version"].as_str(), Some("0.8.0"));
    assert_eq!(
        browser["toolCount"].as_u64(),
        Some(36),
        "the browser engine counts its own legacy list (incl. hit), below the published v2 bodies"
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
        "browser_observe",
        "desktop_",
        "never the foreground window",
        "outcome:unknown, retry:unsafe",
        "typed tool results",
        "Unknown tools return a -32602 protocol error",
        "_budgetMs",
        "any positive integer ms",
        "default derived from measured call latency",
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
    let t = tool(&tools, "desktop_observe");
    let props = t["inputSchema"]["properties"]
        .as_object()
        .expect("desktop_observe inputSchema.properties");
    for name in ["query", "role"] {
        let p = props
            .get(name)
            .unwrap_or_else(|| panic!("desktop_observe must publish {name}: {t:?}"));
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
        "desktop_act",
    ] {
        assert!(
            d.contains(needle),
            "desktop_observe description must name {needle:?}: {d}"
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
        .find(|l| l.starts_with("desktop_observe:"))
        .unwrap_or_else(|| panic!("instructions omit desktop_observe: {text}"));
    for key in ["query", "role"] {
        assert!(
            line.contains(key),
            "instructions must index {key} for desktop_observe: {line}"
        );
    }
}

#[test]
fn catalog_is_the_nine_tool_surface() {
    let mut s = Session::spawn();
    let tools = s.list_tools();
    assert_eq!(
        tools.len(),
        NEW_TOOLS.len(),
        "catalog must publish exactly the 9 tools"
    );
    let mut names: Vec<String> = tools
        .iter()
        .filter_map(|t| t["name"].as_str().map(str::to_string))
        .collect();
    names.sort();
    names.dedup();
    assert_eq!(names.len(), NEW_TOOLS.len(), "tool names must be unique");

    for expected in NEW_TOOLS {
        assert!(names.contains(&expected.to_string()), "missing {expected}");
        let found = tool(&tools, expected);
        assert_eq!(found["name"].as_str(), Some(expected));
        assert!(found["description"].as_str().unwrap_or("").len() > 10);
        assert!(found["inputSchema"].is_object(), "{expected} inputSchema");
    }
    assert!(
        !names.iter().any(|n| !n.starts_with("browser_")
            && !n.starts_with("desktop_")
            && n != "hand_status"),
        "every name must be namespaced or hand_status: {names:?}"
    );
}

#[test]
fn served_annotations_schemas_and_desktop_do_text_are_honest() {
    let mut s = Session::spawn();
    let tools = s.list_tools();
    for (name, ro, de, idem) in [
        ("browser_shot", false, true, false),
        ("desktop_shot", false, true, false),
        ("desktop_observe", true, false, true),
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
    let desc = tool(&tools, "desktop_act")["description"]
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
            "desktop_act served text must name {needle:?}: {desc}"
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
    let expected: Vec<String> = NEW_TOOLS.iter().map(|n| n.to_string()).collect();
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
        ping["result"],
        json!({}),
        "legacy ping is the empty 2025 result: {ping}"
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

#[test]
fn published_bodies_are_the_nine_tool_surface_with_union_schemas() {
    let mut s = Session::spawn();
    let tools = s.list_tools();
    let names: Vec<&str> = tools.iter().filter_map(|t| t["name"].as_str()).collect();
    assert_eq!(
        names,
        NEW_TOOLS.to_vec(),
        "published order and set: {names:?}"
    );

    let act = tool(&tools, "browser_act");
    for prop in ["action", "subAction", "element", "steps", "fields"] {
        assert!(
            act["inputSchema"]["properties"].get(prop).is_some(),
            "browser_act must publish {prop}: {act:?}"
        );
    }
    let observe = tool(&tools, "browser_observe");
    let modes = observe["inputSchema"]["properties"]["mode"]["enum"]
        .as_array()
        .expect("browser_observe mode enum");
    assert!(
        modes.iter().any(|m| m.as_str() == Some("ax")),
        "browser_observe modes: {modes:?}"
    );
    let session = tool(&tools, "browser_session");
    for prop in ["endpoint", "confirm", "subAction"] {
        assert!(
            session["inputSchema"]["properties"].get(prop).is_some(),
            "browser_session must publish {prop}: {session:?}"
        );
    }
    let sub_actions = session["inputSchema"]["properties"]["subAction"]["enum"]
        .as_array()
        .expect("context subAction enum");
    for action in ["create", "destroy_all", "import_state"] {
        assert!(
            sub_actions.iter().any(|a| a.as_str() == Some(action)),
            "context actions must survive in subAction: {sub_actions:?}"
        );
    }
    let observe = tool(&tools, "desktop_observe");
    let modes = observe["inputSchema"]["properties"]["mode"]["enum"]
        .as_array()
        .expect("desktop_observe mode enum");
    assert!(
        modes.iter().any(|m| m.as_str() == Some("screen")),
        "desktop_observe must publish screen: {modes:?}"
    );
    let session = tool(&tools, "desktop_session");
    let actions = session["inputSchema"]["properties"]["action"]["enum"]
        .as_array()
        .expect("desktop_session action enum");
    for action in ["pin", "unpin", "status"] {
        assert!(
            actions.iter().any(|a| a.as_str() == Some(action)),
            "desktop_session must publish {action}: {actions:?}"
        );
    }
    let act = tool(&tools, "browser_act");
    let act_actions = act["inputSchema"]["properties"]["action"]["enum"]
        .as_array()
        .expect("browser_act action enum");
    assert!(
        act_actions.iter().any(|a| a.as_str() == Some("wait")),
        "browser_act must publish wait: {act_actions:?}"
    );
    let status = tool(&tools, "hand_status");
    assert_eq!(
        status["inputSchema"]["properties"]
            .as_object()
            .map(|o| o.len()),
        Some(0),
        "hand_status takes no arguments: {status:?}"
    );
    for legacy in [
        "browser_snapshot",
        "browser_click",
        "browser_navigate",
        "browser_run",
        "browser_context",
        "desktop_do",
        "desktop_elements",
        "desktop_screenshot",
    ] {
        assert!(
            !names.contains(&legacy),
            "{legacy} is a deprecated alias, not a published tool"
        );
    }
}

#[test]
fn ping_is_an_empty_result_and_unknown_methods_are_protocol_errors() {
    let mut s = Session::spawn();
    let pong = s.request("ping", json!({}));
    assert_eq!(
        pong["result"],
        json!({}),
        "ping result is empty for a legacy peer (2025 PingResult)"
    );

    let missing = s.request("no/such/method", json!({}));
    assert_eq!(missing["error"]["code"], json!(-32601));
    assert!(missing.get("result").is_none());
}

#[test]
fn unknown_tool_is_a_typed_protocol_error_and_the_session_survives() {
    let mut s = Session::spawn();
    let resp = s.request(
        "tools/call",
        json!({"name": "navigate", "arguments": {"url": "about:blank"}}),
    );
    // MCP 2025-11-25/2026-07-28: unknown tool is a protocol error; the
    // typed reason rides in error.data for self-correction.
    assert_eq!(
        resp["error"]["code"],
        json!(-32602),
        "unknown tool must be a -32602 protocol error: {resp}"
    );
    assert_eq!(resp["error"]["data"]["code"].as_str(), Some("invalid_args"));
    assert_eq!(
        resp["error"]["data"]["reason"].as_str(),
        Some("unknown_tool")
    );
    let msg = resp["error"]["message"].as_str().unwrap_or("");
    assert!(
        msg.contains("browser_") && msg.contains("desktop_"),
        "{msg}"
    );

    let pong = s.request("ping", json!({}));
    assert_eq!(
        pong["result"],
        json!({}),
        "legacy ping answers the empty 2025 PingResult: {pong}"
    );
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
        Some(NEW_TOOLS.len())
    );

    let refused = s.request(
        "tools/list",
        json!({"_meta": {"io.modelcontextprotocol/protocolVersion": "1999-01-01"}}),
    );
    assert_eq!(refused["error"]["code"], json!(-32022));
    let supported = refused["error"]["data"]["supported"]
        .as_array()
        .expect("supported versions");
    assert_eq!(supported.len(), 4);
    assert!(supported.contains(&json!("2024-11-05")));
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

/// A 2024-11-05 peer gets its own version echoed (not the latest legacy),
/// the tolerant nine-tool list with no modern markers, and no legacy aliases.
#[test]
fn legacy_2024_peer_is_echoed_and_keeps_tolerant_shapes() {
    let mut s = Session::spawn();
    let init = s.request(
        "initialize",
        json!({"protocolVersion": "2024-11-05", "capabilities": {},
               "clientInfo": {"name": "probe", "version": "0"}}),
    );
    let result = init.get("result").expect("2024 initialize result");
    assert_eq!(
        result.get("protocolVersion").and_then(|v| v.as_str()),
        Some("2024-11-05")
    );
    assert!(
        result.get("resultType").is_none(),
        "a 2024 initialize must not carry modern markers: {result}"
    );

    let tools = s.list_tools();
    assert_eq!(tools.len(), NEW_TOOLS.len());
    for t in &tools {
        assert!(
            t["inputSchema"].get("anyOf").is_none() && t["inputSchema"].get("allOf").is_none(),
            "a legacy tools/list must stay tolerant: {}",
            t["name"]
        );
    }

    for removed in ["browser_snapshot", "desktop_do"] {
        let resp = s.request("tools/call", json!({"name": removed, "arguments": {}}));
        assert_eq!(
            resp["error"]["code"],
            json!(-32602),
            "{removed} must not route for a 2024 peer: {resp}"
        );
        assert_eq!(
            resp["error"]["data"]["reason"].as_str(),
            Some("unknown_tool"),
            "{resp}"
        );
    }
}

/// A 2026-07-28 peer gets strict per-discriminator required branches in its
/// tools/list; the same session's legacy list (no modern marker) does not.
#[test]
fn modern_tools_list_carries_strict_discriminators_legacy_list_does_not() {
    let mut s = Session::spawn();
    let legacy = s.request("tools/list", json!({}));
    let legacy_tools = legacy["result"]["tools"].as_array().expect("legacy tools");
    let legacy_act = tool(legacy_tools, "browser_act");
    assert!(
        legacy_act["inputSchema"].get("anyOf").is_none(),
        "{legacy_act:?}"
    );

    let modern = s.request(
        "tools/list",
        json!({"_meta": {"io.modelcontextprotocol/protocolVersion": "2026-07-28"}}),
    );
    let modern_tools = modern["result"]["tools"].as_array().expect("modern tools");
    assert_eq!(modern_tools.len(), NEW_TOOLS.len());
    let branches = tool(modern_tools, "browser_act")["inputSchema"]["anyOf"]
        .as_array()
        .expect("browser_act modern anyOf");
    let required_sets: Vec<Vec<&str>> = branches
        .iter()
        .filter_map(|b| {
            b["required"]
                .as_array()
                .map(|keys| keys.iter().filter_map(Value::as_str).collect())
        })
        .collect();
    assert!(
        required_sets.contains(&vec!["action"]) && required_sets.contains(&vec!["steps"]),
        "browser_act branches must require action or steps: {branches:?}"
    );
    let session = tool(modern_tools, "browser_session");
    assert_eq!(
        session["inputSchema"]["allOf"][0]["then"]["required"],
        json!(["confirm"]),
        "attach must require confirm in the modern schema: {session:?}"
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
    assert_eq!(versions.len(), 4);
    assert!(versions.contains(&json!("2024-11-05")));
    assert!(versions.contains(&json!("2026-07-28")));
}
