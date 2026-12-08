//! MCP 2026-07-28 conformance, driven through the shipped stdio binary.
//!
//! Every test speaks NDJSON-RPC to spawn's real hand process. No handler is
//! called in-process: a green result here means the endpoint behaved that way.

mod common;

use common::Session;
use serde_json::{json, Value};

fn modern_meta() -> Value {
    json!({
        "io.modelcontextprotocol/protocolVersion": "2026-07-28",
        "io.modelcontextprotocol/clientCapabilities": {},
        "io.modelcontextprotocol/clientInfo": {"name": "conformance", "version": "1"}
    })
}

/// Basic > Messages > General fields > _meta, per-request protocol fields:
/// "fields marked as required MUST be included on every request ... A request
/// missing any required field is malformed; the server MUST reject it with
/// JSON-RPC error code -32602 (Invalid params)."
#[test]
fn modern_request_without_client_capabilities_is_invalid_params() {
    let mut s = Session::spawn_no_handshake();
    let bad = s.request(
        "tools/list",
        json!({"_meta": {"io.modelcontextprotocol/protocolVersion": "2026-07-28"}}),
    );
    assert_eq!(
        bad["error"]["code"], json!(-32602),
        "a 2026-07-28 request missing clientCapabilities must be -32602: {bad}"
    );
    assert_eq!(
        bad["error"]["data"]["missing"].as_str(),
        Some("io.modelcontextprotocol/clientCapabilities"),
        "the refusal must name the missing field: {bad}"
    );
    assert!(bad.get("result").is_none(), "a malformed request has no result: {bad}");

    let good = s.request("tools/list", json!({"_meta": modern_meta()}));
    assert_eq!(good["result"]["resultType"].as_str(), Some("complete"));
}

/// Basic > Messages > General fields > per-response protocol fields: servers
/// SHOULD include io.modelcontextprotocol/serverInfo in every result's _meta,
/// so a stateless client never needs connection state to identify it.
#[test]
fn modern_results_identify_the_server_in_result_meta() {
    let mut s = Session::spawn_no_handshake();
    for method in [
        "tools/list",
        "server/discover",
        "skills/list",
        "resources/list",
    ] {
        let resp = s.request(method, json!({"_meta": modern_meta()}));
        assert_eq!(
            resp["result"]["_meta"]["io.modelcontextprotocol/serverInfo"]["name"].as_str(),
            Some("hand"),
            "{method} result must identify the server in _meta: {resp}"
        );
    }
    let call = s.request(
        "tools/call",
        json!({"name": "desktop_cursor", "arguments": {}, "_meta": modern_meta()}),
    );
    assert_eq!(
        call["result"]["_meta"]["io.modelcontextprotocol/serverInfo"]["name"].as_str(),
        Some("hand"),
        "tools/call result must identify the server in _meta: {call}"
    );
}

/// Basic > Patterns > Subscriptions: the server MUST send
/// notifications/subscriptions/acknowledged first, carrying the request id
/// as io.modelcontextprotocol/subscriptionId, and MUST NOT send notification
/// types the client did not request. Cancellation ends the stream with a
/// graceful completion result.
#[test]
fn subscriptions_listen_acknowledges_first_and_closes_on_cancel() {
    let mut s = Session::spawn_no_handshake();
    s.send(&json!({
        "jsonrpc": "2.0", "id": 7, "method": "subscriptions/listen",
        "params": {
            "_meta": modern_meta(),
            "notifications": {
                "toolsListChanged": true,
                "resourceSubscriptions": ["skill://routing/SKILL.md"]
            }
        }
    }));
    let ack = s.recv();
    assert_eq!(
        ack["method"].as_str(),
        Some("notifications/subscriptions/acknowledged"),
        "the first frame must be the subscription acknowledgement: {ack}"
    );
    assert_eq!(
        ack["params"]["_meta"]["io.modelcontextprotocol/subscriptionId"], json!(7),
        "acknowledgement must carry the request id: {ack}"
    );
    let granted = ack["params"]["notifications"].as_object().expect("ack filter");
    for key in granted.keys() {
        assert!(
            key == "toolsListChanged" || key == "resourceSubscriptions",
            "unrequested notification type {key} in acknowledgement: {ack}"
        );
    }

    s.send(&json!({
        "jsonrpc": "2.0", "method": "notifications/cancelled",
        "params": {"requestId": 7, "reason": "test done"}
    }));
    let done = s.recv();
    assert_eq!(done["id"], json!(7), "graceful closure answers the listen id: {done}");
    assert_eq!(done["result"]["resultType"].as_str(), Some("complete"));
    assert_eq!(done["result"]["_meta"]["io.modelcontextprotocol/subscriptionId"], json!(7));
}

/// Basic > Statelessness: "Servers MUST NOT rely on prior requests over the
/// same connection to establish context (e.g., capabilities, protocol
/// version, client identity). Every request supplies this metadata in its
/// _meta field." A legacy initialize must never make later requests modern.
#[test]
fn initialize_never_makes_a_later_request_modern() {
    let mut s = Session::spawn_no_handshake();
    let init = s.request(
        "initialize",
        json!({"protocolVersion": "2026-07-28", "capabilities": {},
               "clientInfo": {"name": "stateless-probe", "version": "1"}}),
    );
    assert_eq!(
        init["result"]["protocolVersion"].as_str(),
        Some("2025-11-25"),
        "the handshake is legacy-only; it cannot negotiate a modern revision: {init}"
    );
    let plain = s.request("tools/list", json!({}));
    assert!(
        plain["result"].get("resultType").is_none(),
        "no per-request _meta means no inherited modern context: {plain}"
    );
    let modern = s.request("tools/list", json!({"_meta": modern_meta()}));
    assert_eq!(modern["result"]["resultType"].as_str(), Some("complete"));
}
