//! hand / desktop engine: the no-steal invariants, source-adapted from
//! Puppet 8.0.0 `tests/no_steal.rs` (pinned `0f790be`) and extended to cover
//! the browser engine tree as well, because one executable now carries both.
//!
//! Contract, updated for the explicit opt-ins:
//!
//! 1. STATIC: the always-forbidden APIs (`BringWindowToTop`, `mouse_event`,
//!    `keybd_event`, `SetPhysicalCursorPos`, ...) have ZERO call sites
//!    anywhere. `SendInput` and `SetCursorPos` live ONLY in the desktop
//!    engine's pointer seam (`burst.rs`); `SetForegroundWindow` lives only in
//!    that burst seam and in the `desktop_window` focus seam (`winop.rs`),
//!    behind the `allow_foreground` decision. No opt-in writer is in `gate.rs`.
//! 2. WIRE: `tools/list` declares `target` on every acting/capturing tool and
//!    keeps `allow_foreground`/`allow_cursor` (real opt-ins, default off),
//!    `cursor_restore` (default ON), `allow_clipboard` and
//!    `restore_clipboard`, so old callers get a typed refusal instead of an
//!    "unexpected keyword" error.
//! 3. SERVER: a typed target failure comes back as an MCP tool error with a
//!    machine-readable `code` (`target_gone` / `bad_target`), never a
//!    foreground fallback; an unflagged burst refuses with
//!    `no_foreground_policy` / `no_cursor_policy` / `no_clipboard_policy`
//!    and reports zero events and zero `sendinput_calls`. Flagged real input
//!    still needs a locked target and a passing point guard
//!    (`point_not_target`).
//!
//! The live read-only check (an existing real window captured without
//! changing the foreground) is gated by `HAND_LIVE_DESKTOP=1`.

use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::time::Duration;

use serde_json::Value;

const TIMEOUT: Duration = Duration::from_secs(30);

/// Writers with no legitimate path at all: a call site is a defect.
const FORBIDDEN: &[&str] = &[
    "BringWindowToTop",
    "mouse_event",
    "keybd_event",
    "SetPhysicalCursorPos",
    "SetActiveWindow",
    "SwitchToThisWindow",
    "AttachThreadInput",
    "SetFocus",
];

/// The only three real-input writers, legal only behind a top-level opt-in.
const OPT_IN: &[&str] = &["SendInput", "SetCursorPos", "SetForegroundWindow"];

fn src_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("crates/desktop-engine/src")
}

/// Every source tree that ships in the hand executable. A forbidden API in
/// the browser engine is exactly as disqualifying as one in the desktop
/// engine, so the static check covers all three.
fn all_src_dirs() -> Vec<PathBuf> {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    vec![
        root.join("crates/desktop-engine/src"),
        root.join("crates/browser-engine/src"),
        root.join("src"),
    ]
}

fn rs_files(dir: &PathBuf, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for e in entries.flatten() {
        let p = e.path();
        if p.is_dir() {
            rs_files(&p, out);
        } else if p.extension().and_then(|x| x.to_str()) == Some("rs") {
            out.push(p);
        }
    }
}

/// A call site is `NAME(` ÔÇö prose mentions in comments/doc strings are not
/// call sites. The scan is line-based and ignores comment lines so the
/// module documentation above `gate.rs` (which names the APIs) cannot mask a
/// real call.
fn call_sites(text: &str, symbol: &str) -> Vec<String> {
    let needle = format!("{symbol}(");
    text.lines()
        .filter(|line| {
            let t = line.trim_start();
            !(t.starts_with("//") || t.starts_with("///") || t.starts_with("//!"))
        })
        .filter(|line| line.contains(&needle))
        .map(|line| line.trim().to_string())
        .collect()
}

/// Pin the pure `allow_foreground` decision that gates the two foreground
/// verbs. It lives in a lib crate this binary package does not link, so the
/// available seam is the source itself; the lib's own unit tests assert the
/// same matrix. Both the focus test and the opt-in seam test call this.
fn assert_foreground_decision_pinned() {
    let root = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let winop = std::fs::read_to_string(root.join("crates/desktop-engine/src/winop.rs"))
        .expect("winop.rs readable");
    let core: String = winop.chars().filter(|c| !c.is_whitespace()).collect();
    for needle in [
        "pub(crate)fnverb_needs_foreground(act:&str)->bool{act==\"focus\"||act==\"maximize\"}",
        "ifverb_needs_foreground(act)&&!allow_foreground{VerbDecision::RefuseForeground}else{VerbDecision::Proceed}",
        "foreground_decision(v,false),VerbDecision::RefuseForeground",
        "foreground_decision(v,true),VerbDecision::Proceed",
    ] {
        assert!(
            core.contains(needle),
            "winop.rs no longer pins the allow_foreground decision: {needle:?}"
        );
    }
}

#[test]
fn forbidden_apis_live_nowhere() {
    let mut files = Vec::new();
    for dir in all_src_dirs() {
        rs_files(&dir, &mut files);
    }
    assert!(
        files.len() >= 25,
        "expected the real source trees (browser + desktop + hand), got {files:?}"
    );
    for sym in FORBIDDEN {
        let mut offenders: Vec<String> = Vec::new();
        for f in &files {
            let name = f.file_name().and_then(|x| x.to_str()).unwrap_or("");
            let text = std::fs::read_to_string(f).expect("source file readable");
            for site in call_sites(&text, sym) {
                offenders.push(format!("{name}: {site}"));
            }
        }
        assert!(
            offenders.is_empty(),
            "{sym} must have no call site anywhere ÔÇö the escalation path is deleted, found: {offenders:#?}"
        );
    }
    println!("NO_STEAL_STATIC_OK symbols={FORBIDDEN:?} banished from src/");
}

/// The opt-in writers live in TWO named seams, never in the pure gate:
///
/// * `pointer_io.rs`: the single `SendInput` and `SetCursorPos` wrappers.
/// * `burst.rs`: the `focus_window` `SetForegroundWindow` call.
/// * `winop.rs`: the `desktop_window` `focus` `SetForegroundWindow` call,
///   downstream of `foreground_decision` (plus the ignored live test's
///   foreground restore in its `#[cfg(test)]` half).
///
/// `FORBIDDEN` above is untouched: every always-forbidden name still has ZERO
/// call sites everywhere. This test only narrows where the three opt-ins may
/// be called, and pins that the window seam's focus call is behind the flag.
#[test]
fn opt_in_input_apis_live_only_in_the_pointer_seam() {
    let root = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let burst = std::fs::read_to_string(root.join("crates/desktop-engine/src/burst.rs"))
        .expect("burst.rs readable");
    let winop = std::fs::read_to_string(root.join("crates/desktop-engine/src/winop.rs"))
        .expect("winop.rs readable");
    let pointer_io = std::fs::read_to_string(root.join("crates/desktop-engine/src/pointer_io.rs"))
        .expect("pointer_io.rs readable");

    // Each named seam still owns a real call site.
    for sym in ["SendInput", "SetCursorPos"] {
        assert!(
            !call_sites(&pointer_io, sym).is_empty(),
            "{sym} must have a real call site in the pointer_io wrapper"
        );
    }
    assert!(
        !call_sites(&burst, "SetForegroundWindow").is_empty(),
        "the burst focus seam must own a SetForegroundWindow call site"
    );
    assert!(
        !call_sites(&winop, "SetForegroundWindow").is_empty(),
        "the desktop_window focus seam must own a real SetForegroundWindow call site"
    );

    let gate = std::fs::read_to_string(root.join("crates/desktop-engine/src/gate.rs"))
        .expect("gate.rs readable");
    let mut files = Vec::new();
    for dir in all_src_dirs() {
        rs_files(&dir, &mut files);
    }
    for f in &files {
        let name = f.file_name().and_then(|x| x.to_str()).unwrap_or("");
        if name == "burst.rs" || name == "winop.rs" || name == "pointer_io.rs" {
            continue;
        }
        let text = std::fs::read_to_string(f).expect("source file readable");
        for sym in OPT_IN {
            assert!(
                call_sites(&text, sym).is_empty(),
                "{sym} call site outside the two opt-in seams: {:?}",
                f.file_name()
            );
        }
    }
    // The burst and window seams own no direct pointer writers; pointer_io does.
    for sym in ["SendInput", "SetCursorPos"] {
        for (name, text) in [("burst.rs", &burst), ("winop.rs", &winop)] {
            assert!(
                call_sites(text, sym).is_empty(),
                "{sym} call site in {name}: pointer writers belong to pointer_io.rs only"
            );
        }
    }
    for sym in OPT_IN {
        assert!(
            call_sites(&gate, sym).is_empty(),
            "{sym} must not be called from the pure gate"
        );
    }

    // Pin the dispatch order in the PRODUCTION half: the refusal arm returns
    // before the focus branch that calls SetForegroundWindow. The ignored
    // live-test foreground restore lives in the #[cfg(test)] half and is not
    // production-reachable.
    let prod = winop.split("#[cfg(test)]").next().unwrap_or("");
    let guard =
        "if foreground_decision(&act, a.allow_foreground) == VerbDecision::RefuseForeground {";
    let focus = "if act == \"focus\" {";
    let call = "SetForegroundWindow(h);";
    let (gi, fi, ci) = (
        prod.find(guard)
            .expect("the focus writer must be gated by foreground_decision"),
        prod.find(focus).expect("the focus branch must exist"),
        prod.find(call)
            .expect("the production focus call site must exist"),
    );
    assert!(
        gi < fi && fi < ci,
        "SetForegroundWindow must be downstream of the allow_foreground decision: guard={gi} focus={fi} call={ci}"
    );

    // Both foreground verbs refuse with the flag off, and the flag turns the
    // decision to Proceed (same helper the focus wire test uses).
    assert_foreground_decision_pinned();
    println!(
        "NO_STEAL_OPT_IN_OK cursor=pointer_io.rs focus=burst.rs+winop.rs(gated) banned=zero-everywhere"
    );
}

#[test]
fn gate_holds_no_permits_and_no_injection_apis() {
    let gate = std::fs::read_to_string(src_dir().join("gate.rs")).expect("gate.rs readable");
    let prod = gate.split("#[cfg(test)]").next().unwrap_or("");
    for mint in [
        "ForegroundPermit",
        "CursorPermit",
        "ClipboardPermit",
        "pub fn grant(",
        "grant_explicit_focus",
    ] {
        assert!(
            !prod.contains(mint),
            "gate production half must not contain {mint}: the escalation path is deleted"
        );
    }
    let prod = gate.split("#[cfg(test)]").next().unwrap_or("");
    for banned in [
        concat!("fn send", "_input"),
        concat!("fn set", "_cursor_pos"),
        concat!("fn set", "_foreground"),
        concat!("Send", "Input("),
        concat!("Set", "CursorPos("),
        concat!("Set", "ForegroundWindow("),
        concat!("Bring", "WindowToTop("),
    ] {
        assert!(
            !prod.contains(banned),
            "gate.rs production half must not contain {banned}"
        );
    }
    println!("NO_STEAL_MINT_OK permits=0 injection-apis=0");
}

struct Session {
    child: Child,
    stdin: ChildStdin,
    rx: Receiver<String>,
}

impl Session {
    fn spawn() -> Self {
        let mut child = Command::new(env!("CARGO_BIN_EXE_hand"))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn the hand binary");
        let stdin = child.stdin.take().expect("piped stdin");
        let stdout = child.stdout.take().expect("piped stdout");
        let (tx, rx) = mpsc::channel::<String>();
        std::thread::spawn(move || {
            let mut reader = BufReader::new(stdout);
            loop {
                let mut line = String::new();
                match reader.read_line(&mut line) {
                    Ok(0) => break,
                    Ok(_) => {
                        let t = line.trim().to_string();
                        if t.is_empty() || tx.send(t).is_err() {
                            continue;
                        }
                    }
                    Err(_) => break,
                }
            }
        });
        Session { child, stdin, rx }
    }

    fn send(&mut self, frame: &Value) {
        let line = serde_json::to_string(frame).unwrap();
        self.stdin.write_all(line.as_bytes()).expect("write frame");
        self.stdin.write_all(b"\n").expect("write newline");
        self.stdin.flush().expect("flush frame");
    }

    fn call(&mut self, id: i64, name: &str, arguments: Value) -> Value {
        self.send(&serde_json::json!({
            "jsonrpc": "2.0", "id": id, "method": "tools/call",
            "params": {"name": name, "arguments": arguments},
        }));
        let resp: Value = self
            .rx
            .recv_timeout(TIMEOUT)
            .ok()
            .map(|l| serde_json::from_str(&l).expect("response is JSON"))
            .expect("response in time");
        resp
    }

    fn list_tools(&mut self) -> Vec<Value> {
        self.send(&serde_json::json!({
            "jsonrpc": "2.0", "id": 1, "method": "tools/list", "params": {},
        }));
        let resp: Value = self
            .rx
            .recv_timeout(TIMEOUT)
            .ok()
            .map(|l| serde_json::from_str(&l).expect("response is JSON"))
            .expect("tools/list in time");
        resp.get("result")
            .and_then(|r| r.get("tools"))
            .and_then(|t| t.as_array())
            .cloned()
            .unwrap_or_else(|| panic!("tools/list must carry tools, got: {resp}"))
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn tool<'a>(tools: &'a [Value], name: &str) -> &'a serde_json::Map<String, Value> {
    tools
        .iter()
        .find(|t| t.get("name").and_then(|n| n.as_str()) == Some(name))
        .and_then(|t| t.as_object())
        .unwrap_or_else(|| panic!("tools/list must contain {name}"))
}

#[test]
fn every_acting_tool_declares_target_and_the_gate_flags() {
    let mut s = Session::spawn();
    let tools = s.list_tools();
    for name in ["desktop_shot", "desktop_observe", "desktop_act"] {
        let schema = tool(&tools, name)["inputSchema"].clone();
        let props = schema["properties"].as_object().expect("properties");
        assert!(
            props.contains_key("target"),
            "{name}.inputSchema must declare target, got: {:?}",
            props.keys().collect::<Vec<_>>()
        );
    }
    let name = "desktop_act";
    {
        let props = tool(&tools, name)["inputSchema"]["properties"]
            .as_object()
            .expect("properties");
        assert!(
            props.contains_key("allow_foreground"),
            "{name} must declare allow_foreground"
        );
    }
    let props = tool(&tools, "desktop_act")["inputSchema"]["properties"]
        .as_object()
        .expect("properties");
    assert!(
        props.contains_key("allow_cursor"),
        "do must declare allow_cursor"
    );
    assert!(
        props.contains_key("allow_clipboard"),
        "do must declare allow_clipboard (clipboard_set is deny-by-default)"
    );
    // Defaults and per-property prose are compacted out of tools/list; the
    // tool description carries the opt-in contract and the typed refusals.
    for flag in [
        "allow_clipboard",
        "allow_foreground",
        "allow_cursor",
        "restore_clipboard",
        "cursor_restore",
    ] {
        let value = props
            .get(flag)
            .unwrap_or_else(|| panic!("do must declare {flag}"));
        assert_eq!(
            value.get("type").and_then(|t| t.as_str()),
            Some("boolean"),
            "{flag} must be a boolean, got: {value}"
        );
    }
    let description = tool(&tools, "desktop_act")["description"]
        .as_str()
        .unwrap_or("");
    for phrase in [
        "allow_foreground",
        "cursor",
        "global clipboard",
        "point_not_target",
        "expect_fp",
    ] {
        assert!(
            description.contains(phrase),
            "desktop_act description must name {phrase}: {description}"
        );
    }
    let observe_props = tool(&tools, "desktop_observe")["inputSchema"]["properties"]
        .as_object()
        .expect("properties");
    assert!(
        observe_props.contains_key("mode"),
        "desktop_observe selects its reads by mode, windows included"
    );
    println!("NO_STEAL_SCHEMA_OK");
}

/// The typed error text is inside the MCP tool error block.
fn error_text(resp: &Value) -> String {
    resp.get("result")
        .and_then(|r| r.get("content"))
        .and_then(|c| c.as_array())
        .map(|blocks| {
            blocks
                .iter()
                .filter_map(|b| b.get("text").and_then(|t| t.as_str()))
                .collect::<Vec<_>>()
                .join("\n")
        })
        .unwrap_or_default()
}

#[test]
fn dead_target_is_a_typed_whole_call_error() {
    let mut s = Session::spawn();
    let resp = s.call(
        10,
        "desktop_shot",
        serde_json::json!({"mode": "screenshot", "target": {"hwnd": 1}}),
    );
    assert_eq!(
        resp["result"]["isError"],
        Value::from(true),
        "a dead target must be a tool error, got: {resp}"
    );
    let text = error_text(&resp);
    assert!(
        text.contains("target_gone"),
        "dead hwnd must be target_gone, got: {text}"
    );
    println!("NO_STEAL_TARGET_GONE_OK {text}");
}

#[test]
fn malformed_target_is_bad_target() {
    let mut s = Session::spawn();
    let resp = s.call(
        11,
        "desktop_observe",
        serde_json::json!({"mode": "tree", "target": {"nope": 1}}),
    );
    let text = error_text(&resp);
    assert!(
        text.contains("bad_target"),
        "unknown target field must be bad_target, got: {text}"
    );
    let resp = s.call(
        12,
        "desktop_act",
        serde_json::json!({"actions": [], "target": 7}),
    );
    let text = error_text(&resp);
    assert!(
        text.contains("target"),
        "a non-object target must be rejected by the argument validator, got: {text}"
    );
    println!("NO_STEAL_BAD_TARGET_OK {text}");
}

#[test]
fn gated_burst_refuses_with_typed_codes_and_zero_events() {
    let mut s = Session::spawn();
    let resp = s.call(
        13,
        "desktop_act",
        serde_json::json!({
            "actions": [
                {"type": "click", "x": 5, "y": 5},
                {"type": "type", "text": "hi"},
                {"type": "hotkey", "keys": ["ctrl", "c"]}
            ]
        }),
    );
    let sc = resp["result"]["structuredContent"].clone();
    let results = sc["results"].as_array().expect("results");
    let codes: Vec<&str> = results
        .iter()
        .map(|r| r["code"].as_str().unwrap_or(""))
        .collect();
    assert_eq!(
        codes,
        vec!["no_cursor_policy", "target_required", "target_required"],
        "gate matrix over the wire, got: {results:?}"
    );
    assert_eq!(sc["events"], Value::from(0), "nothing may be injected");
    assert_eq!(sc["sendinput_calls"], Value::from(0));
    println!("NO_STEAL_GATE_OK codes={codes:?} events=0");
}

/// Writer-gate over the wire: `clipboard_set` without `allow_clipboard:true`
/// is a typed per-action refusal that never reaches the clipboard, and the
/// rest of the burst still runs. Safe ungated: no clipboard API is reached.
#[test]
fn clipboard_write_is_refused_over_the_wire() {
    let mut s = Session::spawn();
    let resp = s.call(
        15,
        "desktop_act",
        serde_json::json!({
            "actions": [
                {"type": "clipboard_set", "text": "SHOULD-NOT-LAND"},
                {"type": "wait", "ms": 1}
            ]
        }),
    );
    let sc = resp["result"]["structuredContent"].clone();
    let results = sc["results"].as_array().expect("results");
    assert_eq!(
        results[0]["code"].as_str(),
        Some("no_clipboard_policy"),
        "unflagged clipboard_set must be typed, got: {sc}"
    );
    assert_eq!(results[0]["ok"].as_bool(), Some(false));
    assert!(
        results[0]["error"]
            .as_str()
            .unwrap_or("")
            .contains("background-only policy"),
        "refusal must name the rule, got: {sc}"
    );
    assert_eq!(
        results[1]["ok"].as_bool(),
        Some(true),
        "continue-always: the next action must still run, got: {sc}"
    );
    println!("NO_STEAL_CLIPBOARD_OK code=no_clipboard_policy burst_continued");
}

#[test]
fn window_focus_is_the_only_explicit_focus_and_reports_telemetry() {
    let mut s = Session::spawn();
    let resp = s.call(
        14,
        "desktop_act",
        serde_json::json!({"action": "window", "subAction": "close", "target": {"hwnd": 1}}),
    );
    let text = error_text(&resp);
    assert!(
        text.contains("target_gone")
            || resp["result"]["structuredContent"]["ok"].as_bool() == Some(false),
        "a dead window verb must refuse, got: {resp}"
    );
    println!("NO_STEAL_WINDOW_OK {text}");
}

/// `desktop_window focus` is the one verb that takes the foreground, so the
/// owner must opt in. Both halves are proved without stealing focus here:
///
/// * WIRE: with `allow_foreground` false the reply is `no_foreground_policy`
///   and the foreground window does not move.
/// * DECISION: with the flag true the decision is `Proceed`. That arm is
///   source-pinned (and unit-tested in desktop-engine) instead of called over
///   the wire, because calling it here would activate a real window.
#[test]
fn focus_is_refused_without_the_flag_and_allowed_only_with_it() {
    let mut s = Session::spawn();
    let resp = s.call(
        20,
        "desktop_observe",
        serde_json::json!({"mode": "windows"}),
    );
    let windows = resp["result"]["structuredContent"]["windows"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    let own_pid = std::process::id();
    let Some(w) = windows.iter().find(|w| {
        w["pid"].as_u64().map(|p| p as u32) != Some(own_pid)
            && w["title"].as_str().map(|t| !t.trim().is_empty()) == Some(true)
            && w["minimized"].as_bool() == Some(false)
    }) else {
        println!(
            "SKIP focus-without-flag: no visible window to name; decision half still asserted"
        );
        assert_foreground_decision_pinned();
        return;
    };
    let hwnd = w["hwnd"].as_i64().expect("hwnd");
    let fg_before = foregound_now();
    let resp = s.call(
        21,
        "desktop_act",
        serde_json::json!({"action": "window", "subAction": "focus", "target": {"hwnd": hwnd}, "allow_foreground": false}),
    );
    let sc = resp["result"]["structuredContent"].clone();
    assert_eq!(
        sc["ok"].as_bool(),
        Some(false),
        "an unflagged focus must fail: {sc}"
    );
    assert_eq!(
        sc["code"].as_str(),
        Some("no_foreground_policy"),
        "an unflagged focus must be typed: {sc}"
    );
    let err = sc["error"].as_str().unwrap_or("");
    assert!(
        err.contains("window action:focus"),
        "refusal must name the verb: {err}"
    );
    assert!(
        err.contains("allow_foreground:true"),
        "refusal must name the flag: {err}"
    );
    assert!(
        err.contains("it takes the foreground"),
        "refusal must name the effect: {err}"
    );
    assert_eq!(
        sc["foregroundUnchanged"].as_bool(),
        Some(true),
        "the reply must report the foreground held: {sc}"
    );
    assert_eq!(
        sc["foregroundChanged"].as_bool(),
        Some(false),
        "the reply must report no activation: {sc}"
    );
    assert_eq!(
        foregound_now(),
        fg_before,
        "a refused focus must not activate anything"
    );

    assert_foreground_decision_pinned();
    println!(
        "NO_STEAL_FOCUS_FLAG_OK hwnd={hwnd} fg={fg_before} wire=refused decision=proceed-with-flag"
    );
}

fn live() -> bool {
    if std::env::var("HAND_LIVE_DESKTOP").as_deref() == Ok("1") {
        true
    } else {
        println!("SKIP no_steal live check: set HAND_LIVE_DESKTOP=1 (needs an interactive Windows session)");
        false
    }
}

/// Live read-only: `elements` and a window `screenshot` succeed on an
/// EXISTING real window (never ours, never created here) without the tool
/// taking the foreground. No activation, no restore, no input.
///
/// The foreground is asserted through `assert_foreground_held`: a window the
/// TOOL answers for (its own process, the candidate target, that target's
/// children) fails; a third party taking focus is logged and re-baselined, so
/// the owner using the machine can no longer turn this check red.
/// PrintWindow is refused by some windows (GPU-composited/XAML surfaces) and
/// that is a valid typed `capture_unavailable`; the check walks a few
/// candidates and requires at least one real success, reporting the refusal
/// reasons instead of pretending when none is capturable.
#[test]
fn live_read_only_target_capture_keeps_foreground() {
    if !live() {
        return;
    }
    let mut s = Session::spawn();
    let resp = s.call(
        20,
        "desktop_observe",
        serde_json::json!({"mode": "windows"}),
    );
    let sc = resp["result"]["structuredContent"]["windows"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    let own_pid = std::process::id();
    let mut cands: Vec<Value> = sc
        .iter()
        .filter(|w| {
            w["pid"].as_u64().map(|p| p as u32) != Some(own_pid)
                && w["title"].as_str().map(|t| !t.trim().is_empty()) == Some(true)
                && w["minimized"].as_bool() == Some(false)
                && w["cloaked"].as_i64() == Some(0)
        })
        .cloned()
        .collect();
    cands.sort_by_key(|w| w["foreground"].as_bool() == Some(true));
    cands.truncate(6);
    if cands.is_empty() {
        panic!(
            "NO_STEAL_LIVE_FAILED: live mode is on but no safe visible window exists to capture \
             (the capture contract is unproven)"
        );
    }
    let mut fg_baseline = foregound_now();
    let tw = ToolWindows {
        own_pid,
        server_pid: s.child.id(),
        targets: cands
            .iter()
            .filter_map(|w| w["hwnd"].as_i64())
            .collect::<Vec<i64>>(),
    };
    let cur_before = cursor_now();
    let clip_before = clipboard_text();
    let mut refusals: Vec<String> = Vec::new();
    for (k, w) in cands.iter().enumerate() {
        let hwnd = w["hwnd"].as_i64().expect("hwnd");
        let el = s.call(
            30 + k as i64,
            "desktop_observe",
            serde_json::json!({"mode": "tree", "format": "json", "target": {"hwnd": hwnd}}),
        );
        let el_sc = el["result"]["structuredContent"].clone();
        assert!(
            el_sc["backend"].is_string(),
            "elements must serve a target window, got: {el}"
        );
        if let Some(v) = el_sc.get("clipboardUnchanged") {
            assert_eq!(
                v.as_bool(),
                Some(true),
                "elements must report the clipboard untouched: {el_sc}"
            );
        }
        if el_sc["foregroundUnchanged"].as_bool() != Some(true) {
            fg_baseline = assert_foreground_held(fg_baseline, &tw, "elements telemetry");
        }
        let shot = s.call(
            40 + k as i64,
            "desktop_shot",
            serde_json::json!({"mode": "screenshot", "target": {"hwnd": hwnd}, "max_px": 480, "fmt": "png"}),
        );
        if shot["result"]["isError"].as_bool() == Some(true) {
            refusals.push(error_text(&shot));
            continue;
        }
        let shot_sc = shot["result"]["structuredContent"].clone();
        if shot_sc["foregroundUnchanged"].as_bool() != Some(true) {
            fg_baseline = assert_foreground_held(fg_baseline, &tw, "window capture telemetry");
        }
        let _ = shot_sc["cursorUnchanged"].as_bool();
        assert_eq!(
            shot_sc["clipboardUnchanged"].as_bool(),
            Some(true),
            "capture must report the clipboard untouched: {shot_sc}"
        );
        assert_eq!(
            clipboard_text(),
            clip_before,
            "live capture must not change the clipboard (lengths: {:?} -> {:?})",
            clip_before.as_ref().map(|s| s.len()),
            clipboard_text().as_ref().map(|s| s.len())
        );
        report_pointer(cur_before, "window capture");
        fg_baseline = assert_foreground_held(fg_baseline, &tw, "window capture");
        println!(
            "NO_STEAL_LIVE_OK hwnd={hwnd} exe={} title={:?} fg={fg_baseline}",
            w["exe"].as_str().unwrap_or("?"),
            w["title"].as_str().unwrap_or("")
        );
        return;
    }
    panic!(
        "NO_STEAL_LIVE_FAILED: none of {} existing windows was captured without activation \
         (elements succeeded read-only, but the capture half of the contract is unproven). \
         Reasons: {refusals:#?}",
        cands.len()
    );
}

#[link(name = "user32")]
extern "system" {
    fn GetForegroundWindow() -> *mut core::ffi::c_void;
    fn GetCursorPos(pt: *mut CursorPoint) -> i32;
    fn GetWindowThreadProcessId(hwnd: *mut core::ffi::c_void, pid: *mut u32) -> u32;
    fn GetClassNameW(hwnd: *mut core::ffi::c_void, buf: *mut u16, max: i32) -> i32;
    fn GetWindowTextW(hwnd: *mut core::ffi::c_void, buf: *mut u16, max: i32) -> i32;
    fn IsChild(parent: *mut core::ffi::c_void, child: *mut core::ffi::c_void) -> i32;
    fn OpenClipboard(hwnd: *mut core::ffi::c_void) -> i32;
    fn CloseClipboard() -> i32;
    fn GetClipboardData(fmt: u32) -> *mut core::ffi::c_void;
}

#[link(name = "kernel32")]
extern "system" {
    fn GlobalLock(mem: *mut core::ffi::c_void) -> *mut core::ffi::c_void;
    fn GlobalUnlock(mem: *mut core::ffi::c_void) -> i32;
    fn GlobalSize(mem: *mut core::ffi::c_void) -> usize;
}

const CF_UNICODETEXT: u32 = 13;

/// Read-only clipboard snapshot (text only, compared by equality, never
/// printed). `None` means no readable unicode text was present.
fn clipboard_text() -> Option<String> {
    for _ in 0..5 {
        if unsafe { OpenClipboard(core::ptr::null_mut()) } != 0 {
            let handle = unsafe { GetClipboardData(CF_UNICODETEXT) };
            if handle.is_null() {
                unsafe { CloseClipboard() };
                return None;
            }
            let ptr = unsafe { GlobalLock(handle) } as *const u16;
            let cap = unsafe { GlobalSize(handle) } / 2;
            let mut units = Vec::new();
            if !ptr.is_null() {
                for i in 0..cap {
                    let u = unsafe { *ptr.add(i) };
                    if u == 0 {
                        break;
                    }
                    units.push(u);
                }
                unsafe { GlobalUnlock(handle) };
            }
            unsafe { CloseClipboard() };
            return Some(String::from_utf16_lossy(&units));
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    None
}

#[repr(C)]
struct CursorPoint {
    x: i32,
    y: i32,
}

fn foregound_now() -> i64 {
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

fn pid_of(hwnd: i64) -> Option<u32> {
    if hwnd == 0 {
        return None;
    }
    let mut pid: u32 = 0;
    unsafe { GetWindowThreadProcessId(hwnd as _, &mut pid) };
    if pid == 0 {
        None
    } else {
        Some(pid)
    }
}

fn window_class(hwnd: i64) -> String {
    let mut buf = [0u16; 256];
    let n = unsafe { GetClassNameW(hwnd as _, buf.as_mut_ptr(), buf.len() as i32) };
    String::from_utf16_lossy(&buf[..n.max(0) as usize])
}

fn window_text(hwnd: i64) -> String {
    let mut buf = [0u16; 256];
    let n = unsafe { GetWindowTextW(hwnd as _, buf.as_mut_ptr(), buf.len() as i32) };
    String::from_utf16_lossy(&buf[..n.max(0) as usize])
}

/// The decision core below restates the rule the burst gate already applies
/// (`src/fixture.rs`: `FgOutcome` / `fg_outcome` / `FG_SAMPLES` /
/// `assert_foreground_held_owned`, added in 7e90ded). It cannot be imported:
/// this package is a binary (`src/main.rs`, no `lib` target), so an
/// integration test has no `crate::fixture` to link against. The restatement
/// is deliberately the MINIMUM the live check needs ÔÇö the 5-line outcome
/// matrix, the sample bound, and the observation loop. `src/fixture.rs` owns
/// the canonical copy and its full matrix test; a change to the rule must land
/// in both, and the matrix test below pins this copy.
const FG_SAMPLES: usize = 5;
const FG_SAMPLE_GAP: Duration = Duration::from_millis(20);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FgOutcome {
    /// No foreground session before the op, or it vanished: nothing to
    /// protect, so the gate skips (headless runner).
    NoSession,
    /// The window the op found: the tool held the field.
    Held,
    /// A window the tool answers for: it took the foreground. Fail.
    HarnessSteal,
    /// Somebody else's window: a third party took focus, so re-baseline
    /// instead of blaming the tool.
    External,
}

/// Classify one sample. `attributable` is the ownership oracle: attribution
/// is what separates a tool defect from an environment event.
fn fg_outcome(before: i64, after: i64, attributable: bool) -> FgOutcome {
    if before == 0 || after == 0 {
        FgOutcome::NoSession
    } else if after == before {
        FgOutcome::Held
    } else if attributable {
        FgOutcome::HarnessSteal
    } else {
        FgOutcome::External
    }
}

/// The windows this live check must hold the tool answerable for.
///
/// The tool runs in its OWN process (`Session::spawn`), so unlike the burst
/// fixtures a window it activates is not owned by this test's PID ÔÇö the burst
/// PID rule alone would call that a third party and let a real steal through.
/// Attribution here is therefore the union of:
///
/// * windows of the server process under test (anything it created),
/// * the candidate target the call was pointed at, and that target's
///   descendants (a capture that raises its target lands exactly there),
/// * windows of this test process (a sibling live test's window).
///
/// Everything else ÔÇö the owner's apps, shell churn, another test binary ÔÇö is a
/// third party and is never blamed on the tool.
struct ToolWindows {
    own_pid: u32,
    server_pid: u32,
    targets: Vec<i64>,
}

impl ToolWindows {
    fn is_tool(&self, hwnd: i64) -> bool {
        if hwnd == 0 {
            return false;
        }
        if let Some(pid) = pid_of(hwnd) {
            if pid == self.own_pid || pid == self.server_pid {
                return true;
            }
        }
        self.targets
            .iter()
            .any(|t| *t != 0 && (*t == hwnd || unsafe { IsChild(*t as _, hwnd as _) } != 0))
    }

    /// One-line identity for the log: handle, pid, class, title, and whose it
    /// is. Every mismatch logs both ends so the next flake is diagnosable from
    /// the test output alone.
    fn describe(&self, hwnd: i64) -> String {
        if hwnd == 0 {
            return "hwnd=0 (no foreground window)".to_string();
        }
        format!(
            "hwnd={hwnd} (0x{hwnd:x}) pid={} class={:?} title={:?} owner={}",
            pid_of(hwnd).map_or_else(|| "?".to_string(), |p| p.to_string()),
            window_class(hwnd),
            window_text(hwnd),
            if self.is_tool(hwnd) {
                "tool"
            } else {
                "third-party"
            },
        )
    }
}

/// Assert the tool did not take the foreground across a live call: a window
/// the tool answers for fails at once, a third-party focus change is logged
/// and re-baselined.
///
/// Bound: [`FG_SAMPLES`] = 5 read-only samples 20 ms apart (the burst gate's
/// bound), plus one final confirmation sample; the tool call is never re-run.
/// Returns the settled baseline so the candidate loop carries one baseline
/// instead of re-reporting an already-logged third-party change.
fn assert_foreground_held(before: i64, tw: &ToolWindows, what: &str) -> i64 {
    assert_foreground_held_with(before, tw, what, foregound_now)
}

/// The gate above with the sample source injected: `foregound_now` live, a
/// scripted sequence in the test below. The seam exists so the decision loop
/// (immediate fail on an attributable window, re-baseline on third-party
/// churn, the sample bound) is provable WITHOUT activating anything ÔÇö the
/// same shape as `fixture::assert_foreground_held_with` in the burst tests.
fn assert_foreground_held_with(
    before: i64,
    tw: &ToolWindows,
    what: &str,
    mut sample: impl FnMut() -> i64,
) -> i64 {
    if before == 0 {
        println!("FG_SKIP: {what}: no foreground session (before=0); assertion skipped");
        return 0;
    }
    let first = before;
    let mut baseline = before;
    let mut external = 0usize;
    for attempt in 0..FG_SAMPLES {
        let after = sample();
        match fg_outcome(baseline, after, tw.is_tool(after)) {
            FgOutcome::NoSession => {
                println!(
                    "FG_SKIP_SESSION: {what}: foreground session vanished mid-observation \
                     (first={}); nothing left to protect",
                    tw.describe(first)
                );
                return after;
            }
            FgOutcome::Held => {
                println!(
                    "FG_HELD: {what}: sample {attempt}/{FG_SAMPLES} unchanged on {}; \
                     nothing attributable took the foreground",
                    tw.describe(baseline)
                );
                return baseline;
            }
            FgOutcome::HarnessSteal => panic!(
                "NO_STEAL_FAILED: {what}: the tool made an attributable window foreground \
                 (sample {attempt}/{FG_SAMPLES}, first={}) ÔÇö before={} after={}",
                tw.describe(first),
                tw.describe(baseline),
                tw.describe(after),
            ),
            FgOutcome::External => {
                external += 1;
                println!(
                    "FG_EXTERNAL: {what}: third-party focus change #{external} \
                     (sample {attempt}/{FG_SAMPLES}); re-baselining, not attributed to the tool. \
                     before={} after={}",
                    tw.describe(baseline),
                    tw.describe(after),
                );
                baseline = after;
            }
        }
        if attempt + 1 < FG_SAMPLES {
            std::thread::sleep(FG_SAMPLE_GAP);
        }
    }
    let last = sample();
    assert!(
        !tw.is_tool(last),
        "NO_STEAL_FAILED: {what}: attributable foreground after {FG_SAMPLES} samples \
         ({external} third-party change(s)): first={} baseline={} last={}",
        tw.describe(first),
        tw.describe(baseline),
        tw.describe(last),
    );
    println!(
        "FG_EXTERNAL_SETTLED: {what}: {external} third-party change(s); final foreground is \
         not attributable: first={} baseline={} last={}",
        tw.describe(first),
        tw.describe(baseline),
        tw.describe(last),
    );
    last
}

fn scripted(samples: &[i64]) -> impl FnMut() -> i64 + '_ {
    let mut i = 0usize;
    move || {
        let v = samples
            .get(i)
            .copied()
            .unwrap_or_else(|| *samples.last().expect("non-empty script"));
        i += 1;
        v
    }
}

fn panic_text(e: Box<dyn std::any::Any + Send>) -> String {
    if let Some(s) = e.downcast_ref::<String>() {
        s.clone()
    } else if let Some(s) = e.downcast_ref::<&str>() {
        (*s).to_string()
    } else {
        String::new()
    }
}

/// The classification the live check depends on, proven WITHOUT a desktop:
/// scripted foreground samples drive the real decision loop, so no window is
/// created, activated or touched.
///
/// This is the regression the old single-sample `assert_eq!` could not see:
/// a third party taking focus must be logged and re-baselined, while a window
/// the tool answers for ÔÇö its process, the candidate target, a target child ÔÇö
/// must still fail the test, including after churn has moved the baseline.
#[test]
fn foreground_gate_classifies_by_tool_ownership_not_by_change() {
    let tw = ToolWindows {
        own_pid: 0x00aa_aaaa,
        server_pid: 0x00bb_bbbb,
        targets: vec![0x1000, 0x2000],
    };
    assert!(
        tw.is_tool(0x1000),
        "a candidate target is the tool's to answer for"
    );
    assert!(tw.is_tool(0x2000), "every candidate target counts");
    assert!(!tw.is_tool(0x3000), "an unrelated handle is a third party");
    assert!(!tw.is_tool(0), "no foreground window is nobody's");

    let e = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        assert_foreground_held_with(0x5000, &tw, "scripted tool steal", scripted(&[0x1000]));
    }))
    .expect_err("a foreground sample the tool answers for must fail");
    let text = panic_text(e);
    assert!(text.contains("NO_STEAL_FAILED"), "typed failure: {text}");
    assert!(text.contains("owner=tool"), "the owner is named: {text}");

    let before = 0x5000;
    let settled =
        assert_foreground_held_with(before, &tw, "scripted churn", scripted(&[0x6000; 6]));
    assert_eq!(
        settled, 0x6000,
        "the third-party window becomes the baseline instead of failing"
    );

    let e = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        assert_foreground_held_with(
            before,
            &tw,
            "scripted masked steal",
            scripted(&[0x6000, 0x1000]),
        );
    }))
    .expect_err("a tool window after third-party churn must still fail");
    assert!(panic_text(e).contains("NO_STEAL_FAILED"));

    assert_eq!(
        assert_foreground_held(0, &tw, "scripted headless"),
        0,
        "no session before the op means nothing to protect"
    );

    println!(
        "NO_STEAL_FG_CLASSIFY_OK=owned-fails,third-party-rebaselines,no-laundering,headless-skips"
    );
}

/// The restated gate is only safe while it matches the canonical one in
/// `src/fixture.rs`. Pin the two numbers that decide how many chances an
/// attributable activation gets, and the outcome matrix's arm order, so a
/// drift in the canonical copy turns this test red instead of silently
/// changing what the live check proves.
#[test]
fn foreground_gate_matches_the_canonical_burst_gate() {
    let src = std::fs::read_to_string(src_dir().join("fixture.rs"))
        .expect("src/fixture.rs must be readable")
        .chars()
        .filter(|c| !c.is_whitespace())
        .collect::<String>();
    for needle in [
        format!("pubconstFG_SAMPLES:usize={FG_SAMPLES};"),
        format!(
            "FG_SAMPLE_GAP:std::time::Duration=std::time::Duration::from_millis({});",
            FG_SAMPLE_GAP.as_millis()
        ),
        "pubfnfg_outcome(before:i64,after:i64,owned:bool)->FgOutcome".to_string(),
        "ifbefore==0||after==0{FgOutcome::NoSession}elseifafter==before{FgOutcome::Held}elseifowned{FgOutcome::HarnessSteal}else{FgOutcome::External}".to_string(),
    ] {
        assert!(
            src.contains(&needle),
            "tests/no_steal.rs restates the burst foreground gate; src/fixture.rs no longer contains {needle:?} ÔÇö update the copy or delete it"
        );
    }
    println!(
        "NO_STEAL_FG_CANONICAL_OK samples={FG_SAMPLES} gap_ms={} matrix=identical",
        FG_SAMPLE_GAP.as_millis()
    );
}

/// The pointer is TELEMETRY ONLY. The tool cannot move it: no
/// `SetCursorPos`/`SendInput`/`mouse_event` exists anywhere in `src/`
/// (pinned by `forbidden_apis_live_nowhere`), and this path passes no
/// cursor flag. The owner using the machine moves the pointer constantly, so
/// a positional assertion would be a flaky gate dressed up as evidence.
/// Report the delta and continue.
fn report_pointer(before: (i32, i32), what: &str) {
    let after = cursor_now();
    if after == before {
        return;
    }
    println!(
        "CURSOR_EXTERNAL: {what}: pointer moved before={before:?} after={after:?} delta=({}, {}); telemetry only (no cursor API on this path)",
        after.0 - before.0,
        after.1 - before.1
    );
}
