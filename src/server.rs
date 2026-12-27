use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::sync::{mpsc, Mutex, Semaphore};
use tokio::task::JoinHandle;

use crate::catalog::{self};
use crate::surface;

include!(concat!(env!("OUT_DIR"), "/skills.rs"));

const LEGACY_0: &str = "2024-11-05";
const LEGACY_1: &str = "2025-06-18";
const LEGACY_2: &str = "2025-11-25";
const LATEST_LEGACY: &str = "2025-11-25";
const MODERN: &str = "2026-07-28";
const SUPPORTED: [&str; 4] = [LEGACY_0, LEGACY_1, LEGACY_2, MODERN];

/// Measured logical cores (system signal for slots/budget priors).
fn available_cores() -> usize {
    std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(1)
        .max(1)
}

fn slots_from(cores: usize, env_override: Option<usize>, per_core_div: usize, hi: usize) -> usize {
    if let Some(n) = env_override.filter(|n| *n > 0) {
        return n;
    }
    (cores / per_core_div.max(1)).clamp(1, hi.max(1))
}

fn env_usize(key: &str) -> Option<usize> {
    std::env::var(key)
        .ok()
        .and_then(|v| v.trim().parse::<usize>().ok())
}

pub(crate) fn derived_browser_slots() -> usize {
    slots_from(available_cores(), env_usize("HAND_BROWSER_CALLS"), 2, 16)
}

pub(crate) fn derived_desktop_slots() -> usize {
    slots_from(available_cores(), env_usize("HAND_DESKTOP_CALLS"), 1, 32)
}

/// C60/C61/K13 budget derivation, measured PER TOOL: the default for
/// one tool comes from the EMA of that same tool's completed durations
/// (four times its typical call), never from other tools' latencies —
/// a fast `eval` must not shrink the `launch` budget into timeouts.
/// Before a tool's first measurement the prior scales with measured
/// cores. The env channel overrides the derived default only; an
/// agent `_budgetMs` is capped at AGENT_BUDGET_MS_CEILING.
fn derived_budget_default_ms(
    ema_ms: Option<u64>,
    env_override: Option<u64>,
    cores: usize,
) -> (u64, &'static str) {
    if let Some(ms) = env_override.filter(|n| *n > 0) {
        return (ms, "env");
    }
    if let Some(ema) = ema_ms.filter(|n| *n > 0) {
        return (ema.saturating_mul(4).max(cores as u64 * 250), "derived");
    }
    (cores as u64 * 5000, "derived")
}

fn budget_floor_ms(ema_ms: Option<u64>, cores: usize) -> u64 {
    match ema_ms.filter(|n| *n > 0) {
        Some(ema) => ema.saturating_mul(2).max(cores as u64 * 125),
        None => cores as u64 * 1250,
    }
}

// Pinned at 900000: the take_budget unit test requires 900_000 accepted.
const AGENT_BUDGET_MS_CEILING: u64 = 900_000;
// Desktop derived band mirrors the serve drain: 8x job EMA, 2s..120s.
const DESKTOP_BUDGET_MIN_MS: u64 = 2_000;
const DESKTOP_BUDGET_MAX_MS: u64 = 120_000;
// spawn_blocking cannot be killed; 30s to finish, then abandon.
const DESKTOP_CLEANUP_GRACE: Duration = Duration::from_secs(30);

static DESKTOP_JOB_EMA_MS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

fn desktop_derived_budget_ms(ema_ms: u64) -> u64 {
    if ema_ms == 0 {
        (available_cores() as u64 * 5000).clamp(DESKTOP_BUDGET_MIN_MS, DESKTOP_BUDGET_MAX_MS)
    } else {
        (ema_ms.saturating_mul(8)).clamp(DESKTOP_BUDGET_MIN_MS, DESKTOP_BUDGET_MAX_MS)
    }
}

fn budget_ema_update(old: u64, sample_ms: u64) -> u64 {
    if old == 0 {
        sample_ms
    } else {
        old.saturating_mul(3).saturating_add(sample_ms) / 4
    }
}

const SHUTDOWN_GRACE: Duration = Duration::from_secs(2);

static WRITER_FLUSH_EMA_MS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
static CLOSE_EMA_MS: [std::sync::atomic::AtomicU64; 2] = [
    std::sync::atomic::AtomicU64::new(0),
    std::sync::atomic::AtomicU64::new(0),
];
static CTX_CLOSE_EMA_MS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
static CLEANUP_EMA_MS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
static ABORT_SETTLE_EMA_MS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

fn note_teardown(slot: &std::sync::atomic::AtomicU64, ms: u64) {
    use std::sync::atomic::Ordering::Relaxed;
    let old = slot.load(Relaxed);
    slot.store(budget_ema_update(old, ms), Relaxed);
}

fn teardown_grace(ema_ms: u64, legacy: Duration, lo_ms: u64, hi_ms: u64) -> Duration {
    if ema_ms == 0 {
        legacy
    } else {
        Duration::from_millis((ema_ms.saturating_mul(4)).clamp(lo_ms, hi_ms))
    }
}

/// C63: writer-flush grace from measured flush latency.
pub fn shutdown_grace() -> Duration {
    teardown_grace(
        WRITER_FLUSH_EMA_MS.load(std::sync::atomic::Ordering::Relaxed),
        SHUTDOWN_GRACE,
        500,
        10_000,
    )
}

/// C64: engine-cleanup join grace from measured cleanup latency.
pub fn engine_cleanup_grace() -> Duration {
    teardown_grace(
        CLEANUP_EMA_MS.load(std::sync::atomic::Ordering::Relaxed),
        ENGINE_CLEANUP_GRACE,
        5_000,
        120_000,
    )
}

fn close_ema_slot() -> usize {
    let info = browser_engine::backend_info();
    let name = info
        .get("backend")
        .and_then(|v| v.as_str())
        .unwrap_or_default();
    if name.to_ascii_lowercase().contains("obscura") {
        1
    } else {
        0
    }
}

/// C68: per-backend browser-close grace from measured close RTT.
pub fn browser_close_grace() -> Duration {
    let slot = close_ema_slot();
    teardown_grace(
        CLOSE_EMA_MS[slot].load(std::sync::atomic::Ordering::Relaxed),
        BROWSER_CLOSE_GRACE,
        5_000,
        120_000,
    )
}

/// C65: owned EOF drain grace from measured close latency.
pub fn eof_drain_owned() -> Duration {
    let slot = close_ema_slot();
    teardown_grace(
        CLOSE_EMA_MS[slot].load(std::sync::atomic::Ordering::Relaxed),
        EOF_DRAIN_OWNED,
        2_000,
        60_000,
    )
}

/// C66: attached drain grace. Externally owned engines are never
/// killed on our say-so: the floor stays at the legacy 30s and the
/// grace only grows with measured close latency.
pub fn eof_drain_attached() -> Duration {
    let slot = close_ema_slot();
    let ema = CLOSE_EMA_MS[slot].load(std::sync::atomic::Ordering::Relaxed);
    if ema == 0 {
        EOF_DRAIN_ATTACHED
    } else {
        Duration::from_millis((ema.saturating_mul(8)).clamp(30_000, 300_000))
    }
}

/// C67: abort-settle grace from measured abort-confirm latency.
pub fn abort_settle() -> Duration {
    teardown_grace(
        ABORT_SETTLE_EMA_MS.load(std::sync::atomic::Ordering::Relaxed),
        ABORT_SETTLE,
        250,
        10_000,
    )
}

/// C69: context-dispose grace from measured dispose latency.
pub fn context_close_grace() -> Duration {
    teardown_grace(
        CTX_CLOSE_EMA_MS.load(std::sync::atomic::Ordering::Relaxed),
        CONTEXT_CLOSE_GRACE,
        2_000,
        60_000,
    )
}

const ENGINE_CLEANUP_GRACE: Duration = Duration::from_secs(30);

const EOF_DRAIN_OWNED: Duration = Duration::from_secs(5);
const EOF_DRAIN_ATTACHED: Duration = Duration::from_secs(30);

const ABORT_SETTLE: Duration = Duration::from_secs(1);

const BROWSER_CLOSE_GRACE: Duration = Duration::from_secs(30);

const CONTEXT_CLOSE_GRACE: Duration = Duration::from_secs(10);

fn id_key(id: &Value) -> String {
    serde_json::to_string(id).unwrap_or_default()
}

fn platform_name() -> &'static str {
    if cfg!(target_arch = "x86_64") {
        "windows-x64"
    } else {
        "windows"
    }
}

fn server_info() -> Value {
    json!({
        "name": "hand",
        "title": "hand",
        "version": env!("CARGO_PKG_VERSION"),
        "platform": platform_name(),
        "engines": {
            "browser": browser_engine::engine_info(),
            "desktop": desktop_engine::provenance(),
        },
        "count": surface::NEW_TOOLS.len(),
        "isolatedContexts": browser_engine::contexts::capability_info()["isolatedContexts"].clone(),
    })
}

const INSTRUCTIONS_BUDGET: usize = 4096;

fn truncate_utf8(s: &str, max: usize) -> &str {
    if s.len() <= max {
        return s;
    }
    let mut end = max;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}

fn custom_instructions() -> Option<String> {
    let text = desktop_engine::prefs::custom_instructions();
    (!text.trim().is_empty()).then_some(text)
}

fn append_custom_instructions(text: String) -> String {
    let custom = custom_instructions();
    instructions_with_custom(text, custom.as_deref())
}

fn instructions_with_custom(mut text: String, custom: Option<&str>) -> String {
    let Some(custom) = custom.map(str::trim).filter(|s| !s.is_empty()) else {
        return truncate_utf8(&text, INSTRUCTIONS_BUDGET).to_string();
    };
    let suffix = format!("\nCustom instructions: {custom}");
    if text.len() + suffix.len() <= INSTRUCTIONS_BUDGET {
        text.push_str(&suffix);
        return text;
    }
    // Drop only the droppable example tail to make room for persistent custom
    // guidance: the parameter index and all protocol rules stay intact.
    const EXTRA_EXAMPLES: &str = " Desktop: desktop_observe{mode:\"windows\"} -> hwnd/dwm_rect, then desktop_shot by plain title string; desktop_act{target:\"<title>\",actions:[{...}]}.\n";
    let core_len = text
        .strip_suffix(EXTRA_EXAMPLES)
        .map(|core| core.len())
        .unwrap_or(text.len());
    let budget = INSTRUCTIONS_BUDGET.saturating_sub(core_len);
    if budget == 0 {
        return truncate_utf8(&text, INSTRUCTIONS_BUDGET).to_string();
    }
    text.truncate(core_len);
    text.push_str(truncate_utf8(&suffix, budget));
    text
}

fn instructions() -> String {
    let mut text = String::from(
        "hand is a standalone MCP server. Browser: start with browser_observe for eN pseudo-eye refs; refs die on navigation and stale refs fail typed. Desktop: select one named window; never the foreground window, activation, pointer or clipboard. Presence: owner-present -> strict zero-steal; AFK -> input flags; owner input aborts via default interrupt_on:[\"input\"]. Errors are typed tool results, not protocol errors. Unknown tools return a -32602 protocol error whose data carries the typed reason. Cancel or budget expiry: outcome:unknown, retry:unsafe. Verification is separate from delivery. No telemetry or upload. Browser _budgetMs: any positive integer ms up to 900000; default derived from measured call latency unless HAND_TOOL_BUDGET_MS (or GLADIUS_TOOL_BUDGET_MS) override set; desktop derived 2s..120s from measured job latency.\nParameters (required | [optional]):\n",
    );
    let catalog = catalog::combined_list();
    let Some(tools) = catalog["tools"].as_array() else {
        return append_custom_instructions(text);
    };
    for tool in tools {
        let Some(name) = tool["name"].as_str() else {
            continue;
        };
        let schema = &tool["inputSchema"];
        let required: Vec<&str> = schema["required"]
            .as_array()
            .map(|keys| keys.iter().filter_map(|k| k.as_str()).collect())
            .unwrap_or_default();
        let optional: Vec<&str> = schema["properties"]
            .as_object()
            .map(|props| {
                props
                    .keys()
                    .map(String::as_str)
                    .filter(|key| !required.contains(key))
                    .collect()
            })
            .unwrap_or_default();
        let aliased = schema["properties"]["selector"].is_object()
            && schema["properties"]["element"].is_object();
        let render = |keys: &[&str]| -> Vec<String> {
            let mut out = Vec::new();
            let mut alias_emitted = false;
            for key in keys {
                if aliased && (*key == "element" || *key == "selector") {
                    if !alias_emitted {
                        out.push("element|selector".to_string());
                        alias_emitted = true;
                    }
                } else {
                    out.push((*key).to_string());
                }
            }
            out
        };
        let req = render(&required);
        let opt = render(&optional);
        text.push_str(name);
        text.push(':');
        text.push_str(&req.join(","));
        if !opt.is_empty() {
            text.push('[');
            text.push_str(&opt.join(","));
            text.push(']');
        }
        text.push('\n');
    }
    text.push_str(
        "Examples: desktop_shot{target:\"Notepad\",region:[100,100,500,400]} — region is [x1,y1,x2,y2] screen-px corners, NOT browser clip{x,y,width,height} viewport CSS px. Browser: browser_observe{} -> eN refs, then browser_act{action:\"click\",target:\"e3\"}. Desktop: desktop_observe{mode:\"windows\"} -> hwnd/dwm_rect, then desktop_shot by plain title string; desktop_act{target:\"<title>\",actions:[{...}]}.\n",
    );
    append_custom_instructions(text)
}

fn handshake_result(params: &Value) -> Value {
    let requested = params.get("protocolVersion").and_then(|v| v.as_str());
    let echo = requested
        .filter(|v| SUPPORTED.contains(v))
        .unwrap_or(LATEST_LEGACY);
    json!({
        "protocolVersion": echo,
        "capabilities": {"tools": {"listChanged": false}, "resources": {}, "prompts": {"listChanged": false}, "extensions": {"io.modelcontextprotocol/skills": {}}},
        "serverInfo": server_info(),
        "instructions": instructions(),
    })
}

fn add_cache_hints(result: &mut Value, ttl_ms: u64) {
    if let Some(obj) = result.as_object_mut() {
        obj.insert("ttlMs".to_string(), json!(ttl_ms));
        obj.insert("cacheScope".to_string(), json!("private"));
    }
}

fn discover_result(modern: bool) -> Value {
    let mut result = json!({
        "supportedVersions": SUPPORTED,
        "capabilities": {"tools": {"listChanged": false}, "resources": {}, "prompts": {"listChanged": false}, "extensions": {"io.modelcontextprotocol/skills": {}}},
        "serverInfo": server_info(),
        "instructions": instructions(),
        "resultType": "complete",
    });
    if modern {
        add_cache_hints(&mut result, 0);
    }
    result
}

fn result_frame(id: &Value, result: Value) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "result": result})
}

fn error_frame(id: &Value, code: i64, message: &str) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message}})
}

fn error_frame_data(id: &Value, code: i64, message: &str, data: Value) -> Value {
    json!({"jsonrpc": "2.0", "id": id,
        "error": {"code": code, "message": message, "data": data}})
}

fn add_server_meta(result: &mut Value) {
    if let Some(obj) = result.as_object_mut() {
        let meta = obj.entry("_meta".to_string()).or_insert_with(|| json!({}));
        if let Some(m) = meta.as_object_mut() {
            m.entry("io.modelcontextprotocol/serverInfo".to_string())
                .or_insert_with(|| json!({"name": "hand", "version": env!("CARGO_PKG_VERSION")}));
        }
    }
}

fn tool_result_frame(id: &Value, mut body: Value, modern: bool) -> Value {
    if modern {
        if let Some(obj) = body.as_object_mut() {
            obj.insert("resultType".to_string(), json!("complete"));
        }
        add_server_meta(&mut body);
    }
    result_frame(id, body)
}

fn budget_timeout_envelope(
    tool: &str,
    budget: Duration,
    budget_source: &str,
    limit: usize,
) -> Value {
    browser_engine::typed_error(
        &format!(
            "{tool}: call exceeded its total budget of {} ms (source {budget_source}) and is NOT stopped; no result is \
             returned. An action it had already sent may still be delivered, its late result is \
             discarded, and cleanup it runs may still run. The outcome is UNKNOWN: do not retry \
             unless you can verify the state or know the call is read-only, because a retry can \
             duplicate an action that is still in flight. It keeps one of the {limit} \
             browser slots until it actually ends, so a new call can be refused as busy until \
             then. Raise `_budgetMs` for a legitimately long call",
            budget.as_millis()
        ),
        json!({"code": "timeout", "reason": "budget_exceeded", "tool": tool,
               "budgetMs": budget.as_millis() as u64, "budgetSource": budget_source,
               "stopped": false, "outcome": "unknown", "retry": "unsafe",
               "sideEffects": "may_still_land",
               "slots": {"limit": limit, "heldByThisCall": true}}),
    )
}

fn cancelled_envelope(tool: &str, limit: usize) -> Value {
    browser_engine::typed_error(
        &format!(
            "{tool}: cancellation acknowledged (notifications/cancelled), but the call is NOT \
             stopped; its late result is discarded. An action it had already sent may still be \
             delivered, and cleanup it runs may still run. The outcome is UNKNOWN: do not retry \
             unless you can verify the state or know the call is read-only, because a retry can \
             duplicate an action that is still in flight. It keeps one of the {limit} \
             browser slots until the call actually ends (that is when the slot frees), so a new \
             call can be refused as busy until then"
        ),
        json!({"code": "cancelled", "reason": "client_cancelled", "tool": tool,
               "stopped": false, "outcome": "unknown", "retry": "unsafe",
               "sideEffects": "may_still_land",
               "slots": {"limit": limit, "heldByThisCall": true}}),
    )
}

fn busy_envelope(domain: &str, limit: usize, available: usize) -> Value {
    let in_flight = limit.saturating_sub(available);
    browser_engine::typed_error(
        &format!(
            "hand: {in_flight} of {limit} {domain} slots are in use and this call could not be \
             admitted, so it was not started and retrying it cannot duplicate anything. A \
             timed-out or cancelled call keeps its slot until its engine work actually ends \
             (which may still deliver an action); wait for a slot to free, then retry"
        ),
        json!({"code": "busy", "reason": "concurrency_limit", "domain": domain,
               "limit": limit, "inFlight": in_flight, "available": available,
               "started": false, "outcome": "not_started", "retry": "safe"}),
    )
}

fn engine_failure_envelope(tool: &str, panicked: bool) -> Value {
    let what = if panicked { "panicked" } else { "was aborted" };
    browser_engine::typed_error(
        &format!(
            "{tool}: the browser engine task {what}; the call's outcome is UNKNOWN and nothing \
             is retried. An action it had already sent may have landed: do not retry unless you \
             can verify the state"
        ),
        json!({"code": "error",
               "reason": if panicked { "engine_panic" } else { "engine_aborted" },
               "tool": tool, "outcome": "unknown", "retry": "unsafe",
               "sideEffects": "may_have_landed"}),
    )
}

fn desktop_worker_failure_envelope(tool: &str, panicked: bool) -> Value {
    let what = if panicked { "panicked" } else { "was aborted" };
    browser_engine::typed_error(
        &format!(
            "desktop_{tool}: the desktop worker task {what}; the call's outcome is UNKNOWN \
             and nothing is retried. An action it had already sent may have landed: do not \
             retry unless you can verify the state"
        ),
        json!({"code": "error",
               "reason": if panicked { "desktop_worker_panic" } else { "desktop_worker_aborted" },
               "tool": tool, "outcome": "unknown", "retry": "unsafe",
               "sideEffects": "may_have_landed"}),
    )
}

fn desktop_budget_timeout_envelope(
    tool: &str,
    budget: Duration,
    budget_source: &str,
    limit: usize,
) -> Value {
    browser_engine::typed_error(
        &format!(
            "desktop_{tool}: call exceeded its total budget of {} ms (source {budget_source}) \
             and is NOT stopped; no result is returned. The blocking job cannot be killed, so \
             an action it already sent may still land and its late result is discarded. The \
             outcome is UNKNOWN: do not retry unless you can verify the state or know the call \
             is read-only, because a retry can duplicate an action still in flight. It keeps \
             one of the {limit} desktop slots until the job actually ends or the cleanup grace \
             expires. Raise `_budgetMs` for a legitimately long call",
            budget.as_millis()
        ),
        json!({"code": "timeout", "reason": "budget_timeout", "tool": tool,
               "budgetMs": budget.as_millis() as u64, "budgetSource": budget_source,
               "stopped": false, "outcome": "unknown", "retry": "unsafe",
               "sideEffects": "may_still_land",
               "slots": {"limit": limit, "heldByThisCall": true}}),
    )
}

fn desktop_no_response_envelope(tool: &str) -> Value {
    browser_engine::typed_error(
        &format!(
            "desktop_{tool}: the desktop worker produced no response and hand did not cancel \
             this id; the outcome is UNKNOWN, never success (nothing is retried). Do not retry \
             unless you can verify the state: an action it had already delivered may have landed"
        ),
        json!({"code": "error", "reason": "no_response", "tool": tool,
               "outcome": "unknown", "retry": "unsafe",
               "sideEffects": "may_have_landed"}),
    )
}

fn launch_arg_hint(arg: &str) -> (String, String) {
    match arg {
        "backend" => (
            "backend: obscura|chromium|attach".to_string(),
            "{\"action\":\"launch\",\"backend\":\"chromium\"}".to_string(),
        ),
        "caps" => (
            "caps: \"render\" | \"dom-only\"".to_string(),
            "{\"action\":\"launch\",\"caps\":\"render\"}".to_string(),
        ),
        "allowPrivateNetwork" | "allowFileAccess" | "headed" | "gpu" | "mute"
        | "sitePerProcess" | "obscuraStealth" | "obscuraObeyRobots" | "obscuraVerbose" => (
            format!("{arg}: boolean true | false"),
            format!("{{\"action\":\"launch\",\"{arg}\":true}}"),
        ),
        "startupTimeoutMs" | "retries" | "obscuraWorkers" | "obscuraMaxConnections" => (
            format!("{arg}: non-negative integer"),
            format!("{{\"action\":\"launch\",\"{arg}\":1}}"),
        ),
        "obscuraUserAgent" | "obscuraProxy" | "obscuraStorageDir" => (
            format!("{arg}: string"),
            format!("{{\"action\":\"launch\",\"{arg}\":\"value\"}}"),
        ),
        "obscuraFontDirs" => (
            "obscuraFontDirs: array of strings".to_string(),
            "{\"action\":\"launch\",\"obscuraFontDirs\":[\"C:/Windows/Fonts\"]}".to_string(),
        ),
        "viewport" => (
            "viewport: {\"width\":positive integer,\"height\":positive integer,\"deviceScaleFactor\"?:positive number,\"mobile\"?:boolean}".to_string(),
            "{\"action\":\"launch\",\"viewport\":{\"width\":1280,\"height\":720}}".to_string(),
        ),
        _ => (
            "browser_session launch argument must match its input schema".to_string(),
            "{\"action\":\"launch\"}".to_string(),
        ),
    }
}

fn resolve_bad_value_hint(called: &str, prose: &str) -> (String, String) {
    if prose.contains("arguments must be an object") {
        return (
            "arguments must be a JSON object".to_string(),
            "{}".to_string(),
        );
    }
    match called {
        "browser_session" => (
            "action: launch|attach|detach|close|tab|context|viewport; action \"tab\" takes subAction: list|new|select|close".to_string(),
            if prose.contains("unknown action") {
                "{\"action\":\"tab\",\"subAction\":\"new\"}".to_string()
            } else {
                "{\"action\":\"launch\"}".to_string()
            },
        ),
        "browser_act" => (
            "action: goto|click|type|eval|hover|select|key|upload|drag|drop|wheel|form|download|cdp|clipboard|storage|dialog|navigate|emulate_media|run|wait (or steps[] for a batch)".to_string(),
            "{\"action\":\"goto\",\"url\":\"https://example.com\"}".to_string(),
        ),
        "browser_observe" => (
            "mode: ax|find|targets|layout|network|console|fetch|audit|metrics|assert|assert_layout|hit (mode=find needs exactly one of text or regex)".to_string(),
            "{\"mode\":\"find\",\"text\":\"Sign in\"}".to_string(),
        ),
        "browser_shot" => (
            "mode: screenshot|baseline|trace".to_string(),
            "{\"mode\":\"screenshot\"}".to_string(),
        ),
        "desktop_observe" => (
            "mode: tree|windows|cursor|ocr|assert_layout|screen".to_string(),
            "{\"mode\":\"windows\"}".to_string(),
        ),
        "desktop_act" => (
            "action: burst (with actions[] items like {\"type\":\"type\",\"text\":\"hello\"}) | window (with subAction: move|resize|minimize|maximize|restore|close|topmost|focus)".to_string(),
            "{\"actions\":[{\"type\":\"type\",\"text\":\"hello\"}]}".to_string(),
        ),
        "desktop_shot" => (
            "mode: screenshot|diff|record".to_string(),
            "{\"mode\":\"screenshot\"}".to_string(),
        ),
        "desktop_session" => (
            "action: focus|launch|pin|unpin|status|watch|unwatch|instructions|memory_reset|clear_overlay"
                .to_string(),
            "{\"action\":\"focus\"}".to_string(),
        ),
        _ => (
            "arguments must match the tool's input schema".to_string(),
            "{}".to_string(),
        ),
    }
}

fn edit_distance(a: &str, b: &str) -> usize {
    let a: Vec<char> = a.chars().collect();
    let b: Vec<char> = b.chars().collect();
    let mut prev: Vec<usize> = (0..=b.len()).collect();
    let mut cur = vec![0usize; b.len() + 1];
    for (i, ca) in a.iter().enumerate() {
        cur[0] = i + 1;
        for (j, cb) in b.iter().enumerate() {
            let cost = usize::from(ca != cb);
            cur[j + 1] = (prev[j + 1] + 1).min(cur[j] + 1).min(prev[j] + cost);
        }
        std::mem::swap(&mut prev, &mut cur);
    }
    prev[b.len()]
}

const LEGACY_REPLACEMENTS: &[(&str, &str)] = &[
    ("browser_navigate", "browser_act"),
    ("browser_snapshot", "browser_observe"),
    ("browser_screenshot", "browser_shot"),
    ("browser_click", "browser_act"),
    ("browser_type", "browser_act"),
    ("browser_evaluate", "browser_act"),
    ("browser_wait", "browser_act"),
    ("browser_wait_for", "browser_act"),
    ("browser_targets", "browser_observe"),
    ("browser_dialog", "browser_act"),
    ("browser_history", "browser_act"),
    ("browser_network", "browser_observe"),
    ("browser_console", "browser_observe"),
    ("browser_storage", "browser_act"),
    ("browser_tabs", "browser_session"),
    ("browser_viewport", "browser_session"),
    ("browser_select", "browser_act"),
    ("browser_hover", "browser_act"),
    ("browser_key", "browser_act"),
    ("browser_upload", "browser_act"),
    ("browser_layout", "browser_observe"),
    ("browser_assert_layout", "browser_observe"),
    ("browser_visual", "browser_shot"),
    ("browser_cdp", "browser_act"),
    ("browser_close", "browser_session"),
    ("browser_fetch_text", "browser_observe"),
    ("browser_context", "browser_session"),
    ("browser_wheel", "browser_act"),
    ("browser_drag", "browser_act"),
    ("browser_form", "browser_act"),
    ("browser_download", "browser_act"),
    ("browser_assert", "browser_observe"),
    ("browser_audit", "browser_observe"),
    ("browser_trace", "browser_shot"),
    ("browser_metrics", "browser_observe"),
    ("browser_run", "browser_act"),
    ("browser_clipboard", "browser_act"),
    ("desktop_screenshot", "desktop_shot"),
    ("desktop_diff", "desktop_shot"),
    ("desktop_list_windows", "desktop_observe"),
    ("desktop_window", "desktop_act"),
    ("desktop_do", "desktop_act"),
    ("desktop_wait", "desktop_act"),
    ("desktop_cursor", "desktop_observe"),
    ("desktop_elements", "desktop_observe"),
    ("desktop_assert_layout", "desktop_observe"),
    ("desktop_record", "desktop_shot"),
    ("desktop_text", "desktop_observe"),
];

fn nearest_tool_hint(name: &str) -> Option<String> {
    if let Some((_, target)) = LEGACY_REPLACEMENTS.iter().find(|(old, _)| *old == name) {
        return Some(format!("use tool {target}"));
    }
    let nearest = surface::NEW_TOOLS
        .iter()
        .min_by_key(|cand| (edit_distance(name, cand), *cand))?;
    Some(format!("use tool {nearest}"))
}

fn desktop_act_bad_actions_item(args: &Value) -> Option<Value> {
    let items = args.get("actions")?.as_array()?;
    let bad = items
        .iter()
        .find(|item| !item.as_object().is_some_and(|m| m.contains_key("type")))?;
    let got = match bad {
        Value::String(s) => format!("\"{s}\""),
        other => other.to_string(),
    };
    Some(browser_engine::typed_error(
        &format!(
            "desktop_act: each actions[] item must be an object with a \"type\" field like {{\"type\":\"type\",\"text\":\"hello\"}}, not a bare string or value without type; got {got}"
        ),
        json!({"code": "invalid_args", "reason": "bad_value", "tool": "desktop_act", "arg": "actions",
               "expected": "actions[] items are objects {\"type\":\"<action>\",\"text\":\"...\"} (e.g. {\"type\":\"type\",\"text\":\"hello\"}), not bare strings",
               "example": "{\"actions\":[{\"type\":\"type\",\"text\":\"hello\"}]}"}),
    ))
}

fn enrich_browser_observe_url_error(body: &mut Value) {
    let Some(sc) = body
        .get_mut("structuredContent")
        .and_then(Value::as_object_mut)
    else {
        return;
    };
    if sc.get("code").and_then(Value::as_str) != Some("invalid_args")
        || sc.get("reason").and_then(Value::as_str) != Some("unknown_arg")
        || sc.get("arg").and_then(Value::as_str) != Some("url")
    {
        return;
    }
    sc.insert(
        "expected".to_string(),
        json!("url is not a parameter of browser_observe (only mode=fetch accepts url); navigate with browser_act action:\"goto\""),
    );
    sc.insert(
        "example".to_string(),
        json!("{\"action\":\"goto\",\"url\":\"https://example.com\"}"),
    );
}

fn take_budget(args: &mut Value, ema_ms: Option<u64>) -> Result<(Duration, &'static str), Value> {
    let cores = available_cores();
    if let Some(v) = args.as_object_mut().and_then(|o| o.remove("_budgetMs")) {
        return match v.as_u64().filter(|ms| *ms > 0) {
            Some(ms) if ms <= AGENT_BUDGET_MS_CEILING => Ok((Duration::from_millis(ms), "agent")),
            _ => Err(browser_engine::typed_error(
                &format!(
                    "_budgetMs must be a positive integer number of milliseconds \
                     at or under the {} ms ceiling (effective derived floor is {} ms); got {v}",
                    AGENT_BUDGET_MS_CEILING,
                    budget_floor_ms(ema_ms, cores)
                ),
                json!({"code": "invalid_args", "reason": "budget_mismatch", "arg": "_budgetMs",
                       "budgetCeilingMs": AGENT_BUDGET_MS_CEILING,
                       "derivedFloorMs": budget_floor_ms(ema_ms, cores),
                       "expected": format!("_budgetMs: positive integer milliseconds <= {} (ceiling); omit it for the derived default", AGENT_BUDGET_MS_CEILING),
                       "example": "{\"_budgetMs\":60000}"}),
            )),
        };
    }
    let env = std::env::var("HAND_TOOL_BUDGET_MS")
        .ok()
        .or_else(|| std::env::var("GLADIUS_TOOL_BUDGET_MS").ok())
        .and_then(|v| v.trim().parse::<u64>().ok())
        .filter(|ms| *ms > 0);
    let (ms, source) = derived_budget_default_ms(ema_ms, env, cores);
    Ok((Duration::from_millis(ms), source))
}

fn launch_options_from_args(args: &Value) -> Result<browser_engine::LaunchOptions, Value> {
    let bad = |arg: &str, msg: String| {
        let (expected, example) = launch_arg_hint(arg);
        browser_engine::typed_error(
            &msg,
            json!({"code": "invalid_args", "reason": "bad_value", "tool": "browser_session", "arg": arg,
                   "expected": expected, "example": example}),
        )
    };
    let mut opts = browser_engine::LaunchOptions::default();
    if let Some(v) = args.get("backend") {
        match v.as_str() {
            Some(s) if matches!(s, "obscura" | "chromium" | "attach") => {
                opts.backend = Some(s.to_string());
            }
            _ => {
                return Err(bad(
                    "backend",
                    format!(
                    "browser_session launch: 'backend' must be obscura|chromium|attach, got {v}"
                ),
                ))
            }
        }
    }
    if let Some(v) = args.get("allowPrivateNetwork") {
        match v.as_bool() {
            Some(b) => opts.allow_private_network = Some(b),
            None => {
                return Err(bad(
                    "allowPrivateNetwork",
                    format!(
                        "browser_session launch: 'allowPrivateNetwork' must be a boolean, got {v}"
                    ),
                ))
            }
        }
    }
    if let Some(v) = args.get("allowFileAccess") {
        match v.as_bool() {
            Some(b) => opts.allow_file_access = Some(b),
            None => {
                return Err(bad(
                    "allowFileAccess",
                    format!("browser_session launch: 'allowFileAccess' must be a boolean, got {v}"),
                ))
            }
        }
    }
    if let Some(v) = args.get("caps") {
        match v.as_str() {
            Some(s) if matches!(s, "render" | "dom-only") => {
                opts.caps = Some(s.to_string());
            }
            _ => {
                return Err(bad(
                    "caps",
                    format!("browser_session launch: 'caps' must be render|dom-only, got {v}"),
                ))
            }
        }
    }
    if let Some(v) = args.get("startupTimeoutMs") {
        match v.as_u64() {
            Some(n) => opts.startup_timeout_ms = Some(n),
            None => {
                return Err(bad(
                    "startupTimeoutMs",
                    format!("browser_session launch: 'startupTimeoutMs' must be a non-negative integer, got {v}"),
                ))
            }
        }
    }
    if let Some(v) = args.get("retries") {
        match v.as_u64() {
            Some(n) => opts.retries = Some(n as usize),
            None => {
                return Err(bad(
                    "retries",
                    format!(
                        "browser_session launch: 'retries' must be a non-negative integer, got {v}"
                    ),
                ))
            }
        }
    }
    let bool_arg = |key: &str, slot: &mut Option<bool>| -> Result<(), Value> {
        if let Some(v) = args.get(key) {
            match v.as_bool() {
                Some(b) => *slot = Some(b),
                None => {
                    return Err(bad(
                        key,
                        format!("browser_session launch: '{key}' must be a boolean, got {v}"),
                    ))
                }
            }
        }
        Ok(())
    };
    bool_arg("headed", &mut opts.headed)?;
    bool_arg("gpu", &mut opts.gpu)?;
    bool_arg("mute", &mut opts.mute)?;
    bool_arg("sitePerProcess", &mut opts.site_per_process)?;
    bool_arg("obscuraStealth", &mut opts.obscura_stealth)?;
    bool_arg("obscuraObeyRobots", &mut opts.obscura_obey_robots)?;
    bool_arg("obscuraVerbose", &mut opts.obscura_verbose)?;
    let u32_arg = |key: &str, slot: &mut Option<u32>| -> Result<(), Value> {
        if let Some(v) = args.get(key) {
            match v.as_u64() {
                Some(n) => *slot = Some(n as u32),
                None => {
                    return Err(bad(
                        key,
                        format!(
                        "browser_session launch: '{key}' must be a non-negative integer, got {v}"
                    ),
                    ))
                }
            }
        }
        Ok(())
    };
    u32_arg("obscuraWorkers", &mut opts.obscura_workers)?;
    u32_arg("obscuraMaxConnections", &mut opts.obscura_max_connections)?;
    let str_arg = |key: &str, slot: &mut Option<String>| -> Result<(), Value> {
        if let Some(v) = args.get(key) {
            match v.as_str() {
                Some(s) => *slot = Some(s.to_string()),
                None => {
                    return Err(bad(
                        key,
                        format!("browser_session launch: '{key}' must be a string, got {v}"),
                    ))
                }
            }
        }
        Ok(())
    };
    str_arg("obscuraUserAgent", &mut opts.obscura_user_agent)?;
    str_arg("obscuraProxy", &mut opts.obscura_proxy)?;
    str_arg("obscuraStorageDir", &mut opts.obscura_storage_dir)?;
    if let Some(v) = args.get("obscuraFontDirs") {
        match v.as_array() {
            Some(a) => {
                let mut dirs = Vec::new();
                for item in a {
                    match item.as_str() {
                        Some(s) => dirs.push(s.to_string()),
                        None => {
                            return Err(bad(
                                "obscuraFontDirs",
                                format!("browser_session launch: 'obscuraFontDirs' must be an array of strings, got {v}"),
                            ))
                        }
                    }
                }
                opts.obscura_font_dirs = Some(dirs);
            }
            None => {
                return Err(bad(
                    "obscuraFontDirs",
                    format!("browser_session launch: 'obscuraFontDirs' must be an array of strings, got {v}"),
                ))
            }
        }
    }
    if let Some(vp) = args.get("viewport") {
        let dim = |k: &str| -> Result<u32, Value> {
            match vp.get(k).and_then(Value::as_i64) {
                Some(n) if n >= 1 && n <= i32::MAX as i64 => Ok(n as u32),
                _ => Err(bad(
                    "viewport",
                    format!(
                        "browser_session launch: 'viewport.{k}' must be a positive integer, got {}",
                        vp.get(k).cloned().unwrap_or(Value::Null)
                    ),
                )),
            }
        };
        let dsf = match vp.get("deviceScaleFactor") {
            None => None,
            Some(v) => match v.as_f64() {
                Some(d) if d > 0.0 => Some(d),
                _ => return Err(bad("viewport", format!("browser_session launch: 'viewport.deviceScaleFactor' must be a positive number, got {v}"))),
            },
        };
        let mobile = match vp.get("mobile") {
            None => None,
            Some(v) => match v.as_bool() {
                Some(b) => Some(b),
                None => {
                    return Err(bad(
                        "viewport",
                        format!(
                            "browser_session launch: 'viewport.mobile' must be a boolean, got {v}"
                        ),
                    ))
                }
            },
        };
        opts.viewport = Some(browser_engine::LaunchViewport {
            width: dim("width")?,
            height: dim("height")?,
            device_scale_factor: dsf,
            mobile,
        });
    }
    Ok(opts)
}

fn add_result_type(mut result: Value, modern: bool) -> Value {
    if modern {
        if let Some(obj) = result.as_object_mut() {
            obj.insert("resultType".to_string(), json!("complete"));
        }
    }
    result
}

fn static_content_meta(result: &mut Value, ttl_ms: u64) {
    if let Some(obj) = result.as_object_mut() {
        obj.insert("resultType".to_string(), json!("complete"));
        obj.insert("ttlMs".to_string(), json!(ttl_ms));
        obj.insert("cacheScope".to_string(), json!("private"));
    }
}

async fn modern_peer(state: &Arc<State>, requested: &Option<Value>) -> bool {
    requested.as_ref().and_then(|v| v.as_str()) == Some(MODERN)
        || state.negotiated_version.lock().await.as_deref() == Some(MODERN)
}

struct BrowserCall {
    tool: String,
    modern: bool,
    state: Mutex<CallState>,
}

#[derive(Default)]
struct CallState {
    cancelled: bool,
    emitted: bool,
}

struct DesktopCall {
    cancelled: AtomicBool,
}

struct EngineTask(JoinHandle<Value>);

impl EngineTask {
    fn spawn<F>(future: F) -> Self
    where
        F: std::future::Future<Output = Value> + Send + 'static,
    {
        Self(tokio::spawn(future))
    }

    fn abort(&self) {
        self.0.abort();
    }
}

impl Drop for EngineTask {
    fn drop(&mut self) {
        self.0.abort();
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum WorkerKind {
    Browser,
    Desktop,
}

struct WorkerTask {
    kind: WorkerKind,
    handle: JoinHandle<()>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum EngineKind {
    Owned,
    Attached,
}

impl EngineKind {
    fn of(info: &Value) -> Self {
        if info.get("cdpUrl").is_some() {
            Self::Attached
        } else {
            Self::Owned
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Owned => "owned",
            Self::Attached => "attached",
        }
    }

    fn abandonment(self, grace: Duration, browser: usize, desktop: usize) -> String {
        let mut who: Vec<String> = Vec::new();
        if browser > 0 {
            who.push(format!("{browser} browser call(s)"));
        }
        if desktop > 0 {
            who.push(format!("{desktop} desktop job(s)"));
        }
        let mut line = format!(
            "[hand] shutdown ({}): at the {grace:?} drain deadline {} were still running",
            self.label(),
            who.join(" and ")
        );
        if browser > 0 {
            line.push_str(
                "; their async engine tasks were aborted, so any restore or cleanup they had \
                 started is UNVERIFIED",
            );
        }
        if desktop > 0 {
            line.push_str(
                "; a started blocking desktop job CANNOT be aborted (its wrapper is dropped, the \
                 job keeps running), so the in-flight action's outcome is UNKNOWN and the process \
                 exit ends the worker",
            );
        }
        if browser > 0 {
            match self {
                Self::Owned => line.push_str(
                    "; the owned browser (if one was launched) is closed next, so its page state \
                     is discarded",
                ),
                Self::Attached => line.push_str(
                    "; the attached engine keeps running, so page state its calls changed is \
                     UNVERIFIED",
                ),
            }
        }
        line
    }
}

pub(crate) static ACTIVE_DESKTOP_JOBS: std::sync::atomic::AtomicUsize =
    std::sync::atomic::AtomicUsize::new(0);

struct ActiveDesktopJob;

impl ActiveDesktopJob {
    fn enter() -> Self {
        ACTIVE_DESKTOP_JOBS.fetch_add(1, Ordering::SeqCst);
        Self
    }
}

impl Drop for ActiveDesktopJob {
    fn drop(&mut self) {
        ACTIVE_DESKTOP_JOBS.fetch_sub(1, Ordering::SeqCst);
    }
}

#[cfg(debug_assertions)]
fn test_stuck_desktop_ms() -> Option<u64> {
    if std::env::var("HAND_TEST_HOOKS").ok().as_deref() != Some("1") {
        return None;
    }
    let ms = std::env::var("HAND_TEST_STUCK_DESKTOP_MS")
        .ok()?
        .trim()
        .parse::<u64>()
        .ok()?;
    Some(ms.clamp(1, 600_000))
}

#[cfg(not(debug_assertions))]
fn test_stuck_desktop_ms() -> Option<u64> {
    None
}

#[cfg(debug_assertions)]
fn test_panic_desktop() -> bool {
    std::env::var("HAND_TEST_HOOKS").ok().as_deref() == Some("1")
        && std::env::var("HAND_TEST_PANIC_DESKTOP").ok().as_deref() == Some("1")
}

#[cfg(not(debug_assertions))]
fn test_panic_desktop() -> bool {
    false
}

struct State {
    browser: Arc<browser_engine::Browser>,
    contexts: Arc<browser_engine::contexts::ContextRegistry>,
    browser_sem: Arc<Semaphore>,
    desktop_sem: Arc<Semaphore>,
    browser_limit: usize,
    desktop_limit: usize,
    budget_emas: Arc<Mutex<HashMap<String, u64>>>,
    browser_calls: Arc<Mutex<HashMap<String, Arc<BrowserCall>>>>,
    desktop_calls: Arc<Mutex<HashMap<String, Arc<DesktopCall>>>>,
    tasks: Mutex<Vec<WorkerTask>>,
    negotiated_version: Arc<Mutex<Option<String>>>,
}

impl State {
    fn new() -> Self {
        let browser = Arc::new(browser_engine::Browser::new());
        let contexts = Arc::new(browser_engine::contexts::ContextRegistry::new(
            browser.clone(),
        ));
        let browser_limit = derived_browser_slots();
        let desktop_limit = derived_desktop_slots();
        Self {
            browser,
            contexts,
            browser_sem: Arc::new(Semaphore::new(browser_limit)),
            desktop_sem: Arc::new(Semaphore::new(desktop_limit)),
            browser_limit,
            desktop_limit,
            budget_emas: Arc::new(Mutex::new(HashMap::new())),
            browser_calls: Arc::new(Mutex::new(HashMap::new())),
            desktop_calls: Arc::new(Mutex::new(HashMap::new())),
            tasks: Mutex::new(Vec::new()),
            negotiated_version: Arc::new(Mutex::new(None)),
        }
    }

    async fn track(&self, kind: WorkerKind, task: JoinHandle<()>) {
        let mut tasks = self.tasks.lock().await;
        tasks.retain(|t| !t.handle.is_finished());
        tasks.push(WorkerTask { kind, handle: task });
    }

    async fn drain_tasks(&self, grace: Duration, kind: EngineKind) {
        let workers: Vec<WorkerTask> = {
            let mut tasks = self.tasks.lock().await;
            std::mem::take(&mut *tasks)
        };
        let deadline = Instant::now() + grace;
        let mut abandoned: Vec<WorkerTask> = Vec::new();
        for mut worker in workers {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                if !worker.handle.is_finished() {
                    abandoned.push(worker);
                }
                continue;
            }
            if tokio::time::timeout(left, &mut worker.handle)
                .await
                .is_err()
                && !worker.handle.is_finished()
            {
                abandoned.push(worker);
            }
        }
        if abandoned.is_empty() {
            return;
        }
        let browser = abandoned
            .iter()
            .filter(|w| w.kind == WorkerKind::Browser)
            .count();
        let desktop = abandoned.len() - browser;
        err_eprintln!("EABANDON", "{}", kind.abandonment(grace, browser, desktop));
        for worker in abandoned.iter_mut() {
            worker.handle.abort();
        }
        let settle_grace = abort_settle();
        let settle_t0 = Instant::now();
        let settle_deadline = Instant::now() + settle_grace;
        let mut unsettled = 0usize;
        for worker in abandoned.iter_mut() {
            let left = settle_deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                unsettled += 1;
                continue;
            }
            if tokio::time::timeout(left, &mut worker.handle)
                .await
                .is_err()
            {
                unsettled += 1;
            }
        }
        if unsettled == 0 {
            note_teardown(&ABORT_SETTLE_EMA_MS, settle_t0.elapsed().as_millis() as u64);
        } else {
            err_eprintln!(
                "EABORT",
                "[hand] shutdown ({}): {unsettled} aborted wrapper(s) did not settle within \
                 {settle_grace:?}; closing anyway (their cleanup is UNVERIFIED)",
                kind.label()
            );
        }
    }
}

enum FrameRead {
    Frame(String),
    NotUtf8,
    Eof,
}

async fn read_frame<R>(reader: &mut R) -> std::io::Result<FrameRead>
where
    R: tokio::io::AsyncBufRead + Unpin,
{
    let mut buf: Vec<u8> = Vec::with_capacity(8 * 1024);
    let n = reader.read_until(b'\n', &mut buf).await?;
    if n == 0 {
        return Ok(FrameRead::Eof);
    }
    if buf.last() == Some(&b'\n') {
        buf.pop();
        if buf.last() == Some(&b'\r') {
            buf.pop();
        }
    }
    match std::str::from_utf8(&buf) {
        Ok(frame) => Ok(FrameRead::Frame(frame.to_string())),
        Err(_) => Ok(FrameRead::NotUtf8),
    }
}

async fn writer_loop(
    mut rx: mpsc::UnboundedReceiver<Value>,
    done: tokio::sync::oneshot::Sender<bool>,
) {
    let mut out = tokio::io::stdout();
    let mut broken = false;
    while let Some(frame) = rx.recv().await {
        let line = match serde_json::to_string(&frame) {
            Ok(mut s) => {
                s.push('\n');
                s
            }
            Err(e) => {
                err_eprintln!("EWRITE", "[hand] response serialization failed: {e}");
                continue;
            }
        };
        if out.write_all(line.as_bytes()).await.is_err() || out.flush().await.is_err() {
            err_eprintln!("EWRITE", "stdout write failed; ending serve loop");
            broken = true;
            break;
        }
    }
    let _ = done.send(broken);
}

fn install_payload_free_panic_hook() {
    std::panic::set_hook(Box::new(|info| {
        let at = info
            .location()
            .map(|l| format!("{}:{}", l.file(), l.line()))
            .unwrap_or_else(|| "unknown location".to_string());
        err_eprintln!(
            "EPANIC",
            "[hand] panic at {at} (payload suppressed: it can contain user content)"
        );
    }));
}

pub async fn serve() -> Result<(), String> {
    install_payload_free_panic_hook();
    catalog::validate()?;
    debug_eprintln!(
        "[hand] engine hand {} (gladius {}, puppet {}) platform {}",
        env!("CARGO_PKG_VERSION"),
        browser_engine::UPSTREAM_PIN,
        desktop_engine::UPSTREAM_PIN,
        platform_name()
    );
    let state = Arc::new(State::new());
    let (tx, rx) = mpsc::unbounded_channel::<Value>();
    let (writer_done_tx, mut writer_done_rx) = tokio::sync::oneshot::channel::<bool>();
    let writer = tokio::spawn(writer_loop(rx, writer_done_tx));
    let mut reader = BufReader::new(tokio::io::stdin());
    let mut broken_stdout = false;
    let mut read_error = false;

    loop {
        tokio::select! {
            biased;
            _res = &mut writer_done_rx => {
                broken_stdout = true;
                break;
            }
            _ = tokio::signal::ctrl_c() => {
                hand_log::warn(module_path!(), format_args!("signal received; shutting down"));
                break;
            }
            next = read_frame(&mut reader) => {
                match next {
                    Ok(FrameRead::Eof) => break,
                    Err(e) => {
                        err_eprintln!("EREAD", "stdin read failed; ending serve loop: {e}");
                        read_error = true;
                        break;
                    }
                    Ok(FrameRead::NotUtf8) => {
                        let _ = tx.send(error_frame(&Value::Null, -32700, "Parse error"));
                    }
                    Ok(FrameRead::Frame(text)) => {
                        let value: Value = match serde_json::from_str(&text) {
                            Ok(v) => v,
                            Err(_) => {
                                let _ = tx.send(error_frame(&Value::Null, -32700, "Parse error"));
                                continue;
                            }
                        };
                        handle_frame(value, &state, &tx).await;
                    }
                }
            }
        }
    }

    shutdown(&state).await;
    drop(tx);
    let flush_t0 = Instant::now();
    if tokio::time::timeout(shutdown_grace(), writer).await.is_ok() {
        note_teardown(&WRITER_FLUSH_EMA_MS, flush_t0.elapsed().as_millis() as u64);
    }
    if broken_stdout {
        return Err("stdout: broken pipe; serve loop ended".into());
    }
    if read_error {
        return Err("stdin: read failed; serve loop ended".into());
    }
    Ok(())
}

async fn shutdown(state: &Arc<State>) {
    let browser_calls: Vec<Arc<BrowserCall>> = {
        let mut calls = state.browser_calls.lock().await;
        calls.drain().map(|(_, call)| call).collect()
    };
    for call in browser_calls {
        let mut s = call.state.lock().await;
        s.cancelled = true;
        s.emitted = true;
    }
    let desktop_calls: Vec<(String, Arc<DesktopCall>)> = {
        let mut calls = state.desktop_calls.lock().await;
        calls.drain().collect()
    };
    for (key, call) in desktop_calls {
        call.cancelled.store(true, Ordering::SeqCst);
        desktop_engine::cancel_call(&key);
    }
    let kind = EngineKind::of(&browser_engine::backend_info());
    let grace = match kind {
        EngineKind::Owned => eof_drain_owned(),
        EngineKind::Attached => eof_drain_attached(),
    };
    state.drain_tasks(grace, kind).await;
    let ctx_grace = context_close_grace();
    let ctx_t0 = Instant::now();
    if tokio::time::timeout(ctx_grace, state.contexts.shutdown())
        .await
        .is_ok()
    {
        note_teardown(&CTX_CLOSE_EMA_MS, ctx_t0.elapsed().as_millis() as u64);
    } else {
        err_eprintln!(
            "ECONTEXT",
            "[hand] shutdown ({}): context disposal did not finish within {ctx_grace:?}; \
             what the registry still tracks is reported by a later `browser_context list`, and any \
             context it had already removed from tracking is not claimed as disposed",
            kind.label()
        );
    }
    let close_grace = browser_close_grace();
    let close_t0 = Instant::now();
    if tokio::time::timeout(close_grace, state.browser.close())
        .await
        .is_ok()
    {
        let slot = close_ema_slot();
        note_teardown(&CLOSE_EMA_MS[slot], close_t0.elapsed().as_millis() as u64);
    } else {
        err_eprintln!(
            "ECLOSE",
            "[hand] shutdown ({}): {} did not finish within {close_grace:?}; continuing",
            kind.label(),
            if kind == EngineKind::Attached {
                "detaching from the attached engine"
            } else {
                "closing the owned browser"
            }
        );
    }
}

async fn handle_frame(value: Value, state: &Arc<State>, tx: &mpsc::UnboundedSender<Value>) {
    let Some(obj) = value.as_object() else {
        let _ = tx.send(error_frame(&Value::Null, -32600, "Invalid Request"));
        return;
    };
    let has_id = obj.contains_key("id");
    let method = match obj.get("method").and_then(|m| m.as_str()) {
        Some(m) if !m.is_empty() => m.to_string(),
        _ => {
            if has_id {
                let id = obj.get("id").cloned().unwrap_or(Value::Null);
                let _ = tx.send(error_frame(&id, -32600, "Invalid Request"));
            }
            return;
        }
    };
    let jsonrpc_ok = obj.get("jsonrpc").and_then(|j| j.as_str()) == Some("2.0");
    if !jsonrpc_ok {
        if has_id {
            let id = obj.get("id").cloned().unwrap_or(Value::Null);
            let _ = tx.send(error_frame(&id, -32600, "Invalid Request"));
        }
        return;
    }

    if !has_id {
        if method == "notifications/cancelled" {
            if let Some(rid) = value.get("params").and_then(|p| p.get("requestId")) {
                cancel_call(rid, state, tx).await;
            }
        }
        return;
    }

    let id = obj.get("id").cloned().unwrap_or(Value::Null);
    if !(id.is_string() || id.is_number()) {
        let _ = tx.send(error_frame(&Value::Null, -32600, "Invalid Request"));
        return;
    }

    let requested = desktop_engine::serve::meta_version(&value);
    if let Some(ref v) = requested {
        if !v.as_str().is_some_and(|s| SUPPORTED.contains(&s)) {
            let _ = tx.send(error_frame_data(
                &id,
                -32022,
                "Unsupported protocol version",
                json!({"supported": SUPPORTED, "requested": v}),
            ));
            return;
        }
    }
    let mut modern = modern_peer(state, &requested).await;

    match method.as_str() {
        "initialize" => {
            let params = value.get("params").cloned().unwrap_or(Value::Null);
            let result = handshake_result(&params);
            let echoed = result["protocolVersion"]
                .as_str()
                .unwrap_or(LATEST_LEGACY)
                .to_string();
            modern = echoed == MODERN;
            *state.negotiated_version.lock().await = Some(echoed);
            let _ = tx.send(result_frame(&id, add_result_type(result, modern)));
        }
        "server/discover" => {
            let _ = tx.send(result_frame(&id, discover_result(modern)));
        }
        "ping" => {
            if modern {
                let _ = tx.send(error_frame(&id, -32601, "Method not found"));
            } else {
                let _ = tx.send(result_frame(&id, json!({})));
            }
        }
        "tools/list" => {
            let mut result = catalog::combined_list_for(modern);
            if modern {
                add_cache_hints(&mut result, 3600000);
                add_server_meta(&mut result);
            }
            let _ = tx.send(result_frame(&id, add_result_type(result, modern)));
        }
        "tools/call" => {
            let params = value.get("params").cloned().unwrap_or(Value::Null);
            let name = match params.get("name").and_then(|n| n.as_str()) {
                Some(n) if !n.is_empty() => n.to_string(),
                _ => {
                    let _ = tx.send(error_frame(&id, -32602, "missing tool name"));
                    return;
                }
            };
            let args = params.get("arguments").cloned().unwrap_or(json!({}));
            dispatch_call(id, name, args, modern, state, tx).await;
        }
        "skills/list" => {
            let result = skills_list_result();
            let _ = tx.send(result_frame(&id, result));
        }
        "skills/get" => {
            let params = value.get("params").cloned().unwrap_or(Value::Null);
            let uri = params.get("uri").and_then(|v| v.as_str()).unwrap_or("");
            match skills_get_result(uri) {
                Ok(result) => {
                    let _ = tx.send(result_frame(&id, result));
                }
                Err(_) => {
                    let _ = tx.send(error_frame(&id, -32602, "unknown skill uri"));
                }
            }
        }
        "prompts/list" => {
            let result = prompts_list_result();
            let _ = tx.send(result_frame(&id, result));
        }
        "prompts/get" => {
            let params = value.get("params").cloned().unwrap_or(Value::Null);
            let name = params.get("name").and_then(|v| v.as_str()).unwrap_or("");
            match prompts_get_result(name) {
                Ok(result) => {
                    let _ = tx.send(result_frame(&id, result));
                }
                Err(_) => {
                    let _ = tx.send(error_frame(&id, -32602, "unknown prompt name"));
                }
            }
        }
        "resources/list" => {
            let params = value.get("params").cloned().unwrap_or(Value::Null);
            let _ = tx.send(result_frame(&id, resources_list_result(&params)));
        }
        "resources/templates/list" => {
            let mut result = json!({ "resourceTemplates": Vec::<Value>::new() });
            static_content_meta(&mut result, 3600000);
            let _ = tx.send(result_frame(&id, result));
        }
        "resources/read" => {
            let params = value.get("params").cloned().unwrap_or(Value::Null);
            let uri = params.get("uri").and_then(|v| v.as_str()).unwrap_or("");
            match resources_read_result(uri) {
                Ok(result) => {
                    let _ = tx.send(result_frame(&id, result));
                }
                Err(_) => {
                    let code = if modern { -32602 } else { -32002 };
                    let _ = tx.send(error_frame_data(
                        &id,
                        code,
                        "Resource not found",
                        json!({"uri": uri}),
                    ));
                }
            }
        }
        _ => {
            let _ = tx.send(error_frame(&id, -32601, "Method not found"));
        }
    }
}

async fn cancel_call(id: &Value, state: &Arc<State>, tx: &mpsc::UnboundedSender<Value>) {
    let key = id_key(id);

    {
        let entry = state.desktop_calls.lock().await.get(&key).cloned();
        if let Some(entry) = entry {
            entry.cancelled.store(true, Ordering::SeqCst);
            desktop_engine::cancel_call(&key);
            return;
        }
    }

    let entry = state.browser_calls.lock().await.remove(&key);
    if let Some(entry) = entry {
        let mut s = entry.state.lock().await;
        if s.cancelled || s.emitted {
            return;
        }
        s.cancelled = true;
        s.emitted = true;
        drop(s);
        let _ = tx.send(tool_result_frame(
            id,
            cancelled_envelope(&entry.tool, state.browser_limit),
            entry.modern,
        ));
    }
}

async fn measured_budget_snapshot(
    state: &State,
    env_budget: Option<u64>,
    cores: usize,
) -> std::collections::BTreeMap<String, Value> {
    let emas = state.budget_emas.lock().await;
    emas.iter()
        .map(|(tool, ema)| {
            (
                tool.clone(),
                json!({"emaMs": ema,
                       "defaultMs": derived_budget_default_ms(Some(*ema), env_budget, cores).0,
                       "floorMs": budget_floor_ms(Some(*ema), cores)}),
            )
        })
        .collect()
}

fn hand_status_body(state: &State, measured: std::collections::BTreeMap<String, Value>) -> Value {
    fn env_present(key: &str) -> bool {
        std::env::var(key)
            .map(|v| !v.trim().is_empty())
            .unwrap_or(false)
    }
    let env = json!({
        "GLADIUS_CHROMIUM": env_present("GLADIUS_CHROMIUM"),
        "GLADIUS_CHROMIUM_CACHE": env_present("GLADIUS_CHROMIUM_CACHE"),
        "GLADIUS_OBSCURA_EXE": env_present("GLADIUS_OBSCURA_EXE"),
        "GLADIUS_OBSCURA_CACHE": env_present("GLADIUS_OBSCURA_CACHE"),
        "GLADIUS_CDP_URL": env_present("GLADIUS_CDP_URL"),
        "GLADIUS_BACKEND_CAPS": env_present("GLADIUS_BACKEND_CAPS"),
        "GLADIUS_VISUAL_DIR": env_present("GLADIUS_VISUAL_DIR"),
        "HAND_BROWSER": env_present("HAND_BROWSER"),
        "HAND_OBSCURA_ALLOW_PRIVATE_NETWORK": env_present("HAND_OBSCURA_ALLOW_PRIVATE_NETWORK"),
        "HAND_OBSCURA_ALLOW_FILE_ACCESS": env_present("HAND_OBSCURA_ALLOW_FILE_ACCESS"),
        "HAND_TOOL_BUDGET_MS": env_present("HAND_TOOL_BUDGET_MS"),
        "HAND_BROWSER_CALLS": env_present("HAND_BROWSER_CALLS"),
        "HAND_DESKTOP_CALLS": env_present("HAND_DESKTOP_CALLS"),
        "HAND_CDP_MAX_PAYLOAD_BYTES": env_present("HAND_CDP_MAX_PAYLOAD_BYTES"),
        "HAND_AFK_MS": env_present("HAND_AFK_MS"),
    });
    let env_budget = std::env::var("HAND_TOOL_BUDGET_MS")
        .ok()
        .or_else(|| std::env::var("GLADIUS_TOOL_BUDGET_MS").ok())
        .and_then(|v| v.trim().parse::<u64>().ok())
        .filter(|ms| *ms > 0);
    let cores = available_cores();
    let (prior_ms, prior_source) = derived_budget_default_ms(None, env_budget, cores);
    let effective = json!({
        "browserSlots": state.browser_limit,
        "desktopSlots": state.desktop_limit,
        "cores": cores,
        "toolBudgetDefaultMs": prior_ms,
        "toolBudgetDefaultSource": prior_source,
        "toolBudgetFloorMs": budget_floor_ms(None, cores),
        "toolBudgetMeasured": measured,
    });
    let browser = browser_engine::engine_info();
    let desktop = desktop_engine::provenance();
    let chromium_provisioned = browser_engine::chromium_path().is_ok();
    let backend = browser["backend"].as_str().unwrap_or("").to_string();
    let focus_pin = desktop_engine::focus::status_value();
    let watch = desktop_engine::watch::status_value();
    let presence = desktop_engine::presence::status_value();
    let custom = custom_instructions();
    let memory = desktop_engine::prefs::status_value();
    json!({
        "content": [{"type": "text", "text": format!(
            "hand {} tools={} aliases=0 browser backend={} chromiumProvisioned={}",
            env!("CARGO_PKG_VERSION"),
            surface::NEW_TOOLS.len(),
            backend,
            chromium_provisioned
        )}],
        "structuredContent": {
            "name": "hand",
            "version": env!("CARGO_PKG_VERSION"),
            "platform": platform_name(),
            "tools": surface::NEW_TOOLS.len(),
            "aliases": 0,
            "focusPin": focus_pin,
            "watch": watch,
            "presence": presence,
            "instructions": custom,
            "memory": memory,
            "browser": browser,
            "desktop": desktop,
            "chromiumProvisioned": chromium_provisioned,
            "env": env,
            "effective": effective,
        },
    })
}

async fn dispatch_call(
    id: Value,
    name: String,
    args: Value,
    modern: bool,
    state: &Arc<State>,
    tx: &mpsc::UnboundedSender<Value>,
) {
    if name == "hand_status" {
        let env_b = std::env::var("HAND_TOOL_BUDGET_MS")
            .ok()
            .or_else(|| std::env::var("GLADIUS_TOOL_BUDGET_MS").ok())
            .and_then(|v| v.trim().parse::<u64>().ok())
            .filter(|ms| *ms > 0);
        let measured = measured_budget_snapshot(state, env_b, available_cores()).await;
        let _ = tx.send(tool_result_frame(
            &id,
            hand_status_body(state, measured),
            modern,
        ));
        return;
    }
    if !surface::NEW_TOOLS.contains(&name.as_str()) {
        let mut data = json!({
            "code": "invalid_args",
            "reason": "unknown_tool",
            "name": name,
            "expected": "tool name: browser_observe|browser_act|browser_shot|browser_session|desktop_observe|desktop_act|desktop_shot|desktop_session|hand_status",
            "example": "{\"name\":\"browser_observe\",\"arguments\":{}}"
        });
        if let Some(hint) = nearest_tool_hint(&name) {
            data["did_you_mean"] = json!(hint);
        }
        let _ = tx.send(error_frame_data(
            &id,
            -32602,
            &format!("Unknown tool: {name}; tools are namespaced browser_<name> or desktop_<name>"),
            data,
        ));
        return;
    }
    let routed = match surface::resolve(&name, args) {
        Ok(routed) => routed,
        Err(prose) => {
            let (expected, example) = resolve_bad_value_hint(&name, &prose);
            let envelope = browser_engine::typed_error(
                &prose,
                json!({"code": "invalid_args", "reason": "bad_value", "tool": name,
                       "expected": expected, "example": example}),
            );
            let _ = tx.send(tool_result_frame(&id, envelope, modern));
            return;
        }
    };
    let legacy = routed.engine_tool.clone();
    let new_name = routed.new_name;
    let pseudo = routed.pseudo;
    let find = routed.find.clone();
    let special = routed.special;
    let mut engine_args = routed.engine_args.clone();

    match routed.domain {
        surface::RouteDomain::Browser => {
            let budget_key: &str = if legacy.is_empty() { "launch" } else { &legacy };
            let tool_ema = {
                let emas = state.budget_emas.lock().await;
                emas.get(budget_key).cloned()
            };
            let (budget, budget_source) = match take_budget(&mut engine_args, tool_ema) {
                Ok(b) => b,
                Err(envelope) => {
                    let _ = tx.send(tool_result_frame(&id, envelope, modern));
                    return;
                }
            };
            let attach_endpoint_value: Option<String> = if special == surface::Special::Attach {
                let confirm = engine_args
                    .get("confirm")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                if !confirm {
                    let _ = tx.send(tool_result_frame(
                        &id,
                        browser_engine::typed_error(
                            "browser_session attach: confirm:true is required (a debugging port is full browser control)",
                            json!({"code": "invalid_args", "reason": "confirm_required", "tool": "browser_session", "arg": "confirm",
                                   "expected": "confirm: true (boolean) is required for browser_session action=attach",
                                   "example": "{\"action\":\"attach\",\"endpoint\":\"http://127.0.0.1:9222\",\"confirm\":true}"}),
                        ),
                        modern,
                    ));
                    return;
                }
                let endpoint = engine_args
                    .get("endpoint")
                    .and_then(Value::as_str)
                    .map(str::to_string)
                    .filter(|s| !s.trim().is_empty())
                    .or_else(|| {
                        std::env::var("GLADIUS_CDP_URL")
                            .ok()
                            .filter(|s| !s.trim().is_empty())
                    });
                match endpoint {
                    Some(endpoint) => Some(endpoint),
                    None => {
                        let _ = tx.send(tool_result_frame(
                            &id,
                            browser_engine::typed_error(
                                "browser_session attach: no CDP endpoint (pass endpoint http(s):// or ws(s)://, or set GLADIUS_CDP_URL); stock Chromium refuses remote debugging on the default profile dir, so the external browser needs its own --user-data-dir",
                                json!({"code": "invalid_args", "reason": "missing_arg", "tool": "browser_session", "arg": "endpoint",
                                       "expected": "endpoint: http(s):// or ws(s):// CDP URL (or GLADIUS_CDP_URL in the environment) with confirm:true",
                                       "example": "{\"action\":\"attach\",\"endpoint\":\"http://127.0.0.1:9222\",\"confirm\":true}"}),
                            ),
                            modern,
                        ));
                        return;
                    }
                }
            } else {
                None
            };
            let permit = match state.browser_sem.clone().try_acquire_owned() {
                Ok(p) => p,
                Err(_) => {
                    let available = state.browser_sem.available_permits();
                    let _ = tx.send(tool_result_frame(
                        &id,
                        busy_envelope("browser", state.browser_limit, available),
                        modern,
                    ));
                    return;
                }
            };
            let key = id_key(&id);
            let entry = Arc::new(BrowserCall {
                tool: legacy.clone(),
                modern,
                state: Mutex::new(CallState::default()),
            });
            {
                let mut map = state.browser_calls.lock().await;
                if let Some(old) = map.remove(&key) {
                    let mut s = old.state.lock().await;
                    s.cancelled = true;
                    s.emitted = true;
                }
                map.insert(key.clone(), entry.clone());
            }
            let browser = state.browser.clone();
            let contexts = state.contexts.clone();
            let calls = state.browser_calls.clone();
            let budget_emas = state.budget_emas.clone();
            let browser_limit = state.browser_limit;
            let tx = tx.clone();
            let task = tokio::spawn(async move {
                let _permit = permit;
                let engine_tool = legacy.clone();
                let engine_args = engine_args.clone();
                let attach_endpoint_value = attach_endpoint_value.clone();
                let engine_browser = browser.clone();
                let engine_contexts = contexts.clone();
                let mut worker = EngineTask::spawn(async move {
                    match special {
                        surface::Special::Launch => match launch_options_from_args(&engine_args) {
                            Err(envelope) => envelope,
                            Ok(opts) => match engine_browser.launch_now_with(opts).await {
                                Ok(info) => {
                                    let backend = info
                                        .get("backend")
                                        .and_then(Value::as_str)
                                        .unwrap_or("chromium")
                                        .to_string();
                                    let mut sc = info.as_object().cloned().unwrap_or_default();
                                    sc.insert("ok".to_string(), json!(true));
                                    sc.insert("action".to_string(), json!("launch"));
                                    sc.insert("live".to_string(), json!(true));
                                    json!({
                                        "content": [{"type": "text", "text": format!("browser_session launch: owned engine live (backend {backend})")}],
                                        "structuredContent": Value::Object(sc),
                                    })
                                }
                                Err(e) => browser_engine::typed_error(
                                    &format!("browser_session launch: {e}"),
                                    json!({"code": "engine_dead", "reason": "launch_failed", "tool": "browser_session"}),
                                ),
                            },
                        },
                        surface::Special::Attach => {
                            let endpoint = attach_endpoint_value.clone().unwrap_or_default();
                            match engine_browser.attach_endpoint(&endpoint).await {
                                Ok(ws) => json!({
                                    "content": [{"type": "text", "text": format!("browser_session attach: attached to {endpoint}")}],
                                    "structuredContent": {"ok": true, "action": "attach", "endpoint": endpoint, "webSocketDebuggerUrl": ws, "live": true},
                                }),
                                Err(e) => browser_engine::typed_error(
                                    &format!("browser_session attach: {e}"),
                                    json!({"code": "engine_dead", "reason": "attach_failed", "tool": "browser_session"}),
                                ),
                            }
                        }
                        surface::Special::None => {
                            if let Some(body) = browser_engine::contexts::dispatch(
                                &engine_tool,
                                &engine_args,
                                &engine_contexts,
                            )
                            .await
                            {
                                return body;
                            }
                            browser_engine::call(&engine_tool, &engine_args, &engine_browser).await
                        }
                    }
                });

                let started = Instant::now();
                let outcome = tokio::time::timeout(budget, &mut worker.0).await;
                let timed_out = outcome.is_err();
                if !timed_out {
                    let sample = started.elapsed().as_millis() as u64;
                    let key: &str = if legacy.is_empty() { "launch" } else { &legacy };
                    let mut emas = budget_emas.lock().await;
                    if key == "launch" {
                        emas.clear();
                    }
                    let old = emas.get(key).cloned().unwrap_or(0);
                    emas.insert(key.to_string(), budget_ema_update(old, sample));
                }
                let body = match outcome {
                    Ok(Ok(value)) => Some(value),
                    Ok(Err(join)) => {
                        err_eprintln!(
                            "EENGINE",
                            "[hand] browser call '{legacy}': engine task failed ({})",
                            if join.is_panic() { "panic" } else { "aborted" }
                        );
                        Some(engine_failure_envelope(&legacy, join.is_panic()))
                    }
                    Err(_) => Some(budget_timeout_envelope(
                        &legacy,
                        budget,
                        budget_source,
                        browser_limit,
                    )),
                };

                let claimed = {
                    let mut s = entry.state.lock().await;
                    if s.cancelled || s.emitted {
                        false
                    } else {
                        s.emitted = true;
                        true
                    }
                };
                {
                    let mut map = calls.lock().await;
                    if map
                        .get(&key)
                        .is_some_and(|current| Arc::ptr_eq(current, &entry))
                    {
                        map.remove(&key);
                    }
                }
                if claimed {
                    if let Some(mut body) = body {
                        if pseudo == surface::Pseudo::BrowserAx {
                            surface::apply_browser_pseudo(&mut body);
                        } else if pseudo == surface::Pseudo::BrowserFind {
                            if let Some(find) = &find {
                                surface::apply_browser_find(&mut body, find);
                            }
                        }
                        if new_name == "browser_observe" {
                            enrich_browser_observe_url_error(&mut body);
                        }
                        let _ = tx.send(tool_result_frame(&id, body, modern));
                    }
                }

                if timed_out {
                    let cleanup_grace = engine_cleanup_grace();
                    let cleanup_t0 = Instant::now();
                    if tokio::time::timeout(cleanup_grace, &mut worker.0)
                        .await
                        .is_ok()
                    {
                        note_teardown(&CLEANUP_EMA_MS, cleanup_t0.elapsed().as_millis() as u64);
                    } else {
                        worker.abort();
                        let _ = (&mut worker.0).await;
                        err_eprintln!(
                            "ECLEANUP",
                            "[hand] browser call '{legacy}': engine cleanup did not finish \
                             within {cleanup_grace:?} after the budget answer; aborted \
                             (its started restore is UNVERIFIED)"
                        );
                    }
                }
            });
            state.track(WorkerKind::Browser, task).await;
        }
        surface::RouteDomain::Desktop => {
            if !engine_args.is_null() && !engine_args.is_object() {
                let _ = tx.send(error_frame(
                    &id,
                    -32602,
                    "Invalid params: arguments must be an object",
                ));
                return;
            }
            let desktop_ema = DESKTOP_JOB_EMA_MS.load(std::sync::atomic::Ordering::Relaxed);
            let (raw_budget, budget_source) =
                match take_budget(&mut engine_args, Some(desktop_ema).filter(|n| *n > 0)) {
                    Ok(b) => b,
                    Err(envelope) => {
                        let _ = tx.send(tool_result_frame(&id, envelope, modern));
                        return;
                    }
                };
            let budget = if budget_source == "derived" {
                Duration::from_millis(desktop_derived_budget_ms(desktop_ema))
            } else {
                raw_budget
            };
            if new_name == "desktop_act" {
                if let Some(envelope) = desktop_act_bad_actions_item(&engine_args) {
                    let _ = tx.send(tool_result_frame(&id, envelope, modern));
                    return;
                }
            }
            let key = id_key(&id);
            let entry = Arc::new(DesktopCall {
                cancelled: AtomicBool::new(false),
            });
            {
                let mut map = state.desktop_calls.lock().await;
                if map.contains_key(&key) {
                    drop(map);
                    let _ = tx.send(error_frame_data(
                        &id,
                        -32600,
                        "Invalid Request: request id is already in flight",
                        json!({"id": id, "reason": "duplicate_in_flight",
                               "hint": "the earlier call keeps its own answer; use a new id"}),
                    ));
                    return;
                }
                map.insert(key.clone(), entry.clone());
            }
            let permit = match state.desktop_sem.clone().try_acquire_owned() {
                Ok(p) => p,
                Err(_) => {
                    let available = state.desktop_sem.available_permits();
                    state.desktop_calls.lock().await.remove(&key);
                    let _ = tx.send(tool_result_frame(
                        &id,
                        busy_envelope("desktop", state.desktop_limit, available),
                        modern,
                    ));
                    return;
                }
            };
            desktop_engine::register_call(&key);
            let tool = legacy.clone();
            let params = json!({"name": legacy, "arguments": engine_args});
            let desktop_calls = state.desktop_calls.clone();
            let desktop_limit = state.desktop_limit;
            let tx = tx.clone();
            let stuck_ms = test_stuck_desktop_ms();
            let panic_desktop = test_panic_desktop();
            let task = tokio::spawn(async move {
                let _permit = permit;
                let call_key = key.clone();
                let worker_id = id.clone();
                let started = Instant::now();
                let mut blocking = tokio::task::spawn_blocking(move || {
                    let _active = ActiveDesktopJob::enter();
                    if panic_desktop {
                        panic!("TEST ONLY: debug hook panicking the desktop worker");
                    }
                    if let Some(ms) = stuck_ms {
                        debug_eprintln!(
                            "[hand] TEST HOOK (debug build, HAND_TEST_HOOKS=1): blocking desktop \
                             job started for {ms} ms; no window is touched; TEST ONLY"
                        );
                        std::thread::sleep(Duration::from_millis(ms));
                        return None;
                    }
                    desktop_engine::call_tool(worker_id, &call_key, params)
                });
                let outcome = tokio::time::timeout(budget, &mut blocking).await;
                let timed_out = outcome.is_err();
                if !timed_out {
                    note_teardown(&DESKTOP_JOB_EMA_MS, started.elapsed().as_millis() as u64);
                }
                let body = match outcome {
                    Ok(Ok(Some(mut frame))) => {
                        if pseudo == surface::Pseudo::DesktopTree {
                            surface::apply_desktop_pseudo(&mut frame);
                        }
                        Some(adapt_desktop_frame(frame, modern))
                    }
                    Ok(Ok(None)) => Some(tool_result_frame(
                        &id,
                        desktop_no_response_envelope(&tool),
                        modern,
                    )),
                    Ok(Err(join)) => Some(tool_result_frame(
                        &id,
                        desktop_worker_failure_envelope(&tool, join.is_panic()),
                        modern,
                    )),
                    Err(_) => Some(tool_result_frame(
                        &id,
                        desktop_budget_timeout_envelope(
                            &tool,
                            budget,
                            budget_source,
                            desktop_limit,
                        ),
                        modern,
                    )),
                };
                {
                    let mut map = desktop_calls.lock().await;
                    if map
                        .get(&key)
                        .is_some_and(|current| Arc::ptr_eq(current, &entry))
                    {
                        map.remove(&key);
                    }
                }
                if !entry.cancelled.load(Ordering::SeqCst) {
                    if let Some(frame) = body {
                        let _ = tx.send(frame);
                    }
                }
                if timed_out
                    && tokio::time::timeout(DESKTOP_CLEANUP_GRACE, &mut blocking)
                        .await
                        .is_err()
                {
                    err_eprintln!(
                        "ECLEANUP",
                        "[hand] desktop call '{tool}': blocking job did not finish \
                         within {DESKTOP_CLEANUP_GRACE:?} after the budget answer; \
                         abandoned detached (its outcome is UNKNOWN)"
                    );
                }
            });
            state.track(WorkerKind::Desktop, task).await;
        }
        surface::RouteDomain::Status => {
            let env_b = std::env::var("HAND_TOOL_BUDGET_MS")
                .ok()
                .or_else(|| std::env::var("GLADIUS_TOOL_BUDGET_MS").ok())
                .and_then(|v| v.trim().parse::<u64>().ok())
                .filter(|ms| *ms > 0);
            let measured = measured_budget_snapshot(state, env_b, available_cores()).await;
            let _ = tx.send(tool_result_frame(
                &id,
                hand_status_body(state, measured),
                modern,
            ));
        }
    }
}

fn adapt_desktop_frame(mut frame: Value, modern: bool) -> Value {
    if modern {
        if let Some(result) = frame.get_mut("result").and_then(|r| r.as_object_mut()) {
            result.insert("resultType".to_string(), json!("complete"));
        }
    }
    frame
}

fn skills_list_result() -> Value {
    let mut result = json!({ "skills": Vec::<Value>::new() });
    static_content_meta(&mut result, 0);
    let Some(skills) = result.get_mut("skills").and_then(|s| s.as_array_mut()) else {
        return result;
    };
    for name in skill_names() {
        if let Some(skill) = build_skill(&name) {
            skills.push(skill);
        }
    }
    skills.sort_by(|a, b| {
        let ua = a.get("uri").and_then(|v| v.as_str()).unwrap_or("");
        let ub = b.get("uri").and_then(|v| v.as_str()).unwrap_or("");
        ua.cmp(ub)
    });
    result
}

fn skills_get_result(uri: &str) -> Result<Value, ()> {
    if uri.contains('?') || uri.contains('#') {
        return Err(());
    }
    let (skill, rel) = parse_skill_uri(uri).ok_or(())?;
    if rel != "SKILL.md" {
        return Err(());
    }
    let built = build_skill(&skill).ok_or(())?;
    let built_uri = built.get("uri").and_then(|v| v.as_str()).unwrap_or("");
    if built_uri != uri {
        return Err(());
    }
    let mut result = json!({ "skill": built });
    static_content_meta(&mut result, 0);
    Ok(result)
}

fn prompts_list_result() -> Value {
    let mut result = json!({ "prompts": Vec::<Value>::new() });
    static_content_meta(&mut result, 3600000);
    let Some(prompts) = result.get_mut("prompts").and_then(|p| p.as_array_mut()) else {
        return result;
    };
    for name in skill_names() {
        if let Some(skill) = build_skill(&name) {
            let Some(description) = skill["frontmatter"]["description"].as_str() else {
                continue;
            };
            prompts.push(json!({ "name": name, "description": description }));
        }
    }
    prompts.sort_by(|a, b| {
        a["name"]
            .as_str()
            .unwrap_or("")
            .cmp(b["name"].as_str().unwrap_or(""))
    });
    result
}

fn prompts_get_result(name: &str) -> Result<Value, ()> {
    if name.is_empty() || name.contains("..") || name.contains('/') {
        return Err(());
    }
    let skill = build_skill(name).ok_or(())?;
    let description = skill["frontmatter"]["description"]
        .as_str()
        .ok_or(())?
        .to_string();
    let file = SKILL_FILES
        .iter()
        .find(|f| f.skill == name && f.rel == "SKILL.md")
        .ok_or(())?;
    let text = std::str::from_utf8(file.bytes).map_err(|_| ())?;
    let body = skill_body(text);
    let mut result = json!({
        "name": name,
        "description": description,
        "messages": [{
            "role": "user",
            "content": {"type": "text", "text": body}
        }]
    });
    static_content_meta(&mut result, 0);
    Ok(result)
}

/// The SKILL.md body without its frontmatter block: the opening fence line
/// through the closing fence line and any blank lines right after it are
/// dropped, so the body starts at the first non-empty content line and the
/// rest stays byte-exact. Text without a closed frontmatter block is returned
/// unchanged.
fn skill_body(text: &str) -> &str {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let mut lines = text.split_inclusive('\n');
    let Some(first) = lines.next() else {
        return text;
    };
    if !is_frontmatter_fence(first) {
        return text;
    }
    let mut offset = first.len();
    let mut closed = false;
    for line in lines {
        offset += line.len();
        if is_frontmatter_fence(line) {
            closed = true;
            break;
        }
    }
    if !closed {
        return text;
    }
    let mut body = &text[offset..];
    while let Some(line_end) = body.find('\n') {
        if body[..line_end].trim().is_empty() {
            body = &body[line_end + 1..];
        } else {
            break;
        }
    }
    if body.trim().is_empty() {
        ""
    } else {
        body
    }
}

fn is_frontmatter_fence(line: &str) -> bool {
    line.trim_end_matches(['\r', '\n']).trim_end() == "---"
}

fn resources_list_result(params: &Value) -> Value {
    let filter = params.get("uri").and_then(|u| u.as_str());
    let mut resources: Vec<Value> = Vec::new();
    for name in skill_names() {
        if let Some(skill) = build_skill(&name) {
            let description = skill["frontmatter"]["description"]
                .as_str()
                .unwrap_or("")
                .to_string();
            for entry in skill["resources"].as_array().into_iter().flatten() {
                let Some(uri) = entry["uri"].as_str() else {
                    continue;
                };
                if filter.is_some_and(|want| !uri.starts_with(want)) {
                    continue;
                }
                let file_name = uri.rsplit('/').next().unwrap_or(uri).to_string();
                let mime = if uri.ends_with(".md") {
                    "text/markdown"
                } else {
                    "application/octet-stream"
                };
                // A skill's SKILL.md resource is named after the skill and
                // carries the frontmatter description; other files keep their
                // last path segment as the name.
                let is_skill_md = uri.ends_with("/SKILL.md");
                let resource_name = if is_skill_md { name.clone() } else { file_name };
                let mut resource = json!({ "uri": uri, "name": resource_name, "mimeType": mime });
                if is_skill_md && !description.is_empty() {
                    resource["description"] = json!(description);
                }
                resources.push(resource);
            }
        }
    }
    resources.sort_by(|a, b| {
        let ua = a["uri"].as_str().unwrap_or("");
        let ub = b["uri"].as_str().unwrap_or("");
        ua.cmp(ub)
    });
    let mut result = json!({ "resources": resources });
    static_content_meta(&mut result, 3600000);
    result
}

fn resources_read_result(uri: &str) -> Result<Value, ()> {
    if uri.contains('?') || uri.contains('#') {
        return Err(());
    }
    let (skill, rel) = parse_skill_uri(uri).ok_or(())?;
    let file = SKILL_FILES
        .iter()
        .find(|f| f.skill == skill && f.rel == rel)
        .ok_or(())?;
    let _ = build_skill(&skill).ok_or(())?;
    let contents = if let Ok(text) = std::str::from_utf8(file.bytes) {
        json!([{
            "uri": uri,
            "mimeType": "text/markdown",
            "text": text
        }])
    } else {
        json!([{
            "uri": uri,
            "mimeType": "application/octet-stream",
            "blob": base64_encode(file.bytes)
        }])
    };
    let mut result = json!({ "contents": contents });
    static_content_meta(&mut result, 3600000);
    Ok(result)
}

fn parse_skill_uri(uri: &str) -> Option<(String, String)> {
    let rest = uri.strip_prefix("skill://")?;
    let slash = rest.find('/')?;
    let skill = &rest[..slash];
    let rel = &rest[slash + 1..];
    if skill.is_empty() || rel.is_empty() {
        return None;
    }
    if skill.contains("..") || rel.contains("..") {
        return None;
    }
    Some((skill.to_string(), rel.to_string()))
}

fn skill_names() -> Vec<String> {
    let mut names: Vec<String> = SKILL_FILES.iter().map(|f| f.skill.to_string()).collect();
    names.sort();
    names.dedup();
    names
}

fn files_for_skill(skill: &str) -> Vec<&'static SkillFile> {
    SKILL_FILES.iter().filter(|f| f.skill == skill).collect()
}

/// Every top-level frontmatter key, unchanged (SEP-2640: all YAML frontmatter
/// fields, unchanged).
type Frontmatter = serde_json::Map<String, Value>;

fn skip_skill(skill_name: &str, reason: &str) -> Option<Value> {
    hand_log::warn(
        "hand::skills",
        format_args!("skipping skill '{skill_name}': {reason}"),
    );
    None
}

fn build_skill(skill_name: &str) -> Option<Value> {
    build_skill_from(skill_name, &files_for_skill(skill_name))
}

fn build_skill_from(skill_name: &str, files: &[&'static SkillFile]) -> Option<Value> {
    if files.is_empty() {
        return None;
    }
    let Some(skill_md) = files.iter().find(|f| f.rel == "SKILL.md") else {
        return skip_skill(skill_name, "no SKILL.md file");
    };
    let frontmatter = match parse_frontmatter(skill_md.bytes) {
        Ok(frontmatter) => frontmatter,
        Err(reason) => return skip_skill(skill_name, &reason),
    };
    if let Err(reason) = skill_frontmatter_fields(&frontmatter, skill_name) {
        return skip_skill(skill_name, &reason);
    }
    if files.len() > 512 {
        return skip_skill(skill_name, &format!("{} files (limit 512)", files.len()));
    }
    let total: usize = files.iter().map(|f| f.size).sum();
    if total > 16 * 1024 * 1024 {
        return skip_skill(skill_name, &format!("{total} bytes (limit 16 MiB)"));
    }
    let mut resources: Vec<Value> = files
        .iter()
        .map(|f| {
            json!({
                "uri": format!("skill://{}/{}", f.skill, f.rel),
                "digest": f.digest,
                "size": f.size
            })
        })
        .collect();
    resources.sort_by(|a, b| {
        let ua = a.get("uri").and_then(|v| v.as_str()).unwrap_or("");
        let ub = b.get("uri").and_then(|v| v.as_str()).unwrap_or("");
        ua.cmp(ub)
    });
    Some(json!({
        "uri": format!("skill://{}/SKILL.md", skill_name),
        "frontmatter": Value::Object(frontmatter),
        "resources": resources
    }))
}

/// Agent Skills limits enforced before a skill is published: name <= 64 bytes
/// and a valid lowercase slug, description 1..=1024 bytes.
fn skill_frontmatter_fields(
    frontmatter: &Frontmatter,
    skill_name: &str,
) -> Result<(String, String), String> {
    let name = match frontmatter.get("name") {
        Some(Value::String(name)) => name.clone(),
        _ => return Err("frontmatter has no scalar name".to_string()),
    };
    let description = match frontmatter.get("description") {
        Some(Value::String(description)) => description.clone(),
        _ => return Err("frontmatter has no scalar description".to_string()),
    };
    if name != skill_name {
        return Err(format!(
            "frontmatter name '{name}' does not match its directory '{skill_name}'"
        ));
    }
    if name.len() > 64 {
        return Err(format!("name is {} bytes (limit 64)", name.len()));
    }
    if !valid_skill_name(&name) {
        return Err(format!(
            "name '{name}' is not lowercase letters, digits and single hyphens"
        ));
    }
    if description.is_empty() {
        return Err("description is empty".to_string());
    }
    if description.len() > 1024 {
        return Err(format!(
            "description is {} bytes (limit 1024)",
            description.len()
        ));
    }
    Ok((name, description))
}

/// Parse a SKILL.md frontmatter block into its full key map. Tolerates a BOM,
/// CRLF line endings, quoted scalars, literal/folded block scalars, folded
/// plain continuations and "- item" lists. Lines that are not key: value
/// mappings are skipped without dropping the skill; an unquoted plain scalar
/// carrying ": " (or " #", or a trailing ":") is refused with a reason because
/// strict YAML consumers reject it.
fn parse_frontmatter(bytes: &[u8]) -> Result<Frontmatter, String> {
    let text = std::str::from_utf8(bytes).map_err(|_| "SKILL.md is not UTF-8".to_string())?;
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let mut lines = text
        .split('\n')
        .map(|line| line.strip_suffix('\r').unwrap_or(line));
    let first = lines
        .next()
        .ok_or_else(|| "SKILL.md is empty".to_string())?;
    if first.trim_end() != "---" {
        return Err("SKILL.md must open with a '---' frontmatter line".to_string());
    }
    let mut body: Vec<&str> = Vec::new();
    let mut closed = false;
    for line in lines {
        if line.trim_end() == "---" {
            closed = true;
            break;
        }
        body.push(line);
    }
    if !closed {
        return Err("frontmatter has no closing '---' line".to_string());
    }
    let mut map = Frontmatter::new();
    let mut index = 0;
    while index < body.len() {
        let line = body[index];
        index += 1;
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        if line.starts_with(' ') || line.starts_with('\t') {
            // An indented line with no owning key is not a mapping entry.
            continue;
        }
        let Some((raw_key, raw_value)) = line.split_once(':') else {
            // Not a mapping line: skip it instead of dropping the skill.
            continue;
        };
        let key = raw_key.trim();
        if key.is_empty() {
            continue;
        }
        let inline = raw_value.trim();
        let block = collect_indented(&body, &mut index);
        let value = parse_frontmatter_value(key, inline, &block)?;
        map.insert(key.to_string(), value);
    }
    Ok(map)
}

/// Collect the indented (and blank) lines that continue the current key.
fn collect_indented<'a>(body: &[&'a str], index: &mut usize) -> Vec<&'a str> {
    let mut block: Vec<&'a str> = Vec::new();
    let mut cursor = *index;
    while cursor < body.len() {
        let line = body[cursor];
        if line.trim().is_empty() || line.starts_with(' ') || line.starts_with('\t') {
            block.push(line);
            cursor += 1;
        } else {
            break;
        }
    }
    while block.last().is_some_and(|line| line.trim().is_empty()) {
        block.pop();
    }
    *index = cursor;
    block
}

fn parse_frontmatter_value(key: &str, inline: &str, block: &[&str]) -> Result<Value, String> {
    if inline.is_empty() {
        let trimmed: Vec<String> = block.iter().map(|line| line.trim().to_string()).collect();
        if trimmed.iter().all(|line| line.is_empty()) {
            return Ok(Value::String(String::new()));
        }
        if trimmed
            .iter()
            .filter(|line| !line.is_empty())
            .all(|line| line == "-" || line.starts_with("- "))
        {
            let mut items: Vec<Value> = Vec::new();
            for line in trimmed.iter().filter(|line| !line.is_empty()) {
                let item = line.strip_prefix("- ").unwrap_or("").trim();
                items.push(Value::String(parse_scalar_item(key, item)?));
            }
            return Ok(Value::Array(items));
        }
        return Ok(Value::String(fold_lines(&trimmed)));
    }
    let header = inline.split_whitespace().next().unwrap_or("");
    if header.starts_with('|') || header.starts_with('>') {
        let literal = header.starts_with('|');
        let chomp = if header.contains('-') {
            '-'
        } else if header.contains('+') {
            '+'
        } else {
            ' '
        };
        let rest = inline[header.len()..].trim();
        if !rest.is_empty() && !rest.starts_with('#') {
            return Err(format!(
                "key '{key}': unexpected text after block scalar header: {rest:?}"
            ));
        }
        let content = block_scalar(block, literal);
        let content = if content.is_empty() {
            String::new()
        } else if chomp == '-' {
            content
        } else {
            format!("{content}\n")
        };
        return Ok(Value::String(content));
    }
    if inline.starts_with('"') || inline.starts_with('\'') {
        return Ok(Value::String(parse_quoted_scalar(key, inline)?));
    }
    let mut lines: Vec<String> = vec![check_plain_scalar(key, inline)?];
    for line in block {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            lines.push(String::new());
        } else {
            lines.push(check_plain_scalar(key, trimmed)?);
        }
    }
    Ok(Value::String(fold_lines(&lines)))
}

fn parse_scalar_item(key: &str, item: &str) -> Result<String, String> {
    if item.starts_with('"') || item.starts_with('\'') {
        parse_quoted_scalar(key, item)
    } else {
        check_plain_scalar(key, item)
    }
}

fn block_scalar(block: &[&str], literal: bool) -> String {
    let indent = block
        .iter()
        .filter(|line| !line.trim().is_empty())
        .map(|line| line.chars().take_while(|c| *c == ' ' || *c == '\t').count())
        .min()
        .unwrap_or(0);
    let stripped: Vec<String> = block
        .iter()
        .map(|line| {
            if line.trim().is_empty() {
                String::new()
            } else {
                line.chars().skip(indent).collect::<String>()
            }
        })
        .collect();
    if literal {
        stripped.join("\n")
    } else {
        fold_lines(&stripped)
    }
}

fn fold_lines(lines: &[String]) -> String {
    let mut out = String::new();
    let mut pending_blank = false;
    for line in lines {
        if line.trim().is_empty() {
            pending_blank = true;
            continue;
        }
        if !out.is_empty() {
            out.push(if pending_blank { '\n' } else { ' ' });
        }
        pending_blank = false;
        out.push_str(line.trim_end());
    }
    out
}

fn check_plain_scalar(key: &str, value: &str) -> Result<String, String> {
    if value.contains(": ") {
        return Err(format!(
            "key '{key}': unquoted value contains ': '; quote the value"
        ));
    }
    if value.contains(" #") {
        return Err(format!(
            "key '{key}': unquoted value contains ' #'; quote the value"
        ));
    }
    if value.ends_with(':') {
        return Err(format!(
            "key '{key}': unquoted value ends with ':'; quote the value"
        ));
    }
    Ok(value.to_string())
}

fn parse_quoted_scalar(key: &str, raw: &str) -> Result<String, String> {
    let mut chars = raw.chars();
    let quote = chars.next().expect("quoted scalar starts with a quote");
    let mut it = chars.peekable();
    let mut out = String::new();
    let mut closed = false;
    while let Some(c) = it.next() {
        if quote == '\'' {
            if c == '\'' {
                if it.peek() == Some(&'\'') {
                    it.next();
                    out.push('\'');
                    continue;
                }
                closed = true;
                break;
            }
            out.push(c);
            continue;
        }
        if c == '\\' {
            let Some(esc) = it.next() else {
                return Err(format!(
                    "key '{key}': quoted value ends with a dangling backslash"
                ));
            };
            match esc {
                '"' => out.push('"'),
                '\\' => out.push('\\'),
                '/' => out.push('/'),
                'n' => out.push('\n'),
                't' => out.push('\t'),
                'r' => out.push('\r'),
                '0' => out.push('\0'),
                'b' => out.push('\u{08}'),
                'f' => out.push('\u{0c}'),
                'u' => {
                    let mut hex = String::new();
                    for _ in 0..4 {
                        match it.next() {
                            Some(h) if h.is_ascii_hexdigit() => hex.push(h),
                            _ => {
                                return Err(format!(
                                    "key '{key}': invalid \\u escape in quoted value"
                                ))
                            }
                        }
                    }
                    let code = u32::from_str_radix(&hex, 16)
                        .map_err(|_| format!("key '{key}': invalid \\u escape in quoted value"))?;
                    let ch = char::from_u32(code).ok_or_else(|| {
                        format!("key '{key}': invalid \\u escape in quoted value")
                    })?;
                    out.push(ch);
                }
                other => {
                    return Err(format!(
                        "key '{key}': unsupported escape \\{other} in quoted value"
                    ))
                }
            }
            continue;
        }
        if c == '"' {
            closed = true;
            break;
        }
        out.push(c);
    }
    if !closed {
        return Err(format!("key '{key}': unterminated quoted value"));
    }
    let trailing: String = it.collect();
    let trailing = trailing.trim();
    if !trailing.is_empty() && !trailing.starts_with('#') {
        return Err(format!(
            "key '{key}': trailing text after closing quote: {trailing:?}"
        ));
    }
    Ok(out)
}

fn valid_skill_name(name: &str) -> bool {
    if name.is_empty() || name.len() > 64 {
        return false;
    }
    let bytes = name.as_bytes();
    if bytes[0] == b'-' || bytes[name.len() - 1] == b'-' {
        return false;
    }
    let mut prev_hyphen = false;
    for &c in bytes {
        if c == b'-' {
            if prev_hyphen {
                return false;
            }
            prev_hyphen = true;
        } else if c.is_ascii_lowercase() || c.is_ascii_digit() {
            prev_hyphen = false;
        } else {
            return false;
        }
    }
    true
}

fn base64_encode(input: &[u8]) -> String {
    const TABLE: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    let mut i = 0;
    while i + 3 <= input.len() {
        let n = ((input[i] as u32) << 16) | ((input[i + 1] as u32) << 8) | (input[i + 2] as u32);
        out.push(TABLE[(n >> 18) as usize] as char);
        out.push(TABLE[((n >> 12) & 63) as usize] as char);
        out.push(TABLE[((n >> 6) & 63) as usize] as char);
        out.push(TABLE[(n & 63) as usize] as char);
        i += 3;
    }
    let rem = input.len() - i;
    if rem == 1 {
        let n = (input[i] as u32) << 16;
        out.push(TABLE[(n >> 18) as usize] as char);
        out.push(TABLE[((n >> 12) & 63) as usize] as char);
        out.push('=');
        out.push('=');
    } else if rem == 2 {
        let n = ((input[i] as u32) << 16) | ((input[i + 1] as u32) << 8);
        out.push(TABLE[(n >> 18) as usize] as char);
        out.push(TABLE[((n >> 12) & 63) as usize] as char);
        out.push(TABLE[((n >> 6) & 63) as usize] as char);
        out.push('=');
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn instructions_index_every_tool_and_keep_the_rules() {
        let text = instructions();
        assert!(
            text.starts_with("hand is a standalone MCP server"),
            "instructions must open with hand's identity: {text}"
        );
        assert!(
            text.contains("browser_act:["),
            "the aliased target must render as one token: {text}"
        );
        assert!(
            text.len() <= 4096,
            "instructions grew to {} bytes",
            text.len()
        );
        for name in surface::NEW_TOOLS.iter() {
            assert!(text.contains(*name), "instructions omit {name:?}: {text}");
        }
        for needle in [
            "browser_observe for eN pseudo-eye refs",
            "refs die on navigation and stale refs fail typed",
            "select one named window",
            "never the foreground window, activation, pointer or clipboard",
            "typed tool results, not protocol errors",
            "outcome:unknown, retry:unsafe",
            "Verification is separate from delivery",
            "No telemetry or upload",
            "default derived from measured call latency unless HAND_TOOL_BUDGET_MS",
            "Examples: desktop_shot{target:\"Notepad\",region:[100,100,500,400]}",
            "region is [x1,y1,x2,y2] screen-px corners",
            "browser_observe{} -> eN refs, then browser_act{action:\"click\",target:\"e3\"}",
        ] {
            assert!(
                text.contains(needle),
                "instructions lost {needle:?}: {text}"
            );
        }
    }

    #[test]
    fn budget_and_slots_derive_from_measured_signals() {
        assert_eq!(
            derived_budget_default_ms(None, None, 16),
            (80_000, "derived")
        );
        assert_eq!(
            derived_budget_default_ms(None, None, 2),
            (10_000, "derived")
        );
        assert_eq!(
            derived_budget_default_ms(Some(5_000), None, 16),
            (20_000, "derived"),
            "measured per-tool EMA replaces the prior for that tool"
        );
        assert_eq!(
            derived_budget_default_ms(Some(5_000), Some(123_000), 16),
            (123_000, "env"),
            "env override must win over measured EMA"
        );
        assert_eq!(budget_floor_ms(Some(5_000), 16), 10_000);
        assert_eq!(budget_floor_ms(None, 16), 20_000);
        assert_eq!(budget_ema_update(0, 250), 250);
        assert_eq!(budget_ema_update(1_000, 250), 812);
        assert_eq!(slots_from(16, None, 2, 16), 8);
        assert_eq!(slots_from(2, None, 2, 16), 1);
        assert_eq!(slots_from(64, None, 2, 16), 16);
        assert_eq!(slots_from(16, Some(2), 2, 16), 2);
        assert_eq!(
            slots_from(16, Some(0), 2, 16),
            8,
            "0 env falls back to derived"
        );
        // Agent budget: no ceiling (900 s) and typed refusal at 0.
        let mut args = json!({"_budgetMs": 900_000});
        let (d, src) = take_budget(&mut args, None).expect("900s budget must be accepted");
        assert_eq!((d.as_millis(), src), (900_000, "agent"));
        let mut args = json!({"_budgetMs": 0});
        let e = take_budget(&mut args, Some(5_000)).expect_err("zero budget must refuse");
        assert!(e.to_string().contains("derivedFloorMs"), "{e}");
        let mut args = json!({});
        let (d, src) = take_budget(&mut args, Some(5_000)).expect("derived default");
        assert_eq!((d.as_millis(), src), (20_000, "derived"));
    }

    #[test]
    fn server_info_engines_match_crate_provenance() {
        let info = server_info();
        let browser = browser_engine::provenance();
        let desktop = desktop_engine::provenance();
        for (key, value) in browser
            .as_object()
            .expect("browser provenance is an object")
        {
            assert_eq!(
                &info["engines"]["browser"][key.as_str()],
                value,
                "browser provenance key {key} drifted"
            );
        }
        assert_eq!(info["engines"]["desktop"], desktop);
    }

    #[tokio::test]
    async fn finished_workers_are_pruned_from_the_task_list() {
        let state = std::sync::Arc::new(State::new());

        let mut finished = tokio::spawn(async {});
        assert!((&mut finished).await.is_ok(), "the empty worker completes");
        state.track(WorkerKind::Browser, finished).await;
        assert_eq!(
            state.tasks.lock().await.len(),
            1,
            "this cycle stores the handle; pruning happens on the next track"
        );

        let running = tokio::spawn(async {
            std::future::pending::<()>().await;
        });
        state.track(WorkerKind::Desktop, running).await;
        let tasks = state.tasks.lock().await;
        assert_eq!(tasks.len(), 1, "the finished handle was pruned");
        assert!(!tasks[0].handle.is_finished());
        assert_eq!(tasks[0].kind, WorkerKind::Desktop);
        for task in tasks.iter() {
            task.handle.abort();
        }
    }

    #[tokio::test]
    async fn a_panicking_engine_task_maps_to_a_typed_answer() {
        let mut worker = tokio::spawn(async {
            panic!("simulated engine panic");
        });
        let joined = (&mut worker).await;
        let failure = joined.expect_err("a panicking task must not yield a value");
        assert!(failure.is_panic(), "the join error names a panic");
        let envelope = engine_failure_envelope("snapshot", failure.is_panic());
        assert_eq!(envelope["isError"], json!(true));
        assert_eq!(envelope["structuredContent"]["code"], json!("error"));
        assert_eq!(
            envelope["structuredContent"]["reason"],
            json!("engine_panic")
        );
        assert_eq!(
            envelope["structuredContent"]["outcome"],
            json!("unknown"),
            "a panic is never reported as success"
        );
        assert_eq!(
            envelope["structuredContent"]["retry"],
            json!("unsafe"),
            "a panic can follow a delivered action"
        );
    }

    #[test]
    fn shutdown_abandonment_log_distinguishes_owned_attached_and_worker_kind() {
        assert_eq!(
            EngineKind::of(&json!({"cdpUrl": "http://127.0.0.1:9222"})),
            EngineKind::Attached
        );
        assert_eq!(EngineKind::of(&json!({})), EngineKind::Owned);

        let owned_browser = EngineKind::Owned.abandonment(Duration::from_secs(5), 2, 0);
        assert!(
            owned_browser.contains("shutdown (owned)"),
            "{owned_browser}"
        );
        assert!(
            owned_browser.contains("2 browser call(s)"),
            "{owned_browser}"
        );
        assert!(owned_browser.contains("restore"), "{owned_browser}");
        assert!(owned_browser.contains("UNVERIFIED"), "{owned_browser}");
        assert!(owned_browser.contains("closed next"), "{owned_browser}");
        assert!(!owned_browser.contains("desktop"), "{owned_browser}");

        let attached_desktop = EngineKind::Attached.abandonment(Duration::from_secs(30), 0, 3);
        assert!(
            attached_desktop.contains("shutdown (attached)"),
            "{attached_desktop}"
        );
        assert!(
            attached_desktop.contains("3 desktop job(s)"),
            "{attached_desktop}"
        );
        assert!(
            attached_desktop.contains("CANNOT be aborted"),
            "a desktop job is not browser cleanup: {attached_desktop}"
        );
        assert!(
            attached_desktop.contains("outcome is UNKNOWN"),
            "{attached_desktop}"
        );
        assert!(
            !attached_desktop.contains("page state")
                && !attached_desktop.contains("the attached engine keeps running"),
            "a desktop-only shutdown has no browser page clause: {attached_desktop}"
        );
        assert!(
            !attached_desktop.contains("browser call"),
            "{attached_desktop}"
        );

        let attached_browser = EngineKind::Attached.abandonment(Duration::from_secs(30), 2, 0);
        assert!(
            attached_browser.contains("keeps running") && attached_browser.contains("UNVERIFIED"),
            "an attached browser restore is never promised: {attached_browser}"
        );

        let mixed = EngineKind::Owned.abandonment(Duration::from_secs(5), 1, 1);
        assert!(mixed.contains("1 browser call(s)"), "{mixed}");
        assert!(mixed.contains("1 desktop job(s)"), "{mixed}");
        assert!(mixed.contains("closed next"), "{mixed}");
    }

    #[tokio::test]
    async fn a_cancelled_desktop_entry_is_kept_and_refuses_id_reuse() {
        let state = std::sync::Arc::new(State::new());
        let id = json!(41);
        let key = id_key(&id);
        let entry = Arc::new(DesktopCall {
            cancelled: AtomicBool::new(false),
        });
        state
            .desktop_calls
            .lock()
            .await
            .insert(key.clone(), entry.clone());
        let (tx, mut rx) = mpsc::unbounded_channel();
        cancel_call(&id, &state, &tx).await;
        assert!(
            entry.cancelled.load(Ordering::SeqCst),
            "the cancel flips this call's token"
        );
        assert!(
            state.desktop_calls.lock().await.contains_key(&key),
            "the entry stays until its worker ends"
        );
        assert!(
            rx.try_recv().is_err(),
            "desktop cancellation stays silent, per Puppet's contract"
        );

        dispatch_call(
            json!(41),
            "desktop_observe".to_string(),
            json!({"mode": "cursor"}),
            false,
            &state,
            &tx,
        )
        .await;
        let frame = rx
            .try_recv()
            .expect("a reused in-flight id is answered, never silently dropped");
        assert_eq!(frame["error"]["code"], json!(-32600), "frame: {frame}");
        assert_eq!(
            frame["error"]["data"]["reason"],
            json!("duplicate_in_flight"),
            "frame: {frame}"
        );
        assert!(
            state.desktop_calls.lock().await.contains_key(&key),
            "the earlier call keeps its own answer"
        );
    }
}

#[cfg(test)]
mod batch3_grace_tests {
    use super::*;

    #[test]
    fn batch3_teardown_grace_fallback_and_scaling() {
        let legacy = Duration::from_secs(30);
        assert_eq!(teardown_grace(0, legacy, 5000, 120_000), legacy);
        assert_eq!(
            teardown_grace(10_000, legacy, 5000, 120_000),
            Duration::from_secs(40)
        );
        assert_eq!(
            teardown_grace(10_000_000, legacy, 5000, 120_000),
            Duration::from_secs(120)
        );
        assert_eq!(eof_drain_attached(), EOF_DRAIN_ATTACHED);
    }
}

#[cfg(test)]
mod skills_frontmatter_tests {
    use super::*;

    fn frontmatter(bytes: &[u8]) -> Frontmatter {
        parse_frontmatter(bytes).expect("frontmatter parses")
    }

    #[test]
    fn crlf_frontmatter_parses_with_a_quoted_scalar_and_extra_keys() {
        let map = frontmatter(
            b"---\r\nname: demo\r\ndescription: \"Demo: quoted colon space\"\r\nlicense: MIT\r\n---\r\n# demo\r\n",
        );
        assert_eq!(map["name"], json!("demo"));
        assert_eq!(map["description"], json!("Demo: quoted colon space"));
        assert_eq!(map["license"], json!("MIT"));
        assert_eq!(map.len(), 3, "every frontmatter key is returned: {map:?}");
    }

    #[test]
    fn quoted_scalars_parse_double_and_single_quotes() {
        let map = frontmatter(
            b"---\nname: demo\ndescription: \"Say \\\"hi\\\": ok\"\nnote: 'It''s fine: really'\n---\n",
        );
        assert_eq!(map["description"], json!("Say \"hi\": ok"));
        assert_eq!(map["note"], json!("It's fine: really"));
    }

    #[test]
    fn unquoted_colon_space_is_refused_with_a_reason() {
        let err = parse_frontmatter(
            b"---\nname: demo\ndescription: Drive tools without guessing grammar: rect conventions.\n---\n",
        )
        .expect_err("an unquoted ': ' value must be refused");
        assert!(
            err.contains("': '"),
            "reason names the colon-space hazard: {err}"
        );
        assert!(err.contains("description"), "reason names the key: {err}");
    }

    #[test]
    fn a_skill_with_an_unquoted_colon_description_is_skipped_not_published() {
        static SKILL: SkillFile = SkillFile {
            skill: "demo",
            rel: "SKILL.md",
            bytes: b"---\nname: demo\ndescription: bad: colon\n---\n# demo\n",
            digest: "sha256:00",
            size: 1,
        };
        assert!(
            build_skill_from("demo", &[&SKILL]).is_none(),
            "the skill is skipped, not served with a broken description"
        );
    }

    #[test]
    fn unknown_lines_block_values_and_multiline_values_keep_the_skill() {
        static SKILL: SkillFile = SkillFile {
            skill: "demo",
            rel: "SKILL.md",
            bytes: b"---\nname: demo\ndescription: >-\n  Folded description\n  across two lines\nlicense: MIT\ntags:\n  - one\n  - two\nnot a mapping line\n---\n# demo\n",
            digest: "sha256:00",
            size: 1,
        };
        let skill = build_skill_from("demo", &[&SKILL]).expect("skill survives");
        let fm = &skill["frontmatter"];
        assert_eq!(fm["name"], json!("demo"));
        assert_eq!(
            fm["description"],
            json!("Folded description across two lines")
        );
        assert_eq!(fm["license"], json!("MIT"), "extra key is published: {fm}");
        assert_eq!(fm["tags"], json!(["one", "two"]), "list value parses: {fm}");
        assert!(fm.get("uri").is_none(), "no phantom key: {fm}");
        assert_eq!(skill["uri"], json!("skill://demo/SKILL.md"));
        assert_eq!(skill["resources"][0]["uri"], json!("skill://demo/SKILL.md"));
    }

    #[test]
    fn literal_block_scalar_keeps_its_newlines() {
        let map = frontmatter(b"---\nname: demo\ndescription: |\n  first\n  second\n---\n");
        assert_eq!(map["description"], json!("first\nsecond\n"));
    }

    #[test]
    fn name_and_description_caps_refuse_with_a_reason() {
        let long_name = "a".repeat(65);
        let mut map = Frontmatter::new();
        map.insert("name".to_string(), json!(long_name));
        map.insert("description".to_string(), json!("ok"));
        let err = skill_frontmatter_fields(&map, &long_name).expect_err("65-byte name refused");
        assert!(err.contains("limit 64"), "reason names the limit: {err}");

        let long_description = "d".repeat(1025);
        let mut map = Frontmatter::new();
        map.insert("name".to_string(), json!("demo"));
        map.insert("description".to_string(), json!(long_description));
        let err =
            skill_frontmatter_fields(&map, "demo").expect_err("1025-byte description refused");
        assert!(err.contains("limit 1024"), "reason names the limit: {err}");

        let mut map = Frontmatter::new();
        map.insert("name".to_string(), json!("demo"));
        map.insert("description".to_string(), json!("d".repeat(1024)));
        assert!(
            skill_frontmatter_fields(&map, "demo").is_ok(),
            "1024-byte description is accepted"
        );
    }

    #[test]
    fn embedded_skills_publish_their_parsed_frontmatter_and_resource_description() {
        let listed = resources_list_result(&json!({}));
        for name in ["routing", "hand-driving"] {
            let skill = build_skill(name).unwrap_or_else(|| panic!("{name} builds"));
            assert_eq!(skill["frontmatter"]["name"], json!(name));
            let description = skill["frontmatter"]["description"]
                .as_str()
                .unwrap_or_else(|| panic!("{name} description"));
            assert!(!description.is_empty());

            // resources/list: SKILL.md is named after the skill and carries
            // the frontmatter description.
            let uri = format!("skill://{name}/SKILL.md");
            let entry = listed["resources"]
                .as_array()
                .expect("resources")
                .iter()
                .find(|r| r["uri"] == uri.as_str())
                .unwrap_or_else(|| panic!("{name} SKILL.md resource"));
            assert_eq!(entry["name"], json!(name));
            assert_eq!(entry["description"], json!(description));
            assert_eq!(entry["mimeType"], json!("text/markdown"));

            let raw = SKILL_FILES
                .iter()
                .find(|f| f.skill == name && f.rel == "SKILL.md")
                .expect("embedded SKILL.md")
                .bytes;
            let raw_text = std::str::from_utf8(raw).expect("utf8 SKILL.md");

            // prompts/get: body only, no frontmatter, starts at the heading.
            let prompt = prompts_get_result(name).expect("prompt");
            let text = prompt["messages"][0]["content"]["text"]
                .as_str()
                .expect("prompt text");
            assert!(
                !text.starts_with("---"),
                "{name} prompt keeps fence: {text:?}"
            );
            assert!(
                !text.starts_with('\n') && !text.starts_with("\r\n"),
                "{name} prompt has leading blank lines: {text:?}"
            );
            assert!(
                text.starts_with("# "),
                "{name} prompt starts at heading: {text:?}"
            );
            let close = raw_text
                .find("\n---\n")
                .map(|at| at + "\n---\n".len())
                .expect("frontmatter close");
            let expected_body = raw_text[close..].trim_start_matches(['\r', '\n']);
            assert_eq!(
                text.as_bytes(),
                expected_body.as_bytes(),
                "{name} prompt body is SKILL.md after the frontmatter, byte-exact"
            );

            // skills/get keeps the parsed frontmatter and raw digest/size.
            let got = skills_get_result(&uri).expect("skills/get");
            assert_eq!(got["skill"]["frontmatter"]["name"], json!(name));
            assert_eq!(
                got["skill"]["frontmatter"]["description"],
                json!(description)
            );
            let resource = got["skill"]["resources"]
                .as_array()
                .expect("resources")
                .iter()
                .find(|r| r["uri"] == uri.as_str())
                .expect("SKILL.md resource entry");
            assert_eq!(resource["size"], json!(raw.len() as u64));
            assert!(resource["digest"]
                .as_str()
                .is_some_and(|d| d.starts_with("sha256:")));

            // resources/read stays byte-exact, frontmatter included.
            let read = resources_read_result(&uri).expect("resources/read");
            assert_eq!(read["contents"][0]["text"], json!(raw_text));
            assert_eq!(
                read["contents"][0]["text"].as_str().unwrap().as_bytes(),
                raw
            );
        }
    }

    #[test]
    fn prompt_body_strips_only_the_frontmatter_block() {
        assert_eq!(
            skill_body("---\r\nname: demo\r\ndescription: x\r\n---\r\n\r\n# demo\r\nbody\r\n"),
            "# demo\r\nbody\r\n"
        );
        assert_eq!(
            skill_body("\u{feff}---\nname: demo\n---\n\n\n# demo\n"),
            "# demo\n"
        );
        assert_eq!(skill_body("# no frontmatter\n"), "# no frontmatter\n");
        assert_eq!(skill_body("---\nname: demo\n"), "---\nname: demo\n");
        assert_eq!(skill_body("---\nname: demo\n---\n"), "");
    }
}

#[cfg(test)]
mod invalid_args_hint_tests {
    use super::*;

    async fn call_frame(name: &str, args: Value) -> Value {
        let state = Arc::new(State::new());
        let (tx, mut rx) = mpsc::unbounded_channel();
        dispatch_call(json!(1), name.to_string(), args, false, &state, &tx).await;
        tokio::time::timeout(Duration::from_secs(20), rx.recv())
            .await
            .expect("a reply frame within 20 s")
            .expect("the channel yields a frame")
    }

    fn sc_of(envelope: &Value) -> &Value {
        &envelope["structuredContent"]
    }

    #[tokio::test]
    async fn hand_status_reports_nine_tools_zero_aliases_and_focus_pin() {
        let frame = call_frame("hand_status", json!({})).await;
        let result = &frame["result"];
        let sc = &result["structuredContent"];
        assert_eq!(sc["tools"], json!(9), "{frame}");
        assert_eq!(sc["aliases"], json!(0), "{frame}");
        assert_eq!(
            sc["focusPin"],
            desktop_engine::focus::status_value(),
            "{frame}"
        );
        assert_eq!(
            sc["watch"],
            desktop_engine::watch::status_value(),
            "{frame}"
        );
        assert!(sc.get("instructions").is_some(), "{frame}");
        assert_eq!(
            sc["memory"]["customInstructions"],
            sc["instructions"].is_string(),
            "{frame}"
        );
        assert!(sc["memory"]["customInstructionsChars"].is_u64(), "{frame}");
        assert!(
            result["content"][0]["text"]
                .as_str()
                .is_some_and(|s| s.contains("tools=9 aliases=0")),
            "{frame}"
        );
    }

    #[test]
    fn custom_instructions_append_within_the_4096_byte_budget() {
        let base = instructions();
        let base = base
            .split("\nCustom instructions: ")
            .next()
            .unwrap_or(&base)
            .to_string();
        let short = instructions_with_custom(base.clone(), Some("Prefer mode=tree"));
        assert!(short.len() <= INSTRUCTIONS_BUDGET);
        assert!(
            short.contains("Custom instructions: Prefer mode=tree"),
            "{short}"
        );
        for name in surface::NEW_TOOLS {
            assert!(short.contains(name), "custom instructions lost {name}");
        }
        let huge = "x".repeat(INSTRUCTIONS_BUDGET * 2);
        let clamped = instructions_with_custom(base, Some(&huge));
        assert!(clamped.len() <= INSTRUCTIONS_BUDGET, "{}", clamped.len());
        assert!(
            clamped.contains("Custom instructions:"),
            "custom instructions must be appended even when truncated"
        );
        assert!(
            clamped.contains("never the foreground window"),
            "protocol rules must survive custom instruction truncation"
        );
        assert!(
            clamped.is_char_boundary(clamped.len()),
            "truncation must land on a UTF-8 boundary"
        );
    }

    #[test]
    fn budget_mismatch_carries_expected_and_example() {
        let mut args = json!({"_budgetMs": 0});
        let envelope = take_budget(&mut args, Some(5_000)).expect_err("zero budget refused");
        assert_eq!(envelope["isError"], json!(true));
        let sc = sc_of(&envelope);
        assert_eq!(sc["code"], json!("invalid_args"));
        assert_eq!(sc["reason"], json!("budget_mismatch"));
        assert_eq!(sc["arg"], json!("_budgetMs"));
        assert_eq!(sc["budgetCeilingMs"], json!(AGENT_BUDGET_MS_CEILING));
        assert_eq!(
            sc["derivedFloorMs"],
            json!(budget_floor_ms(Some(5_000), available_cores()))
        );
        let expected = sc["expected"].as_str().expect("expected is a string");
        assert!(expected.contains("positive integer"), "{expected}");
        assert!(
            expected.contains(&AGENT_BUDGET_MS_CEILING.to_string()),
            "{expected}"
        );
        assert_eq!(sc["example"], json!("{\"_budgetMs\":60000}"));

        let mut over = json!({"_budgetMs": AGENT_BUDGET_MS_CEILING + 1});
        let envelope = take_budget(&mut over, None).expect_err("over-ceiling budget refused");
        let sc = sc_of(&envelope);
        assert_eq!(sc["reason"], json!("budget_mismatch"));
        assert!(sc["expected"].as_str().is_some(), "{sc}");
        assert_eq!(sc["example"], json!("{\"_budgetMs\":60000}"));
    }

    #[test]
    fn launch_bad_value_hints_name_the_accepted_shape() {
        let envelope = launch_options_from_args(&json!({"backend": "bogus"}))
            .expect_err("bad backend is refused");
        let sc = sc_of(&envelope);
        assert_eq!(sc["code"], json!("invalid_args"));
        assert_eq!(sc["reason"], json!("bad_value"));
        assert_eq!(sc["tool"], json!("browser_session"));
        assert_eq!(sc["arg"], json!("backend"));
        assert!(
            sc["expected"]
                .as_str()
                .is_some_and(|s| s.contains("obscura|chromium|attach")),
            "{sc}"
        );
        assert!(
            sc["example"]
                .as_str()
                .is_some_and(|s| s.contains("\"backend\":\"chromium\"")),
            "{sc}"
        );

        let envelope = launch_options_from_args(&json!({"viewport": {"width": 0, "height": 720}}))
            .expect_err("bad viewport is refused");
        let sc = sc_of(&envelope);
        assert_eq!(sc["arg"], json!("viewport"));
        assert!(
            sc["expected"]
                .as_str()
                .is_some_and(|s| s.contains("width") && s.contains("height")),
            "{sc}"
        );
        assert!(
            sc["example"]
                .as_str()
                .is_some_and(|s| s.contains("\"viewport\"")),
            "{sc}"
        );

        let envelope = launch_options_from_args(&json!({"headed": "yes"}))
            .expect_err("non-boolean headed is refused");
        let sc = sc_of(&envelope);
        assert_eq!(sc["arg"], json!("headed"));
        assert!(
            sc["expected"]
                .as_str()
                .is_some_and(|s| s.contains("boolean")),
            "{sc}"
        );
    }

    #[tokio::test]
    async fn browser_session_new_tab_is_typed_invalid_args_with_expected_and_example() {
        let frame = call_frame("browser_session", json!({"action": "new_tab"})).await;
        assert!(
            frame.get("error").is_none(),
            "invalid_args stays a tool result, not a JSON-RPC error: {frame}"
        );
        let result = &frame["result"];
        assert_eq!(result["isError"], json!(true), "{result}");
        let sc = sc_of(result);
        assert_eq!(sc["code"], json!("invalid_args"));
        assert_eq!(sc["reason"], json!("bad_value"));
        assert_eq!(sc["tool"], json!("browser_session"));
        let expected = sc["expected"].as_str().expect("expected is a string");
        for needle in [
            "launch",
            "attach",
            "detach",
            "close",
            "tab",
            "context",
            "viewport",
            "list|new|select|close",
        ] {
            assert!(
                expected.contains(needle),
                "expected omits {needle}: {expected}"
            );
        }
        assert_eq!(
            sc["example"],
            json!("{\"action\":\"tab\",\"subAction\":\"new\"}")
        );
    }

    #[tokio::test]
    async fn attach_without_confirm_carries_expected_and_example() {
        let frame = call_frame(
            "browser_session",
            json!({"action": "attach", "endpoint": "http://127.0.0.1:9222"}),
        )
        .await;
        let result = &frame["result"];
        assert_eq!(result["isError"], json!(true), "{result}");
        let sc = sc_of(result);
        assert_eq!(sc["code"], json!("invalid_args"));
        assert_eq!(sc["reason"], json!("confirm_required"));
        assert_eq!(sc["tool"], json!("browser_session"));
        assert_eq!(sc["arg"], json!("confirm"));
        let expected = sc["expected"].as_str().expect("expected is a string");
        assert!(
            expected.contains("confirm") && expected.contains("true"),
            "{expected}"
        );
        assert_eq!(
            sc["example"],
            json!(
                "{\"action\":\"attach\",\"endpoint\":\"http://127.0.0.1:9222\",\"confirm\":true}"
            )
        );
    }

    #[tokio::test]
    async fn attach_without_endpoint_carries_expected_and_example() {
        let saved = std::env::var("GLADIUS_CDP_URL").ok();
        std::env::remove_var("GLADIUS_CDP_URL");
        let frame = call_frame(
            "browser_session",
            json!({"action": "attach", "confirm": true}),
        )
        .await;
        if let Some(v) = saved {
            std::env::set_var("GLADIUS_CDP_URL", v);
        }
        let result = &frame["result"];
        assert_eq!(result["isError"], json!(true), "{result}");
        let sc = sc_of(result);
        assert_eq!(sc["code"], json!("invalid_args"));
        assert_eq!(sc["reason"], json!("missing_arg"));
        assert_eq!(sc["tool"], json!("browser_session"));
        assert_eq!(sc["arg"], json!("endpoint"));
        let expected = sc["expected"].as_str().expect("expected is a string");
        assert!(expected.contains("endpoint"), "{expected}");
        assert_eq!(
            sc["example"],
            json!(
                "{\"action\":\"attach\",\"endpoint\":\"http://127.0.0.1:9222\",\"confirm\":true}"
            )
        );
    }

    #[tokio::test]
    async fn unknown_tool_hints_nearest_published_tool() {
        let frame = call_frame("browser_observe2", json!({})).await;
        assert_eq!(
            frame["error"]["code"],
            json!(-32602),
            "framing stays JSON-RPC -32602: {frame}"
        );
        assert!(frame.get("result").is_none(), "{frame}");
        let data = &frame["error"]["data"];
        assert_eq!(data["code"], json!("invalid_args"));
        assert_eq!(data["reason"], json!("unknown_tool"));
        assert_eq!(data["name"], json!("browser_observe2"));
        assert_eq!(data["did_you_mean"], json!("use tool browser_observe"));
        let expected = data["expected"].as_str().expect("expected is a string");
        for needle in ["browser_observe", "desktop_act", "hand_status"] {
            assert!(
                expected.contains(needle),
                "expected omits {needle}: {expected}"
            );
        }
        assert!(
            data["example"]
                .as_str()
                .is_some_and(|s| s.contains("browser_observe")),
            "{data}"
        );

        let frame = call_frame("desktop_actt", json!({})).await;
        assert_eq!(frame["error"]["code"], json!(-32602), "{frame}");
        assert_eq!(
            frame["error"]["data"]["did_you_mean"],
            json!("use tool desktop_act")
        );

        let frame = call_frame("browser_navigat", json!({})).await;
        assert_eq!(frame["error"]["code"], json!(-32602), "{frame}");
        assert_eq!(
            frame["error"]["data"]["did_you_mean"],
            json!("use tool browser_act"),
            "a near legacy name resolves to its replacement: {frame}"
        );

        for (removed, hint) in [
            ("browser_wait", "use tool browser_act"),
            ("desktop_wait", "use tool desktop_act"),
            ("browser_snapshot", "use tool browser_observe"),
            ("desktop_list_windows", "use tool desktop_observe"),
            ("browser_pilot", "use tool browser_shot"),
        ] {
            let frame = call_frame(removed, json!({})).await;
            assert_eq!(frame["error"]["code"], json!(-32602), "{frame}");
            let data = &frame["error"]["data"];
            assert_eq!(data["reason"], json!("unknown_tool"), "{frame}");
            assert_eq!(data["did_you_mean"], json!(hint), "{frame}");
            assert!(data.get("deprecated").is_none(), "{frame}");
        }
    }

    #[tokio::test]
    async fn desktop_act_bare_string_actions_item_is_typed_invalid_args() {
        let state = Arc::new(State::new());
        let (tx, mut rx) = mpsc::unbounded_channel();
        dispatch_call(
            json!(1),
            "desktop_act".to_string(),
            json!({"actions": ["type"]}),
            false,
            &state,
            &tx,
        )
        .await;
        let frame = rx.try_recv().expect("refused before any worker starts");
        assert!(frame.get("error").is_none(), "{frame}");
        let result = &frame["result"];
        assert_eq!(result["isError"], json!(true), "{result}");
        let sc = sc_of(result);
        assert_eq!(sc["code"], json!("invalid_args"));
        assert_eq!(sc["reason"], json!("bad_value"));
        assert_eq!(sc["tool"], json!("desktop_act"));
        assert_eq!(sc["arg"], json!("actions"));
        let expected = sc["expected"].as_str().expect("expected is a string");
        assert!(
            expected.contains("{\"type\":\"<action>\",\"text\":\"...\"}"),
            "{expected}"
        );
        assert!(expected.contains("not bare strings"), "{expected}");
        let example = sc["example"].as_str().expect("example is a string");
        assert!(
            example.contains("{\"type\":\"type\",\"text\":\"hello\"}"),
            "{example}"
        );
        assert!(
            state.desktop_calls.lock().await.is_empty(),
            "nothing was registered or run"
        );
    }

    #[tokio::test]
    async fn browser_observe_with_url_hints_goto_and_keeps_engine_fields() {
        let frame = call_frame("browser_observe", json!({"url": "https://example.com"})).await;
        assert!(frame.get("error").is_none(), "{frame}");
        let result = &frame["result"];
        assert_eq!(result["isError"], json!(true), "{result}");
        let sc = sc_of(result);
        assert_eq!(sc["code"], json!("invalid_args"), "engine code kept: {sc}");
        assert_eq!(
            sc["reason"],
            json!("unknown_arg"),
            "engine reason kept: {sc}"
        );
        assert_eq!(sc["tool"], json!("snapshot"), "engine tool kept: {sc}");
        assert_eq!(sc["arg"], json!("url"));
        assert!(sc["received"].is_array(), "engine received kept: {sc}");
        let expected = sc["expected"].as_str().expect("expected is a string");
        assert!(
            expected.contains("url is not a parameter of browser_observe"),
            "{expected}"
        );
        assert!(expected.contains("mode=fetch"), "{expected}");
        assert!(
            expected.contains("browser_act") && expected.contains("goto"),
            "{expected}"
        );
        let example = sc["example"].as_str().expect("example is a string");
        assert!(
            example.contains("\"action\":\"goto\"") && example.contains("https://example.com"),
            "{example}"
        );

        let mut unrelated = json!({"structuredContent": {"code": "invalid_args", "reason": "unknown_arg", "arg": "foo"}});
        enrich_browser_observe_url_error(&mut unrelated);
        assert!(
            unrelated["structuredContent"].get("expected").is_none(),
            "only the url argument is enriched: {unrelated}"
        );
    }
}
