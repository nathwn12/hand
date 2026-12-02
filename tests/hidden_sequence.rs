//! Hidden-desktop CHECKPOINT sequence: one 'desktop_do' call on a private
//! desktop must expose two or more named steps, each with real pixels and the
//! fixture's own semantic read-back, and must tear everything down.
//!
//! The oracle is the fixture's own journal, written by the program's window
//! procedure, plus the reported capture bytes and measured surface deltas.
//! No screenshot of the owner's desktop, no shell GUI drive, no opt-ins.

mod common;

use common::{is_error, structured, text_of, Session};
use serde_json::{json, Value};
use std::ffi::c_void;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

static SEQ_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

const CHECKPOINTS: &[(&str, usize)] = &[("step-typed", 0), ("step-toggled", 1), ("step-final", 2)];

struct Scratch(PathBuf);

impl std::ops::Deref for Scratch {
    type Target = PathBuf;

    fn deref(&self) -> &PathBuf {
        &self.0
    }
}

impl AsRef<Path> for Scratch {
    fn as_ref(&self) -> &Path {
        &self.0
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn scratch(tag: &str) -> Scratch {
    let base = match std::env::var_os("NSTACK_SCRATCH").filter(|v| !v.is_empty()) {
        Some(v) => PathBuf::from(v),
        None => {
            let tmp = std::env::temp_dir();
            if tmp.join("opencode").is_dir() {
                tmp.join("opencode")
            } else {
                tmp
            }
        }
    };
    let _ = std::fs::create_dir_all(&base);
    let dir = base.join(format!(
        "hand-seq-{}-{}-{}",
        tag,
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ));
    std::fs::create_dir_all(&dir).expect("scratch directory");
    Scratch(dir)
}

fn rustc_path() -> PathBuf {
    let mut candidates = Vec::new();
    if let Ok(r) = std::env::var("RUSTC") {
        if !r.trim().is_empty() {
            candidates.push(PathBuf::from(r));
        }
    }
    candidates.push(PathBuf::from("rustc"));
    if let Ok(home) = std::env::var("CARGO_HOME") {
        candidates.push(PathBuf::from(home).join("bin").join("rustc.exe"));
    }
    if let Ok(profile) = std::env::var("USERPROFILE") {
        candidates.push(
            PathBuf::from(profile)
                .join(".cargo")
                .join("bin")
                .join("rustc.exe"),
        );
    }
    for c in &candidates {
        if Command::new(c)
            .arg("--version")
            .output()
            .is_ok_and(|o| o.status.success())
        {
            return c.clone();
        }
    }
    panic!("no working rustc (tried {candidates:?})");
}

/// Compile the same controlled fixture the root matrix uses. It writes its own
/// journal from its own window procedure and never activates or moves anything.
fn build_fixture(dir: &Path) -> PathBuf {
    let src = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("desktop_fixture")
        .join("fixture_app.rs");
    assert!(src.is_file(), "fixture source missing: {}", src.display());
    let exe = dir.join("fixture.exe");
    let out = Command::new(rustc_path())
        .args(["--edition", "2021", "-A", "warnings", "-o"])
        .arg(&exe)
        .arg(&src)
        .output()
        .expect("spawn rustc");
    assert!(
        out.status.success(),
        "fixture build failed: {} {}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    exe
}

fn wait_journal_pid(journal: &Path, ms: u64) -> Option<u32> {
    let deadline = Instant::now() + Duration::from_millis(ms);
    loop {
        if let Some(pid) = journal_pid(journal) {
            return Some(pid);
        }
        if Instant::now() >= deadline {
            return None;
        }
        std::thread::sleep(Duration::from_millis(25));
    }
}

fn journal_pid(journal: &Path) -> Option<u32> {
    let text = std::fs::read_to_string(journal).unwrap_or_default();
    for line in text.lines() {
        if let Some(rest) = line.strip_prefix("ready pid=") {
            if let Some(pid) = rest.split_whitespace().next() {
                return pid.parse().ok();
            }
        }
    }
    None
}

#[derive(Clone, Copy)]
#[repr(C)]
struct FileTime {
    lo: u32,
    hi: u32,
}

#[link(name = "kernel32")]
unsafe extern "system" {
    fn OpenProcess(access: u32, inherit: i32, pid: u32) -> *mut c_void;
    fn WaitForSingleObject(h: *mut c_void, ms: u32) -> u32;
    fn QueryFullProcessImageNameW(h: *mut c_void, flags: u32, buf: *mut u16, size: *mut u32)
        -> i32;
    fn GetProcessTimes(
        h: *mut c_void,
        c: *mut FileTime,
        e: *mut FileTime,
        k: *mut FileTime,
        u: *mut FileTime,
    ) -> i32;
    fn CloseHandle(h: *mut c_void) -> i32;
}

fn same_path(a: &str, b: &Path) -> bool {
    Path::new(a).file_name() == b.file_name()
}

/// A pid is not an identity: the handle pins the object and the image path
/// proves it is the fixture this test built before any conclusion is drawn.
fn wait_gone(pid: Option<u32>, exe: &Path, ms: u64) -> bool {
    let Some(pid) = pid else { return false };
    let deadline = Instant::now() + Duration::from_millis(ms);
    loop {
        unsafe {
            let h = OpenProcess(0x1000 | 0x0010_0000, 0, pid);
            if h.is_null() {
                return true;
            }
            let mut buf = vec![0u16; 2048];
            let mut size = buf.len() as u32;
            let path = if QueryFullProcessImageNameW(h, 0, buf.as_mut_ptr(), &mut size) != 0 {
                String::from_utf16_lossy(&buf[..size as usize])
            } else {
                String::new()
            };
            if !same_path(&path, exe) {
                CloseHandle(h);
                return true;
            }
            let mut z = [FileTime { lo: 0, hi: 0 }; 4];
            let exited = GetProcessTimes(h, &mut z[0], &mut z[1], &mut z[2], &mut z[3]) != 0
                && (z[1].lo != 0 || z[1].hi != 0);
            let waited = WaitForSingleObject(h, 0) == 0;
            CloseHandle(h);
            if exited || waited {
                return true;
            }
        }
        if Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(25));
    }
}

fn checkpoint_spec() -> Value {
    json!(CHECKPOINTS
        .iter()
        .map(|(label, i)| json!({"label": label, "after_action": i}))
        .collect::<Vec<_>>())
}

fn sequence_args(exe: &Path, journal: &Path) -> Value {
    let (bx, by) = (300 + 10 + 96 / 2, 300 + 80 + 28 / 2);
    json!({
        "desktop": "hidden",
        "background": exe.to_string_lossy(),
        "background_args": [journal.to_string_lossy()],
        "actions": [
            {"type": "type", "text": "alpha"},
            {"type": "click", "x": bx, "y": by},
            {"type": "type", "text": "beta"}
        ],
        "checkpoints": checkpoint_spec(),
        "settle_ms": 0
    })
}

#[test]
fn hidden_sequence_reports_named_checkpoints_with_pixels_and_independent_readback() {
    let _serial = SEQ_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let dir = scratch("green");
    let exe = build_fixture(&dir);
    let journal = dir.join("journal.txt");
    let mut s = Session::spawn();
    let started = Instant::now();
    let resp = s.call("desktop_do", sequence_args(&exe, &journal));
    let elapsed = started.elapsed();
    assert!(
        !is_error(&resp),
        "checkpoint burst failed: {}",
        text_of(&resp)
    );
    let sc = structured(&resp);
    // A measured physical delta is a typed, truthful denial, never a pass.
    // Both outcomes still carry the checkpoint evidence and teardown proof.
    let accepted = match sc["ok"].as_bool() {
        Some(true) => true,
        Some(false) => {
            assert_eq!(sc["code"].as_str(), Some("no_steal_violation"), "{sc}");
            let i = &sc["hidden_desktop"]["interference"];
            assert!(
                i.is_object(),
                "a denial must name the measured surfaces: {sc}"
            );
            let cb = i["cursor_before"].as_array().expect("cursor_before");
            let ca = i["cursor_after"].as_array().expect("cursor_after");
            let same_cursor = cb == ca;
            assert_eq!(i["cursorUnchanged"].as_bool(), Some(same_cursor), "{i}");
            assert_eq!(
                i["foregroundUnchanged"].as_bool(),
                Some(i["foreground_before"] == i["foreground_after"]),
                "{i}"
            );
            assert_eq!(i["clipboardUnchanged"].as_bool(), Some(true), "{i}");
            assert_eq!(sc["sendinput_calls"], Value::from(0), "{sc}");
            eprintln!(
                "SEQ_DENIED code=no_steal_violation surface={} teardown_proven={}",
                i, sc["hidden_desktop"]["teardown"]["proven"]
            );
            false
        }
        None => panic!("ok must be reported: {sc}"),
    };
    assert_eq!(sc["failed"], Value::from(0), "{sc}");
    assert_eq!(sc["sendinput_calls"], Value::from(0), "no real input: {sc}");
    let hd = &sc["hidden_desktop"];
    let cps = hd["checkpoints"].as_array().expect("checkpoints array");
    assert_eq!(
        cps.len(),
        CHECKPOINTS.len(),
        "one named checkpoint per step: {hd}"
    );
    let mut labels = Vec::new();
    let mut readbacks = Vec::new();
    let mut prev_t = -1.0;
    for (k, cp) in cps.iter().enumerate() {
        let label = cp["label"].as_str().expect("checkpoint label").to_string();
        assert_eq!(label, CHECKPOINTS[k].0, "step {k}: {cp}");
        labels.push(label);
        let t = cp["t_ms"].as_f64().expect("monotonic t_ms");
        assert!(t > prev_t, "t_ms must increase: {t} <= {prev_t}");
        prev_t = t;
        let cap = &cp["capture"];
        assert_eq!(
            cap["ok"].as_bool(),
            Some(true),
            "real frame at step {k}: {cap}"
        );
        assert!(cap["w"].as_i64().unwrap_or(0) > 0, "{cap}");
        assert!(cap["h"].as_i64().unwrap_or(0) > 0, "{cap}");
        assert!(cap["bytes"].as_u64().unwrap_or(0) > 0, "{cap}");
        assert!(
            cap["png_b64"].as_str().is_some_and(|s| !s.is_empty()),
            "{cap}"
        );
        let readback = cp["readback"]
            .as_str()
            .expect("semantic readback")
            .to_string();
        assert!(!readback.is_empty(), "readback at step {k}: {cp}");
        readbacks.push(readback);
        let fg_ok = cp["foregroundUnchanged"].as_bool().unwrap_or(false);
        let cursor_ok = cp["cursorUnchanged"].as_bool().unwrap_or(false);
        let clipboard_ok = cp["clipboardUnchanged"].as_bool().unwrap_or(false);
        let sendinput = cp["issued"]["sendinput"].as_u64().unwrap_or(0);
        assert!(clipboard_ok, "this slice never writes the clipboard: {cp}");
        assert_eq!(sendinput, 0, "no real input on this path: {cp}");
        assert_eq!(
            cp["noSteal"].as_bool(),
            Some(fg_ok && cursor_ok && clipboard_ok && sendinput == 0),
            "the verdict must name the measured surfaces: {cp}"
        );
        if accepted {
            assert!(
                fg_ok && cursor_ok,
                "a clean trial needs clean surfaces: {cp}"
            );
        }
    }
    for cp in cps {
        assert_eq!(
            cp["noSteal"].as_bool(),
            Some(accepted),
            "the per-step verdict must match the call's outcome: {cp}"
        );
    }
    assert_eq!(labels.len(), 3);
    labels.sort();
    labels.dedup();
    assert_eq!(labels.len(), 3, "labels must differ");
    readbacks.sort();
    readbacks.dedup();
    assert_eq!(
        readbacks.len(),
        3,
        "semantic state must differ at each step"
    );
    for (k, cp) in cps.iter().enumerate().skip(1) {
        assert!(
            cp["pixel"]["changed"].as_u64().unwrap_or(0) > 0,
            "pixels must differ at step {k}: {}",
            cp["pixel"]
        );
    }
    assert_eq!(hd["teardown"]["proven"].as_bool(), Some(true), "{hd}");
    assert_eq!(
        hd["teardown"]["desktop_empty"].as_bool(),
        Some(true),
        "{hd}"
    );
    assert_eq!(
        hd["teardown"]["process_exited"].as_bool(),
        Some(true),
        "{hd}"
    );
    assert_eq!(
        hd["teardown"]["open_after_close_null"].as_bool(),
        Some(true),
        "{hd}"
    );
    assert_eq!(
        hd["absent_from_owner_enum_windows"].as_bool(),
        Some(true),
        "{hd}"
    );

    let lines: Vec<String> = std::fs::read_to_string(&journal)
        .unwrap_or_default()
        .lines()
        .map(|l| l.trim().to_string())
        .filter(|l| !l.is_empty())
        .collect();
    assert!(
        lines.iter().any(|l| l == "edit=alpha"),
        "fixture journal: {lines:?}"
    );
    assert!(
        lines.iter().any(|l| l == "toggle=on"),
        "fixture journal: {lines:?}"
    );
    assert!(
        lines.iter().any(|l| l == "close"),
        "fixture saw WM_CLOSE: {lines:?}"
    );
    assert!(
        wait_gone(journal_pid(&journal), &exe, 10000),
        "fixture survived teardown"
    );
    eprintln!(
        "SEQ_OK elapsed_ms={} launch_ms={} teardown_ms={} labels={:?}",
        elapsed.as_millis(),
        hd["launch_ms"].as_f64().unwrap_or(-1.0),
        hd["teardown"]["teardown_ms"].as_f64().unwrap_or(-1.0),
        labels
    );
    for cp in cps {
        eprintln!(
            "SEQ_STEP label={} t_ms={} readback={:?} capture_bytes={} changed={} observe_ms={} readback_ms={} issued={}",
            cp["label"].as_str().unwrap_or("?"),
            cp["t_ms"].as_f64().unwrap_or(-1.0),
            cp["readback"].as_str().unwrap_or(""),
            cp["capture"]["bytes"].as_u64().unwrap_or(0),
            cp["pixel"]["changed"].as_u64().unwrap_or(0),
            cp["observe_ms"].as_f64().unwrap_or(-1.0),
            cp["readback_ms"].as_f64().unwrap_or(-1.0),
            cp["issued"]
        );
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn checkpoint_mode_refuses_unsafe_opt_ins_by_name() {
    let _serial = SEQ_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let dir = scratch("flags");
    let exe = build_fixture(&dir);
    let journal = dir.join("journal.txt");
    let mut s = Session::spawn();
    for flag in [
        "allow_cursor",
        "allow_foreground",
        "allow_clipboard",
        "restore_clipboard",
    ] {
        let mut args = sequence_args(&exe, &journal);
        args[flag] = json!(true);
        let resp = s.call("desktop_do", args);
        assert!(
            is_error(&resp),
            "{flag} must be refused: {}",
            text_of(&resp)
        );
        let text = text_of(&resp);
        assert!(text.contains(flag), "refusal names {flag}: {text}");
        assert!(!journal.exists(), "{flag} must not launch anything");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn checkpoint_mode_refuses_program_and_selector_shapes() {
    let _serial = SEQ_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let dir = scratch("program");
    let journal = dir.join("journal.txt");
    let mut s = Session::spawn();
    for (background, expected) in [
        ("hwnd:1234", "window selector"),
        ("title:anything", "window selector"),
    ] {
        let mut args = sequence_args(&dir.join("unused.exe"), &journal);
        args["background"] = json!(background);
        let resp = s.call("desktop_do", args);
        assert!(is_error(&resp), "{background} must be refused");
        let text = text_of(&resp);
        assert!(text.contains(expected), "refusal names the shape: {text}");
        assert!(!journal.exists(), "no launch on a refused program");
    }
    let missing = dir.join("no-such-program.exe");
    let args = sequence_args(&missing, &journal);
    let resp = s.call("desktop_do", args);
    assert!(is_error(&resp), "a missing program must be refused");
    assert!(
        text_of(&resp).contains("no-such-program.exe"),
        "{}",
        text_of(&resp)
    );
    assert!(!journal.exists(), "no launch for a missing program");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn checkpoint_dry_run_delivers_nothing() {
    let _serial = SEQ_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let dir = scratch("dry");
    let exe = build_fixture(&dir);
    let journal = dir.join("journal.txt");
    let mut s = Session::spawn();
    let mut args = sequence_args(&exe, &journal);
    args["dry_run"] = json!(true);
    let resp = s.call("desktop_do", args);
    assert!(
        is_error(&resp),
        "checkpoint dry_run must be a typed refusal: {}",
        text_of(&resp)
    );
    assert!(!journal.exists(), "dry_run must not launch the fixture");
    let sc = structured(&resp);
    assert!(
        sc.get("hidden_desktop")
            .is_none_or(|h| h["checkpoints"].is_null()),
        "{sc}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn checkpoint_mode_with_an_explicit_target_is_refused() {
    let _serial = SEQ_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let dir = scratch("target");
    let exe = build_fixture(&dir);
    let journal = dir.join("journal.txt");
    let mut s = Session::spawn();
    let listed = s.call("desktop_list_windows", json!({}));
    let windows = structured(&listed)["windows"]
        .as_array()
        .expect("windows")
        .clone();
    let own = std::process::id();
    let candidate = windows
        .iter()
        .find(|w| {
            w["hwnd"].as_i64().is_some()
                && w["pid"].as_u64().map(|p| p as u32) != Some(own)
                && w["title"].as_str().is_some_and(|t| !t.trim().is_empty())
        })
        .unwrap_or_else(|| panic!("no ordinary target window: {windows:?}"));
    let mut args = sequence_args(&exe, &journal);
    args["target"] = json!({"hwnd": candidate["hwnd"].as_i64().unwrap()});
    let resp = s.call("desktop_do", args);
    assert!(
        is_error(&resp),
        "an explicit target cannot earn a hidden checkpoint: {}",
        text_of(&resp)
    );
    assert!(
        text_of(&resp).contains("target"),
        "refusal names the target: {}",
        text_of(&resp)
    );
    assert!(!journal.exists(), "refused target mode must not launch");
    let _ = std::fs::remove_dir_all(&dir);
}

/// Interrupt an in-flight checkpoint call three ways. In every arm the journal
/// pid must be reaped by the launch's kill-on-close cover, not left orphaned.
#[test]
fn interrupted_checkpoint_calls_leave_no_process() {
    let _serial = SEQ_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    for mode in ["cancel", "eof", "client-exit"] {
        let dir = scratch(mode);
        let exe = build_fixture(&dir);
        let journal = dir.join("journal.txt");
        let mut s = Session::spawn();
        let mut args = sequence_args(&exe, &journal);
        args["actions"] = json!([
            {"type": "type", "text": "alpha"},
            {"type": "wait", "ms": 30000},
            {"type": "click", "x": 358, "y": 394}
        ]);
        args["checkpoints"] = json!([
            {"label": "before-wait", "after_action": 0},
            {"label": "after-wait", "after_action": 2}
        ]);
        let id = 77;
        s.send(&json!({"jsonrpc": "2.0", "id": id, "method": "tools/call",
            "params": {"name": "desktop_do", "arguments": args}}));
        assert!(
            wait_journal_pid(&journal, 12000).is_some(),
            "{mode}: the fixture never launched before the interruption"
        );
        match mode {
            "cancel" => {
                s.send(
                    &json!({"jsonrpc": "2.0", "method": "notifications/cancelled",
                    "params": {"requestId": id}}),
                );
                let _ = s.recv_timeout(Duration::from_millis(500));
                assert!(
                    wait_gone(journal_pid(&journal), &exe, 15000),
                    "cancel alone orphaned the hidden fixture"
                );
                eprintln!("SEQ_CANCEL_REAPED pid={:?}", journal_pid(&journal));
            }
            "eof" => {
                s.close_stdin();
                let _ = s.wait_exit(Duration::from_secs(10));
            }
            _ => {
                let _ = s.child.kill();
                let _ = s.child.wait();
            }
        }
        if mode == "cancel" {
            let _ = s.child.kill();
            let _ = s.child.wait();
        }
        assert!(journal.exists(), "{mode}: the fixture never launched");
        assert!(
            wait_gone(journal_pid(&journal), &exe, 15000),
            "{mode} orphaned the hidden fixture"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[test]
fn checkpoint_capture_deadline_still_leaves_no_process_or_desktop() {
    let _serial = SEQ_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let dir = scratch("deadline");
    let exe = build_fixture(&dir);
    let journal = dir.join("journal.txt");
    let mut s = Session::spawn_with_env(&[("PUPPET_CAPTURE_TIMEOUT_MS", "200")]);
    let resp = s.call("desktop_do", sequence_args(&exe, &journal));
    let sc = structured(&resp);
    let hd = &sc["hidden_desktop"];
    assert_eq!(hd["teardown"]["proven"].as_bool(), Some(true), "{hd}");
    assert_eq!(
        hd["teardown"]["desktop_empty"].as_bool(),
        Some(true),
        "{hd}"
    );
    assert_eq!(
        hd["teardown"]["process_exited"].as_bool(),
        Some(true),
        "{hd}"
    );
    assert_eq!(
        hd["teardown"]["open_after_close_null"].as_bool(),
        Some(true),
        "{hd}"
    );
    if sc["ok"].as_bool() != Some(true) {
        assert!(
            sc.get("code").and_then(Value::as_str).is_some(),
            "a denial must be typed: {sc}"
        );
        eprintln!("SEQ_DEADLINE code={}", sc["code"].as_str().unwrap_or("?"));
    }
    assert!(journal.exists(), "deadline: the fixture never launched");
    assert!(
        wait_gone(journal_pid(&journal), &exe, 15000),
        "deadline arm leaked"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn observation_policy_report_permits_only_the_observation_delta() {
    let _serial = SEQ_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let dir = scratch("observe-ok");
    let exe = build_fixture(&dir);
    let journal = dir.join("journal.txt");
    let mut s = Session::spawn_with_env(&[
        ("HAND_TEST_HOOKS", "1"),
        ("HAND_TEST_OBSERVATION_DELTA", "1"),
    ]);
    let mut args = sequence_args(&exe, &journal);
    args["observation_policy"] = json!("report");
    let resp = s.call("desktop_do", args);
    assert!(
        !is_error(&resp),
        "an explicit report opt-in must not be a tool error: {}",
        text_of(&resp)
    );
    let sc = structured(&resp);
    assert_eq!(sc["ok"].as_bool(), Some(true), "permitted success: {sc}");
    assert_eq!(sc["failed"], Value::from(0), "{sc}");
    assert!(
        sc.get("code").is_none(),
        "no denial on a permitted call: {sc}"
    );
    assert_eq!(
        sc["sendinput_calls"],
        Value::from(0),
        "the hook changed no input counter: {sc}"
    );
    let hd = &sc["hidden_desktop"];
    assert_eq!(hd["owner_cursor_delta"], Value::from(1), "{hd}");
    assert_eq!(hd["owner_foreground_delta"], Value::from(1), "{hd}");
    assert_ne!(hd["cursor_before"], hd["cursor_after"], "{hd}");
    assert_ne!(hd["foreground_before"], hd["foreground_after"], "{hd}");
    let hook = &hd["observation_hook"];
    assert_eq!(hook["source"].as_str(), Some("test-hook"), "{hd}");
    assert_eq!(hook["cursor_delta"].as_bool(), Some(true), "{hd}");
    assert_eq!(hook["foreground_delta"].as_bool(), Some(true), "{hd}");
    let cps = hd["checkpoints"].as_array().expect("checkpoints array");
    assert_eq!(cps.len(), CHECKPOINTS.len(), "{hd}");
    let mut readbacks = Vec::new();
    for cp in cps {
        assert_eq!(
            cp["noSteal"].as_bool(),
            Some(false),
            "an observed delta is never claimed clean: {cp}"
        );
        assert_eq!(cp["foregroundUnchanged"].as_bool(), Some(false), "{cp}");
        assert_eq!(cp["cursorUnchanged"].as_bool(), Some(false), "{cp}");
        assert_eq!(cp["clipboardUnchanged"].as_bool(), Some(true), "{cp}");
        assert_eq!(cp["issued"]["sendinput"], Value::from(0), "{cp}");
        assert_eq!(cp["capture"]["ok"].as_bool(), Some(true), "{cp}");
        assert!(cp["capture"]["bytes"].as_u64().unwrap_or(0) > 0, "{cp}");
        let rb = cp["readback"].as_str().expect("readback").to_string();
        assert!(!rb.is_empty(), "{cp}");
        readbacks.push(rb);
    }
    readbacks.sort();
    readbacks.dedup();
    assert_eq!(
        readbacks.len(),
        CHECKPOINTS.len(),
        "every action landed: {readbacks:?}"
    );
    let lines: Vec<String> = std::fs::read_to_string(&journal)
        .unwrap_or_default()
        .lines()
        .map(|l| l.trim().to_string())
        .filter(|l| !l.is_empty())
        .collect();
    assert!(
        lines.iter().any(|l| l == "edit=alpha"),
        "journal: {lines:?}"
    );
    assert!(lines.iter().any(|l| l == "toggle=on"), "journal: {lines:?}");
    assert!(lines.iter().any(|l| l == "close"), "journal: {lines:?}");
    assert_eq!(hd["teardown"]["proven"].as_bool(), Some(true), "{hd}");
    assert_eq!(
        hd["teardown"]["desktop_empty"].as_bool(),
        Some(true),
        "{hd}"
    );
    assert_eq!(
        hd["teardown"]["process_exited"].as_bool(),
        Some(true),
        "{hd}"
    );
    assert!(journal.exists(), "the fixture must have launched");
    assert!(
        wait_gone(journal_pid(&journal), &exe, 15000),
        "observation trial orphaned the fixture"
    );
    eprintln!("OBSERVE_OK policy=report deltas=1,1 noSteal=false teardown_proven=true");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn observation_policy_absent_denies_the_same_injected_delta() {
    let _serial = SEQ_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let dir = scratch("observe-strict");
    let exe = build_fixture(&dir);
    let journal = dir.join("journal.txt");
    let mut s = Session::spawn_with_env(&[
        ("HAND_TEST_HOOKS", "1"),
        ("HAND_TEST_OBSERVATION_DELTA", "1"),
    ]);
    // NO observation_policy: the hook alone must never opt a caller in.
    let resp = s.call("desktop_do", sequence_args(&exe, &journal));
    let sc = structured(&resp);
    assert_eq!(
        sc["ok"].as_bool(),
        Some(false),
        "strict default denies: {sc}"
    );
    assert_eq!(sc["code"].as_str(), Some("no_steal_violation"), "{sc}");
    assert!(
        sc["error"].as_str().is_some_and(|e| !e.is_empty()),
        "the denial names its cause: {sc}"
    );
    assert_eq!(
        sc["sendinput_calls"],
        Value::from(0),
        "the hook changed no input counter: {sc}"
    );
    let hd = &sc["hidden_desktop"];
    assert_eq!(hd["owner_cursor_delta"], Value::from(1), "{hd}");
    assert_eq!(hd["owner_foreground_delta"], Value::from(1), "{hd}");
    assert_eq!(
        hd["observation_hook"]["source"].as_str(),
        Some("test-hook"),
        "{hd}"
    );
    let cps = hd["checkpoints"].as_array().expect("checkpoints array");
    assert_eq!(cps.len(), CHECKPOINTS.len(), "{hd}");
    for cp in cps {
        assert_eq!(cp["noSteal"].as_bool(), Some(false), "{cp}");
        assert_eq!(cp["capture"]["ok"].as_bool(), Some(true), "{cp}");
        assert_eq!(cp["issued"]["sendinput"], Value::from(0), "{cp}");
    }
    assert_eq!(hd["teardown"]["proven"].as_bool(), Some(true), "{hd}");
    assert!(journal.exists(), "the fixture must have launched");
    assert!(
        wait_gone(journal_pid(&journal), &exe, 15000),
        "strict trial orphaned the fixture"
    );
    eprintln!("OBSERVE_DENIED_STRICT code=no_steal_violation deltas=1,1 ok=false");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn observation_policy_absent_deadline_still_denies() {
    let _serial = SEQ_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let dir = scratch("observe-deny");
    let exe = build_fixture(&dir);
    let journal = dir.join("journal.txt");
    let mut s = Session::spawn_with_env(&[
        ("HAND_TEST_HOOKS", "1"),
        ("HAND_TEST_OBSERVATION_DELTA", "1"),
        ("PUPPET_TEST_BURST_BUDGET_MS", "500"),
    ]);
    let mut args = sequence_args(&exe, &journal);
    args["actions"] = json!([
        {"type": "type", "text": "alpha"},
        {"type": "wait", "ms": 3000},
        {"type": "click", "x": 358, "y": 394}
    ]);
    let resp = s.call("desktop_do", args);
    let sc = structured(&resp);
    assert_eq!(sc["ok"].as_bool(), Some(false), "a deadline denies: {sc}");
    let code = sc["code"].as_str().unwrap_or("");
    assert!(!code.is_empty(), "the denial is typed: {sc}");
    assert!(
        sc["error"].as_str().is_some_and(|e| !e.is_empty()),
        "the denial names its cause: {sc}"
    );
    assert_eq!(
        sc["sendinput_calls"],
        Value::from(0),
        "the hook changed no input counter: {sc}"
    );
    let hd = &sc["hidden_desktop"];
    assert_eq!(hd["owner_cursor_delta"], Value::from(1), "{hd}");
    assert_eq!(hd["owner_foreground_delta"], Value::from(1), "{hd}");
    assert_eq!(
        hd["observation_hook"]["source"].as_str(),
        Some("test-hook"),
        "{hd}"
    );
    assert_eq!(hd["teardown"]["proven"].as_bool(), Some(true), "{hd}");
    assert!(journal.exists(), "the fixture must have launched");
    assert!(
        wait_gone(journal_pid(&journal), &exe, 15000),
        "deadline trial orphaned the fixture"
    );
    eprintln!("OBSERVE_DENIED_STRICT_DEADLINE code={code} deltas=1,1 ok=false");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn observation_policy_bad_value_is_a_typed_argument_error() {
    let mut s = Session::spawn();
    let mut args = sequence_args(Path::new("fixture.exe"), Path::new("journal.txt"));
    args["observation_policy"] = json!("lax");
    let resp = s.call("desktop_do", args);
    assert!(
        is_error(&resp),
        "an out-of-enum value must be fatal: {resp}"
    );
    let text = text_of(&resp);
    assert!(text.contains("observation_policy"), "{text}");
    assert!(
        text.contains("'strict'") && text.contains("'report'"),
        "{text}"
    );
    assert!(text.contains("literal_error"), "{text}");
    eprintln!("OBSERVE_BAD_VALUE typed=observation_policy valid=[strict,report]");
}

#[test]
fn observation_policy_report_without_checkpoints_is_a_typed_refusal() {
    let mut s = Session::spawn();
    let mut args = sequence_args(Path::new("fixture.exe"), Path::new("journal.txt"));
    args.as_object_mut()
        .expect("do arguments object")
        .remove("checkpoints");
    args["observation_policy"] = json!("report");
    let resp = s.call("desktop_do", args);
    let sc = structured(&resp);
    assert_eq!(sc["ok"].as_bool(), Some(false), "{sc}");
    assert_eq!(sc["code"].as_str(), Some("invalid_args"), "{sc}");
    assert_eq!(sc["arg"].as_str(), Some("observation_policy"), "{sc}");
    eprintln!("OBSERVE_REFUSAL arg=observation_policy code=invalid_args");
}

#[test]
fn observation_policy_absent_denies_transient_checkpoint_delta() {
    let _serial = SEQ_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let dir = scratch("observe-transient-strict");
    let exe = build_fixture(&dir);
    let journal = dir.join("journal.txt");
    let mut s = Session::spawn_with_env(&[
        ("HAND_TEST_HOOKS", "1"),
        ("HAND_TEST_OBSERVATION_DELTA", "transient"),
    ]);
    // NO observation_policy: a checkpoint delta is fatal under strict even
    // when the endpoint is back at its entry state by the final sample.
    let resp = s.call("desktop_do", sequence_args(&exe, &journal));
    let sc = structured(&resp);
    assert_eq!(sc["ok"].as_bool(), Some(false), "strict denies: {sc}");
    assert_eq!(sc["code"].as_str(), Some("no_steal_violation"), "{sc}");
    assert!(
        sc["error"].as_str().is_some_and(|e| !e.is_empty()),
        "the denial names its cause: {sc}"
    );
    assert_eq!(sc["sendinput_calls"], Value::from(0), "{sc}");
    let hd = &sc["hidden_desktop"];
    assert_eq!(
        hd["owner_cursor_delta"],
        Value::from(0),
        "final cursor clean: {hd}"
    );
    assert_eq!(
        hd["owner_foreground_delta"],
        Value::from(0),
        "final focus clean: {hd}"
    );
    assert_eq!(hd["cursor_before"], hd["cursor_after"], "{hd}");
    assert_eq!(hd["foreground_before"], hd["foreground_after"], "{hd}");
    assert_eq!(
        hd["observation_hook"]["source"].as_str(),
        Some("test-hook"),
        "{hd}"
    );
    let cps = hd["checkpoints"].as_array().expect("checkpoints array");
    assert_eq!(cps.len(), CHECKPOINTS.len(), "{hd}");
    for cp in cps {
        assert_eq!(
            cp["noSteal"].as_bool(),
            Some(false),
            "the transient delta is still reported at the checkpoint: {cp}"
        );
        assert_eq!(cp["capture"]["ok"].as_bool(), Some(true), "{cp}");
        assert_eq!(cp["issued"]["sendinput"], Value::from(0), "{cp}");
    }
    assert_eq!(hd["teardown"]["proven"].as_bool(), Some(true), "{hd}");
    assert!(journal.exists(), "the fixture must have launched");
    assert!(
        wait_gone(journal_pid(&journal), &exe, 15000),
        "strict transient trial orphaned the fixture"
    );
    eprintln!(
        "OBSERVE_TRANSIENT_DENIED code=no_steal_violation checkpoints=1,1 final=0,0 ok=false"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn observation_policy_report_permits_transient_checkpoint_delta() {
    let _serial = SEQ_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let dir = scratch("observe-transient-report");
    let exe = build_fixture(&dir);
    let journal = dir.join("journal.txt");
    let mut s = Session::spawn_with_env(&[
        ("HAND_TEST_HOOKS", "1"),
        ("HAND_TEST_OBSERVATION_DELTA", "transient"),
    ]);
    let mut args = sequence_args(&exe, &journal);
    args["observation_policy"] = json!("report");
    let resp = s.call("desktop_do", args);
    assert!(
        !is_error(&resp),
        "an explicit report opt-in must not be a tool error: {}",
        text_of(&resp)
    );
    let sc = structured(&resp);
    assert_eq!(sc["ok"].as_bool(), Some(true), "permitted success: {sc}");
    assert_eq!(sc["failed"], Value::from(0), "{sc}");
    assert!(
        sc.get("code").is_none(),
        "no denial on a permitted call: {sc}"
    );
    assert_eq!(sc["sendinput_calls"], Value::from(0), "{sc}");
    let hd = &sc["hidden_desktop"];
    assert_eq!(
        hd["owner_cursor_delta"],
        Value::from(0),
        "final cursor clean: {hd}"
    );
    assert_eq!(
        hd["owner_foreground_delta"],
        Value::from(0),
        "final focus clean: {hd}"
    );
    assert_eq!(hd["cursor_before"], hd["cursor_after"], "{hd}");
    assert_eq!(hd["foreground_before"], hd["foreground_after"], "{hd}");
    assert_eq!(
        hd["observation_hook"]["source"].as_str(),
        Some("test-hook"),
        "{hd}"
    );
    let cps = hd["checkpoints"].as_array().expect("checkpoints array");
    assert_eq!(cps.len(), CHECKPOINTS.len(), "{hd}");
    let mut readbacks = Vec::new();
    for cp in cps {
        assert_eq!(
            cp["noSteal"].as_bool(),
            Some(false),
            "report only reports the transient delta: {cp}"
        );
        assert_eq!(cp["capture"]["ok"].as_bool(), Some(true), "{cp}");
        assert!(cp["capture"]["bytes"].as_u64().unwrap_or(0) > 0, "{cp}");
        assert_eq!(cp["issued"]["sendinput"], Value::from(0), "{cp}");
        readbacks.push(cp["readback"].as_str().expect("readback").to_string());
    }
    readbacks.sort();
    readbacks.dedup();
    assert_eq!(
        readbacks.len(),
        CHECKPOINTS.len(),
        "every action landed: {readbacks:?}"
    );
    assert_eq!(hd["teardown"]["proven"].as_bool(), Some(true), "{hd}");
    assert_eq!(
        hd["teardown"]["desktop_empty"].as_bool(),
        Some(true),
        "{hd}"
    );
    assert!(journal.exists(), "the fixture must have launched");
    assert!(
        wait_gone(journal_pid(&journal), &exe, 15000),
        "report transient trial orphaned the fixture"
    );
    eprintln!("OBSERVE_TRANSIENT_OK policy=report checkpoints=1,1 final=0,0 noSteal=false teardown_proven=true");
    let _ = std::fs::remove_dir_all(&dir);
}

fn hidden_evidence_intact(sc: &Value) {
    let hd = &sc["hidden_desktop"];
    assert_eq!(sc["failed"], Value::from(0), "{sc}");
    assert_eq!(sc["sendinput_calls"], Value::from(0), "{sc}");
    assert_eq!(hd["teardown"]["proven"].as_bool(), Some(true), "{hd}");
    assert_eq!(
        hd["teardown"]["desktop_empty"].as_bool(),
        Some(true),
        "{hd}"
    );
    let cps = hd["checkpoints"].as_array().expect("checkpoints array");
    assert_eq!(cps.len(), CHECKPOINTS.len(), "{hd}");
    let mut readbacks = Vec::new();
    for cp in cps {
        assert_eq!(cp["capture"]["ok"].as_bool(), Some(true), "{cp}");
        assert!(cp["capture"]["bytes"].as_u64().unwrap_or(0) > 0, "{cp}");
        assert_eq!(cp["issued"]["sendinput"], Value::from(0), "{cp}");
        readbacks.push(cp["readback"].as_str().expect("readback").to_string());
    }
    readbacks.sort();
    readbacks.dedup();
    assert_eq!(
        readbacks.len(),
        CHECKPOINTS.len(),
        "every action landed: {readbacks:?}"
    );
    // A transient owner-surface delta is a typed denial, never a success. Both
    // outcomes must still carry the checkpoint and teardown proof above.
    match sc["ok"].as_bool() {
        Some(true) => assert!(sc.get("code").is_none(), "{sc}"),
        Some(false) => assert_eq!(sc["code"].as_str(), Some("no_steal_violation"), "{sc}"),
        None => panic!("ok must be reported: {sc}"),
    }
}

/// A pre-created journal-shaped file argument is not a document: the launch
/// must not spend the document-stem budget waiting for a title that never
/// names it (the fixture's title is hand-desktop-fixture-<pid>).
#[test]
fn hidden_journal_argument_does_not_stall_launch() {
    let _serial = SEQ_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let dir = scratch("journal-arg");
    let exe = build_fixture(&dir);
    let journal = dir.join("journal.txt");
    std::fs::write(&journal, "pre-created journal\nready pending\n").expect("pre-create journal");
    assert!(
        journal.is_file(),
        "the document inference must see the file"
    );
    let mut s = Session::spawn();
    let resp = s.call("desktop_do", sequence_args(&exe, &journal));
    assert!(!is_error(&resp), "journal call failed: {}", text_of(&resp));
    let sc = structured(&resp);
    hidden_evidence_intact(sc);
    let launch = sc["hidden_desktop"]["launch_ms"]
        .as_f64()
        .expect("launch_ms");
    assert!(
        launch < 1500.0,
        "journal argument stalled launch: {launch} ms; {sc}"
    );
    let title = sc["hidden_desktop"]["window_title"]
        .as_str()
        .unwrap_or_default();
    assert!(
        !title.contains("journal"),
        "the title must stay real: {title}"
    );
    assert!(
        wait_gone(journal_pid(&journal), &exe, 15000),
        "journal trial orphaned the fixture"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// Simulated Win11 Notepad: the app shows a restored tab with an editable
/// control immediately, then selects the async file tab and retitles itself.
/// Hand must still wait for that title before snapshotting and driving, so
/// the typed text lands in the document and the revert restores it.
#[test]
fn hidden_async_document_tab_is_confirmed_before_driving() {
    let _serial = SEQ_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let dir = scratch("async-doc");
    let exe = build_fixture(&dir);
    let stem = format!("doc-{}", std::process::id());
    let doc = dir.join(format!("{stem}.txt"));
    std::fs::write(&doc, "document text").expect("pre-create document");
    let delay = 600u64;
    let bx = 300 + 10 + 96 / 2;
    let by = 300 + 80 + 28 / 2;
    let args = json!({
        "desktop": "hidden",
        "background": exe.to_string_lossy(),
        "background_args": [
            doc.to_string_lossy(),
            format!("async:{delay}:{stem}")
        ],
        "actions": [
            {"type": "type", "text": "alpha"},
            {"type": "click", "x": bx, "y": by},
            {"type": "type", "text": "beta"}
        ],
        "checkpoints": checkpoint_spec(),
        "settle_ms": 0
    });
    let mut s = Session::spawn();
    let resp = s.call("desktop_do", args);
    assert!(
        !is_error(&resp),
        "async document call failed: {}",
        text_of(&resp)
    );
    let sc = structured(&resp);
    hidden_evidence_intact(sc);
    let hd = &sc["hidden_desktop"];
    let title = hd["window_title"].as_str().unwrap_or_default().to_string();
    assert!(
        title.to_lowercase().contains(&stem),
        "async tab was not confirmed: {title}"
    );
    let pre = hd["pre_drive_text"].as_str().unwrap_or_default();
    assert!(
        pre.contains("document text"),
        "snapshot took the restored tab: {pre}"
    );
    assert!(
        !pre.contains("restored text"),
        "snapshot preceded tab selection: {pre}"
    );
    let post = hd["post_revert_text"].as_str().unwrap_or_default();
    assert!(
        post.contains("document text"),
        "document text was not reverted: {post}"
    );
    assert_eq!(
        hd["reverted"].as_bool(),
        Some(true),
        "the async document tab must be reported reverted after drive: {hd}"
    );
    // The document file doubles as the fixture journal in this mode: the
    // first argument is the file Hand must infer the stem from.
    let journal_text = std::fs::read_to_string(&doc).unwrap_or_default();
    assert!(
        journal_text.contains("title_switched=1"),
        "fixture never selected the document tab: {journal_text}"
    );
    assert!(
        wait_gone(journal_pid(&doc), &exe, 15000),
        "async trial orphaned the fixture"
    );
    let _ = std::fs::remove_dir_all(&dir);
}
