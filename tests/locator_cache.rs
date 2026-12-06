//! Rung 2b: the read-path snapshot memo. Every test drives the real fixture
//! through `desktop_engine::call_tool` and reads process counters as deltas.
//! No mocks, no foreground or cursor changes. A pinned id is a historical
//! read token, not a freshness proof: the tests state which property each
//! one proves.

#![allow(dead_code)]

mod baseline_layout {
    include!("desktop_fixture/baseline_layout.rs");
}

use serde_json::{json, Map, Value};

use std::ffi::c_void;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Mutex;
use std::time::{Duration, Instant};

static SERIAL: Mutex<()> = Mutex::new(());

const WM_CLOSE: u32 = 0x0010;
const WM_KEYDOWN: u32 = 0x0100;

#[link(name = "user32")]
extern "system" {
    fn EnumWindows(
        cb: Option<unsafe extern "system" fn(*mut c_void, isize) -> i32>,
        l: isize,
    ) -> i32;
    fn GetClassNameW(hwnd: *mut c_void, buf: *mut u16, max: i32) -> i32;
    fn GetWindowThreadProcessId(hwnd: *mut c_void, pid: *mut u32) -> u32;
    fn PostMessageW(hwnd: *mut c_void, msg: u32, w: usize, l: isize) -> i32;
    fn IsWindow(hwnd: *mut c_void) -> i32;

}

struct ClassPidScan {
    class: String,
    pid: u32,
    hits: Vec<i64>,
}

unsafe extern "system" fn class_pid_cb(hwnd: *mut c_void, l: isize) -> i32 {
    let scan = &mut *(l as *mut ClassPidScan);
    let mut buf = [0u16; 256];
    let n = unsafe { GetClassNameW(hwnd, buf.as_mut_ptr(), buf.len() as i32) };
    if n > 0 && String::from_utf16_lossy(&buf[..n as usize]) == scan.class {
        let mut pid = 0u32;
        unsafe { GetWindowThreadProcessId(hwnd, &mut pid) };
        if pid == scan.pid {
            scan.hits.push(hwnd as i64);
        }
    }
    1
}

fn hwnd_of_class_and_pid(class: &str, pid: u32) -> Option<i64> {
    let mut scan = ClassPidScan {
        class: class.to_string(),
        pid,
        hits: Vec::new(),
    };
    unsafe {
        EnumWindows(Some(class_pid_cb), &mut scan as *mut ClassPidScan as isize);
    }
    scan.hits.first().copied()
}

fn build_fixture() -> PathBuf {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let src = root.join("tests").join("desktop_fixture");
    let dir = Path::new(r"C:\Users\nathan\AppData\Local\Temp\opencode\hand-fixture-src");
    fs::create_dir_all(dir).expect("fixture dir");
    for name in ["baseline_app.rs", "baseline_layout.rs"] {
        fs::copy(src.join(name), dir.join(name)).expect("copy fixture source");
    }
    let exe = dir.join("hand_baseline_fixture.exe");
    let out = Command::new("rustc")
        .arg("--edition")
        .arg("2021")
        .arg("-A")
        .arg("warnings")
        .arg("-o")
        .arg(&exe)
        .arg(dir.join("baseline_app.rs"))
        .current_dir(dir)
        .output()
        .expect("run rustc");
    assert!(
        out.status.success(),
        "rustc failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    exe
}

struct Fixture {
    child: Child,
    hwnd: i64,
}

impl Fixture {
    fn start(exe: &Path) -> Self {
        let mut cmd = Command::new(exe);
        cmd.stdout(Stdio::null()).stderr(Stdio::null());
        let child = cmd.spawn().expect("spawn fixture");
        let pid = child.id();
        let deadline = Instant::now() + Duration::from_secs(20);
        let hwnd = loop {
            if let Some(h) = hwnd_of_class_and_pid(baseline_layout::WINDOW_CLASS, pid) {
                break h;
            }
            assert!(Instant::now() < deadline, "fixture window never appeared");
            std::thread::sleep(Duration::from_millis(20));
        };
        Self { child, hwnd }
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        unsafe {
            PostMessageW(self.hwnd as *mut c_void, WM_CLOSE, 0, 0);
        }
        let _ = self.child.wait();
    }
}

fn call(name: &str, args: Value) -> Value {
    let params = json!({ "name": name, "arguments": args });
    let frame =
        desktop_engine::call_tool(json!(1), "locator-cache", params).expect("tool answered");
    assert!(frame.get("result").is_some(), "missing result: {frame}");
    assert_ne!(
        frame["result"]["isError"].as_bool(),
        Some(true),
        "tool failed: {frame}"
    );
    frame
}

fn payload(frame: &Value) -> Value {
    frame["result"]["structuredContent"].clone()
}

fn snap() -> Map<String, Value> {
    match desktop_engine::baseline_snapshot() {
        Value::Object(m) => m,
        other => panic!("bad baseline snapshot: {other}"),
    }
}

fn delta(before: &Map<String, Value>, after: &Map<String, Value>, key: &str) -> u64 {
    let a = before.get(key).and_then(Value::as_u64).unwrap_or(0);
    let b = after.get(key).and_then(Value::as_u64).unwrap_or(0);
    b.saturating_sub(a)
}

fn names(entries: &Value) -> Vec<String> {
    entries
        .as_array()
        .expect("elements array")
        .iter()
        .map(|e| e["name"].as_str().unwrap_or("").to_string())
        .collect()
}

fn keys(entries: &Value) -> Vec<String> {
    entries
        .as_array()
        .expect("elements array")
        .iter()
        .map(|e| e["key"].as_str().unwrap_or("").to_string())
        .collect()
}

/// Mutate the fixture's STATIC child with no `desktop_do` at all. The window
/// procedure handles WM_KEYDOWN and renames control id 15.
fn mutate_static_externally(hwnd: i64) {
    assert_ne!(
        unsafe { PostMessageW(hwnd as *mut c_void, WM_KEYDOWN, 0, 0) },
        0,
        "the mutation message must be posted"
    );
    std::thread::sleep(Duration::from_millis(120));
}

#[test]
fn pinned_read_serves_without_a_walk_and_echoes_the_id() {
    let _guard = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let exe = build_fixture();
    let fx = Fixture::start(&exe);
    let start = snap();

    let first = payload(&call(
        "elements",
        json!({ "hwnd": fx.hwnd, "max_depth": 1 }),
    ));
    assert_eq!(
        delta(&start, &snap(), "walk_count"),
        1,
        "the snapshot-creating read must walk exactly once"
    );
    let snapshot_id = first["snapshot_id"]
        .as_u64()
        .expect("fresh read must return snapshot_id");
    assert!(snapshot_id > 0, "a successful walk issues a positive id");
    let entries = first["elements"]
        .as_array()
        .expect("elements array")
        .clone();
    assert!(!entries.is_empty(), "fixture must expose controls");

    let before_second = snap();
    let second = payload(&call(
        "elements",
        json!({ "hwnd": fx.hwnd, "max_depth": 1, "snapshot_id": snapshot_id }),
    ));
    assert_eq!(
        delta(&before_second, &snap(), "walk_count"),
        0,
        "a pinned second read must not walk"
    );
    assert_eq!(second["snapshot_id"].as_u64(), Some(snapshot_id));
    assert_eq!(
        second["elements"].as_array().expect("elements array"),
        &entries,
        "the pinned read must return the identical element set"
    );

    // query/role/offset are view parameters, not memo key fields: they hit
    // the same tree, and fp#ordinal matches a fresh walk of the same view.
    let mut view_args = json!({
        "hwnd": fx.hwnd,
        "max_depth": 1,
        "snapshot_id": snapshot_id,
        "query": "OK",
        "role": "Button",
        "offset": 1
    });
    let before_view = snap();
    let pinned_view = payload(&call("elements", view_args.clone()));
    assert_eq!(
        delta(&before_view, &snap(), "walk_count"),
        0,
        "a filtered, paged view must still hit the pinned tree"
    );
    let pinned_keys = keys(&pinned_view["elements"]);
    assert!(
        pinned_keys.len() > 1,
        "the view must have more than one entry after offset 1: {pinned_keys:?}"
    );
    view_args
        .as_object_mut()
        .expect("view args are an object")
        .remove("snapshot_id");
    let fresh_view = payload(&call("elements", view_args));
    assert_eq!(
        pinned_keys,
        keys(&fresh_view["elements"]),
        "fp#ordinal of a pinned view must match a fresh walk of that view"
    );
}

#[test]
fn a_do_retires_the_pinned_id() {
    let _guard = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let exe = build_fixture();
    let fx = Fixture::start(&exe);

    let first = payload(&call(
        "elements",
        json!({ "hwnd": fx.hwnd, "max_depth": 1 }),
    ));
    let snapshot_id = first["snapshot_id"]
        .as_u64()
        .expect("fresh read must return snapshot_id");
    assert!(names(&first["elements"]).contains(&"Static-15".to_string()));
    // Prove the memo first: this id must replay with zero walks. Without
    // that proof the post-do fresh walk also happens with the memo removed.
    let before_hit = snap();
    let hit = payload(&call(
        "elements",
        json!({ "hwnd": fx.hwnd, "max_depth": 1, "snapshot_id": snapshot_id }),
    ));
    assert_eq!(
        delta(&before_hit, &snap(), "walk_count"),
        0,
        "the pinned id must hit before the do, or this test cannot detect memo removal"
    );
    assert_eq!(hit["snapshot_id"].as_u64(), Some(snapshot_id));

    let done = call(
        "do",
        json!({
            "target": { "hwnd": fx.hwnd },
            "actions": [{ "type": "key", "name": "a", "verify": false }]
        }),
    );
    assert_eq!(
        done["result"]["structuredContent"]["failed"].as_u64(),
        Some(0),
        "the mutating do must succeed: {done}"
    );

    let before_replay = snap();
    let replay = payload(&call(
        "elements",
        json!({ "hwnd": fx.hwnd, "max_depth": 1, "snapshot_id": snapshot_id }),
    ));
    assert_eq!(
        delta(&before_replay, &snap(), "walk_count"),
        1,
        "a retired id must trigger exactly one fresh walk"
    );
    let replay_names = names(&replay["elements"]);
    assert!(replay_names.contains(&"Static-15-MUTATED".to_string()));
    assert!(!replay_names.contains(&"Static-15".to_string()));
    let fresh_id = replay["snapshot_id"].as_u64().expect("fresh id");
    assert_ne!(fresh_id, snapshot_id, "a fresh walk issues a new id");
    assert!(fresh_id > 0);
}

#[test]
fn external_edit_is_undetected_and_a_stale_pin_replays_the_old_tree() {
    let _guard = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let exe = build_fixture();
    let fx = Fixture::start(&exe);

    let first = payload(&call(
        "elements",
        json!({ "hwnd": fx.hwnd, "max_depth": 1 }),
    ));
    let snapshot_id = first["snapshot_id"].as_u64().expect("snapshot id");
    assert!(names(&first["elements"]).contains(&"Static-15".to_string()));

    // No do runs here, so the process generation must stay put. This test
    // locks the documented limitation: an external change is NOT detected.
    let generation_before =
        desktop_engine::shot::MUTATION_GENERATION.load(std::sync::atomic::Ordering::Relaxed);
    mutate_static_externally(fx.hwnd);
    let generation_after =
        desktop_engine::shot::MUTATION_GENERATION.load(std::sync::atomic::Ordering::Relaxed);
    assert_eq!(
        generation_before, generation_after,
        "the external mutation must not bump the process generation"
    );

    // Confirm the live window really changed using a different depth, so
    // this probe cannot hit the pinned depth-1 snapshot.
    let live = payload(&call(
        "elements",
        json!({ "hwnd": fx.hwnd, "max_depth": 2 }),
    ));
    assert!(
        names(&live["elements"]).contains(&"Static-15-MUTATED".to_string()),
        "the fixture mutation must be visible to a fresh walk"
    );

    let before_replay = snap();
    let replay = payload(&call(
        "elements",
        json!({ "hwnd": fx.hwnd, "max_depth": 1, "snapshot_id": snapshot_id }),
    ));
    assert_eq!(
        delta(&before_replay, &snap(), "walk_count"),
        0,
        "an external change does not retire a pin: the old tree is replayed"
    );
    assert_eq!(
        names(&replay["elements"]),
        names(&first["elements"]),
        "the historical tree must be returned unchanged"
    );
    assert_eq!(
        replay["snapshot_id"].as_u64(),
        Some(snapshot_id),
        "the stale response must still carry the id it used"
    );
}

#[test]
fn detail_true_bypasses_the_pin_and_returns_live_names() {
    let _guard = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let exe = build_fixture();
    let fx = Fixture::start(&exe);

    let first = payload(&call(
        "elements",
        json!({ "hwnd": fx.hwnd, "max_depth": 1 }),
    ));
    let snapshot_id = first["snapshot_id"].as_u64().expect("snapshot id");
    assert!(
        names(&first["elements"]).contains(&"Static-15".to_string()),
        "the pinned tree must hold the original label"
    );

    mutate_static_externally(fx.hwnd);
    let before_detail = snap();
    let detail = payload(&call(
        "elements",
        json!({
            "hwnd": fx.hwnd,
            "max_depth": 1,
            "snapshot_id": snapshot_id,
            "detail": true
        }),
    ));
    assert_eq!(
        delta(&before_detail, &snap(), "walk_count"),
        1,
        "detail=true must never hit the memo: stale structure plus live text is unsafe"
    );
    let detail_names = names(&detail["elements"]);
    assert!(detail_names.contains(&"Static-15-MUTATED".to_string()));
    assert!(!detail_names.contains(&"Static-15".to_string()));
    let edit = detail["elements"]
        .as_array()
        .expect("elements array")
        .iter()
        .find(|e| e["auto_id"].as_str() == Some("7"))
        .expect("EDIT control 7 must be present")
        .clone();
    assert!(
        edit.get("win").is_some(),
        "detail=true must keep the fresh walk's raw win identifier"
    );
    // TextPattern is out of scope: this fixture is a Win32-only window and
    // hand adds no UIA event wiring, so `detail:true` adds no `text` field.
    // The no-mixing property is proven by the fresh structure and live UIA
    // name; covering live text needs a separate UIA TextPattern fixture.
    assert_ne!(
        detail["snapshot_id"].as_u64(),
        Some(snapshot_id),
        "a fresh detail walk issues a new id"
    );
}

#[test]
fn failed_model_build_stores_no_snapshot_and_the_next_read_walks() {
    let _guard = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    // An unusable hwnd makes the model build fail. read_model must issue no
    // reusable id; the OS-level win32-fallback-failure branch is covered by
    // the shot.rs unit test on the store decision itself.
    let (failed, failed_id, _lease) = desktop_engine::shot::read_model(
        std::ptr::without_provenance_mut(1),
        1,
        0,
        None,
        None,
        None,
    );
    assert!(failed.entries.is_empty(), "a failed build has no entries");
    assert_eq!(failed_id, 0, "a failed build must not advertise an id");

    let exe = build_fixture();
    let fx = Fixture::start(&exe);
    let before = snap();
    let next = payload(&call(
        "elements",
        json!({ "hwnd": fx.hwnd, "max_depth": 1, "snapshot_id": failed_id }),
    ));
    assert_eq!(
        delta(&before, &snap(), "walk_count"),
        1,
        "the next read after a failed build must walk"
    );
    let next_id = next["snapshot_id"].as_u64().unwrap_or(0);
    assert!(
        next_id > 0,
        "that successful walk stores a reusable snapshot"
    );
    // The id must actually hit. Without this, the test passes when the memo
    // is removed and every read walks fresh.
    let before_hit = snap();
    let replay = payload(&call(
        "elements",
        json!({ "hwnd": fx.hwnd, "max_depth": 1, "snapshot_id": next_id }),
    ));
    assert_eq!(
        delta(&before_hit, &snap(), "walk_count"),
        0,
        "the stored id must be reusable, or this test cannot detect memo removal"
    );
    assert_eq!(replay["snapshot_id"].as_u64(), Some(next_id));
}

#[test]
fn path_resolution_increments_the_path_walk_counter() {
    let _guard = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let exe = build_fixture();
    let fx = Fixture::start(&exe);
    let first = payload(&call(
        "elements",
        json!({ "hwnd": fx.hwnd, "max_depth": 1 }),
    ));
    let path = first["elements"][0]["path"]
        .as_str()
        .expect("entry path")
        .to_string();
    // Prove the memo on this fixture too: a pinned read must not walk, so
    // the test fails if the memo is removed.
    let first_id = first["snapshot_id"].as_u64().expect("snapshot id");
    let before_hit = snap();
    let _ = payload(&call(
        "elements",
        json!({ "hwnd": fx.hwnd, "max_depth": 1, "snapshot_id": first_id }),
    ));
    assert_eq!(
        delta(&before_hit, &snap(), "walk_count"),
        0,
        "the path fixture must prove a memo hit, or memo removal is invisible here"
    );
    let before = snap();
    let _ = desktop_engine::uia::uia_is_enabled(fx.hwnd as *mut c_void, &path);
    let after = snap();
    assert!(
        delta(&before, &after, "path_walk_count") >= 1,
        "resolve_path_el must count each path segment it visits"
    );
    assert!(unsafe { IsWindow(fx.hwnd as *mut c_void) } != 0);
}
