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

/// Ceiling for ONE incoming CDP frame/message. CDP replies are not chat
/// messages: `Accessibility.getFullAXTree` answers a large page in a single
/// frame (measured on chrome-headless-shell 155: 33,622,919 bytes for 20 000
/// list items, ~67 MB for 40 000), and a full-page screenshot's base64 rides
/// the same socket. tungstenite's defaults (16 MiB frame, 64 MiB message)
/// reject such a reply with `Capacity(MessageTooLong)`, tokio-tungstenite
/// fuses the stream on ANY error, and the reader's exit then reports a live
/// engine as dead - so the recovery path reaps a healthy browser because a
/// legitimately large response arrived. The value below is a memory backstop
/// for a process this crate spawned itself, not a protocol rule.
const CDP_MAX_PAYLOAD: usize = 512 << 20;

/// The one WebSocket configuration every CDP connection uses (owned engine
/// and `GLADIUS_CDP_URL` attach alike): the defaults are too small for CDP.
fn cdp_ws_config() -> tokio_tungstenite::tungstenite::protocol::WebSocketConfig {
    tokio_tungstenite::tungstenite::protocol::WebSocketConfig::default()
        .max_message_size(Some(CDP_MAX_PAYLOAD))
        .max_frame_size(Some(CDP_MAX_PAYLOAD))
}

/// A JS dialog the page opened (`alert` / `confirm` / `prompt` /
/// `beforeunload`), recorded when the reader auto-handles it.
#[derive(Clone, Debug)]
pub struct DialogRecord {
    pub dtype: String,
    pub message: String,
    pub url: String,
    /// Policy the record ran under: true when the reader accepted the
    /// dialog, false when it dismissed it. The tool notes report this
    /// verbatim (accepted only when accepted, dismissed when dismissed).
    pub accepted: bool,
}

/// A buffered console message (`console.*` call or uncaught exception),
/// shaped `{type, text, url, line, ts}` for the `console` tool. Kept in a
/// bounded ring (`CONSOLE_CAP`); the reader pushes, tools drain.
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

/// Ring cap for buffered console messages (stated in the `console` tool
/// description so agents can reason about depth).
pub const CONSOLE_CAP: usize = 200;

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// A captured CDP network event, shaped `{requestId,method,url,type,status,
/// mime,finished,failed,errorText,blockedReason,canceled,ts}` for the
/// `network` tool. Kept in a bounded ring (`NET_CAP`); the reader pushes,
/// the tool drains. Empty (and free) until the Network domain is enabled
/// (lazily, on first network use). `blockedReason` and `canceled` are the
/// verbatim `Network.loadingFailed` fields, null when CDP omitted them;
/// folding them into `failed` would lose which one actually fired.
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

/// One `Page.screencastFrame` captured by the reader. `data` is the base64
/// JPEG bytes CDP sent; `metadata_ts` is the frame's monotonic timestamp in
/// seconds (None when CDP omitted it, so the consumer can fall back to a
/// fixed frame rate). The reader ACKs every frame on the event's own session:
/// a screencast left unacknowledged stalls after one frame.
#[derive(Clone, Debug)]
pub(crate) struct ScreencastFrame {
    pub data: String,
    pub metadata_ts: Option<f64>,
    pub session_id: String,
    pub received_ms: u64,
}

/// Ring cap for screencast frames. A 15 s recording at 60 fps is ~900 frames;
/// the cap is a memory backstop, not a frame-rate rule.
pub(crate) const SCREENCAST_CAP: usize = 1200;

/// One navigation's worth of CDP observations, filled by the reader while a
/// `Page.navigate` is in flight. `status`/redirect chain are real network
/// facts; a client-side or non-HTTP navigation produces no Document response
/// and leaves `status` as None (reported as null, never invented).
#[derive(Clone, Debug, Default)]
struct NavObs {
    armed: bool,
    doc_id: Option<String>,
    start_ts: Option<f64>,
    status: Option<i64>,
    response_ts: Option<f64>,
    finish_ts: Option<f64>,
    redirects: Vec<Value>,
    /// The `Network.loadingFailed` payload for this navigation, kept whole
    /// so a failure can name requestId/blockedReason/canceled even when the
    /// ring has no row for the request (domain enabled mid-flight).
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

/// Ring cap for captured network entries (stated in the `network` tool
/// description so agents can reason about depth).
pub const NET_CAP: usize = 500;

/// Default dialog policy: how the reader auto-handles a page JS dialog.
/// `accept` answers confirm/beforeunload (and accepts alert); `prompt_text`
/// is the reply for prompt dialogs when accepting. The page can never wedge:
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
    /// Reader-liveness flag: set when the WS reader loop exits (the engine
    /// connection is gone). `ensure_session` fails fast on it instead of
    /// sending into a dead socket; the cached session/target are cleared at
    /// the same time so nothing reuses them. `Browser::shared` reads it to
    /// relaunch an owned engine once (S2.1).
    dead: AtomicBool,
    /// Does this connection own its engine? True only for an owned launch
    /// (Chromium or Obscura); an engine attached with `GLADIUS_CDP_URL` is never
    /// gladius's to restart, so a transport death there says so instead of
    /// relaunching (S2.1).
    owned: AtomicBool,
    /// Latest auto-handled dialog (drained by each acting tool before it
    /// runs, so a record found afterwards belongs to that action).
    dialog: AsyncMutex<Option<DialogRecord>>,
    /// Load-event plumbing for event-driven waits: bumped + notified on
    /// every `Page.loadEventFired` the reader sees (any session). Waiters
    /// use it as the wake signal with a fine-cadence `readyState` poll as
    /// fallback, so a wait never depends on event delivery alone.
    load_notify: tokio::sync::Notify,
    /// Stable tab index space: targetIds in first-seen (creation) order.
    /// CDP's getTargets order flaps under load (measured: a fresh tab sorted
    /// first on one call, second on the next), so indices must NOT follow
    /// raw CDP order - the opener stays 0, new tabs append.
    tab_order: AsyncMutex<Vec<String>>,
    /// Buffered console messages (bounded ring, `CONSOLE_CAP`). Pushed by
    /// the reader on `Runtime.consoleAPICalled` / `Runtime.exceptionThrown`
    /// / `Log.entryAdded`; drained by the `console` tool. Empty (and free)
    /// when the page is quiet.
    console: AsyncMutex<VecDeque<ConsoleMsg>>,
    /// In-flight CDP network request ids for the `networkIdle` wait. Fed by
    /// the reader on `Network.requestWillBeSent` / `loadingFinished` /
    /// `loadingFailed`; empty (and free) when nothing loads. The Network
    /// domain is enabled LAZILY on the first network-idle wait, so pages
    /// that never ask pay nothing.
    net_inflight: AsyncMutex<HashSet<String>>,
    net_notify: tokio::sync::Notify,
    /// Sessions where the CDP Network domain has been enabled. `Network`
    /// is session-scoped like the viewport override: a later attach (new
    /// tab, re-attach) gets a FRESH session id that has never seen
    /// `Network.enable`, so a connection-wide boolean would leave the new
    /// tab unobserved while `wait_network_idle` still reported idle (a
    /// FALSE idle). Tracking per session lets `ensure_network` enable on
    /// the then-current session and lets `attach_to` replay onto the new
    /// one; the in-flight set is cleared on attach so stale ids from the
    /// old session neither block nor fake the new session's idle.
    net_enabled: AsyncMutex<HashSet<String>>,
    /// Active device-metrics override (`Emulation.setDeviceMetricsOverride`
    /// params), or None when the engine default applies. The override is a
    /// property of the CDP SESSION, not of the connection, so it is
    /// replayed by `attach_to` on every new session (new tab, re-attach):
    /// without the replay a fresh tab would silently revert to the engine
    /// default while the caller still believed the viewport was set.
    viewport: AsyncMutex<Option<Value>>,
    /// Captured network entries (bounded ring, `NET_CAP`). Pushed by the
    /// reader on `Network.requestWillBeSent` / `responseReceived` /
    /// `loadingFinished` / `loadingFailed` once the Network domain is
    /// enabled; drained by the `network` tool. Empty (and free) until then.
    net_log: AsyncMutex<VecDeque<NetEntry>>,
    /// Screencast frames pushed by the reader on `Page.screencastFrame` and
    /// drained by `Browser::screencast_drain` for one bounded recording. The
    /// reader ACKs each frame immediately, so the ring never back-pressures CDP.
    screencast_frames: AsyncMutex<VecDeque<ScreencastFrame>>,
    /// Armed around one `Page.navigate`; the reader stamps the main Document
    /// response, redirect chain and timings here for the `observed` result.
    nav_obs: AsyncMutex<NavObs>,
    /// Download events captured by the reader while
    /// `Browser.setDownloadBehavior({eventsEnabled:true})` is armed. Keyed by
    /// the CDP `guid`; the `browser_download` tool clears this before arming
    /// and waits on `download_notify`, so one call never sees an older
    /// download's events.
    downloads: AsyncMutex<HashMap<String, Value>>,
    download_notify: Arc<tokio::sync::Notify>,
    /// `Fetch.requestPaused` events captured by the reader for row B3's
    /// interception consumer. The full CDP envelope is kept (not just params):
    /// the reply MUST go back on the event's own `sessionId`, and dropping that
    /// field would pause a request for ever. Drained by `CdpSender`.
    fetch_events: AsyncMutex<VecDeque<Value>>,
    fetch_notify: Arc<tokio::sync::Notify>,
    /// Dialog policy applied by the reader when a JS dialog opens
    /// (auto-accept is the default, matching the pre-policy behavior).
    dialog_policy: AsyncMutex<DialogPolicy>,
    /// Sessions opened for non-active targets (worker/page realms reached
    /// via target-scoped `evaluate`). `targetId -> sessionId`, reused across
    /// calls so one target costs one attach. Never the active session: the
    /// tracked page session is untouched by realm-scoped evaluation.
    extra_sessions: AsyncMutex<HashMap<String, String>>,
    /// Capture serialization. A deterministic capture mutates page-visible
    /// state for its duration (device metrics override, emulated media, an
    /// injected freeze stylesheet) and then restores it. Two of them running
    /// at once would interleave those mutations and leave a stale override
    /// or stylesheet behind, and a capture that overlaps a navigation would
    /// restore onto the wrong document. Held for the WHOLE capture, plain or
    /// deterministic, so a plain shot can never observe a half-applied
    /// override either. `Arc<Mutex>` so the guard can be owned (no borrow of
    /// a local Arc).
    capture: Arc<AsyncMutex<()>>,
    /// Isolated browser contexts registered by `crate::contexts`
    /// (`browserContextId -> context name`). A page target in one of these
    /// contexts is NEVER a candidate for the legacy page/tab space: the
    /// legacy `tabs`/`select`/`ensure_session` path must not attach to a
    /// context's page, or two selection models would silently share one
    /// active session. Empty unless a context was created. Shared with
    /// `Browser` so registration never needs a live engine (and survives a
    /// relaunch, which builds a fresh `Shared`).
    excluded_contexts: Arc<Mutex<HashMap<String, String>>>,
}

/// Empty context-exclusion map (the legacy path's default: nothing excluded).
fn no_excluded_contexts() -> Arc<Mutex<HashMap<String, String>>> {
    Arc::new(Mutex::new(HashMap::new()))
}

/// Ownership of the engine behind a connection.
///
/// - `Owned`: hand launched the browser (`chrome-headless-shell`) itself, so its
///   death (or our `close`) means the process and everything it hosted is gone.
/// - `Attached`: hand connected to an engine it did not start (`GLADIUS_CDP_URL`).
///   Losing that connection says nothing about the browser: it may still be
///   running and still hold hand-created contexts. Callers must report that as
///   UNKNOWN, never as "gone".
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

/// Ownership of the engine behind an `Inner` connection.
///
/// - `Owned`: gladius launched the owned Chromium (`chrome-headless-shell`,
///   pinned build resolved by `find_chromium`) itself: child handle, job
///   cover, and one fresh private profile dir created before launch and
///   swept after the tree is reaped. `close()` reaps the whole tree.
/// - `Attached`: gladius connected to an externally started engine via
///   `GLADIUS_CDP_URL` (the external-CDP seam: any compatible engine plugs in
///   here). The engine is NOT ours: `close()` only detaches
///   the CDP session we opened and never kills, never sweeps a profile.
enum Engine {
    Owned {
        child: Box<tokio::process::Child>,
        pid: u32,
        #[cfg(windows)]
        _job: Option<std::os::windows::io::OwnedHandle>,
        /// Owned-launch record (`%TEMP%/gladius-<gladius pid>.json`), written
        /// before readiness and removed when this engine is dropped. It is the
        /// fallback authority for the launch path where job assignment failed:
        /// a hard kill never runs `Drop`, so the file survives for the next
        /// launch to kill-then-sweep from (S2.2).
        _record: Option<PidRecord>,
        /// Private profile dir for this instance (created fresh before
        /// launch; swept deterministically in `close()` after the tree is
        /// reaped, with a bounded retry in `Drop` as fallback). Declared
        /// LAST so Rust drops it LAST: the profile must outlive the child
        /// handle and the job cover, or grandchildren still holding files
        /// would make the sweep fail.
        _profile: ProfileDir,
    },
    /// Owned Obscura: hand reaps only this child; no profile exists to sweep.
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

/// Declared backend capability (`GLADIUS_BACKEND_CAPS`).
///
/// - `Render` (default): a real rendering pipeline exists; `screenshot`
///   returns pixels.
/// - `DomOnly`: no rendering pipeline (DOM/CDP only). Pixel tools must refuse,
///   never fake an image.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum BackendCaps {
    Render,
    DomOnly,
}

/// Parse one `GLADIUS_BACKEND_CAPS` value. Only `render` and `dom-only`
/// (case-insensitive, surrounding whitespace ignored) are accepted.
pub fn parse_backend_caps(s: &str) -> Result<BackendCaps, String> {
    match s.trim().to_ascii_lowercase().as_str() {
        "render" => Ok(BackendCaps::Render),
        "dom-only" => Ok(BackendCaps::DomOnly),
        other => Err(format!(
            "GLADIUS_BACKEND_CAPS: unknown value '{other}' (want 'render' or 'dom-only')"
        )),
    }
}

/// Effective backend capability. Unset/blank means `render` (the current
/// default path is unchanged).
pub fn backend_caps() -> Result<BackendCaps, String> {
    match std::env::var("GLADIUS_BACKEND_CAPS") {
        Ok(v) if !v.trim().is_empty() => parse_backend_caps(&v),
        _ => Ok(BackendCaps::Render),
    }
}

/// Raw `GLADIUS_CDP_URL` override (trimmed, empty means unset).
pub fn cdp_url_override() -> Option<String> {
    std::env::var("GLADIUS_CDP_URL")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

/// Engine name for the initialize response: attach beats the owned Obscura
/// opt-in, which beats the owned `chromium` default.
pub fn backend_name() -> String {
    if cdp_url_override().is_some() {
        "external-cdp".to_string()
    } else if obscura_selected() {
        "obscura".to_string()
    } else {
        "chromium".to_string()
    }
}

/// `(backend, caps)` labels for the initialize response. Never connects:
/// safe on the cold handshake path. An invalid caps value reports
/// `invalid` here; the tool path surfaces the typed error.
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

/// Build the WS `Shared` half from a connected sink. One constructor for
/// both the owned launch path and the attach path, so the session/target
/// flow after the connect (`ensure_session` / `attach_to` / tools) is the
/// SAME code, never a fork.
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

/// Resolve a `GLADIUS_CDP_URL` value to a ws:// endpoint.
///
/// - `ws://` / `wss://` connect directly.
/// - `http://` / `https://` resolve via the documented readiness endpoint
///   `GET <base>/json/version` (`webSocketDebuggerUrl`), so the http path
///   never depends on engine stderr wording.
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

/// Attach to an externally started engine.
/// Connects to the resolved ws endpoint, then reuses the EXISTING
/// session/target flow. Creates no profile, sweeps nothing, owns no pid.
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

/// One issued AX ref: the human label plus the CDP backend node id it was
/// rendered from. The backend id is the identity used at action time
/// (`DOM.resolveNode` + `Runtime.callFunctionOn`), so refs no longer depend
/// on a `data-gladius-ref` attribute and shadow nodes resolve like light DOM.
#[derive(Clone)]
pub struct RefEntry {
    pub label: String,
    pub backend: Option<i64>,
    /// The CDP frameId whose snapshot minted this ref, when it was a
    /// frame-scoped snapshot. `None` means the main frame, which is where every
    /// pre-existing ref lives.
    pub frame: Option<String>,
    /// The child session that owns `backend` (a mapped OOPIF). Backend node ids
    /// are renderer-scoped, so a ref minted in an out-of-process frame must be
    /// resolved there, never on the page session.
    pub session: Option<String>,
}

/// The last rendered snapshot, kept so `snapshot {offset}` can page through
/// the SAME render (identical refs) instead of re-rendering into fresh refs.
#[derive(Clone)]
pub struct SnapshotCache {
    pub id: String,
    pub mode: String,
    pub frame: String,
    /// Which realm the render read: empty for the legacy page, otherwise the
    /// context scope (`context:<name>#<targetId>`). Paging validates it, so a
    /// context render never pages a legacy snapshot or another page's render.
    pub scope: String,
    pub lines: Vec<String>,
    pub text: String,
    pub url: String,
    pub title: String,
    pub nodes: Vec<Value>,
    pub start: usize,
}

/// One page of a named isolated browser context, resolved for an explicit
/// context-scoped tool call. `session` is the child session that reads and
/// evaluates on that page; the legacy page session is untouched.
pub struct ContextPage {
    pub browser_context_id: String,
    pub context: String,
    pub target: String,
    pub session: String,
    pub url: String,
    pub title: String,
}

/// Restores CDP drag interception whenever it goes out of scope. `disable`
/// arms the normal path; a dropped guard (error or cancelled tool call) sends
/// the restore on a detached task so it cannot be skipped by unwinding.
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
    /// Stable identity for this `Browser`. Network interception state lives in
    /// `crate::net`'s registry keyed by this id, so a fresh `Browser` can never
    /// inherit a route from a dropped one whose memory address was reused.
    id: u64,
    state: AsyncMutex<Option<Inner>>,
    pid: Mutex<Option<u32>>,
    /// Serialises launches and recoveries: exactly one task may build an
    /// engine, so two calls racing a dead engine cannot launch two browsers.
    launch_lock: AsyncMutex<()>,
    /// One automatic relaunch per death (S2.1). Set when a dead owned engine
    /// is about to be relaunched, cleared only by a successful launch, so a
    /// browser that dies again immediately cannot be relaunched in a loop.
    respawn_used: AtomicBool,
    refs: AsyncMutex<HashMap<String, RefEntry>>,
    snap_url: AsyncMutex<String>,
    ref_seq: std::sync::atomic::AtomicUsize,
    snap_seq: std::sync::atomic::AtomicUsize,
    snap_cache: AsyncMutex<Option<SnapshotCache>>,
    snapshot_lock: AsyncMutex<()>,
    /// Isolated browser contexts excluded from the legacy page/tab space
    /// (see `Shared::excluded_contexts`). Held here too so registration is
    /// possible before any engine exists and so each new connection inherits
    /// the same set.
    excluded_contexts: Arc<Mutex<HashMap<String, String>>>,
    /// Engine generation: bumped once per successful launch (cold start and
    /// each relaunch). Browser contexts are engine-scoped, so `crate::contexts`
    /// uses it to prove a tracked context belongs to the CURRENT engine instead
    /// of reporting a context from a dead one as alive.
    generation: AtomicU64,
}

/// A cloneable, live-only CDP sender for row B3's background consumer.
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

    /// Drain the paused requests the reader has queued since the last call.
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
            snapshot_lock: AsyncMutex::new(()),
            excluded_contexts: no_excluded_contexts(),
            generation: AtomicU64::new(0),
        }
    }

    /// Stable identity for network-interception state (`crate::net`).
    pub fn id(&self) -> u64 {
        self.id
    }

    /// Engine generation: bumped once per successful launch. Browser contexts
    /// are engine-scoped, so `crate::contexts` compares this to prove a tracked
    /// context still belongs to the live engine.
    pub fn generation(&self) -> u64 {
        self.generation.load(Ordering::SeqCst)
    }

    /// Register an isolated browser context (`crate::contexts`) so its page
    /// targets are never chosen by the legacy tab/selection path. Never
    /// launches or touches the engine: the set lives beside the connection and
    /// is inherited by every relaunch.
    pub fn exclude_browser_context(&self, context_id: &str, name: &str) {
        self.excluded_contexts
            .lock()
            .unwrap()
            .insert(context_id.to_string(), name.to_string());
    }

    /// Forget an excluded context (after its teardown was verified). A context
    /// id is engine-scoped, so unregistering is bookkeeping, never a live
    /// action.
    pub fn include_browser_context(&self, context_id: &str) {
        self.excluded_contexts.lock().unwrap().remove(context_id);
    }

    /// The isolated contexts currently excluded from the legacy space
    /// (`browserContextId -> name`), for diagnostics and tests.
    pub fn excluded_browser_contexts(&self) -> HashMap<String, String> {
        self.excluded_contexts.lock().unwrap().clone()
    }

    /// Is a live engine connection present right now? Never launches: a dead,
    /// closed or never-started engine answers false. Used by callers that must
    /// not turn a shutdown or a dead-engine query into a browser launch.
    pub async fn is_live(&self) -> bool {
        let guard = self.state.lock().await;
        guard
            .as_ref()
            .is_some_and(|inner| !inner.shared.dead.load(Ordering::SeqCst))
    }

    /// Who owns the engine this `Browser` talks to. Decided by the same env
    /// switch `launch()` uses (`GLADIUS_CDP_URL`), so it is answerable without a
    /// live connection — which is exactly when the distinction matters.
    pub fn ownership(&self) -> EngineOwnership {
        if cdp_url_override().is_some() {
            EngineOwnership::Attached
        } else {
            EngineOwnership::Owned
        }
    }

    /// Best-effort reconnect to an ATTACHED engine. Never launches an owned
    /// browser (returns false for one): reconnecting to an explicitly configured
    /// endpoint is a read-side recovery, relaunching a process is not. Two
    /// attempts because the first one reaps the stale connection and the second
    /// opens the new one. Returns whether a live connection now exists.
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

    /// Send one CDP command ONLY when a live connection already exists.
    ///
    /// `None` = no live engine (nothing was sent, nothing launched);
    /// `Some(Ok)` = the reply; `Some(Err)` = the CDP/transport failure. This is
    /// the non-launching sibling of `command`, for teardown, diagnostics and
    /// other paths that must never resurrect an engine as a side effect.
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

    /// A cloneable, live-only CDP sender for row B3's background consumer. It
    /// holds the connection's `Shared` half, not the `Browser`, so the task can
    /// outlive the call that armed interception without keeping the whole
    /// engine handle alive.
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

    /// Send a CDP command on the ACTIVE page session and return the session
    /// used. `Fetch` and `Network` emulation are page-session scoped: a
    /// browser-level send would never pause the page's own `fetch()`.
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

    /// Attach a session to a page of one named isolated browser context. The
    /// legacy `ensure_session` never selects those pages, so context-scoped
    /// interception must attach by `browserContextId` explicitly.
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

    /// Name of the isolated browser context (`crate::contexts`) that owns
    /// `browser_context_id`, or `None` for the default/unknown contexts.
    pub fn isolated_context_name(&self, browser_context_id: &str) -> Option<String> {
        self.excluded_contexts
            .lock()
            .unwrap()
            .get(browser_context_id)
            .cloned()
    }

    /// One page of a named isolated browser context, resolved for an EXPLICIT
    /// context-scoped tool call (`context:` on `snapshot`/`assert`).
    ///
    /// The legacy active page is never involved: a context page is addressed
    /// only when the caller names its context, and nothing here changes the
    /// legacy selection, the legacy ref table or a context's registry default.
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

    /// Store the ref table from the latest AX snapshot (`eN` -> entry).
    pub async fn store_refs(&self, url: String, refs: HashMap<String, RefEntry>) {
        *self.refs.lock().await = refs;
        *self.snap_url.lock().await = url;
    }

    /// Label for a known ref id (`eN`), or None when the ref was never issued.
    pub async fn ref_label(&self, id: &str) -> Option<String> {
        self.refs.lock().await.get(id).map(|e| e.label.clone())
    }

    /// Backend node id for a known ref, when the snapshot recorded one.
    pub async fn ref_backend(&self, id: &str) -> Option<i64> {
        self.refs.lock().await.get(id).and_then(|e| e.backend)
    }

    /// The frame a ref was minted in: `None` for the main frame (every ref
    /// before frame-scoped OOPIF snapshots), `Some(frameId)` otherwise.
    pub async fn ref_frame(&self, id: &str) -> Option<String> {
        self.refs.lock().await.get(id).and_then(|e| e.frame.clone())
    }

    /// The child session that owns a ref's backend node id, when the ref came
    /// from a mapped out-of-process frame.
    pub async fn ref_session(&self, id: &str) -> Option<String> {
        self.refs
            .lock()
            .await
            .get(id)
            .and_then(|e| e.session.clone())
    }

    /// The ref id (`eN`) minted from this backend node id, when the current
    /// snapshot recorded one. AX selector resolution uses it to name the
    /// element it resolved as the same `@eN` the caller already sees, so a
    /// selector and a ref agree on identity instead of minting a second one.
    /// Lowest id wins if a table ever holds the same backend twice: the ref
    /// id is reported to a caller, so it must not depend on map iteration
    /// order.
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

    /// Cache the render that `snapshot` just produced, for `offset` paging.
    pub async fn store_snapshot(&self, cache: SnapshotCache) {
        *self.snap_cache.lock().await = Some(cache);
    }

    /// The last rendered snapshot (None before the first render).
    pub async fn cached_snapshot(&self) -> Option<SnapshotCache> {
        self.snap_cache.lock().await.clone()
    }

    /// Fresh, monotonically increasing snapshot id (`s1`, `s2`, ...).
    pub fn next_snapshot_id(&self) -> String {
        format!("s{}", self.snap_seq.fetch_add(1, Ordering::SeqCst))
    }

    /// URL captured at the last AX snapshot (empty when none taken yet).
    pub async fn snap_url(&self) -> String {
        self.snap_url.lock().await.clone()
    }

    /// `targetId` of the page the untargeted commands currently run against
    /// (`None` only when no page is tracked). Read-only.
    pub async fn active_target_id(&self) -> Option<String> {
        match self.shared().await {
            Ok(shared) => shared.target.lock().await.clone(),
            Err(_) => None,
        }
    }

    /// Serialize snapshots so ref ranges never overlap.
    pub async fn lock_snapshot(&self) -> tokio::sync::MutexGuard<'_, ()> {
        self.snapshot_lock.lock().await
    }

    /// Base offset for the next snapshot's refs (`e{base+1}..`).
    pub fn ref_start(&self) -> usize {
        self.ref_seq.load(Ordering::SeqCst)
    }

    /// Reserve `n` refs after a snapshot.
    pub fn ref_advance(&self, n: usize) {
        self.ref_seq.fetch_add(n, Ordering::SeqCst);
    }

    /// Drain the latest auto-handled dialog record (if any). Acting tools
    /// call this BEFORE running so a record found afterwards belongs to
    /// their own action.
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

    /// Peek at the latest auto-handled dialog record without draining it.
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

    /// The live connection, launching or relaunching as needed.
    ///
    /// Recovery (S2.1): a transport-dead engine is not terminal. The OWNED
    /// engine is relaunched once, lazily, inside the call that finds it dead ÔÇö
    /// the same `launch()` path a cold start uses. A successful relaunch is
    /// never a silent retry: the call that found the engine dead returns the
    /// typed error for what it was doing and is NOT executed against the
    /// replacement (a mutation is never replayed); the following call works on
    /// the fresh engine. A failed relaunch is a typed
    /// `engine_dead`/`respawn_failed` whose prose names `close`, and it spends
    /// the death's single attempt: no later call may launch again until an
    /// explicit `close` (the recovery the prose names) re-arms it. An ATTACHED
    /// engine (`GLADIUS_CDP_URL`) is never relaunched: it is not gladius's to
    /// restart, so the answer is `engine_dead`/`transport`.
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

    /// Make `inner` the live connection (its pid for diagnostics, its shared
    /// handle for the fast path). Returns the handle to hand out.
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

    /// Send a raw CDP command. If `attach` is true, ensure a page session exists
    /// and send with the `sessionId` field. Session-scoped sends are
    /// single-shot: a session-death error invalidates the cached
    /// session/target and surfaces a typed stale_session; the next call
    /// re-attaches and recovers. No automatic resend.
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

    /// Runtime.evaluate helper returning the value (or a JS error string).
    ///
    /// A CDP result with NO `value` key (e.g. JavaScript `undefined`) is an
    /// error, keeping it distinguishable from an explicit `null` value.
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
            Some(v) => Ok(v.clone()), // includes an explicit null
            None => Err(js_no_value(robj)),
        }
    }

    pub async fn tabs_list(&self) -> Result<Value, String> {
        let shared = self.shared().await?;
        tabs_object(&shared).await
    }

    /// Apply a device-metrics override to the ACTIVE page
    /// (`Emulation.setDeviceMetricsOverride`) and remember it, so every
    /// later session on this connection (new tab, re-attach) replays it.
    /// Returns the raw CDP result (kept so a caller can see what the engine
    /// acknowledged, though the tool reports the live read-back instead).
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

    /// Clear the override on the active page
    /// (`Emulation.clearDeviceMetricsOverride`) and forget it, so a later
    /// new tab also gets the engine default.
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

    /// Live `(innerWidth, innerHeight, devicePixelRatio)` from the active
    /// page. Every viewport call returns this read-back, so an override the
    /// engine silently ignored can never read as success.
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

    /// The device-metrics override currently recorded for this connection
    /// (`None` when the engine default applies). Does NOT connect, so a
    /// capture path can ask what it must restore without launching anything.
    pub async fn viewport_override(&self) -> Option<Value> {
        let guard = self.state.lock().await;
        match guard.as_ref() {
            Some(inner) => inner.shared.viewport.lock().await.clone(),
            None => None,
        }
    }

    /// Owned guard over the capture serialization lock. Held for the whole
    /// capture (mutations AND restoration), so two captures can never
    /// interleave their overrides. Returns an owned guard, so the caller does
    /// not borrow the connection.
    pub async fn capture_lock(&self) -> Result<tokio::sync::OwnedMutexGuard<()>, String> {
        let shared = self.shared().await?;
        Ok(shared.capture.clone().lock_owned().await)
    }

    /// Trusted main-frame pointer move: `Input.dispatchMouseEvent mouseMoved`
    /// at main-frame viewport CSS px (`x`, `y`). Main frame only (G4a); frame
    /// routing is G4b follow-up work.
    pub async fn mouse_move(&self, x: f64, y: f64) -> Result<(), String> {
        self.command(
            "Input.dispatchMouseEvent",
            json!({"type": "mouseMoved", "x": x, "y": y}),
            true,
        )
        .await
        .map(|_| ())
    }

    /// Map a CDP `button` name to the `buttons` bitmask Chromium reports for
    /// a held button. Left=1, right=2, middle=4. An unknown name is refused
    /// by the caller, never defaulted here.
    fn button_mask(button: &str) -> Option<i64> {
        match button {
            "left" => Some(1),
            "right" => Some(2),
            "middle" => Some(4),
            _ => None,
        }
    }

    /// Click into a mapped out-of-process frame: a positioning move, a short
    /// settle, then the same press/release pair. Measured on
    /// chrome-headless-shell 155 with site isolation on: the browser routes
    /// pointer input into a child renderer only after a move at that position
    /// has landed, and a press issued in the same instant is dropped (the child
    /// receives no event at all). The settle is routing, not animation: it is
    /// 40 ms, it applies only to a cross-process frame click, and a main-frame
    /// click never pays it.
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

    /// Trusted main-frame click with an explicit button and click count:
    /// `mousePressed` then `mouseReleased` at `(x, y)` with the button's own
    /// bitmask and `clickCount`. `clickCount: 2` is a double click - the
    /// engine synthesises `dblclick` from the second press, so no synthetic
    /// DOM event is ever dispatched. `hover_first` behaves exactly as in
    /// `mouse_click` (one positioning `mouseMoved` at the same point).
    ///
    /// Right and middle clicks carry their own `buttons`: a right press is
    /// `buttons: 2`, and the engine raises `contextmenu` from the release -
    /// the browser's own menu, never a page-authored stand-in.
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

    /// Trusted main-frame wheel at main-frame viewport CSS px: ONE
    /// `Input.dispatchMouseEvent` of type `mouseWheel` carrying the pixel
    /// deltas. Chromium runs the page's own scroll machinery (compositor or
    /// main thread, whatever the page uses) - no `window.scrollBy` and no
    /// synthetic event, so a page that scrolls by its own wheel handler
    /// responds exactly as it would to a person. The caller reads the effect
    /// back (`scrollX`/`scrollY`); a wheel over an element that does not
    /// scroll simply reports no movement.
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

    /// Trusted main-frame drag between two viewport CSS points, entirely in
    /// `Input.dispatchMouseEvent`: press at `from`, `steps` interpolated
    /// `mouseMoved` events with `buttons: 1` (the first one exactly at
    /// `from`, which is what starts a drag in Chromium), then release at
    /// `to`. Every event is real trusted input, so a page's pointer handlers
    /// and the engine's own HTML5 drag-and-drop machinery both see it.
    /// Returns the number of CDP events dispatched (2 + steps), so a receipt
    /// can prove the sequence instead of assuming it.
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

    /// Enable native drag interception and return a guard that restores it.
    /// The guard covers the error and cancellation paths, not just success.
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

    /// Trusted drag carrying a caller-supplied `DragData`. The real press and
    /// move path fires the page's own `dragstart` (trusted); with interception
    /// on, the drop is delivered by CDP `Input.dispatchDragEvent` with `data`,
    /// so the page's `drop` handler sees both a trusted event and the payload.
    /// Returns `(pointer events, drag events)` dispatched.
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

    /// Trusted main-frame left click at main-frame viewport CSS px: by default
    /// exactly TWO CDP events - `mousePressed` (left, buttons:1, clickCount:1)
    /// then `mouseReleased` (left, buttons:0, clickCount:1) at the given
    /// point. No `mouseMoved` is sent unless `hover_first` is true, and then
    /// it is ONE positioning event at that same point (never a path, never
    /// interpolation, never a stepped animation). Hover is an explicit
    /// choice, not a side effect of clicking.
    ///
    /// The caller passes the exact float box centre: coordinates are not
    /// rounded, stepped, or animated anywhere on this path. Coordinates are
    /// main-frame viewport CSS px (CDP `Input.dispatchMouseEvent`
    /// convention); modifiers default to 0 (no Alt/Ctrl/Meta/Shift - key
    /// combos are G4b, never smuggled here). No OS input is involved: the
    /// whole sequence rides CDP.
    pub async fn mouse_click(&self, x: f64, y: f64, hover_first: bool) -> Result<(), String> {
        self.mouse_click_button(x, y, "left", 1, hover_first).await
    }

    /// Trusted text insertion into the focused editable: `Input.insertText`.
    /// Dispatches to the main-frame focused node (input/textarea/contenteditable
    /// focused by the `type` preflight). Generates real trusted `input` events
    /// (`isTrusted:true`); never touches `.value`/synthetic events itself.
    /// Main frame only (G4a); IME composition edge cases are residual (see
    /// `tool_type`).
    pub async fn insert_text(&self, text: &str) -> Result<(), String> {
        self.command("Input.insertText", json!({"text": text}), true)
            .await
            .map(|_| ())
    }

    /// G4b verifier: OOPIF session mapping - the `(targetId, sessionId)`
    /// pair whose `DOM.getDocument` root `frameId` matches `frame_id`
    /// (probed across cached extra sessions), or None when no session owns
    /// the frame's document (same-process frames live in the page session;
    /// unmapped/unknown frames never silently fall back to the main frame).
    /// On the pinned chrome-headless-shell no tested origin (127.0.0.1 vs
    /// localhost) produces a separate iframe target at all (verified live:
    /// `Target.getTargets` lists only the page), so this returns None there
    /// and every frame action takes the page-session path; where an engine
    /// DOES map an OOPIF, callers route the leaf realm work into it.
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

    /// G4b: cached non-active target sessions (`targetId -> sessionId`) for the
    /// OOPIF probe (frame actions never silently fall back to the main frame:
    /// when the owner/document chain is unreachable on the page session, the
    /// caller probes these sessions for the frame's document instead).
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

    /// G4b verifier: OOPIF target mapping kept for error prose (the target
    /// whose session owns the frame's document). See `oop_session_for_frame`
    /// for the probe and the pinned-engine result.
    pub async fn oop_target_for_frame(&self, frame_id: &str) -> Option<String> {
        self.oop_session_for_frame(frame_id).await.map(|(t, _)| t)
    }

    /// G4b verifier: evaluate `expression` on one NAMED session (a mapped
    /// OOPIF target session), returning the value (or a JS error string).
    /// The tracked active page is untouched. Used for leaf-realm work
    /// (preflight, focus, selection, rect reads) when the frame is an OOPIF
    /// with a mapped session; the owner chain, hit-test and dispatch stay on
    /// the page session, whose visual surface owns the coordinates.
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

    /// G4b verifier: `upload` through a mapped OOPIF session's own DOM
    /// document (`DOM.enable` -> `getDocument` -> `querySelector` ->
    /// `setFileInputFiles`, all on `session`). Same-process frames never
    /// reach here (their nodes resolve on the page session); an unmapped
    /// frame is the caller's typed error, never a main-frame upload.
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

    /// G4b verifier: frontend `nodeId`s of every iframe owner in the chain
    /// from `frame_id` up to (not including) the main frame, on the page
    /// session (`DOM.getFrameOwner` -> `pushNodesByBackendIdsToFrontend`
    /// after a pierced `getDocument`, the snapshot path's own bridge: this
    /// engine's `getFrameOwner` yields only a `backendNodeId`). Used to stamp
    /// the true owners for the parent-side hit-test, so a covering overlay or
    /// a DIFFERENT iframe can never pass as the requested frame.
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

    /// G4b: `frameId -> parentId` map for the active page's frame tree.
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

    /// G4b: resolve a frame-owner node to a `Runtime.callFunctionOn` object id
    /// on the page session (owner `nodeId` preferred, `backendNodeId` via
    /// `DOM.requestNode` fallback).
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

    /// G4b verifier: per-level viewport points from `frame_id` up to the main
    /// frame. Each entry is `(parent realm, x, y)`: the point in that
    /// parent's viewport CSS px, from the immediate parent out to the main
    /// frame (`None` = the main frame). Leaf rect is read in the target
    /// realm; for each ancestor frame the parent contributes
    /// `owner_rect.left/top + paddingLeft + borderLeftWidth` (JS rect chain:
    /// `DOM.getFrameOwner` -> backendNodeId -> resolveNode ->
    /// getBoundingClientRect; never getContentQuads for iframe nodes). Each
    /// owner is scrolled into view in its parent before its rect is read, so
    /// every level's point is on-screen in its own realm.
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

    /// G4b: the page-session `nodeId` of `document.querySelector(selector)`
    /// evaluated in the FRAME's isolated world. The frame realm's own object
    /// (`Runtime.evaluate` without `returnByValue` -> `objectId`) is exact -
    /// never a main-frame query - but the page-session DOM agent hands out no
    /// frontend id for it directly (`DOM.requestNode` returns 0 and
    /// `describeNode` reports `nodeId` 0 with only a `backendNodeId`, verified
    /// live on chrome-headless-shell; the pierced root `querySelector` and
    /// the owner `contentDocument` chain are likewise empty on this engine).
    /// The working bridge is the snapshot path's own:
    /// `DOM.getDocument` (pierce) + `DOM.pushNodesByBackendIdsToFrontend`.
    /// A miss (null result, unknown frame, detached/OOPIF object the page
    /// session cannot resolve) is an error the caller types - never a
    /// main-frame node.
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

    /// Tear the current engine down (reap an owned tree, detach an attached
    /// session) and leave no live connection behind. The one-relaunch-per-death
    /// flag is NOT touched here: `shared()`'s recovery path reaps through this
    /// too, and that path must keep its attempt spent.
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

    /// Public close (the `close` tool, EOF, and any caller that gives up on the
    /// engine). An explicit close ENDS the death episode: the recovery the
    /// `respawn_failed` prose names - "call `close` and retry (the next call
    /// launches a fresh engine)" - has to work, so this re-arms the
    /// one-relaunch-per-death budget. Nothing automatic ever clears it.
    pub async fn close(&self) -> Result<(), String> {
        let r = self.teardown().await;
        self.respawn_used.store(false, Ordering::SeqCst);
        r
    }

    /// Bounded wait for the active page to report `readyState == complete`,
    /// woken by the reader on `Page.loadEventFired` with a 10 ms
    /// `readyState` poll as fallback (same 10 s-class caps callers used
    /// before). Returns immediately when the page is already complete or
    /// no browser exists. Never fails: a timeout just returns.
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

    /// Newest-first? No - oldest-first slice of the console ring: the last
    /// `limit` messages in arrival order, plus `count`/`total`/`cap` so an
    /// agent can tell a quiet page (`total: 0`) from a truncated one.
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

    /// Drain the console ring, returning the number of messages dropped.
    pub async fn console_clear(&self) -> usize {
        let guard = self.state.lock().await;
        match guard.as_ref() {
            Some(inner) => inner.shared.console.lock().await.drain(..).count(),
            None => 0,
        }
    }

    /// Atomic take-and-return for `console drain`: the slice AND the clear
    /// happen under ONE `console` lock acquisition. The old shape (clone
    /// under one acquisition in `console_get`, drain under a second in
    /// `console_clear`) let the reader push between the two awaits; those
    /// arrivals were cleared but never returned. Same envelope as
    /// get-then-clear (`messages/count/total/cap` plus `cleared`).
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

    /// Enable the CDP Network domain on the CURRENT session (lazy: the first
    /// network-idle wait pays one round-trip per session; every other op
    /// pays nothing). `Network` is session-scoped, so enablement is tracked
    /// PER SESSION: a later attach gets a fresh session that must be
    /// enabled separately, or its requests would never surface as
    /// `requestWillBeSent` events and `wait_network_idle` would report a
    /// false idle. On Chromium `Network.enable` alone is sufficient to
    /// observe request starts via `Network.requestWillBeSent`; no
    /// `Fetch.enable` interception is used.
    /// Arm a fresh navigation observer. Call immediately before `Page.navigate`;
    /// the reader stamps the main Document's status, redirect chain and
    /// timings until `nav_observed` takes it.
    pub async fn begin_nav_observe(&self) {
        let guard = self.state.lock().await;
        if let Some(inner) = guard.as_ref() {
            *inner.shared.nav_obs.lock().await = NavObs {
                armed: true,
                ..Default::default()
            };
        }
    }

    /// Take the armed navigation observation and disarm it. Returns the
    /// `observed` object: real status/redirects/timings when the navigation
    /// hit the network, `status:null` plus a note when it did not.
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

    /// Read-only evidence snapshot for a failed navigation: the nav
    /// observer's requestId and `loadingFailed` facts, the newest ring entry
    /// for this URL (or for the same request id), and the target id. All of
    /// it is state the engine already holds - NO CDP round trip, no disarm,
    /// no mutation - so it is safe on a failure path and costs nothing on a
    /// successful one. Unknown facts stay null rather than being guessed.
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

    /// Forget download events from earlier calls. Call immediately before
    /// arming `Browser.setDownloadBehavior` for one `browser_download` call.
    pub async fn download_reset(&self) {
        let guard = self.state.lock().await;
        if let Some(inner) = guard.as_ref() {
            inner.shared.downloads.lock().await.clear();
        }
    }

    /// Wait up to `cap` for the armed download to reach a terminal state.
    /// Returns the final event record (`state` is `completed`, `canceled`,
    /// `interrupted`, `aborted` or `timeout`). When `max_bytes` is set, an
    /// in-progress download that passes it is aborted with
    /// `Browser.cancelDownload`. The record carries `guid`, `url`, `filename`,
    /// `mimeType`, `contentDisposition`, `totalBytes`, `receivedBytes`,
    /// `filePath` and `state`, so the caller can clean up partial files.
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

    /// Bounded readiness proof for the Network service: a cookie read is
    /// served by that service, so a successful reply proves the crashed
    /// network process is answering again. Best-effort and bounded; a failure
    /// never retries or rewrites the caller's navigation.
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

    /// Bounded wait for a quiet-network window: returns true once the
    /// in-flight request set stays empty for `idle`, false on `budget`
    /// expiry (the caller reports its typed timeout - this never hangs,
    /// even when the page never goes idle). No browser yet is trivially
    /// idle. The session pin is checked on every iteration before sleeping
    /// and before accepting idle: a vanished/changed session ends the wait
    /// at once with the stale-session message instead of burning the
    /// budget on a corpse.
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

    /// Raw CDP escape hatch: `method` with `params` on the browser-level
    /// connection (`session` None) or on one named session. Returns the raw
    /// `result` (events and errors follow the usual CDP shape; a CDP `error`
    /// reply is the `Err` string, like every other engine call).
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

    /// Every CDP target the engine reports (pages, iframes are frames not
    /// targets, workers of all kinds, background, devtools filtered out),
    /// in raw CDP order with the tracked active target first when known.
    /// Stable ids: `targetId` is the engine's own stable handle.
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

    /// Frame tree of the ACTIVE page: every frame (main + nested iframes)
    /// with its CDP `frameId`, parent, url, and name. Flattened from
    /// `Page.getFrameTree`, document order.
    ///
    /// An out-of-process iframe is NOT in the page session's frame tree, so
    /// each mapped child session contributes its own `Page.getFrameTree` (the
    /// root of that tree carries the parent frame id). Without this a caller
    /// had no way to learn an OOPIF's frameId, and every frame-scoped tool
    /// needed one. `oopif` and `target` name the owning target; a same-process
    /// frame has neither.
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

    /// Full Accessibility tree of the active page (optionally scoped to one
    /// frame via its CDP `frameId`). Callers enable the domain first; the
    /// returned shape is the raw `Accessibility.getFullAXTree` result
    /// (`{nodes: [...]}`). Same-process iframes are covered by the engine;
    /// OOPIF subtrees may need a separate session and are a documented
    /// follow-up (the caller surfaces the engine error instead of faking).
    pub async fn ax_tree(&self, frame_id: Option<&str>) -> Result<Value, String> {
        let shared = self.shared().await?;
        let (session, _) = send_session(&shared, "Accessibility.enable", json!({})).await?;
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

    /// Full Accessibility tree of the document owned by one CHILD session -
    /// a mapped OOPIF target. The page session cannot read it: an
    /// out-of-process frame's tree lives in its own renderer, so Accessibility
    /// is enabled on that session and asked there. `frame_id` is omitted
    /// because the session already owns exactly one document.
    pub async fn ax_tree_in_session(
        &self,
        session: &str,
        frame_id: Option<&str>,
    ) -> Result<Value, String> {
        let shared = self.shared().await?;
        let sid = session.to_string();
        let _ = send_raw(
            &shared,
            "Accessibility.enable",
            json!({}),
            Some(sid.clone()),
        )
        .await;
        let mut params = json!({});
        if let Some(fid) = frame_id {
            params["frameId"] = json!(fid);
        }
        send_raw(&shared, "Accessibility.getFullAXTree", params, Some(sid)).await
    }

    /// `DOM.resolveNode` on one child session (an OOPIF's own document), for a
    /// backend node id the snapshot read from THAT session's AX tree. A backend
    /// id is only meaningful in the renderer that issued it, so resolving an
    /// out-of-process node on the page session is never attempted.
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

    /// True when the resolved element (or an ancestor, per CDP depth) carries
    /// a click listener. Click settle uses this as the potential-navigator
    /// signal: a handler can navigate async after dispatch, so its presence
    /// keeps the full settle watch. Any CDP error reads as false; the
    /// preflight default-action signal still applies on its own.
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

    /// `Runtime.callFunctionOn` with explicit session routing. `Some(sid)` is a
    /// child session (an OOPIF target) whose object ids are session-scoped in
    /// CDP, so they must be called on exactly that session. `None` means the
    /// object came from the page session, so the command goes there via
    /// `command(.., true)`; a browser-level send has no Runtime domain.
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

    /// Make a PAGE target current by its `targetId`: activate + attach, then
    /// settle like `tabs select`. Non-page targets are NOT selectable as the
    /// current page (typed error): reach worker realms via target-scoped
    /// `evaluate` instead.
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

    /// Evaluate `expression` in the realm of an arbitrary CDP TARGET
    /// (page, dedicated/shared worker, service worker) and return the value
    /// (or a JS error string), like `eval`. The tracked active page is
    /// untouched. Routing is type-aware:
    /// - dedicated/shared workers answer ONLY on their auto-attach
    ///   event-provided session (recorded by the reader; a direct
    ///   `Target.attachToTarget` returns a session whose commands hang, so
    ///   it is never attempted for these types - a miss is a fast typed
    ///   error, never a 30 s hang);
    /// - pages, service workers, and everything else attach directly
    ///   (cached per target).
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

    /// Evaluate `expression` in one IFRAME realm: an isolated world is
    /// created on the named frame (works cross-origin) and the expression
    /// runs there with `returnByValue` + `awaitPromise`. The tracked active
    /// page is untouched.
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

    /// Currently cached active session id, if any (None before the first
    /// attach or after the session was invalidated). Read-only; used by
    /// polling waits to pin the wait to its page.
    pub async fn active_session(&self) -> Option<String> {
        let guard = self.state.lock().await;
        match guard.as_ref() {
            Some(inner) => inner.shared.session.lock().await.clone(),
            None => None,
        }
    }

    /// Session-continuity pin for polling waits: a wait belongs to the
    /// page it started on. `pinned` starts empty and latches the first
    /// live session seen (the check runs only after a successful send, so
    /// an empty latch plus an empty cache means the session died in
    /// flight). When the cached session later vanishes or changes (target
    /// closed/crashed, re-attach elsewhere), the wait must stop at once
    /// instead of migrating onto a fresh page and burning its budget
    /// there. Returns the stale-session message on a break.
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

    /// Poll `expression` on the active page until it returns truthy, with a
    /// backoff cadence inside the shared `budget`. Returns Ok(true) once the
    /// condition holds, Ok(false) on budget expiry (the caller mints the
    /// typed timeout - this never hangs). A JS exception fails the poll
    /// immediately (a throwing condition is not "not yet true").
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

    /// Navigation history on the active page: `back` / `forward` step one
    /// entry via `Page.navigateToHistoryEntry`, `reload` replays the current
    /// one via `Page.reload`. Returns the live `(url, title)` after the
    /// event-driven load settle. A missing entry is the caller's typed
    /// error (never a silent no-op).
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

    /// Newest-first? No - oldest-first slice of the network ring: the last
    /// `limit` entries in arrival order, plus `count`/`total`/`cap` so an
    /// agent can tell a quiet page (`total: 0`) from a truncated one. The
    /// Network domain is enabled lazily here (first use pays one round-trip
    /// per session); `filter` is a plain substring matched against the url.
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

    /// Arm a CDP screencast on the active page. The frame ring is cleared
    /// first so a recording never includes frames from an earlier session;
    /// the reader ACKs every frame it receives on that frame's session.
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

    /// Stop the screencast. Always attempted at the end of a bounded
    /// recording, even if frame decoding or encoding later fails.
    pub(crate) async fn screencast_stop(&self) -> Result<(), String> {
        self.command("Page.stopScreencast", json!({}), true)
            .await
            .map(|_| ())
    }

    /// Take all frames accumulated since `screencast_start`, in arrival
    /// order. Atomic take-and-return: a frame arriving during the drain is
    /// either returned or kept for the next drain, never lost.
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

    /// Atomic take-and-return for `network drain`: the slice AND the removal
    /// happen under ONE lock acquisition, so arrivals during a drain are
    /// either returned or kept, never lost. Only the RETURNED entries (the
    /// last `limit` matching `filter`) are removed; the rest of the ring is
    /// kept, so a filtered drain never discards unrelated traffic.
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

    /// Drain the network ring, returning the number of entries dropped.
    /// Like every other `network` action, arming the capture first (lazy
    /// `Network.enable`) so traffic from that point on is observed.
    pub async fn network_clear(&self) -> usize {
        let _ = self.ensure_network().await;
        let guard = self.state.lock().await;
        match guard.as_ref() {
            Some(inner) => inner.shared.net_log.lock().await.drain(..).count(),
            None => 0,
        }
    }

    /// Current dialog policy (`{accept, promptText}`).
    pub async fn dialog_policy_get(&self) -> DialogPolicy {
        let guard = self.state.lock().await;
        match guard.as_ref() {
            Some(inner) => inner.shared.dialog_policy.lock().await.clone(),
            None => DialogPolicy::default(),
        }
    }

    /// Set the dialog policy. Applies to the NEXT dialog the reader
    /// auto-handles (an already-recorded dialog keeps the policy it ran
    /// under); returns the applied policy.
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

/// `Runtime.evaluate` on one named session, returning the value (or a JS
/// error string). Shared by realm-scoped evaluation paths.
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

/// Flatten a `Page.getFrameTree` node (with `childFrames`) into document
/// order: `{frameId, parentId, url, name}` per frame.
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

/// Truthiness of an evaluated JS value, by the language's own rules: false,
/// null, undefined-as-error (never reaches here), 0/NaN/""/0n are falsy;
fn is_truthy(v: &Value) -> bool {
    match v {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64().is_some_and(|f| f != 0.0 && !f.is_nan()),
        Value::String(s) => !s.is_empty(),
        Value::Array(_) | Value::Object(_) => true,
    }
}

/// Best-effort live `(url, title)` from the active page after a history step.
/// Falls back to target-list info when the page will not answer (a committed
/// history step always answers; the fallback is for a wedged peer).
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

/// Owns one pending-map slot for the lifetime of the call that inserted it.
/// A dropped call future (a caller's `tokio::time::timeout` clipping it, a
/// cancelled task, an aborted wait) removes its own entry here, so a `tx`
/// can never outlive the call that created it: `send_raw_with_timeout`'s
/// timeout path is NOT the only exit. A late response finds no entry - the
/// reader removed it first and a second removal is a no-op.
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

/// Transport death, typed at the error site: `engine_dead` with reason
/// `transport` (SPEC ┬º4.1). The prose names the recovery and differs by
/// ownership: the next call relaunches an owned engine, while an engine
/// attached with `GLADIUS_CDP_URL` is the caller's to restart. Marked with
/// `tools::typed_marker` because this crosses the `Result<_, String>`
/// boundary; `ToolErr` turns it into `code:"engine_dead"` without re-reading
/// the prose.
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

/// The page's JavaScript threw, typed at the error site (SPEC ┬º4.1, S3.3):
/// `js_error`/`thrown`, never the untyped `code:"error"` residue. The prose is
/// the same string the 0.7.x envelope carried.
pub(crate) fn js_thrown(ex: &Value) -> String {
    typed_marker(
        ToolCode::JsError,
        ToolReason::Thrown,
        &format!("js exception: {ex}"),
    )
}

/// A `Runtime.evaluate` reply that carried no value - JavaScript `undefined`
/// or another valueless type, which stays distinguishable from an explicit
/// `null`: `js_error`/`undefined_result` (SPEC ┬º4.1, S3.3).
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

/// True for the one error the public evaluate tool turns into a void success.
/// Internal eval callers keep the strict error; only the tool boundary reads
/// this marker, so a JS error that merely mentions "undefined" is not mistaken
/// for a valueless result.
pub(crate) fn is_undefined_result(err: &str) -> bool {
    err.starts_with(&format!(
        "{}{}:",
        ToolCode::JsError.marker(),
        ToolReason::UndefinedResult.as_str()
    ))
}

/// `send_raw` with an injectable response timeout (production passes 30s;
/// tests pass a short budget against the black-hole rig).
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

/// Session-death class: these CDP error shapes mean the cached page
/// session is gone (closed/crashed target, dropped session state, dead
/// execution context) and must be invalidated ÔÇö never reused, never
/// retried.
pub(crate) fn is_session_death(error: &str) -> bool {
    let l = error.to_lowercase();
    l.contains("session with given id")
        || l.contains("cannot find context")
        || l.contains("target closed")
        || l.contains("execution context was destroyed")
}

/// Drop the cached active session/target: a dead session must never be
/// reused. The next `ensure_session` re-attaches (creating a page when the
/// farm is empty).
async fn invalidate_session(shared: &Arc<Shared>) {
    *shared.session.lock().await = None;
    *shared.target.lock().await = None;
}

/// Session-scoped send, exactly once. Ensures a page session and sends;
/// on a send failure the cached session is dropped on ANY session-death
/// class error (it must never be reused), but the command is NEVER resent:
/// a lost response could otherwise duplicate a mutating command. A
/// session-death failure returns a `stale session: ...` error stating the
/// command may or may not have executed ÔÇö the caller repeats it only by
/// choice, and the next call re-attaches (creating a page when none
/// exists) and recovers. Returns the session the send used, plus the result.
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

/// Attach to a page target, tracking it as the single active page for all
/// session-scoped (`attach: true`) commands. Returns the new session id.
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

/// Page targets excluding devtools internals, in STABLE creation order
/// (first-seen targetId order, not raw CDP order). The position in this
/// list is the `index` used by the `tabs` tool: the opener stays 0 and
/// freshly opened tabs append, no matter how CDP shuffles its own list.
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

/// Page targets excluding devtools internals, in raw CDP order (unstable -
/// use `ordered_targets` for anything index-facing). Pages belonging to a
/// registered isolated browser context (`crate::contexts`) are excluded: the
/// legacy tab space is the default context only, so a legacy `tabs`/`select`
/// can never attach to - or act on - a context's page.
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

/// Best-effort live `(url, title)` from the active page session. Returns
/// None when the page will not answer (caller falls back to target info).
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

/// Bounded settle for the active page after a tab switch/creation.
/// When `expect_page` is true (the target record names a real URL), waits
/// until the live page reports a committed, non-blank URL (20s cap): a
/// fresh tab evaluates to "" / about:blank until its navigation commits,
/// and returning earlier strands the next tool on the blank page. When
/// false (a legitimate about:blank tab), returns on first non-empty href.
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

/// Push one message onto the console ring, evicting the oldest when full.
async fn push_console(shared: &Arc<Shared>, msg: ConsoleMsg) {
    let mut q = shared.console.lock().await;
    if q.len() >= CONSOLE_CAP {
        q.pop_front();
    }
    q.push_back(msg);
}

/// A CDP RemoteObject rendered as the agent-visible string: real values
/// verbatim, otherwise the description (e.g. `Error: ...`), otherwise the
/// unserializable marker (`-Infinity`, `bigint`, ...), otherwise the type.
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

/// `Runtime.consoleAPICalled` params -> ConsoleMsg.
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

/// `Runtime.exceptionThrown` params -> ConsoleMsg (type `error`).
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

/// `Log.entryAdded` entry -> ConsoleMsg (failed resources, violations...).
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

/// `Network.requestWillBeSent` params -> upsert a `NetEntry` (request leg).
/// Redirect chains reuse the requestId; the entry keeps the FIRST url/method
/// and the latest redirect target is appended to the url when it changes.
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

/// `Network.responseReceived` params -> stamp status/mime on the entry.
/// Responses without a prior request leg (cached/pushed) gain a minimal row.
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

/// `Network.loadingFinished` / `loadingFailed` params -> close the entry.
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
    // loadingFailed carries these two facts; loadingFinished never does.
    // Keep them verbatim and only overwrite when this event supplied them,
    // so a later finish cannot erase the reason a request died.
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

/// Stamp one navigation observer from a `Network.requestWillBeSent`. The first
/// Document request claims `doc_id`; a redirect hop reuses that id and carries
/// `redirectResponse`, so the chain is the list of hops that led here.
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

/// Stamp the main Document status from `Network.responseReceived`.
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

/// Stamp the main Document finish time from `Network.loadingFinished`.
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

/// Keep the whole `Network.loadingFailed` payload for the armed navigation.
/// `record_nav_finish` only stamps a timestamp; without this the requestId,
/// blockedReason and canceled facts survive solely in the ring, which may
/// have no entry at all if Network was enabled after the request started.
async fn record_nav_failed(shared: &Arc<Shared>, p: &Value) {
    let mut o = shared.nav_obs.lock().await;
    if !o.armed {
        return;
    }
    let rid = match p.get("requestId").and_then(|r| r.as_str()) {
        Some(r) => r,
        None => return,
    };
    // A failure on a different request (a subresource, or a stale id from
    // before this navigation) is not evidence about this navigation.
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
            // Two DIFFERENT ids ride on this event: the top-level envelope
            // `sessionId` is the CDP session, while `params.sessionId` is the
            // frame's ack token (a NUMBER on current Chrome). The ACK must
            // echo the token verbatim and go out on the envelope's session;
            // coercing the token to a string silently stops the screencast.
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
            // CDP halts the screencast after one frame unless every frame
            // is acknowledged on the same session that delivered it.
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
            // Row B3: queue the whole envelope. The interception consumer
            // replies with fulfill/fail/continue on the SAME session; a paused
            // request left unanswered freezes the page's fetch for ever.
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

/// Startup deadline for the owned-engine readiness poll (default 30s).
/// `GLADIUS_STARTUP_TIMEOUT_SECS` overrides it (tests use it to force the
/// timeout path quickly).
fn startup_timeout() -> Duration {
    std::env::var("GLADIUS_STARTUP_TIMEOUT_SECS")
        .ok()
        .and_then(|v| v.parse::<u64>().ok())
        .map(Duration::from_secs)
        .unwrap_or(Duration::from_secs(30))
}

/// RAII guard over the freshly spawned backend: dropping it with the child
/// still inside kills the whole process tree. Every early return between
/// spawn and the successful `Inner` build drops the guard, so NO
/// startup-failure path can leak a browser process.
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

/// Headed-mode request: headless-only BY OWNER DECISION (2026-10-17).
/// There is no headed code path at all: the `chrome-headless-shell` artifact
/// cannot go headed and that is a property we rely on. `GLADIUS_HEADED` set
/// to a truthy non-blank value (`1`/`true`/`yes`, case-insensitive) is an
/// explicit request for a visible browser and fails closed here; blank/unset
/// (and `0`/`false`/`no`) means headless. A headed CLI flag is rejected in
/// `main.rs` with the same error.
fn headed_requested() -> bool {
    match std::env::var("GLADIUS_HEADED") {
        Ok(v) => {
            let t = v.trim().to_ascii_lowercase();
            !t.is_empty() && !["0", "false", "no", "off"].contains(&t.as_str())
        }
        Err(_) => false,
    }
}

/// Headed-mode refusal text (single source: `launch` and `main.rs` share it).
fn headed_unsupported_error() -> String {
    "headed mode is not supported: gladius is headless-only by owner decision \
     (2026-10-17); the owned chrome-headless-shell artifact cannot go headed. \
     Attach to an externally started engine with GLADIUS_CDP_URL instead"
        .to_string()
}

/// Launch dispatcher: a headed request fails closed (no headed path exists);
/// `GLADIUS_CDP_URL` set means attach to the external engine instead of
/// launching; an explicit Obscura opt-in launches owned Obscura; anything
/// else launches the owned Chromium (`launch_owned_chromium`, the default).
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

/// Pinned Chromium identity (keep in lockstep with
/// `scripts/fetch-chromium.ps1` and `scripts/chromium-manifest.json`).
const PINNED_CHROMIUM_VERSION: &str = "158.0.8127.36";
/// First 8 hex chars of the pinned zip sha256 (the versioned cache dir tag).
const PINNED_ZIP_SHORT8: &str = "9655950d";
/// Env override for the explicit browser binary path.
const CHROMIUM_ENV: &str = "GLADIUS_CHROMIUM";
/// Env override for the versioned cache root.
const CHROMIUM_CACHE_ENV: &str = "GLADIUS_CHROMIUM_CACHE";
/// Zip-relative path of the chrome-headless-shell binary inside the versioned cache dir.
const CHROMIUM_EXE_REL: &str = "chrome-headless-shell-win64/chrome-headless-shell.exe";
/// Pinned Obscura version (keep in lockstep with `scripts/obscura-manifest.json`).
const PINNED_OBSCURA_VERSION: &str = "0.2.7";
/// First 8 hex chars of the pinned Obscura zip sha256 (same lockstep as above).
const PINNED_OBSCURA_ZIP_SHORT8: &str = "be983b66";
/// Env override for the explicit Obscura binary path (also the Obscura opt-in).
const OBSCURA_ENV: &str = "GLADIUS_OBSCURA_EXE";
/// Env override for the Obscura cache root (also an Obscura opt-in).
const OBSCURA_CACHE_ENV: &str = "GLADIUS_OBSCURA_CACHE";
const OBSCURA_EXE_NAME: &str = "obscura.exe";
const OBSCURA_MANIFEST: &str = "crates/browser-engine/scripts/obscura-manifest.json";
/// Pinned Obscura file entries (name, sha256, size); keep in lockstep with
/// the files array in scripts/obscura-manifest.json (drift-tested).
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

/// Verify one file against a pinned (sha256, size) pair: size first, then
/// a streamed SHA-256. Any unreadable file or mismatch is a typed refusal
/// naming the pin and the manifest; there is no partial pass.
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

/// Verify every pinned sibling (worker and DLLs) beside a cache candidate.
/// A missing or tampered sibling refuses the whole cache entry.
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

/// File identity captured through a held handle at verification time:
/// size, SHA-256, modification time, and the platform file identifier
/// where std exposes one (Unix dev+ino; Windows volume serial + file index).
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

/// Re-verify both the held handle and the path still name the captured
/// file: the handle must hash identically, and a fresh open at the path
/// must match size, hash, and file identity. Any change refuses.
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

/// A verified obscura.exe with its file held open from verification until
/// spawn, so the handle hashed is the handle kept alive across spawn.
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

/// Open and verify the pinned obscura.exe, hashing through the handle
/// that is then held in the returned value. The file name must be the
/// pinned exe name; any other pinned name is refused as the main exe.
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

/// Pinned loopback-bind proof for the pinned Obscura build, reproduced
/// from the pin-matching obscura.exe itself: `serve --help` shows
/// `--host <HOST>` defaulting to 127.0.0.1, and a live run with
/// `serve --host 127.0.0.1 --port <PORT>` listened only on
/// 127.0.0.1:<PORT> with no main window. The fixture captures live in
/// tests/fixtures/obscura/ and the binding test there ties these
/// constants to that recorded evidence; the exe SHA must stay equal to
/// the obscura.exe pin in the table above.
const OBSCURA_VERIFIED_HOST_FLAG: &str = "--host";
const OBSCURA_VERIFIED_HOST_VALUE: &str = "127.0.0.1";
const OBSCURA_VERIFIED_SERVE_HELP_FRAGMENT: &str = "--host <HOST>\n          [default: 127.0.0.1]";
const OBSCURA_VERIFIED_EXE_SHA256: &str =
    "34555bac6fd0e0bbeccea052bf94894896a11cc81d4bf45eee7e4deb56238dea";
/// Bind flags proven to mean loopback-only: the single pinned host flag,
/// recognised only in its pinned space form with the pinned value.
const OBSCURA_VERIFIED_BIND_FLAGS: &[&str] = &[OBSCURA_VERIFIED_HOST_FLAG];
/// Flags that widen the listen or file surface and must never be passed.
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

/// Proven only by the exact pinned shape: precisely one `--host` token
/// whose next token is the pinned loopback value, no `--host=` token of
/// any value, and no forbidden flag in any token.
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

/// Pre-spawn gate: launch is refused unless the pinned bind evidence is
/// intact and argv carries exactly the pinned space-form loopback host.
/// Any other host value, form, duplication, or forbidden flag refuses.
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

/// Owned Chromium resolution: an explicit `GLADIUS_CHROMIUM` path wins when
/// set and non-blank (must be a file), else the pinned build under the owned
/// cache root (`GLADIUS_CHROMIUM_CACHE` when set and non-blank, otherwise
/// `%LOCALAPPDATA%\gladius\chromium\<version>-<zip-sha8>\`). A missing
/// browser is a CLEAR error naming `crates/browser-engine/scripts/fetch-chromium.ps1`:
/// never a silent fallback to any ambient, shared, or system browser.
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
        _ => match std::env::var("LOCALAPPDATA") {
            Ok(local) if !local.trim().is_empty() => {
                std::path::PathBuf::from(local.trim()).join("gladius/chromium")
            }
            _ => {
                return Err("chromium browser not found: LOCALAPPDATA is unset and \
                     GLADIUS_CHROMIUM_CACHE is unset; set one of them or run \
                     crates/browser-engine/scripts/fetch-chromium.ps1 to provision the pinned browser"
                    .to_string());
            }
        },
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

/// Obscura is opt-in only: either Obscura env var set (non-blank) selects it.
fn obscura_selected() -> bool {
    [OBSCURA_ENV, OBSCURA_CACHE_ENV].iter().any(|k| {
        std::env::var(k)
            .map(|v| !v.trim().is_empty())
            .unwrap_or(false)
    })
}

/// Owned Obscura resolution: an explicit `GLADIUS_OBSCURA_EXE` path wins when
/// set and non-blank (must be a file), else the pinned build under the owned
/// cache root (`GLADIUS_OBSCURA_CACHE` when set, otherwise
/// `%LOCALAPPDATA%\gladius\obscura\<version>-<zip-sha8>\obscura.exe`). A missing
/// browser is a typed refusal naming `GLADIUS_OBSCURA_EXE` and the pinned
/// manifest: never a silent fallback to any ambient Obscura path.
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

/// Resolution-only wrapper: verifies exactly like
/// `find_verified_obscura` and returns just the path.
#[cfg(test)]
pub(crate) fn find_obscura() -> Result<std::path::PathBuf, String> {
    Ok(find_verified_obscura()?.path)
}

/// Serve mode with the pinned verified loopback host and the owned port.
fn obscura_argv(port: u16) -> Vec<String> {
    vec![
        "serve".to_string(),
        OBSCURA_VERIFIED_HOST_FLAG.to_string(),
        OBSCURA_VERIFIED_HOST_VALUE.to_string(),
        "--port".to_string(),
        port.to_string(),
    ]
}

/// Owned Chromium argv for `port` with private `profile_dir`. Each flag
/// appears EXACTLY ONCE (kept with the repo's exactly-once discipline).
/// Bare `--headless` selects Chrome's new headless mode (the default since
/// Chrome 132; the removed old-mode spelling must never reappear). The
/// profile dir is created fresh per instance before
/// launch: since Chrome 136 the remote-debugging switches are ignored on
/// the default data directory, so without a private profile no port binds
/// and readiness never goes ready. `about:blank` is the last positional
/// token. Never passed: sandbox-off switches (unsupported on Windows),
/// dev-shm switches (Linux containers only), keychain/password-store
/// flags, or the piped debug transport (it has no HTTP surface, so the
/// readiness poll cannot work).
fn chromium_argv(port: u16, profile_dir: &std::path::Path) -> Vec<String> {
    vec![
        "--headless".to_string(),
        // Owned launch only: Chromium's own default is 764x429, so pin the
        // window size here. An attached engine keeps whatever viewport its
        // owner chose; attach replays only an existing override.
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

/// Confine the OWNED Chromium ws endpoint to our loopback port.
///
/// The owned path frees its chosen port before the browser binds it, so a
/// local squatter can claim the port and advertise `ws://<somewhere-else>/`
/// via `/json/version`. The attach path (`resolve_ws_url`) must keep
/// accepting whatever the user pointed at, so confinement lives here and is
/// applied ONLY to the owned resolve result: the scheme must be `ws`/`wss`,
/// the host (exactly as the connector's parser reports it, brackets
/// stripped) must be loopback (`127.0.0.1`, `::1`, `localhost`), and the
/// explicit port must equal the port we chose (a missing port is rejected).
/// Pure: no I/O, unit-tested below.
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

/// Parse an owned-path ws URL ONCE with the connector's own parser
/// (`IntoClientRequest` - the same parse `connect_async` performs), confine
/// the resulting URI to our loopback port, and return the SAME request for
/// the connector to dial. Production (`launch_owned_chromium`) and the
/// confinement tests both call this, so validation and dialing can never
/// parse differently: the connector reads host/port off `request.uri()`,
/// which is the exact value confined here. Never hand-roll URI parsing.
fn owned_ws_request(port: u16, url: &str) -> Result<WsRequest, String> {
    let request = url
        .into_client_request()
        .map_err(|e| format!("owned ws endpoint rejected: bad ws url {url:?}: {e}"))?;
    confine_owned_ws_uri(port, request.uri())?;
    Ok(request)
}

/// Remaining startup budget from a SINGLE clock sample. Returns `None` once
/// the deadline has passed; callers map `None` to their phase's timeout
/// error. The single sample is the point: deriving the expiry check and the
/// subtraction from two separate `elapsed()` calls lets the subtraction
/// underflow and panic instead of timing out.
fn startup_remaining(start: Instant, deadline: Duration) -> Option<Duration> {
    let elapsed = start.elapsed();
    if elapsed >= deadline {
        None
    } else {
        Some(deadline - elapsed)
    }
}

/// Fail-closed child poll for the owned startup loop: an exited child is an
/// error (the port may now belong to someone else - never keep polling it),
/// and a `try_wait` failure is an error too (an unknown child state is never
/// treated as alive).
fn check_chromium_child(guard: &mut ChildGuard) -> Result<(), String> {
    match guard.child.as_mut().expect("guard holds child").try_wait() {
        Ok(Some(status)) => Err(format!("chromium child exited during startup: {status}")),
        Ok(None) => Ok(()),
        Err(e) => Err(format!("chromium child wait failed during startup: {e}")),
    }
}

/// Read the port Chromium chose from `<profile>/DevToolsActivePort`. Launching
/// with `--remote-debugging-port=0` lets the browser bind its own free port,
/// which removes the pick-then-free race where a local squatter claimed our
/// probe port before the browser bound it. The first line of the file is the
/// port; poll it inside the existing startup budget and fail closed if the
/// child exits or the deadline passes first.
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

/// Owned-launch attempts: the pick-port ÔåÆ spawn ÔåÆ readiness sequence runs up
/// to this many times, with a FRESH `:0` pick per attempt (the pick lives
/// inside the single-attempt function below, so a stale pick is never
/// reused). Bounded so a permanently broken engine still fails fast with
/// today's error instead of looping.
const OWNED_LAUNCH_ATTEMPTS: usize = 3;

/// Retryable owned-launch failure: ONLY the early-child-exit signal from
/// `check_chromium_child` (`chromium child exited during startup: ...`) ÔÇö the
/// stale-port race where a local squatter claimed our freed pick between the
/// `:0` probe and the browser's own bind, so the browser died on its bind and
/// exited before `/json/version` ever went ready. Everything else is
/// fail-closed and never retried: the squatter-confinement rejections
/// (`owned ws endpoint rejected: ...`) stay hard errors (re-rolling the port
/// until a squatter's advertisement accidentally matched would defeat the
/// confinement), a `try_wait` failure is unknown child state (never treated
/// as a dead-port signal), and timeouts keep their existing budgets. Pure:
/// no I/O, unit-tested below via the retry helper.
fn launch_startup_exit_is_retryable(err: &str) -> bool {
    err.starts_with("chromium child exited during startup:")
}

/// Bounded retry over fallible attempts: runs `attempt` until it succeeds,
/// surfaces a non-retryable error immediately, and surfaces the LAST error
/// unchanged once `max_attempts` retryable failures exhaust the bound (an
/// exhausted retry reports exactly what the final attempt reported ÔÇö nothing
/// is hidden). `max_attempts` is clamped to at least 1. Pure control flow:
/// the owned launch passes its single-attempt future plus the
/// early-child-exit predicate; the unit tests pass scripted closures.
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

/// Owned launch with stale-port retry: the pick-port ÔåÆ spawn ÔåÆ readiness
/// sequence frees its chosen port before the browser binds it, so under
/// parallel load a local squatter can claim the pick and the browser exits
/// on its bind before `/json/version` ever goes ready. An early child exit
/// during startup is therefore retried with a FRESH port pick, bounded by
/// `OWNED_LAUNCH_ATTEMPTS`. Only that signal retries (see
/// `launch_startup_exit_is_retryable`); every attempt otherwise behaves
/// exactly like today's single launch ÔÇö same argv, same readiness poll,
/// same budgets, same fail-closed confinement ÔÇö and exhaustion surfaces the
/// last attempt's error unchanged.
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

/// Single owned-launch attempt: the owned Chromium (chrome-headless-shell
/// on a free loopback port with a fresh private profile), modelled as
/// `Engine::Owned` so `close()` kills the tree we started and sweeps the
/// profile. Picks a FRESH free port AND a fresh profile on every call (both
/// live inside the single-attempt function below, so a stale pick is never
/// reused). Readiness polls `GET http://127.0.0.1:<port>/json/version` for
/// `webSocketDebuggerUrl` inside `startup_timeout()`. The ws URL then flows
/// through the SAME shared machinery the attach path uses (`resolve_ws_url`
/// handles `http://...` -> `/json/version` -> `webSocketDebuggerUrl`,
/// bounded here by the remaining startup budget so one poll iteration can
/// never exceed it), then through the SAME `owned_ws_request` the tests
/// exercise (connector-parser parse + loopback-port confine, and the
/// returned request is what `connect_async` dials - no re-parse), so the
/// post-connect session/target flow is never forked. Every wait here is
/// bounded (the browser also drops idle browser WS connections at ~60-70 s,
/// so clients connect lazily on first tool use and bound every wait).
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
    // Port 0: the browser binds its own free port and records it in
    // DevToolsActivePort, so no squatter can claim a probe port we freed.
    std_cmd.args(chromium_argv(0, profile.path()));
    std_cmd
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        std_cmd.creation_flags(0x08000000); // CREATE_NO_WINDOW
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
    // The window flag sizes the outer window; the page viewport is smaller by
    // the browser chrome. Pin the page to the same 1440x900 through the device
    // metrics override that every owned session replays. An attached engine
    // has its own Shared with no override, so it keeps its owner's viewport.
    *shared.viewport.lock().await = Some(json!({
        "width": 1440, "height": 900, "deviceScaleFactor": 1, "mobile": false
    }));
    let reader = tokio::spawn(reader_loop(stream, shared.clone()));
    debug_eprintln!("[gladius] browser ready pid={pid} (chromium)");
    let child = guard.child.take().expect("guard holds child");
    drop(guard); // disarmed: child moved out, Drop is a no-op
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

/// Fail-closed child poll for the owned Obscura startup loop (see the Chromium twin).
fn check_obscura_child(guard: &mut ChildGuard) -> Result<(), String> {
    match guard.child.as_mut().expect("guard holds child").try_wait() {
        Ok(Some(status)) => Err(format!("obscura child exited during startup: {status}")),
        Ok(None) => Ok(()),
        Err(e) => Err(format!("obscura child wait failed during startup: {e}")),
    }
}

/// port, readiness via the loopback `/json/version` resolve plus the owned
/// port, readiness via the loopback `/json/version` resolve plus the owned
/// ws confinement, exactly like the Chromium owned path. No profile is
/// created (serve mode has no cited profile flag) and nothing is swept; a
/// failed startup drops `ChildGuard`, which kills only our own child.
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
        std_cmd.creation_flags(0x08000000); // CREATE_NO_WINDOW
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
    drop(guard); // disarmed: child moved out, Drop is a no-op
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

/// Owned browser profile dir. The name carries our own pid
/// (`gladius-<gladius-pid>-<millis>-<n>`) so a later launch can sweep it
/// after a hard kill; graceful exit removes it via this Drop (as before).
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

/// Deterministic profile sweep for `close()`: retries `remove_dir_all` until
/// the dir is gone or the budget (10 s, matching the gate's poll window)
/// expires. Returns `Err` (reported by the caller) instead of discarding
/// the failure, so a red gate names its cause. Grandchildren still holding
/// files under load are the reason for the retries: the tree is reaped
/// before this runs, but Windows file locks release asynchronously.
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

/// One owned-launch record: `%TEMP%/gladius-<gladius pid>.json`, holding
/// `{pid, enginePid, profileDir, startedAt}` (`startedAt` is epoch millis).
///
/// The Windows job object is the PRIMARY hard-kill cover, and this file is
/// the fallback authority for the launch path where job assignment failed
/// (the `close()` path already logs "no job cover"): there a hard kill leaves
/// a live browser holding its private profile, and a dir-only sweep cannot
/// remove it. Written before readiness is declared; removed whenever this
/// engine is dropped (graceful close, failed launch). A hard kill never runs
/// `Drop`, so the file survives for the next launch to kill-then-sweep from
/// (S2.2).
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

/// Test-only hook (never set in production): skip the Windows job-object
/// assignment, reproducing the launch path where job assignment failed. That
/// is the ONLY path L4-2 survives on (SPEC ┬º11 ruling 1), and the only way to
/// prove the pid file reaps an orphan the job cover is not reaping.
fn test_no_job() -> bool {
    std::env::var("GLADIUS_TEST_NO_JOB")
        .map(|v| !v.trim().is_empty() && v.trim() != "0")
        .unwrap_or(false)
}

/// What an owned-launch record's `profileDir` names, once validated.
enum RecordedProfile {
    /// One of our own profile dirs, present: the ONLY path a record may
    /// authorise deleting.
    Present(std::path::PathBuf),
    /// Provably one of our profile dirs that is already gone: nothing to
    /// delete, so only the record itself is dropped.
    Absent,
    /// Anything else - a relative path, another directory, a junction pointing
    /// out of the root, a name `ProfileDir::create` never makes. A record is
    /// data read from a file, never a path authority, so doubt deletes nothing.
    Doubt,
}

/// Classify a record's `profileDir` against the root gladius actually creates
/// in: `%TEMP%/gladius-<pid>-<millis>-<n>` (`ProfileDir::create`).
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

/// Kill-then-sweep for owned-launch records whose owner is provably dead.
///
/// For each `%TEMP%/gladius-<pid>.json` whose owner gladius pid is gone:
/// deletion requires the recorded engine pid to be **alive** AND its command
/// line to carry our `--user-data-dir=<recorded profile>`, and the recorded
/// profile to be one of our own `%TEMP%/gladius-<pid>-*` dirs. Then that tree
/// is terminated (bounded), the profile dir is deleted and the record removed.
/// Every other case - an unreadable or malformed record, a missing or dead
/// `enginePid`, a profile outside the root, an unknown or foreign command
/// line, a live owner - leaves the process, the directory and the record
/// alone, exactly as the dir-only sweep is conservative. Runs before the
/// dir-only sweep, which still covers profiles with no record at all.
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

/// Command line of a live process, or `None` when it cannot be read (any
/// doubt keeps the process and its dir). Read-only WMI query, windowless,
/// bounded: the launch path must never hang on a stuck query.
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
    .creation_flags(0x08000000); // CREATE_NO_WINDOW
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

/// True when `cl` carries `--user-data-dir=<dir>` as an argument of its own.
/// The record's authority is one WHOLE switch: a longer path that merely begins
/// with `<dir>` (`<dir>-suffix`, `<dir>.bak`) names a different browser, so it
/// is not ours and neither it nor the recorded dir is touched. A command line
/// that cannot be split into arguments (an unterminated quote) is doubt, so
/// nothing is ours there either.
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

/// One profile path reduced to the form Chromium is launched with: quotes off,
/// separators unified, a trailing separator or whitespace dropped. Each of
/// those still names the same directory, so none of them changes identity.
fn profile_arg(v: &str) -> String {
    let v = v.trim().trim_matches('"').replace('/', "\\");
    v.trim_end_matches(|c: char| c == '\\' || c.is_whitespace())
        .to_string()
}

/// Owner pids a `gladius-` profile name can carry. The owned naming puts the
/// pid first (`gladius-<pid>-<millis>-<n>`); diagnostic and tagged names carry
/// it later (`gladius-aa-<pid>-<millis>`, `gladius-fix-a-<tag>-<pid>`). Only
/// pure decimal tokens in u32 range count: a millisecond timestamp overflows
/// and a tag like `aa` is not numeric. The owned naming keeps its exact
/// single-pid behaviour; tagged names need every candidate dead to sweep.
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

/// Delete `gladius-*` profile dirs whose owner pid is dead. Runs at every
/// owned launch: the recovery path for hard-killed servers whose graceful
/// cleanup never ran. Conservative: our prefix in the temp root only, never
/// our own pid, never a symlink, and only provably-dead owners (any doubt
/// keeps the dir, so a live server's profile is never swept).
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
    true // conservative: never sweep where liveness is unchecked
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
        cmd.creation_flags(0x08000000); // CREATE_NO_WINDOW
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

/// Bounded async tree-kill for the `close()` path: `taskkill /T /F` wrapped
/// in a 5 s timeout (never unbounded), with failures reported to stderr
/// instead of discarded. The `CREATE_NO_WINDOW` flag keeps the reaper
/// windowless like every other spawn.
#[cfg(windows)]
async fn kill_tree_bounded(pid: u32) {
    let mut cmd = tokio::process::Command::new("taskkill");
    cmd.args(["/PID", &pid.to_string(), "/T", "/F"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(0x08000000); // CREATE_NO_WINDOW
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

/// Raw `kernel32` job-object cover (G-4): no new crate. The spawned browser
/// is assigned to a job with `KILL_ON_JOB_CLOSE`, so the OS reaps the whole
/// tree when the last job handle closes - which happens on ANY gladius
/// death, including a hard `TerminateProcess` that skips `Drop`/`kill_tree`.
/// The handle lives in `Inner`: graceful `close()` keeps using `kill_tree`
/// first, and the job fires only if stragglers remain.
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

    /// Assign `child` to a fresh kill-on-close job, returning the handle
    /// that must stay open for the browser's lifetime. Returns `None` (with
    /// a stderr note, graceful `kill_tree` still applies) where the host
    /// already placed us in a job that forbids nesting - never fails the
    /// launch over hard-kill cover alone.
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

    /// True unless the pid is provably dead (conservative: any doubt keeps
    /// the profile dir, so a live server's profile is never swept).
    ///
    /// A terminated process whose object has not been fully released yet is a
    /// ZOMBIE: `OpenProcess` still succeeds on it (the object exists while any
    /// handle remains), so an open handle alone does not prove liveness. The
    /// exit code does: `STILL_ACTIVE` is the only answer that means running,
    /// and a process that exited with 259 reads as alive (the safe direction).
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
                return true; // unknown: never declare a process dead on doubt
            }
            code == STILL_ACTIVE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;

    /// Rig for timeout/atomicity proofs: a real WS pair whose server side
    /// NEVER answers (black-hole peer, local only), plus a sleeper child
    /// standing in for the browser process (reaped by `close`).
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
            std_cmd.creation_flags(0x08000000); // CREATE_NO_WINDOW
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
            id: 0, // test rig: no interception state is keyed by this id
            state: AsyncMutex::new(Some(inner)),
            pid: Mutex::new(Some(pid)),
            launch_lock: AsyncMutex::new(()),
            respawn_used: AtomicBool::new(false),
            refs: AsyncMutex::new(HashMap::new()),
            snap_url: AsyncMutex::new(String::new()),
            ref_seq: AtomicUsize::new(0),
            snap_seq: AtomicUsize::new(1),
            snap_cache: AsyncMutex::new(None),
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

    /// Rig for CDP FRAME-level assertions: a real WS peer that records every
    /// `Input.dispatchMouseEvent` it receives and answers every command, so
    /// the session flow completes and the exact sequence can be inspected.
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
            std_cmd.creation_flags(0x08000000); // CREATE_NO_WINDOW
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
            id: 0, // test rig: no interception state is keyed by this id
            state: AsyncMutex::new(Some(inner)),
            pid: Mutex::new(Some(pid)),
            launch_lock: AsyncMutex::new(()),
            respawn_used: AtomicBool::new(false),
            refs: AsyncMutex::new(HashMap::new()),
            snap_url: AsyncMutex::new(String::new()),
            ref_seq: AtomicUsize::new(0),
            snap_seq: AtomicUsize::new(1),
            snap_cache: AsyncMutex::new(None),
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

    /// The sweep must find owners in tagged names, not only in the owned
    /// `gladius-<pid>-<millis>-<n>` shape. Millisecond timestamps overflow
    /// u32 and a tag like `aa` is not a pid; neither may hide a real owner.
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

    /// The click contract at the CDP FRAME level: a default click is exactly
    /// `mousePressed` + `mouseReleased` at the caller's exact float point, and
    /// `hoverFirst:true` prepends exactly ONE `mouseMoved` at that same point.
    /// No path sends a movement loop, steps, or interpolation.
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

    /// The scratch diff tab is requested with `background:true` ONLY. An
    /// engine that rejects the parameter gets a typed error and NO second,
    /// foreground `Target.createTarget`: an activating tab on an attached
    /// engine is exactly what the owner forbids. Hermetic (the peer answers
    /// the rejection a real engine sends).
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

    /// F6 proof: an unanswered call must not leave its `tx` in the pending
    /// map. Pre-fix the timeout path returns without removing the entry (it
    /// is removed only if a late response arrives, which never happens for
    /// a dead peer): one leaked entry per timed-out call.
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

    /// Clipping a call from OUTSIDE (`tokio::time::timeout` around it) drops
    /// the call future mid-await, which the call's own timeout path never
    /// sees: the pending slot must still be cleared, or every clipped call
    /// leaks one `tx` that a peer holding the response never answers.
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

    /// A CDP call that never answers must name the method and its budget.
    /// The old "cdp: response timeout" gave a caller nothing to retry and
    /// no way to tell which command stalled.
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

    /// Single-send policy pin (pure): the session-death class covers the
    /// strict session-gone shape, the ambiguous shapes, and nothing else ÔÇö
    /// every member invalidates the corpse, and NONE of them resends.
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

    /// Scripted fake CDP engine for the single-send proofs: the attach flow
    /// is canned, and the FIRST `Page.enable` / `Runtime.evaluate` carrying
    /// non-empty params fails with `first_error` (the attach flow's own
    /// `{}` enables always succeed, so the scripted failure lands exactly
    /// on the command under test). Every method seen is counted (`+params`
    /// marks non-empty params).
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

    /// Queue scripted `Runtime.evaluate` boolean results (falsy/truthy legs
    /// of the pin tests). Unscripted evaluates answer boolean false.
    fn script_evals(fake: &ScriptedFake, vals: Vec<bool>) {
        *fake.eval_script.lock().unwrap() = vals.into_iter().map(Value::Bool).collect();
    }

    /// One scripted-fake request/response step. Returns false when the
    /// connection should close.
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

    /// Single-send proof: on a session-death error the command goes out
    /// exactly once, the corpse is dropped, and the caller gets the typed
    /// stale-session error ÔÇö whose prose owns the ambiguity ("may or may
    /// not have executed", never "not sent"). The next call re-attaches
    /// and recovers. Covers the strict session-gone shape AND the
    /// ambiguous shapes: both send exactly once.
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

    /// Expression polls fail fast on session death: `wait_for_expression`
    /// returns the stale-session error after a single eval instead of
    /// polling the corpse until the budget burns.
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

    /// Expression continuity: a truthy result on a REPLACEMENT session must
    /// not satisfy the original wait. Falsy polls latch S1; a mid-wait
    /// detach re-attaches (S2) and the replacement answers truthy ÔÇö the pin
    /// must trip with stale_session instead of reporting success. Pre-fix
    /// this returned ok on the wrong page.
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

    /// Wait continuity: a mid-wait detach stops the poll at once instead
    /// of migrating onto the re-attached page. The engine answers every
    /// evaluate falsy; 200ms into the wait a detachedFromTarget for the
    /// live session lands: the next poll re-attaches elsewhere and the pin
    /// trips. Pre-fix this burns the whole budget on the fresh page.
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

    /// Network-idle continuity: a dead session mid-wait stops the poll at
    /// once instead of burning the budget. One request is held in flight
    /// forever (no quiet window can complete); 200ms into the wait a
    /// detachedFromTarget for the live session lands. Pre-fix this polled
    /// until the budget expired and reported timeout.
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

    /// F5 proof: `wait_for_load(100ms)` against a never-answering peer must
    /// return in ~100ms, not after `send_raw`'s 30s per-call timeout. Pre-fix
    /// the eval is unwrapped, so this blocks ~30s and fails the bound below.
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

    /// `wait_for` honors its OWN budget while the lazy
    /// `Network.enable` enable is still outstanding. The peer answers the
    /// attach flow (so the CDP session is established) and then holds the
    /// `Network.enable` response forever: pre-fix the unwrapped await paid
    /// `send_raw`'s 30s per-call timeout, so a 100ms wait answered ~300x
    /// late, with a raw CDP error instead of the typed timeout.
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

    /// Network follows the session: `Network.enable` is tracked PER SESSION
    /// and replayed on every new attach, with the in-flight set cleared so
    /// stale ids neither block nor fake the new tab's idle. Pre-fix the
    /// enablement was one connection-wide boolean issued on the
    /// then-current session and never replayed: a later attach left the new
    /// tab unobserved while `wait_network_idle` still reported idle (a FALSE
    /// idle). This test FAILS on that shape (second session never enabled,
    /// stale in-flight retained) and passes on per-session replay + clear.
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

    /// F4 proof: `console_drain` (single-lock take-and-return) against a
    /// concurrent pusher. Every pushed message is either returned by some
    /// drain or still in the ring: the reconciled total always equals what
    /// was pushed. The pre-fix two-step shape (get-then-clear) lost 115 of
    /// 150 messages on this same rig. Timing-dependent by nature: a failure
    /// here means loss.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn console_drain_is_atomic() {
        const N: u64 = 150; // under CONSOLE_CAP: no eviction can explain loss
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

    /// Serialize env-touching tests: `GLADIUS_BACKEND_CAPS` / `GLADIUS_CDP_URL`
    /// are process-global, so caps/url tests never run against each other.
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

    /// Minimal fake external CDP engine (loopback WS only): answers the
    /// browser-domain calls the attach flow needs, records detach.
    struct FakeCdp {
        ws_url: String,
        detach_seen: Arc<std::sync::atomic::AtomicBool>,
        tasks: Vec<tokio::task::JoinHandle<()>>,
    }

    async fn fake_cdp() -> FakeCdp {
        fake_cdp_withholding(&[]).await
    }

    /// Same fake engine, except every method in `withheld` is answered with
    /// silence (no response frame at all): the caller's per-call timeout is
    /// the only thing that can end that call. Used to hold one specific CDP
    /// call open without breaking the rest of the flow.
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
                            continue; // held open: never answer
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

    /// Fake `/json/version` HTTP endpoint pointing at `ws_url` (loopback).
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
            id: 0, // test rig: no interception state is keyed by this id
            state: AsyncMutex::new(Some(inner)),
            pid: Mutex::new(None),
            launch_lock: AsyncMutex::new(()),
            respawn_used: AtomicBool::new(false),
            refs: AsyncMutex::new(HashMap::new()),
            snap_url: AsyncMutex::new(String::new()),
            ref_seq: AtomicUsize::new(0),
            snap_seq: AtomicUsize::new(1),
            snap_cache: AsyncMutex::new(None),
            snapshot_lock: AsyncMutex::new(()),
            excluded_contexts: no_excluded_contexts(),
            generation: AtomicU64::new(0),
        }
    }

    /// Spawn a sleeper standing in for the EXTERNAL engine process. Returns
    /// (pid, child): the child is owned by the test, never by gladius.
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
            std_cmd.creation_flags(0x08000000); // CREATE_NO_WINDOW
        }
        let child = Command::from(std_cmd)
            .spawn()
            .expect("spawn external sleeper");
        let pid = child.id().expect("external sleeper pid");
        (pid, child)
    }

    /// Attach over ws:// connects and runs the shared CDP flow.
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

    /// Attach over http:// resolves the ws endpoint via /json/version.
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

    /// Ownership on close: an attached close detaches (server sees
    /// detachFromTarget) and leaves the external process alive; it never
    /// deletes anything it did not create (a canary dir planted before
    /// attach must survive the close), and the attached variant owns no pid
    /// by construction.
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

    /// Capability parsing: only `render` and `dom-only` are accepted.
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

    /// Default path selection: with neither env var set the backend is the
    /// owned Chromium launch with render caps.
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

    /// Backend selection: unset -> chromium (the default and only launchable
    /// engine); `GLADIUS_CDP_URL` set -> attach. There is no other knob.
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

    /// Obscura argv: serve mode pins the verified loopback host exactly once.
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

    /// Backend precedence: attach beats Obscura opt-in beats Chromium default.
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

    /// Obscura resolution: explicit exe must be a file; cache miss refuses
    /// naming the pin and manifest; planted/tampered bytes refuse by
    /// integrity verification. No fallback.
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

    /// Pin drift: runtime Obscura constants must equal the pinned manifest.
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
        // Path replacement with identical bytes: held handle is unchanged,
        // but the file now at the path is a different file and must refuse.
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

    /// Headed requests fail closed: `GLADIUS_HEADED` truthy means the launch
    /// dispatcher refuses with the headless-only error instead of launching
    /// anything. Blank/unset/`0`/`false`/`no` mean headless (no refusal).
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

    /// Chromium argv: the researched launch contract, each flag exactly
    /// once, `about:blank` last. Bare `--headless` (the shell's selector);
    /// the exact-set match below is the enforcement: any added flag
    /// (a wrong headless selector, a sandbox-off switch, the piped debug
    /// transport, keychain switches) fails it.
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

    /// Chromium resolution order: explicit `GLADIUS_CHROMIUM` wins when it
    /// is a file; else the pinned cache path (honouring `GLADIUS_CHROMIUM_CACHE`
    /// as the root); else a clear error naming `scripts/fetch-chromium.ps1`
    /// that never falls back to any ambient, shared, or system browser.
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

    /// Headless-shell identity: the pinned artifact is
    /// `chrome-headless-shell.exe` inside `chrome-headless-shell-win64`.
    /// Fails on the old full-Chrome pin, so a regression back to it cannot ship.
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

    /// Pin drift: the runtime constants MUST equal the committed
    /// `scripts/chromium-manifest.json` pin. After an advertised browser
    /// bump the executable keeps searching the OLD versioned directory
    /// unless all three move together (manifest + PowerShell constants +
    /// these runtime constants), so a clean machine would provision the
    /// new browser and never find it. This test FAILS on any drift, so
    /// drift can never ship silently. The update path
    /// (`scripts/fetch-chromium.ps1 -Update` + `.github/workflows/browser-update.yml`)
    /// rewrites all three in the same pass; this test is the validator.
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

    /// dom-only refusal: screenshot errors naming the backend and the
    /// reason, before any engine launch (no browser needed to prove it).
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

    /// Owned-endpoint confinement table, through the SAME `owned_ws_request`
    /// production dials (parse with the connector's parser, confine
    /// `request.uri()`, hand the request to `connect_async`). The attach
    /// path (`resolve_ws_url`) is deliberately NOT confined - it must keep
    /// accepting whatever the user pointed at.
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
            "ws://127.0.0.1:5556/devtools/browser/x",    // wrong port
            "ws://192.168.1.10:5555/devtools/browser/x", // foreign IP
            "ws://192.0.2.1:9000/",                      // TEST-NET-1 squatter shape
            "http://127.0.0.1:5555/devtools/browser/x",  // non-ws scheme
            "https://127.0.0.1:5555/x",
            "ws://127.0.0.1.evil.com:5555/x", // suffix smuggle
            "ws://localhost.evil.com:5555/x",
            "ws://localhost.:5555/x", // trailing dot
            "ws://127.0.0.1.:5555/x",
            "ws://127.0.0.1/x", // missing port
            "ws://localhost/x",
        ] {
            assert!(owned_ws_request(5555, url).is_err(), "must reject {url:?}");
        }
    }

    /// Bypass regressions: the old hand-rolled parser ended the authority at
    /// `/` only and took text after the last `@` as the host, so BOTH of
    /// these were accepted for owned port 5555 while the CONNECTOR (which
    /// ends the authority at the first `/`, `?`, or `#`) dials
    /// `192.0.2.1:9000`. Validated through the same `owned_ws_request`
    /// production dials: the connector parses identically because it reads
    /// the same `request.uri()`.
    #[test]
    fn owned_ws_request_rejects_query_fragment_host_smuggle() {
        let q = "ws://192.0.2.1:9000?@127.0.0.1:5555/";
        let q_err = owned_ws_request(5555, q).expect_err("query smuggle must be rejected");
        debug_eprintln!("owned confinement rejects query-smuggle url {q}: {q_err}");
        let f = "ws://192.0.2.1:9000#@127.0.0.1:5555/";
        let f_err = owned_ws_request(5555, f).expect_err("fragment smuggle must be rejected");
        debug_eprintln!("owned confinement rejects fragment-smuggle url {f}: {f_err}");
    }

    /// Budget helper through the SAME `startup_remaining` production uses: a
    /// fresh start yields the remaining budget, an expired start yields
    /// `None` (the timeout error), and the boundary is already expired - a
    /// handshake completing AT expiry is late (Tokio's `timeout` polls the
    /// inner future first, so completion at expiry would otherwise read as
    /// success).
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

    /// Composition: squatter `/json/version` endpoints resolve over a REAL
    /// local listener and are then rejected by the SAME `owned_ws_request`
    /// production dials. Covers the plain foreign endpoint AND the crafted
    /// query/fragment smuggle shapes (which carry the owned port after the
    /// `@`, exactly what the old parser accepted). Bounded (the fake
    /// answers immediately on loopback) and local only.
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

    /// Owned-launch retry (a): two early-child exits then success ÔåÆ the
    /// launch succeeds on attempt 3 and the attempt closure ran 3 times.
    /// Scripted closures through the SAME `retry_attempts` production uses.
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

    /// Owned-launch retry (b): a NON-retryable error (the squatter
    /// confinement rejection) surfaces immediately ÔÇö the closure runs once,
    /// no port re-roll. The predicate table asserts the boundary directly:
    /// only the early-child-exit signal retries; confinement rejections,
    /// unknown child state (`try_wait` failures), and timeouts never do.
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

    /// Owned-launch retry (c): exhausting the bound surfaces the LAST error
    /// unchanged ÔÇö exactly what the final attempt reported, so nothing is
    /// hidden.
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
