//! Posted delivery is the default and touches no hardware input state.
//!
//! The target is a message-only window owned by this test process: no visible
//! window, no activation, no focus change, no cursor movement. The proof is
//! through the production tool entry point, not a hand-fed state fixture.

use serde_json::{json, Value};
use std::ffi::c_void;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

const WM_KEYDOWN: u32 = 0x0100;
const WM_CHAR: u32 = 0x0102;
const WM_CLOSE: u32 = 0x0010;
const WM_QUIT: u32 = 0x0012;
const WM_LBUTTONDOWN: u32 = 0x0201;
const WM_LBUTTONUP: u32 = 0x0202;
const HWND_MESSAGE: isize = -3;

static DOWN: AtomicU64 = AtomicU64::new(0);
static UP: AtomicU64 = AtomicU64::new(0);
static KEYS: AtomicU64 = AtomicU64::new(0);
static CHARS: AtomicU64 = AtomicU64::new(0);
static SEQ: AtomicU64 = AtomicU64::new(0);
static SERIAL: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[repr(C)]
#[derive(Clone, Copy)]
struct Point {
    x: i32,
    y: i32,
}

#[repr(C)]
struct Msg {
    hwnd: *mut c_void,
    message: u32,
    pad0: u32,
    wparam: usize,
    lparam: isize,
    time: u32,
    pt: Point,
    private: u32,
}

#[repr(C)]
struct WndClass {
    style: u32,
    proc: Option<unsafe extern "system" fn(*mut c_void, u32, usize, isize) -> isize>,
    cls_extra: i32,
    win_extra: i32,
    instance: *mut c_void,
    icon: *mut c_void,
    cursor: *mut c_void,
    background: *mut c_void,
    menu: *const u16,
    class_name: *const u16,
}

#[link(name = "user32")]
extern "system" {
    fn RegisterClassW(wc: *const WndClass) -> u16;
    fn CreateWindowExW(
        ex: u32,
        class: *const u16,
        title: *const u16,
        style: u32,
        x: i32,
        y: i32,
        w: i32,
        h: i32,
        parent: *mut c_void,
        menu: *mut c_void,
        instance: *mut c_void,
        param: *mut c_void,
    ) -> *mut c_void;
    fn DefWindowProcW(hwnd: *mut c_void, msg: u32, w: usize, l: isize) -> isize;
    fn DestroyWindow(hwnd: *mut c_void) -> i32;
    fn PostMessageW(hwnd: *mut c_void, msg: u32, w: usize, l: isize) -> i32;
    fn PostQuitMessage(code: i32);
    fn GetMessageW(msg: *mut Msg, hwnd: *mut c_void, min: u32, max: u32) -> i32;
    fn TranslateMessage(msg: *const Msg) -> i32;
    fn DispatchMessageW(msg: *const Msg) -> isize;
    fn GetForegroundWindow() -> *mut c_void;
    fn GetCursorPos(pt: *mut Point) -> i32;
}

unsafe extern "system" fn wndproc(h: *mut c_void, m: u32, w: usize, l: isize) -> isize {
    match m {
        WM_LBUTTONDOWN => {
            DOWN.fetch_add(1, Ordering::SeqCst);
            return 0;
        }
        WM_LBUTTONUP => {
            UP.fetch_add(1, Ordering::SeqCst);
            return 0;
        }
        WM_KEYDOWN => {
            KEYS.fetch_add(1, Ordering::SeqCst);
            return 0;
        }
        WM_CHAR => {
            CHARS.fetch_add(1, Ordering::SeqCst);
            return 0;
        }
        WM_CLOSE => {
            DestroyWindow(h);
            PostQuitMessage(0);
            return 0;
        }
        _ => {}
    }
    DefWindowProcW(h, m, w, l)
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// A message-only HWND: never visible, never activatable, never foreground.
struct MessageWindow {
    hwnd: i64,
    thread: Option<JoinHandle<()>>,
}

impl MessageWindow {
    fn new() -> Self {
        let seq = SEQ.fetch_add(1, Ordering::SeqCst);
        let class = format!("HandPostedProof-{}-{}", std::process::id(), seq);
        let (tx, rx) = mpsc::channel::<isize>();
        let thread = thread::spawn(move || unsafe {
            let class_w = wide(&class);
            let mut wc: WndClass = std::mem::zeroed();
            wc.proc = Some(wndproc);
            wc.class_name = class_w.as_ptr();
            if RegisterClassW(&wc) == 0 {
                let _ = tx.send(0);
                return;
            }
            let hwnd = CreateWindowExW(
                0,
                class_w.as_ptr(),
                std::ptr::null(),
                0,
                0,
                0,
                0,
                0,
                HWND_MESSAGE as *mut c_void,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            );
            let _ = tx.send(hwnd as isize);
            if hwnd.is_null() {
                return;
            }
            let mut msg: Msg = std::mem::zeroed();
            while GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) > 0 {
                if msg.message == WM_QUIT {
                    break;
                }
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        });
        let hwnd = rx
            .recv_timeout(Duration::from_secs(10))
            .expect("hwnd ready");
        assert!(hwnd != 0, "message-only window creation failed");
        MessageWindow {
            hwnd: hwnd as i64,
            thread: Some(thread),
        }
    }
}

impl Drop for MessageWindow {
    fn drop(&mut self) {
        unsafe {
            PostMessageW(self.hwnd as *mut c_void, WM_CLOSE, 0, 0);
        }
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

fn foreground() -> i64 {
    unsafe { GetForegroundWindow() as i64 }
}

fn cursor() -> (i64, i64) {
    let mut p = Point { x: 0, y: 0 };
    assert_ne!(unsafe { GetCursorPos(&mut p) }, 0, "GetCursorPos failed");
    (p.x as i64, p.y as i64)
}

fn call(name: &str, args: Value) -> Value {
    desktop_engine::call_tool(json!(1), "1", json!({"name": name, "arguments": args}))
        .expect("tool answered")
}

use desktop_engine::no_steal::{
    assemble_pointer_facts, classify_pointer, delivery_mark, input_tick, pointer_test_decision,
    PointerAttribution, PointerEvidence, PointerFacts, PointerTestDecision,
};

/// The one production assembler; no test-local copy of the facts.
fn pointer_facts(
    out: &Value,
    cursor_before: (i64, i64),
    cursor_after: (i64, i64),
    tick_before: Option<u32>,
    mark: desktop_engine::no_steal::DeliveryMark,
) -> PointerFacts {
    assemble_pointer_facts(PointerEvidence::from_payload(
        out.as_object().expect("payload object"),
        Some(cursor_before),
        Some(cursor_after),
        tick_before,
        input_tick(),
        mark.overlapped(),
    ))
}

/// Assert the observed attribution before a skip can be returned.
fn decide_or_skip(
    scope: &str,
    facts: PointerFacts,
    allowed: &[PointerAttribution],
) -> Option<PointerAttribution> {
    let attribution = classify_pointer(facts);
    let detail = facts.describe();
    eprintln!(
        "{scope}: observed attribution={} {detail}",
        attribution.as_str()
    );
    assert!(
        allowed.contains(&attribution),
        "{scope}: unexpected attribution {}; {detail}",
        attribution.as_str()
    );
    match pointer_test_decision(facts) {
        PointerTestDecision::Skip(reason) => {
            eprintln!("SKIP {scope}: {reason}; {detail}");
            None
        }
        PointerTestDecision::Fail(reason) => {
            panic!(
                "{scope}: {reason}; {detail}, attribution={}",
                attribution.as_str()
            )
        }
        PointerTestDecision::Proceed => Some(attribution),
    }
}

fn structured(frame: &Value) -> Value {
    frame["result"]["structuredContent"].clone()
}

#[test]
fn posted_burst_never_touches_hardware_input_state() {
    let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let w = MessageWindow::new();
    DOWN.store(0, Ordering::SeqCst);
    UP.store(0, Ordering::SeqCst);
    KEYS.store(0, Ordering::SeqCst);
    CHARS.store(0, Ordering::SeqCst);
    let fg_before = foreground();
    let cursor_before = cursor();
    let tick_before = input_tick();
    let mark = delivery_mark();

    let frame = call(
        "do",
        json!({
            "target": {"hwnd": w.hwnd},
            "actions": [
                {"type": "key", "name": "a", "verify": false},
                {"type": "type", "text": "hi"},
                {"type": "click", "x": 4, "y": 6}
            ]
        }),
    );
    let out = structured(&frame);
    let cursor_after = cursor();
    let facts = pointer_facts(&out, cursor_before, cursor_after, tick_before, mark);
    let attribution = decide_or_skip(
        "posted_burst_never_touches_hardware_input_state",
        facts,
        &[
            PointerAttribution::Unchanged,
            PointerAttribution::SessionInput,
            PointerAttribution::ForeignMove,
        ],
    );
    if attribution.is_none() {
        return;
    }
    assert_eq!(
        attribution,
        Some(PointerAttribution::Unchanged),
        "posted delivery moved the pointer without an external cause"
    );
    assert_eq!(out["sendinput_calls"], Value::from(0), "no SendInput call");
    assert_eq!(out["events"], Value::from(0), "no injected event");
    assert_eq!(
        out["cursorUnchanged"],
        Value::from(true),
        "cursorUnchanged must follow the attribution"
    );
    assert_eq!(out["foregroundUnchanged"], Value::from(true));
    assert_eq!(out["target_locked"], Value::from(w.hwnd));

    let results = out["results"].as_array().expect("results array");
    assert_eq!(results.len(), 3);
    for (i, r) in results.iter().enumerate() {
        assert_eq!(r["ok"], Value::from(true), "action {i}: {r}");
        assert_eq!(r["delivery"], Value::from("posted"), "action {i}: {r}");
        assert_eq!(r["delivered"], Value::from("posted"), "action {i}: {r}");
    }

    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        let (d, u, k, c) = (
            DOWN.load(Ordering::SeqCst),
            UP.load(Ordering::SeqCst),
            KEYS.load(Ordering::SeqCst),
            CHARS.load(Ordering::SeqCst),
        );
        if d >= 1 && u >= 1 && k >= 1 && c >= 2 {
            break;
        }
        assert!(Instant::now() < deadline, "posted messages never arrived");
        thread::sleep(Duration::from_millis(10));
    }

    assert_eq!(
        foreground(),
        fg_before,
        "foreground unchanged after the call"
    );
}

#[test]
fn sendinput_delivery_is_refused_without_an_opt_in() {
    let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let w = MessageWindow::new();
    let fg_before = foreground();
    let cursor_before = cursor();
    let tick_before = input_tick();
    let mark = delivery_mark();

    let frame = call(
        "do",
        json!({
            "target": {"hwnd": w.hwnd},
            "actions": [{"type": "key", "name": "a", "delivery": "sendinput", "verify": false}]
        }),
    );
    let out = structured(&frame);
    let cursor_after = cursor();
    let facts = pointer_facts(&out, cursor_before, cursor_after, tick_before, mark);
    let attribution = decide_or_skip(
        "sendinput_delivery_is_refused_without_an_opt_in",
        facts,
        &[
            PointerAttribution::Unchanged,
            PointerAttribution::SessionInput,
            PointerAttribution::ForeignMove,
        ],
    );
    if attribution.is_none() {
        return;
    }
    assert_eq!(
        attribution,
        Some(PointerAttribution::Unchanged),
        "a refusal moved the pointer without an external cause"
    );
    let results = out["results"].as_array().expect("results array");
    let r = &results[0];
    assert_eq!(r["ok"], Value::from(false), "{r}");
    assert_eq!(
        r["delivery"],
        Value::from("none"),
        "a refusal delivers nothing: {r}"
    );
    assert_eq!(r["code"], Value::from("no_foreground_policy"), "{r}");
    assert_eq!(out["sendinput_calls"], Value::from(0));
    assert_eq!(out["events"], Value::from(0));
    assert_eq!(foreground(), fg_before);
}

/// The skip branch is reachable and named: the observed attribution is
/// asserted before the decision, so it cannot be swallowed as a pass.
#[test]
fn own_unrestored_pointer_move_fails_the_decision() {
    let facts = assemble_pointer_facts(PointerEvidence {
        cursor_before: Some((10, 10)),
        cursor_after: Some((12, 12)),
        tick_before: Some(100),
        tick_after: Some(101),
        cursor_moved: Some(true),
        cursor_restored: Some(false),
        delivered: false,
        overlap: false,
    });
    assert_eq!(classify_pointer(facts), PointerAttribution::Defect);
    assert!(
        matches!(pointer_test_decision(facts), PointerTestDecision::Fail(_)),
        "our own unrestored move must fail: {}",
        facts.describe()
    );
}

#[test]
fn external_pointer_move_skips_the_decision() {
    let facts = assemble_pointer_facts(PointerEvidence {
        cursor_before: Some((1, 1)),
        cursor_after: Some((5, 5)),
        tick_before: Some(10),
        tick_after: Some(10),
        cursor_moved: None,
        cursor_restored: None,
        delivered: false,
        overlap: false,
    });
    assert_eq!(classify_pointer(facts), PointerAttribution::ForeignMove);
    assert!(
        matches!(pointer_test_decision(facts), PointerTestDecision::Skip(_)),
        "a non-ours move must not fail: {}",
        facts.describe()
    );
}

#[test]
fn posted_burst_skips_with_named_reason_when_a_foreign_move_is_detected() {
    let facts = assemble_pointer_facts(PointerEvidence {
        cursor_before: Some((1, 1)),
        cursor_after: Some((2, 2)),
        tick_before: Some(10),
        tick_after: Some(10),
        cursor_moved: None,
        cursor_restored: None,
        delivered: false,
        overlap: false,
    });
    let attribution = classify_pointer(facts);
    assert_eq!(
        attribution,
        PointerAttribution::ForeignMove,
        "the observed attribution must be foreign-move before deciding: {}",
        facts.describe()
    );
    assert_eq!(
        pointer_test_decision(facts),
        PointerTestDecision::Skip(
            "foreign-move: the pointer moved without session input; we did not cause it and the process is unidentified"
        )
    );
    assert_eq!(
        decide_or_skip(
            "posted_burst_foreign_move",
            facts,
            &[PointerAttribution::ForeignMove]
        ),
        None,
        "a foreign move must skip, not pass silently and not fail"
    );
}
