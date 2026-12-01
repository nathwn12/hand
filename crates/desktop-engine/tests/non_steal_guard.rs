//! Static guardrail for the desktop engine's non-steal contract.
//!
//! The scan reads this crate's own source, the same on-disk seam
//! tests/skills.rs uses for its digest check. A call site is NAME(: prose in
//! comments and doc strings is not a call. The production half is everything
//! before the first cfg(test), so test-only fixtures cannot mask a writer.

use std::path::PathBuf;

fn src() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("src")
}

fn call_sites(text: &str, name: &str) -> Vec<String> {
    let needle = format!("{name}(");
    text.lines()
        .filter(|line| {
            let t = line.trim_start();
            !(t.starts_with("//") || t.starts_with("///") || t.starts_with("//!"))
        })
        .filter(|line| line.contains(&needle))
        .map(|line| line.trim().to_string())
        .collect()
}

fn production(text: &str) -> &str {
    text.split("#[cfg(test)]").next().unwrap_or(text)
}

fn files() -> Vec<(String, String)> {
    let mut out = Vec::new();
    for entry in std::fs::read_dir(src()).expect("src directory") {
        let path = entry.expect("entry").path();
        if path.extension().and_then(|e| e.to_str()) != Some("rs") {
            continue;
        }
        let name = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap()
            .to_string();
        out.push((
            name,
            std::fs::read_to_string(&path).expect("readable source"),
        ));
    }
    assert!(out.len() >= 15, "expected the full desktop engine src");
    out
}

/// Writers with no legitimate path anywhere: one call site is a defect.
const BANNED: &[&str] = &[
    "mouse_event",
    "keybd_event",
    "SetPhysicalCursorPos",
    "BringWindowToTop",
    "SetActiveWindow",
    "SwitchToThisWindow",
    "AttachThreadInput",
    "SetFocus",
    "FlashWindow",
    "FlashWindowEx",
    "MessageBeep",
    "MessageBoxA",
    "MessageBoxW",
    "SetCapture",
    "ReleaseCapture",
];

/// Writers that exist only behind a top-level opt-in, with their one or two
/// named seams. Everywhere else a call site is a defect.
const OPT_IN: &[(&str, &[&str])] = &[
    ("SendInput", &["burst.rs"]),
    ("SetCursorPos", &["burst.rs"]),
    ("SetForegroundWindow", &["burst.rs", "winop.rs"]),
    ("OpenClipboard", &["burst.rs"]),
    ("GetClipboardData", &["burst.rs"]),
    ("SetClipboardData", &["burst.rs"]),
    ("EmptyClipboard", &["burst.rs"]),
    ("CloseClipboard", &["burst.rs"]),
];

#[test]
fn banned_session_writers_have_no_call_site() {
    let mut offenders = Vec::new();
    for (name, text) in files() {
        for symbol in BANNED {
            for line in call_sites(production(&text), symbol) {
                offenders.push(format!("{name}: {line}"));
            }
        }
    }
    assert!(offenders.is_empty(), "banned writers found: {offenders:#?}");
}

#[test]
fn opt_in_writers_only_in_named_seams() {
    for (symbol, owners) in OPT_IN {
        let mut offenders = Vec::new();
        for (name, text) in files() {
            if owners.contains(&name.as_str()) {
                continue;
            }
            for line in call_sites(production(&text), symbol) {
                offenders.push(format!("{name}: {line}"));
            }
        }
        assert!(
            offenders.is_empty(),
            "{symbol} is allowed only in {owners:?}: {offenders:#?}"
        );
    }
}

#[test]
fn every_production_window_position_call_is_no_activate() {
    let mut offenders = Vec::new();
    for (name, text) in files() {
        let prod = production(&text);
        for (idx, _) in prod.match_indices("SetWindowPos(") {
            let end = prod[idx..].find(';').map(|n| idx + n).unwrap_or(prod.len());
            let chunk = &prod[idx..end];
            if !chunk.contains("SWP_NOACTIVATE") {
                offenders.push(format!("{name}: {}", chunk.lines().next().unwrap_or("")));
            }
        }
    }
    assert!(
        offenders.is_empty(),
        "SetWindowPos without SWP_NOACTIVATE: {offenders:#?}"
    );
}

#[test]
fn capture_modules_call_no_input_or_clipboard_writer() {
    let capture = [
        "cap.rs",
        "shot.rs",
        "dxgi.rs",
        "screen.rs",
        "hidden.rs",
        "record.rs",
    ];
    let writers = [
        "SendInput",
        "SetCursorPos",
        "SetForegroundWindow",
        "OpenClipboard",
        "SetClipboardData",
    ];
    for (name, text) in files() {
        if !capture.contains(&name.as_str()) {
            continue;
        }
        for symbol in writers {
            assert!(
                call_sites(production(&text), symbol).is_empty(),
                "capture module {name} must not call {symbol}"
            );
        }
    }
    let cap = std::fs::read_to_string(src().join("cap.rs")).expect("cap.rs");
    assert!(
        cap.contains("pub unsafe fn printwindow_grab"),
        "the memory-DC PrintWindow path must stay in cap.rs"
    );
}
