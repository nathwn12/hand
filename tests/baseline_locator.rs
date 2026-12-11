//! Rung 1 baseline: time one tools/call decision and read process counters as
//! deltas. Internal tool names go straight to desktop_engine::call_tool; the
//! published desktop_* names are a server-side prefix strip and do not work
//! here. No OCR threshold and no language pack: ocr_ms = 0 is a recording
//! convention. One mutex serialises every fixture and every emission.

#![allow(dead_code)]

#[allow(dead_code)]
mod baseline_layout {
    include!("desktop_fixture/baseline_layout.rs");
}

use serde_json::{json, Map, Value};
use std::collections::{HashMap, HashSet};
use std::ffi::c_void;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Mutex;
use std::time::{Duration, Instant};

const REPO: &str = r"Q:\PROJECTS\PERSONAL\public\hand";
const FIXTURE_DIR: &str = r"C:\Users\nathan\AppData\Local\Temp\opencode\hand-fixture-src";
const RESULTS: &str = r"C:\Users\nathan\AppData\Local\Temp\opencode\baseline-locator-results.jsonl";
const WARMUPS: usize = 10;
const REPS: usize = 100;
const ROUNDS: usize = 2;

static SERIAL: Mutex<()> = Mutex::new(());

#[link(name = "user32")]
extern "system" {
    fn GetForegroundWindow() -> *mut c_void;
    fn GetCursorPos(pt: *mut CursorPoint) -> i32;
    fn GetWindowThreadProcessId(hwnd: *mut c_void, pid: *mut u32) -> u32;
    fn EnumWindows(
        cb: Option<unsafe extern "system" fn(*mut c_void, isize) -> i32>,
        l: isize,
    ) -> i32;
    fn GetClassNameW(hwnd: *mut c_void, buf: *mut u16, max: i32) -> i32;
    fn GetDpiForWindow(hwnd: *mut c_void) -> u32;
    fn PostMessageW(hwnd: *mut c_void, msg: u32, w: usize, l: isize) -> i32;
}

#[repr(C)]
struct CursorPoint {
    x: i32,
    y: i32,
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

fn foreground_now() -> i64 {
    unsafe { GetForegroundWindow() as i64 }
}

fn cursor_now() -> (i32, i32) {
    let mut p = CursorPoint { x: 0, y: 0 };
    if unsafe { GetCursorPos(&mut p) } != 0 {
        (p.x, p.y)
    } else {
        (-1, -1)
    }
}

fn dpi_of(hwnd: i64) -> u32 {
    unsafe { GetDpiForWindow(hwnd as *mut c_void) }
}

fn build_fixture() -> PathBuf {
    let src = Path::new(REPO).join("tests").join("desktop_fixture");
    let dir = Path::new(FIXTURE_DIR);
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
    fn start(exe: &Path, variant: Option<&str>) -> Self {
        let mut cmd = Command::new(exe);
        if let Some(v) = variant {
            cmd.arg(v);
        }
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
            PostMessageW(self.hwnd as *mut c_void, 0x0010, 0, 0);
        }
        let _ = self.child.wait();
    }
}

fn call(name: &str, args: Value) -> (Value, f64) {
    let params = json!({ "name": name, "arguments": args });
    let t0 = Instant::now();
    let frame =
        desktop_engine::call_tool(json!(1), "baseline-locator", params).expect("tool answered");
    assert!(frame.get("result").is_some(), "missing result: {frame}");
    (frame, t0.elapsed().as_secs_f64() * 1000.0)
}

fn payload(frame: &Value) -> Value {
    frame["result"]["structuredContent"].clone()
}

fn is_error(frame: &Value) -> bool {
    frame["result"]["isError"].as_bool() == Some(true)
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

fn emit(v: &Value) {
    let line = serde_json::to_string(v).expect("json line");
    println!("{line}");
    let mut f = OpenOptions::new()
        .create(true)
        .append(true)
        .open(RESULTS)
        .expect("results file");
    let _ = writeln!(f, "{line}");
}

#[derive(Clone)]
struct Sample {
    command: &'static str,
    case: &'static str,
    rep: usize,
    round: usize,
    exit: i32,
    dpi: u32,
    walk_count: u64,
    walk_ns: u64,
    walk_ms: f64,
    total_ms: f64,
    expect_fp_refusal_count: u64,
    ambiguous_refusal_count: u64,
    ocr_engine_count: u64,
    time_to_target_ms: Option<f64>,
    target_hwnd: Option<i64>,
}

impl Sample {
    fn row(&self) -> Value {
        let mut m = Map::new();
        m.insert("command".into(), Value::from(self.command));
        m.insert("case".into(), Value::from(self.case));
        m.insert("round".into(), Value::from(self.round as u64));
        m.insert("rep".into(), Value::from(self.rep as u64));
        m.insert("exit".into(), Value::from(self.exit));
        m.insert("dpi".into(), Value::from(self.dpi));
        m.insert("walk_count".into(), Value::from(self.walk_count));
        m.insert("walk_ns".into(), Value::from(self.walk_ns));
        m.insert("walk_ms".into(), Value::from(self.walk_ms));
        m.insert("total_ms".into(), Value::from(self.total_ms));
        m.insert(
            "time_to_target_ms".into(),
            self.time_to_target_ms.map_or(Value::Null, Value::from),
        );
        m.insert(
            "ocr_engine_count".into(),
            Value::from(self.ocr_engine_count),
        );
        m.insert("ocr_ms".into(), Value::from(0));
        m.insert(
            "expect_fp_refusal_count".into(),
            Value::from(self.expect_fp_refusal_count),
        );
        m.insert(
            "ambiguous_refusal_count".into(),
            Value::from(self.ambiguous_refusal_count),
        );
        if let Some(h) = self.target_hwnd {
            m.insert("target".into(), json!({ "hwnd": h }));
        }
        Value::Object(m)
    }
}

fn percentile(sorted: &[f64], pct: usize) -> f64 {
    let n = sorted.len();
    let idx = ((n as f64 * pct as f64 / 100.0).ceil() as usize)
        .saturating_sub(1)
        .min(n - 1);
    sorted[idx]
}

fn values_for(samples: &[Sample], metric: &str) -> Vec<f64> {
    match metric {
        "walk_ms" => samples.iter().map(|s| s.walk_ms).collect(),
        "total_ms" => samples.iter().map(|s| s.total_ms).collect(),
        "time_to_target_ms" => samples.iter().filter_map(|s| s.time_to_target_ms).collect(),
        other => panic!("unknown metric {other}"),
    }
}

fn p95_of(samples: &[Sample], metric: &str) -> f64 {
    let mut values = values_for(samples, metric);
    assert!(
        values.len() >= 100,
        "no percentile from fewer than 100 samples"
    );
    values.sort_by(f64::total_cmp);
    percentile(&values, 95)
}

fn aggregate(samples: &[Sample], metric: &str) -> Value {
    let mut sorted = values_for(samples, metric);
    assert!(
        sorted.len() >= 100,
        "no percentile from fewer than 100 samples"
    );
    sorted.sort_by(f64::total_cmp);
    let first = &samples[0];
    let mut m = Map::new();
    m.insert("command".into(), Value::from(first.command));
    m.insert("case".into(), Value::from(first.case));
    m.insert("metric".into(), Value::from(metric));
    m.insert("n".into(), Value::from(sorted.len() as u64));
    m.insert("p50".into(), Value::from(percentile(&sorted, 50)));
    m.insert("p95".into(), Value::from(percentile(&sorted, 95)));
    m.insert("unit".into(), Value::from("ms"));
    m.insert("walk_count".into(), Value::from(first.walk_count));
    m.insert("dpi".into(), Value::from(first.dpi));
    m.insert(
        "expect_fp_refusal_count".into(),
        Value::from(first.expect_fp_refusal_count),
    );
    m.insert(
        "ambiguous_refusal_count".into(),
        Value::from(first.ambiguous_refusal_count),
    );
    let ttt = if metric == "time_to_target_ms" {
        Some(percentile(&sorted, 50))
    } else {
        first.time_to_target_ms
    };
    m.insert(
        "time_to_target_ms".into(),
        ttt.map_or(Value::Null, Value::from),
    );
    Value::Object(m)
}

#[derive(Default)]
struct KeyCheck {
    empty: usize,
    malformed: usize,
    duplicate: usize,
    non_sequential: usize,
    valid: HashSet<String>,
}

/// Keys are `fp#ordinal`, where the ordinal counts earlier entries with the
/// same fp in walk order. A valid key therefore binds the entry's own fp to
/// the next integer for that fp, with no leading zero, sign, or skipped step.
fn validate_keys(entries: &[&Value]) -> KeyCheck {
    let mut check = KeyCheck::default();
    let mut next_ordinal: HashMap<&str, usize> = HashMap::new();
    let mut seen: HashSet<&str> = HashSet::new();
    for entry in entries {
        let fp = entry["fp"].as_str().unwrap_or("");
        let Some(key) = entry["key"].as_str() else {
            check.empty += 1;
            continue;
        };
        if key.is_empty() {
            check.empty += 1;
            continue;
        }
        let Some((key_fp, ordinal_text)) = key.split_once('#') else {
            check.malformed += 1;
            continue;
        };
        let digits_ok = !ordinal_text.is_empty()
            && ordinal_text.bytes().all(|b| b.is_ascii_digit())
            && (ordinal_text == "0" || !ordinal_text.starts_with('0'));
        let ordinal = digits_ok
            .then(|| ordinal_text.parse::<usize>().ok())
            .flatten();
        if fp.is_empty() || key_fp != fp || ordinal.is_none() {
            check.malformed += 1;
            continue;
        }
        if !seen.insert(key) {
            check.duplicate += 1;
            continue;
        }
        let ordinal = ordinal.expect("digits_ok");
        let expected = *next_ordinal.get(fp).unwrap_or(&0);
        if ordinal != expected {
            check.non_sequential += 1;
            continue;
        }
        next_ordinal.insert(fp, expected + 1);
        check.valid.insert(key.to_string());
    }
    check
}

#[cfg(test)]
mod validate_keys_tests {
    use super::{validate_keys, KeyCheck};
    use serde_json::{json, Value};

    fn keyed(fp: &str, key: &str) -> Value {
        json!({ "fp": fp, "key": key })
    }

    fn check(entries: &[Value]) -> KeyCheck {
        let refs: Vec<&Value> = entries.iter().collect();
        validate_keys(&refs)
    }

    fn assert_counters(
        c: &KeyCheck,
        empty: usize,
        malformed: usize,
        duplicate: usize,
        non_sequential: usize,
    ) {
        assert_eq!(c.empty, empty, "empty counter");
        assert_eq!(c.malformed, malformed, "malformed counter");
        assert_eq!(c.duplicate, duplicate, "duplicate counter");
        assert_eq!(c.non_sequential, non_sequential, "non_sequential counter");
    }

    fn assert_valid(c: &KeyCheck, keys: &[&str]) {
        for key in keys {
            assert!(c.valid.contains(*key), "missing accepted key {key}");
        }
        assert_eq!(c.valid.len(), keys.len(), "unexpected accepted keys");
    }

    #[test]
    fn validate_keys_accepts_one_entry() {
        let c = check(&[keyed("fp", "fp#0")]);
        assert_valid(&c, &["fp#0"]);
        assert_counters(&c, 0, 0, 0, 0);
    }

    /// The third ordinal of one fp is `fp#2`, not a skipped step.
    #[test]
    fn validate_keys_accepts_three_sequential_ordinals_including_fp2() {
        let c = check(&[
            keyed("fp", "fp#0"),
            keyed("fp", "fp#1"),
            keyed("fp", "fp#2"),
        ]);
        assert_valid(&c, &["fp#0", "fp#1", "fp#2"]);
        assert_counters(&c, 0, 0, 0, 0);
    }

    #[test]
    fn validate_keys_accepts_distinct_fps_from_zero() {
        let c = check(&[keyed("a", "a#0"), keyed("b", "b#0"), keyed("c", "c#0")]);
        assert_valid(&c, &["a#0", "b#0", "c#0"]);
        assert_counters(&c, 0, 0, 0, 0);
    }

    #[test]
    fn validate_keys_rejects_missing_hash() {
        let c = check(&[keyed("fp", "fp0")]);
        assert_valid(&c, &[]);
        assert_counters(&c, 0, 1, 0, 0);
    }

    #[test]
    fn validate_keys_rejects_empty_fp() {
        let c = check(&[keyed("fp", "#0")]);
        assert_valid(&c, &[]);
        assert_counters(&c, 0, 1, 0, 0);
    }

    #[test]
    fn validate_keys_rejects_leading_zero() {
        let c = check(&[keyed("fp", "fp#007")]);
        assert_valid(&c, &[]);
        assert_counters(&c, 0, 1, 0, 0);
    }

    #[test]
    fn validate_keys_rejects_negative_ordinal() {
        let c = check(&[keyed("fp", "fp#-1")]);
        assert_valid(&c, &[]);
        assert_counters(&c, 0, 1, 0, 0);
    }

    #[test]
    fn validate_keys_rejects_non_numeric_ordinal() {
        let c = check(&[keyed("fp", "fp#x")]);
        assert_valid(&c, &[]);
        assert_counters(&c, 0, 1, 0, 0);
    }

    #[test]
    fn validate_keys_rejects_fp_mismatch() {
        let c = check(&[keyed("fp", "other#0")]);
        assert_valid(&c, &[]);
        assert_counters(&c, 0, 1, 0, 0);
    }

    #[test]
    fn validate_keys_rejects_duplicate_key() {
        let c = check(&[keyed("fp", "fp#0"), keyed("fp", "fp#0")]);
        assert_valid(&c, &["fp#0"]);
        assert_counters(&c, 0, 0, 1, 0);
    }

    #[test]
    fn validate_keys_rejects_skipped_ordinal() {
        let c = check(&[keyed("fp", "fp#0"), keyed("fp", "fp#2")]);
        assert_valid(&c, &["fp#0"]);
        assert_counters(&c, 0, 0, 0, 1);
    }

    #[test]
    fn validate_keys_rejects_out_of_order_ordinals() {
        let c = check(&[keyed("fp", "fp#1"), keyed("fp", "fp#0")]);
        assert_valid(&c, &["fp#0"]);
        assert_counters(&c, 0, 0, 0, 1);
    }
}

fn intended_entries(p: &Value) -> Vec<&Value> {
    p["elements"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|e| {
            e["auto_id"]
                .as_str()
                .and_then(|s| s.parse::<i32>().ok())
                .is_some_and(|n| (1..=20).contains(&n))
        })
        .collect()
}

struct Acceptance {
    dpi: u32,
    backend: String,
    empty: Option<bool>,
    raw_entries: usize,
    count: usize,
    correct_targets: usize,
    duplicate_id_count: usize,
    empty_key_count: usize,
    malformed_key_count: usize,
    duplicate_key_count: usize,
    non_sequential_key_count: usize,
    query_ok: usize,
    role_button: usize,
    past_end_reason: Option<String>,
}

fn acceptance(main: &Fixture) -> Acceptance {
    let (frame, _) = call("elements", json!({ "hwnd": main.hwnd, "max_depth": 1 }));
    let p = payload(&frame);
    let raw = p["elements"].as_array().expect("elements array");
    let backend = p["backend"].as_str().expect("backend field").to_string();
    assert!(p["empty"].is_boolean(), "empty field missing");

    let intended = intended_entries(&p);
    // Validate every intended entry: the id loop below skips duplicate-id
    // entries, but their keys are still emitted and must satisfy the invariant.
    let key_check = validate_keys(&intended);
    let mut correct = 0usize;
    let mut duplicate_id_count = 0usize;
    for id in 1..=20 {
        let id_text = id.to_string();
        let hits: Vec<&&Value> = intended
            .iter()
            .filter(|e| e["auto_id"].as_str() == Some(id_text.as_str()))
            .collect();
        if hits.len() != 1 {
            duplicate_id_count += 1;
            continue;
        }
        let key = hits[0]["key"].as_str().unwrap_or("");
        if key_check.valid.contains(key) {
            correct += 1;
        }
    }

    let (qf, _) = call(
        "elements",
        json!({ "hwnd": main.hwnd, "query": "ok", "max_depth": 1 }),
    );
    let qp = payload(&qf);
    let qa = qp["elements"].as_array().expect("query array");

    let (rf, _) = call(
        "elements",
        json!({ "hwnd": main.hwnd, "role": "Button", "max_depth": 1 }),
    );
    let rp = payload(&rf);
    let ra = rp["elements"].as_array().expect("role array");

    let (pf, _) = call(
        "elements",
        json!({ "hwnd": main.hwnd, "query": "ok", "offset": 7, "max_depth": 1 }),
    );
    let pp = payload(&pf);
    assert!(
        pp["elements"]["empty"].is_boolean(),
        "past-end empty missing"
    );
    let past_end_reason = pp["elements"]["reason"].as_str().map(str::to_string);

    Acceptance {
        dpi: dpi_of(main.hwnd),
        backend,
        empty: p["empty"].as_bool(),
        raw_entries: raw.len(),
        count: intended.len(),
        correct_targets: correct,
        duplicate_id_count,
        empty_key_count: key_check.empty,
        malformed_key_count: key_check.malformed,
        duplicate_key_count: key_check.duplicate,
        non_sequential_key_count: key_check.non_sequential,
        query_ok: qa.len(),
        role_button: ra.len(),
        past_end_reason,
    }
}

fn ambiguity_args(amb: &Fixture) -> (Value, KeyCheck) {
    let (frame, _) = call("elements", json!({ "hwnd": amb.hwnd, "max_depth": 1 }));
    let p = payload(&frame);
    let entries: Vec<&Value> = p["elements"]
        .as_array()
        .expect("ambiguity elements array")
        .iter()
        .collect();
    assert_eq!(
        entries.len(),
        21,
        "ambiguity snapshot must emit 21 elements"
    );
    let key_check = validate_keys(&entries);
    let oks: Vec<&Value> = entries
        .iter()
        .copied()
        .filter(|e| e["name"].as_str() == Some("OK"))
        .collect();
    assert_eq!(oks.len(), 2, "ambiguity variant needs two OK buttons");
    let fp0 = oks[0]["fp"].as_str().expect("fp").to_string();
    let fp1 = oks[1]["fp"].as_str().expect("fp").to_string();
    let mut ok_keys: Vec<String> = oks
        .iter()
        .map(|e| e["key"].as_str().unwrap_or("").to_string())
        .collect();
    ok_keys.sort();
    let mut expected_keys = vec![format!("{fp0}#0"), format!("{fp1}#0")];
    expected_keys.sort();
    assert_eq!(
        ok_keys,
        expected_keys,
        "the two OK buttons need distinct per-entry keys"
    );
    let ref_element = format!("ref:{}", oks[0]["ref"].as_str().expect("ref"));
    let (ref_frame, _) = call(
        "do",
        json!({
            "target": { "hwnd": amb.hwnd },
            "actions": [{ "type": "click", "element": ref_element, "expect_fp": fp0 }]
        }),
    );
    assert!(
        !is_error(&ref_frame),
        "ref+expect_fp must resolve uniquely to oks[0]: {}",
        payload(&ref_frame)
    );
    (
        json!({
            "target": { "hwnd": amb.hwnd },
            "actions": [{ "type": "click", "element": "auto_id:", "index": 0 }]
        }),
        key_check,
    )
}

struct Measurement {
    samples: Vec<Sample>,
    cursor_changes: usize,
    foreground_changes: usize,
    flows: Vec<u64>,
}

fn sorted_unique(causes: &[String]) -> Vec<String> {
    let mut out = causes.to_vec();
    out.sort();
    out.dedup();
    out
}

fn measure(main: &Fixture, amb: &Fixture, args_do: &Value, dpi: u32, round: usize) -> Measurement {
    let cases: Vec<(&'static str, &'static str, Value, bool, Option<i64>)> = vec![
        (
            "elements",
            "plain",
            json!({ "hwnd": main.hwnd, "max_depth": 1 }),
            true,
            None,
        ),
        (
            "elements",
            "query",
            json!({ "hwnd": main.hwnd, "query": "ok", "max_depth": 1 }),
            true,
            None,
        ),
        (
            "elements",
            "role",
            json!({ "hwnd": main.hwnd, "role": "Button", "max_depth": 1 }),
            true,
            None,
        ),
        ("do", "ambiguity", args_do.clone(), false, Some(amb.hwnd)),
        (
            "text",
            "context",
            json!({ "hwnd": main.hwnd, "max_depth": 1 }),
            false,
            None,
        ),
    ];
    let mut all = Vec::new();
    let mut cursor_changes = 0usize;
    let mut foreground_changes = 0usize;
    let mut flows = Vec::new();
    // A plain read can legitimately refuse before any snapshot is built
    // (target lock or revalidation). Count both paths so the id contract is
    // proved on successes and the refusal cause is stated on the other path.
    let mut plain_success_ids = 0usize;
    let mut plain_refusals: Vec<String> = Vec::new();
    // Decisions run rep-major: the pinned id is used by the very next calls,
    // before a `do` retires it and before the four-entry memo can evict it.
    let mut pinned: Option<u64> = None;
    for rep in 0..WARMUPS + REPS {
        let mut case_walks = Vec::new();
        for (command, case, case_args, locate, target) in &cases {
            let mut args = case_args.clone();
            if *case != "plain" && *case != "ambiguity" {
                if let Some(id) = pinned {
                    args.as_object_mut()
                        .expect("case args are an object")
                        .insert("snapshot_id".to_string(), Value::from(id));
                }
            }
            let fg_before = foreground_now();
            let cur_before = cursor_now();
            if *case == "plain" {
                desktop_engine::shot::invalidate_walk_cache();
            }
            let before = snap();
            let (frame, total_ms) = call(command, args);
            let after = snap();
            if foreground_now() != fg_before {
                foreground_changes += 1;
            }
            if cursor_now() != cur_before {
                cursor_changes += 1;
            }
            let p = payload(&frame);
            let matched = *locate && p["elements"].as_array().is_some_and(|a| !a.is_empty());
            let delta_walk = delta(&before, &after, "walk_count");
            case_walks.push(delta_walk);
            if *case == "plain" {
                match p.get("snapshot_id") {
                    Some(id) => {
                        assert!(
                            id.is_u64() && id.as_u64().unwrap_or(0) > 0,
                            "a successful plain read must carry a positive integer snapshot_id: {p}"
                        );
                        pinned = id.as_u64();
                        plain_success_ids += 1;
                    }
                    None => {
                        // Early refusals return an error body with no walk and
                        // no id. Only the two documented pre-read causes count.
                        let code = p.get("code").and_then(Value::as_str);
                        let error = p.get("error").and_then(Value::as_str);
                        assert_eq!(
                            p.get("ok").and_then(Value::as_bool),
                            Some(false),
                            "a plain read without snapshot_id must be a typed refusal: {p}"
                        );
                        let cause = if code == Some("target_gone") {
                            "target_gone".to_string()
                        } else if error.is_some_and(|e| e.starts_with("bad_window:")) {
                            "bad_window".to_string()
                        } else {
                            panic!("plain read refused without snapshot_id for an unclassified cause: {p}");
                        };
                        plain_refusals.push(cause);
                    }
                }
            }
            let delta_ns = delta(&before, &after, "walk_ns");
            let walk_ms = if delta_walk == 0 {
                0.0
            } else {
                delta_ns as f64 / delta_walk as f64 / 1_000_000.0
            };
            let s = Sample {
                command,
                case,
                rep,
                round,
                exit: if is_error(&frame) { 1 } else { 0 },
                dpi,
                walk_count: delta_walk,
                walk_ns: delta_ns,
                walk_ms,
                total_ms,
                expect_fp_refusal_count: delta(&before, &after, "expect_fp_refusal_count"),
                ambiguous_refusal_count: delta(&before, &after, "ambiguous_refusal_count"),
                ocr_engine_count: delta(&before, &after, "ocr_engine_count"),
                time_to_target_ms: matched.then_some(total_ms),
                target_hwnd: *target,
            };
            if rep >= WARMUPS {
                emit(&s.row());
                all.push(s);
            }
        }
        assert_eq!(case_walks.len(), 5, "flow needs five decisions per rep");
        if rep >= WARMUPS {
            let flow_walks_total: u64 = case_walks.iter().sum();
            emit(&json!({
                "kind": "flow",
                "round": round,
                "rep": rep,
                "flow_walks": flow_walks_total,
                "case_walks": case_walks
            }));
            flows.push(flow_walks_total);
        }
    }
    for (command, case, _, locate, _) in &cases {
        for metric in ["walk_ms", "total_ms", "time_to_target_ms"] {
            if metric == "time_to_target_ms" && !*locate {
                continue;
            }
            let rows: Vec<Sample> = all
                .iter()
                .filter(|s| s.command == *command && s.case == *case)
                .cloned()
                .collect();
            emit(&aggregate(&rows, metric));
        }
    }
    assert!(
        plain_success_ids > 0,
        "round {round}: every plain read refused ({:?}); the integer snapshot_id contract was never exercised",
        plain_refusals
    );
    emit(&json!({
        "kind": "plain_id_contract",
        "round": round,
        "successes": plain_success_ids,
        "refusals": plain_refusals.len(),
        "refusal_causes": sorted_unique(&plain_refusals)
    }));
    emit(&json!({
        "kind": "watch",
        "round": round,
        "cursor_changes": cursor_changes,
        "foreground_changes": foreground_changes
    }));
    Measurement {
        samples: all,
        cursor_changes,
        foreground_changes,
        flows,
    }
}

#[derive(Clone)]
struct CrossRun {
    command: &'static str,
    case: &'static str,
    metric: &'static str,
    p95_a: f64,
    p95_b: f64,
    delta_ms: f64,
    tolerance_ms: f64,
}

impl CrossRun {
    fn row(&self) -> Value {
        json!({
            "command": self.command,
            "case": self.case,
            "metric": self.metric,
            "p95_a": self.p95_a,
            "p95_b": self.p95_b,
            "delta_ms": self.delta_ms,
            "tolerance_ms": self.tolerance_ms
        })
    }
}

fn cross_runs(a: &[Sample], b: &[Sample]) -> Vec<CrossRun> {
    let mut out = Vec::new();
    let mut seen: Vec<(&'static str, &'static str)> = Vec::new();
    for s in a {
        if !seen.contains(&(s.command, s.case)) {
            seen.push((s.command, s.case));
        }
    }
    for (command, case) in seen {
        let sa: Vec<Sample> = a
            .iter()
            .filter(|s| s.command == command && s.case == case)
            .cloned()
            .collect();
        let sb: Vec<Sample> = b
            .iter()
            .filter(|s| s.command == command && s.case == case)
            .cloned()
            .collect();
        assert_eq!(sa.len(), REPS, "missing first-round rows");
        assert_eq!(sb.len(), REPS, "missing second-round rows");
        for metric in ["walk_ms", "total_ms"] {
            let p95_a = p95_of(&sa, metric);
            let p95_b = p95_of(&sb, metric);
            let delta_ms = (p95_a - p95_b).abs();
            let tolerance_ms = 10.0_f64.max(0.25 * p95_a.min(p95_b));
            out.push(CrossRun {
                command,
                case,
                metric,
                p95_a,
                p95_b,
                delta_ms,
                tolerance_ms,
            });
        }
    }
    out
}

fn min_count(samples: &[&Sample], key: fn(&Sample) -> u64) -> u64 {
    samples.iter().map(|s| key(s)).min().unwrap_or(0)
}

/// p95 of one flow metric over >=100 reps x 2 rounds. This uses floor(n*0.95);
/// the latency `percentile` helper uses ceil(n*0.95)-1, which selects a
/// different rank at n=200. The difference is deliberate: flow counts are
/// integer, and the reported min/max bound the value.
fn p95_u64(values: &[u64]) -> u64 {
    let mut sorted = values.to_vec();
    sorted.sort_unstable();
    assert!(!sorted.is_empty(), "no flow samples");
    let idx = ((sorted.len() as f64 * 0.95).floor() as usize).min(sorted.len() - 1);
    sorted[idx]
}

#[test]
fn baseline_locator_emits_deltas_and_timing() {
    let _guard = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let _ = fs::remove_file(RESULTS);
    let exe = build_fixture();
    let main = Fixture::start(&exe, None);
    let amb = Fixture::start(&exe, Some("ambiguous"));
    let acc = acceptance(&main);
    let (args_do, amb_key_check) = ambiguity_args(&amb);
    let mut rounds = Vec::new();
    for round in 1..=ROUNDS {
        rounds.push(measure(&main, &amb, &args_do, acc.dpi, round));
    }
    assert_eq!(rounds.len(), ROUNDS, "missing rounds");
    for m in &rounds {
        assert_eq!(m.samples.len(), 5 * REPS, "malformed round dataset");
    }
    let samples: Vec<Sample> = rounds
        .iter()
        .flat_map(|m| m.samples.iter().cloned())
        .collect();
    assert_eq!(samples.len(), ROUNDS * 5 * REPS, "malformed dataset");

    let elements: Vec<&Sample> = samples.iter().filter(|s| s.command == "elements").collect();
    assert!(!elements.is_empty(), "no elements samples");
    // Pinned query/role reads legitimately show zero walks. The 95% gate
    // applies to the snapshot-creating call only.
    let snapshot_creators: Vec<&Sample> = elements
        .iter()
        .copied()
        .filter(|s| s.case == "plain")
        .collect();
    assert!(
        !snapshot_creators.is_empty(),
        "no snapshot-creating samples"
    );
    let one_walk = snapshot_creators
        .iter()
        .filter(|s| s.walk_count == 1)
        .count();
    let walk_one_fraction = one_walk as f64 / snapshot_creators.len() as f64;
    let flows: Vec<u64> = rounds
        .iter()
        .flat_map(|m| m.flows.iter().copied())
        .collect();
    assert_eq!(flows.len(), ROUNDS * REPS, "missing flow rows");
    let flow_walks = p95_u64(&flows);
    let flow_walks_min = *flows.iter().min().unwrap();
    let flow_walks_max = *flows.iter().max().unwrap();
    let do_samples: Vec<&Sample> = samples.iter().filter(|s| s.command == "do").collect();
    assert!(!do_samples.is_empty(), "no do samples");
    let expect_fp_refusal_count = min_count(&do_samples, |s| s.expect_fp_refusal_count);
    let ambiguous_refusal_count = min_count(&do_samples, |s| s.ambiguous_refusal_count);
    let cursor_changes: usize = rounds.iter().map(|m| m.cursor_changes).sum();
    let foreground_changes: usize = rounds.iter().map(|m| m.foreground_changes).sum();
    let cross = cross_runs(&rounds[0].samples, &rounds[1].samples);

    let mut fail_reasons: Vec<String> = Vec::new();
    if acc.backend != "uia" {
        fail_reasons.push(format!("backend {} is not uia", acc.backend));
    }
    if acc.raw_entries != 20 || acc.count != 20 {
        fail_reasons.push(format!(
            "uia_entries {} and count {} must both be 20",
            acc.raw_entries, acc.count
        ));
    }
    if acc.correct_targets < 19 {
        fail_reasons.push(format!(
            "correct_targets {}/20 is below 19",
            acc.correct_targets
        ));
    }
    if acc.duplicate_id_count > 0 {
        fail_reasons.push(format!(
            "{} auto_id value(s) do not have exactly one entry",
            acc.duplicate_id_count
        ));
    }
    if acc.empty_key_count > 0 {
        fail_reasons.push(format!("{} snapshot key(s) are empty", acc.empty_key_count));
    }
    if acc.malformed_key_count > 0 {
        fail_reasons.push(format!(
            "{} snapshot key(s) are not fingerprint#ordinal",
            acc.malformed_key_count
        ));
    }
    if acc.duplicate_key_count > 0 {
        fail_reasons.push(format!(
            "{} snapshot key(s) are duplicated",
            acc.duplicate_key_count
        ));
    }
    if acc.non_sequential_key_count > 0 {
        fail_reasons.push(format!(
            "{} snapshot key(s) are not sequential fp#ordinal",
            acc.non_sequential_key_count
        ));
    }
    if amb_key_check.empty > 0
        || amb_key_check.malformed > 0
        || amb_key_check.duplicate > 0
        || amb_key_check.non_sequential > 0
    {
        fail_reasons.push(format!(
            "ambiguity snapshot keys: {} empty, {} malformed, {} duplicate, {} non-sequential",
            amb_key_check.empty,
            amb_key_check.malformed,
            amb_key_check.duplicate,
            amb_key_check.non_sequential
        ));
    }
    if acc.empty != Some(false) {
        fail_reasons.push(format!("empty is {:?}, must be false", acc.empty));
    }
    if acc.query_ok != 6 {
        fail_reasons.push(format!("query_ok {} must be 6", acc.query_ok));
    }
    if acc.role_button != 6 {
        fail_reasons.push(format!("role_button {} must be 6", acc.role_button));
    }
    if acc.past_end_reason.as_deref() != Some("page_past_end") {
        fail_reasons.push(format!(
            "past_end_reason {:?} must be page_past_end",
            acc.past_end_reason
        ));
    }
    if expect_fp_refusal_count < 1 {
        fail_reasons.push(format!(
            "expect_fp_refusal_count {expect_fp_refusal_count} is below 1"
        ));
    }
    if ambiguous_refusal_count < 1 {
        fail_reasons.push(format!(
            "ambiguous_refusal_count {ambiguous_refusal_count} is below 1"
        ));
    }
    if walk_one_fraction < 0.95 {
        fail_reasons.push(format!(
            "walk_count==1 on {}/{} elements samples is below 95%",
            one_walk,
            elements.len()
        ));
    }

    let mut inconclusive_reasons: Vec<String> = Vec::new();
    if cursor_changes != 0 || foreground_changes != 0 {
        inconclusive_reasons.push(format!(
            "owner input: cursor_changes {cursor_changes}, foreground_changes {foreground_changes}"
        ));
    }
    for c in &cross {
        if c.delta_ms > c.tolerance_ms {
            inconclusive_reasons.push(format!(
                "{}/{}/{} p95 {} vs {} delta {}ms exceeds tolerance {}ms",
                c.command, c.case, c.metric, c.p95_a, c.p95_b, c.delta_ms, c.tolerance_ms
            ));
        }
    }

    let (verdict, reasons) = if !fail_reasons.is_empty() {
        ("FAIL", fail_reasons)
    } else if !inconclusive_reasons.is_empty() {
        ("INCONCLUSIVE", inconclusive_reasons)
    } else {
        ("PASS", Vec::new())
    };

    let row = json!({
        "kind": "acceptance",
        "verdict": verdict,
        "reasons": reasons,
        "backend": acc.backend,
        "count": acc.count,
        "uia_entries": acc.raw_entries,
        "correct_targets": acc.correct_targets,
        "query_ok": acc.query_ok,
        "role_button": acc.role_button,
        "past_end_reason": acc.past_end_reason,
        "empty": acc.empty,
        "duplicate_id_count": acc.duplicate_id_count,
        "empty_key_count": acc.empty_key_count,
        "malformed_key_count": acc.malformed_key_count,
        "duplicate_key_count": acc.duplicate_key_count,
        "non_sequential_key_count": acc.non_sequential_key_count,
        "ambiguity_empty_key_count": amb_key_check.empty,
        "ambiguity_malformed_key_count": amb_key_check.malformed,
        "ambiguity_duplicate_key_count": amb_key_check.duplicate,
        "ambiguity_non_sequential_key_count": amb_key_check.non_sequential,
        "dpi": acc.dpi,
        "walk_count_one_fraction": walk_one_fraction,
        "flow_walks": flow_walks,
        "flow_walks_min": flow_walks_min,
        "flow_walks_max": flow_walks_max,
        "expect_fp_refusal_count": expect_fp_refusal_count,
        "ambiguous_refusal_count": ambiguous_refusal_count,
        "cursor_changes": cursor_changes,
        "foreground_changes": foreground_changes,
        "cross_run": cross.iter().map(CrossRun::row).collect::<Vec<Value>>()
    });
    emit(&row);
    // PASS and INCONCLUSIVE are both expected here: INCONCLUSIVE reports
    // owner input or timing jitter, not a gate failure. FAIL always fails.
    assert!(
        verdict == "PASS" || verdict == "INCONCLUSIVE",
        "baseline acceptance failed: {reasons:?}"
    );
    if verdict == "PASS" {
        emit(&json!({
            "kind": "summary",
            "samples": samples.len(),
            "rounds": ROUNDS,
            "reps": REPS,
            "warmups": WARMUPS,
            "dpi": acc.dpi,
            "correct_targets": format!("{}/20", acc.correct_targets),
            "ocr_ms": 0
        }));
    }
}
