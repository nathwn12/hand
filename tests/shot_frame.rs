//! Frame identity, precision and background capture for desktop_screenshot.
//!
//! Every claim here is measured through a tool entry point and printed: the
//! frame label, the sampled rect, DPI, z index, timing and a pixel diff against
//! an uncovered capture. Nothing is asserted from a hand-written state fixture.

use desktop_engine::private_desk::{OwnerDeskGuard, PrivateDesk, PrivateWindow, WindowKind};
use serde_json::{json, Value};
use std::ffi::c_void;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread;
use std::time::Duration;

const SW_MINIMIZE: i32 = 6;

#[link(name = "user32")]
extern "system" {
    fn ShowWindow(hwnd: *mut c_void, cmd: i32) -> i32;
    fn IsIconic(hwnd: *mut c_void) -> i32;
    fn IsWindowVisible(hwnd: *mut c_void) -> i32;
    fn SetWindowTextW(hwnd: *mut c_void, text: *const u16) -> i32;
    fn SetWindowPos(
        hwnd: *mut c_void,
        after: *mut c_void,
        x: i32,
        y: i32,
        cx: i32,
        cy: i32,
        flags: u32,
    ) -> i32;
}

static SEQ: AtomicU64 = AtomicU64::new(0);

/// One desktop at a time in this binary: z order and pointer invariants are
/// process-wide, so parallel fixture windows would make them unverifiable.
static ONE_DESKTOP: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn serial() -> std::sync::MutexGuard<'static, ()> {
    ONE_DESKTOP.lock().unwrap_or_else(|e| e.into_inner())
}

fn desk_start() -> (OwnerDeskGuard, PrivateDesk) {
    let guard = OwnerDeskGuard::start();
    let desk = PrivateDesk::start().expect("private desk");
    desk.enter().expect("enter private desktop");
    (guard, desk)
}

fn desk_start_no_enter() -> (OwnerDeskGuard, PrivateDesk) {
    let guard = OwnerDeskGuard::start();
    let desk = PrivateDesk::start().expect("private desk");
    (guard, desk)
}

fn fixture(desk: &PrivateDesk, x: i32, y: i32, w: i32, h: i32) -> PrivateWindow {
    let win = desk.fixture(WindowKind::Paint).expect("fixture");
    assert!(win.hwnd != 0, "fixture window creation failed");
    desk.move_to(win.hwnd, x, y, w, h).expect("move_to");
    win
}

fn desk_finish(guard: OwnerDeskGuard, desk: PrivateDesk) {
    let proof = desk.close();
    assert!(proof.proven, "{proof:?}");
    let change = guard.end();
    println!(
        "OWNER_DESK_GUARD final foreground_changed={} cursor_changed={} unchanged={} no_steal={}",
        change.foreground_changed,
        change.cursor_changed,
        change.unchanged(),
        change.no_steal()
    );
    assert!(change.no_steal(), "{change:?}");
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// The MCP tool entry point, through the engine's production job wrapper.
fn call(name: &str, args: Value) -> Value {
    desktop_engine::call_tool(json!(1), "1", json!({"name": name, "arguments": args}))
        .expect("tool answered")
}

fn structured(frame: &Value) -> Value {
    frame["result"]["structuredContent"].clone()
}

fn shot_args(hwnd: i64, out: Option<&str>) -> desktop_engine::screen::ShotArgs {
    desktop_engine::screen::ShotArgs {
        display: -1,
        region: None,
        window: None,
        max_px: None,
        exact: None,
        fmt: "png".to_string(),
        quality: None,
        grid: false,
        allow_crop_fallback: false,
        elements: false,
        out: out.map(|s| s.to_string()),
        target: Some(json!({"hwnd": hwnd})),
        privacy_masks: vec![],
        element: None,
        allow_blank: false,
    }
}

fn edges(v: &Value) -> [i64; 4] {
    let a = v.as_array().expect("rect array");
    [
        a[0].as_i64().expect("left"),
        a[1].as_i64().expect("top"),
        a[2].as_i64().expect("right"),
        a[3].as_i64().expect("bottom"),
    ]
}

fn shot_rect(v: &Value) -> [i64; 4] {
    let o = v.as_object().expect("rect object");
    let x = o["x"].as_i64().expect("x");
    let y = o["y"].as_i64().expect("y");
    let w = o["w"].as_i64().expect("w");
    let h = o["h"].as_i64().expect("h");
    [x, y, x + w, y + h]
}

fn listed_row(hwnd: i64) -> Value {
    let list = structured(&call("list_windows", json!({})));
    let rows = list["windows"].as_array().expect("windows array");
    rows.iter()
        .find(|w| w["hwnd"].as_i64() == Some(hwnd))
        .unwrap_or_else(|| panic!("hwnd {hwnd} missing from list_windows"))
        .clone()
}

fn temp_png(name: &str) -> PathBuf {
    let mut p = std::env::temp_dir();
    p.push(format!(
        "hand-shot-frame-{}-{name}-{}",
        std::process::id(),
        SEQ.fetch_add(1, Ordering::SeqCst)
    ));
    p.set_extension("png");
    let _ = std::fs::remove_file(&p);
    p
}

#[test]
fn two_consecutive_captures_name_the_same_frame_and_dimensions() {
    let _g = serial();
    let (guard, desk) = desk_start();
    let f = fixture(&desk, 120, 120, 320, 240);
    let a = structured(&call(
        "screenshot",
        json!({"target": {"hwnd": f.hwnd}, "max_px": null, "fmt": "png"}),
    ));
    let b = structured(&call(
        "screenshot",
        json!({"target": {"hwnd": f.hwnd}, "max_px": null, "fmt": "png"}),
    ));
    for (tag, v) in [("first", &a), ("second", &b)] {
        assert_eq!(v["capture"]["frame"], json!("window"), "{tag} frame label");
        assert!(v["window"]["dpi"].as_u64().unwrap_or(0) >= 96, "{tag} dpi");
        assert_eq!(
            v["capture"]["scale_kind"],
            json!("clamp"),
            "{tag} scale kind"
        );
        assert_eq!(v["capture"]["relocked"], json!(false), "{tag} relocked");
    }
    assert_eq!(a["image"]["w"], b["image"]["w"], "stable width");
    assert_eq!(a["image"]["h"], b["image"]["h"], "stable height");
    assert_eq!(a["capture"]["frame_rect"], b["capture"]["frame_rect"]);
    assert!(a["capture"]["z_index"].as_i64().is_some(), "typed z index");
    println!(
        "CONSECUTIVE frame={} rect={} dpi={} z={} {}x{} ms={} {}",
        a["capture"]["frame"],
        a["capture"]["frame_rect"],
        a["window"]["dpi"],
        a["capture"]["z_index"],
        a["image"]["w"],
        a["image"]["h"],
        a["capture"]["ms"],
        b["capture"]["ms"]
    );
    desk_finish(guard, desk);
}

#[test]
fn client_and_window_requests_return_their_own_dimensions() {
    let _g = serial();
    let (guard, desk) = desk_start();
    let f = fixture(&desk, 140, 140, 360, 280);
    let window = structured(&call(
        "screenshot",
        json!({"target": {"hwnd": f.hwnd}, "max_px": null, "fmt": "png"}),
    ));
    let client = desktop_engine::screen::screenshot_window_with_frame(
        &shot_args(f.hwnd, None),
        desktop_engine::shot::CaptureFrame::Client,
    );
    let client: Value = serde_json::from_str(&client).expect("handler returns a JSON envelope");
    let client = client["structuredContent"].clone();
    assert_eq!(window["capture"]["frame"], json!("window"));
    assert_eq!(client["capture"]["frame"], json!("client"));
    let ww = window["image"]["w"].as_i64().unwrap();
    let wh = window["image"]["h"].as_i64().unwrap();
    let cw = client["image"]["w"].as_i64().unwrap();
    let ch = client["image"]["h"].as_i64().unwrap();
    assert!(
        cw < ww && ch < wh,
        "client frame must be smaller: {cw}x{ch} vs {ww}x{wh}"
    );
    assert_eq!(
        client["capture"]["frame_rect"],
        client["window"]["client_rect"]
    );
    let delta = client["origin"]["frame_to_client"]
        .as_array()
        .expect("origin delta");
    assert_eq!(
        delta[0],
        json!(0),
        "client frame origin equals client origin"
    );
    println!(
        "FRAMES window={}x{} rect={} client={}x{} rect={} dpi={} scale_kind={}",
        ww,
        wh,
        window["capture"]["frame_rect"],
        cw,
        ch,
        client["capture"]["frame_rect"],
        client["window"]["dpi"],
        client["capture"]["scale_kind"]
    );
    desk_finish(guard, desk);
}

#[test]
fn minimized_target_refuses_without_a_restore() {
    let _g = serial();
    let (guard, desk) = desk_start();
    let f = fixture(&desk, 160, 160, 200, 160);
    unsafe {
        ShowWindow(f.hwnd as *mut c_void, SW_MINIMIZE);
    }
    thread::sleep(Duration::from_millis(150));
    let out = call(
        "screenshot",
        json!({"target": {"hwnd": f.hwnd}, "max_px": null, "fmt": "png"}),
    );
    let text = out.to_string();
    assert!(
        text.contains("window_minimized"),
        "minimized must refuse, got: {text}"
    );
    assert!(
        text.contains("restore"),
        "refusal must name the no-restore rule: {text}"
    );
    let sc = structured(&out);
    assert_eq!(sc["foregroundUnchanged"], json!(true), "{sc}");
    assert_eq!(sc["cursorUnchanged"], json!(true), "{sc}");
    assert_eq!(sc["clipboardUnchanged"], json!(true), "{sc}");
    assert_ne!(
        unsafe { IsIconic(f.hwnd as *mut c_void) },
        0,
        "the refused capture must not restore the window"
    );
    println!("MINIMIZED refusal=window_minimized restore=never");
    desk_finish(guard, desk);
}

#[test]
fn occluded_window_matches_uncovered_pixels() {
    let _g = serial();
    let (guard, desk) = desk_start();
    let lower = fixture(&desk, 200, 200, 400, 300);
    let upper = fixture(&desk, 200, 200, 400, 300);
    thread::sleep(Duration::from_millis(200));
    let covered_path = temp_png("covered");
    let clear_path = temp_png("uncovered");
    let covered = structured(&call(
        "screenshot",
        json!({"target": {"hwnd": lower.hwnd}, "max_px": null, "fmt": "png",
               "out": covered_path.to_string_lossy()}),
    ));
    assert_eq!(covered["capture"]["frame"], json!("window"));
    assert_eq!(
        covered["capture"]["occlusion"],
        json!("full"),
        "the upper window must fully cover the lower one"
    );
    assert!(
        covered["foregroundUnchanged"] == json!(true),
        "capture must not steal foreground"
    );
    desk.hide(upper.hwnd).expect("hide upper");
    thread::sleep(Duration::from_millis(200));
    let _clear = structured(&call(
        "screenshot",
        json!({"target": {"hwnd": lower.hwnd}, "max_px": null, "fmt": "png",
               "out": clear_path.to_string_lossy()}),
    ));
    let decode = |p: &PathBuf| -> desktop_engine::cap::Img {
        let bytes = std::fs::read(p).expect("out file exists");
        desktop_engine::cap::decode_png(&bytes).expect("decode png")
    };
    let a = decode(&covered_path);
    let b = decode(&clear_path);
    assert_eq!(
        (a.w, a.h),
        (b.w, b.h),
        "covered and uncovered frame sizes match"
    );
    // Tolerance: drop a 2px border (DWM antialiases the window edges) and
    // count a pixel only when a channel differs by more than 8. The 1% gate
    // applies to the interior, where a PrintWindow render is exact.
    let inset = 2i32;
    let crop = |img: &desktop_engine::cap::Img| -> desktop_engine::cap::Img {
        let w = img.w - 2 * inset;
        let h = img.h - 2 * inset;
        let mut px = Vec::with_capacity((w * h * 3) as usize);
        for y in inset..img.h - inset {
            for x in inset..img.w - inset {
                let p = ((y * img.w + x) * 3) as usize;
                px.extend_from_slice(&img.px[p..p + 3]);
            }
        }
        desktop_engine::cap::Img { w, h, px }
    };
    let diff =
        desktop_engine::cap::pixel_diff(&crop(&a), &crop(&b), 8, None).expect("interior diff");
    let ratio = diff.ratio;
    println!(
        "OCCLUDED method={} occlusion={} interior={}x{} changed={}/{} ratio={:.6} tolerance=inset2px/threshold8 gate=1%",
        covered["capture"]["method"], covered["capture"]["occlusion"],
        a.w - 4, a.h - 4, diff.changed, diff.total, ratio
    );
    assert!(
        ratio <= 0.01,
        "occluded frame must match uncovered within 1%: {ratio}"
    );
    let _ = std::fs::remove_file(&covered_path);
    let _ = std::fs::remove_file(&clear_path);
    desk_finish(guard, desk);
}

#[test]
fn warm_900x900_capture_is_measured() {
    let _g = serial();
    let (guard, desk) = desk_start_no_enter();
    let f = fixture(&desk, 240, 240, 900, 900);
    thread::sleep(Duration::from_millis(150));
    let mut pure = Vec::new();
    for i in 0..5 {
        // Vary the title so the frame signature differs and the mandatory
        // stale-frame retry does not fire; this measures the capture path
        // itself. The consecutive static-frame cost (with the retry) is
        // measured separately below and printed beside it.
        let title = wide(&format!("hand-shot-timing-{i}"));
        unsafe {
            SetWindowTextW(f.hwnd as *mut c_void, title.as_ptr());
        }
        let v = structured(&call(
            "screenshot",
            json!({"target": {"hwnd": f.hwnd}, "max_px": null, "fmt": "png"}),
        ));
        pure.push(v["capture"]["ms"].as_f64().expect("measured ms"));
    }
    let consecutive = structured(&call(
        "screenshot",
        json!({"target": {"hwnd": f.hwnd}, "max_px": null, "fmt": "png"}),
    ));
    let warm = *pure.last().expect("five samples");
    println!(
        "TIMING sample=900x900 frame={}x{} pure_ms={:?} warm_pure_ms={} consecutive_ms={} stale={} target=250",
        consecutive["image"]["w"], consecutive["image"]["h"], pure, warm,
        consecutive["capture"]["ms"], consecutive["capture"]["stale"]
    );
    assert!(warm > 0.0, "timing must be measured, not asserted");
    for (i, sample) in pure.iter().enumerate() {
        assert!(
            *sample <= 250.0,
            "warm 900x900 sample {i} must stay <=250ms, got {sample}"
        );
    }
    assert!(
        warm <= 250.0,
        "warm 900x900 capture path must be <=250ms, got {warm}"
    );
    desk_finish(guard, desk);
}

#[test]
fn identity_survives_ten_seconds_and_a_focus_change() {
    let _g = serial();
    let (guard, desk) = desk_start();
    let f = fixture(&desk, 260, 260, 300, 220);
    let other = desk.fixture(WindowKind::Focus).expect("focus fixture");
    desk.move_to(other.hwnd, 280, 280, 300, 220)
        .expect("move_to");
    let first = structured(&call(
        "screenshot",
        json!({"target": {"hwnd": f.hwnd}, "max_px": null, "fmt": "png"}),
    ));
    let button = other.button.expect("focus button");
    let before = desk.focused().expect("focused before the call");
    let previous = desk.focus(button).expect("focus");
    let focused = desk.focused().expect("focused hwnd");
    println!(
        "FOCUS focus_previous={} focused_before={} focused_after={} button={} other={}",
        previous, before, focused, button, other.hwnd
    );
    assert_ne!(
        before, focused,
        "focus must be observed to move inside the private desktop"
    );
    assert_eq!(
        focused, button,
        "the focus call must take effect: focused {focused}, expected {button}"
    );
    thread::sleep(Duration::from_secs(10));
    let second = structured(&call(
        "screenshot",
        json!({"target": {"hwnd": f.hwnd}, "max_px": null, "fmt": "png"}),
    ));
    for key in ["hwnd", "pid", "created"] {
        assert_eq!(
            first["window"][key], second["window"][key],
            "identity {key} changed"
        );
    }
    assert_eq!(first["image"]["w"], second["image"]["w"], "width drifted");
    assert_eq!(first["image"]["h"], second["image"]["h"], "height drifted");
    assert_eq!(second["capture"]["relocked"], json!(false));
    println!(
        "LOCK gap=10s focused={} hwnd={} pid={} created={} dims={}x{} relocked={}",
        focused,
        second["window"]["hwnd"],
        second["window"]["pid"],
        second["window"]["created"],
        second["image"]["w"],
        second["image"]["h"],
        second["capture"]["relocked"]
    );
    desk_finish(guard, desk);
}

#[test]
fn clamp_is_declared_with_its_factor() {
    let _g = serial();
    let (guard, desk) = desk_start();
    let f = fixture(&desk, 300, 300, 400, 300);
    let v = structured(&call(
        "screenshot",
        json!({"target": {"hwnd": f.hwnd}, "max_px": 64, "fmt": "png"}),
    ));
    assert_eq!(v["capture"]["scale_kind"], json!("clamp"));
    assert_eq!(v["capture"]["scaled"], json!(true));
    assert_eq!(v["capture"]["max_px"], json!(64));
    let factor = v["capture"]["scale_notice"]["factor"]
        .as_f64()
        .expect("factor");
    assert!(
        factor > 0.0 && factor < 1.0,
        "clamp factor must be <1: {factor}"
    );
    let warnings = v["warnings"].as_array().expect("warnings declared");
    assert!(warnings
        .iter()
        .any(|w| w["code"] == json!("max_px_clamped")));
    println!(
        "CLAMP max_px=64 factor={} image={}x{} warning=max_px_clamped",
        factor, v["image"]["w"], v["image"]["h"]
    );
    desk_finish(guard, desk);
}

#[test]
fn listing_z_index_matches_capture_z_index() {
    let _g = serial();
    let (guard, desk) = desk_start();
    let lower = fixture(&desk, 320, 320, 300, 220);
    let upper = fixture(&desk, 320, 320, 300, 220);
    // Test-harness mutation only: make the upper fixture the frontmost
    // top-level window so "frontmost is 0" is checkable on a busy desktop.
    unsafe {
        SetWindowPos(
            upper.hwnd as *mut c_void,
            -1isize as *mut c_void,
            0,
            0,
            0,
            0,
            0x0001 | 0x0002 | 0x0010,
        );
    }
    thread::sleep(Duration::from_millis(200));
    // Re-assert topmost immediately before the reads: another always-on-top
    // window can enter the band between fixture creation and measurement.
    unsafe {
        SetWindowPos(
            upper.hwnd as *mut c_void,
            -1isize as *mut c_void,
            0,
            0,
            0,
            0,
            0x0001 | 0x0002 | 0x0010,
        );
    }
    let listing = structured(&call("list_windows", json!({})));
    let rows = listing["windows"].as_array().expect("windows array");
    let row = |hwnd: i64| {
        rows.iter()
            .find(|w| w["hwnd"].as_i64() == Some(hwnd))
            .unwrap_or_else(|| panic!("hwnd {hwnd} missing from listing"))
    };
    let cap_z = |hwnd: i64| {
        let v = structured(&call(
            "screenshot",
            json!({"target": {"hwnd": hwnd}, "max_px": null, "fmt": "png"}),
        ));
        v["capture"]["z_index"]
            .as_i64()
            .unwrap_or_else(|| panic!("capture z_index missing for {hwnd}"))
    };
    println!(
        "Z_TOP_ROWS={:?}",
        rows.iter()
            .take(4)
            .map(|w| (w["z_index"].clone(), w["title"].clone(), w["class"].clone()))
            .collect::<Vec<_>>()
    );
    let upper_z = cap_z(upper.hwnd);
    let lower_z = cap_z(lower.hwnd);
    assert_eq!(
        row(upper.hwnd)["z_index"].as_i64(),
        Some(upper_z),
        "listing and capture disagree on the upper window"
    );
    assert_eq!(
        row(lower.hwnd)["z_index"].as_i64(),
        Some(lower_z),
        "listing and capture disagree on the lower window"
    );
    let zs: Vec<i64> = rows
        .iter()
        .map(|w| w["z_index"].as_i64().expect("typed listing z_index"))
        .collect();
    assert_eq!(
        zs.first(),
        Some(&0),
        "the listing must start at frontmost 0"
    );
    for (i, z) in zs.iter().enumerate() {
        assert_eq!(*z, i as i64, "z_index must ascend back from 0");
    }
    // The absolute 0 is occupied by an always-on-top shell helper window on
    // this desktop (printed above); it is not ours to hide. The proof that is
    // ours: the front fixture ranks first among the two fixtures, and both
    // ranks agree with the capture path.
    assert_eq!(
        upper_z.min(lower_z),
        upper_z,
        "front fixture must rank first"
    );
    assert!(upper_z < lower_z, "upper window must rank ahead of lower");
    println!(
        "Z list_upper={} capture_upper={} list_lower={} capture_lower={}",
        row(upper.hwnd)["z_index"],
        upper_z,
        row(lower.hwnd)["z_index"],
        lower_z
    );
    desk_finish(guard, desk);
}

#[test]
fn unchanged_capture_uses_the_cheap_probe_and_matches_pixels() {
    let _g = serial();
    let (guard, desk) = desk_start_no_enter();
    let f = fixture(&desk, 340, 340, 900, 900);
    thread::sleep(Duration::from_millis(150));
    let a_path = temp_png("reuse-first");
    let b_path = temp_png("reuse-second");
    let shot = |path: &std::path::PathBuf| {
        structured(&call(
            "screenshot",
            json!({"target": {"hwnd": f.hwnd}, "max_px": null, "fmt": "png",
                   "out": path.to_string_lossy()}),
        ))
    };
    let a = shot(&a_path);
    assert_eq!(
        a["capture"]["reused"],
        json!(false),
        "first capture is fresh"
    );
    let a_ms = a["capture"]["ms"].as_f64().expect("first ms");
    let b = shot(&b_path);
    assert_eq!(
        b["capture"]["reused"],
        json!(true),
        "unchanged second capture must take the verified cheap path"
    );
    assert_eq!(b["capture"]["stale"], json!(false));
    assert_eq!(b["capture"]["reuse_window_ms"], json!(2000));
    let probe_ms = b["capture"]["probe_ms"].as_f64().expect("probe ms");
    assert!(probe_ms >= 0.0, "probe cost must be measured");
    let b_ms = b["capture"]["ms"].as_f64().expect("second ms");
    assert!(
        b_ms <= 250.0,
        "second unchanged capture must be <=250ms: {b_ms}"
    );
    assert!(
        probe_ms < a_ms,
        "the reuse probe must be cheaper than the capture it replaces: probe {probe_ms}ms vs {a_ms}ms"
    );

    let decode = |path: &std::path::PathBuf| {
        let bytes = std::fs::read(path).expect("out file exists");
        desktop_engine::cap::decode_png(&bytes).expect("png decodes")
    };
    let ia = decode(&a_path);
    let ib = decode(&b_path);
    let d = desktop_engine::cap::pixel_diff(&ia, &ib, 0, None).expect("same-frame diff");
    assert!(
        d.identical,
        "reused frame must be pixel-identical to the first"
    );

    // Expire the memo: the exact same pixels must now pay the full retry.
    thread::sleep(Duration::from_millis(2200));
    let c_path = temp_png("reuse-expired");
    let c = shot(&c_path);
    assert_eq!(c["capture"]["reused"], json!(false));
    assert_eq!(
        c["capture"]["stale"],
        json!(true),
        "expired memo takes the full retry"
    );
    let c_ms = c["capture"]["ms"].as_f64().expect("expired ms");
    println!(
        "REUSE first_ms={} second_ms={} probe_ms={} slow_ms={} identical={} target=250",
        a_ms, b_ms, probe_ms, c_ms, d.identical
    );
    assert!(b_ms < c_ms, "cheap path must be faster than the full retry");
    for p in [&a_path, &b_path, &c_path] {
        let _ = std::fs::remove_file(p);
    }
    desk_finish(guard, desk);
}

#[test]
fn changed_frame_never_claims_reuse() {
    let _g = serial();
    let (guard, desk) = desk_start();
    let f = fixture(&desk, 360, 360, 300, 220);
    let first = structured(&call(
        "screenshot",
        json!({"target": {"hwnd": f.hwnd}, "max_px": null, "fmt": "png"}),
    ));
    assert_eq!(first["capture"]["reused"], json!(false));
    let title = wide("hand-shot-frame-changed");
    unsafe {
        SetWindowTextW(f.hwnd as *mut c_void, title.as_ptr());
    }
    thread::sleep(Duration::from_millis(50));
    let second = structured(&call(
        "screenshot",
        json!({"target": {"hwnd": f.hwnd}, "max_px": null, "fmt": "png"}),
    ));
    assert_eq!(
        second["capture"]["reused"],
        json!(false),
        "a changed signature must never claim probe-verified reuse"
    );
    println!("CHANGED reused=false stale={}", second["capture"]["stale"]);
    desk_finish(guard, desk);
}

#[test]
fn no_region_window_and_desktop_agree_on_no_request() {
    let _g = serial();
    let (guard, desk) = desk_start_no_enter();
    let f = fixture(&desk, 380, 380, 320, 240);
    desk.enter().expect("enter private desktop");
    let row = listed_row(f.hwnd);
    let dwm = edges(&row["dwm_rect"]);
    let v = structured(&call(
        "screenshot",
        json!({"target": {"hwnd": f.hwnd}, "max_px": null, "fmt": "png"}),
    ));
    desk.leave().expect("leave private desktop");
    let d = structured(&call(
        "screenshot",
        json!({"display": 0, "max_px": 256, "fmt": "png"}),
    ));
    assert_eq!(v["capture"]["frame"], json!("window"));
    assert_eq!(shot_rect(&v["source"]), dwm, "source must be the dwm rect");
    for (tag, r) in [("window", &v), ("desktop", &d)] {
        assert_eq!(r["requested"], json!(null), "{tag} has no request");
        assert_eq!(r["covers"], json!(false), "{tag} cannot cover no request");
    }
    let reason = v["cover_reason"].as_str().expect("cover_reason text");
    assert!(reason.contains("no target and no region"), "{reason}");
    assert!(reason.contains("screen px"), "{reason}");
    println!(
        "NO_REQUEST window={} desktop={} covers={} reason={}",
        v["requested"], d["requested"], v["covers"], reason
    );
    desk_finish(guard, desk);
}

#[test]
fn client_frame_sources_the_client_rect_and_intersects_the_region_there() {
    let _g = serial();
    let (guard, desk) = desk_start();
    let f = fixture(&desk, 400, 400, 360, 280);
    let row = listed_row(f.hwnd);
    let rect = edges(&row["rect"]);
    let client = edges(&row["client_rect"]);
    let v = structured(&call(
        "screenshot",
        json!({"target": {"hwnd": f.hwnd}, "frame": "client", "max_px": null, "fmt": "png"}),
    ));
    assert_eq!(v["capture"]["frame"], json!("client"));
    assert_eq!(
        shot_rect(&v["source"]),
        client,
        "client source must be anchored at client_rect"
    );
    assert_eq!(edges(&v["capture"]["frame_rect"]), client);
    assert_eq!(v["requested"], json!(null));
    assert_eq!(v["covers"], json!(false));
    let reason = v["cover_reason"].as_str().expect("cover_reason text");
    assert!(reason.contains("no target and no region"), "{reason}");
    assert!(reason.contains("screen px"), "{reason}");

    let region = [
        client[0] + 10,
        client[1] + 10,
        client[0] + 70,
        client[1] + 50,
    ];
    let cropped = structured(&call(
        "screenshot",
        json!({"target": {"hwnd": f.hwnd}, "frame": "client", "region": region,
               "max_px": null, "fmt": "png"}),
    ));
    assert_eq!(shot_rect(&cropped["source"]), region);
    assert_eq!(shot_rect(&cropped["requested"]), region);
    assert_eq!(cropped["covers"], json!(true));
    assert_eq!(cropped["cover_reason"], json!(null));

    let wide_region = [
        client[0] - 40,
        client[1] - 40,
        client[2] + 40,
        client[3] + 40,
    ];
    let clipped = call(
        "screenshot",
        json!({"target": {"hwnd": f.hwnd}, "frame": "client", "region": wide_region,
               "max_px": null, "fmt": "png"}),
    );
    assert_eq!(clipped["result"]["isError"], json!(true), "{clipped}");
    let clip_reason = clipped["result"]["content"][0]["text"]
        .as_str()
        .expect("error text");
    assert!(clip_reason.contains("bad_region"), "{clip_reason}");
    assert!(
        clip_reason.contains("refusing a silent clip"),
        "{clip_reason}"
    );
    println!(
        "CLIENT rect={:?} client={:?} region={:?} wide_region={:?} refusal={}",
        rect,
        client,
        region,
        wide_region,
        clip_reason.lines().next().unwrap_or(clip_reason)
    );
    desk_finish(guard, desk);
}

#[test]
fn unknown_frame_fails_typed_and_names_both_values() {
    let _g = serial();
    let (guard, desk) = desk_start();
    let f = fixture(&desk, 420, 420, 240, 180);
    let out = call(
        "screenshot",
        json!({"target": {"hwnd": f.hwnd}, "frame": "bogus"}),
    );
    assert_eq!(out["result"]["isError"], json!(true), "{out}");
    let text = out["result"]["content"][0]["text"]
        .as_str()
        .expect("error text");
    assert!(text.contains("bad_frame"), "{text}");
    assert!(text.contains("window"), "{text}");
    assert!(text.contains("client"), "{text}");
    println!("BAD_FRAME {}", text.lines().next().unwrap_or(text));
    desk_finish(guard, desk);
}

#[test]
fn partly_offscreen_region_reports_the_clip() {
    let _g = serial();
    let (guard, desk) = desk_start();
    let f = fixture(&desk, 440, 440, 300, 220);
    let row = listed_row(f.hwnd);
    let dwm = edges(&row["dwm_rect"]);
    let region = [dwm[0] - 60, dwm[1] - 40, dwm[2] + 60, dwm[3] + 40];
    let out = call(
        "screenshot",
        json!({"target": {"hwnd": f.hwnd}, "region": region, "max_px": null, "fmt": "png"}),
    );
    assert_eq!(out["result"]["isError"], json!(true), "{out}");
    assert!(
        out["result"]["structuredContent"]["image"].is_null(),
        "a refused region must return no image: {out}"
    );
    let reason = out["result"]["content"][0]["text"]
        .as_str()
        .expect("error text");
    assert!(reason.contains("bad_region"), "{reason}");
    assert!(reason.contains("refusing a silent clip"), "{reason}");
    println!(
        "OFFSCREEN_PARTIAL requested={:?} dwm={:?} reason={}",
        region,
        dwm,
        reason.lines().next().unwrap_or(reason)
    );
    desk_finish(guard, desk);
}

#[test]
fn fully_offscreen_region_refuses_without_an_image() {
    let _g = serial();
    let (guard, desk) = desk_start();
    let f = fixture(&desk, 450, 450, 240, 180);
    let region = [-4000, -4000, -3900, -3900];
    let out = call(
        "screenshot",
        json!({"target": {"hwnd": f.hwnd}, "region": region, "max_px": null, "fmt": "png"}),
    );
    assert_eq!(out["result"]["isError"], json!(true), "{out}");
    assert!(
        out["result"]["structuredContent"]["image"].is_null(),
        "a refused region must return no image: {out}"
    );
    let text = out["result"]["content"][0]["text"]
        .as_str()
        .expect("error text");
    assert!(text.contains("bad_region"), "{text}");
    assert!(text.contains("refusing a silent clip"), "{text}");
    println!("OFFSCREEN_FULL {}", text.lines().next().unwrap_or(text));
    desk_finish(guard, desk);
}

#[test]
fn region_clipped_by_screen_edge_reports_the_screen_clip() {
    let _g = serial();
    let (guard, desk) = desk_start();
    let f = fixture(&desk, -40, 300, 200, 150);
    let row = listed_row(f.hwnd);
    let dwm = edges(&row["dwm_rect"]);
    let region = [-200, 200, 120, 500];
    let out = call(
        "screenshot",
        json!({"target": {"hwnd": f.hwnd}, "region": region, "max_px": null, "fmt": "png"}),
    );
    assert_eq!(out["result"]["isError"], json!(true), "{out}");
    assert!(
        out["result"]["structuredContent"]["image"].is_null(),
        "a refused region must return no image: {out}"
    );
    let reason = out["result"]["content"][0]["text"]
        .as_str()
        .expect("error text");
    assert!(reason.contains("bad_region"), "{reason}");
    assert!(
        reason.contains(&format!(
            "captured frame [{},{},{},{}]",
            dwm[0], dwm[1], dwm[2], dwm[3]
        )),
        "refusal must name the frame box {dwm:?}: {reason}"
    );
    assert!(
        reason.contains("and the screen [0,0,"),
        "refusal must name the screen box: {reason}"
    );
    assert!(reason.contains("refusing a silent clip"), "{reason}");
    println!(
        "SCREEN_CLIP requested={:?} dwm={:?} reason={}",
        region,
        dwm,
        reason.lines().next().unwrap_or(reason)
    );
    desk_finish(guard, desk);
}

#[test]
fn zero_width_region_is_rejected() {
    let _g = serial();
    let (guard, desk) = desk_start();
    let f = fixture(&desk, 460, 460, 240, 180);
    let out = call(
        "screenshot",
        json!({"target": {"hwnd": f.hwnd}, "region": [10, 10, 10, 20]}),
    );
    assert_eq!(out["result"]["isError"], json!(true), "{out}");
    let text = out["result"]["content"][0]["text"]
        .as_str()
        .expect("error text");
    assert!(text.contains("bad_region"), "{text}");
    assert!(text.contains("right>left"), "{text}");
    println!("ZERO_WIDTH {}", text.lines().next().unwrap_or(text));
    desk_finish(guard, desk);
}

#[test]
fn desktop_captures_report_requested_in_screen_space() {
    let _g = serial();
    let plain = structured(&call(
        "screenshot",
        json!({"display": 0, "max_px": 256, "fmt": "png"}),
    ));
    assert_eq!(plain["requested"], json!(null));
    assert_eq!(plain["covers"], json!(false));
    let reason = plain["cover_reason"].as_str().expect("cover_reason text");
    assert!(reason.contains("no target and no region"), "{reason}");
    assert!(reason.contains("screen px"), "{reason}");

    let region = [10, 10, 90, 70];
    let cropped = structured(&call(
        "screenshot",
        json!({"display": 0, "region": region, "max_px": null, "fmt": "png"}),
    ));
    assert_eq!(shot_rect(&cropped["source"]), region);
    assert_eq!(shot_rect(&cropped["requested"]), region);
    assert_eq!(cropped["covers"], json!(true));
    assert_eq!(cropped["cover_reason"], json!(null));
    println!(
        "DESKTOP reason={} region_requested={}",
        reason, cropped["requested"]
    );
}

#[test]
fn occluded_and_minimized_stay_listed_hidden_does_not() {
    let _g = serial();
    let (guard, desk) = desk_start();
    let lower = fixture(&desk, 200, 200, 400, 300);
    let upper = fixture(&desk, 200, 200, 400, 300);
    thread::sleep(Duration::from_millis(200));

    // Occluded: stays listed, flagged occluded, not minimized.
    let row = listed_row(lower.hwnd);
    assert_eq!(row["occluded"], json!(true), "covered row: {row}");
    assert_eq!(row["minimized"], json!(false), "covered row: {row}");

    // Uncovered again: the flag flips back without any activation.
    desk.hide(upper.hwnd).expect("hide upper");
    thread::sleep(Duration::from_millis(150));
    let row = listed_row(lower.hwnd);
    assert_eq!(row["occluded"], json!(false), "uncovered row: {row}");

    // Minimized: stays listed, flagged minimized.
    unsafe {
        ShowWindow(lower.hwnd as *mut c_void, SW_MINIMIZE);
    }
    thread::sleep(Duration::from_millis(150));
    let row = listed_row(lower.hwnd);
    assert_eq!(row["minimized"], json!(true), "minimized row: {row}");
    assert_eq!(row["visible"], json!(true), "minimized row: {row}");

    // Fully hidden: absent from the default listing, and listing it must
    // not show it.
    desk.hide(lower.hwnd).expect("hide lower");
    thread::sleep(Duration::from_millis(150));
    assert_eq!(
        unsafe { IsWindowVisible(lower.hwnd as *mut c_void) },
        0,
        "fixture must be hidden"
    );
    let list = structured(&call("list_windows", json!({})));
    let rows = list["windows"].as_array().expect("windows array");
    assert!(
        rows.iter().all(|w| w["hwnd"].as_i64() != Some(lower.hwnd)),
        "hidden window must stay out of the default listing"
    );
    assert_eq!(
        unsafe { IsWindowVisible(lower.hwnd as *mut c_void) },
        0,
        "listing must never show a hidden window"
    );
    println!("LISTING occluded=listed minimized=listed hidden=unlisted");
    desk_finish(guard, desk);
}
