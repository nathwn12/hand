//! Session-scoped always-warm live frame ring (0.12.0 continuous eyes).
//!
//! Hand's MCP server is request/response, so the model cannot see while a
//! multi-step action runs the way a continuous video feed would. While a
//! watch session is active, one background thread captures the full virtual
//! desktop (`display=-1`) at a bounded cadence into an 8-frame ring, so
//! `screen` and session metadata can read the latest frame with zero fresh
//! capture latency.
//!
//! Capture reuses `screen_eyes::capture_frame`, which is background-safe:
//! no pointer move, no focus/z-order change, no clipboard (ADR-0006 no-steal).
//! The thread stops on `stop()` or when the cancel token is set, and is
//! always joined before `stop()` returns.

use serde_json::{json, Value};
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, Mutex, MutexGuard};
use std::time::{Duration, Instant};

const RING_CAP: usize = 8;
const DEFAULT_INTERVAL_MS: u64 = 100;
const MIN_INTERVAL_MS: u64 = 20;
const MAX_INTERVAL_MS: u64 = 5_000;
const CANCEL_POLL_MS: u64 = 10;
const CANCEL_KEY: &str = "desktop-watch";

struct Frame {
    value: Value,
    captured_at: Instant,
}

struct WatchState {
    frames: Mutex<VecDeque<Frame>>,
    generation: AtomicU64,
    last_capture_ms: AtomicU64,
}

impl WatchState {
    fn new(generation: u64) -> Self {
        Self {
            frames: Mutex::new(VecDeque::with_capacity(RING_CAP)),
            generation: AtomicU64::new(generation),
            last_capture_ms: AtomicU64::new(0),
        }
    }
}

struct WatchSession {
    stop: Arc<AtomicBool>,
    handle: Option<std::thread::JoinHandle<()>>,
    state: Arc<WatchState>,
    ocr: bool,
    interval_ms: u64,
}

static SESSION: LazyLock<Mutex<Option<WatchSession>>> = LazyLock::new(|| Mutex::new(None));
static GENERATION: AtomicU64 = AtomicU64::new(0);

fn guard() -> MutexGuard<'static, Option<WatchSession>> {
    SESSION.lock().unwrap_or_else(|p| p.into_inner())
}

fn status_of(g: &Option<WatchSession>) -> Value {
    let Some(s) = g else {
        return json!({"active": false});
    };
    let frames = s.state.frames.lock().unwrap_or_else(|p| p.into_inner());
    let frame_age_ms = frames
        .back()
        .map(|f| f.captured_at.elapsed().as_millis() as u64)
        .unwrap_or(0);
    json!({
        "active": true,
        "frames": frames.len(),
        "generation": s.state.generation.load(Ordering::Relaxed),
        "ocr": s.ocr,
        "interval_ms": s.interval_ms,
        "last_capture_ms": s.state.last_capture_ms.load(Ordering::Relaxed),
        "frame_age_ms": frame_age_ms,
    })
}

fn receipt(status: Value) -> Value {
    let mut out = status;
    if let Some(m) = out.as_object_mut() {
        m.insert("ok".to_string(), Value::from(true));
        m.insert("action".to_string(), Value::from("watch"));
        m.insert("watching".to_string(), Value::from(true));
    }
    out
}

/// Start (or observe an already-running) continuous watch session.
/// Starting twice is idempotent: no second thread, no state reset.
pub fn start(ocr: bool, interval_ms: Option<u64>) -> Result<Value, String> {
    let interval_ms = interval_ms
        .unwrap_or(DEFAULT_INTERVAL_MS)
        .clamp(MIN_INTERVAL_MS, MAX_INTERVAL_MS);
    let mut g = guard();
    if let Some(s) = g.as_ref() {
        if !s.stop.load(Ordering::SeqCst) {
            return Ok(receipt(status_of(&g)));
        }
    }
    let generation = GENERATION.fetch_add(1, Ordering::SeqCst) + 1;
    let stop = crate::cancel::register(CANCEL_KEY);
    let state = Arc::new(WatchState::new(generation));
    let thread_stop = stop.clone();
    let thread_state = state.clone();
    let handle = std::thread::Builder::new()
        .name("hand-watch".to_string())
        .spawn(move || loop_body(thread_stop, thread_state, ocr, interval_ms))
        .map_err(|e| format!("watch thread spawn failed: {e}"))?;
    *g = Some(WatchSession {
        stop,
        handle: Some(handle),
        state,
        ocr,
        interval_ms,
    });
    Ok(receipt(status_of(&g)))
}

/// Stop the watch session and join its capture thread. Safe when inactive.
pub fn stop() -> Value {
    let taken = {
        let mut g = guard();
        g.take().map(|s| {
            s.stop.store(true, Ordering::SeqCst);
            (s.stop, s.handle)
        })
    };
    if let Some((stop, handle)) = taken {
        if let Some(h) = handle {
            let _ = h.join();
        }
        if crate::cancel::get(CANCEL_KEY).is_some_and(|t| Arc::ptr_eq(&t, &stop)) {
            crate::cancel::remove(CANCEL_KEY);
        }
    }
    json!({"ok": true, "action": "unwatch", "watching": false})
}

/// Compact watch status; `{"active": false}` when no session is running.
pub fn status_value() -> Value {
    let g = guard();
    status_of(&g)
}

/// Latest compact screen-eyes frame from the warm ring, with watch metadata.
/// Returns `None` when no watch frame has been captured yet.
pub fn latest_frame() -> Option<Value> {
    let cloned = {
        let g = guard();
        let s = g.as_ref()?;
        let frames = s.state.frames.lock().unwrap_or_else(|p| p.into_inner());
        frames.back()?.value.clone()
    };
    let mut value = cloned;
    annotate_frame(&mut value);
    Some(value)
}

/// Attach `watch`, `frame_age_ms` and `generation` to a screen-eyes frame.
/// No-op when no watch session is active.
pub fn annotate_frame(frame: &mut Value) {
    let watch = status_value();
    if watch.get("active").and_then(Value::as_bool) != Some(true) {
        return;
    }
    if let Some(m) = frame.as_object_mut() {
        m.insert("watch".to_string(), watch.clone());
        if let Some(age) = watch.get("frame_age_ms") {
            m.insert("frame_age_ms".to_string(), age.clone());
        }
        if let Some(gen) = watch.get("generation") {
            m.insert("generation".to_string(), gen.clone());
        }
    }
}

fn loop_body(stop: Arc<AtomicBool>, state: Arc<WatchState>, ocr: bool, interval_ms: u64) {
    crate::cancel::set_current(stop.clone());
    while !stop.load(Ordering::SeqCst) && !crate::cancel::cancelled() {
        let started = Instant::now();
        let outcome = std::panic::catch_unwind(|| crate::screen_eyes::capture_frame(-1, None, ocr));
        if let Ok(Ok(value)) = outcome {
            state
                .last_capture_ms
                .store(started.elapsed().as_millis() as u64, Ordering::Relaxed);
            let mut frames = state.frames.lock().unwrap_or_else(|p| p.into_inner());
            if frames.len() >= RING_CAP {
                frames.pop_front();
            }
            frames.push_back(Frame {
                value,
                captured_at: Instant::now(),
            });
        }
        // Derived cadence guard: never spin faster than the capture that
        // just completed, so slow OCR frames do not saturate the ring.
        let effective_ms = interval_ms.max(state.last_capture_ms.load(Ordering::Relaxed));
        let deadline = started + Duration::from_millis(effective_ms);
        while !stop.load(Ordering::SeqCst) && !crate::cancel::cancelled() {
            let now = Instant::now();
            if now >= deadline {
                break;
            }
            std::thread::sleep((deadline - now).min(Duration::from_millis(CANCEL_POLL_MS)));
        }
    }
    crate::cancel::clear_current();
}

#[cfg(test)]
mod tests {
    use super::*;

    static TEST_LOCK: LazyLock<Mutex<()>> = LazyLock::new(|| Mutex::new(()));

    fn install_inert(ocr: bool, interval_ms: u64) -> u64 {
        let generation = GENERATION.fetch_add(1, Ordering::SeqCst) + 1;
        let stop = crate::cancel::register(CANCEL_KEY);
        *guard() = Some(WatchSession {
            stop,
            handle: None,
            state: Arc::new(WatchState::new(generation)),
            ocr,
            interval_ms,
        });
        generation
    }

    #[test]
    fn status_and_stop_when_no_watch_is_active() {
        let _t = TEST_LOCK.lock().unwrap_or_else(|p| p.into_inner());
        let _ = stop();
        assert_eq!(status_value(), json!({"active": false}));
        assert!(latest_frame().is_none());
        let s = stop();
        assert_eq!(s["ok"], json!(true));
        assert_eq!(s["action"], json!("unwatch"));
        assert_eq!(s["watching"], json!(false));
        assert_eq!(status_value(), json!({"active": false}));
    }

    #[test]
    fn start_is_idempotent_and_stop_clears_the_session() {
        let _t = TEST_LOCK.lock().unwrap_or_else(|p| p.into_inner());
        let _ = stop();
        let generation = install_inert(true, 100);
        let first = start(true, Some(100)).expect("first start");
        assert_eq!(first["ok"], json!(true));
        assert_eq!(first["action"], json!("watch"));
        assert_eq!(first["watching"], json!(true));
        assert_eq!(first["active"], json!(true));
        assert_eq!(first["generation"], json!(generation));
        assert_eq!(first["ocr"], json!(true));
        assert_eq!(first["interval_ms"], json!(100));
        assert!(guard().as_ref().is_some_and(|s| s.handle.is_none()));
        let second = start(false, Some(500)).expect("idempotent start");
        assert_eq!(second["generation"], json!(generation));
        assert_eq!(second["ocr"], json!(true));
        assert_eq!(second["interval_ms"], json!(100));
        let stopped = stop();
        assert_eq!(stopped["watching"], json!(false));
        assert_eq!(status_value(), json!({"active": false}));
        assert_eq!(stop()["ok"], json!(true));
    }

    #[test]
    fn status_and_latest_frame_report_ring_metadata() {
        let _t = TEST_LOCK.lock().unwrap_or_else(|p| p.into_inner());
        let _ = stop();
        let generation = install_inert(false, 50);
        let state = guard().as_ref().expect("session").state.clone();
        state.last_capture_ms.store(7, Ordering::SeqCst);
        state
            .frames
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .push_back(Frame {
                value: json!({"ok": true, "capture_ms": 7}),
                captured_at: Instant::now(),
            });
        let status = status_value();
        assert_eq!(status["active"], json!(true));
        assert_eq!(status["frames"], json!(1));
        assert_eq!(status["generation"], json!(generation));
        assert_eq!(status["ocr"], json!(false));
        assert_eq!(status["interval_ms"], json!(50));
        assert_eq!(status["last_capture_ms"], json!(7));
        assert!(status["frame_age_ms"].as_u64().is_some());
        let frame = latest_frame().expect("warm frame");
        assert_eq!(frame["ok"], json!(true));
        assert_eq!(frame["capture_ms"], json!(7));
        assert_eq!(frame["frame_age_ms"], status["frame_age_ms"]);
        assert_eq!(frame["generation"], json!(generation));
        assert_eq!(frame["watch"], status);
        let _ = stop();
    }
}
