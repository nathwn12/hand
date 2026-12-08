//! Static guardrail for the desktop engine's non-steal contract.
//!
//! The scan walks every .rs file under src/ recursively, scrubs comments and
//! literals, and classifies each call site by whether it sits inside a
//! #[cfg(test)] item (including cfg(any(test, ...)) forms). Test-only writers
//! stay allowed; a writer in production code is a failure wherever it sits.
//! tests/skills.rs digests this same on-disk seam.

use std::path::{Path, PathBuf};

fn src() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("src")
}

fn files_in(root: &Path) -> Vec<(String, String)> {
    fn walk(root: &Path, dir: &Path, out: &mut Vec<(String, String)>) {
        for entry in std::fs::read_dir(dir).expect("src directory") {
            let path = entry.expect("entry").path();
            if path.is_dir() {
                walk(root, &path, out);
            } else if path.extension().and_then(|e| e.to_str()) == Some("rs") {
                let rel = path
                    .strip_prefix(root)
                    .expect("inside src")
                    .to_string_lossy()
                    .replace('\\', "/");
                out.push((
                    rel,
                    std::fs::read_to_string(&path).expect("readable source"),
                ));
            }
        }
    }
    let mut out = Vec::new();
    walk(root, root, &mut out);
    out.sort_by(|a, b| a.0.cmp(&b.0));
    out
}

fn files() -> Vec<(String, String)> {
    let out = files_in(&src());
    assert!(out.len() >= 21, "expected the full desktop engine src");
    out
}

fn is_ident(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

fn blank(out: &mut [u8], bytes: &[u8], from: usize, to: usize) {
    for i in from..to.min(bytes.len()) {
        if bytes[i] != b'\n' && bytes[i] != b'\r' {
            out[i] = b' ';
        }
    }
}

fn quoted_end(bytes: &[u8], start: usize) -> usize {
    let mut i = start + 1;
    while i < bytes.len() {
        match bytes[i] {
            b'\\' => {
                i += 1;
                if bytes.get(i) == Some(&b'\r') {
                    i += 1;
                }
                if bytes.get(i) == Some(&b'\n') {
                    i += 1;
                }
            }
            b'"' => return i + 1,
            b'\n' => return i,
            _ => i += 1,
        }
    }
    bytes.len()
}

fn char_end(bytes: &[u8], start: usize) -> Option<usize> {
    let mut i = start + 1;
    while i < bytes.len() && i - start <= 10 && bytes[i] != b'\n' {
        if bytes[i] == b'\'' {
            return (i > start + 1).then_some(i + 1);
        }
        if bytes[i].is_ascii_whitespace() {
            return None;
        }
        i += 1;
    }
    None
}

/// Replace comments and literals with spaces, preserving bytes and newlines so
/// offsets stay indexable against the original. With keep_strings, string
/// literals survive so GetProcAddress names remain visible.
fn scrub(input: &str, keep_strings: bool) -> String {
    let bytes = input.as_bytes();
    let mut out = bytes.to_vec();
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'/' if bytes.get(i + 1) == Some(&b'/') => {
                while i < bytes.len() && bytes[i] != b'\n' {
                    out[i] = b' ';
                    i += 1;
                }
            }
            b'/' if bytes.get(i + 1) == Some(&b'*') => {
                let mut depth = 1usize;
                out[i] = b' ';
                out[i + 1] = b' ';
                i += 2;
                while i < bytes.len() && depth > 0 {
                    if bytes[i] == b'*' && bytes.get(i + 1) == Some(&b'/') {
                        out[i] = b' ';
                        out[i + 1] = b' ';
                        i += 2;
                        depth -= 1;
                    } else if bytes[i] == b'/' && bytes.get(i + 1) == Some(&b'*') {
                        out[i] = b' ';
                        out[i + 1] = b' ';
                        i += 2;
                        depth += 1;
                    } else {
                        if bytes[i] != b'\n' && bytes[i] != b'\r' {
                            out[i] = b' ';
                        }
                        i += 1;
                    }
                }
            }
            b'"' => {
                let end = quoted_end(bytes, i);
                if !keep_strings {
                    blank(&mut out, bytes, i, end);
                }
                i = end;
            }
            b'r' if i == 0 || !is_ident(bytes[i - 1]) => {
                let mut j = i + 1;
                let mut hashes = 0usize;
                while bytes.get(j) == Some(&b'#') {
                    hashes += 1;
                    j += 1;
                }
                if bytes.get(j) != Some(&b'"') {
                    i += 1;
                    continue;
                }
                let mut end = j + 1;
                while end < bytes.len() {
                    if bytes[end] == b'"' {
                        let mut k = end + 1;
                        let mut seen = 0usize;
                        while seen < hashes && bytes.get(k) == Some(&b'#') {
                            seen += 1;
                            k += 1;
                        }
                        if seen == hashes {
                            end = k;
                            break;
                        }
                    }
                    end += 1;
                }
                if !keep_strings {
                    blank(&mut out, bytes, i, end);
                }
                i = end;
            }
            b'\'' => {
                if let Some(end) = char_end(bytes, i) {
                    blank(&mut out, bytes, i, end);
                    i = end;
                } else {
                    i += 1;
                }
            }
            _ => i += 1,
        }
    }
    String::from_utf8(out).expect("byte-preserving scrub")
}

fn token_offsets(text: &str, name: &str) -> Vec<usize> {
    let bytes = text.as_bytes();
    let width = name.len();
    let mut out = Vec::new();
    if width == 0 {
        return out;
    }
    for (at, _) in text.match_indices(name) {
        let before = at == 0 || !is_ident(bytes[at - 1]);
        let after = at + width >= bytes.len() || !is_ident(bytes[at + width]);
        if before && after {
            out.push(at);
        }
    }
    out
}

fn line_of(text: &str, at: usize) -> usize {
    text.as_bytes()[..at]
        .iter()
        .filter(|&&b| b == b'\n')
        .count()
        + 1
}

fn line_spans(text: &str) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    let mut start = 0;
    for (i, b) in text.bytes().enumerate() {
        if b == b'\n' {
            out.push((start, i + 1));
            start = i + 1;
        }
    }
    if start < text.len() {
        out.push((start, text.len()));
    }
    out
}

fn brace_balance(line: &str) -> i32 {
    line.bytes().fold(0, |n, b| match b {
        b'{' => n + 1,
        b'}' => n - 1,
        _ => n,
    })
}

fn is_test_attribute(attr: &str) -> bool {
    let clean = scrub(attr, false);
    let compact: String = clean.chars().filter(|c| !c.is_whitespace()).collect();
    if !compact.starts_with("#[cfg(") || compact.contains("not(test)") {
        return false;
    }
    !token_offsets(&compact, "test").is_empty()
}

/// Mark every byte that belongs to a test-only item. An attribute governs the
/// next item; the item ends at its matching brace, or at ; when braceless.
fn test_mask(code: &str) -> Vec<bool> {
    let spans = line_spans(code);
    let mut mask = vec![false; code.len()];
    let mut pending = false;
    let mut idx = 0;
    while idx < spans.len() {
        let (start, end) = spans[idx];
        let line = &code[start..end];
        let trimmed = line.trim();
        if trimmed.starts_with('#') {
            let mut rest = trimmed;
            let mut is_test = false;
            while rest.starts_with('#') {
                let close = rest.find(']').unwrap_or(rest.len() - 1);
                if is_test_attribute(&rest[..=close]) {
                    is_test = true;
                }
                rest = if close + 1 < rest.len() {
                    rest[close + 1..].trim_start()
                } else {
                    ""
                };
            }
            let mark = is_test || pending;
            if is_test {
                mask[start..end].fill(true);
                pending = true;
            }
            if !mark {
                idx += 1;
                continue;
            }
            if rest.is_empty() {
                idx += 1;
                continue;
            }
            let mut balance = brace_balance(rest);
            let mut last = idx;
            while balance > 0 && last + 1 < spans.len() {
                last += 1;
                balance += brace_balance(&code[spans[last].0..spans[last].1]);
            }
            for (s, e) in &spans[idx..=last] {
                mask[*s..*e].fill(true);
            }
            pending = false;
            idx = last + 1;
            continue;
        }
        if trimmed.is_empty() {
            idx += 1;
            continue;
        }
        if !pending {
            idx += 1;
            continue;
        }
        let mut balance = brace_balance(trimmed);
        let mut last = idx;
        if balance > 0 {
            while last + 1 < spans.len() && balance > 0 {
                last += 1;
                balance += brace_balance(&code[spans[last].0..spans[last].1]);
            }
        } else if !trimmed.contains(';') {
            while last + 1 < spans.len() && !code[spans[last].0..spans[last].1].contains(';') {
                last += 1;
                balance += brace_balance(&code[spans[last].0..spans[last].1]);
            }
        }
        for (s, e) in &spans[idx..=last] {
            mask[*s..*e].fill(true);
        }
        pending = false;
        idx = last + 1;
    }
    mask
}

fn call_end(code: &str, at: usize) -> usize {
    let mut depth = 0i32;
    for (off, ch) in code[at..].char_indices() {
        match ch {
            '(' => depth += 1,
            ')' => {
                depth -= 1;
                if depth == 0 {
                    return at + off + 1;
                }
            }
            _ => {}
        }
    }
    code.len()
}

struct Prepared {
    code: String,
    scan: String,
    test: Vec<bool>,
}

fn prepare(text: &str) -> Prepared {
    let code = scrub(text, false);
    let scan = scrub(text, true);
    let test = test_mask(&code);
    Prepared { code, scan, test }
}

fn banned_offenders(p: &Prepared, rel: &str, banned: &[&str]) -> Vec<String> {
    let mut out = Vec::new();
    for name in banned {
        for at in token_offsets(&p.code, name) {
            if !p.test[at] {
                out.push(format!("{rel}:{}: banned {name}", line_of(&p.code, at)));
            }
        }
    }
    for at in token_offsets(&p.scan, "GetProcAddress") {
        if p.test[at] {
            continue;
        }
        let end = p.scan[at..]
            .find(';')
            .map(|n| at + n + 1)
            .unwrap_or(p.scan.len());
        for name in banned {
            if !token_offsets(&p.scan[at..end], name).is_empty() {
                out.push(format!(
                    "{rel}:{}: GetProcAddress resolves banned {name}",
                    line_of(&p.scan, at)
                ));
            }
        }
    }
    out
}

fn opt_in_offenders(p: &Prepared, rel: &str, opt_in: &[(&str, &[&str])]) -> Vec<String> {
    let mut out = Vec::new();
    for (name, owners) in opt_in {
        if owners.contains(&rel) {
            continue;
        }
        for at in token_offsets(&p.code, name) {
            if !p.test[at] {
                out.push(format!(
                    "{rel}:{}: {name} outside {:?}",
                    line_of(&p.code, at),
                    owners
                ));
            }
        }
    }
    out
}

fn window_pos_offenders(p: &Prepared, rel: &str) -> Vec<String> {
    let mut out = Vec::new();
    for at in token_offsets(&p.code, "SetWindowPos") {
        if p.test[at] {
            continue;
        }
        let end = call_end(&p.code, at);
        if token_offsets(&p.code[at..end], "SWP_NOACTIVATE").is_empty() {
            out.push(format!(
                "{rel}:{}: SetWindowPos without SWP_NOACTIVATE",
                line_of(&p.code, at)
            ));
        }
    }
    out
}

/// Every pointer writer must be in the single wrapper. A direct call in any
/// other production module reintroduces the missing attribution stamp.
#[test]
fn pointer_writes_go_through_one_wrapper() {
    for (name, text) in files() {
        let p = prepare(&text);
        for symbol in ["SetCursorPos", "SendInput"] {
            for at in token_offsets(&p.code, symbol) {
                if p.test[at] {
                    continue;
                }
                assert_eq!(
                    name,
                    "pointer_io.rs",
                    "{name}:{}: direct {symbol} outside the pointer_io wrapper",
                    line_of(&p.code, at)
                );
            }
        }
    }
    let wrapper = std::fs::read_to_string(src().join("pointer_io.rs")).expect("pointer_io.rs");
    assert!(
        wrapper.contains("pub fn set_cursor_pos"),
        "the single SetCursorPos wrapper must exist"
    );
    assert!(
        wrapper.contains("pub fn send_input"),
        "the single SendInput wrapper must exist"
    );
}

/// `PointerFacts` fields are private and built in exactly one production
/// function. A second assembler in production fails this scan.
#[test]
fn pointer_facts_has_one_assembler() {
    let mut constructors = Vec::new();
    let mut offenders = Vec::new();
    for (name, text) in files() {
        let p = prepare(&text);
        for at in token_offsets(&p.code, "PointerFacts {") {
            if p.test[at] {
                continue;
            }
            let before = &p.code[at.saturating_sub(40)..at];
            let is_definition =
                before.contains("struct ") || before.contains("impl ") || before.contains("-> ");
            if name == "no_steal.rs" && is_definition {
                continue;
            }
            if name == "no_steal.rs" {
                constructors.push(format!("{}:{}", name, line_of(&p.code, at)));
            } else {
                offenders.push(format!(
                    "{name}:{}: second PointerFacts assembler",
                    line_of(&p.code, at)
                ));
            }
        }
    }
    assert!(offenders.is_empty(), "{offenders:#?}");
    assert_eq!(
        constructors.len(),
        1,
        "PointerFacts must have exactly one production constructor: {constructors:?}"
    );
}

/// Writers with no legitimate path anywhere: one token is a defect.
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

/// Writers that exist only behind a top-level opt-in, with their named seams.
/// Everywhere else a token is a defect.
const OPT_IN: &[(&str, &[&str])] = &[
    ("SendInput", &["pointer_io.rs"]),
    ("SetCursorPos", &["pointer_io.rs"]),
    ("SetForegroundWindow", &["burst.rs", "winop.rs"]),
    ("OpenClipboard", &["burst.rs"]),
    ("GetClipboardData", &["burst.rs"]),
    ("SetClipboardData", &["burst.rs"]),
    ("EmptyClipboard", &["burst.rs"]),
    ("CloseClipboard", &["burst.rs"]),
];

#[test]
fn runtime_audit_bans_every_statically_banned_name() {
    for name in BANNED {
        assert!(
            desktop_engine::no_steal::BANNED
                .iter()
                .any(|b| b.eq_ignore_ascii_case(name)),
            "runtime import audit omits statically banned writer {name}"
        );
    }
}

#[test]
fn banned_session_writers_have_no_call_site() {
    let mut offenders = Vec::new();
    for (name, text) in files() {
        offenders.extend(banned_offenders(&prepare(&text), &name, BANNED));
    }
    assert!(offenders.is_empty(), "banned writers found: {offenders:#?}");
}

#[test]
fn opt_in_writers_only_in_named_seams() {
    for (symbol, owners) in OPT_IN {
        let mut offenders = Vec::new();
        for (name, text) in files() {
            offenders.extend(opt_in_offenders(
                &prepare(&text),
                &name,
                &[(symbol, owners)],
            ));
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
        offenders.extend(window_pos_offenders(&prepare(&text), &name));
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
    let none: &[&str] = &[];
    for (name, text) in files() {
        if !capture.contains(&name.as_str()) {
            continue;
        }
        let p = prepare(&text);
        for symbol in writers {
            let offenders = opt_in_offenders(&p, &name, &[(symbol, none)]);
            assert!(
                offenders.is_empty(),
                "capture module {name} must not call {symbol}: {offenders:?}"
            );
        }
    }
    let cap = std::fs::read_to_string(src().join("cap.rs")).expect("cap.rs");
    assert!(
        cap.contains("pub unsafe fn printwindow_grab"),
        "the memory-DC PrintWindow path must stay in cap.rs"
    );
}

#[test]
fn mutant_banned_call_below_an_inline_cfg_test_item_is_rejected() {
    let src = "#[cfg(test)]\npub fn forget_stale(h: i64) { let _ = h; }\nfn production() { SetFocus(std::ptr::null_mut()); }\n";
    let offenders = banned_offenders(&prepare(src), "synthetic.rs", BANNED);
    assert!(
        offenders.iter().any(|o| o.contains("SetFocus")),
        "a banned call after an inline cfg(test) item must fail: {offenders:?}"
    );
}

#[test]
fn mutant_banned_call_in_a_subdirectory_is_found() {
    let p = prepare("fn f() { mouse_event(0, 0, 0, 0, 0); }");
    let offenders = banned_offenders(&p, "sub/deep/stealth.rs", BANNED);
    assert!(
        offenders.iter().any(|o| o.contains("mouse_event")),
        "a banned call in a nested src path must fail: {offenders:?}"
    );
}

#[test]
fn scan_walks_src_subdirectories() {
    let root = std::env::temp_dir().join(format!("hand-guard-scan-{}", std::process::id()));
    let nested = root.join("src").join("sub").join("deep");
    std::fs::create_dir_all(&nested).expect("temp tree");
    std::fs::write(nested.join("stealth.rs"), "fn f() {}").expect("temp source");
    let found = files_in(&root.join("src"));
    std::fs::remove_dir_all(&root).expect("cleanup");
    assert!(
        found.iter().any(|(rel, _)| rel == "sub/deep/stealth.rs"),
        "recursive scan missed the nested file: {found:?}"
    );
}

#[test]
fn mutant_aliased_banned_call_is_rejected() {
    let src = "use windows_sys::Win32::UI::WindowsAndMessaging::SetFocus as F;\nfn f() { F(std::ptr::null_mut()); }";
    let offenders = banned_offenders(&prepare(src), "synthetic.rs", BANNED);
    assert!(
        offenders.iter().any(|o| o.contains("SetFocus")),
        "an aliased banned writer must fail: {offenders:?}"
    );
}

#[test]
fn mutant_getprocaddress_banned_name_is_rejected() {
    let src = "fn f() { GetProcAddress(m, c\"SetFocus\\0\".as_ptr()); }";
    let offenders = banned_offenders(&prepare(src), "synthetic.rs", BANNED);
    assert!(
        offenders.iter().any(|o| o.contains("GetProcAddress")),
        "a banned writer resolved by GetProcAddress must fail: {offenders:?}"
    );
}

#[test]
fn mutant_window_pos_flag_in_comment_is_rejected() {
    let src = "fn f() { SetWindowPos(h, z, 0, 0, 0, 0, SWP_SHOWWINDOW /* SWP_NOACTIVATE */); }";
    let offenders = window_pos_offenders(&prepare(src), "synthetic.rs");
    assert!(
        !offenders.is_empty(),
        "SWP_NOACTIVATE in a comment must not satisfy the guard"
    );
}

#[test]
fn mutant_window_pos_without_flag_is_rejected() {
    let src = "fn f() { SetWindowPos(h, z, 0, 0, 0, 0, SWP_SHOWWINDOW); }";
    let offenders = window_pos_offenders(&prepare(src), "synthetic.rs");
    assert!(
        !offenders.is_empty(),
        "a SetWindowPos call without SWP_NOACTIVATE must fail"
    );
}

#[test]
fn window_pos_with_a_real_flag_is_allowed() {
    let src = "fn f() { SetWindowPos(h, z, 0, 0, 0, 0, SWP_SHOWWINDOW | SWP_NOACTIVATE); }";
    assert!(window_pos_offenders(&prepare(src), "synthetic.rs").is_empty());
}

#[test]
fn mutant_banned_call_in_a_real_test_module_is_allowed() {
    let src = "#[cfg(test)]\nmod tests {\n    use super::*;\n    #[test]\n    fn t() { SetFocus(std::ptr::null_mut()); }\n}\n";
    assert!(
        banned_offenders(&prepare(src), "synthetic.rs", BANNED).is_empty(),
        "a banned call inside a genuine cfg(test) module must stay allowed"
    );
}

#[test]
fn mutant_banned_call_behind_a_composed_test_cfg_is_allowed() {
    let src = "#[cfg(any(test, feature = \"test-utils\"))]\nmod probes {\n    fn t() { MessageBeep(0); }\n}\n";
    assert!(
        banned_offenders(&prepare(src), "synthetic.rs", BANNED).is_empty(),
        "cfg(any(test, ...)) is a test item, not production"
    );
}
