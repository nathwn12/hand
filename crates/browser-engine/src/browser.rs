use std::collections::{HashMap, HashSet, VecDeque};
use std::process::Stdio;
use std::sync::{
    atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering},
    Arc, Mutex,
};
use std::time::{Duration, Instant, SystemTime};

use futures_util::{SinkExt, StreamExt};
use serde_json::{json, Value};
use tokio::process::Command;
use tokio::sync::{oneshot, Mutex as AsyncMutex};

use crate::tools::{typed_marker, ToolCode, ToolReason};
use tokio_tungstenite::{
    connect_async_with_config,
    tungstenite::{
        client::IntoClientRequest, handshake::client::Request as WsRequest,
        http::Uri as TungsteniteHttpUri, Message,
    },
    MaybeTlsStream, WebSocketStream,
};

type WsStream = WebSocketStream<MaybeTlsStream<tokio::net::TcpStream>>;
type WsSink = futures_util::stream::SplitSink<WsStream, Message>;
type WsReader = futures_util::stream::SplitStream<WsStream>;

const CDP_MAX_PAYLOAD: usize = 512 << 20;

fn cdp_ws_config() -> tokio_tungstenite::tungstenite::protocol::WebSocketConfig {
    tokio_tungstenite::tungstenite::protocol::WebSocketConfig::default()
        .max_message_size(Some(CDP_MAX_PAYLOAD))
        .max_frame_size(Some(CDP_MAX_PAYLOAD))
}

#[derive(Clone, Debug)]
pub struct DialogRecord {
    pub dtype: String,
    pub message: String,
    pub url: String,
    pub accepted: bool,
}

#[derive(Clone, Debug)]
pub struct ConsoleMsg {
    pub mtype: String,
    pub text: String,
    pub url: String,
    pub line: i64,
    pub ts: u64,
}

impl ConsoleMsg {
    fn json(&self) -> Value {
        json!({"type": self.mtype, "text": self.text, "url": self.url,
               "line": self.line, "ts": self.ts})
    }
}

pub const CONSOLE_CAP: usize = 200;

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

#[derive(Clone, Debug)]
pub struct NetEntry {
    pub request_id: String,
    pub method: String,
    pub url: String,
    pub rtype: String,
    pub status: Option<i64>,
    pub mime: String,
    pub finished: bool,
    pub failed: bool,
    pub error_text: String,
    pub blocked_reason: Option<String>,
    pub canceled: Option<bool>,
    pub ts: u64,
}

impl NetEntry {
    fn json(&self) -> Value {
        json!({"requestId": self.request_id, "method": self.method,
               "url": self.url, "type": self.rtype,
               "status": self.status, "mime": self.mime,
               "finished": self.finished, "failed": self.failed,
               "errorText": self.error_text,
               "blockedReason": self.blocked_reason, "canceled": self.canceled,
               "ts": self.ts})
    }
}

#[derive(Clone, Debug)]
pub(crate) struct ScreencastFrame {
    pub data: String,
    pub metadata_ts: Option<f64>,
    pub session_id: String,
    pub received_ms: u64,
}

pub(crate) const SCREENCAST_CAP: usize = 1200;

#[derive(Clone, Debug, Default)]
struct NavObs {
    armed: bool,
    doc_id: Option<String>,
    start_ts: Option<f64>,
    status: Option<i64>,
    response_ts: Option<f64>,
    finish_ts: Option<f64>,
    redirects: Vec<Value>,
    failure: Option<Value>,
}

impl NavObs {
    fn observed(self) -> Value {
        let t0 = self.start_ts.unwrap_or(0.0);
        let ms = |t: Option<f64>| t.map(|x| ((x - t0) * 1000.0).max(0.0));
        let mut out = json!({
            "status": self.status,
            "redirects": self.redirects,
            "timings": {"request": ms(self.start_ts).unwrap_or(0.0),
                        "response": ms(self.response_ts),
                        "finish": ms(self.finish_ts)},
        });
        if self.status.is_none() {
            out["note"] = json!("no network response for this navigation (client-side or non-HTTP target); status is null");
        }
        out
    }
}

pub const NET_CAP: usize = 500;

#[derive(Clone, Debug)]
pub struct DialogPolicy {
    pub accept: bool,
    pub prompt_text: String,
}

impl Default for DialogPolicy {
    fn default() -> Self {
        DialogPolicy {
            accept: true,
            prompt_text: String::new(),
        }
    }
}

struct Shared {
    sink: AsyncMutex<WsSink>,
    pending: Arc<Mutex<HashMap<u64, oneshot::Sender<Value>>>>,
    next_id: AtomicU64,
    session: AsyncMutex<Option<String>>,
    target: AsyncMutex<Option<String>>,
    dead: AtomicBool,
    owned: AtomicBool,
    dialog: AsyncMutex<Option<DialogRecord>>,
    load_notify: tokio::sync::Notify,
    tab_order: AsyncMutex<Vec<String>>,
    console: AsyncMutex<VecDeque<ConsoleMsg>>,
    net_inflight: AsyncMutex<HashSet<String>>,
    net_notify: tokio::sync::Notify,
    net_enabled: AsyncMutex<HashSet<String>>,
    ax_enabled: AsyncMutex<HashSet<String>>,
    viewport: AsyncMutex<Option<Value>>,
    net_log: AsyncMutex<VecDeque<NetEntry>>,
    screencast_frames: AsyncMutex<VecDeque<ScreencastFrame>>,
    nav_obs: AsyncMutex<NavObs>,
    downloads: AsyncMutex<HashMap<String, Value>>,
    download_notify: Arc<tokio::sync::Notify>,
    fetch_events: AsyncMutex<VecDeque<Value>>,
    fetch_notify: Arc<tokio::sync::Notify>,
    dialog_policy: AsyncMutex<DialogPolicy>,
    extra_sessions: AsyncMutex<HashMap<String, String>>,
    capture: Arc<AsyncMutex<()>>,
    excluded_contexts: Arc<Mutex<HashMap<String, String>>>,
}

fn no_excluded_contexts() -> Arc<Mutex<HashMap<String, String>>> {
    Arc::new(Mutex::new(HashMap::new()))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EngineOwnership {
    Owned,
    Attached,
}

impl EngineOwnership {
    pub fn as_str(self) -> &'static str {
        match self {
            EngineOwnership::Owned => "owned",
            EngineOwnership::Attached => "attached",
        }
    }
}

enum Engine {
    Owned {
        child: Box<tokio::process::Child>,
        pid: u32,
        #[cfg(windows)]
        _job: Option<std::os::windows::io::OwnedHandle>,
        _record: Option<PidRecord>,
        _profile: ProfileDir,
    },
    OwnedObscura {
        child: Box<tokio::process::Child>,
        pid: u32,
        #[cfg(windows)]
        _job: Option<std::os::windows::io::OwnedHandle>,
    },
    Attached {
        cdp_url: String,
    },
}

struct Inner {
    engine: Engine,
    shared: Arc<Shared>,
    reader: tokio::task::JoinHandle<()>,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum BackendCaps {
    Render,
    DomOnly,
}

pub fn parse_backend_caps(s: &str) -> Result<BackendCaps, String> {
    match s.trim().to_ascii_lowercase().as_str() {
        "render" => Ok(BackendCaps::Render),
        "dom-only" => Ok(BackendCaps::DomOnly),
        other => Err(format!(
            "GLADIUS_BACKEND_CAPS: unknown value '{other}' (want 'render' or 'dom-only')"
        )),
    }
}

pub fn backend_caps() -> Result<BackendCaps, String> {
    match std::env::var("GLADIUS_BACKEND_CAPS") {
        Ok(v) if !v.trim().is_empty() => parse_backend_caps(&v),
        _ => Ok(BackendCaps::Render),
    }
}

pub fn cdp_url_override() -> Option<String> {
    std::env::var("GLADIUS_CDP_URL")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

pub fn backend_name() -> String {
    if cdp_url_override().is_some() {
        "external-cdp".to_string()
    } else if obscura_selected() {
        "obscura".to_string()
    } else {
        "chromium".to_string()
    }
}

pub fn backend_info() -> Value {
    let caps = match backend_caps() {
        Ok(BackendCaps::DomOnly) => "dom-only",
        Ok(BackendCaps::Render) => "render",
        Err(_) => "invalid",
    };
    match cdp_url_override() {
        Some(url) => json!({"backend": backend_name(), "caps": caps, "cdpUrl": url}),
        None => json!({"backend": backend_name(), "caps": caps}),
    }
}

fn new_shared(sink: WsSink, excluded_contexts: Arc<Mutex<HashMap<String, String>>>) -> Arc<Shared> {
    Arc::new(Shared {
        sink: AsyncMutex::new(sink),
        pending: Arc::new(Mutex::new(HashMap::new())),
        next_id: AtomicU64::new(1),
        session: AsyncMutex::new(None),
        target: AsyncMutex::new(None),
        dead: AtomicBool::new(false),
        owned: AtomicBool::new(false),
        dialog: AsyncMutex::new(None),
        load_notify: tokio::sync::Notify::new(),
        tab_order: AsyncMutex::new(Vec::new()),
        console: AsyncMutex::new(VecDeque::new()),
        net_inflight: AsyncMutex::new(HashSet::new()),
        net_notify: tokio::sync::Notify::new(),
        net_enabled: AsyncMutex::new(HashSet::new()),
        ax_enabled: AsyncMutex::new(HashSet::new()),
        viewport: AsyncMutex::new(None),
        net_log: AsyncMutex::new(VecDeque::new()),
        screencast_frames: AsyncMutex::new(VecDeque::new()),
        nav_obs: AsyncMutex::new(NavObs::default()),
        downloads: AsyncMutex::new(HashMap::new()),
        download_notify: Arc::new(tokio::sync::Notify::new()),
        fetch_events: AsyncMutex::new(VecDeque::new()),
        fetch_notify: Arc::new(tokio::sync::Notify::new()),
        dialog_policy: AsyncMutex::new(DialogPolicy::default()),
        extra_sessions: AsyncMutex::new(HashMap::new()),
        capture: Arc::new(AsyncMutex::new(())),
        excluded_contexts,
    })
}

async fn resolve_ws_url(raw: &str) -> Result<String, String> {
    let s = raw.trim();
    if s.starts_with("ws://") || s.starts_with("wss://") {
        return Ok(s.to_string());
    }
    if s.starts_with("http://") || s.starts_with("https://") {
        let base = s.trim_end_matches('/');
        let ver_url = if base.ends_with("/json/version") {
            base.to_string()
        } else {
            format!("{base}/json/version")
        };
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(10))
            .build()
            .map_err(|e| format!("cdp http client: {e}"))?;
        let resp = client
            .get(&ver_url)
            .send()
            .await
            .map_err(|e| format!("cdp GET {ver_url}: {e}"))?;
        if !resp.status().is_success() {
            return Err(format!("cdp GET {ver_url}: http {}", resp.status()));
        }
        let text = resp
            .text()
            .await
            .map_err(|e| format!("cdp GET {ver_url} body: {e}"))?;
        let v: Value =
            serde_json::from_str(&text).map_err(|e| format!("cdp {ver_url}: bad json: {e}"))?;
        let ws = v
            .get("webSocketDebuggerUrl")
            .and_then(|x| x.as_str())
            .unwrap_or("")
            .to_string();
        if ws.is_empty() {
            return Err(format!(
                "cdp {ver_url}: no webSocketDebuggerUrl in response"
            ));
        }
        return Ok(ws);
    }
    Err("GLADIUS_CDP_URL must be a ws://, wss://, http:// or https:// endpoint".to_string())
}

async fn attach(
    raw: &str,
    excluded_contexts: Arc<Mutex<HashMap<String, String>>>,
) -> Result<Inner, String> {
    let ws_url = resolve_ws_url(raw).await?;
    debug_eprintln!("[gladius] backend: external-cdp {ws_url} (attach; engine not owned)");
    let (ws, _) = connect_async_with_config(&ws_url, Some(cdp_ws_config()), false)
        .await
        .map_err(|e| format!("ws connect {ws_url}: {e}"))?;
    let (sink, stream) = ws.split();
    let shared = new_shared(sink, excluded_contexts);
    let reader = tokio::spawn(reader_loop(stream, shared.clone()));
    debug_eprintln!("[gladius] browser ready attached external-cdp");
    Ok(Inner {
        engine: Engine::Attached { cdp_url: ws_url },
        shared,
        reader,
    })
}

#[derive(Clone)]
pub struct RefEntry {
    pub label: String,
    pub backend: Option<i64>,
    pub frame: Option<String>,
    pub session: Option<String>,
}

#[derive(Clone)]
pub struct SnapshotCache {
    pub id: String,
    pub mode: String,
    pub frame: String,
    pub scope: String,
    pub lines: Vec<String>,
    pub text: String,
    pub url: String,
    pub title: String,
    pub nodes: Vec<Value>,
    pub start: usize,
    pub ref_lo: String,
    pub ref_hi: String,
    pub viewport: Option<Value>,
}

#[derive(Clone)]
pub struct AxHashState {
    pub key: String,
    pub hash: u64,
    pub generation: u64,
}

pub struct ContextPage {
    pub browser_context_id: String,
    pub context: String,
    pub target: String,
    pub session: String,
    pub url: String,
    pub title: String,
}

pub(crate) struct DragInterceptGuard {
    shared: Arc<Shared>,
    done: bool,
}

impl DragInterceptGuard {
    pub(crate) async fn disable(mut self) -> Result<(), String> {
        self.done = true;
        send_session(
            &self.shared,
            "Input.setInterceptDrags",
            json!({"enabled": false}),
        )
        .await
        .map(|_| ())
    }
}

impl Drop for DragInterceptGuard {
    fn drop(&mut self) {
        if self.done {
            return;
        }
        let shared = self.shared.clone();
        tokio::spawn(async move {
            let _ = send_session(
                &shared,
                "Input.setInterceptDrags",
                json!({"enabled": false}),
            )
            .await;
        });
    }
}

pub struct Browser {
    id: u64,
    state: AsyncMutex<Option<Inner>>,
    pid: Mutex<Option<u32>>,
    launch_lock: AsyncMutex<()>,
    respawn_used: AtomicBool,
    refs: AsyncMutex<HashMap<String, RefEntry>>,
    snap_url: AsyncMutex<String>,
    ref_seq: std::sync::atomic::AtomicUsize,
    snap_seq: std::sync::atomic::AtomicUsize,
    snap_cache: AsyncMutex<Option<SnapshotCache>>,
    ax_hash: AsyncMutex<Option<AxHashState>>,
    snapshot_lock: AsyncMutex<()>,
    excluded_contexts: Arc<Mutex<HashMap<String, String>>>,
    generation: AtomicU64,
}

#[derive(Clone)]
pub(crate) struct CdpSender {
    shared: Arc<Shared>,
}

impl CdpSender {
    pub(crate) async fn send(
        &self,
        method: &str,
        params: Value,
        session: Option<String>,
    ) -> Result<Value, String> {
        if self.shared.dead.load(Ordering::SeqCst) {
            return Err(format!("cdp: engine connection closed before {method}"));
        }
        send_raw(&self.shared, method, params, session).await
    }

    pub(crate) async fn take_fetch_events(&self) -> Vec<Value> {
        let mut q = self.shared.fetch_events.lock().await;
        q.drain(..).collect()
    }

    pub(crate) fn fetch_notify(&self) -> Arc<tokio::sync::Notify> {
        self.shared.fetch_notify.clone()
    }
}

impl Browser {
    pub fn new() -> Self {
        static NEXT_BROWSER_ID: AtomicU64 = AtomicU64::new(1);
        Browser {
            id: NEXT_BROWSER_ID.fetch_add(1, Ordering::SeqCst),
            state: AsyncMutex::new(None),
            pid: Mutex::new(None),
            launch_lock: AsyncMutex::new(()),
            respawn_used: AtomicBool::new(false),
            refs: AsyncMutex::new(HashMap::new()),
            snap_url: AsyncMutex::new(String::new()),
            ref_seq: AtomicUsize::new(0),
            snap_seq: std::sync::atomic::AtomicUsize::new(1),
            snap_cache: AsyncMutex::new(None),
            ax_hash: AsyncMutex::new(None),
            snapshot_lock: AsyncMutex::new(()),
            excluded_contexts: no_excluded_contexts(),
            generation: AtomicU64::new(0),
        }
    }

    pub fn id(&self) -> u64 {
        self.id
    }

    pub fn generation(&self) -> u64 {
        self.generation.load(Ordering::SeqCst)
    }

    pub fn exclude_browser_context(&self, context_id: &str, name: &str) {
        self.excluded_contexts
            .lock()
            .unwrap()
            .insert(context_id.to_string(), name.to_string());
    }

    pub fn include_browser_context(&self, context_id: &str) {
        self.excluded_contexts.lock().unwrap().remove(context_id);
    }

    pub fn excluded_browser_contexts(&self) -> HashMap<String, String> {
        self.excluded_contexts.lock().unwrap().clone()
    }

    pub async fn is_live(&self) -> bool {
        let guard = self.state.lock().await;
        guard
            .as_ref()
            .is_some_and(|inner| !inner.shared.dead.load(Ordering::SeqCst))
    }

    pub fn ownership(&self) -> EngineOwnership {
        if cdp_url_override().is_some() {
            EngineOwnership::Attached
        } else {
            EngineOwnership::Owned
        }
    }

    pub async fn reconnect_attached(&self) -> bool {
        if self.is_live().await {
            return true;
        }
        if self.ownership() != EngineOwnership::Attached {
            return false;
        }
        for _ in 0..2 {
            let _ = self.shared().await;
            if self.is_live().await {
                return true;
            }
        }
        false
    }

    pub async fn cdp_if_live(
        &self,
        method: &str,
        params: Value,
        session: Option<String>,
    ) -> Option<Result<Value, String>> {
        let shared = {
            let guard = self.state.lock().await;
            match guard.as_ref() {
                Some(inner) if !inner.shared.dead.load(Ordering::SeqCst) => inner.shared.clone(),
                _ => return None,
            }
        };
        Some(send_raw(&shared, method, params, session).await)
    }

    pub(crate) async fn cdp_sender(&self) -> Option<CdpSender> {
        let shared = {
            let guard = self.state.lock().await;
            match guard.as_ref() {
                Some(inner) if !inner.shared.dead.load(Ordering::SeqCst) => inner.shared.clone(),
                _ => return None,
            }
        };
        Some(CdpSender { shared })
    }

    pub(crate) async fn cdp_session(
        &self,
        method: &str,
        params: Value,
    ) -> Result<(String, Value), String> {
        if !self.is_live().await {
            return Err("network: no live engine; nothing was intercepted".to_string());
        }
        let shared = self.shared().await?;
        send_session(&shared, method, params).await
    }

    pub(crate) async fn session_for_context(&self, context_id: &str) -> Result<String, String> {
        if !self.is_live().await {
            return Err("network: no live engine; nothing was intercepted".to_string());
        }
        let shared = self.shared().await?;
        let r = send_raw(&shared, "Target.getTargets", json!({}), None).await?;
        let infos = r
            .get("targetInfos")
            .and_then(|v| v.as_array())
            .cloned()
            .unwrap_or_default();
        for t in infos {
            if t.get("type").and_then(|v| v.as_str()) != Some("page") {
                continue;
            }
            if t.get("browserContextId").and_then(|v| v.as_str()) != Some(context_id) {
                continue;
            }
            let target_id = t.get("targetId").and_then(|v| v.as_str()).unwrap_or("");
            return attach_to(&shared, target_id).await;
        }
        Err(format!(
            "network: no page in browser context {context_id} to intercept"
        ))
    }

    pub fn isolated_context_name(&self, browser_context_id: &str) -> Option<String> {
        self.excluded_contexts
            .lock()
            .unwrap()
            .get(browser_context_id)
            .cloned()
    }

    pub async fn context_page(
        &self,
        name: &str,
        page: Option<&str>,
    ) -> Result<ContextPage, String> {
        let shared = self.shared().await?;
        let excluded = self.excluded_browser_contexts();
        let mut known: Vec<&str> = excluded.values().map(String::as_str).collect();
        known.sort_unstable();
        let known_list = if known.is_empty() {
            "none".to_string()
        } else {
            known.join(", ")
        };
        let Some(context_id) = excluded
            .iter()
            .find(|(_, n)| n.as_str() == name)
            .map(|(id, _)| id.clone())
        else {
            return Err(typed_marker(
                ToolCode::InvalidTarget,
                ToolReason::NotFound,
                &format!(
                    "context: no isolated browser context named '{name}' on this connection \
                     (known: {known_list}); nothing was read and the legacy page was not used \
                     instead - list them with browser_context list"
                ),
            ));
        };
        let targets = send_raw(&shared, "Target.getTargets", json!({}), None).await?;
        let empty = Vec::new();
        let infos = targets
            .get("targetInfos")
            .and_then(|v| v.as_array())
            .unwrap_or(&empty);
        let mut pages: Vec<(String, String, String)> = infos
            .iter()
            .filter(|t| {
                t.get("type").and_then(|v| v.as_str()) == Some("page")
                    && t.get("browserContextId").and_then(|v| v.as_str())
                        == Some(context_id.as_str())
            })
            .map(|t| {
                (
                    t.get("targetId")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .to_string(),
                    t.get("url")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .to_string(),
                    t.get("title")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .to_string(),
                )
            })
            .filter(|(id, _, _)| !id.is_empty())
            .collect();
        pages.sort_by(|a, b| a.0.cmp(&b.0));
        let described = |list: &[(String, String, String)]| {
            list.iter()
                .map(|(id, url, _)| format!("{id} ({url})"))
                .collect::<Vec<_>>()
                .join(", ")
        };
        let (target, url, title) = match page {
            Some(want) => match pages.iter().find(|(id, _, _)| id == want) {
                Some((id, url, title)) => (id.clone(), url.clone(), title.clone()),
                None => {
                    return Err(typed_marker(
                        ToolCode::InvalidTarget,
                        ToolReason::NotFound,
                        &format!(
                            "context '{name}' holds no page with targetId '{want}' (pages: {}); \
                             nothing was read",
                            described(&pages)
                        ),
                    ))
                }
            },
            None => match pages.as_slice() {
                [] => {
                    let present = send_raw(&shared, "Target.getBrowserContexts", json!({}), None)
                        .await
                        .ok()
                        .and_then(|v| {
                            v.get("browserContextIds")
                                .and_then(|x| x.as_array())
                                .map(|ids| {
                                    ids.iter().any(|i| i.as_str() == Some(context_id.as_str()))
                                })
                        });
                    let why = match present {
                        Some(false) => format!(
                            "context '{name}' is not present in this engine any more (it was \
                             created on an engine that is gone); browser_context list reconciles \
                             the registry, and nothing was read"
                        ),
                        _ => format!(
                            "context '{name}' has no page in this engine; open one with \
                             browser_context open, then retry"
                        ),
                    };
                    return Err(typed_marker(
                        ToolCode::InvalidTarget,
                        ToolReason::NotFound,
                        &why,
                    ));
                }
                [only] => (only.0.clone(), only.1.clone(), only.2.clone()),
                many => {
                    return Err(typed_marker(
                        ToolCode::InvalidArgs,
                        ToolReason::AmbiguousTarget,
                        &format!(
                            "context '{name}' holds {} pages and this tool will not guess which \
                             one you meant; pass 'page' with one targetId: {}",
                            many.len(),
                            described(many)
                        ),
                    ))
                }
            },
        };
        let cached = shared.extra_sessions.lock().await.get(&target).cloned();
        let session = match cached {
            Some(s) => s,
            None => {
                let attached = send_raw(
                    &shared,
                    "Target.attachToTarget",
                    json!({"targetId": target, "flatten": true}),
                    None,
                )
                .await
                .map_err(|e| {
                    typed_marker(
                        ToolCode::InvalidTarget,
                        ToolReason::Unreachable,
                        &format!(
                            "context '{name}': cannot attach to its page {target} ({e}); nothing \
                             was read"
                        ),
                    )
                })?;
                let s = attached
                    .get("sessionId")
                    .and_then(|v| v.as_str())
                    .ok_or_else(|| {
                        typed_marker(
                            ToolCode::InvalidTarget,
                            ToolReason::Unreachable,
                            &format!(
                                "context '{name}': attaching to its page {target} returned no \
                                 sessionId; nothing was read"
                            ),
                        )
                    })?
                    .to_string();
                let _ = send_raw(&shared, "Runtime.enable", json!({}), Some(s.clone())).await;
                shared
                    .extra_sessions
                    .lock()
                    .await
                    .insert(target.clone(), s.clone());
                s
            }
        };
        Ok(ContextPage {
            browser_context_id: context_id.clone(),
            context: name.to_string(),
            target,
            session,
            url,
            title,
        })
    }

    pub async fn store_refs(&self, url: String, refs: HashMap<String, RefEntry>) {
        *self.refs.lock().await = refs;
        *self.snap_url.lock().await = url;
    }

    pub async fn ref_label(&self, id: &str) -> Option<String> {
        self.refs.lock().await.get(id).map(|e| e.label.clone())
    }

    pub async fn ref_backend(&self, id: &str) -> Option<i64> {
        self.refs.lock().await.get(id).and_then(|e| e.backend)
    }

    pub async fn ref_frame(&self, id: &str) -> Option<String> {
        self.refs.lock().await.get(id).and_then(|e| e.frame.clone())
    }

    pub async fn ref_session(&self, id: &str) -> Option<String> {
        self.refs
            .lock()
            .await
            .get(id)
            .and_then(|e| e.session.clone())
    }

    pub async fn ref_for_backend(&self, backend: i64) -> Option<String> {
        let refs = self.refs.lock().await;
        refs.iter()
            .filter(|(_, e)| e.backend == Some(backend))
            .min_by_key(|(id, _)| {
                id.trim_start_matches('e')
                    .parse::<u64>()
                    .unwrap_or(u64::MAX)
            })
            .map(|(id, _)| id.clone())
    }

    pub async fn backend_refs_for(
        &self,
        frame: Option<&str>,
        session: Option<&str>,
    ) -> HashMap<i64, String> {
        let refs = self.refs.lock().await;
        let mut out: HashMap<i64, String> = HashMap::new();
        for (id, e) in refs.iter() {
            if e.frame.as_deref() != frame || e.session.as_deref() != session {
                continue;
            }
            let Some(b) = e.backend else { continue };
            let num = |s: &str| s.trim_start_matches('e').parse::<u64>().unwrap_or(u64::MAX);
            let better = match out.get(&b) {
                None => true,
                Some(cur) => num(id) < num(cur),
            };
            if better {
                out.insert(b, id.clone());
            }
        }
        out
    }

    pub async fn ax_hash_state(&self) -> Option<AxHashState> {
        self.ax_hash.lock().await.clone()
    }

    pub async fn store_ax_hash_state(&self, state: AxHashState) {
        *self.ax_hash.lock().await = Some(state);
    }

    pub async fn store_snapshot(&self, cache: SnapshotCache) {
        *self.snap_cache.lock().await = Some(cache);
    }

    pub async fn cached_snapshot(&self) -> Option<SnapshotCache> {
        self.snap_cache.lock().await.clone()
    }

    pub fn next_snapshot_id(&self) -> String {
        format!("s{}", self.snap_seq.fetch_add(1, Ordering::SeqCst))
    }

    pub async fn snap_url(&self) -> String {
        self.snap_url.lock().await.clone()
    }

    pub async fn active_target_id(&self) -> Option<String> {
        match self.shared().await {
            Ok(shared) => shared.target.lock().await.clone(),
            Err(_) => None,
        }
    }

    pub async fn lock_snapshot(&self) -> tokio::sync::MutexGuard<'_, ()> {
        self.snapshot_lock.lock().await
    }

    pub fn ref_start(&self) -> usize {
        self.ref_seq.load(Ordering::SeqCst)
    }

    pub fn ref_advance(&self, n: usize) {
        self.ref_seq.fetch_add(n, Ordering::SeqCst);
    }

    pub async fn take_dialog(&self) -> Option<DialogRecord> {
        let guard = self.state.lock().await;
        let inner = match guard.as_ref() {
            Some(inner) => inner,
            None => return None,
        };
        let shared = inner.shared.clone();
        drop(guard);
        let v = shared.dialog.lock().await.take();
        v
    }

    pub async fn last_dialog(&self) -> Option<DialogRecord> {
        let guard = self.state.lock().await;
        let inner = match guard.as_ref() {
            Some(inner) => inner,
            None => return None,
        };
        let shared = inner.shared.clone();
        drop(guard);
        let v = shared.dialog.lock().await.clone();
        v
    }

    async fn shared(&self) -> Result<Arc<Shared>, String> {
        {
            let guard = self.state.lock().await;
            if let Some(inner) = guard.as_ref() {
                if !inner.shared.dead.load(Ordering::SeqCst) {
                    return Ok(inner.shared.clone());
                }
            }
        }
        let _launch = self.launch_lock.lock().await;
        {
            let guard = self.state.lock().await;
            if let Some(inner) = guard.as_ref() {
                if !inner.shared.dead.load(Ordering::SeqCst) {
                    return Ok(inner.shared.clone());
                }
            }
        }
        let corpse_owned = {
            let guard = self.state.lock().await;
            guard.as_ref().map(|inner| {
                matches!(
                    &inner.engine,
                    Engine::Owned { .. } | Engine::OwnedObscura { .. }
                )
            })
        };
        match corpse_owned {
            Some(false) => {
                let _ = self.teardown().await;
                Err(typed_marker(
                    ToolCode::EngineDead,
                    ToolReason::Transport,
                    "the engine attached with GLADIUS_CDP_URL closed the connection; it is not \
                     gladius's to restart - start it again, call `close` to drop the stale \
                     connection, then retry",
                ))
            }
            Some(true) => {
                let _ = self.teardown().await;
                if self.respawn_used.swap(true, Ordering::SeqCst) {
                    return Err(typed_marker(
                        ToolCode::EngineDead,
                        ToolReason::RespawnFailed,
                        "the owned browser died again before it came back; call `close` and \
                         retry (the next call launches a fresh engine)",
                    ));
                }
                debug_eprintln!(
                    "[gladius] recovery: relaunching the owned engine (once per death)"
                );
                let inner = match launch(self.excluded_contexts.clone()).await {
                    Ok(inner) => inner,
                    Err(e) => {
                        return Err(typed_marker(
                            ToolCode::EngineDead,
                            ToolReason::RespawnFailed,
                            &format!(
                                "the owned browser did not come back ({e}); call `close` and \
                                 retry (the next call launches a fresh engine)"
                            ),
                        ));
                    }
                };
                self.respawn_used.store(false, Ordering::SeqCst);
                self.install(inner).await;
                Err(typed_marker(
                    ToolCode::EngineDead,
                    ToolReason::Transport,
                    "the owned engine died under this call; its single automatic relaunch \
                     succeeded and this call was not re-sent (a mutation is never replayed) - \
                     re-issue it against the fresh engine",
                ))
            }
            None => {
                if self.respawn_used.load(Ordering::SeqCst) {
                    return Err(typed_marker(
                        ToolCode::EngineDead,
                        ToolReason::RespawnFailed,
                        "the owned browser did not come back from its single automatic \
                         relaunch; call `close` and retry (the next call launches a fresh \
                         engine)",
                    ));
                }
                let inner = launch(self.excluded_contexts.clone()).await?;
                self.respawn_used.store(false, Ordering::SeqCst);
                Ok(self.install(inner).await)
            }
        }
    }

    async fn install(&self, inner: Inner) -> Arc<Shared> {
        self.generation.fetch_add(1, Ordering::SeqCst);
        let shared = inner.shared.clone();
        let owned_pid: Option<u32> = match &inner.engine {
            Engine::Owned { pid, .. } | Engine::OwnedObscura { pid, .. } => Some(*pid),
            Engine::Attached { .. } => None,
        };
        *self.pid.lock().unwrap() = owned_pid;
        *self.state.lock().await = Some(inner);
        shared
    }

    pub async fn command(
        &self,
        method: &str,
        params: Value,
        attach: bool,
    ) -> Result<Value, String> {
        let shared = self.shared().await?;
        if attach {
            return send_session(&shared, method, params).await.map(|(_, v)| v);
        }
        send_raw(&shared, method, params, None).await
    }

    pub async fn eval(&self, expression: &str) -> Result<Value, String> {
        let r = self
            .command(
                "Runtime.evaluate",
                json!({"expression": expression, "returnByValue": true, "awaitPromise": true}),
                true,
            )
            .await?;
        if let Some(ex) = r.get("exceptionDetails") {
            return Err(js_thrown(ex));
        }
        let robj = r
            .get("result")
            .ok_or("evaluate: no result in response".to_string())?;
        match robj.get("value") {
            Some(v) => Ok(v.clone()),
            None => Err(js_no_value(robj)),
        }
    }

    pub async fn tabs_list(&self) -> Result<Value, String> {
        let shared = self.shared().await?;
        tabs_object(&shared).await
    }

    pub async fn viewport_set(&self, params: Value) -> Result<Value, String> {
        let shared = self.shared().await?;
        let (_, r) = send_session(
            &shared,
            "Emulation.setDeviceMetricsOverride",
            params.clone(),
        )
        .await?;
        *shared.viewport.lock().await = Some(params);
        Ok(r)
    }

    pub async fn viewport_reset(&self) -> Result<Value, String> {
        let shared = self.shared().await?;
        let before = self.viewport_readback().await.ok();
        *shared.viewport.lock().await = None;
        let r = send_session(&shared, "Emulation.clearDeviceMetricsOverride", json!({}))
            .await
            .map(|(_, v)| v);
        if let Some((bw, bh, _)) = before {
            let deadline = Instant::now() + Duration::from_secs(1);
            loop {
                let remaining = deadline.saturating_duration_since(Instant::now());
                match tokio::time::timeout(remaining, self.viewport_readback()).await {
                    Ok(Ok((w, h, _))) if w != bw || h != bh => break,
                    _ => {}
                }
                if Instant::now() >= deadline {
                    break;
                }
                let remaining = deadline.saturating_duration_since(Instant::now());
                tokio::time::sleep(remaining.min(Duration::from_millis(50))).await;
            }
        }
        r
    }

    pub async fn viewport_readback(&self) -> Result<(i64, i64, f64), String> {
        let v = self
            .eval("[window.innerWidth, window.innerHeight, window.devicePixelRatio]")
            .await?;
        let arr = v
            .as_array()
            .ok_or("viewport: read-back was not an array".to_string())?;
        let num = |i: usize| arr.get(i).and_then(|x| x.as_f64());
        let w = num(0).ok_or("viewport: no window.innerWidth in read-back".to_string())?;
        let h = num(1).ok_or("viewport: no window.innerHeight in read-back".to_string())?;
        let dpr = num(2).unwrap_or(1.0);
        Ok((w as i64, h as i64, dpr))
    }

    pub async fn viewport_override(&self) -> Option<Value> {
        let guard = self.state.lock().await;
        match guard.as_ref() {
            Some(inner) => inner.shared.viewport.lock().await.clone(),
            None => None,
        }
    }

    pub async fn capture_lock(&self) -> Result<tokio::sync::OwnedMutexGuard<()>, String> {
        let shared = self.shared().await?;
        Ok(shared.capture.clone().lock_owned().await)
    }

    pub async fn mouse_move(&self, x: f64, y: f64) -> Result<(), String> {
        self.command(
            "Input.dispatchMouseEvent",
            json!({"type": "mouseMoved", "x": x, "y": y}),
            true,
        )
        .await
        .map(|_| ())
    }

    fn button_mask(button: &str) -> Option<i64> {
        match button {
            "left" => Some(1),
            "right" => Some(2),
            "middle" => Some(4),
            _ => None,
        }
    }

    pub async fn mouse_click_cross_process(
        &self,
        x: f64,
        y: f64,
        button: &str,
        click_count: i64,
    ) -> Result<(), String> {
        self.command(
            "Input.dispatchMouseEvent",
            json!({"type": "mouseMoved", "x": x, "y": y}),
            true,
        )
        .await?;
        tokio::time::sleep(std::time::Duration::from_millis(40)).await;
        self.mouse_click_button(x, y, button, click_count, false)
            .await
    }

    pub async fn mouse_click_button(
        &self,
        x: f64,
        y: f64,
        button: &str,
        click_count: i64,
        hover_first: bool,
    ) -> Result<(), String> {
        let mask = Self::button_mask(button)
            .ok_or_else(|| format!("mouse: unknown button '{button}' (left, right, middle)"))?;
        let count = click_count.max(1);
        if hover_first {
            self.command(
                "Input.dispatchMouseEvent",
                json!({"type": "mouseMoved", "x": x, "y": y}),
                true,
            )
            .await?;
        }
        for n in 1..=count {
            self.command(
                "Input.dispatchMouseEvent",
                json!({"type": "mousePressed", "x": x, "y": y,
                       "button": button, "buttons": mask, "clickCount": n}),
                true,
            )
            .await?;
            self.command(
                "Input.dispatchMouseEvent",
                json!({"type": "mouseReleased", "x": x, "y": y,
                       "button": button, "buttons": 0, "clickCount": n}),
                true,
            )
            .await?;
        }
        Ok(())
    }

    pub async fn mouse_wheel(&self, x: f64, y: f64, dx: f64, dy: f64) -> Result<(), String> {
        self.command(
            "Input.dispatchMouseEvent",
            json!({"type": "mouseWheel", "x": x, "y": y,
                   "deltaX": dx, "deltaY": dy,
                   "button": "none", "buttons": 0, "clickCount": 0}),
            true,
        )
        .await
        .map(|_| ())
    }

    pub async fn mouse_drag(
        &self,
        from: (f64, f64),
        to: (f64, f64),
        steps: usize,
    ) -> Result<usize, String> {
        let steps = steps.clamp(2, 64);
        let (x0, y0) = from;
        let (x1, y1) = to;
        self.command(
            "Input.dispatchMouseEvent",
            json!({"type": "mouseMoved", "x": x0, "y": y0}),
            true,
        )
        .await?;
        self.command(
            "Input.dispatchMouseEvent",
            json!({"type": "mousePressed", "x": x0, "y": y0,
                   "button": "left", "buttons": 1, "clickCount": 1}),
            true,
        )
        .await?;
        let mut sent = 2usize;
        for i in 0..steps {
            let t = if steps <= 1 {
                1.0
            } else {
                i as f64 / (steps - 1) as f64
            };
            let x = x0 + (x1 - x0) * t;
            let y = y0 + (y1 - y0) * t;
            self.command(
                "Input.dispatchMouseEvent",
                json!({"type": "mouseMoved", "x": x, "y": y,
                       "button": "left", "buttons": 1}),
                true,
            )
            .await?;
            sent += 1;
        }
        self.command(
            "Input.dispatchMouseEvent",
            json!({"type": "mouseReleased", "x": x1, "y": y1,
                   "button": "left", "buttons": 0, "clickCount": 1}),
            true,
        )
        .await?;
        Ok(sent + 1)
    }

    pub(crate) async fn set_drag_intercept(
        &self,
        enabled: bool,
    ) -> Result<DragInterceptGuard, String> {
        let shared = self.shared().await?;
        send_session(
            &shared,
            "Input.setInterceptDrags",
            json!({"enabled": enabled}),
        )
        .await?;
        Ok(DragInterceptGuard {
            shared,
            done: false,
        })
    }

    pub async fn mouse_drag_with_data(
        &self,
        from: (f64, f64),
        to: (f64, f64),
        steps: usize,
        data: Value,
    ) -> Result<(usize, usize), String> {
        let steps = steps.clamp(2, 64);
        let (x0, y0) = from;
        let (x1, y1) = to;
        self.command(
            "Input.dispatchMouseEvent",
            json!({"type": "mouseMoved", "x": x0, "y": y0}),
            true,
        )
        .await?;
        self.command(
            "Input.dispatchMouseEvent",
            json!({"type": "mousePressed", "x": x0, "y": y0,
                   "button": "left", "buttons": 1, "clickCount": 1}),
            true,
        )
        .await?;
        let mut sent = 2usize;
        for i in 0..steps {
            let t = i as f64 / (steps - 1) as f64;
            let x = x0 + (x1 - x0) * t;
            let y = y0 + (y1 - y0) * t;
            self.command(
                "Input.dispatchMouseEvent",
                json!({"type": "mouseMoved", "x": x, "y": y,
                       "button": "left", "buttons": 1}),
                true,
            )
            .await?;
            sent += 1;
        }
        let mut drag = 0usize;
        for typ in ["dragEnter", "dragOver", "drop"] {
            self.command(
                "Input.dispatchDragEvent",
                json!({"type": typ, "x": x1, "y": y1,
                       "data": data.clone(), "modifiers": 0}),
                true,
            )
            .await?;
            drag += 1;
        }
        self.command(
            "Input.dispatchMouseEvent",
            json!({"type": "mouseReleased", "x": x1, "y": y1,
                   "button": "left", "buttons": 0, "clickCount": 1}),
            true,
        )
        .await?;
        Ok((sent + 1, drag))
    }

    pub async fn mouse_click(&self, x: f64, y: f64, hover_first: bool) -> Result<(), String> {
        self.mouse_click_button(x, y, "left", 1, hover_first).await
    }

    pub async fn insert_text(&self, text: &str) -> Result<(), String> {
        self.command("Input.insertText", json!({"text": text}), true)
            .await
            .map(|_| ())
    }

    pub async fn oop_session_for_frame(&self, frame_id: &str) -> Option<(String, String)> {
        let Ok(shared) = self.shared().await else {
            return None;
        };
        for (tid, sid) in self.extra_pairs().await {
            if let Ok(tree) =
                send_raw(&shared, "Page.getFrameTree", json!({}), Some(sid.clone())).await
            {
                if tree.pointer("/frameTree/frame/id").and_then(|v| v.as_str()) == Some(frame_id) {
                    return Some((tid, sid));
                }
            }
            if let Ok(doc) = self
                .cdp_raw("DOM.getDocument", json!({"depth": 0}), Some(sid.clone()))
                .await
            {
                if doc
                    .get("root")
                    .and_then(|r| r.get("frameId"))
                    .and_then(|v| v.as_str())
                    == Some(frame_id)
                {
                    return Some((tid, sid));
                }
            }
        }
        None
    }

    async fn extra_pairs(&self) -> Vec<(String, String)> {
        let guard = self.state.lock().await;
        match guard.as_ref() {
            Some(inner) => inner
                .shared
                .extra_sessions
                .lock()
                .await
                .iter()
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect(),
            None => Vec::new(),
        }
    }

    pub async fn oop_target_for_frame(&self, frame_id: &str) -> Option<String> {
        self.oop_session_for_frame(frame_id).await.map(|(t, _)| t)
    }

    pub async fn eval_in_session(&self, session: &str, expression: &str) -> Result<Value, String> {
        let r = self
            .cdp_raw(
                "Runtime.evaluate",
                json!({"expression": expression, "returnByValue": true, "awaitPromise": true}),
                Some(session.to_string()),
            )
            .await?;
        if let Some(ex) = r.get("exceptionDetails") {
            return Err(js_thrown(ex));
        }
        let robj = r
            .get("result")
            .ok_or("evaluate: no result in response".to_string())?;
        match robj.get("value") {
            Some(v) => Ok(v.clone()),
            None => Err(js_no_value(robj)),
        }
    }

    pub async fn upload_in_session(
        &self,
        session: &str,
        selector: &str,
        paths: &[String],
    ) -> Result<usize, String> {
        let sid = session.to_string();
        self.cdp_raw("DOM.enable", json!({}), Some(sid.clone()))
            .await?;
        let doc = self
            .cdp_raw("DOM.getDocument", json!({"depth": 0}), Some(sid.clone()))
            .await?;
        let root = doc
            .get("root")
            .and_then(|r| r.get("nodeId"))
            .and_then(|n| n.as_i64())
            .ok_or("upload: no document node in frame session".to_string())?;
        let found = self
            .cdp_raw(
                "DOM.querySelector",
                json!({"nodeId": root, "selector": selector}),
                Some(sid.clone()),
            )
            .await?;
        let node = found.get("nodeId").and_then(|n| n.as_i64()).unwrap_or(0);
        if node == 0 {
            return Err(format!("upload: element not found: {selector}"));
        }
        self.cdp_raw(
            "DOM.setFileInputFiles",
            json!({"nodeId": node, "files": paths}),
            Some(sid),
        )
        .await?;
        Ok(paths.len())
    }

    pub async fn frame_owner_nodes(&self, frame_id: &str) -> Result<Vec<i64>, String> {
        let parents = self
            .frame_parents()
            .await
            .map_err(|e| format!("targets: no frame with id {frame_id}: {e}"))?;
        if !parents.contains_key(frame_id) {
            return Err(format!("targets: no frame with id {frame_id}"));
        }
        self.command("DOM.enable", json!({}), true).await?;
        let _ = self
            .command("DOM.getDocument", json!({"depth": 0, "pierce": true}), true)
            .await?;
        let mut out = Vec::new();
        let mut cur = frame_id.to_string();
        loop {
            let parent = parents.get(&cur).cloned().unwrap_or_default();
            if parent.is_empty() {
                break;
            }
            let owner = self
                .command("DOM.getFrameOwner", json!({"frameId": cur}), true)
                .await
                .map_err(|e| format!("targets: no frame with id {cur}: {e}"))?;
            let backend = owner
                .get("backendNodeId")
                .and_then(|v| v.as_i64())
                .ok_or(format!(
                    "targets: no frame with id {cur}: getFrameOwner returned no node"
                ))?;
            if let Some(nid) = owner
                .get("nodeId")
                .and_then(|v| v.as_i64())
                .filter(|n| *n != 0)
            {
                out.push(nid);
            } else {
                let pushed = self
                    .command(
                        "DOM.pushNodesByBackendIdsToFrontend",
                        json!({"backendNodeIds": [backend]}),
                        true,
                    )
                    .await
                    .map_err(|e| format!("targets: no frame with id {cur}: {e}"))?;
                let nid = pushed
                    .get("nodeIds")
                    .and_then(|v| v.as_array())
                    .and_then(|a| a.first())
                    .and_then(|v| v.as_i64())
                    .unwrap_or(0);
                if nid == 0 {
                    return Err(format!(
                        "targets: no frame with id {cur}: owner has no node"
                    ));
                }
                out.push(nid);
            }
            cur = parent;
        }
        Ok(out)
    }

    async fn frame_parents(&self) -> Result<HashMap<String, String>, String> {
        let tree = self.frame_tree().await?;
        let mut out = HashMap::new();
        if let Some(frames) = tree.get("frames").and_then(|v| v.as_array()) {
            for f in frames {
                let id = f.get("frameId").and_then(|v| v.as_str()).unwrap_or("");
                let parent = f.get("parentId").and_then(|v| v.as_str()).unwrap_or("");
                if !id.is_empty() {
                    out.insert(id.to_string(), parent.to_string());
                }
            }
        }
        Ok(out)
    }

    async fn owner_object_id(&self, owner: &Value, frame_id: &str) -> Result<String, String> {
        let nid = owner.get("nodeId").and_then(|v| v.as_i64()).unwrap_or(0);
        if nid != 0 {
            let res = self
                .command("DOM.resolveNode", json!({"nodeId": nid}), true)
                .await
                .map_err(|e| format!("targets: no frame with id {frame_id}: {e}"))?;
            return res
                .get("object")
                .and_then(|o| o.get("objectId"))
                .and_then(|v| v.as_str())
                .map(|s| s.to_string())
                .ok_or(format!(
                    "targets: no frame with id {frame_id}: resolveNode returned no objectId"
                ));
        }
        let backend = owner
            .get("backendNodeId")
            .and_then(|v| v.as_i64())
            .ok_or(format!(
                "targets: no frame with id {frame_id}: getFrameOwner returned no node"
            ))?;
        let res = self
            .command("DOM.resolveNode", json!({"backendNodeId": backend}), true)
            .await
            .map_err(|e| format!("targets: no frame with id {frame_id}: {e}"))?;
        let oid = res
            .get("object")
            .and_then(|o| o.get("objectId"))
            .and_then(|v| v.as_str())
            .map(|s| s.to_string())
            .ok_or(format!(
                "targets: no frame with id {frame_id}: resolveNode returned no objectId"
            ))?;
        Ok(oid)
    }

    pub async fn frame_chain_points(
        &self,
        frame_id: &str,
        x: f64,
        y: f64,
    ) -> Result<Vec<(Option<String>, f64, f64)>, String> {
        let parents = self
            .frame_parents()
            .await
            .map_err(|e| format!("targets: no frame with id {frame_id}: {e}"))?;
        if !parents.contains_key(frame_id) {
            return Err(format!("targets: no frame with id {frame_id}"));
        }
        self.command("DOM.enable", json!({}), true).await?;
        let mut levels = Vec::new();
        let (mut ax, mut ay) = (x, y);
        let mut cur = frame_id.to_string();
        loop {
            let parent = parents.get(&cur).cloned().unwrap_or_default();
            if parent.is_empty() {
                break;
            }
            let owner = self
                .command("DOM.getFrameOwner", json!({"frameId": cur}), true)
                .await
                .map_err(|e| format!("targets: no frame with id {cur}: {e}"))?;
            let oid = self.owner_object_id(&owner, &cur).await?;
            let _ = self
                .command(
                    "Runtime.callFunctionOn",
                    json!({"objectId": oid,
                           "functionDeclaration": "function(){try{this.scrollIntoView({block:'center',inline:'center'});}catch(e){}}",
                           "returnByValue": true}),
                    true,
                )
                .await;
            let m = self
                .command(
                    "Runtime.callFunctionOn",
                    json!({"objectId": oid,
                           "functionDeclaration": "function(){const r=this.getBoundingClientRect();const cs=getComputedStyle(this);const f=(k)=>{const v=parseFloat(cs[k]);return isNaN(v)?0:v;};return {left:r.left,top:r.top,pl:f('paddingLeft'),bl:f('borderLeftWidth'),pt:f('paddingTop'),bt:f('borderTopWidth')};}",
                           "returnByValue": true}),
                    true,
                )
                .await
                .map_err(|e| format!("targets: no frame with id {cur}: {e}"))?;
            let v = m.get("result").and_then(|r| r.get("value")).ok_or(format!(
                "targets: no frame with id {cur}: owner has no layout box"
            ))?;
            let num = |k: &str| v.get(k).and_then(|n| n.as_f64()).unwrap_or(0.0);
            ax += num("left") + num("pl") + num("bl");
            ay += num("top") + num("pt") + num("bt");
            let _ = self
                .command("Runtime.releaseObject", json!({"objectId": oid}), true)
                .await;
            let parent_is_main = parents.get(&parent).map(|g| g.is_empty()).unwrap_or(true);
            if parent_is_main {
                levels.push((None, ax, ay));
            } else {
                levels.push((Some(parent.clone()), ax, ay));
            }
            cur = parent;
        }
        Ok(levels)
    }

    pub async fn frame_query_node(&self, frame_id: &str, selector: &str) -> Result<i64, String> {
        let lit =
            serde_json::to_string(selector).map_err(|e| format!("upload: bad selector: {e}"))?;
        let world = self
            .command(
                "Page.createIsolatedWorld",
                json!({"frameId": frame_id}),
                true,
            )
            .await
            .map_err(|e| format!("targets: no frame with id {frame_id}: {e}"))?;
        let ctx = world
            .get("executionContextId")
            .and_then(|v| v.as_u64())
            .ok_or(format!(
            "targets: no frame with id {frame_id}: isolated world returned no executionContextId"
        ))?;
        let r = self
            .command(
                "Runtime.evaluate",
                json!({"expression": format!("document.querySelector({lit})"), "contextId": ctx}),
                true,
            )
            .await
            .map_err(|e| format!("targets: no frame with id {frame_id}: {e}"))?;
        if let Some(ex) = r.get("exceptionDetails") {
            return Err(js_thrown(ex));
        }
        let oid = r
            .get("result")
            .and_then(|o| o.get("objectId"))
            .and_then(|v| v.as_str())
            .map(|s| s.to_string());
        let oid = match oid {
            Some(o) => o,
            None => {
                return Err(format!(
                    "upload: element not found in frame {frame_id}: {selector}"
                ))
            }
        };
        let desc = self
            .command("DOM.describeNode", json!({"objectId": oid}), true)
            .await
            .map_err(|e| format!("upload: frame {frame_id} node is not reachable from the page session (out-of-process or detached): {e}"))?;
        let backend = desc
            .get("node")
            .and_then(|n| n.get("backendNodeId"))
            .and_then(|v| v.as_i64())
            .ok_or(format!(
                "upload: element not found in frame {frame_id}: {selector}"
            ))?;
        self.command("DOM.enable", json!({}), true).await?;
        let _ = self
            .command("DOM.getDocument", json!({"depth": 0, "pierce": true}), true)
            .await?;
        let pushed = self
            .command(
                "DOM.pushNodesByBackendIdsToFrontend",
                json!({"backendNodeIds": [backend]}),
                true,
            )
            .await
            .map_err(|e| format!("upload: frame {frame_id} node is not reachable from the page session (out-of-process or detached): {e}"))?;
        let nid = pushed
            .get("nodeIds")
            .and_then(|v| v.as_array())
            .and_then(|a| a.first())
            .and_then(|v| v.as_i64())
            .unwrap_or(0);
        if nid == 0 {
            return Err(format!(
                "upload: element not found in frame {frame_id}: {selector}"
            ));
        }
        Ok(nid)
    }

    pub async fn tabs_new(&self, url: Option<&str>) -> Result<Value, String> {
        let shared = self.shared().await?;
        let open_url = url
            .filter(|u| !u.trim().is_empty())
            .unwrap_or("about:blank");
        let created = send_raw(
            &shared,
            "Target.createTarget",
            json!({"url": open_url}),
            None,
        )
        .await?;
        let tid = created
            .get("targetId")
            .and_then(|v| v.as_str())
            .ok_or("tabs: createTarget returned no targetId".to_string())?
            .to_string();
        let _ = send_raw(
            &shared,
            "Target.activateTarget",
            json!({"targetId": tid}),
            None,
        )
        .await;
        attach_to(&shared, &tid).await?;
        settle_new_tab(&shared, open_url != "about:blank").await;
        tabs_object(&shared).await
    }

    pub async fn tabs_select(&self, index: usize) -> Result<Value, String> {
        let shared = self.shared().await?;
        ensure_session(&shared).await?;
        const SETTLE: Duration = Duration::from_millis(500);
        let settle_deadline = Instant::now() + SETTLE;
        let infos = loop {
            let infos = ordered_targets(&shared).await?;
            if infos.len() > index {
                break infos;
            }
            if index > infos.len() || Instant::now() >= settle_deadline {
                return Err(format!("tabs: no tab at index {index}"));
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        };
        let t = infos
            .get(index)
            .ok_or(format!("tabs: no tab at index {index}"))?;
        let tid = t
            .get("targetId")
            .and_then(|v| v.as_str())
            .ok_or("tabs: target has no targetId".to_string())?
            .to_string();
        let record_url = t
            .get("url")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let already_active = shared.target.lock().await.clone() == Some(tid.clone());
        let _ = send_raw(
            &shared,
            "Target.activateTarget",
            json!({"targetId": tid}),
            None,
        )
        .await?;
        if !already_active {
            attach_to(&shared, &tid).await?;
        }
        let expect_page = !record_url.is_empty() && record_url != "about:blank";
        settle_new_tab(&shared, expect_page).await;
        tabs_object(&shared).await
    }

    pub async fn tabs_close(&self, index: usize) -> Result<Value, String> {
        let shared = self.shared().await?;
        ensure_session(&shared).await?;
        let infos = ordered_targets(&shared).await?;
        let t = infos
            .get(index)
            .ok_or(format!("tabs: no tab at index {index}"))?;
        let tid = t
            .get("targetId")
            .and_then(|v| v.as_str())
            .ok_or("tabs: target has no targetId".to_string())?
            .to_string();
        let was_active = shared.target.lock().await.clone() == Some(tid.clone());
        send_raw(
            &shared,
            "Target.closeTarget",
            json!({"targetId": tid}),
            None,
        )
        .await?;
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            match page_targets(&shared).await {
                Ok(infos)
                    if infos.iter().any(|t| {
                        t.get("targetId").and_then(|v| v.as_str()) == Some(tid.as_str())
                    }) =>
                {
                    if Instant::now() >= deadline {
                        break;
                    }
                    tokio::time::sleep(Duration::from_millis(50)).await;
                }
                _ => break,
            }
        }
        if was_active {
            *shared.session.lock().await = None;
            *shared.target.lock().await = None;
            let rest = ordered_targets(&shared).await?;
            if let Some(first) = rest.first() {
                if let Some(fid) = first.get("targetId").and_then(|v| v.as_str()) {
                    let fid = fid.to_string();
                    let _ = send_raw(
                        &shared,
                        "Target.activateTarget",
                        json!({"targetId": fid}),
                        None,
                    )
                    .await;
                    let _ = attach_to(&shared, &fid).await;
                }
            }
        }
        let active = shared.target.lock().await.clone();
        let infos = ordered_targets(&shared).await?;
        let mut tabs = Vec::new();
        for (i, t) in infos.iter().enumerate() {
            let id = t.get("targetId").and_then(|v| v.as_str()).unwrap_or("");
            tabs.push(json!({
                "index": i,
                "url": t.get("url").and_then(|v| v.as_str()).unwrap_or(""),
                "title": t.get("title").and_then(|v| v.as_str()).unwrap_or(""),
                "active": Some(id.to_string()) == active,
            }));
        }
        Ok(json!({"tabs": tabs, "ok": true}))
    }

    async fn teardown(&self) -> Result<(), String> {
        let inner = self.state.lock().await.take();
        if let Some(inner) = inner {
            let Inner {
                engine,
                shared,
                reader,
            } = inner;
            match engine {
                Engine::Owned {
                    _profile: profile,
                    _record,
                    #[cfg(windows)]
                        _job: job,
                    mut child,
                    pid,
                } => {
                    reader.abort();
                    let _ = child.start_kill();
                    let exited = tokio::time::timeout(Duration::from_secs(2), child.wait())
                        .await
                        .map(|r| r.is_ok())
                        .unwrap_or(false);
                    #[cfg(windows)]
                    let job_cover = job.is_some();
                    #[cfg(not(windows))]
                    let job_cover = true;
                    if !exited || !job_cover {
                        #[cfg(windows)]
                        if !job_cover {
                            debug_eprintln!(
                                "[gladius] close: no job cover (assignment failed at launch); forcing kill_tree fallback for pid {pid}"
                            );
                        }
                        kill_tree_bounded(pid).await;
                        let _ = tokio::time::timeout(Duration::from_secs(5), child.wait()).await;
                    }
                    #[cfg(windows)]
                    drop(job);
                    if let Err(e) = sweep_profile_dir(profile.path()).await {
                        err_eprintln!("ESWEEP", "[gladius] close: profile sweep failed: {e}");
                        return Err(e);
                    }
                }
                Engine::OwnedObscura {
                    #[cfg(windows)]
                        _job: job,
                    mut child,
                    pid,
                } => {
                    reader.abort();
                    let _ = child.start_kill();
                    let exited = tokio::time::timeout(Duration::from_secs(2), child.wait())
                        .await
                        .map(|r| r.is_ok())
                        .unwrap_or(false);
                    #[cfg(windows)]
                    let job_cover = job.is_some();
                    #[cfg(not(windows))]
                    let job_cover = true;
                    if !exited || !job_cover {
                        #[cfg(windows)]
                        if !job_cover {
                            debug_eprintln!(
                                "[gladius] close: no job cover (assignment failed at launch); forcing kill_tree fallback for pid {pid}"
                            );
                        }
                        kill_tree_bounded(pid).await;
                        let _ = tokio::time::timeout(Duration::from_secs(5), child.wait()).await;
                    }
                    #[cfg(windows)]
                    drop(job);
                }
                Engine::Attached { cdp_url } => {
                    if let Some(sid) = shared.session.lock().await.clone() {
                        let _ = send_raw(
                            &shared,
                            "Target.detachFromTarget",
                            json!({"sessionId": sid}),
                            None,
                        )
                        .await;
                    }
                    *shared.session.lock().await = None;
                    *shared.target.lock().await = None;
                    let _ = tokio::time::timeout(Duration::from_millis(500), async {
                        let mut sink = shared.sink.lock().await;
                        let _ = sink.close().await;
                    })
                    .await;
                    reader.abort();
                    debug_eprintln!(
                        "[gladius] detach: external engine left running (not owned) {cdp_url}"
                    );
                }
            }
        }
        *self.pid.lock().unwrap() = None;
        Ok(())
    }

    pub async fn launch_now(&self) -> Result<String, String> {
        self.close().await?;
        self.shared().await?;
        Ok(backend_name())
    }

    pub async fn attach_endpoint(&self, raw: &str) -> Result<String, String> {
        let ws_url = resolve_ws_url(raw).await?;
        let _ = self.close().await;
        let inner = attach(&ws_url, self.excluded_contexts.clone()).await?;
        self.install(inner).await;
        Ok(ws_url)
    }

    pub async fn close(&self) -> Result<(), String> {
        let r = self.teardown().await;
        self.respawn_used.store(false, Ordering::SeqCst);
        r
    }

    pub async fn wait_for_load(&self, cap: Duration) {
        let shared = {
            let guard = self.state.lock().await;
            match guard.as_ref() {
                Some(inner) => inner.shared.clone(),
                None => return,
            }
        };
        let deadline = Instant::now() + cap;
        tokio::pin!(let notified = shared.load_notify.notified(););
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            match tokio::time::timeout(remaining, self.eval("document.readyState")).await {
                Ok(Ok(Value::String(s))) if s == "complete" => return,
                _ => {}
            }
            if Instant::now() >= deadline {
                return;
            }
            let remain = deadline.saturating_duration_since(Instant::now());
            tokio::select! {
                _ = &mut notified => {
                    notified.set(shared.load_notify.notified());
                }
                _ = tokio::time::sleep(remain.min(Duration::from_millis(10))) => {}
            }
        }
    }

    pub async fn console_get(&self, limit: usize) -> Value {
        let msgs: Vec<ConsoleMsg> = {
            let guard = self.state.lock().await;
            match guard.as_ref() {
                Some(inner) => inner.shared.console.lock().await.iter().cloned().collect(),
                None => Vec::new(),
            }
        };
        let total = msgs.len();
        let take = limit.min(total);
        let slice = &msgs[total - take..];
        json!({"messages": slice.iter().map(|m| m.json()).collect::<Vec<_>>(),
               "count": take, "total": total, "cap": CONSOLE_CAP})
    }

    pub async fn console_clear(&self) -> usize {
        let guard = self.state.lock().await;
        match guard.as_ref() {
            Some(inner) => inner.shared.console.lock().await.drain(..).count(),
            None => 0,
        }
    }

    pub async fn console_drain(&self, limit: usize) -> Value {
        let guard = self.state.lock().await;
        match guard.as_ref() {
            Some(inner) => {
                let mut q = inner.shared.console.lock().await;
                let total = q.len();
                let take = limit.min(total);
                let messages: Vec<Value> = q.iter().skip(total - take).map(|m| m.json()).collect();
                let cleared = q.drain(..).count();
                json!({"messages": messages, "count": take,
                       "total": total, "cap": CONSOLE_CAP, "cleared": cleared})
            }
            None => json!({"messages": [], "count": 0,
                           "total": 0, "cap": CONSOLE_CAP, "cleared": 0}),
        }
    }

    pub async fn begin_nav_observe(&self) {
        let guard = self.state.lock().await;
        if let Some(inner) = guard.as_ref() {
            *inner.shared.nav_obs.lock().await = NavObs {
                armed: true,
                ..Default::default()
            };
        }
    }

    pub async fn nav_observed(&self) -> Value {
        let guard = self.state.lock().await;
        match guard.as_ref() {
            Some(inner) => {
                let mut o = inner.shared.nav_obs.lock().await;
                std::mem::take(&mut *o).observed()
            }
            None => NavObs::default().observed(),
        }
    }

    pub(crate) async fn nav_diagnostics(&self, url: &str) -> Value {
        let shared = {
            let guard = self.state.lock().await;
            match guard.as_ref() {
                Some(inner) => inner.shared.clone(),
                None => {
                    return json!({"requestId": Value::Null, "blockedReason": Value::Null,
                                  "canceled": Value::Null, "lastNetworkEntry": Value::Null,
                                  "targetId": Value::Null});
                }
            }
        };
        let obs = shared.nav_obs.lock().await.clone();
        let failure = obs.failure.clone().unwrap_or(Value::Null);
        let obs_rid = obs.doc_id.clone();
        let last = {
            let q = shared.net_log.lock().await;
            q.iter()
                .rev()
                .find(|e| e.url == url)
                .or_else(|| {
                    let want = failure
                        .get("requestId")
                        .and_then(|r| r.as_str())
                        .or(obs_rid.as_deref());
                    match want {
                        Some(r) => q.iter().rev().find(|e| e.request_id == r),
                        None => None,
                    }
                })
                .map(|e| e.json())
                .unwrap_or(Value::Null)
        };
        let request_id = failure
            .get("requestId")
            .and_then(|r| r.as_str())
            .map(str::to_string)
            .or(obs_rid)
            .or_else(|| {
                last.get("requestId")
                    .and_then(|r| r.as_str())
                    .map(str::to_string)
            });
        let blocked_reason = failure
            .get("blockedReason")
            .cloned()
            .or_else(|| last.get("blockedReason").cloned())
            .unwrap_or(Value::Null);
        let canceled = failure
            .get("canceled")
            .cloned()
            .or_else(|| last.get("canceled").cloned())
            .unwrap_or(Value::Null);
        let target_id = shared.target.lock().await.clone();
        json!({"requestId": request_id, "blockedReason": blocked_reason,
               "canceled": canceled, "lastNetworkEntry": last,
               "targetId": target_id})
    }

    pub async fn download_reset(&self) {
        let guard = self.state.lock().await;
        if let Some(inner) = guard.as_ref() {
            inner.shared.downloads.lock().await.clear();
        }
    }

    pub async fn download_wait(
        &self,
        cap: Duration,
        max_bytes: Option<u64>,
    ) -> Result<Value, String> {
        let shared = self.shared().await?;
        let deadline = Instant::now() + cap;
        let notify = shared.download_notify.clone();
        let blank = || -> Value {
            json!({"guid": "", "url": "", "filename": "", "mimeType": "",
                   "contentDisposition": "", "totalBytes": 0, "receivedBytes": 0,
                   "filePath": "", "state": "timeout"})
        };
        loop {
            let mut aborted: Option<String> = None;
            let mut latest = blank();
            let mut seen = false;
            {
                let map = shared.downloads.lock().await;
                for rec in map.values() {
                    seen = true;
                    let received = rec
                        .get("receivedBytes")
                        .and_then(|v| v.as_u64())
                        .unwrap_or(0);
                    let prev = latest
                        .get("receivedBytes")
                        .and_then(|v| v.as_u64())
                        .unwrap_or(0);
                    if received >= prev {
                        latest = rec.clone();
                    }
                    let state = rec.get("state").and_then(|v| v.as_str()).unwrap_or("");
                    if matches!(state, "completed" | "canceled" | "interrupted") {
                        return Ok(rec.clone());
                    }
                    if let Some(max) = max_bytes {
                        if state == "inProgress" && received > max {
                            aborted = rec.get("guid").and_then(|v| v.as_str()).map(str::to_string);
                        }
                    }
                }
            }
            if let Some(guid) = aborted {
                let _ = send_raw(
                    &shared,
                    "Browser.cancelDownload",
                    json!({"guid": guid}),
                    None,
                )
                .await;
                let mut map = shared.downloads.lock().await;
                if let Some(rec) = map.get_mut(&guid) {
                    if let Some(obj) = rec.as_object_mut() {
                        obj.insert("state".to_string(), json!("aborted"));
                    }
                    return Ok(rec.clone());
                }
                let mut rec = blank();
                if let Some(obj) = rec.as_object_mut() {
                    obj.insert("guid".to_string(), json!(guid));
                    obj.insert("state".to_string(), json!("aborted"));
                }
                return Ok(rec);
            }
            if Instant::now() >= deadline {
                if seen {
                    if let Some(obj) = latest.as_object_mut() {
                        obj.insert("state".to_string(), json!("timeout"));
                    }
                }
                return Ok(latest);
            }
            let remain = deadline.saturating_duration_since(Instant::now());
            tokio::select! {
                _ = notify.notified() => {}
                _ = tokio::time::sleep(remain.min(Duration::from_millis(50))) => {}
            }
        }
    }

    pub async fn ensure_network(&self) -> Result<(), String> {
        let shared = self.shared().await?;
        if let Some(s) = shared.session.lock().await.clone() {
            if shared.net_enabled.lock().await.contains(&s) {
                return Ok(());
            }
        }
        let (session, _) = send_session(&shared, "Network.enable", json!({})).await?;
        shared.net_enabled.lock().await.insert(session);
        Ok(())
    }

    pub(crate) async fn wait_for_network_service(&self, cap: Duration) -> bool {
        let shared = {
            let guard = self.state.lock().await;
            match guard.as_ref() {
                Some(inner) => inner.shared.clone(),
                None => return false,
            }
        };
        if self.ensure_network().await.is_err() {
            return false;
        }
        let deadline = Instant::now() + cap;
        loop {
            let session = match shared.session.lock().await.clone() {
                Some(s) => s,
                None => return false,
            };
            let remain = deadline.saturating_duration_since(Instant::now());
            if remain.is_zero() {
                return false;
            }
            let probe = send_raw_with_timeout(
                &shared,
                "Network.getCookies",
                json!({"urls": ["http://127.0.0.1/"]}),
                Some(session),
                remain.min(Duration::from_millis(250)),
            )
            .await;
            if probe.is_ok() {
                return true;
            }
            let remain = deadline.saturating_duration_since(Instant::now());
            if remain.is_zero() {
                return false;
            }
            tokio::time::sleep(remain.min(Duration::from_millis(25))).await;
        }
    }

    pub async fn wait_network_idle(
        &self,
        idle: Duration,
        budget: Duration,
        pinned: &mut Option<String>,
    ) -> Result<bool, String> {
        let shared = {
            let guard = self.state.lock().await;
            match guard.as_ref() {
                Some(inner) => inner.shared.clone(),
                None => return Ok(true),
            }
        };
        let deadline = Instant::now() + budget;
        let mut quiet_start: Option<Instant> = None;
        tokio::pin!(let notified = shared.net_notify.notified(););
        loop {
            if let Some(msg) = self.check_session_pin(pinned).await {
                return Err(msg);
            }
            if shared.net_inflight.lock().await.is_empty() {
                let qs = *quiet_start.get_or_insert_with(Instant::now);
                if qs.elapsed() >= idle {
                    if let Some(msg) = self.check_session_pin(pinned).await {
                        return Err(msg);
                    }
                    return Ok(true);
                }
            } else {
                quiet_start = None;
            }
            if Instant::now() >= deadline {
                return Ok(false);
            }
            let remain = deadline.saturating_duration_since(Instant::now());
            tokio::select! {
                _ = &mut notified => {
                    notified.set(shared.net_notify.notified());
                }
                _ = tokio::time::sleep(remain.min(Duration::from_millis(50))) => {}
            }
        }
    }

    pub async fn cdp_raw(
        &self,
        method: &str,
        params: Value,
        session: Option<String>,
    ) -> Result<Value, String> {
        let shared = self.shared().await?;
        if session.is_some() {
            send_raw(&shared, method, params, session).await
        } else {
            send_raw(&shared, method, params, None).await
        }
    }

    pub async fn targets_all(&self) -> Result<Value, String> {
        let shared = self.shared().await?;
        let active = shared.target.lock().await.clone();
        let r = send_raw(&shared, "Target.getTargets", json!({}), None).await?;
        let infos = r
            .get("targetInfos")
            .and_then(|v| v.as_array())
            .cloned()
            .unwrap_or_default();
        let mut out = Vec::new();
        for t in infos {
            if t.get("url")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .starts_with("devtools://")
            {
                continue;
            }
            let tid = t.get("targetId").and_then(|v| v.as_str()).unwrap_or("");
            let mut row = json!({
                "targetId": tid,
                "type": t.get("type").and_then(|v| v.as_str()).unwrap_or(""),
                "url": t.get("url").and_then(|v| v.as_str()).unwrap_or(""),
                "title": t.get("title").and_then(|v| v.as_str()).unwrap_or(""),
                "active": Some(tid.to_string()) == active,
            });
            if let Some(name) = t
                .get("browserContextId")
                .and_then(|v| v.as_str())
                .and_then(|id| shared.excluded_contexts.lock().unwrap().get(id).cloned())
            {
                if let Some(obj) = row.as_object_mut() {
                    obj.insert("context".to_string(), json!(name));
                }
            }
            out.push(row);
        }
        Ok(json!({"targets": out}))
    }

    pub async fn frame_tree(&self) -> Result<Value, String> {
        let shared = self.shared().await?;
        let (_, r) = send_session(&shared, "Page.getFrameTree", json!({})).await?;
        let mut frames = Vec::new();
        if let Some(tree) = r.get("frameTree") {
            flatten_frames(tree, &mut frames);
        }
        let mut seen: std::collections::HashSet<String> = frames
            .iter()
            .filter_map(|f| {
                f.get("frameId")
                    .and_then(|v| v.as_str())
                    .map(str::to_string)
            })
            .collect();
        for (tid, sid) in self.extra_pairs().await {
            let Ok(tree) = send_raw(&shared, "Page.getFrameTree", json!({}), Some(sid)).await
            else {
                continue;
            };
            let mut child = Vec::new();
            if let Some(t) = tree.get("frameTree") {
                flatten_frames(t, &mut child);
            }
            for mut f in child {
                let id = f
                    .get("frameId")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                if id.is_empty() || !seen.insert(id) {
                    continue;
                }
                if let Some(obj) = f.as_object_mut() {
                    obj.insert("oopif".to_string(), json!(true));
                    obj.insert("target".to_string(), json!(tid));
                }
                frames.push(f);
            }
        }
        Ok(json!({"frames": frames}))
    }

    pub async fn ax_tree(&self, frame_id: Option<&str>) -> Result<Value, String> {
        let shared = self.shared().await?;
        let cached = match shared.session.lock().await.clone() {
            Some(s) if shared.ax_enabled.lock().await.contains(&s) => Some(s),
            _ => None,
        };
        let session = match cached {
            Some(s) => s,
            None => {
                let (s, _) = send_session(&shared, "Accessibility.enable", json!({})).await?;
                shared.ax_enabled.lock().await.insert(s.clone());
                s
            }
        };
        let mut params = json!({});
        if let Some(fid) = frame_id {
            params["frameId"] = json!(fid);
        }
        send_raw(
            &shared,
            "Accessibility.getFullAXTree",
            params,
            Some(session),
        )
        .await
    }

    pub async fn ax_tree_in_session(
        &self,
        session: &str,
        frame_id: Option<&str>,
    ) -> Result<Value, String> {
        let shared = self.shared().await?;
        let sid = session.to_string();
        if !shared.ax_enabled.lock().await.contains(&sid)
            && send_raw(
                &shared,
                "Accessibility.enable",
                json!({}),
                Some(sid.clone()),
            )
            .await
            .is_ok()
        {
            shared.ax_enabled.lock().await.insert(sid.clone());
        }
        let mut params = json!({});
        if let Some(fid) = frame_id {
            params["frameId"] = json!(fid);
        }
        send_raw(&shared, "Accessibility.getFullAXTree", params, Some(sid)).await
    }

    pub async fn resolve_node_in_session(
        &self,
        session: &str,
        backend: i64,
    ) -> Result<Value, String> {
        let shared = self.shared().await?;
        let sid = session.to_string();
        let _ = send_raw(&shared, "DOM.enable", json!({}), Some(sid.clone())).await;
        send_raw(
            &shared,
            "DOM.resolveNode",
            json!({"backendNodeId": backend}),
            Some(sid),
        )
        .await
    }

    pub async fn has_click_listener(&self, session: Option<&str>, oid: &str) -> bool {
        let params = json!({"objectId": oid, "depth": -1});
        let got = match session {
            Some(sid) => {
                let shared = match self.shared().await {
                    Ok(s) => s,
                    Err(_) => return false,
                };
                let _ = send_raw(
                    &shared,
                    "DOMDebugger.enable",
                    json!({}),
                    Some(sid.to_string()),
                )
                .await;
                send_raw(
                    &shared,
                    "DOMDebugger.getEventListeners",
                    params,
                    Some(sid.to_string()),
                )
                .await
            }
            None => {
                let _ = self.command("DOMDebugger.enable", json!({}), true).await;
                self.command("DOMDebugger.getEventListeners", params, true)
                    .await
            }
        };
        match got {
            Ok(v) => v
                .get("listeners")
                .and_then(|l| l.as_array())
                .is_some_and(|arr| {
                    arr.iter()
                        .any(|l| l.get("type").and_then(|t| t.as_str()) == Some("click"))
                }),
            Err(_) => false,
        }
    }

    pub async fn call_function_on_in_session(
        &self,
        session: Option<&str>,
        params: Value,
    ) -> Result<Value, String> {
        let Some(sid) = session else {
            return self.command("Runtime.callFunctionOn", params, true).await;
        };
        let shared = self.shared().await?;
        send_raw(
            &shared,
            "Runtime.callFunctionOn",
            params,
            Some(sid.to_string()),
        )
        .await
    }

    pub async fn select_target(&self, target_id: &str) -> Result<Value, String> {
        let shared = self.shared().await?;
        let infos = send_raw(&shared, "Target.getTargets", json!({}), None)
            .await?
            .get("targetInfos")
            .and_then(|v| v.as_array())
            .cloned()
            .unwrap_or_default();
        let hit = infos
            .iter()
            .find(|t| t.get("targetId").and_then(|v| v.as_str()) == Some(target_id));
        let hit = hit.ok_or(format!("targets: no target with id {target_id}"))?;
        let ctx_name = hit
            .get("browserContextId")
            .and_then(|v| v.as_str())
            .and_then(|id| shared.excluded_contexts.lock().unwrap().get(id).cloned());
        if let Some(name) = ctx_name {
            return Err(typed_marker(
                ToolCode::InvalidTarget,
                ToolReason::NotFound,
                &format!(
                    "targets: target {target_id} belongs to isolated browser context '{name}' \
                     (legacy tabs and select cover the default context only, and select never moves \
                     the legacy page onto a context page; address it explicitly with \
                     browser_snapshot or browser_assert context=\"{name}\", or use the context tool \
                     for that page)"
                ),
            ));
        }
        if hit.get("type").and_then(|v| v.as_str()) != Some("page") {
            let ty = hit.get("type").and_then(|v| v.as_str()).unwrap_or("");
            return Err(format!(
                "targets: target {target_id} is type '{ty}', not a page (select takes page targets; use evaluate target= for realms)"
            ));
        }
        let record_url = hit
            .get("url")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let _ = send_raw(
            &shared,
            "Target.activateTarget",
            json!({"targetId": target_id}),
            None,
        )
        .await?;
        attach_to(&shared, target_id).await?;
        let expect_page = !record_url.is_empty() && record_url != "about:blank";
        settle_new_tab(&shared, expect_page).await;
        tabs_object(&shared).await
    }

    pub async fn eval_in_target(&self, target_id: &str, expression: &str) -> Result<Value, String> {
        let shared = self.shared().await?;
        let info = send_raw(
            &shared,
            "Target.getTargetInfo",
            json!({"targetId": target_id}),
            None,
        )
        .await
        .map_err(|e| format!("targets: no target with id {target_id}: {e}"))?;
        if let Some(name) = info
            .get("targetInfo")
            .and_then(|t| t.get("browserContextId"))
            .and_then(|v| v.as_str())
            .and_then(|id| shared.excluded_contexts.lock().unwrap().get(id).cloned())
        {
            return Err(typed_marker(
                ToolCode::InvalidTarget,
                ToolReason::NotFound,
                &format!(
                    "evaluate: target {target_id} belongs to isolated browser context '{name}' \
                     (legacy realm routing covers the default context only; use the context \
                     tool for that page)"
                ),
            ));
        }
        let ttype = info
            .get("targetInfo")
            .and_then(|t| t.get("type"))
            .and_then(|v| v.as_str())
            .unwrap_or("");
        if ttype == "worker" || ttype == "shared_worker" {
            let deadline = Instant::now() + Duration::from_secs(5);
            loop {
                if let Some(sid) = shared.extra_sessions.lock().await.get(target_id).cloned() {
                    return eval_on_session(&shared, &sid, expression).await;
                }
                if Instant::now() >= deadline {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
            return Err(format!(
                "targets: no live session for {ttype} target {target_id} (auto-attach event never landed)"
            ));
        }
        let sid = {
            let cached = shared.extra_sessions.lock().await.get(target_id).cloned();
            match cached {
                Some(s) => s,
                None => {
                    let attached = send_raw(
                        &shared,
                        "Target.attachToTarget",
                        json!({"targetId": target_id, "flatten": true}),
                        None,
                    )
                    .await
                    .map_err(|e| format!("targets: cannot attach to {target_id}: {e}"))?;
                    let s = attached
                        .get("sessionId")
                        .and_then(|v| v.as_str())
                        .ok_or("targets: attach returned no sessionId".to_string())?
                        .to_string();
                    shared
                        .extra_sessions
                        .lock()
                        .await
                        .insert(target_id.to_string(), s.clone());
                    let _ = send_raw(&shared, "Runtime.enable", json!({}), Some(s.clone())).await;
                    s
                }
            }
        };
        eval_on_session(&shared, &sid, expression).await
    }

    pub async fn eval_in_frame(&self, frame_id: &str, expression: &str) -> Result<Value, String> {
        let shared = self.shared().await?;
        let (_, world) = send_session(
            &shared,
            "Page.createIsolatedWorld",
            json!({"frameId": frame_id}),
        )
        .await
        .map_err(|e| format!("targets: no frame with id {frame_id}: {e}"))?;
        let ctx = world
            .get("executionContextId")
            .and_then(|v| v.as_u64())
            .ok_or("targets: isolated world returned no executionContextId".to_string())?;
        let (_, r) = send_session(
            &shared,
            "Runtime.evaluate",
            json!({"expression": expression, "contextId": ctx,
                   "returnByValue": true, "awaitPromise": true}),
        )
        .await?;
        if let Some(ex) = r.get("exceptionDetails") {
            return Err(js_thrown(ex));
        }
        let robj = r
            .get("result")
            .ok_or("evaluate: no result in response".to_string())?;
        match robj.get("value") {
            Some(v) => Ok(v.clone()),
            None => Err(js_no_value(robj)),
        }
    }

    pub async fn active_session(&self) -> Option<String> {
        let guard = self.state.lock().await;
        match guard.as_ref() {
            Some(inner) => inner.shared.session.lock().await.clone(),
            None => None,
        }
    }

    pub async fn check_session_pin(&self, pinned: &mut Option<String>) -> Option<String> {
        let cur = self.active_session().await;
        match (pinned.clone(), cur) {
            (None, Some(c)) => {
                *pinned = Some(c);
                None
            }
            (Some(_), None) | (None, None) => Some(
                "stale session: wait_for stopped: the page session went away mid-wait; the wait is not retried; re-issue it after recovery".to_string(),
            ),
            (Some(p), Some(c)) if p != c => Some(
                "stale session: wait_for stopped: the page session changed mid-wait (re-attached elsewhere); the wait is not retried; re-issue it after recovery".to_string(),
            ),
            _ => None,
        }
    }

    pub async fn wait_for_expression(
        &self,
        expression: &str,
        budget: Duration,
    ) -> Result<bool, String> {
        let deadline = Instant::now() + budget;
        let mut wait = Duration::from_millis(50);
        let mut pinned: Option<String> = None;
        loop {
            if Instant::now() >= deadline {
                return Ok(false);
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            match tokio::time::timeout(remaining, self.eval(expression)).await {
                Ok(Ok(v)) => {
                    if let Some(msg) = self.check_session_pin(&mut pinned).await {
                        return Err(msg);
                    }
                    if is_truthy(&v) {
                        return Ok(true);
                    }
                }
                Ok(Err(e)) if e.starts_with(&ToolCode::JsError.marker()) => return Err(e),
                Ok(Err(e)) if e.starts_with("stale session: ") => return Err(e),
                _ => {}
            }
            if Instant::now() >= deadline {
                return Ok(false);
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            tokio::time::sleep(remaining.min(wait)).await;
            wait = (wait * 2).min(Duration::from_millis(500));
        }
    }

    pub async fn history(&self, action: &str) -> Result<Value, String> {
        let shared = self.shared().await?;
        if action == "reload" {
            send_session(&shared, "Page.reload", json!({})).await?;
            self.wait_for_load(Duration::from_secs(10)).await;
            return live_url_title(self).await;
        }
        if action != "back" && action != "forward" {
            return Err(format!(
                "history: unknown action '{action}' (back|forward|reload)"
            ));
        }
        let (_, h) = send_session(&shared, "Page.getNavigationHistory", json!({})).await?;
        let idx = h.get("currentIndex").and_then(|v| v.as_i64()).unwrap_or(0);
        let entries = h
            .get("entries")
            .and_then(|v| v.as_array())
            .cloned()
            .unwrap_or_default();
        let want_idx = if action == "back" { idx - 1 } else { idx + 1 };
        let entry = if want_idx < 0 {
            None
        } else {
            entries.get(want_idx as usize)
        };
        let entry = entry.ok_or(format!("history: no {action} entry (at boundary)"))?;
        let eid = entry
            .get("id")
            .and_then(|v| v.as_i64())
            .ok_or("history: entry has no id".to_string())?;
        send_session(
            &shared,
            "Page.navigateToHistoryEntry",
            json!({"entryId": eid}),
        )
        .await?;
        self.wait_for_load(Duration::from_secs(10)).await;
        live_url_title(self).await
    }

    pub async fn network_get(&self, filter: Option<&str>, limit: usize) -> Value {
        if self.ensure_network().await.is_err() {
            return json!({"entries": [], "count": 0, "total": 0, "cap": NET_CAP});
        }
        let msgs: Vec<NetEntry> = {
            let guard = self.state.lock().await;
            match guard.as_ref() {
                Some(inner) => inner.shared.net_log.lock().await.iter().cloned().collect(),
                None => Vec::new(),
            }
        };
        let sel: Vec<&NetEntry> = match filter {
            Some(f) if !f.is_empty() => msgs.iter().filter(|e| e.url.contains(f)).collect(),
            _ => msgs.iter().collect(),
        };
        let total = sel.len();
        let take = limit.min(total);
        let slice = &sel[total - take..];
        json!({"entries": slice.iter().map(|m| m.json()).collect::<Vec<_>>(),
               "count": take, "total": total, "cap": NET_CAP})
    }

    pub(crate) async fn screencast_start(&self) -> Result<(), String> {
        let shared = self.shared().await?;
        shared.screencast_frames.lock().await.clear();
        send_session(&shared, "Page.enable", json!({})).await?;
        self.command(
            "Page.startScreencast",
            json!({"format": "jpeg", "quality": 80, "everyNthFrame": 1}),
            true,
        )
        .await?;
        Ok(())
    }

    pub(crate) async fn screencast_stop(&self) -> Result<(), String> {
        self.command("Page.stopScreencast", json!({}), true)
            .await
            .map(|_| ())
    }

    pub(crate) async fn screencast_drain(&self) -> Vec<ScreencastFrame> {
        let guard = self.state.lock().await;
        match guard.as_ref() {
            Some(inner) => inner
                .shared
                .screencast_frames
                .lock()
                .await
                .drain(..)
                .collect(),
            None => Vec::new(),
        }
    }

    pub async fn network_drain(&self, filter: Option<&str>, limit: usize) -> Value {
        if self.ensure_network().await.is_err() {
            return json!({"entries": [], "count": 0, "total": 0, "cap": NET_CAP, "cleared": 0});
        }
        let guard = self.state.lock().await;
        match guard.as_ref() {
            Some(inner) => {
                let mut q = inner.shared.net_log.lock().await;
                let matches = |e: &NetEntry| match filter {
                    Some(f) if !f.is_empty() => e.url.contains(f),
                    _ => true,
                };
                let total = q.iter().filter(|e| matches(e)).count();
                let take = limit.min(total);
                let mut sel: Vec<usize> = q
                    .iter()
                    .enumerate()
                    .filter(|(_, e)| matches(e))
                    .map(|(i, _)| i)
                    .collect();
                let drop_head = sel.len().saturating_sub(take);
                sel.drain(..drop_head);
                let take_set: std::collections::HashSet<usize> = sel.iter().cloned().collect();
                let messages: Vec<Value> = sel
                    .iter()
                    .filter_map(|i| q.get(*i))
                    .map(|e| e.json())
                    .collect();
                let mut kept = VecDeque::with_capacity(q.len() - take_set.len());
                for (i, e) in q.drain(..).enumerate() {
                    if !take_set.contains(&i) {
                        kept.push_back(e);
                    }
                }
                *q = kept;
                json!({"entries": messages, "count": take,
                       "total": total, "cap": NET_CAP, "cleared": take})
            }
            None => json!({"entries": [], "count": 0,
                           "total": 0, "cap": NET_CAP, "cleared": 0}),
        }
    }

    pub async fn network_clear(&self) -> usize {
        let _ = self.ensure_network().await;
        let guard = self.state.lock().await;
        match guard.as_ref() {
            Some(inner) => inner.shared.net_log.lock().await.drain(..).count(),
            None => 0,
        }
    }

    pub async fn dialog_policy_get(&self) -> DialogPolicy {
        let guard = self.state.lock().await;
        match guard.as_ref() {
            Some(inner) => inner.shared.dialog_policy.lock().await.clone(),
            None => DialogPolicy::default(),
        }
    }

    pub async fn dialog_policy_set(
        &self,
        accept: bool,
        prompt_text: Option<String>,
    ) -> Result<DialogPolicy, String> {
        let shared = self.shared().await?;
        let mut p = shared.dialog_policy.lock().await;
        p.accept = accept;
        if let Some(t) = prompt_text {
            p.prompt_text = t;
        }
        Ok(p.clone())
    }
}

impl Default for Browser {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for Browser {
    fn drop(&mut self) {
        if let Some(pid) = self.pid.lock().unwrap().take() {
            kill_tree(pid);
        }
    }
}

async fn eval_on_session(
    shared: &Arc<Shared>,
    session: &str,
    expression: &str,
) -> Result<Value, String> {
    let r = send_raw(
        shared,
        "Runtime.evaluate",
        json!({"expression": expression, "returnByValue": true, "awaitPromise": true}),
        Some(session.to_string()),
    )
    .await?;
    if let Some(ex) = r.get("exceptionDetails") {
        return Err(js_thrown(ex));
    }
    let robj = r
        .get("result")
        .ok_or("evaluate: no result in response".to_string())?;
    match robj.get("value") {
        Some(v) => Ok(v.clone()),
        None => Err(js_no_value(robj)),
    }
}

fn flatten_frames(node: &Value, out: &mut Vec<Value>) {
    if let Some(f) = node.get("frame") {
        out.push(json!({
            "frameId": f.get("id").and_then(|v| v.as_str()).unwrap_or(""),
            "parentId": f.get("parentId").and_then(|v| v.as_str()).unwrap_or(""),
            "url": f.get("url").and_then(|v| v.as_str()).unwrap_or(""),
            "name": f.get("name").and_then(|v| v.as_str()).unwrap_or(""),
        }));
    }
    if let Some(kids) = node.get("childFrames").and_then(|v| v.as_array()) {
        for k in kids {
            flatten_frames(k, out);
        }
    }
}

fn is_truthy(v: &Value) -> bool {
    match v {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64().is_some_and(|f| f != 0.0 && !f.is_nan()),
        Value::String(s) => !s.is_empty(),
        Value::Array(_) | Value::Object(_) => true,
    }
}

async fn live_url_title(browser: &Browser) -> Result<Value, String> {
    let url = browser
        .eval("window.location.href")
        .await
        .ok()
        .and_then(|v| v.as_str().map(|s| s.to_string()))
        .unwrap_or_default();
    let title = browser
        .eval("document.title")
        .await
        .ok()
        .and_then(|v| v.as_str().map(|s| s.to_string()))
        .unwrap_or_default();
    Ok(json!({"ok": true, "url": url, "title": title}))
}

struct PendingGuard {
    pending: Arc<Mutex<HashMap<u64, oneshot::Sender<Value>>>>,
    id: u64,
}

impl Drop for PendingGuard {
    fn drop(&mut self) {
        self.pending.lock().unwrap().remove(&self.id);
    }
}

async fn send_raw(
    shared: &Arc<Shared>,
    method: &str,
    params: Value,
    session: Option<String>,
) -> Result<Value, String> {
    send_raw_with_timeout(shared, method, params, session, Duration::from_secs(30)).await
}

fn engine_dead_transport(shared: &Arc<Shared>, what: &str) -> String {
    let next = if shared.owned.load(Ordering::SeqCst) {
        "the next call relaunches the owned engine once (and answers \
         engine_dead/respawn_failed if it does not come back)"
    } else {
        "the engine attached with GLADIUS_CDP_URL is not gladius's to restart: start it again, \
         call `close` to drop the stale connection, then retry"
    };
    typed_marker(
        ToolCode::EngineDead,
        ToolReason::Transport,
        &format!("{what}; {next}"),
    )
}

pub(crate) fn js_thrown(ex: &Value) -> String {
    typed_marker(
        ToolCode::JsError,
        ToolReason::Thrown,
        &format!("js exception: {ex}"),
    )
}

pub(crate) fn js_no_value(robj: &Value) -> String {
    let t = robj
        .get("type")
        .and_then(|v| v.as_str())
        .unwrap_or("unknown");
    typed_marker(
        ToolCode::JsError,
        ToolReason::UndefinedResult,
        &format!("evaluate: expression returned {t} (no value)"),
    )
}

pub(crate) fn is_undefined_result(err: &str) -> bool {
    err.starts_with(&format!(
        "{}{}:",
        ToolCode::JsError.marker(),
        ToolReason::UndefinedResult.as_str()
    ))
}

async fn send_raw_with_timeout(
    shared: &Arc<Shared>,
    method: &str,
    params: Value,
    session: Option<String>,
    timeout: Duration,
) -> Result<Value, String> {
    let id = shared.next_id.fetch_add(1, Ordering::SeqCst);
    let mut envelope = serde_json::Map::new();
    envelope.insert("id".to_string(), json!(id));
    envelope.insert("method".to_string(), json!(method));
    envelope.insert("params".to_string(), params);
    if let Some(s) = session {
        envelope.insert("sessionId".to_string(), json!(s));
    }
    let text = Value::Object(envelope).to_string();
    let (tx, rx) = oneshot::channel();
    shared.pending.lock().unwrap().insert(id, tx);
    let _guard = PendingGuard {
        pending: shared.pending.clone(),
        id,
    };
    {
        let mut sink = shared.sink.lock().await;
        if let Err(e) = sink.send(Message::Text(text.into())).await {
            shared.dead.store(true, Ordering::SeqCst);
            return Err(engine_dead_transport(shared, &format!("ws send: {e}")));
        }
    }
    match tokio::time::timeout(timeout, rx).await {
        Ok(Ok(resp)) => {
            if let Some(err) = resp.get("error") {
                return Err(format!("cdp error: {err}"));
            }
            Ok(resp.get("result").cloned().unwrap_or(Value::Null))
        }
        Ok(Err(_)) => {
            shared.dead.store(true, Ordering::SeqCst);
            Err(engine_dead_transport(
                shared,
                &format!("cdp: {method} response channel closed"),
            ))
        }
        Err(_) => Err(format!(
            "cdp: {method} did not answer within {}ms; the engine may be busy or the page session may be gone. Retry the call, or call close to drop a stale connection and relaunch the owned engine.",
            timeout.as_millis()
        )),
    }
}

pub(crate) fn is_session_death(error: &str) -> bool {
    let l = error.to_lowercase();
    l.contains("session with given id")
        || l.contains("cannot find context")
        || l.contains("target closed")
        || l.contains("execution context was destroyed")
}

async fn invalidate_session(shared: &Arc<Shared>) {
    let old = shared.session.lock().await.take();
    if let Some(s) = old {
        shared.ax_enabled.lock().await.remove(&s);
    }
    *shared.target.lock().await = None;
}

async fn send_session(
    shared: &Arc<Shared>,
    method: &str,
    params: Value,
) -> Result<(String, Value), String> {
    let session = match ensure_session(shared).await {
        Ok(s) => s,
        Err(e) if is_session_death(&e) => {
            return Err(format!(
                "stale session: {method} may or may not have executed; not retried; the next call re-attaches and repeats only if you choose ({e})"
            ));
        }
        Err(e) => return Err(e),
    };
    match send_raw(shared, method, params, Some(session.clone())).await {
        Ok(v) => Ok((session, v)),
        Err(e) => {
            if !is_session_death(&e) {
                return Err(e);
            }
            invalidate_session(shared).await;
            Err(format!(
                "stale session: {method} may or may not have executed; not retried; the next call re-attaches and repeats only if you choose ({e})"
            ))
        }
    }
}

async fn ensure_session(shared: &Arc<Shared>) -> Result<String, String> {
    if shared.dead.load(Ordering::SeqCst) {
        return Err(engine_dead_transport(
            shared,
            "cdp: engine connection closed (reader exited)",
        ));
    }
    if let Some(s) = shared.session.lock().await.clone() {
        return Ok(s);
    }
    let infos = ordered_targets(shared).await?;
    let mut last_err: Option<String> = None;
    for t in &infos {
        if let Some(tid) = t.get("targetId").and_then(|v| v.as_str()) {
            match attach_to(shared, tid).await {
                Ok(sid) => return Ok(sid),
                Err(e) => last_err = Some(e),
            }
        }
    }
    if !infos.is_empty() {
        return Err(last_err.unwrap_or_else(|| "cdp: no page target available".to_string()));
    }
    let created = send_raw(
        shared,
        "Target.createTarget",
        json!({"url": "about:blank"}),
        None,
    )
    .await?;
    let target_id: Option<String> = created
        .get("targetId")
        .and_then(|v| v.as_str())
        .map(|s| s.to_string());
    let tid = target_id.ok_or("cdp: no page target available".to_string())?;
    let sid = attach_to(shared, &tid).await?;
    Ok(sid)
}

async fn attach_to(shared: &Arc<Shared>, target_id: &str) -> Result<String, String> {
    let attached = send_raw(
        shared,
        "Target.attachToTarget",
        json!({"targetId": target_id, "flatten": true}),
        None,
    )
    .await?;
    let sid = attached
        .get("sessionId")
        .and_then(|v| v.as_str())
        .ok_or("cdp: attach returned no sessionId".to_string())?
        .to_string();
    *shared.session.lock().await = Some(sid.clone());
    *shared.target.lock().await = Some(target_id.to_string());
    shared.net_inflight.lock().await.clear();
    shared.net_notify.notify_waiters();
    let _ = send_raw(shared, "Page.enable", json!({}), Some(sid.clone())).await;
    let _ = send_raw(
        shared,
        "Emulation.setFocusEmulationEnabled",
        json!({"enabled": true}),
        Some(sid.clone()),
    )
    .await;
    let _ = send_raw(shared, "Runtime.enable", json!({}), Some(sid.clone())).await;
    let _ = send_raw(shared, "Log.enable", json!({}), Some(sid.clone())).await;
    let had_network = !shared.net_enabled.lock().await.is_empty();
    if had_network
        && send_raw(shared, "Network.enable", json!({}), Some(sid.clone()))
            .await
            .is_ok()
    {
        shared.net_enabled.lock().await.insert(sid.clone());
    }
    let _ = send_raw(
        shared,
        "Target.setAutoAttach",
        json!({"autoAttach": true, "waitForDebuggerOnStart": false, "flatten": true}),
        Some(sid.clone()),
    )
    .await;
    let pending_viewport = shared.viewport.lock().await.clone();
    if let Some(params) = pending_viewport {
        let _ = send_raw(
            shared,
            "Emulation.setDeviceMetricsOverride",
            params,
            Some(sid.clone()),
        )
        .await;
    }
    Ok(sid)
}

async fn ordered_targets(shared: &Arc<Shared>) -> Result<Vec<Value>, String> {
    let infos = page_targets(shared).await?;
    let mut order = shared.tab_order.lock().await;
    {
        let present: std::collections::HashSet<&str> = infos
            .iter()
            .filter_map(|t| t.get("targetId").and_then(|v| v.as_str()))
            .collect();
        order.retain(|id| present.contains(id.as_str()));
        for t in &infos {
            if let Some(id) = t.get("targetId").and_then(|v| v.as_str()) {
                if !order.iter().any(|x| x == id) {
                    order.push(id.to_string());
                }
            }
        }
    }
    let rank = |t: &Value| {
        let id = t.get("targetId").and_then(|v| v.as_str()).unwrap_or("");
        order.iter().position(|x| x == id).unwrap_or(usize::MAX)
    };
    let mut sorted = infos;
    sorted.sort_by_key(rank);
    Ok(sorted)
}

async fn page_targets(shared: &Arc<Shared>) -> Result<Vec<Value>, String> {
    let targets = send_raw(shared, "Target.getTargets", json!({}), None).await?;
    let infos = targets
        .get("targetInfos")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();
    let excluded = shared.excluded_contexts.lock().unwrap().clone();
    Ok(infos
        .into_iter()
        .filter(|t| {
            t.get("type").and_then(|v| v.as_str()) == Some("page")
                && !t
                    .get("url")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .starts_with("devtools://")
                && !t
                    .get("browserContextId")
                    .and_then(|v| v.as_str())
                    .is_some_and(|id| excluded.contains_key(id))
        })
        .collect())
}

async fn tabs_object(shared: &Arc<Shared>) -> Result<Value, String> {
    ensure_session(shared).await?;
    let active = shared.target.lock().await.clone();
    let infos = ordered_targets(shared).await?;
    let live = live_page_info(shared).await;
    let mut tabs = Vec::new();
    for (i, t) in infos.iter().enumerate() {
        let tid = t.get("targetId").and_then(|v| v.as_str()).unwrap_or("");
        let is_active = Some(tid.to_string()) == active;
        let (url, title) = if is_active {
            if let Some((u, ti)) = live.clone() {
                (u, ti)
            } else {
                (
                    t.get("url")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .to_string(),
                    t.get("title")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .to_string(),
                )
            }
        } else {
            (
                t.get("url")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string(),
                t.get("title")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string(),
            )
        };
        tabs.push(json!({
            "index": i,
            "url": url,
            "title": title,
            "active": is_active,
        }));
    }
    Ok(json!({"tabs": tabs, "ok": true}))
}

async fn live_page_info(shared: &Arc<Shared>) -> Option<(String, String)> {
    let session = shared.session.lock().await.clone()?;
    let eval = |expr: &str| {
        let shared = shared.clone();
        let session = session.clone();
        let expr = expr.to_string();
        async move {
            let r = tokio::time::timeout(
                Duration::from_secs(5),
                send_raw(
                    &shared,
                    "Runtime.evaluate",
                    json!({"expression": expr, "returnByValue": true}),
                    Some(session),
                ),
            )
            .await
            .ok()?
            .ok()?;
            if r.get("exceptionDetails").is_some() {
                return None;
            }
            r.get("result")
                .and_then(|o| o.get("value"))
                .and_then(|v| v.as_str())
                .map(|s| s.to_string())
        }
    };
    let url = eval("window.location.href").await?;
    if url.is_empty() {
        return None;
    }
    let title = eval("document.title").await.unwrap_or_default();
    Some((url, title))
}

async fn settle_new_tab(shared: &Arc<Shared>, expect_page: bool) {
    let session = match shared.session.lock().await.clone() {
        Some(s) => s,
        None => return,
    };
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let ask = |expr: &str| {
            let shared = shared.clone();
            let session = session.clone();
            let expr = expr.to_string();
            async move {
                let r = tokio::time::timeout(
                    Duration::from_secs(5),
                    send_raw(
                        &shared,
                        "Runtime.evaluate",
                        json!({"expression": expr, "returnByValue": true}),
                        Some(session),
                    ),
                )
                .await
                .ok()?
                .ok()?;
                if r.get("exceptionDetails").is_some() {
                    return None;
                }
                r.get("result")
                    .and_then(|o| o.get("value"))
                    .and_then(|v| v.as_str())
                    .map(|s| s.to_string())
            }
        };
        let href = ask("window.location.href").await.unwrap_or_default();
        if !href.is_empty() && href != "about:blank" {
            break;
        }
        if !expect_page && !href.is_empty() {
            break;
        }
        if Instant::now() >= deadline {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

async fn push_console(shared: &Arc<Shared>, msg: ConsoleMsg) {
    let mut q = shared.console.lock().await;
    if q.len() >= CONSOLE_CAP {
        q.pop_front();
    }
    q.push_back(msg);
}

fn remote_to_string(o: &Value) -> String {
    if let Some(v) = o.get("value") {
        if let Some(s) = v.as_str() {
            return s.to_string();
        }
        return v.to_string();
    }
    if let Some(s) = o.get("unserializableValue").and_then(|x| x.as_str()) {
        return s.to_string();
    }
    if let Some(s) = o.get("description").and_then(|x| x.as_str()) {
        return s.to_string();
    }
    o.get("type")
        .and_then(|x| x.as_str())
        .unwrap_or("unknown")
        .to_string()
}

fn console_message(params: &Value) -> ConsoleMsg {
    let mtype = params
        .get("type")
        .and_then(|t| t.as_str())
        .unwrap_or("log")
        .to_string();
    let args = params
        .get("args")
        .and_then(|a| a.as_array())
        .cloned()
        .unwrap_or_default();
    let text = args
        .iter()
        .map(remote_to_string)
        .collect::<Vec<_>>()
        .join(" ");
    let frame = params
        .get("stackTrace")
        .and_then(|s| s.get("callFrames"))
        .and_then(|f| f.get(0))
        .cloned()
        .unwrap_or(Value::Null);
    ConsoleMsg {
        mtype,
        text,
        url: frame
            .get("url")
            .and_then(|u| u.as_str())
            .unwrap_or("")
            .to_string(),
        line: frame
            .get("lineNumber")
            .and_then(|l| l.as_i64())
            .unwrap_or(-1),
        ts: params
            .get("timestamp")
            .and_then(|t| t.as_f64())
            .map(|t| t as u64)
            .unwrap_or_else(now_ms),
    }
}

fn exc_message(params: &Value) -> ConsoleMsg {
    let d = params
        .get("exceptionDetails")
        .cloned()
        .unwrap_or(Value::Null);
    let mut text = d
        .get("text")
        .and_then(|t| t.as_str())
        .unwrap_or("uncaught exception")
        .to_string();
    if let Some(desc) = d
        .get("exception")
        .and_then(|e| e.get("description"))
        .and_then(|x| x.as_str())
    {
        text.push_str(": ");
        text.push_str(desc);
    }
    ConsoleMsg {
        mtype: "error".to_string(),
        text,
        url: d
            .get("url")
            .and_then(|u| u.as_str())
            .unwrap_or("")
            .to_string(),
        line: d.get("lineNumber").and_then(|l| l.as_i64()).unwrap_or(-1),
        ts: now_ms(),
    }
}

fn log_message(entry: &Value) -> ConsoleMsg {
    ConsoleMsg {
        mtype: entry
            .get("level")
            .and_then(|l| l.as_str())
            .unwrap_or("error")
            .to_string(),
        text: entry
            .get("text")
            .and_then(|t| t.as_str())
            .unwrap_or("")
            .to_string(),
        url: entry
            .get("url")
            .and_then(|u| u.as_str())
            .unwrap_or("")
            .to_string(),
        line: entry
            .get("lineNumber")
            .and_then(|l| l.as_i64())
            .unwrap_or(-1),
        ts: entry
            .get("timestamp")
            .and_then(|t| t.as_f64())
            .map(|t| t as u64)
            .unwrap_or_else(now_ms),
    }
}

async fn record_request(shared: &Arc<Shared>, p: &Value) {
    let rid = match p.get("requestId").and_then(|r| r.as_str()) {
        Some(r) => r.to_string(),
        None => return,
    };
    let req = p.get("request").cloned().unwrap_or(Value::Null);
    let url = req
        .get("url")
        .and_then(|u| u.as_str())
        .unwrap_or("")
        .to_string();
    let method = req
        .get("method")
        .and_then(|m| m.as_str())
        .unwrap_or("")
        .to_string();
    let rtype = p
        .get("type")
        .and_then(|t| t.as_str())
        .unwrap_or("")
        .to_string();
    let ts = p
        .get("timestamp")
        .and_then(|t| t.as_f64())
        .map(|t| (t * 1000.0) as u64)
        .unwrap_or_else(now_ms);
    let mut q = shared.net_log.lock().await;
    if let Some(e) = q.iter_mut().rev().find(|e| e.request_id == rid) {
        if !url.is_empty() && e.url != url {
            e.url = url;
        }
        return;
    }
    let entry = NetEntry {
        request_id: rid,
        method,
        url,
        rtype,
        status: None,
        mime: String::new(),
        finished: false,
        failed: false,
        error_text: String::new(),
        blocked_reason: None,
        canceled: None,
        ts,
    };
    if q.len() >= NET_CAP {
        q.pop_front();
    }
    q.push_back(entry);
}

async fn record_response(shared: &Arc<Shared>, p: &Value) {
    let rid = match p.get("requestId").and_then(|r| r.as_str()) {
        Some(r) => r.to_string(),
        None => return,
    };
    let resp = p.get("response").cloned().unwrap_or(Value::Null);
    let status = resp.get("status").and_then(|s| s.as_i64());
    let mime = resp
        .get("mimeType")
        .and_then(|m| m.as_str())
        .unwrap_or("")
        .to_string();
    let url = resp
        .get("url")
        .and_then(|u| u.as_str())
        .unwrap_or("")
        .to_string();
    let rtype = p
        .get("type")
        .and_then(|t| t.as_str())
        .unwrap_or("")
        .to_string();
    let mut q = shared.net_log.lock().await;
    if let Some(e) = q.iter_mut().rev().find(|e| e.request_id == rid) {
        if status.is_some() {
            e.status = status;
        }
        if !mime.is_empty() {
            e.mime = mime;
        }
        return;
    }
    let entry = NetEntry {
        request_id: rid,
        method: String::new(),
        url,
        rtype,
        status,
        mime,
        finished: false,
        failed: false,
        error_text: String::new(),
        blocked_reason: None,
        canceled: None,
        ts: now_ms(),
    };
    if q.len() >= NET_CAP {
        q.pop_front();
    }
    q.push_back(entry);
}

async fn record_finish(shared: &Arc<Shared>, p: &Value) {
    let rid = match p.get("requestId").and_then(|r| r.as_str()) {
        Some(r) => r,
        None => return,
    };
    let failed = p
        .get("errorText")
        .and_then(|e| e.as_str())
        .is_some_and(|s| !s.is_empty())
        || p.get("canceled").and_then(|c| c.as_bool()).unwrap_or(false);
    let error_text = p
        .get("errorText")
        .and_then(|e| e.as_str())
        .unwrap_or("")
        .to_string();
    let blocked_reason = p
        .get("blockedReason")
        .and_then(|b| b.as_str())
        .map(str::to_string);
    let canceled = p.get("canceled").and_then(|c| c.as_bool());
    let mut q = shared.net_log.lock().await;
    if let Some(e) = q.iter_mut().rev().find(|e| e.request_id == rid) {
        e.finished = true;
        e.failed = failed;
        e.error_text = error_text;
        if blocked_reason.is_some() {
            e.blocked_reason = blocked_reason;
        }
        if let Some(c) = canceled {
            e.canceled = Some(c);
        }
    }
}

async fn record_nav_request(shared: &Arc<Shared>, p: &Value) {
    let mut o = shared.nav_obs.lock().await;
    if !o.armed || p.get("type").and_then(|t| t.as_str()) != Some("Document") {
        return;
    }
    let rid = match p.get("requestId").and_then(|r| r.as_str()) {
        Some(r) => r.to_string(),
        None => return,
    };
    if o.doc_id.is_none() {
        o.doc_id = Some(rid.clone());
        o.start_ts = p.get("timestamp").and_then(|t| t.as_f64());
    }
    if o.doc_id.as_deref() == Some(rid.as_str()) {
        if let Some(rr) = p.get("redirectResponse") {
            o.redirects.push(json!({
                "url": rr.get("url").and_then(|u| u.as_str()).unwrap_or(""),
                "status": rr.get("status").and_then(|s| s.as_i64()),
            }));
        }
    }
}

async fn record_nav_response(shared: &Arc<Shared>, p: &Value) {
    let mut o = shared.nav_obs.lock().await;
    if !o.armed || p.get("type").and_then(|t| t.as_str()) != Some("Document") {
        return;
    }
    let rid = p.get("requestId").and_then(|r| r.as_str()).unwrap_or("");
    if o.doc_id.as_deref() != Some(rid) {
        return;
    }
    if let Some(resp) = p.get("response") {
        o.status = resp.get("status").and_then(|s| s.as_i64());
        o.response_ts = p.get("timestamp").and_then(|t| t.as_f64());
    }
}

async fn record_nav_finish(shared: &Arc<Shared>, p: &Value) {
    let mut o = shared.nav_obs.lock().await;
    if !o.armed {
        return;
    }
    let rid = p.get("requestId").and_then(|r| r.as_str()).unwrap_or("");
    if o.doc_id.as_deref() == Some(rid) {
        o.finish_ts = p.get("timestamp").and_then(|t| t.as_f64());
    }
}

async fn record_nav_failed(shared: &Arc<Shared>, p: &Value) {
    let mut o = shared.nav_obs.lock().await;
    if !o.armed {
        return;
    }
    let rid = match p.get("requestId").and_then(|r| r.as_str()) {
        Some(r) => r,
        None => return,
    };
    if o.doc_id.as_deref().is_some_and(|doc| doc != rid) {
        return;
    }
    o.failure = Some(json!({
        "requestId": rid,
        "type": p.get("type").and_then(|t| t.as_str()),
        "errorText": p.get("errorText").and_then(|e| e.as_str()),
        "blockedReason": p.get("blockedReason").and_then(|b| b.as_str()),
        "canceled": p.get("canceled").and_then(|c| c.as_bool()),
    }));
}

async fn reader_loop(mut stream: WsReader, shared: Arc<Shared>) {
    while let Some(msg) = stream.next().await {
        let text = match msg {
            Ok(Message::Text(t)) => t.to_string(),
            Ok(Message::Binary(b)) => String::from_utf8_lossy(&b).into_owned(),
            _ => continue,
        };
        let v: Value = match serde_json::from_str(&text) {
            Ok(v) => v,
            Err(_) => continue,
        };
        if let Some(id) = v.get("id").and_then(|i| i.as_u64()) {
            if let Some(tx) = shared.pending.lock().unwrap().remove(&id) {
                let _ = tx.send(v);
            }
            continue;
        }
        if v.get("method").and_then(|m| m.as_str()) == Some("Page.screencastFrame") {
            let params = v.get("params").cloned().unwrap_or(Value::Null);
            let session_id = v
                .get("sessionId")
                .and_then(|s| s.as_str())
                .unwrap_or("")
                .to_string();
            let frame_ack_token = params.get("sessionId").cloned().unwrap_or(Value::Null);
            let data = params
                .get("data")
                .and_then(|d| d.as_str())
                .unwrap_or("")
                .to_string();
            let metadata_ts = params
                .get("metadata")
                .and_then(|m| m.get("timestamp"))
                .and_then(|t| t.as_f64());
            if !data.is_empty() {
                let mut q = shared.screencast_frames.lock().await;
                if q.len() >= SCREENCAST_CAP {
                    q.pop_front();
                }
                q.push_back(ScreencastFrame {
                    data,
                    metadata_ts,
                    session_id: session_id.clone(),
                    received_ms: now_ms(),
                });
            }
            let ack_id = shared.next_id.fetch_add(1, Ordering::SeqCst);
            let mut envelope = serde_json::Map::new();
            envelope.insert("id".to_string(), json!(ack_id));
            envelope.insert("method".to_string(), json!("Page.screencastFrameAck"));
            envelope.insert("params".to_string(), json!({"sessionId": frame_ack_token}));
            if !session_id.is_empty() {
                envelope.insert("sessionId".to_string(), json!(session_id));
            }
            let text = Value::Object(envelope).to_string();
            let (tx, _rx) = oneshot::channel();
            shared.pending.lock().unwrap().insert(ack_id, tx);
            let mut sink = shared.sink.lock().await;
            if sink.send(Message::Text(text.into())).await.is_err() {
                shared.pending.lock().unwrap().remove(&ack_id);
            }
            continue;
        }
        if v.get("method").and_then(|m| m.as_str()) == Some("Fetch.requestPaused") {
            shared.fetch_events.lock().await.push_back(v.clone());
            shared.fetch_notify.notify_waiters();
            continue;
        }
        if v.get("method").and_then(|m| m.as_str()) == Some("Page.loadEventFired") {
            shared.load_notify.notify_waiters();
            continue;
        }
        if v.get("method").and_then(|m| m.as_str()) == Some("Runtime.consoleAPICalled") {
            let params = v.get("params").cloned().unwrap_or(Value::Null);
            push_console(&shared, console_message(&params)).await;
            continue;
        }
        if v.get("method").and_then(|m| m.as_str()) == Some("Runtime.exceptionThrown") {
            let params = v.get("params").cloned().unwrap_or(Value::Null);
            push_console(&shared, exc_message(&params)).await;
            continue;
        }
        if v.get("method").and_then(|m| m.as_str()) == Some("Log.entryAdded") {
            let params = v
                .get("params")
                .and_then(|p| p.get("entry"))
                .cloned()
                .unwrap_or(Value::Null);
            push_console(&shared, log_message(&params)).await;
            continue;
        }
        if v.get("method").and_then(|m| m.as_str()) == Some("Network.requestWillBeSent") {
            if let Some(p) = v.get("params") {
                if let Some(rid) = p.get("requestId").and_then(|r| r.as_str()) {
                    shared.net_inflight.lock().await.insert(rid.to_string());
                }
                record_nav_request(&shared, p).await;
                record_request(&shared, p).await;
            }
            continue;
        }
        if v.get("method").and_then(|m| m.as_str()) == Some("Network.responseReceived") {
            if let Some(p) = v.get("params") {
                record_nav_response(&shared, p).await;
                record_response(&shared, p).await;
            }
            continue;
        }
        let nav_end_method = v.get("method").and_then(|m| m.as_str());
        if nav_end_method == Some("Network.loadingFinished")
            || nav_end_method == Some("Network.loadingFailed")
        {
            if let Some(p) = v.get("params") {
                record_nav_finish(&shared, p).await;
                if nav_end_method == Some("Network.loadingFailed") {
                    record_nav_failed(&shared, p).await;
                }
                if let Some(rid) = p.get("requestId").and_then(|r| r.as_str()) {
                    shared.net_inflight.lock().await.remove(rid);
                    record_finish(&shared, p).await;
                }
            }
            shared.net_notify.notify_waiters();
            continue;
        }
        if v.get("method").and_then(|m| m.as_str()) == Some("Browser.downloadWillBegin") {
            if let Some(p) = v.get("params") {
                if let Some(guid) = p.get("guid").and_then(|g| g.as_str()) {
                    let rec = json!({
                        "guid": guid,
                        "url": p.get("url").and_then(|u| u.as_str()).unwrap_or(""),
                        "filename": p.get("suggestedFilename").and_then(|f| f.as_str()).unwrap_or(""),
                        "mimeType": p.get("mimeType").and_then(|m| m.as_str()).unwrap_or(""),
                        "contentDisposition": p.get("contentDisposition").and_then(|d| d.as_str()).unwrap_or(""),
                        "totalBytes": p.get("totalBytes").and_then(|b| b.as_u64()).unwrap_or(0),
                        "state": "inProgress",
                        "receivedBytes": 0,
                        "filePath": ""
                    });
                    shared.downloads.lock().await.insert(guid.to_string(), rec);
                    shared.download_notify.notify_waiters();
                }
            }
            continue;
        }
        if v.get("method").and_then(|m| m.as_str()) == Some("Browser.downloadProgress") {
            if let Some(p) = v.get("params") {
                if let Some(guid) = p.get("guid").and_then(|g| g.as_str()) {
                    let mut map = shared.downloads.lock().await;
                    let entry = map.entry(guid.to_string()).or_insert_with(|| {
                        json!({
                            "guid": guid, "url": "", "filename": "", "mimeType": "",
                            "contentDisposition": "", "totalBytes": 0,
                            "state": "inProgress", "receivedBytes": 0, "filePath": ""
                        })
                    });
                    if let Some(obj) = entry.as_object_mut() {
                        if let Some(s) = p.get("state").and_then(|s| s.as_str()) {
                            obj.insert("state".to_string(), json!(s));
                        }
                        if let Some(n) = p.get("receivedBytes").and_then(|n| n.as_u64()) {
                            obj.insert("receivedBytes".to_string(), json!(n));
                        }
                        if let Some(n) = p.get("totalBytes").and_then(|n| n.as_u64()) {
                            obj.insert("totalBytes".to_string(), json!(n));
                        }
                        if let Some(fp) = p.get("filePath").and_then(|fp| fp.as_str()) {
                            obj.insert("filePath".to_string(), json!(fp));
                        }
                    }
                }
            }
            shared.download_notify.notify_waiters();
            continue;
        }
        if v.get("method").and_then(|m| m.as_str()) == Some("Target.attachedToTarget") {
            if let Some(p) = v.get("params") {
                let tid = p
                    .get("targetInfo")
                    .and_then(|t| t.get("targetId"))
                    .and_then(|t| t.as_str())
                    .unwrap_or("");
                let sid = p.get("sessionId").and_then(|s| s.as_str()).unwrap_or("");
                if !tid.is_empty() && !sid.is_empty() {
                    shared
                        .extra_sessions
                        .lock()
                        .await
                        .insert(tid.to_string(), sid.to_string());
                }
            }
            continue;
        }
        if v.get("method").and_then(|m| m.as_str()) == Some("Target.detachedFromTarget") {
            if let Some(p) = v.get("params") {
                let tid = p.get("targetId").and_then(|t| t.as_str());
                let sid = p.get("sessionId").and_then(|s| s.as_str());
                if let Some(t) = tid {
                    shared.extra_sessions.lock().await.remove(t);
                } else if let Some(s) = sid {
                    let s = s.to_string();
                    shared.extra_sessions.lock().await.retain(|_, v| *v != s);
                }
                let active_target = shared.target.lock().await.clone();
                let active_session = shared.session.lock().await.clone();
                let names_active = tid.is_some_and(|t| Some(t) == active_target.as_deref())
                    || sid.is_some_and(|s| Some(s) == active_session.as_deref());
                if names_active {
                    *shared.session.lock().await = None;
                    *shared.target.lock().await = None;
                }
            }
            continue;
        }
        if v.get("method").and_then(|m| m.as_str()) == Some("Page.javascriptDialogOpening") {
            let params = v.get("params").cloned().unwrap_or(Value::Null);
            let dtype = params
                .get("type")
                .and_then(|t| t.as_str())
                .unwrap_or("alert")
                .to_string();
            let message = params
                .get("message")
                .and_then(|m| m.as_str())
                .unwrap_or("")
                .to_string();
            let url = params
                .get("url")
                .and_then(|u| u.as_str())
                .unwrap_or("")
                .to_string();
            let pol = shared.dialog_policy.lock().await.clone();
            *shared.dialog.lock().await = Some(DialogRecord {
                dtype: dtype.clone(),
                message: message.clone(),
                url: url.clone(),
                accepted: pol.accept,
            });
            let dialog_params = if dtype == "prompt" {
                if pol.accept {
                    json!({"accept": true, "promptText": pol.prompt_text})
                } else {
                    json!({"accept": false})
                }
            } else if pol.accept {
                json!({"accept": true})
            } else {
                json!({"accept": false})
            };
            let hid = shared.next_id.fetch_add(1, Ordering::SeqCst);
            let mut envelope = serde_json::Map::new();
            envelope.insert("id".to_string(), json!(hid));
            envelope.insert("method".to_string(), json!("Page.handleJavaScriptDialog"));
            envelope.insert("params".to_string(), dialog_params);
            if let Some(s) = v.get("sessionId").and_then(|s| s.as_str()) {
                envelope.insert("sessionId".to_string(), json!(s));
            }
            let text = Value::Object(envelope).to_string();
            let (tx, _rx) = oneshot::channel();
            shared.pending.lock().unwrap().insert(hid, tx);
            let mut sink = shared.sink.lock().await;
            if sink.send(Message::Text(text.into())).await.is_err() {
                shared.pending.lock().unwrap().remove(&hid);
            }
        }
    }
    shared.dead.store(true, Ordering::SeqCst);
    shared.pending.lock().unwrap().clear();
    *shared.session.lock().await = None;
    *shared.target.lock().await = None;
    shared.extra_sessions.lock().await.clear();
}

fn startup_timeout() -> Duration {
    std::env::var("GLADIUS_STARTUP_TIMEOUT_SECS")
        .ok()
        .and_then(|v| v.parse::<u64>().ok())
        .map(Duration::from_secs)
        .unwrap_or(Duration::from_secs(30))
}

struct ChildGuard {
    child: Option<tokio::process::Child>,
    pid: u32,
}

impl Drop for ChildGuard {
    fn drop(&mut self) {
        if let Some(mut c) = self.child.take() {
            kill_tree(self.pid);
            let _ = c.start_kill();
        }
    }
}

fn headed_requested() -> bool {
    match std::env::var("GLADIUS_HEADED") {
        Ok(v) => {
            let t = v.trim().to_ascii_lowercase();
            !t.is_empty() && !["0", "false", "no", "off"].contains(&t.as_str())
        }
        Err(_) => false,
    }
}

fn headed_unsupported_error() -> String {
    "headed mode is not supported: gladius is headless-only by owner decision \
     (2026-10-17); the owned chrome-headless-shell artifact cannot go headed. \
     Attach to an externally started engine with GLADIUS_CDP_URL instead"
        .to_string()
}

async fn launch(excluded_contexts: Arc<Mutex<HashMap<String, String>>>) -> Result<Inner, String> {
    if headed_requested() {
        return Err(headed_unsupported_error());
    }
    backend_caps()?;
    if let Some(raw) = cdp_url_override() {
        return attach(&raw, excluded_contexts).await;
    }
    if obscura_selected() {
        return launch_owned_obscura(excluded_contexts).await;
    }
    launch_owned_chromium(excluded_contexts).await
}

const PINNED_CHROMIUM_VERSION: &str = "158.0.8127.36";
const PINNED_ZIP_SHORT8: &str = "9655950d";
const CHROMIUM_ENV: &str = "GLADIUS_CHROMIUM";
const CHROMIUM_CACHE_ENV: &str = "GLADIUS_CHROMIUM_CACHE";
const CHROMIUM_EXE_REL: &str = "chrome-headless-shell-win64/chrome-headless-shell.exe";
const PINNED_OBSCURA_VERSION: &str = "0.2.7";
const PINNED_OBSCURA_ZIP_SHORT8: &str = "be983b66";
const OBSCURA_ENV: &str = "GLADIUS_OBSCURA_EXE";
const OBSCURA_CACHE_ENV: &str = "GLADIUS_OBSCURA_CACHE";
const OBSCURA_EXE_NAME: &str = "obscura.exe";
const OBSCURA_MANIFEST: &str = "crates/browser-engine/scripts/obscura-manifest.json";
const OBSCURA_PINNED_FILES: &[(&str, &str, u64)] = &[
    (
        "obscura-worker.exe",
        "c00afa8372820e114c0736e8e8d949e0884da28ec8718e9d422057951f2bc110",
        73161728,
    ),
    (
        "obscura.exe",
        "34555bac6fd0e0bbeccea052bf94894896a11cc81d4bf45eee7e4deb56238dea",
        79393280,
    ),
    (
        "vcruntime140.dll",
        "d1f4225df2cd877dbf130d5668a021dce3f94118455ff5ec952061c30afc9ce7",
        178616,
    ),
    (
        "vcruntime140_1.dll",
        "a7146c08f89fe5b04541ab507cdb59ff7b44534d4ba3c668a426c6450a03434e",
        50112,
    ),
];

fn obscura_pin_for(name: &str) -> Option<(&'static str, u64)> {
    OBSCURA_PINNED_FILES
        .iter()
        .find(|(n, _, _)| *n == name)
        .map(|(_, sha, size)| (*sha, *size))
}

fn verify_obscura_pin(
    path: &std::path::Path,
    expected_sha256: &str,
    expected_size: u64,
) -> Result<(), String> {
    use sha2::{Digest, Sha256};
    use std::io::Read;
    let refuse_read = |e: std::io::Error| {
        format!(
            "obscura integrity refused: cannot read {} for pinned verification \
             (sha256={expected_sha256} size={expected_size} pinned in {OBSCURA_MANIFEST}): {e}",
            path.display()
        )
    };
    let mut f = std::fs::File::open(path).map_err(&refuse_read)?;
    let len = f.metadata().map_err(&refuse_read)?.len();
    if len != expected_size {
        return Err(format!(
            "obscura integrity refused: {} size {len} != pinned size {expected_size} \
             (sha256={expected_sha256} pinned in {OBSCURA_MANIFEST})",
            path.display()
        ));
    }
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 65536];
    loop {
        let n = f.read(&mut buf).map_err(&refuse_read)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    let mut got = String::with_capacity(64);
    for b in hasher.finalize() {
        got.push_str(&format!("{b:02x}"));
    }
    if got != expected_sha256.to_ascii_lowercase() {
        return Err(format!(
            "obscura integrity refused: {} sha256 {got} != pinned sha256 {expected_sha256} \
             (size {expected_size} pinned in {OBSCURA_MANIFEST})",
            path.display()
        ));
    }
    Ok(())
}

fn verify_obscura_siblings(dir: &std::path::Path) -> Result<(), String> {
    for (name, sha, size) in OBSCURA_PINNED_FILES {
        verify_obscura_pin(&dir.join(name), sha, *size)?;
    }
    Ok(())
}

#[cfg(windows)]
fn obscura_file_key(file: &std::fs::File) -> u128 {
    use std::os::windows::io::AsRawHandle;
    #[repr(C)]
    #[allow(non_snake_case, dead_code)]
    struct ByHandleFileInformation {
        dwFileAttributes: u32,
        ftCreationTime: [u32; 2],
        ftLastAccessTime: [u32; 2],
        ftLastWriteTime: [u32; 2],
        dwVolumeSerialNumber: u32,
        nFileSizeHigh: u32,
        nFileSizeLow: u32,
        nNumberOfLinks: u32,
        nFileIndexHigh: u32,
        nFileIndexLow: u32,
    }
    #[allow(non_snake_case)]
    extern "system" {
        fn GetFileInformationByHandle(
            handle: *mut std::ffi::c_void,
            info: *mut ByHandleFileInformation,
        ) -> i32;
    }
    let mut info = std::mem::MaybeUninit::<ByHandleFileInformation>::uninit();
    let ok = unsafe { GetFileInformationByHandle(file.as_raw_handle(), info.as_mut_ptr()) };
    if ok == 0 {
        return 0;
    }
    let info = unsafe { info.assume_init() };
    ((info.dwVolumeSerialNumber as u128) << 64)
        | ((info.nFileIndexHigh as u128) << 32)
        | info.nFileIndexLow as u128
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct ObscuraFileIdentity {
    size: u64,
    sha256: String,
    modified: Option<SystemTime>,
    #[cfg(unix)]
    dev: u64,
    #[cfg(unix)]
    ino: u64,
    #[cfg(windows)]
    creation_time: u64,
    #[cfg(windows)]
    file_key: u128,
}

fn obscura_identity_from(
    file: &mut std::fs::File,
    path: &std::path::Path,
) -> Result<ObscuraFileIdentity, String> {
    use sha2::{Digest, Sha256};
    use std::io::{Read, Seek, SeekFrom};
    let refuse = |e: std::io::Error| {
        format!(
            "obscura integrity refused: cannot read {} for pinned verification \
             (pinned in {OBSCURA_MANIFEST}): {e}",
            path.display()
        )
    };
    file.seek(SeekFrom::Start(0)).map_err(&refuse)?;
    let md = file.metadata().map_err(&refuse)?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 65536];
    loop {
        let n = file.read(&mut buf).map_err(&refuse)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    let mut sha256 = String::with_capacity(64);
    for b in hasher.finalize() {
        sha256.push_str(&format!("{b:02x}"));
    }
    let mut identity = ObscuraFileIdentity {
        size: md.len(),
        sha256,
        modified: md.modified().ok(),
        ..Default::default()
    };
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        identity.dev = md.dev();
        identity.ino = md.ino();
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        identity.creation_time = md.creation_time();
        identity.file_key = obscura_file_key(file);
    }
    Ok(identity)
}

#[cfg(test)]
fn capture_obscura_identity(
    file: &mut std::fs::File,
    path: &std::path::Path,
) -> Result<ObscuraFileIdentity, String> {
    obscura_identity_from(file, path)
}

fn recheck_obscura_identity(
    file: &mut std::fs::File,
    path: &std::path::Path,
    expected: &ObscuraFileIdentity,
) -> Result<(), String> {
    let changed = |got: &ObscuraFileIdentity| {
        format!(
            "obscura integrity refused: {} changed after verification \
             (size {} sha256={} != verified size {} sha256={}; pinned in {OBSCURA_MANIFEST})",
            path.display(),
            got.size,
            got.sha256,
            expected.size,
            expected.sha256
        )
    };
    let held = obscura_identity_from(file, path)?;
    if &held != expected {
        return Err(changed(&held));
    }
    let mut at_path_file = std::fs::File::open(path).map_err(|e| {
        format!(
            "obscura integrity refused: cannot read {} for pinned verification \
             (sha256={} size={} pinned in {OBSCURA_MANIFEST}): {e}",
            path.display(),
            expected.sha256,
            expected.size
        )
    })?;
    let at_path = obscura_identity_from(&mut at_path_file, path)?;
    if &at_path != expected {
        return Err(changed(&at_path));
    }
    Ok(())
}

struct VerifiedObscuraExe {
    path: std::path::PathBuf,
    file: std::fs::File,
    identity: ObscuraFileIdentity,
}

impl VerifiedObscuraExe {
    fn reverify_before_spawn(&mut self) -> Result<(), String> {
        recheck_obscura_identity(&mut self.file, &self.path, &self.identity)?;
        let (pin_sha, pin_size) =
            obscura_pin_for(OBSCURA_EXE_NAME).expect("pinned obscura.exe entry");
        if self.identity.sha256 != pin_sha.to_ascii_lowercase() || self.identity.size != pin_size {
            return Err(format!(
                "obscura integrity refused: {} changed after verification \
                 (size {} sha256={} != pinned size {pin_size} sha256={pin_sha}; \
                 pinned in {OBSCURA_MANIFEST})",
                self.path.display(),
                self.identity.size,
                self.identity.sha256
            ));
        }
        Ok(())
    }
}

fn open_verified_obscura(path: &std::path::Path) -> Result<VerifiedObscuraExe, String> {
    let (exe_sha, exe_size) = obscura_pin_for(OBSCURA_EXE_NAME).expect("pinned obscura.exe entry");
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
    if name != OBSCURA_EXE_NAME {
        return Err(format!(
            "obscura integrity refused: {} is not the pinned {OBSCURA_EXE_NAME} \
             (sha256={exe_sha} size={exe_size} pinned in {OBSCURA_MANIFEST})",
            path.display()
        ));
    }
    let mut file = std::fs::File::open(path).map_err(|e| {
        format!(
            "obscura integrity refused: cannot read {} for pinned verification \
             (sha256={exe_sha} size={exe_size} pinned in {OBSCURA_MANIFEST}): {e}",
            path.display()
        )
    })?;
    let identity = obscura_identity_from(&mut file, path)?;
    if identity.size != exe_size {
        return Err(format!(
            "obscura integrity refused: {} size {} != pinned size {exe_size} \
             (sha256={exe_sha} pinned in {OBSCURA_MANIFEST})",
            path.display(),
            identity.size
        ));
    }
    if identity.sha256 != exe_sha.to_ascii_lowercase() {
        return Err(format!(
            "obscura integrity refused: {} sha256 {} != pinned sha256 {exe_sha} \
             (size {exe_size} pinned in {OBSCURA_MANIFEST})",
            path.display(),
            identity.sha256
        ));
    }
    Ok(VerifiedObscuraExe {
        path: path.to_path_buf(),
        file,
        identity,
    })
}

const OBSCURA_VERIFIED_HOST_FLAG: &str = "--host";
const OBSCURA_VERIFIED_HOST_VALUE: &str = "127.0.0.1";
const OBSCURA_VERIFIED_SERVE_HELP_FRAGMENT: &str = "--host <HOST>\n          [default: 127.0.0.1]";
const OBSCURA_VERIFIED_EXE_SHA256: &str =
    "34555bac6fd0e0bbeccea052bf94894896a11cc81d4bf45eee7e4deb56238dea";
const OBSCURA_VERIFIED_BIND_FLAGS: &[&str] = &[OBSCURA_VERIFIED_HOST_FLAG];
const OBSCURA_FORBIDDEN_FLAGS: &[&str] = &["--allow-private-network", "--allow-file-access"];

fn obscura_bind_evidence_pinned() -> bool {
    let pin_matches = obscura_pin_for(OBSCURA_EXE_NAME)
        .map(|(sha, _)| sha == OBSCURA_VERIFIED_EXE_SHA256)
        .unwrap_or(false);
    pin_matches
        && OBSCURA_VERIFIED_HOST_VALUE == "127.0.0.1"
        && OBSCURA_VERIFIED_SERVE_HELP_FRAGMENT.contains(OBSCURA_VERIFIED_HOST_FLAG)
        && OBSCURA_VERIFIED_SERVE_HELP_FRAGMENT.contains(OBSCURA_VERIFIED_HOST_VALUE)
}

fn obscura_loopback_bind_proven(argv: &[String]) -> bool {
    if argv.iter().any(|a| {
        OBSCURA_FORBIDDEN_FLAGS
            .iter()
            .any(|f| a == f || a.strip_prefix(f).is_some_and(|rest| rest.starts_with('=')))
    }) {
        return false;
    }
    if argv.iter().any(|a| a.starts_with("--host=")) {
        return false;
    }
    let host_positions: Vec<usize> = argv
        .iter()
        .enumerate()
        .filter(|(_, a)| OBSCURA_VERIFIED_BIND_FLAGS.contains(&a.as_str()))
        .map(|(i, _)| i)
        .collect();
    host_positions.len() == 1
        && argv
            .get(host_positions[0] + 1)
            .map(|v| v == OBSCURA_VERIFIED_HOST_VALUE)
            .unwrap_or(false)
}

fn obscura_launch_preflight(argv: &[String]) -> Result<(), String> {
    if !obscura_bind_evidence_pinned() {
        return Err(format!(
            "obscura bind refused: pinned loopback bind evidence drifted for \
             pinned Obscura {PINNED_OBSCURA_VERSION} (pinned obscura.exe \
             sha256={OBSCURA_VERIFIED_EXE_SHA256} in {OBSCURA_MANIFEST}); \
             refusing to spawn an engine whose listen interface cannot be \
             proven loopback-only"
        ));
    }
    if obscura_loopback_bind_proven(argv) {
        return Ok(());
    }
    Err(format!(
        "obscura bind refused: argv does not carry the pinned verified \
         loopback bind `{OBSCURA_VERIFIED_HOST_FLAG} {OBSCURA_VERIFIED_HOST_VALUE}` \
         (exactly once, space form; pinned obscura.exe \
         sha256={OBSCURA_VERIFIED_EXE_SHA256} in {OBSCURA_MANIFEST}; never \
         --allow-private-network or --allow-file-access); refusing to spawn \
         an engine whose listen interface cannot be proven loopback-only"
    ))
}

pub(crate) fn find_chromium() -> Result<std::path::PathBuf, String> {
    if let Ok(p) = std::env::var(CHROMIUM_ENV) {
        if !p.trim().is_empty() {
            let cand = std::path::PathBuf::from(p.trim());
            if cand.is_file() {
                return Ok(cand);
            }
            return Err(format!(
                "chromium browser not found: GLADIUS_CHROMIUM='{}' is not a file; \
                 run crates/browser-engine/scripts/fetch-chromium.ps1 to provision the pinned browser",
                cand.display()
            ));
        }
    }
    let root = match std::env::var(CHROMIUM_CACHE_ENV) {
        Ok(v) if !v.trim().is_empty() => std::path::PathBuf::from(v.trim()),
        _ => {
            let local_app_data = std::env::var("LOCALAPPDATA")
                .ok()
                .filter(|v| !v.trim().is_empty())
                .map(|v| std::path::PathBuf::from(v.trim()))
                .or_else(|| {
                    std::env::var("USERPROFILE")
                        .ok()
                        .filter(|v| !v.trim().is_empty())
                        .map(|v| {
                            std::path::PathBuf::from(v.trim())
                                .join("AppData")
                                .join("Local")
                        })
                })
                .or_else(|| {
                    std::env::var("HOME")
                        .ok()
                        .filter(|v| !v.trim().is_empty())
                        .map(|v| {
                            std::path::PathBuf::from(v.trim())
                                .join("AppData")
                                .join("Local")
                        })
                });
            match local_app_data {
                Some(local) => local.join("gladius/chromium"),
                None => {
                    return Err("chromium browser not found: LOCALAPPDATA, USERPROFILE and \
                         HOME are unset and GLADIUS_CHROMIUM_CACHE is unset; set one of them or run \
                         crates/browser-engine/scripts/fetch-chromium.ps1 to provision the pinned browser"
                        .to_string());
                }
            }
        }
    };
    let cand = root
        .join(format!("{PINNED_CHROMIUM_VERSION}-{PINNED_ZIP_SHORT8}"))
        .join(CHROMIUM_EXE_REL.replace('/', std::path::MAIN_SEPARATOR_STR));
    if cand.is_file() {
        return Ok(cand);
    }
    Err(format!(
        "chromium browser not found: expected {} (pinned \
         {PINNED_CHROMIUM_VERSION}); run crates/browser-engine/scripts/fetch-chromium.ps1 to provision \
         the pinned browser",
        cand.display()
    ))
}

fn obscura_selected() -> bool {
    [OBSCURA_ENV, OBSCURA_CACHE_ENV].iter().any(|k| {
        std::env::var(k)
            .map(|v| !v.trim().is_empty())
            .unwrap_or(false)
    })
}

fn find_verified_obscura() -> Result<VerifiedObscuraExe, String> {
    if let Ok(p) = std::env::var(OBSCURA_ENV) {
        if !p.trim().is_empty() {
            let cand = std::path::PathBuf::from(p.trim());
            if cand.is_file() {
                let verified = open_verified_obscura(&cand)?;
                if let Some(dir) = cand.parent() {
                    verify_obscura_siblings(dir)?;
                }
                return Ok(verified);
            }
            return Err(format!(
                "obscura browser not found: GLADIUS_OBSCURA_EXE='{}' is not a file; \
                 expected the pinned obscura.exe (see {OBSCURA_MANIFEST})",
                cand.display()
            ));
        }
    }
    let root = match std::env::var(OBSCURA_CACHE_ENV) {
        Ok(v) if !v.trim().is_empty() => std::path::PathBuf::from(v.trim()),
        _ => match std::env::var("LOCALAPPDATA") {
            Ok(local) if !local.trim().is_empty() => {
                std::path::PathBuf::from(local.trim()).join("gladius/obscura")
            }
            _ => {
                return Err(format!(
                    "obscura browser not found: LOCALAPPDATA is unset and \
                     GLADIUS_OBSCURA_CACHE is unset; set GLADIUS_OBSCURA_EXE or \
                     GLADIUS_OBSCURA_CACHE, or see {OBSCURA_MANIFEST}"
                ));
            }
        },
    };
    let cand = root
        .join(format!(
            "{PINNED_OBSCURA_VERSION}-{PINNED_OBSCURA_ZIP_SHORT8}"
        ))
        .join(OBSCURA_EXE_NAME);
    if cand.is_file() {
        let verified = open_verified_obscura(&cand)?;
        if let Some(dir) = cand.parent() {
            verify_obscura_siblings(dir)?;
        }
        return Ok(verified);
    }
    Err(format!(
        "obscura browser not found: expected {} (pinned {PINNED_OBSCURA_VERSION}); \
         set GLADIUS_OBSCURA_EXE to the pinned obscura.exe, or provision it per {OBSCURA_MANIFEST}",
        cand.display()
    ))
}

#[cfg(test)]
pub(crate) fn find_obscura() -> Result<std::path::PathBuf, String> {
    Ok(find_verified_obscura()?.path)
}

fn obscura_argv(port: u16) -> Vec<String> {
    vec![
        "serve".to_string(),
        OBSCURA_VERIFIED_HOST_FLAG.to_string(),
        OBSCURA_VERIFIED_HOST_VALUE.to_string(),
        "--port".to_string(),
        port.to_string(),
    ]
}

fn chromium_argv(port: u16, profile_dir: &std::path::Path) -> Vec<String> {
    vec![
        "--headless".to_string(),
        "--window-size=1440,900".to_string(),
        format!("--remote-debugging-port={port}"),
        format!("--user-data-dir={}", profile_dir.display()),
        "--no-first-run".to_string(),
        "--no-default-browser-check".to_string(),
        "--disable-popup-blocking".to_string(),
        "--disable-gpu".to_string(),
        "--mute-audio".to_string(),
        "--disable-backgrounding-occluded-windows".to_string(),
        "--disable-renderer-backgrounding".to_string(),
        "--disable-background-timer-throttling".to_string(),
        "--site-per-process".to_string(),
        format!("--remote-allow-origins=http://127.0.0.1:{port}"),
        "about:blank".to_string(),
    ]
}

fn confine_owned_ws_uri(port: u16, uri: &TungsteniteHttpUri) -> Result<(), String> {
    let scheme_ok = uri
        .scheme_str()
        .is_some_and(|s| s.eq_ignore_ascii_case("ws") || s.eq_ignore_ascii_case("wss"));
    if !scheme_ok {
        return Err(format!(
            "owned ws endpoint rejected: non-ws scheme in {uri:?}"
        ));
    }
    let host = uri.host().unwrap_or("");
    let bare = host
        .strip_prefix('[')
        .and_then(|h| h.strip_suffix(']'))
        .unwrap_or(host);
    if !(bare.eq_ignore_ascii_case("127.0.0.1")
        || bare.eq_ignore_ascii_case("::1")
        || bare.eq_ignore_ascii_case("localhost"))
    {
        return Err(format!(
            "owned ws endpoint rejected: non-loopback host {host:?} in {uri:?}"
        ));
    }
    match uri.port_u16() {
        Some(got) if got == port => Ok(()),
        Some(got) => Err(format!(
            "owned ws endpoint rejected: port {got} != owned port {port} in {uri:?}"
        )),
        None => Err(format!("owned ws endpoint rejected: no port in {uri:?}")),
    }
}

fn owned_ws_request(port: u16, url: &str) -> Result<WsRequest, String> {
    let request = url
        .into_client_request()
        .map_err(|e| format!("owned ws endpoint rejected: bad ws url {url:?}: {e}"))?;
    confine_owned_ws_uri(port, request.uri())?;
    Ok(request)
}

fn startup_remaining(start: Instant, deadline: Duration) -> Option<Duration> {
    let elapsed = start.elapsed();
    if elapsed >= deadline {
        None
    } else {
        Some(deadline - elapsed)
    }
}

fn check_chromium_child(guard: &mut ChildGuard) -> Result<(), String> {
    match guard.child.as_mut().expect("guard holds child").try_wait() {
        Ok(Some(status)) => Err(format!("chromium child exited during startup: {status}")),
        Ok(None) => Ok(()),
        Err(e) => Err(format!("chromium child wait failed during startup: {e}")),
    }
}

async fn read_devtools_port(
    profile: &std::path::Path,
    start: Instant,
    deadline: Duration,
    guard: &mut ChildGuard,
) -> Result<u16, String> {
    let file = profile.join("DevToolsActivePort");
    loop {
        check_chromium_child(guard)?;
        let remaining = startup_remaining(start, deadline).ok_or_else(|| {
            format!(
                "timeout waiting for chromium DevToolsActivePort at {}: \
                 deadline passed with no chosen port",
                file.display()
            )
        })?;
        if let Ok(text) = std::fs::read_to_string(&file) {
            if let Some(port) = text
                .lines()
                .next()
                .and_then(|line| line.trim().parse::<u16>().ok())
            {
                return Ok(port);
            }
        }
        tokio::time::sleep(remaining.min(Duration::from_millis(50))).await;
    }
}

const OWNED_LAUNCH_ATTEMPTS: usize = 3;

fn launch_startup_exit_is_retryable(err: &str) -> bool {
    err.starts_with("chromium child exited during startup:")
}

async fn retry_attempts<T, E, F, Fut>(
    max_attempts: usize,
    is_retryable: impl Fn(&E) -> bool,
    mut attempt: F,
) -> Result<T, E>
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = Result<T, E>>,
{
    let bound = max_attempts.max(1);
    let mut last: Option<E> = None;
    for _ in 0..bound {
        match attempt().await {
            Ok(v) => return Ok(v),
            Err(e) => {
                if !is_retryable(&e) {
                    return Err(e);
                }
                last = Some(e);
            }
        }
    }
    Err(last.expect("retry bound >= 1 runs at least one attempt"))
}

async fn launch_owned_chromium(
    excluded_contexts: Arc<Mutex<HashMap<String, String>>>,
) -> Result<Inner, String> {
    retry_attempts(
        OWNED_LAUNCH_ATTEMPTS,
        |e: &String| launch_startup_exit_is_retryable(e),
        || launch_owned_chromium_once(excluded_contexts.clone()),
    )
    .await
}

async fn launch_owned_chromium_once(
    excluded_contexts: Arc<Mutex<HashMap<String, String>>>,
) -> Result<Inner, String> {
    let deadline = startup_timeout();
    sweep_stale_records().await;
    sweep_stale_profiles();
    let profile = ProfileDir::create()?;
    let chromium = find_chromium()?;
    debug_eprintln!("[gladius] profile: {}", profile.path().display());
    let mut std_cmd = std::process::Command::new(&chromium);
    std_cmd.args(chromium_argv(0, profile.path()));
    std_cmd
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        std_cmd.creation_flags(0x08000000);
    }
    let spawned = Command::from(std_cmd)
        .spawn()
        .map_err(|e| format!("spawn chromium: {e}"))?;
    let mut guard = ChildGuard {
        pid: spawned.id().unwrap_or(u32::MAX),
        child: Some(spawned),
    };
    if guard.pid == u32::MAX {
        return Err("chromium child has no pid".to_string());
    }
    #[cfg(windows)]
    let job = if test_no_job() {
        debug_eprintln!("[gladius] job: assignment skipped by GLADIUS_TEST_NO_JOB (test-only)");
        None
    } else {
        job::arm(guard.child.as_ref().expect("guard holds child"))
    };
    let pid = guard.pid;
    let record = PidRecord::write(pid, profile.path())?;
    let start = Instant::now();
    let port = read_devtools_port(profile.path(), start, deadline, &mut guard).await?;
    debug_eprintln!(
        "[gladius] backend: chromium {} (port {port})",
        chromium.display()
    );
    let base = format!("http://127.0.0.1:{port}");
    let ws_request = loop {
        check_chromium_child(&mut guard)?;
        let remaining = startup_remaining(start, deadline).ok_or_else(|| {
            format!(
                "timeout waiting for chromium /json/version on {base}: \
                 deadline passed with no ready endpoint"
            )
        })?;
        match tokio::time::timeout(remaining, resolve_ws_url(&base)).await {
            Err(_) => {
                return Err(format!(
                    "timeout waiting for chromium /json/version on {base}: \
                     deadline passed while awaiting resolve"
                ));
            }
            Ok(Ok(u)) => {
                if start.elapsed() >= deadline {
                    return Err(format!(
                        "timeout waiting for chromium /json/version on {base}: \
                         deadline passed before accepting a ready endpoint"
                    ));
                }
                check_chromium_child(&mut guard)?;
                break owned_ws_request(port, &u)?;
            }
            Ok(Err(e)) => {
                if start.elapsed() >= deadline {
                    return Err(format!(
                        "timeout waiting for chromium /json/version on {base}: last error: {e}"
                    ));
                }
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        }
    };

    let ws_url = ws_request.uri().to_string();
    let remaining = startup_remaining(start, deadline).ok_or_else(|| {
        format!("timeout waiting for chromium ws connect on {ws_url}: startup budget exhausted")
    })?;
    let (ws, _) = tokio::time::timeout(
        remaining,
        connect_async_with_config(ws_request, Some(cdp_ws_config()), false),
    )
    .await
    .map_err(|_| {
        format!(
            "ws connect {ws_url} timed out after {}ms of remaining startup budget",
            remaining.as_millis()
        )
    })?
    .map_err(|e| format!("ws connect {ws_url}: {e}"))?;
    check_chromium_child(&mut guard)?;
    if start.elapsed() >= deadline {
        return Err(format!(
            "timeout waiting for chromium ws connect on {ws_url}: \
             handshake completed after the startup budget expired"
        ));
    }
    let (sink, stream) = ws.split();
    let shared = new_shared(sink, excluded_contexts);
    shared.owned.store(true, Ordering::SeqCst);
    *shared.viewport.lock().await = Some(json!({
        "width": 1440, "height": 900, "deviceScaleFactor": 1, "mobile": false
    }));
    let reader = tokio::spawn(reader_loop(stream, shared.clone()));
    debug_eprintln!("[gladius] browser ready pid={pid} (chromium)");
    let child = guard.child.take().expect("guard holds child");
    drop(guard);
    Ok(Inner {
        engine: Engine::Owned {
            _profile: profile,
            _record: Some(record),
            #[cfg(windows)]
            _job: job,
            child: Box::new(child),
            pid,
        },
        shared,
        reader,
    })
}

fn check_obscura_child(guard: &mut ChildGuard) -> Result<(), String> {
    match guard.child.as_mut().expect("guard holds child").try_wait() {
        Ok(Some(status)) => Err(format!("obscura child exited during startup: {status}")),
        Ok(None) => Ok(()),
        Err(e) => Err(format!("obscura child wait failed during startup: {e}")),
    }
}

async fn launch_owned_obscura(
    excluded_contexts: Arc<Mutex<HashMap<String, String>>>,
) -> Result<Inner, String> {
    let deadline = startup_timeout();
    let mut verified_obscura = find_verified_obscura()?;
    let obscura = verified_obscura.path.clone();
    let port = {
        let ln = std::net::TcpListener::bind("127.0.0.1:0")
            .map_err(|e| format!("obscura loopback port probe: {e}"))?;
        ln.local_addr()
            .map(|a| a.port())
            .map_err(|e| format!("obscura loopback port probe: {e}"))?
    };
    let argv = obscura_argv(port);
    obscura_launch_preflight(&argv)?;
    verified_obscura.reverify_before_spawn()?;
    let mut std_cmd = std::process::Command::new(&verified_obscura.path);
    std_cmd.args(&argv);
    std_cmd
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        std_cmd.creation_flags(0x08000000);
    }
    let spawned = Command::from(std_cmd)
        .spawn()
        .map_err(|e| format!("spawn obscura: {e}"))?;
    let mut guard = ChildGuard {
        pid: spawned.id().unwrap_or(u32::MAX),
        child: Some(spawned),
    };
    if guard.pid == u32::MAX {
        return Err("obscura child has no pid".to_string());
    }
    #[cfg(windows)]
    let job = if test_no_job() {
        debug_eprintln!("[gladius] job: assignment skipped by GLADIUS_TEST_NO_JOB (test-only)");
        None
    } else {
        job::arm(guard.child.as_ref().expect("guard holds child"))
    };
    let pid = guard.pid;
    let start = Instant::now();
    debug_eprintln!(
        "[gladius] backend: obscura {} (port {port})",
        obscura.display()
    );
    let base = format!("http://127.0.0.1:{port}");
    let ws_request = loop {
        check_obscura_child(&mut guard)?;
        let remaining = startup_remaining(start, deadline).ok_or_else(|| {
            format!(
                "timeout waiting for obscura /json/version on {base}: \
                 deadline passed with no ready endpoint"
            )
        })?;
        match tokio::time::timeout(remaining, resolve_ws_url(&base)).await {
            Err(_) => {
                return Err(format!(
                    "timeout waiting for obscura /json/version on {base}: \
                     deadline passed while awaiting resolve"
                ));
            }
            Ok(Ok(u)) => {
                if start.elapsed() >= deadline {
                    return Err(format!(
                        "timeout waiting for obscura /json/version on {base}: \
                         deadline passed before accepting a ready endpoint"
                    ));
                }
                check_obscura_child(&mut guard)?;
                break owned_ws_request(port, &u)?;
            }
            Ok(Err(e)) => {
                if start.elapsed() >= deadline {
                    return Err(format!(
                        "timeout waiting for obscura /json/version on {base}: last error: {e}"
                    ));
                }
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        }
    };
    let ws_url = ws_request.uri().to_string();
    let remaining = startup_remaining(start, deadline).ok_or_else(|| {
        format!("timeout waiting for obscura ws connect on {ws_url}: startup budget exhausted")
    })?;
    let (ws, _) = tokio::time::timeout(
        remaining,
        connect_async_with_config(ws_request, Some(cdp_ws_config()), false),
    )
    .await
    .map_err(|_| {
        format!(
            "ws connect {ws_url} timed out after {}ms of remaining startup budget",
            remaining.as_millis()
        )
    })?
    .map_err(|e| format!("ws connect {ws_url}: {e}"))?;
    check_obscura_child(&mut guard)?;
    if start.elapsed() >= deadline {
        return Err(format!(
            "timeout waiting for obscura ws connect on {ws_url}: \
             handshake completed after the startup budget expired"
        ));
    }
    let (sink, stream) = ws.split();
    let shared = new_shared(sink, excluded_contexts);
    shared.owned.store(true, Ordering::SeqCst);
    let reader = tokio::spawn(reader_loop(stream, shared.clone()));
    debug_eprintln!("[gladius] browser ready pid={pid} (obscura)");
    let child = guard.child.take().expect("guard holds child");
    drop(guard);
    Ok(Inner {
        engine: Engine::OwnedObscura {
            #[cfg(windows)]
            _job: job,
            child: Box::new(child),
            pid,
        },
        shared,
        reader,
    })
}

struct ProfileDir {
    path: std::path::PathBuf,
}

impl ProfileDir {
    fn path(&self) -> &std::path::Path {
        &self.path
    }

    fn create() -> Result<Self, String> {
        static CTR: AtomicU64 = AtomicU64::new(0);
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis())
            .unwrap_or(0);
        for _ in 0..100 {
            let n = CTR.fetch_add(1, Ordering::SeqCst);
            let path =
                std::env::temp_dir().join(format!("gladius-{}-{now}-{n}", std::process::id()));
            match std::fs::create_dir(&path) {
                Ok(()) => return Ok(ProfileDir { path }),
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(format!("profile dir: {e}")),
            }
        }
        Err("profile dir: too many collisions".to_string())
    }
}

impl Drop for ProfileDir {
    fn drop(&mut self) {
        for attempt in 0..5 {
            if std::fs::symlink_metadata(&self.path).is_err() {
                return;
            }
            if let Err(e) = std::fs::remove_dir_all(&self.path) {
                if attempt == 4 {
                    debug_eprintln!(
                        "[gladius] profile drop: remove {} failed: {e}",
                        self.path.display()
                    );
                }
            }
            if std::fs::symlink_metadata(&self.path).is_err() {
                return;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        if std::fs::symlink_metadata(&self.path).is_ok() {
            debug_eprintln!(
                "[gladius] profile drop: {} still present after bounded retries",
                self.path.display()
            );
        }
    }
}

async fn sweep_profile_dir(path: &std::path::Path) -> Result<(), String> {
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut last_err: String;
    loop {
        if std::fs::symlink_metadata(path).is_err() {
            return Ok(());
        }
        match std::fs::remove_dir_all(path) {
            Ok(()) => {
                if std::fs::symlink_metadata(path).is_err() {
                    return Ok(());
                }
                last_err = "remove succeeded but dir still present".to_string();
            }
            Err(e) => {
                last_err = e.to_string();
            }
        }
        if Instant::now() >= deadline {
            return Err(format!(
                "profile sweep: {} still present after bounded retries: {last_err}",
                path.display()
            ));
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

struct PidRecord {
    path: std::path::PathBuf,
}

impl PidRecord {
    fn write(engine_pid: u32, profile: &std::path::Path) -> Result<Self, String> {
        let path = std::env::temp_dir().join(format!("gladius-{}.json", std::process::id()));
        let started_at = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0);
        let body = json!({
            "pid": std::process::id(),
            "enginePid": engine_pid,
            "profileDir": profile.to_string_lossy(),
            "startedAt": started_at,
        });
        std::fs::write(&path, body.to_string())
            .map_err(|e| format!("pid record {}: {e}", path.display()))?;
        Ok(PidRecord { path })
    }
}

impl Drop for PidRecord {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

fn test_no_job() -> bool {
    std::env::var("GLADIUS_TEST_NO_JOB")
        .map(|v| !v.trim().is_empty() && v.trim() != "0")
        .unwrap_or(false)
}

enum RecordedProfile {
    Present(std::path::PathBuf),
    Absent,
    Doubt,
}

fn recorded_profile(dir: &str) -> RecordedProfile {
    let path = std::path::Path::new(dir);
    if !path.is_absolute() {
        return RecordedProfile::Doubt;
    }
    let ours = |p: &std::path::Path| {
        p.file_name()
            .map(|n| {
                let name = n.to_string_lossy();
                let mut parts = match name.strip_prefix("gladius-") {
                    Some(rest) => rest.split('-'),
                    None => return false,
                };
                let (pid, millis, n) = match (parts.next(), parts.next(), parts.next()) {
                    (Some(a), Some(b), Some(c)) => (a, b, c),
                    _ => return false,
                };
                if parts.next().is_some() {
                    return false;
                }
                let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
                digits(pid) && digits(millis) && digits(n)
            })
            .unwrap_or(false)
    };
    let root = std::env::temp_dir();
    if std::fs::symlink_metadata(path).is_err() {
        return if path.parent() == Some(root.as_path()) && ours(path) {
            RecordedProfile::Absent
        } else {
            RecordedProfile::Doubt
        };
    }
    let canon = match std::fs::canonicalize(path) {
        Ok(c) => c,
        Err(_) => return RecordedProfile::Doubt,
    };
    let canon_root = match std::fs::canonicalize(&root) {
        Ok(r) => r,
        Err(_) => return RecordedProfile::Doubt,
    };
    if canon.parent() != Some(canon_root.as_path()) || !canon.is_dir() || !ours(&canon) {
        return RecordedProfile::Doubt;
    }
    RecordedProfile::Present(canon)
}

async fn sweep_stale_records() {
    let rd = match std::fs::read_dir(std::env::temp_dir()) {
        Ok(r) => r,
        Err(_) => return,
    };
    for e in rd.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        let owner: u32 = match name
            .strip_prefix("gladius-")
            .and_then(|r| r.strip_suffix(".json"))
            .and_then(|p| p.parse().ok())
        {
            Some(p) => p,
            None => continue,
        };
        if owner == std::process::id() || owner_alive(owner) {
            continue;
        }
        let text = match std::fs::read_to_string(e.path()) {
            Ok(t) => t,
            Err(_) => continue,
        };
        let rec: Value = match serde_json::from_str(&text) {
            Ok(v) => v,
            Err(_) => continue,
        };
        let engine_pid = rec
            .get("enginePid")
            .and_then(|v| v.as_u64())
            .filter(|p| *p > 0 && *p <= u32::MAX as u64)
            .map(|p| p as u32);
        let recorded = rec
            .get("profileDir")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string());
        let profile = match recorded.as_deref().map(recorded_profile) {
            Some(RecordedProfile::Present(p)) => p,
            Some(RecordedProfile::Absent) => {
                let _ = std::fs::remove_file(e.path());
                continue;
            }
            _ => continue,
        };
        let ep = match engine_pid {
            Some(ep) => ep,
            None => continue,
        };
        if !owner_alive(ep) {
            let _ = std::fs::remove_file(e.path());
            continue;
        }
        let ours = recorded
            .as_deref()
            .map(|dir| {
                process_cmdline(ep)
                    .map(|cl| cmdline_names_profile(&cl, dir))
                    .unwrap_or(false)
            })
            .unwrap_or(false);
        if !ours {
            continue;
        }
        debug_eprintln!(
            "[gladius] sweep: terminating job-less orphan pid {ep} recorded by dead server {owner}"
        );
        kill_tree_bounded(ep).await;
        if let Err(err) = sweep_profile_dir(&profile).await {
            debug_eprintln!("[gladius] sweep: {err}");
            continue;
        }
        let _ = std::fs::remove_file(e.path());
    }
}

#[cfg(windows)]
fn process_cmdline(pid: u32) -> Option<String> {
    use std::os::windows::process::CommandExt;
    let mut cmd = std::process::Command::new("powershell");
    cmd.args([
        "-NoProfile",
        "-NonInteractive",
        "-Command",
        &format!("(Get-CimInstance Win32_Process -Filter \"ProcessId={pid}\").CommandLine"),
    ])
    .stdin(Stdio::null())
    .stdout(Stdio::piped())
    .stderr(Stdio::null())
    .creation_flags(0x08000000);
    let mut child = cmd.spawn().ok()?;
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) if Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(25));
            }
            _ => {
                let _ = child.kill();
                return None;
            }
        }
    }
    let mut out = String::new();
    use std::io::Read;
    child.stdout.take()?.read_to_string(&mut out).ok()?;
    let t = out.trim().to_string();
    if t.is_empty() {
        None
    } else {
        Some(t)
    }
}

#[cfg(not(windows))]
fn process_cmdline(_pid: u32) -> Option<String> {
    None
}

fn cmdline_names_profile(cl: &str, dir: &str) -> bool {
    let want = profile_arg(dir);
    if want.is_empty() {
        return false;
    }
    let mut tokens: Vec<String> = Vec::new();
    let mut token = String::new();
    let mut quoted = false;
    for c in cl.chars() {
        match c {
            '"' => quoted = !quoted,
            c if c.is_whitespace() && !quoted => {
                if !token.is_empty() {
                    tokens.push(std::mem::take(&mut token));
                }
            }
            c => token.push(c),
        }
    }
    if quoted {
        return false;
    }
    if !token.is_empty() {
        tokens.push(token);
    }
    tokens
        .iter()
        .any(|t| match t.strip_prefix("--user-data-dir=") {
            Some(v) => profile_arg(v) == want,
            None => false,
        })
}

fn profile_arg(v: &str) -> String {
    let v = v.trim().trim_matches('"').replace('/', "\\");
    v.trim_end_matches(|c: char| c == '\\' || c.is_whitespace())
        .to_string()
}

fn profile_owner_pids(name: &str) -> Vec<u32> {
    let rest = match name.strip_prefix("gladius-") {
        Some(r) => r,
        None => return Vec::new(),
    };
    if let Some(pid) = rest
        .split('-')
        .next()
        .and_then(|p| p.parse::<u32>().ok())
        .filter(|p| *p > 0)
    {
        return vec![pid];
    }
    let mut pids: Vec<u32> = rest
        .split('-')
        .filter_map(|p| p.parse::<u32>().ok())
        .filter(|p| *p > 0)
        .collect();
    pids.sort_unstable();
    pids.dedup();
    pids
}

fn sweep_stale_profiles() {
    let rd = match std::fs::read_dir(std::env::temp_dir()) {
        Ok(r) => r,
        Err(_) => return,
    };
    for e in rd.flatten() {
        if e.file_type().map(|t| t.is_symlink()).unwrap_or(true) {
            continue;
        }
        let name = e.file_name().to_string_lossy().into_owned();
        let pids = profile_owner_pids(&name);
        if pids.is_empty()
            || pids.contains(&std::process::id())
            || pids.iter().any(|&p| owner_alive(p))
        {
            continue;
        }
        debug_eprintln!(
            "[gladius] sweep: removing stale profile {}",
            e.path().display()
        );
        let _ = std::fs::remove_dir_all(e.path());
    }
}

#[cfg(windows)]
fn owner_alive(pid: u32) -> bool {
    job::process_alive(pid)
}

#[cfg(not(windows))]
fn owner_alive(_pid: u32) -> bool {
    true
}

#[cfg(windows)]
fn kill_tree(pid: u32) {
    let mut cmd = std::process::Command::new("taskkill");
    cmd.args(["/PID", &pid.to_string(), "/T", "/F"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x08000000);
    }
    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => {
            err_eprintln!(
                "EKILL",
                "[gladius] kill_tree: spawn taskkill for pid {pid} failed: {e}"
            );
            return;
        }
    };
    let start = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                if !status.success() {
                    debug_eprintln!("[gladius] kill_tree: taskkill for pid {pid} exited: {status}");
                }
                return;
            }
            Ok(None) => {
                if start.elapsed() >= Duration::from_secs(5) {
                    err_eprintln!("EKILL", 
                        "[gladius] kill_tree: taskkill for pid {pid} timed out after 5s (bounded); giving up"
                    );
                    let _ = child.kill();
                    return;
                }
                std::thread::sleep(Duration::from_millis(50));
            }
            Err(e) => {
                err_eprintln!(
                    "EKILL",
                    "[gladius] kill_tree: try_wait for pid {pid} failed: {e}"
                );
                return;
            }
        }
    }
}

#[cfg(windows)]
async fn kill_tree_bounded(pid: u32) {
    let mut cmd = tokio::process::Command::new("taskkill");
    cmd.args(["/PID", &pid.to_string(), "/T", "/F"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(0x08000000);
    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => {
            err_eprintln!(
                "EKILL",
                "[gladius] kill_tree: spawn taskkill for pid {pid} failed: {e}"
            );
            return;
        }
    };
    match tokio::time::timeout(Duration::from_secs(5), child.wait()).await {
        Ok(Ok(status)) => {
            if !status.success() {
                debug_eprintln!("[gladius] kill_tree: taskkill for pid {pid} exited: {status}");
            }
        }
        Ok(Err(e)) => {
            err_eprintln!(
                "EKILL",
                "[gladius] kill_tree: wait for pid {pid} failed: {e}"
            );
        }
        Err(_) => {
            err_eprintln!("EKILL", 
                "[gladius] kill_tree: taskkill for pid {pid} timed out after 5s (bounded); giving up"
            );
            let _ = child.start_kill();
        }
    }
}

#[cfg(not(windows))]
fn kill_tree(_pid: u32) {}

#[cfg(not(windows))]
async fn kill_tree_bounded(_pid: u32) {}

#[cfg(windows)]
mod job {
    use std::os::windows::io::{FromRawHandle, OwnedHandle, RawHandle};

    const JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE: u32 = 0x2000;
    const JOB_OBJECT_EXTENDED_LIMIT_INFORMATION: u32 = 9;
    const PROCESS_QUERY_LIMITED_INFORMATION: u32 = 0x1000;
    const ERROR_INVALID_PARAMETER: u32 = 87;

    #[repr(C)]
    #[derive(Default)]
    struct BasicLimits {
        per_process_user_time_limit: i64,
        per_job_user_time_limit: i64,
        limit_flags: u32,
        minimum_working_set_size: usize,
        maximum_working_set_size: usize,
        active_process_limit: u32,
        affinity: usize,
        priority_class: u32,
        scheduling_class: u32,
    }

    #[repr(C)]
    #[derive(Default)]
    struct IoCounters {
        read_operation_count: u64,
        write_operation_count: u64,
        other_operation_count: u64,
        read_transfer_count: u64,
        write_transfer_count: u64,
        other_transfer_count: u64,
    }

    #[repr(C)]
    #[derive(Default)]
    struct ExtendedLimits {
        basic: BasicLimits,
        io: IoCounters,
        process_memory_limit: usize,
        job_memory_limit: usize,
        peak_process_memory_used: usize,
        peak_job_memory_used: usize,
    }

    extern "system" {
        fn CreateJobObjectW(attrs: *const std::ffi::c_void, name: *const u16) -> RawHandle;
        fn SetInformationJobObject(
            job: RawHandle,
            class: u32,
            info: *const std::ffi::c_void,
            len: u32,
        ) -> i32;
        fn AssignProcessToJobObject(job: RawHandle, process: RawHandle) -> i32;
        fn CloseHandle(handle: RawHandle) -> i32;
        fn OpenProcess(access: u32, inherit: i32, pid: u32) -> RawHandle;
        fn GetExitCodeProcess(process: RawHandle, code: *mut u32) -> i32;
        fn GetLastError() -> u32;
    }

    pub(super) fn arm(child: &tokio::process::Child) -> Option<OwnedHandle> {
        unsafe {
            let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
            if job.is_null() {
                debug_eprintln!("[gladius] job: CreateJobObjectW failed, no hard-kill cover");
                return None;
            }
            let mut info = ExtendedLimits::default();
            info.basic.limit_flags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            let ok = SetInformationJobObject(
                job,
                JOB_OBJECT_EXTENDED_LIMIT_INFORMATION,
                &info as *const _ as *const std::ffi::c_void,
                std::mem::size_of::<ExtendedLimits>() as u32,
            );
            if ok == 0 {
                CloseHandle(job);
                debug_eprintln!(
                    "[gladius] job: SetInformationJobObject failed, no hard-kill cover"
                );
                return None;
            }
            let proc = match child.raw_handle() {
                Some(h) => h as RawHandle,
                None => {
                    CloseHandle(job);
                    debug_eprintln!("[gladius] job: child has no handle, no hard-kill cover");
                    return None;
                }
            };
            if AssignProcessToJobObject(job, proc) == 0 {
                CloseHandle(job);
                debug_eprintln!(
                    "[gladius] job: AssignProcessToJobObject failed, no hard-kill cover"
                );
                return None;
            }
            debug_eprintln!("[gladius] job: browser armed with KILL_ON_JOB_CLOSE");
            Some(OwnedHandle::from_raw_handle(job))
        }
    }

    pub(super) fn process_alive(pid: u32) -> bool {
        const STILL_ACTIVE: u32 = 259;
        unsafe {
            let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
            if h.is_null() {
                return GetLastError() != ERROR_INVALID_PARAMETER;
            }
            let mut code: u32 = 0;
            let ok = GetExitCodeProcess(h, &mut code);
            CloseHandle(h);
            if ok == 0 {
                return true;
            }
            code == STILL_ACTIVE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;

    struct TestRig {
        browser: Browser,
        shared: Arc<Shared>,
        tasks: Vec<tokio::task::JoinHandle<()>>,
    }

    async fn rig() -> TestRig {
        let ln = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("loopback bind");
        let port = ln.local_addr().expect("loopback addr").port();
        let srv = tokio::spawn(async move {
            while let Ok((s, _)) = ln.accept().await {
                tokio::spawn(async move {
                    if let Ok(mut ws) = tokio_tungstenite::accept_async(s).await {
                        while ws.next().await.is_some() {}
                    }
                });
            }
        });
        let url = format!("ws://127.0.0.1:{port}/");
        let (ws, _) = tokio_tungstenite::connect_async(&url)
            .await
            .expect("ws connect");
        let (sink, stream) = ws.split();
        let shared = new_shared(sink, no_excluded_contexts());
        let reader = tokio::spawn(reader_loop(stream, shared.clone()));
        let mut std_cmd = std::process::Command::new("powershell");
        std_cmd
            .args([
                "-NoProfile",
                "-NonInteractive",
                "-Command",
                "Start-Sleep -Seconds 120",
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            std_cmd.creation_flags(0x08000000);
        }
        let child = Command::from(std_cmd).spawn().expect("spawn sleeper");
        let pid = child.id().expect("sleeper pid");
        let profile = ProfileDir::create().expect("profile");
        let inner = Inner {
            engine: Engine::Owned {
                _profile: profile,
                _record: None,
                #[cfg(windows)]
                _job: None,
                child: Box::new(child),
                pid,
            },
            shared: shared.clone(),
            reader,
        };
        let browser = Browser {
            id: 0,
            state: AsyncMutex::new(Some(inner)),
            pid: Mutex::new(Some(pid)),
            launch_lock: AsyncMutex::new(()),
            respawn_used: AtomicBool::new(false),
            refs: AsyncMutex::new(HashMap::new()),
            snap_url: AsyncMutex::new(String::new()),
            ref_seq: AtomicUsize::new(0),
            snap_seq: AtomicUsize::new(1),
            snap_cache: AsyncMutex::new(None),
            ax_hash: AsyncMutex::new(None),
            snapshot_lock: AsyncMutex::new(()),
            excluded_contexts: no_excluded_contexts(),
            generation: AtomicU64::new(0),
        };
        TestRig {
            browser,
            shared,
            tasks: vec![srv],
        }
    }

    impl TestRig {
        async fn shutdown(self) {
            let TestRig { browser, tasks, .. } = self;
            let _ = browser.close().await;
            for t in tasks {
                t.abort();
            }
        }
    }

    struct RecordingRig {
        browser: Browser,
        sent: Arc<std::sync::Mutex<Vec<Value>>>,
        tasks: Vec<tokio::task::JoinHandle<()>>,
    }

    async fn recording_rig() -> RecordingRig {
        let ln = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("loopback bind");
        let port = ln.local_addr().expect("loopback addr").port();
        let sent: Arc<std::sync::Mutex<Vec<Value>>> = Arc::new(std::sync::Mutex::new(Vec::new()));
        let rec = sent.clone();
        let srv = tokio::spawn(async move {
            while let Ok((s, _)) = ln.accept().await {
                let rec = rec.clone();
                tokio::spawn(async move {
                    let Ok(mut ws) = tokio_tungstenite::accept_async(s).await else {
                        return;
                    };
                    while let Some(Ok(msg)) = ws.next().await {
                        let Message::Text(txt) = msg else { continue };
                        let v: Value = serde_json::from_str(txt.as_str()).unwrap_or(Value::Null);
                        let method = v.get("method").and_then(|m| m.as_str()).unwrap_or("");
                        if method == "Input.dispatchMouseEvent" || method == "Target.createTarget" {
                            rec.lock().unwrap().push(json!({
                                "method": method,
                                "params": v.get("params").cloned().unwrap_or(Value::Null)}));
                        }
                        if method == "Target.createTarget" {
                            let reply = json!({
                                "id": v.get("id").cloned().unwrap_or(Value::Null),
                                "error": {"code": -32602, "message":
                                    "Invalid parameters: Failed to deserialize params.background - BINDINGS: boolean value expected"}});
                            if ws
                                .send(Message::Text(reply.to_string().into()))
                                .await
                                .is_err()
                            {
                                return;
                            }
                            continue;
                        }
                        let result = match method {
                            "Target.getTargets" => json!({"targetInfos": [
                                {"targetId": "T1", "type": "page", "url": "about:blank"}]}),
                            "Target.attachToTarget" => json!({"sessionId": "S1"}),
                            _ => json!({}),
                        };
                        let reply = json!({"id": v.get("id").cloned().unwrap_or(Value::Null),
                                           "result": result});
                        if ws
                            .send(Message::Text(reply.to_string().into()))
                            .await
                            .is_err()
                        {
                            return;
                        }
                    }
                });
            }
        });
        let url = format!("ws://127.0.0.1:{port}/");
        let (ws, _) = tokio_tungstenite::connect_async(&url)
            .await
            .expect("ws connect");
        let (sink, stream) = ws.split();
        let shared = new_shared(sink, no_excluded_contexts());
        let reader = tokio::spawn(reader_loop(stream, shared.clone()));
        let mut std_cmd = std::process::Command::new("powershell");
        std_cmd
            .args([
                "-NoProfile",
                "-NonInteractive",
                "-Command",
                "Start-Sleep -Seconds 120",
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            std_cmd.creation_flags(0x08000000);
        }
        let child = Command::from(std_cmd).spawn().expect("spawn sleeper");
        let pid = child.id().expect("sleeper pid");
        let profile = ProfileDir::create().expect("profile");
        let inner = Inner {
            engine: Engine::Owned {
                _profile: profile,
                _record: None,
                #[cfg(windows)]
                _job: None,
                child: Box::new(child),
                pid,
            },
            shared: shared.clone(),
            reader,
        };
        let browser = Browser {
            id: 0,
            state: AsyncMutex::new(Some(inner)),
            pid: Mutex::new(Some(pid)),
            launch_lock: AsyncMutex::new(()),
            respawn_used: AtomicBool::new(false),
            refs: AsyncMutex::new(HashMap::new()),
            snap_url: AsyncMutex::new(String::new()),
            ref_seq: AtomicUsize::new(0),
            snap_seq: AtomicUsize::new(1),
            snap_cache: AsyncMutex::new(None),
            ax_hash: AsyncMutex::new(None),
            snapshot_lock: AsyncMutex::new(()),
            excluded_contexts: no_excluded_contexts(),
            generation: AtomicU64::new(0),
        };
        RecordingRig {
            browser,
            sent,
            tasks: vec![srv],
        }
    }

    impl RecordingRig {
        fn mouse_types(&self) -> Vec<String> {
            self.sent
                .lock()
                .unwrap()
                .iter()
                .filter_map(|e| {
                    e.pointer("/params/type")
                        .and_then(|t| t.as_str())
                        .map(|s| s.to_string())
                })
                .collect()
        }

        async fn shutdown(self) {
            let RecordingRig { browser, tasks, .. } = self;
            let _ = browser.close().await;
            for t in tasks {
                t.abort();
            }
        }
    }

    #[test]
    fn profile_owner_pids_covers_owned_and_tagged_names() {
        assert_eq!(
            profile_owner_pids("gladius-1234-1794985464252-0"),
            vec![1234]
        );
        assert_eq!(
            profile_owner_pids("gladius-aa-12096-1794985464252"),
            vec![12096]
        );
        assert_eq!(
            profile_owner_pids("gladius-ext-attach-14328-1794989418116"),
            vec![14328]
        );
        assert_eq!(
            profile_owner_pids("gladius-fix-a-arg-match-10372"),
            vec![10372]
        );
        assert!(profile_owner_pids("gladius-repro-0.8.0").is_empty());
        assert!(profile_owner_pids("not-gladius-12096").is_empty());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn click_sends_no_mouse_moved_unless_hover_first() {
        let rig = recording_rig().await;

        rig.browser
            .mouse_click(100.5, 200.25, false)
            .await
            .expect("default click dispatches");
        assert_eq!(
            rig.mouse_types(),
            vec!["mousePressed".to_string(), "mouseReleased".to_string()],
            "default click: press + release only, zero mouseMoved"
        );
        {
            let sent = rig.sent.lock().unwrap();
            assert_eq!(
                sent[0].pointer("/params/x").and_then(|v| v.as_f64()),
                Some(100.5)
            );
            assert_eq!(
                sent[0].pointer("/params/y").and_then(|v| v.as_f64()),
                Some(200.25)
            );
            assert_eq!(
                sent[1].pointer("/params/x").and_then(|v| v.as_f64()),
                Some(100.5)
            );
        }

        rig.sent.lock().unwrap().clear();
        rig.browser
            .mouse_click(7.0, 8.0, true)
            .await
            .expect("hover-first click dispatches");
        assert_eq!(
            rig.mouse_types(),
            vec![
                "mouseMoved".to_string(),
                "mousePressed".to_string(),
                "mouseReleased".to_string()
            ],
            "hoverFirst:true sends exactly one mouseMoved, then press + release"
        );
        {
            let sent = rig.sent.lock().unwrap();
            assert_eq!(
                sent[0].pointer("/params/type").and_then(|v| v.as_str()),
                Some("mouseMoved")
            );
            assert_eq!(
                sent[0].pointer("/params/x").and_then(|v| v.as_f64()),
                Some(7.0)
            );
            assert_eq!(
                sent[0].pointer("/params/y").and_then(|v| v.as_f64()),
                Some(8.0)
            );
        }

        rig.shutdown().await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn scratch_target_refuses_foreground_fallback() {
        let rig = recording_rig().await;
        let opts = crate::visual::DiffOpts::default();
        let env =
            match crate::visual::png_diff(&rig.browser, b"not-a-png", b"not-a-png", &opts).await {
                Ok(_) => panic!("a rejected background parameter must not create a target"),
                Err(e) => e.envelope(),
            };
        let prose = env
            .pointer("/content/0/text")
            .and_then(|t| t.as_str())
            .unwrap_or("");
        assert!(
            prose.contains("scratch_background_unsupported"),
            "typed refusal prose: {env}"
        );
        assert_eq!(
            env.pointer("/structuredContent/code"),
            Some(&json!("scratch_background_unsupported")),
            "typed code: {env}"
        );
        let calls: Vec<(String, Value)> = rig
            .sent
            .lock()
            .unwrap()
            .iter()
            .map(|e| {
                (
                    e.get("method")
                        .and_then(|m| m.as_str())
                        .unwrap_or("")
                        .to_string(),
                    e.pointer("/params").cloned().unwrap_or(Value::Null),
                )
            })
            .collect();
        let created: Vec<&(String, Value)> = calls
            .iter()
            .filter(|(m, _)| m == "Target.createTarget")
            .collect();
        assert_eq!(
            created.len(),
            1,
            "exactly one createTarget attempt, no foreground retry: {calls:?}"
        );
        assert_eq!(
            created[0].1.get("background"),
            Some(&json!(true)),
            "the attempt carried background:true: {calls:?}"
        );
        assert!(
            !calls.iter().any(|(m, _)| m == "Target.attachToTarget"),
            "no target was created, so nothing was attached: {calls:?}"
        );
        assert!(
            !calls.iter().any(|(m, _)| m == "Target.closeTarget"),
            "no target was created, so nothing needed closing: {calls:?}"
        );
        rig.shutdown().await;
    }

    fn drain_count(v: &Value) -> usize {
        v.get("messages")
            .and_then(|m| m.as_array())
            .map(|a| a.len())
            .unwrap_or(0)
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn send_raw_cleans_pending_on_timeout() {
        let rig = rig().await;
        let r = send_raw_with_timeout(
            &rig.shared,
            "Page.enable",
            json!({}),
            None,
            Duration::from_millis(100),
        )
        .await;
        assert!(r.is_err(), "black hole never answers: {r:?}");
        assert!(
            rig.shared.pending.lock().unwrap().is_empty(),
            "pending map leaked the timed-out call"
        );
        rig.shutdown().await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn clipped_call_leaves_no_pending_entry() {
        let rig = rig().await;
        let clipped = tokio::time::timeout(
            Duration::from_millis(50),
            send_raw_with_timeout(
                &rig.shared,
                "Page.enable",
                json!({}),
                None,
                Duration::from_secs(30),
            ),
        )
        .await;
        assert!(clipped.is_err(), "the outer clip must fire: {clipped:?}");
        assert!(
            rig.shared.pending.lock().unwrap().is_empty(),
            "a dropped call leaked its pending entry"
        );
        rig.shutdown().await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn cdp_timeout_names_method_budget_and_recovery() {
        let rig = rig().await;
        let err = send_raw_with_timeout(
            &rig.shared,
            "Page.enable",
            json!({}),
            None,
            Duration::from_millis(100),
        )
        .await
        .expect_err("the black-hole peer never answers");
        assert!(err.contains("Page.enable"), "method must be named: {err}");
        assert!(err.contains("100ms"), "budget must be named: {err}");
        assert!(
            err.to_ascii_lowercase().contains("retry"),
            "recovery must be named: {err}"
        );
        rig.shutdown().await;
    }

    #[test]
    fn session_death_class_covers_gone_and_ambiguous_only() {
        for e in [
            "cdp error: {\"code\":-32001,\"message\":\"Session with given id not found\"}",
            "SESSION WITH GIVEN ID NOT FOUND",
            "cdp error: {\"message\":\"No session with given id\"}",
            "cdp error: Cannot find context with specified id",
            "cdp error: {\"message\":\"Target closed.\"}",
            "cdp error: {\"message\":\"Execution context was destroyed.\"}",
        ] {
            assert!(is_session_death(e), "must invalidate on: {e}");
        }
        for e in [
            "ws send: broken pipe",
            "cdp: response timeout",
            "cdp: response channel closed",
            "targets: no target with id T9",
        ] {
            assert!(!is_session_death(e), "must not treat as session death: {e}");
        }
    }

    struct ScriptedFake {
        ws_url: String,
        methods: Arc<Mutex<Vec<String>>>,
        event_tx: Arc<Mutex<Option<tokio::sync::mpsc::UnboundedSender<Value>>>>,
        eval_script: Arc<Mutex<std::collections::VecDeque<Value>>>,
        tasks: Vec<tokio::task::JoinHandle<()>>,
    }

    async fn scripted_fake(first_error: Option<String>) -> ScriptedFake {
        let methods = Arc::new(Mutex::new(Vec::<String>::new()));
        let pending_err = Arc::new(Mutex::new(first_error));
        let eval_script: Arc<Mutex<std::collections::VecDeque<Value>>> =
            Arc::new(Mutex::new(std::collections::VecDeque::new()));
        let event_tx: Arc<Mutex<Option<tokio::sync::mpsc::UnboundedSender<Value>>>> =
            Arc::new(Mutex::new(None));
        let sid_ctr = Arc::new(AtomicU64::new(1));
        let ln = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("loopback bind");
        let port = ln.local_addr().expect("loopback addr").port();
        let m = methods.clone();
        let etx = event_tx.clone();
        let escript = eval_script.clone();
        let srv = tokio::spawn(async move {
            while let Ok((s, _)) = ln.accept().await {
                let m = m.clone();
                let pending_err = pending_err.clone();
                let sid_ctr = sid_ctr.clone();
                let etx = etx.clone();
                let escript = escript.clone();
                tokio::spawn(async move {
                    let ws = match tokio_tungstenite::accept_async(s).await {
                        Ok(w) => w,
                        Err(_) => return,
                    };
                    let (mut sink, mut stream) = ws.split();
                    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<Value>();
                    *etx.lock().unwrap() = Some(tx);
                    let escript = escript.clone();
                    loop {
                        tokio::select! {
                            msg = stream.next() => {
                                let Some(msg) = msg else { break };
                                if !handle_fake_msg(msg, &mut sink, &m, &pending_err, &sid_ctr, &escript).await {
                                    break;
                                }
                            }
                            ev = rx.recv() => {
                                match ev {
                                    Some(v) => {
                                        use futures_util::SinkExt;
                                        let _ = sink.send(Message::Text(v.to_string().into())).await;
                                    }
                                    None => break,
                                }
                            }
                        }
                    }
                });
            }
        });
        ScriptedFake {
            ws_url: format!("ws://127.0.0.1:{port}/"),
            methods,
            event_tx,
            eval_script,
            tasks: vec![srv],
        }
    }

    fn script_evals(fake: &ScriptedFake, vals: Vec<bool>) {
        *fake.eval_script.lock().unwrap() = vals.into_iter().map(Value::Bool).collect();
    }

    async fn handle_fake_msg(
        msg: Result<Message, tokio_tungstenite::tungstenite::Error>,
        sink: &mut (impl futures_util::Sink<Message, Error = tokio_tungstenite::tungstenite::Error>
                  + Unpin),
        m: &Arc<Mutex<Vec<String>>>,
        pending_err: &Arc<Mutex<Option<String>>>,
        sid_ctr: &Arc<AtomicU64>,
        escript: &Arc<Mutex<std::collections::VecDeque<Value>>>,
    ) -> bool {
        use futures_util::SinkExt;
        let text = match msg {
            Ok(Message::Text(t)) => t.to_string(),
            Ok(Message::Binary(b)) => String::from_utf8_lossy(&b).into_owned(),
            _ => return true,
        };
        let v: Value = match serde_json::from_str(&text) {
            Ok(v) => v,
            Err(_) => return true,
        };
        let id = match v.get("id").and_then(|i| i.as_u64()) {
            Some(i) => i,
            None => return true,
        };
        let method = v
            .get("method")
            .and_then(|mm| mm.as_str())
            .unwrap_or("")
            .to_string();
        let has_params = v
            .get("params")
            .is_some_and(|p| p.as_object().is_some_and(|o| !o.is_empty()));
        m.lock().unwrap().push(if has_params {
            format!("{method}+params")
        } else {
            method.clone()
        });
        if (method == "Page.enable" || method == "Runtime.evaluate") && has_params {
            let err_msg = pending_err.lock().unwrap().take();
            if let Some(msg) = err_msg {
                let _ = sink
                    .send(Message::Text(
                        json!({"id": id, "error": {"code": -32000, "message": msg}})
                            .to_string()
                            .into(),
                    ))
                    .await;
                return true;
            }
        }
        let result = match method.as_str() {
            "Target.getTargets" => json!({"targetInfos": [
                {"targetId": "T1", "type": "page",
                 "url": "about:blank", "title": "fake"}
            ]}),
            "Target.attachToTarget" => {
                let n = sid_ctr.fetch_add(1, Ordering::SeqCst);
                json!({"sessionId": format!("S{n}")})
            }
            "Runtime.evaluate" => escript
                .lock()
                .unwrap()
                .pop_front()
                .map(|v| json!({"result": {"type": "boolean", "value": v}}))
                .unwrap_or_else(|| json!({"result": {"type": "boolean", "value": false}})),
            _ => json!({}),
        };
        let _ = sink
            .send(Message::Text(
                json!({"id": id, "result": result}).to_string().into(),
            ))
            .await;
        true
    }

    fn probe_enables(fake: &ScriptedFake) -> usize {
        fake.methods
            .lock()
            .unwrap()
            .iter()
            .filter(|mm| mm.as_str() == "Page.enable+params")
            .count()
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn session_death_sends_once_then_recovers() {
        for msg in [
            "Session with given id not found",
            "Cannot find context with specified id",
            "Target closed.",
        ] {
            let fake = scripted_fake(Some(msg.to_string())).await;
            let inner = attach(&fake.ws_url, no_excluded_contexts())
                .await
                .expect("attach over ws");
            let b = wrap_attached(inner);
            let before = probe_enables(&fake);
            let r = b.command("Page.enable", json!({"probe": true}), true).await;
            let e = r.expect_err("session death must surface, never silently resend");
            assert!(
                e.starts_with("stale session: "),
                "typed stale-session error, got: {e}"
            );
            assert!(
                e.contains("may or may not have executed") && !e.contains("not sent"),
                "prose owns the ambiguity, got: {e}"
            );
            assert_eq!(
                probe_enables(&fake) - before,
                1,
                "single send on session death ({msg}): the command went out exactly once"
            );
            assert!(
                b.shared()
                    .await
                    .expect("shared")
                    .session
                    .lock()
                    .await
                    .is_none(),
                "the corpse is invalidated ({msg})"
            );
            let r2 = b.command("Page.enable", json!({"probe": true}), true).await;
            assert!(r2.is_ok(), "next call recovers on a fresh session: {r2:?}");
            b.close().await.expect("detach close");
            for t in fake.tasks {
                t.abort();
            }
        }
    }

    fn probe_evals(fake: &ScriptedFake) -> usize {
        fake.methods
            .lock()
            .unwrap()
            .iter()
            .filter(|mm| mm.as_str() == "Runtime.evaluate+params")
            .count()
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn wait_for_expression_fails_fast_on_stale_session() {
        let fake = scripted_fake(Some("Session with given id not found".to_string())).await;
        let inner = attach(&fake.ws_url, no_excluded_contexts())
            .await
            .expect("attach over ws");
        let b = wrap_attached(inner);
        let t0 = Instant::now();
        let r = b.wait_for_expression("true", Duration::from_secs(10)).await;
        let dt = t0.elapsed();
        let e = r.expect_err("stale session must surface, never poll on");
        assert!(
            e.starts_with("stale session: "),
            "typed stale-session error, got: {e}"
        );
        assert_eq!(
            probe_evals(&fake),
            1,
            "a single eval, no polling on a corpse"
        );
        assert!(
            dt < Duration::from_secs(2),
            "prompt, not budget-burn: took {dt:?}"
        );
        b.close().await.expect("detach close");
        for t in fake.tasks {
            t.abort();
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn wait_for_expression_rejects_truthy_on_replacement_session() {
        let fake = scripted_fake(None).await;
        script_evals(&fake, vec![false, false, false, true]);
        let inner = attach(&fake.ws_url, no_excluded_contexts())
            .await
            .expect("attach over ws");
        let b = wrap_attached(inner);
        let etx = fake.event_tx.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(200)).await;
            if let Some(tx) = etx.lock().unwrap().clone() {
                let _ = tx.send(json!({"method": "Target.detachedFromTarget",
                    "params": {"sessionId": "S1", "targetId": "T1"}}));
            }
        });
        let t0 = Instant::now();
        let r = b.wait_for_expression("true", Duration::from_secs(10)).await;
        let dt = t0.elapsed();
        let e = r.expect_err("truthy on a replacement session must not satisfy the wait");
        assert!(
            e.starts_with("stale session: "),
            "typed stale-session error, got: {e}"
        );
        assert!(
            dt < Duration::from_secs(2),
            "prompt, not budget burn: took {dt:?}"
        );
        b.close().await.expect("detach close");
        for t in fake.tasks {
            t.abort();
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn wait_for_expression_stops_on_mid_wait_detach() {
        let fake = scripted_fake(None).await;
        let inner = attach(&fake.ws_url, no_excluded_contexts())
            .await
            .expect("attach over ws");
        let b = wrap_attached(inner);
        assert!(b.eval("false").await.is_ok(), "session established");
        let etx = fake.event_tx.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(200)).await;
            if let Some(tx) = etx.lock().unwrap().clone() {
                let _ = tx.send(json!({"method": "Target.detachedFromTarget",
                    "params": {"sessionId": "S1", "targetId": "T1"}}));
            }
        });
        let t0 = Instant::now();
        let r = b
            .wait_for_expression("false", Duration::from_secs(10))
            .await;
        let dt = t0.elapsed();
        let e = r.expect_err("mid-wait detach must surface, never migrate");
        assert!(
            e.starts_with("stale session: "),
            "typed stale-session error, got: {e}"
        );
        assert!(
            dt < Duration::from_secs(2),
            "prompt, not budget burn: took {dt:?}"
        );
        b.close().await.expect("detach close");
        for t in fake.tasks {
            t.abort();
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn wait_network_idle_stops_on_dead_session() {
        let fake = scripted_fake(None).await;
        let inner = attach(&fake.ws_url, no_excluded_contexts())
            .await
            .expect("attach over ws");
        let b = wrap_attached(inner);
        assert!(b.eval("1").await.is_ok(), "session established");
        b.shared()
            .await
            .expect("shared")
            .net_inflight
            .lock()
            .await
            .insert("R1-held".to_string());
        let etx = fake.event_tx.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(200)).await;
            if let Some(tx) = etx.lock().unwrap().clone() {
                let _ = tx.send(json!({"method": "Target.detachedFromTarget",
                    "params": {"sessionId": "S1", "targetId": "T1"}}));
            }
        });
        let t0 = Instant::now();
        let mut pinned = None;
        let r = b
            .wait_network_idle(Duration::from_secs(5), Duration::from_secs(10), &mut pinned)
            .await;
        let dt = t0.elapsed();
        let e = r.expect_err("dead session must surface, never burn budget");
        assert!(
            e.starts_with("stale session: "),
            "typed stale-session error, got: {e}"
        );
        assert!(
            dt < Duration::from_secs(2),
            "prompt, not budget burn: took {dt:?}"
        );
        b.close().await.expect("detach close");
        for t in fake.tasks {
            t.abort();
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn wait_for_load_respects_cap_on_dead_peer() {
        let rig = rig().await;
        let t0 = Instant::now();
        rig.browser.wait_for_load(Duration::from_millis(100)).await;
        let dt = t0.elapsed();
        assert!(
            dt < Duration::from_secs(10),
            "soft cap bypassed by unwrapped eval: took {dt:?}"
        );
        rig.shutdown().await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn wait_for_network_idle_honors_budget_when_enable_is_held() {
        let fake = fake_cdp_withholding(&["Network.enable"]).await;
        let inner = attach(&fake.ws_url, no_excluded_contexts())
            .await
            .expect("attach over ws");
        let b = wrap_attached(inner);
        assert!(
            b.eval("1+1").await.is_ok(),
            "session established before the wait"
        );
        let t0 = Instant::now();
        let r = crate::tools::call("wait_for", &json!({"networkIdle": true, "ms": 100}), &b).await;
        let dt = t0.elapsed();
        assert!(r.get("isError").is_some(), "a held enable is not idle: {r}");
        assert_eq!(
            r.get("structuredContent")
                .and_then(|s| s.get("code"))
                .and_then(|c| c.as_str()),
            Some("timeout"),
            "budget exhaustion must be the typed timeout: {r}"
        );
        assert!(
            dt >= Duration::from_millis(90),
            "budget honored, took {dt:?}"
        );
        assert!(dt < Duration::from_secs(3), "budget honored, took {dt:?}");
        assert!(
            b.shared()
                .await
                .expect("shared")
                .pending
                .lock()
                .unwrap()
                .is_empty(),
            "clipped enable left a pending entry behind"
        );
        b.close().await.expect("detach close");
        for t in fake.tasks {
            t.abort();
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn network_enable_follows_session_on_attach() {
        use std::sync::Mutex as StdMutex;
        let enable_sessions = Arc::new(StdMutex::new(Vec::<String>::new()));
        let sid_ctr = Arc::new(AtomicU64::new(1));
        let ln = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("loopback bind");
        let port = ln.local_addr().expect("loopback addr").port();
        let es = enable_sessions.clone();
        let ctr = sid_ctr.clone();
        let srv = tokio::spawn(async move {
            while let Ok((s, _)) = ln.accept().await {
                let es = es.clone();
                let ctr = ctr.clone();
                tokio::spawn(async move {
                    let mut ws = match tokio_tungstenite::accept_async(s).await {
                        Ok(w) => w,
                        Err(_) => return,
                    };
                    while let Some(msg) = ws.next().await {
                        let text = match msg {
                            Ok(Message::Text(t)) => t.to_string(),
                            Ok(Message::Binary(b)) => String::from_utf8_lossy(&b).into_owned(),
                            _ => continue,
                        };
                        let v: Value = match serde_json::from_str(&text) {
                            Ok(v) => v,
                            Err(_) => continue,
                        };
                        let id = match v.get("id").and_then(|i| i.as_u64()) {
                            Some(i) => i,
                            None => continue,
                        };
                        let method = v.get("method").and_then(|m| m.as_str()).unwrap_or("");
                        let sess = v
                            .get("sessionId")
                            .and_then(|s| s.as_str())
                            .unwrap_or("")
                            .to_string();
                        if method == "Network.enable" && !sess.is_empty() {
                            es.lock().unwrap().push(sess);
                        }
                        let result = match method {
                            "Target.getTargets" => json!({"targetInfos": [
                                {"targetId": "T1", "type": "page",
                                 "url": "about:blank", "title": "fake"}
                            ]}),
                            "Target.attachToTarget" => {
                                let n = ctr.fetch_add(1, Ordering::SeqCst);
                                json!({"sessionId": format!("S{n}")})
                            }
                            "Runtime.evaluate" => {
                                json!({"result": {"type": "string", "value": "fake"}})
                            }
                            _ => json!({}),
                        };
                        let _ = ws
                            .send(Message::Text(
                                json!({"id": id, "result": result}).to_string().into(),
                            ))
                            .await;
                    }
                });
            }
        });
        let ws_url = format!("ws://127.0.0.1:{port}/");
        let inner = attach(&ws_url, no_excluded_contexts())
            .await
            .expect("attach over ws");
        let b = wrap_attached(inner);
        b.ensure_network().await.expect("enable on S1");
        let shared = b.shared().await.expect("shared");
        let s1 = shared.session.lock().await.clone().expect("S1 tracked");
        assert_eq!(
            enable_sessions.lock().unwrap().as_slice(),
            std::slice::from_ref(&s1),
            "first enable on the first session"
        );
        shared
            .net_inflight
            .lock()
            .await
            .insert("stale-old-session-id".to_string());
        let s2 = attach_to(&shared, "T2").await.expect("attach T2");
        assert_ne!(s1, s2, "second attach gets a fresh session");
        assert!(
            enable_sessions.lock().unwrap().contains(&s2),
            "FALSE IDLE: Network.enable was not replayed on the new session {s2} (saw {:?})",
            enable_sessions.lock().unwrap()
        );
        assert!(
            shared.net_inflight.lock().await.is_empty(),
            "stale in-flight ids must be cleared on session change"
        );
        b.ensure_network().await.expect("re-ensure on S2");
        assert_eq!(
            enable_sessions.lock().unwrap().len(),
            2,
            "one enable per session, no duplicates: {:?}",
            enable_sessions.lock().unwrap()
        );
        b.close().await.expect("detach close");
        srv.abort();
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn console_drain_is_atomic() {
        const N: u64 = 150;
        let rig = rig().await;
        let done = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let sh = rig.shared.clone();
        let d = done.clone();
        let pusher = tokio::spawn(async move {
            for i in 0..N {
                push_console(
                    &sh,
                    ConsoleMsg {
                        mtype: "log".to_string(),
                        text: format!("tick {i}"),
                        url: String::new(),
                        line: 0,
                        ts: i,
                    },
                )
                .await;
                tokio::task::yield_now().await;
            }
            d.store(true, Ordering::SeqCst);
        });
        let mut returned = 0usize;
        loop {
            let v = rig.browser.console_drain(200).await;
            returned += drain_count(&v);
            if done.load(Ordering::SeqCst) {
                let v = rig.browser.console_drain(200).await;
                returned += drain_count(&v);
                let rest = rig.browser.console_get(200).await;
                assert_eq!(drain_count(&rest), 0, "ring must be empty at the end");
                assert_eq!(
                    returned,
                    N as usize,
                    "atomic drain lost {} of {N} messages",
                    N as usize - returned
                );
                break;
            }
        }
        pusher.await.expect("pusher");
        rig.shutdown().await;
    }

    static ENV_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    struct EnvGuard {
        saved: Vec<(String, Option<String>)>,
    }

    impl EnvGuard {
        fn hold(keys: &[&str]) -> (std::sync::MutexGuard<'static, ()>, EnvGuard) {
            let guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
            let mut saved = Vec::new();
            for k in keys {
                saved.push((k.to_string(), std::env::var(k).ok()));
                std::env::remove_var(k);
            }
            (guard, EnvGuard { saved })
        }
    }

    impl Drop for EnvGuard {
        fn drop(&mut self) {
            for (k, v) in self.saved.drain(..) {
                match v {
                    Some(val) => std::env::set_var(&k, val),
                    None => std::env::remove_var(&k),
                }
            }
        }
    }

    struct FakeCdp {
        ws_url: String,
        detach_seen: Arc<std::sync::atomic::AtomicBool>,
        tasks: Vec<tokio::task::JoinHandle<()>>,
    }

    async fn fake_cdp() -> FakeCdp {
        fake_cdp_withholding(&[]).await
    }

    async fn fake_cdp_withholding(withheld: &[&str]) -> FakeCdp {
        let withheld: Vec<String> = withheld.iter().map(|m| m.to_string()).collect();
        let detach_seen = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let ln = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("loopback bind");
        let port = ln.local_addr().expect("loopback addr").port();
        let flag = detach_seen.clone();
        let srv = tokio::spawn(async move {
            while let Ok((s, _)) = ln.accept().await {
                let flag = flag.clone();
                let withheld = withheld.clone();
                tokio::spawn(async move {
                    let mut ws = match tokio_tungstenite::accept_async(s).await {
                        Ok(w) => w,
                        Err(_) => return,
                    };
                    while let Some(msg) = ws.next().await {
                        let text = match msg {
                            Ok(Message::Text(t)) => t.to_string(),
                            Ok(Message::Binary(b)) => String::from_utf8_lossy(&b).into_owned(),
                            _ => continue,
                        };
                        let v: Value = match serde_json::from_str(&text) {
                            Ok(v) => v,
                            Err(_) => continue,
                        };
                        let id = match v.get("id").and_then(|i| i.as_u64()) {
                            Some(i) => i,
                            None => continue,
                        };
                        let method = v.get("method").and_then(|m| m.as_str()).unwrap_or("");
                        if withheld.iter().any(|w| w == method) {
                            continue;
                        }
                        if method == "Target.detachFromTarget" {
                            flag.store(true, Ordering::SeqCst);
                        }
                        let result = match method {
                            "Target.getTargets" => json!({"targetInfos": [
                                {"targetId": "T1", "type": "page",
                                 "url": "about:blank", "title": "fake"}
                            ]}),
                            "Target.attachToTarget" => json!({"sessionId": "S1"}),
                            "Runtime.evaluate" => {
                                json!({"result": {"type": "string", "value": "fake"}})
                            }
                            _ => json!({}),
                        };
                        let _ = ws
                            .send(Message::Text(
                                json!({"id": id, "result": result}).to_string().into(),
                            ))
                            .await;
                    }
                });
            }
        });
        FakeCdp {
            ws_url: format!("ws://127.0.0.1:{port}/"),
            detach_seen,
            tasks: vec![srv],
        }
    }

    async fn fake_version_http(ws_url: String) -> (String, tokio::task::JoinHandle<()>) {
        let ln = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("loopback bind");
        let port = ln.local_addr().expect("loopback addr").port();
        let h = tokio::spawn(async move {
            loop {
                let (mut s, _) = match ln.accept().await {
                    Ok(x) => x,
                    Err(_) => break,
                };
                let ws_url = ws_url.clone();
                tokio::spawn(async move {
                    use tokio::io::{AsyncReadExt, AsyncWriteExt};
                    let mut buf = vec![0u8; 4096];
                    let mut req = Vec::new();
                    loop {
                        match s.read(&mut buf).await {
                            Ok(0) => return,
                            Ok(n) => {
                                req.extend_from_slice(&buf[..n]);
                                if req.windows(4).any(|w| w == b"\r\n\r\n") || req.len() > 8192 {
                                    break;
                                }
                            }
                            Err(_) => return,
                        }
                    }
                    let body = serde_json::json!({
                        "webSocketDebuggerUrl": ws_url,
                        "Browser": "Fake/1.0",
                    })
                    .to_string();
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\nContent-Type: application/json\r\n\r\n{}",
                        body.len(),
                        body
                    );
                    let _ = s.write_all(resp.as_bytes()).await;
                });
            }
        });
        (format!("http://127.0.0.1:{port}"), h)
    }

    fn wrap_attached(inner: Inner) -> Browser {
        Browser {
            id: 0,
            state: AsyncMutex::new(Some(inner)),
            pid: Mutex::new(None),
            launch_lock: AsyncMutex::new(()),
            respawn_used: AtomicBool::new(false),
            refs: AsyncMutex::new(HashMap::new()),
            snap_url: AsyncMutex::new(String::new()),
            ref_seq: AtomicUsize::new(0),
            snap_seq: AtomicUsize::new(1),
            snap_cache: AsyncMutex::new(None),
            ax_hash: AsyncMutex::new(None),
            snapshot_lock: AsyncMutex::new(()),
            excluded_contexts: no_excluded_contexts(),
            generation: AtomicU64::new(0),
        }
    }

    async fn external_sleeper() -> (u32, tokio::process::Child) {
        let mut std_cmd = std::process::Command::new("powershell");
        std_cmd
            .args([
                "-NoProfile",
                "-NonInteractive",
                "-Command",
                "Start-Sleep -Seconds 120",
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            std_cmd.creation_flags(0x08000000);
        }
        let child = Command::from(std_cmd)
            .spawn()
            .expect("spawn external sleeper");
        let pid = child.id().expect("external sleeper pid");
        (pid, child)
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn attach_over_ws_runs_shared_flow() {
        let fake = fake_cdp().await;
        let inner = attach(&fake.ws_url, no_excluded_contexts())
            .await
            .expect("attach over ws");
        assert!(
            matches!(inner.engine, Engine::Attached { .. }),
            "ws attach must build the attached engine"
        );
        let b = wrap_attached(inner);
        let v = b.eval("1+1").await.expect("eval over attach");
        assert_eq!(v, json!("fake"), "fake engine answers: {v:?}");
        b.close().await.expect("detach close");
        for t in fake.tasks {
            t.abort();
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn attach_over_http_resolves_via_json_version() {
        let fake = fake_cdp().await;
        let (base, http) = fake_version_http(fake.ws_url.clone()).await;
        let inner = attach(&base, no_excluded_contexts())
            .await
            .expect("attach over http");
        match &inner.engine {
            Engine::Attached { cdp_url } => assert_eq!(
                cdp_url, &fake.ws_url,
                "http attach must resolve to the version endpoint url"
            ),
            Engine::Owned { .. } | Engine::OwnedObscura { .. } => {
                panic!("http attach built the owned engine")
            }
        }
        let b = wrap_attached(inner);
        let v = b.eval("1+1").await.expect("eval over http attach");
        assert_eq!(v, json!("fake"), "fake engine answers: {v:?}");
        b.close().await.expect("detach close");
        http.abort();
        for t in fake.tasks {
            t.abort();
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn attached_close_leaves_external_process_alive() {
        let fake = fake_cdp().await;
        let (ext_pid, mut ext_child) = external_sleeper().await;
        let canary = std::env::temp_dir().join(format!("hand-attach-canary-{ext_pid}"));
        std::fs::create_dir_all(&canary).expect("plant canary");
        let inner = attach(&fake.ws_url, no_excluded_contexts())
            .await
            .expect("attach");
        assert!(
            matches!(inner.engine, Engine::Attached { .. }),
            "attach must build the attached engine (which owns no profile by construction)"
        );
        let b = wrap_attached(inner);
        let _ = b.eval("1+1").await.expect("session up");
        b.close().await.expect("detach close");
        assert!(
            fake.detach_seen.load(Ordering::SeqCst),
            "attached close must detach the session we opened"
        );
        match ext_child.try_wait().expect("try_wait external") {
            None => {}
            Some(status) => panic!("external process died on detach: {status}"),
        }
        assert!(
            canary.is_dir(),
            "attached close must never delete anything it did not create"
        );
        std::fs::remove_dir_all(&canary).ok();
        #[cfg(windows)]
        {
            let _ = ext_child.kill().await;
            let _ = tokio::time::timeout(Duration::from_secs(5), ext_child.wait()).await;
        }
        #[cfg(not(windows))]
        {
            let _ = ext_child.kill().await;
        }
        for t in fake.tasks {
            t.abort();
        }
    }

    #[test]
    fn backend_caps_parse_accepts_only_known_values() {
        assert_eq!(parse_backend_caps("render").unwrap(), BackendCaps::Render);
        assert_eq!(
            parse_backend_caps("dom-only").unwrap(),
            BackendCaps::DomOnly
        );
        assert_eq!(
            parse_backend_caps("  DOM-ONLY ").unwrap(),
            BackendCaps::DomOnly
        );
        assert!(parse_backend_caps("").is_err());
        assert!(parse_backend_caps("bogus").is_err());
    }

    #[test]
    fn default_path_is_chromium_render_when_no_env() {
        let (_lock, _env) = EnvGuard::hold(&[
            "GLADIUS_CDP_URL",
            "GLADIUS_BACKEND_CAPS",
            "GLADIUS_CHROMIUM",
            "GLADIUS_CHROMIUM_CACHE",
            "GLADIUS_HEADED",
            "GLADIUS_OBSCURA_EXE",
            "GLADIUS_OBSCURA_CACHE",
        ]);
        assert_eq!(cdp_url_override(), None);
        assert_eq!(backend_caps().unwrap(), BackendCaps::Render);
        assert_eq!(backend_name(), "chromium");
        assert!(!headed_requested());
        let info = backend_info();
        assert_eq!(info.get("backend"), Some(&json!("chromium")));
        assert_eq!(info.get("caps"), Some(&json!("render")));
        assert!(info.get("cdpUrl").is_none());
    }

    #[test]
    fn backend_selection_prefers_attach_then_chromium() {
        let (_lock, _env) = EnvGuard::hold(&[
            "GLADIUS_CDP_URL",
            "GLADIUS_HEADED",
            "GLADIUS_OBSCURA_EXE",
            "GLADIUS_OBSCURA_CACHE",
        ]);
        assert_eq!(backend_name(), "chromium");
        std::env::set_var("GLADIUS_CDP_URL", "ws://127.0.0.1:9/");
        assert_eq!(backend_name(), "external-cdp");
        let info = backend_info();
        assert_eq!(info.get("backend"), Some(&json!("external-cdp")));
        assert_eq!(info.get("cdpUrl"), Some(&json!("ws://127.0.0.1:9/")));
    }

    #[test]
    fn obscura_argv_is_serve_port_only() {
        let argv = obscura_argv(19432);
        assert_eq!(
            argv,
            vec![
                "serve".to_string(),
                "--host".to_string(),
                "127.0.0.1".to_string(),
                "--port".to_string(),
                "19432".to_string()
            ]
        );
        assert_eq!(
            argv.iter().filter(|a| a.as_str() == "--host").count(),
            1,
            "--host exactly once: {argv:?}"
        );
        for forbidden in ["--allow-private-network", "--allow-file-access"] {
            assert!(
                !argv.iter().any(|a| a == forbidden),
                "must never pass {forbidden}: {argv:?}"
            );
        }
        obscura_launch_preflight(&argv).expect("pinned loopback argv must pass preflight");
        assert!(obscura_loopback_bind_proven(&argv));
    }

    #[test]
    fn obscura_backend_precedence_attach_over_obscura_over_chromium() {
        let (_lock, _env) = EnvGuard::hold(&[
            "GLADIUS_CDP_URL",
            "GLADIUS_OBSCURA_EXE",
            "GLADIUS_OBSCURA_CACHE",
        ]);
        assert!(!obscura_selected());
        assert_eq!(backend_name(), "chromium");
        std::env::set_var(
            "GLADIUS_OBSCURA_EXE",
            r"C:\no-such-gladius-dir-xyz\obscura.exe",
        );
        assert!(obscura_selected());
        assert_eq!(backend_name(), "obscura");
        let info = backend_info();
        assert_eq!(info.get("backend"), Some(&json!("obscura")));
        assert!(
            info.get("cdpUrl").is_none(),
            "owned obscura must not claim a cdpUrl: {info}"
        );
        std::env::remove_var("GLADIUS_OBSCURA_EXE");
        std::env::set_var("GLADIUS_OBSCURA_CACHE", r"C:\no-such-gladius-dir-xyz\cache");
        assert_eq!(
            backend_name(),
            "obscura",
            "cache-only opt-in must select obscura"
        );
        std::env::set_var("GLADIUS_CDP_URL", "ws://127.0.0.1:9/");
        assert_eq!(
            backend_name(),
            "external-cdp",
            "attach must beat obscura opt-in"
        );
        let info = backend_info();
        assert_eq!(info.get("backend"), Some(&json!("external-cdp")));
        assert_eq!(info.get("cdpUrl"), Some(&json!("ws://127.0.0.1:9/")));
    }

    #[test]
    fn obscura_resolution_missing_exe_refuses_naming_manifest() {
        let (_lock, _env) = EnvGuard::hold(&[
            "GLADIUS_OBSCURA_EXE",
            "GLADIUS_OBSCURA_CACHE",
            "LOCALAPPDATA",
        ]);
        std::env::set_var(
            "GLADIUS_OBSCURA_EXE",
            r"C:\no-such-gladius-dir-xyz\obscura.exe",
        );
        let e = find_obscura().expect_err("missing explicit exe must fail");
        assert!(
            e.contains(r"C:\no-such-gladius-dir-xyz\obscura.exe"),
            "names the path, got: {e}"
        );
        assert!(
            e.contains("GLADIUS_OBSCURA_EXE"),
            "names the override, got: {e}"
        );
        assert!(
            e.contains("scripts/obscura-manifest.json"),
            "names the manifest, got: {e}"
        );
        let dir =
            std::env::temp_dir().join(format!("gladius-obscura-dir-probe-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("plant dir");
        std::env::set_var("GLADIUS_OBSCURA_EXE", &dir);
        let e_dir = find_obscura().expect_err("directory exe must fail");
        assert!(
            e_dir.contains("GLADIUS_OBSCURA_EXE"),
            "names the override, got: {e_dir}"
        );
        std::fs::remove_dir_all(&dir).ok();
        std::env::set_var("GLADIUS_OBSCURA_EXE", "   ");
        let empty_root = std::env::temp_dir().join("gladius-no-such-obscura-cache-xyz");
        std::env::set_var("GLADIUS_OBSCURA_CACHE", &empty_root);
        let e2 = find_obscura().expect_err("missing cache entry must fail");
        assert!(
            e2.contains("scripts/obscura-manifest.json"),
            "names the manifest, got: {e2}"
        );
        assert!(
            e2.contains(PINNED_OBSCURA_VERSION),
            "names the pin, got: {e2}"
        );
        assert!(
            e2.contains(PINNED_OBSCURA_ZIP_SHORT8),
            "names the zip tag, got: {e2}"
        );
        let scratch = std::env::temp_dir().join(format!(
            "gladius-obscura-cache-probe-{}",
            std::process::id()
        ));
        let exe = scratch
            .join(format!(
                "{PINNED_OBSCURA_VERSION}-{PINNED_OBSCURA_ZIP_SHORT8}"
            ))
            .join(OBSCURA_EXE_NAME);
        std::fs::create_dir_all(exe.parent().expect("exe parent")).expect("plant cache");
        std::fs::write(&exe, b"probe").expect("plant exe");
        std::env::set_var("GLADIUS_OBSCURA_CACHE", &scratch);
        let e_tampered =
            find_obscura().expect_err("tampered planted cache exe must refuse by integrity");
        assert!(
            e_tampered.contains("obscura-manifest.json")
                && (e_tampered.contains("sha256")
                    || e_tampered.contains("pinned")
                    || e_tampered.contains("size")),
            "integrity refusal names the pin: {e_tampered}"
        );
        let here = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("Cargo.toml");
        std::env::set_var("GLADIUS_OBSCURA_EXE", &here);
        let e_unpinned =
            find_obscura().expect_err("Cargo.toml as explicit exe must refuse by integrity");
        assert!(
            e_unpinned.contains("obscura-manifest.json")
                && (e_unpinned.contains("sha256")
                    || e_unpinned.contains("pinned")
                    || e_unpinned.contains("size")),
            "integrity refusal names the pin: {e_unpinned}"
        );
        std::fs::remove_dir_all(&scratch).ok();
    }

    #[test]
    fn obscura_pinned_runtime_matches_manifest() {
        let root = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"));
        let man_text = std::fs::read_to_string(root.join("scripts/obscura-manifest.json"))
            .expect("read obscura-manifest.json");
        let man: Value = serde_json::from_str(&man_text).expect("manifest parses");
        let ver = man
            .get("browser")
            .and_then(|b| b.get("version"))
            .and_then(|v| v.as_str())
            .expect("manifest browser.version");
        let sha = man
            .get("asset")
            .and_then(|a| a.get("sha256"))
            .and_then(|s| s.as_str())
            .expect("manifest asset.sha256");
        assert_eq!(PINNED_OBSCURA_VERSION, ver, "runtime pin drift: version");
        assert_eq!(
            PINNED_OBSCURA_ZIP_SHORT8,
            &sha[..8],
            "runtime pin drift: zip sha8"
        );
    }

    #[test]
    fn obscura_pure_verifier_rejects_size_hash_and_missing_files() {
        let dir = std::env::temp_dir().join(format!(
            "gladius-obscura-verify-probe-{}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).expect("probe dir");
        let f = dir.join("probe.bin");
        std::fs::write(&f, b"probe").expect("plant probe");
        verify_obscura_pin(
            &f,
            "ba9c736f19e7f60b7f6764adb0b7908c0a2b394e09b6c09863528c7f2bc86095",
            5,
        )
        .expect("matching pin must pass");
        let e_size = verify_obscura_pin(
            &f,
            "ba9c736f19e7f60b7f6764adb0b7908c0a2b394e09b6c09863528c7f2bc86095",
            4,
        )
        .expect_err("size mismatch must refuse");
        assert!(
            e_size.contains("size") && e_size.contains("obscura-manifest.json"),
            "{e_size}"
        );
        let e_hash = verify_obscura_pin(
            &f,
            "0000000000000000000000000000000000000000000000000000000000000000",
            5,
        )
        .expect_err("hash mismatch must refuse");
        assert!(
            e_hash.contains("sha256") && e_hash.contains("obscura-manifest.json"),
            "{e_hash}"
        );
        let missing = dir.join("no-such-probe.bin");
        let e_missing = verify_obscura_pin(
            &missing,
            "ba9c736f19e7f60b7f6764adb0b7908c0a2b394e09b6c09863528c7f2bc86095",
            5,
        )
        .expect_err("unreadable file must refuse");
        assert!(e_missing.contains("obscura-manifest.json"), "{e_missing}");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn obscura_preflight_refuses_unproven_and_fabricated_bind_flags() {
        let good = obscura_argv(19432);
        obscura_launch_preflight(&good).expect("pinned space-form --host 127.0.0.1 must pass");
        assert!(obscura_loopback_bind_proven(&good));
        let v = |parts: &[&str]| parts.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let bad: Vec<(&str, Vec<String>)> = vec![
            ("missing --host", v(&["serve", "--port", "19432"])),
            (
                "wildcard host",
                v(&["serve", "--host", "0.0.0.0", "--port", "19432"]),
            ),
            (
                "ipv6 any host",
                v(&["serve", "--host", "::", "--port", "19432"]),
            ),
            (
                "equals form",
                v(&["serve", "--host=127.0.0.1", "--port", "19432"]),
            ),
            (
                "equals wildcard",
                v(&["serve", "--host=0.0.0.0", "--port", "19432"]),
            ),
            (
                "duplicate host",
                v(&[
                    "serve",
                    "--host",
                    "127.0.0.1",
                    "--host",
                    "127.0.0.1",
                    "--port",
                    "19432",
                ]),
            ),
            (
                "host then flag as value",
                v(&["serve", "--host", "--port", "19432"]),
            ),
            (
                "host with no value",
                v(&["serve", "--port", "19432", "--host"]),
            ),
            (
                "private network flag",
                v(&[
                    "serve",
                    "--host",
                    "127.0.0.1",
                    "--allow-private-network",
                    "--port",
                    "19432",
                ]),
            ),
            (
                "file access flag",
                v(&[
                    "serve",
                    "--host",
                    "127.0.0.1",
                    "--allow-file-access",
                    "--port",
                    "19432",
                ]),
            ),
            (
                "space plus equals host",
                v(&[
                    "serve",
                    "--host",
                    "127.0.0.1",
                    "--host=127.0.0.1",
                    "--port",
                    "19432",
                ]),
            ),
            (
                "fabricated bind flag",
                v(&[
                    "serve",
                    "--host=127.0.0.1",
                    "--bind=127.0.0.1",
                    "--port",
                    "19432",
                ]),
            ),
        ];
        for (label, argv) in &bad {
            assert!(
                !obscura_loopback_bind_proven(argv),
                "{label} must not be proven loopback: {argv:?}"
            );
            let e = obscura_launch_preflight(argv)
                .expect_err(&format!("{label} must refuse before spawn"));
            assert!(
                e.contains("loopback"),
                "{label} refusal names loopback: {e}"
            );
        }
    }

    #[test]
    fn obscura_fixtures_pin_bind_evidence() {
        let root = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"));
        let fix = root.join("tests/fixtures/obscura");
        let help =
            std::fs::read_to_string(fix.join("serve-help.txt")).expect("read serve-help fixture");
        let help_norm = help.replace("\r\n", "\n");
        assert!(
            help_norm.contains(OBSCURA_VERIFIED_SERVE_HELP_FRAGMENT),
            "help fixture must carry the exact host fragment"
        );
        let receipt = std::fs::read_to_string(fix.join("listen-receipt.txt"))
            .expect("read listen-receipt fixture");
        assert!(
            receipt.contains(&format!("exe_sha256={OBSCURA_VERIFIED_EXE_SHA256}")),
            "receipt exe sha must equal the pinned obscura.exe sha: {receipt}"
        );
        assert_eq!(
            OBSCURA_VERIFIED_EXE_SHA256,
            obscura_pin_for(OBSCURA_EXE_NAME)
                .expect("pinned obscura.exe")
                .0,
            "verified exe sha must equal the manifest pin"
        );
        assert!(
            receipt.contains("argv=serve --host 127.0.0.1 --port <PORT>"),
            "receipt argv must be the pinned space form: {receipt}"
        );
        let mut listeners = 0usize;
        for line in receipt.lines() {
            if let Some(addr) = line.strip_prefix("listener=") {
                listeners += 1;
                assert!(
                    addr.starts_with("127.0.0.1:<PORT>"),
                    "listener must be loopback only: {line}"
                );
                assert!(
                    !addr.contains("0.0.0.0") && !addr.contains("::"),
                    "listener must not be wildcard: {line}"
                );
            }
        }
        assert_eq!(listeners, 1, "receipt must carry exactly one listener");
        assert!(
            receipt.contains("main_window_handle=0"),
            "receipt must record no main window: {receipt}"
        );
    }

    #[test]
    fn obscura_siblings_missing_or_mismatched_refused() {
        let dir = std::env::temp_dir().join(format!(
            "gladius-obscura-siblings-probe-{}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).expect("probe dir");
        let e = verify_obscura_siblings(&dir).expect_err("missing siblings must refuse");
        assert!(
            e.contains("obscura-manifest.json"),
            "sibling refusal names the manifest: {e}"
        );
        std::fs::write(dir.join("obscura-worker.exe"), b"probe").expect("plant worker");
        let e2 = verify_obscura_siblings(&dir).expect_err("mismatched sibling must refuse");
        assert!(
            e2.contains("obscura-manifest.json"),
            "sibling refusal names the manifest: {e2}"
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn obscura_verified_identity_accepts_unchanged_and_rejects_changed() {
        let dir = std::env::temp_dir().join(format!(
            "gladius-obscura-identity-probe-{}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).expect("probe dir");
        let fpath = dir.join("probe.bin");
        std::fs::write(&fpath, b"probe").expect("plant probe");
        let mut held = std::fs::File::open(&fpath).expect("open probe");
        let identity = capture_obscura_identity(&mut held, &fpath).expect("capture identity");
        assert_eq!(identity.size, 5);
        assert_eq!(
            identity.sha256,
            "ba9c736f19e7f60b7f6764adb0b7908c0a2b394e09b6c09863528c7f2bc86095"
        );
        recheck_obscura_identity(&mut held, &fpath, &identity)
            .expect("unchanged file must pass recheck");
        std::fs::write(&fpath, b"PROBE").expect("mutate same-size content");
        let e_hash = recheck_obscura_identity(&mut held, &fpath, &identity)
            .expect_err("same-size content change must refuse");
        assert!(e_hash.contains("changed"), "{e_hash}");
        std::fs::write(&fpath, b"probe-longer").expect("mutate size");
        let e_size = recheck_obscura_identity(&mut held, &fpath, &identity)
            .expect_err("size change must refuse");
        assert!(e_size.contains("changed"), "{e_size}");
        let other = dir.join("other.bin");
        std::fs::write(&other, b"probe").expect("plant other");
        let mut held2 = std::fs::File::open(&other).expect("open other");
        let identity2 = capture_obscura_identity(&mut held2, &other).expect("capture other");
        recheck_obscura_identity(&mut held2, &other, &identity2)
            .expect("unchanged other file must pass recheck");
        let replacement = dir.join("replacement.bin");
        std::fs::write(&replacement, b"probe").expect("plant replacement");
        std::fs::rename(&replacement, &other).expect("replace path file");
        let e_replaced = recheck_obscura_identity(&mut held2, &other, &identity2)
            .expect_err("replaced path file must refuse despite identical bytes");
        assert!(e_replaced.contains("changed"), "{e_replaced}");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn obscura_explicit_exe_without_siblings_refused() {
        let (_lock, _env) = EnvGuard::hold(&["GLADIUS_OBSCURA_EXE", "GLADIUS_OBSCURA_CACHE"]);
        let dir = std::env::temp_dir().join(format!(
            "gladius-obscura-explicit-sib-{}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).expect("probe dir");
        let exe = dir.join(OBSCURA_EXE_NAME);
        std::fs::write(&exe, b"probe").expect("plant tampered explicit exe");
        std::env::set_var("GLADIUS_OBSCURA_EXE", &exe);
        let e = find_obscura().expect_err("explicit exe without siblings must refuse");
        assert!(
            e.contains("obscura-manifest.json"),
            "explicit refusal names the manifest: {e}"
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn obscura_pin_table_matches_manifest_files() {
        let root = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"));
        let man_text = std::fs::read_to_string(root.join("scripts/obscura-manifest.json"))
            .expect("read obscura-manifest.json");
        let man: Value = serde_json::from_str(&man_text).expect("manifest parses");
        let files = man
            .get("files")
            .and_then(|v| v.as_array())
            .expect("manifest files array");
        assert_eq!(
            OBSCURA_PINNED_FILES.len(),
            files.len(),
            "pin table must cover every manifest file"
        );
        for entry in files {
            let name = entry
                .get("name")
                .and_then(|v| v.as_str())
                .expect("manifest file name");
            let sha = entry
                .get("sha256")
                .and_then(|v| v.as_str())
                .expect("manifest file sha256");
            let size = entry
                .get("size")
                .and_then(|v| v.as_u64())
                .expect("manifest file size");
            assert!(
                OBSCURA_PINNED_FILES.contains(&(name, sha, size)),
                "pin table missing or drifted for {name}"
            );
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    #[allow(clippy::await_holding_lock)]
    async fn headed_request_fails_closed() {
        let (_lock, _env) = EnvGuard::hold(&["GLADIUS_HEADED", "GLADIUS_CDP_URL"]);
        assert!(!headed_requested());
        for off in ["", "   ", "0", "false", "FALSE", "no", "off"] {
            std::env::set_var("GLADIUS_HEADED", off);
            assert!(!headed_requested(), "must mean headless: {off:?}");
        }
        for on in ["1", "true", "TRUE", "yes"] {
            std::env::set_var("GLADIUS_HEADED", on);
            assert!(headed_requested(), "must request headed: {on:?}");
            match launch(no_excluded_contexts()).await {
                Ok(_) => panic!("headed launch must fail for {on:?}"),
                Err(e) => assert!(
                    e.contains("headless-only") && e.contains("not supported"),
                    "headed refusal must be explicit, got: {e}"
                ),
            }
        }
    }

    #[test]
    fn chromium_argv_matches_launch_contract_once_and_no_more() {
        let dir = std::env::temp_dir().join("gladius-argv-probe");
        let argv = chromium_argv(19431, &dir);
        assert!(
            argv.contains(&"--headless".to_string()),
            "bare --headless: {argv:?}"
        );
        assert_eq!(
            argv.last().map(|s| s.as_str()),
            Some("about:blank"),
            "about:blank last: {argv:?}"
        );
        for flag in [
            "--headless",
            "--window-size=1440,900",
            "--no-first-run",
            "--no-default-browser-check",
            "--disable-popup-blocking",
            "--disable-gpu",
            "--mute-audio",
            "--disable-backgrounding-occluded-windows",
            "--disable-renderer-backgrounding",
            "--disable-background-timer-throttling",
            "--site-per-process",
        ] {
            let n = argv.iter().filter(|a| a.as_str() == flag).count();
            assert_eq!(n, 1, "flag {flag} must appear exactly once: {argv:?}");
        }
        let port_flag = "--remote-debugging-port=19431".to_string();
        assert_eq!(
            argv.iter().filter(|a| *a == &port_flag).count(),
            1,
            "explicit debug port once: {argv:?}"
        );
        let profile_flag = format!("--user-data-dir={}", dir.display());
        assert_eq!(
            argv.iter().filter(|a| *a == &profile_flag).count(),
            1,
            "private profile once: {argv:?}"
        );
        let origin_flag = "--remote-allow-origins=http://127.0.0.1:19431".to_string();
        assert_eq!(
            argv.iter().filter(|a| *a == &origin_flag).count(),
            1,
            "explicit loopback origin once: {argv:?}"
        );
        let mut flags: Vec<String> = argv
            .iter()
            .filter(|a| a.starts_with("--"))
            .cloned()
            .collect();
        flags.sort_unstable();
        let mut want = vec![
            "--headless".to_string(),
            "--window-size=1440,900".to_string(),
            "--no-default-browser-check".to_string(),
            "--no-first-run".to_string(),
            "--disable-popup-blocking".to_string(),
            "--disable-gpu".to_string(),
            "--mute-audio".to_string(),
            "--disable-backgrounding-occluded-windows".to_string(),
            "--disable-renderer-backgrounding".to_string(),
            "--disable-background-timer-throttling".to_string(),
            "--site-per-process".to_string(),
            "--remote-allow-origins=http://127.0.0.1:19431".to_string(),
            "--remote-debugging-port=19431".to_string(),
            profile_flag,
        ];
        want.sort_unstable();
        assert_eq!(flags, want, "no extra or duplicated flags: {argv:?}");
        for a in &argv {
            if a.starts_with("--headless") {
                assert_eq!(a, "--headless", "bare headless selector only: {argv:?}");
            }
        }
    }

    #[test]
    fn chromium_resolution_order_and_missing_error() {
        let (_lock, _env) =
            EnvGuard::hold(&["GLADIUS_CHROMIUM", "GLADIUS_CHROMIUM_CACHE", "LOCALAPPDATA"]);
        std::env::set_var(
            "GLADIUS_CHROMIUM",
            r"C:\no-such-gladius-dir-xyz\chrome-headless-shell.exe",
        );
        let e = find_chromium().expect_err("missing engine must fail");
        assert!(
            e.contains("scripts/fetch-chromium.ps1"),
            "names the provision script, got: {e}"
        );
        assert!(
            e.contains("GLADIUS_CHROMIUM"),
            "names the override, got: {e}"
        );
        let here = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("Cargo.toml");
        std::env::set_var("GLADIUS_CHROMIUM", &here);
        assert_eq!(find_chromium().expect("explicit file must win"), here);
        std::env::set_var("GLADIUS_CHROMIUM", "   ");
        let empty_root = std::env::temp_dir().join("gladius-no-such-cache-root-xyz");
        std::env::set_var("GLADIUS_CHROMIUM_CACHE", &empty_root);
        let e2 = find_chromium().expect_err("missing cache entry must fail");
        assert!(
            e2.contains("scripts/fetch-chromium.ps1"),
            "cache miss names the script, got: {e2}"
        );
        assert!(
            e2.contains(PINNED_CHROMIUM_VERSION),
            "cache miss names the pin, got: {e2}"
        );
        let scratch = std::env::temp_dir().join(format!(
            "gladius-chromium-cache-probe-{}",
            std::process::id()
        ));
        let exe = scratch
            .join(format!("{PINNED_CHROMIUM_VERSION}-{PINNED_ZIP_SHORT8}"))
            .join(CHROMIUM_EXE_REL.replace('/', std::path::MAIN_SEPARATOR_STR));
        std::fs::create_dir_all(exe.parent().expect("exe parent")).expect("plant cache");
        std::fs::write(&exe, b"probe").expect("plant exe");
        std::env::set_var("GLADIUS_CHROMIUM_CACHE", &scratch);
        assert_eq!(find_chromium().expect("planted cache must win"), exe);
        std::fs::remove_dir_all(&scratch).ok();
    }

    #[test]
    fn pinned_browser_is_chrome_headless_shell() {
        assert_eq!(
            CHROMIUM_EXE_REL, "chrome-headless-shell-win64/chrome-headless-shell.exe",
            "pinned artifact must be chrome-headless-shell: {CHROMIUM_EXE_REL}"
        );
        let exe_name = std::path::Path::new(CHROMIUM_EXE_REL)
            .file_name()
            .and_then(|s| s.to_str())
            .expect("exe file name");
        assert_eq!(
            exe_name, "chrome-headless-shell.exe",
            "pinned artifact must be chrome-headless-shell.exe, not chrome.exe"
        );
    }

    #[test]
    fn pinned_runtime_matches_manifest() {
        let root = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"));
        let man_text = std::fs::read_to_string(root.join("scripts/chromium-manifest.json"))
            .expect("read chromium-manifest.json");
        let man: Value = serde_json::from_str(&man_text).expect("manifest parses");
        let ver = man
            .get("browser")
            .and_then(|b| b.get("version"))
            .and_then(|v| v.as_str())
            .expect("manifest browser.version");
        let sha = man
            .get("browser")
            .and_then(|b| b.get("asset"))
            .and_then(|a| a.get("sha256"))
            .and_then(|s| s.as_str())
            .expect("manifest browser.asset.sha256");
        let short8 = &sha[..8];
        assert_eq!(
            PINNED_CHROMIUM_VERSION, ver,
            "runtime pin drift: src/browser.rs PINNED_CHROMIUM_VERSION != manifest version"
        );
        assert_eq!(
            PINNED_ZIP_SHORT8, short8,
            "runtime pin drift: src/browser.rs PINNED_ZIP_SHORT8 != manifest sha256[..8]"
        );
        let expected_frag = format!("{ver}-{short8}");
        let probe = std::path::PathBuf::from("/probe-cache")
            .join(format!("{PINNED_CHROMIUM_VERSION}-{PINNED_ZIP_SHORT8}"))
            .join(CHROMIUM_EXE_REL.replace('/', std::path::MAIN_SEPARATOR_STR));
        assert!(
            probe.to_string_lossy().contains(&expected_frag),
            "runtime expected path {probe:?} must carry the manifest pin {expected_frag}"
        );
        let ps1 = std::fs::read_to_string(root.join("scripts/fetch-chromium.ps1"))
            .expect("read fetch-chromium.ps1");
        assert!(
            ps1.contains(&format!("$PinnedVersion = '{ver}'")),
            "fetch-chromium.ps1 pin drift: missing $PinnedVersion = '{ver}'"
        );
        assert!(
            ps1.to_lowercase().contains(&sha.to_lowercase()),
            "fetch-chromium.ps1 pin drift: missing zip sha256 {sha}"
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    #[allow(clippy::await_holding_lock)]
    async fn dom_only_screenshot_refuses_without_image() {
        let (_lock, _env) = EnvGuard::hold(&["GLADIUS_BACKEND_CAPS"]);
        std::env::set_var("GLADIUS_BACKEND_CAPS", "dom-only");
        let b = Browser::new();
        let r = crate::tools::call("screenshot", &json!({}), &b).await;
        assert!(
            r.get("isError").is_some(),
            "dom-only screenshot must be a tool error: {r}"
        );
        let msg = r
            .get("content")
            .and_then(|c| c.get(0))
            .and_then(|c| c.get("text"))
            .and_then(|t| t.as_str())
            .unwrap_or("");
        assert!(
            msg.contains("dom-only"),
            "refusal names the backend, got: {msg}"
        );
        assert!(
            msg.contains("no rendering pipeline"),
            "refusal names the reason, got: {msg}"
        );
        assert!(
            !msg.contains("iVBORw0KGgo"),
            "refusal must never carry image bytes"
        );
        assert!(
            b.snap_url().await.is_empty(),
            "refusal must not touch the browser"
        );
    }

    #[test]
    fn owned_ws_request_accepts_only_our_loopback_port() {
        for url in [
            "ws://127.0.0.1:5555/devtools/browser/x",
            "ws://127.0.0.1:5555/",
            "ws://localhost:5555/devtools/browser/x",
            "ws://LOCALHOST:5555/devtools/browser/x",
            "ws://[::1]:5555/devtools/browser/x",
            "wss://127.0.0.1:5555/devtools/browser/x",
        ] {
            owned_ws_request(5555, url).unwrap_or_else(|e| panic!("must accept {url:?}: {e}"));
        }
        for url in [
            "ws://127.0.0.1:5556/devtools/browser/x",
            "ws://192.168.1.10:5555/devtools/browser/x",
            "ws://192.0.2.1:9000/",
            "http://127.0.0.1:5555/devtools/browser/x",
            "https://127.0.0.1:5555/x",
            "ws://127.0.0.1.evil.com:5555/x",
            "ws://localhost.evil.com:5555/x",
            "ws://localhost.:5555/x",
            "ws://127.0.0.1.:5555/x",
            "ws://127.0.0.1/x",
            "ws://localhost/x",
        ] {
            assert!(owned_ws_request(5555, url).is_err(), "must reject {url:?}");
        }
    }

    #[test]
    fn owned_ws_request_rejects_query_fragment_host_smuggle() {
        let q = "ws://192.0.2.1:9000?@127.0.0.1:5555/";
        let q_err = owned_ws_request(5555, q).expect_err("query smuggle must be rejected");
        debug_eprintln!("owned confinement rejects query-smuggle url {q}: {q_err}");
        let f = "ws://192.0.2.1:9000#@127.0.0.1:5555/";
        let f_err = owned_ws_request(5555, f).expect_err("fragment smuggle must be rejected");
        debug_eprintln!("owned confinement rejects fragment-smuggle url {f}: {f_err}");
    }

    #[test]
    fn startup_remaining_enforces_the_deadline() {
        let deadline = Duration::from_millis(200);
        let got = startup_remaining(Instant::now(), deadline).expect("fresh start has budget");
        assert!(
            !got.is_zero() && got <= deadline,
            "fresh start must yield a live budget, got {got:?}"
        );
        assert!(
            startup_remaining(Instant::now() - Duration::from_secs(60), deadline).is_none(),
            "a long-past start is expired"
        );
        assert!(
            startup_remaining(Instant::now(), Duration::ZERO).is_none(),
            "a zero budget is immediately expired"
        );
        assert!(
            startup_remaining(Instant::now() - deadline, deadline).is_none(),
            "completion AT expiry is late"
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn owned_resolve_confine_rejects_squatter_endpoint() {
        let (base, http) = fake_version_http("ws://192.0.2.1:9000/".to_string()).await;
        let got = resolve_ws_url(&base).await.expect("squatter resolves");
        assert_eq!(got, "ws://192.0.2.1:9000/");
        let port: u16 = base
            .rsplit(':')
            .next()
            .expect("base has a port")
            .parse()
            .expect("base port parses");
        let r = owned_ws_request(port, &got);
        assert!(r.is_err(), "squatter endpoint must be confined, got: {got}");
        http.abort();
        let owned: u16 = 5555;
        for crafted in [
            format!("ws://192.0.2.1:9000?@127.0.0.1:{owned}/"),
            format!("ws://192.0.2.1:9000#@127.0.0.1:{owned}/"),
        ] {
            let (base_c, http_c) = fake_version_http(crafted.clone()).await;
            let got_c = resolve_ws_url(&base_c)
                .await
                .expect("smuggle shape resolves");
            assert_eq!(got_c, crafted, "resolve must pass the URL through");
            let err = owned_ws_request(owned, &got_c).expect_err("smuggle shape must be confined");
            debug_eprintln!("owned resolve+confine rejects squatter url {got_c}: {err}");
            http_c.abort();
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn launch_retry_succeeds_on_third_attempt() {
        let calls = Arc::new(AtomicUsize::new(0));
        let r: Result<&str, String> = retry_attempts(
            OWNED_LAUNCH_ATTEMPTS,
            |e: &String| launch_startup_exit_is_retryable(e),
            || {
                let calls = calls.clone();
                async move {
                    let n = calls.fetch_add(1, Ordering::SeqCst) + 1;
                    if n < OWNED_LAUNCH_ATTEMPTS {
                        Err(format!(
                            "chromium child exited during startup: exit code: {n}"
                        ))
                    } else {
                        Ok("ready")
                    }
                }
            },
        )
        .await;
        assert_eq!(r, Ok("ready"));
        assert_eq!(
            calls.load(Ordering::SeqCst),
            OWNED_LAUNCH_ATTEMPTS,
            "two failures then success must run exactly 3 attempts"
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn launch_retry_non_retryable_surfaces_immediately() {
        assert!(launch_startup_exit_is_retryable(
            "chromium child exited during startup: exit code: 1"
        ));
        for fatal in [
            "owned ws endpoint rejected: port 2 != owned port 1 in ws://127.0.0.1:2/",
            "chromium child wait failed during startup: unknown state",
            "timeout waiting for chromium /json/version on http://127.0.0.1:1: \
             deadline passed with no ready endpoint",
        ] {
            assert!(
                !launch_startup_exit_is_retryable(fatal),
                "must never retry: {fatal}"
            );
        }
        let calls = Arc::new(AtomicUsize::new(0));
        let r: Result<&str, String> = retry_attempts(
            OWNED_LAUNCH_ATTEMPTS,
            |e: &String| launch_startup_exit_is_retryable(e),
            || {
                let calls = calls.clone();
                async move {
                    calls.fetch_add(1, Ordering::SeqCst);
                    Err("owned ws endpoint rejected: port 2 != owned port 1 in \
                         ws://127.0.0.1:2/"
                        .to_string())
                }
            },
        )
        .await;
        assert!(r.is_err(), "confinement rejection must surface");
        assert_eq!(
            calls.load(Ordering::SeqCst),
            1,
            "a non-retryable error must not re-run the attempt"
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn launch_retry_exhaustion_surfaces_last_error() {
        let calls = Arc::new(AtomicUsize::new(0));
        let r: Result<&str, String> = retry_attempts(
            OWNED_LAUNCH_ATTEMPTS,
            |e: &String| launch_startup_exit_is_retryable(e),
            || {
                let calls = calls.clone();
                async move {
                    let n = calls.fetch_add(1, Ordering::SeqCst) + 1;
                    Err(format!(
                        "chromium child exited during startup: exit code: {n}"
                    ))
                }
            },
        )
        .await;
        assert_eq!(
            r,
            Err(format!(
                "chromium child exited during startup: exit code: {OWNED_LAUNCH_ATTEMPTS}"
            ))
        );
        assert_eq!(
            calls.load(Ordering::SeqCst),
            OWNED_LAUNCH_ATTEMPTS,
            "an always-retryable failure must run exactly the bound"
        );
    }
}
