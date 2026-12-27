//! Read-only half: discover and inspect a real Windows window
//! through the desktop engine, without taking the foreground or moving the
//! physical pointer.
//!
//! The acting half (background UIA pattern / posted-message actuation with a
//! proven state change) is not part of this slice; it is reported as missing
//! rather than claimed.

mod common;

use common::{is_error, structured, text_of, Session};
use desktop_engine::private_desk::{OwnerChange, OwnerDeskGuard, PrivateDesk, WindowKind};
use serde_json::json;

#[link(name = "user32")]
extern "system" {
    fn GetForegroundWindow() -> *mut core::ffi::c_void;
    fn GetCursorPos(pt: *mut CursorPoint) -> i32;
    fn GetWindowThreadProcessId(hwnd: *mut core::ffi::c_void, pid: *mut u32) -> u32;
    fn IsChild(parent: *mut core::ffi::c_void, child: *mut core::ffi::c_void) -> i32;
    fn WindowFromPoint(pt: CursorPoint) -> *mut core::ffi::c_void;
}

#[repr(C)]
struct CursorPoint {
    x: i32,
    y: i32,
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

fn pid_of(hwnd: i64) -> Option<u32> {
    if hwnd == 0 {
        return None;
    }
    let mut pid = 0u32;
    unsafe { GetWindowThreadProcessId(hwnd as _, &mut pid) };
    (pid != 0).then_some(pid)
}

fn is_child(parent: i64, child: i64) -> bool {
    parent != 0 && child != 0 && unsafe { IsChild(parent as _, child as _) } != 0
}

fn report_owner_guard(label: &str, change: &OwnerChange) {
    println!(
        "OWNER_GUARD_{label} before_fg={} after_fg={} before_cursor=({},{}) after_cursor=({},{}) unchanged={} no_steal={}",
        change.before.foreground,
        change.after.foreground,
        change.before.cursor_x,
        change.before.cursor_y,
        change.after.cursor_x,
        change.after.cursor_y,
        change.unchanged(),
        change.no_steal()
    );
    assert!(change.no_steal(), "{label}: {change:?}");
}

/// These proofs are about an interactive user's real desktop: a bare session
/// (a hosted CI runner) has no foreground holder, so the test's own window
/// spawns legitimately move the foreground and the no-steal assertions stop
/// meaning what they mean on a working desktop (measured: the occlusion
/// proof failed on a runner because spawning moved the foreground). Run them
/// only when HAND_LIVE_DESKTOP=1 names a real interactive session; a skip
/// always prints its reason.
fn live_desktop() -> bool {
    let on = std::env::var("HAND_LIVE_DESKTOP").as_deref() == Ok("1");
    if !on {
        println!("SKIP live desktop proof: set HAND_LIVE_DESKTOP=1 (needs an interactive Windows session)");
    }
    on
}

#[test]
fn desktop_enumerates_and_inspects_a_background_window_without_stealing() {
    if !live_desktop() {
        return;
    }
    let guard = OwnerDeskGuard::start();
    let mut s = Session::spawn();
    let own_pid = std::process::id();

    let fg_before = foreground_now();
    let cursor_before = cursor_now();

    let listed = s.call("desktop_observe", json!({"mode": "windows"}));
    assert!(
        !is_error(&listed),
        "list_windows failed: {}",
        text_of(&listed)
    );
    let sc = structured(&listed);
    let windows = sc["windows"].as_array().expect("windows array");
    assert!(
        !windows.is_empty(),
        "a Windows session has at least one window: {sc}"
    );
    for w in windows {
        assert!(w["hwnd"].as_i64().is_some(), "every row has hwnd: {w}");
        assert!(w["rect"].is_array(), "every row has a screen rect: {w}");
        assert!(
            w["client_rect"].is_array(),
            "every row has a client rect: {w}"
        );
        assert!(w["dpi"].as_i64().is_some(), "every row has dpi: {w}");
    }

    let candidate = windows
        .iter()
        .filter(|w| {
            w["pid"].as_u64().map(|p| p as u32) != Some(own_pid)
                && w["title"].as_str().is_some_and(|t| !t.trim().is_empty())
                && w["minimized"].as_bool() != Some(true)
                && w["cloaked"].as_i64() == Some(0)
        })
        .filter(|w| w["hwnd"].as_i64().is_some())
        .min_by_key(|w| w["foreground"].as_bool() == Some(true))
        .unwrap_or_else(|| {
            panic!("no visible titled background window to inspect; windows: {windows:?}")
        });
    let hwnd = candidate["hwnd"].as_i64().expect("hwnd");
    let target_pid = candidate["pid"].as_u64().map(|p| p as u32);

    let elements = s.call(
        "desktop_observe",
        json!({"mode": "tree", "format": "json", "target": {"hwnd": hwnd}}),
    );
    assert!(
        !is_error(&elements),
        "elements on a live window failed: {}",
        text_of(&elements)
    );
    let el = structured(&elements);
    assert!(
        el["backend"].is_string(),
        "elements names its backend: {el}"
    );
    assert_eq!(
        el["rect_space"].as_str(),
        Some("screen"),
        "element and window rectangles are screen pixels: {el}"
    );
    let els = el["elements"].as_array().expect("elements array");
    assert!(
        el["uia_available"].is_boolean(),
        "UIA availability is stated, never inferred: {el}"
    );
    if el["uia_available"].as_bool() == Some(true) {
        assert!(
            !els.is_empty() || el["empty"].as_bool() == Some(true),
            "semantic absence must be explicit: {el}"
        );
        if let Some(first) = els.first() {
            assert!(
                first["role"].is_string() || first["control_type"].is_string(),
                "{first}"
            );
            assert!(
                first["rect"].is_array(),
                "element geometry is present: {first}"
            );
        }
    } else {
        assert!(
            el["uia_error"].is_string() || el["uia_error"].is_object(),
            "an unavailable UIA tree names its error: {el}"
        );
    }
    eprintln!(
        "HAND_DESKTOP_INSPECT_OK hwnd={hwnd} title={:?} backend={} uia={} elements={}",
        candidate["title"].as_str().unwrap_or(""),
        el["backend"].as_str().unwrap_or("?"),
        el["uia_available"].as_bool().unwrap_or(false),
        els.len()
    );

    let missing = s.call(
        "desktop_observe",
        json!({"mode": "tree", "format": "json", "target": {"titleContains": "__hand_no_such_window_7f3a__"}}),
    );
    assert!(
        is_error(&missing),
        "a missing target must fail, not return an empty tree: {missing}"
    );
    let missing_text = text_of(&missing);
    assert!(
        missing_text.contains("target_gone") || missing_text.contains("bad_target"),
        "the refusal is machine-readable: {missing_text}"
    );

    let fg_after = foreground_now();
    if fg_after != fg_before {
        let attributed = Some(fg_after) == Some(hwnd)
            || pid_of(fg_after) == Some(own_pid)
            || target_pid.is_some() && pid_of(fg_after) == target_pid
            || is_child(hwnd, fg_after);
        assert!(
            !attributed,
            "hand must not activate its target or itself: before={fg_before} after={fg_after}"
        );
        eprintln!(
            "HAND_FG_THIRD_PARTY before={fg_before} after={fg_after} (not attributed to hand)"
        );
    }
    let cursor_after = cursor_now();
    if cursor_after != cursor_before {
        eprintln!(
            "HAND_CURSOR_TELEMETRY before={cursor_before:?} after={cursor_after:?} \
             (read-only calls; no cursor API on this path)"
        );
    }

    let cursor = s.call("desktop_observe", json!({"mode": "cursor"}));
    assert!(!is_error(&cursor), "cursor failed: {}", text_of(&cursor));
    let c = structured(&cursor);
    assert!(
        c["x"].as_i64().is_some() && c["y"].as_i64().is_some(),
        "{c}"
    );
    assert!(c["screens"].is_array(), "monitor rects are reported: {c}");
    let change = guard.end();
    report_owner_guard("ENUM", &change);
}

fn screenshot(hwnd: i64) -> serde_json::Value {
    desktop_engine::call_tool(
        json!(1),
        "1",
        json!({
            "name": "screenshot",
            "arguments": {
                "target": {"hwnd": hwnd},
                "fmt": "png",
                "max_px": null
            }
        }),
    )
    .expect("screenshot answered")
}

fn result(frame: &serde_json::Value) -> &serde_json::Value {
    &frame["result"]
}

fn image_data(frame: &serde_json::Value) -> String {
    frame["result"]["content"][0]["data"]
        .as_str()
        .expect("image data block")
        .to_string()
}

/// Runtime red line: the capture result names the method that produced the
/// pixels. On the pre-fix binary `captureMethod` is absent.
#[test]
fn screenshot_reports_capture_method() {
    if !live_desktop() {
        return;
    }
    let guard = OwnerDeskGuard::start();
    let desk = PrivateDesk::start().expect("private desk");
    let fixture = desk.fixture(WindowKind::Paint).expect("paint fixture");
    desk.enter().expect("enter private desktop");
    let frame = screenshot(fixture.hwnd);
    assert_eq!(
        result(&frame)["isError"],
        json!(false),
        "fixture capture failed: {}",
        text_of(&frame)
    );
    let sc = &result(&frame)["structuredContent"];
    assert_eq!(
        sc["captureMethod"].as_str(),
        Some("printwindow"),
        "a window capture must name PrintWindow as its method: {sc}"
    );
    desk.leave().expect("leave private desktop");
    let proof = desk.close();
    assert!(proof.proven, "{proof:?}");
    let change = guard.end();
    report_owner_guard("CAPTURE_METHOD", &change);
}

/// D5 live proof. The controlled fixture app is covered by an opaque window
/// of ours; PrintWindow still returns the fixture's OWN pixels (the baseline
/// and occluded images are byte-identical), and the no-steal evidence reports
/// foregroundUnchanged. A BitBlt/DXGI screen crop would return the cover.
#[test]
fn occluded_live_window_captures_with_foreground_unchanged() {
    if !live_desktop() {
        return;
    }
    let guard = OwnerDeskGuard::start();
    let fg_before = foreground_now();
    let desk = PrivateDesk::start().expect("private desk");
    let lower = desk.fixture(WindowKind::Paint).expect("lower fixture");
    assert_ne!(lower.hwnd, 0, "lower fixture created");
    desk.enter().expect("enter private desktop");
    desk.move_to(lower.hwnd, 200, 200, 420, 320)
        .expect("place lower fixture");
    let hwnd = lower.hwnd;
    let baseline = screenshot(hwnd);
    assert_eq!(
        result(&baseline)["isError"],
        json!(false),
        "baseline capture: {}",
        text_of(&baseline)
    );
    let baseline_img = image_data(&baseline);

    let upper = desk.fixture(WindowKind::Paint).expect("upper fixture");
    assert_ne!(upper.hwnd, 0, "cover window created");
    desk.move_to(upper.hwnd, 195, 195, 440, 340)
        .expect("place opaque cover");
    let at_centre = unsafe { WindowFromPoint(CursorPoint { x: 400, y: 360 }) };
    assert_ne!(
        at_centre, hwnd as *mut core::ffi::c_void,
        "the cover must really be on top of the fixture at the sample point"
    );

    let occluded = screenshot(hwnd);
    assert_eq!(
        result(&occluded)["isError"],
        json!(false),
        "occluded capture: {}",
        text_of(&occluded)
    );
    let sc = &result(&occluded)["structuredContent"];
    assert_eq!(
        sc["captureMethod"].as_str(),
        Some("printwindow"),
        "an occluded window must still be captured through PrintWindow: {sc}"
    );
    assert_eq!(
        sc["foregroundUnchanged"].as_bool(),
        Some(true),
        "capture must not change the foreground: {sc}"
    );
    assert_eq!(
        image_data(&occluded),
        baseline_img,
        "the occluded capture must return the fixture's own pixels, byte for byte"
    );
    assert_eq!(
        sc["capture"]["occluded"].as_bool(),
        Some(true),
        "the visibility-region signal must report the fixture as covered: {sc}"
    );

    desk.leave().expect("leave private desktop");
    assert_eq!(
        foreground_now(),
        fg_before,
        "the test itself must not move the foreground"
    );
    let proof = desk.close();
    assert!(proof.proven, "{proof:?}");
    let change = guard.end();
    report_owner_guard("OCCLUDED", &change);
}
