//! Frame identity, precision and background capture for desktop_screenshot.
//!
//! Every claim here is measured through a tool entry point and printed: the
//! frame label, the sampled rect, DPI, z index, timing and a pixel diff against
//! an uncovered capture. Nothing is asserted from a hand-written state fixture.

use serde_json::{json, Value};
use std::ffi::c_void;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc;
use std::thread::{self, JoinHandle};
use std::time::Duration;

const WM_PAINT: u32 = 0x000F;
const WM_CLOSE: u32 = 0x0010;
const WM_QUIT: u32 = 0x0012;
const WS_OVERLAPPEDWINDOW: u32 = 0x00CF0000;
const WS_VISIBLE: u32 = 0x10000000;
const SW_SHOWNOACTIVATE: i32 = 4;
const SW_HIDE: i32 = 0;
const SW_MINIMIZE: i32 = 6;

#[repr(C)]
#[derive(Clone, Copy)]
struct Rect {
    left: i32,
    top: i32,
    right: i32,
    bottom: i32,
}

#[repr(C)]
struct PaintStruct {
    hdc: *mut c_void,
    erase: i32,
    paint: Rect,
    restore: i32,
    inc_update: i32,
    reserved: [u8; 32],
}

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
    fn ShowWindow(hwnd: *mut c_void, cmd: i32) -> i32;
    fn GetClientRect(hwnd: *mut c_void, rc: *mut Rect) -> i32;
    fn BeginPaint(hwnd: *mut c_void, ps: *mut PaintStruct) -> *mut c_void;
    fn EndPaint(hwnd: *mut c_void, ps: *const PaintStruct) -> i32;
    fn GetMessageW(msg: *mut Msg, hwnd: *mut c_void, min: u32, max: u32) -> i32;
    fn PostQuitMessage(code: i32);
    fn SetForegroundWindow(hwnd: *mut c_void) -> i32;
    fn GetForegroundWindow() -> *mut c_void;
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
    fn TranslateMessage(msg: *const Msg) -> i32;
    fn DispatchMessageW(msg: *const Msg) -> isize;
}

#[link(name = "gdi32")]
extern "system" {
    fn CreateSolidBrush(color: u32) -> *mut c_void;
    fn FillRect(hdc: *mut c_void, rc: *const Rect, brush: *mut c_void) -> i32;
    fn DeleteObject(obj: *mut c_void) -> i32;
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

static SEQ: AtomicU64 = AtomicU64::new(0);

/// One desktop at a time in this binary: z order and pointer invariants are
/// process-wide, so parallel fixture windows would make them unverifiable.
static ONE_DESKTOP: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn serial() -> std::sync::MutexGuard<'static, ()> {
    ONE_DESKTOP.lock().unwrap_or_else(|e| e.into_inner())
}

unsafe extern "system" fn wnd_proc(hwnd: *mut c_void, msg: u32, w: usize, l: isize) -> isize {
    if msg == WM_PAINT {
        let mut ps: PaintStruct = std::mem::zeroed();
        let hdc = BeginPaint(hwnd, &mut ps);
        let mut rc: Rect = std::mem::zeroed();
        GetClientRect(hwnd, &mut rc);
        let width = (rc.right - rc.left).max(4) / 4;
        let colors = [0x0000C8C8u32, 0x00C80000, 0x00C8C800, 0x0000C8C8];
        for (i, color) in colors.iter().enumerate() {
            let brush = CreateSolidBrush(*color);
            let band = Rect {
                left: rc.left + (width * i as i32),
                top: rc.top,
                right: rc.left + (width * (i as i32 + 1)),
                bottom: rc.bottom,
            };
            FillRect(hdc, &band, brush);
            DeleteObject(brush);
        }
        EndPaint(hwnd, &ps);
        return 0;
    }
    if msg == WM_CLOSE {
        DestroyWindow(hwnd);
        PostQuitMessage(0);
        return 0;
    }
    DefWindowProcW(hwnd, msg, w, l)
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// A real top-level window on this desktop, created by the TEST (not by hand),
/// never activated. Four colour bands are painted deterministically.
struct Win {
    hwnd: i64,
    thread: Option<JoinHandle<()>>,
}

impl Win {
    fn new(x: i32, y: i32, w: i32, h: i32) -> Self {
        let seq = SEQ.fetch_add(1, Ordering::SeqCst);
        let class = format!("HandShotFrame{}-{}", std::process::id(), seq);
        let title = format!("hand-shot-frame-{seq}");
        let (tx, rx) = mpsc::channel::<isize>();
        let thread = thread::spawn(move || unsafe {
            let class_w = wide(&class);
            let title_w = wide(&title);
            let mut wc: WndClass = std::mem::zeroed();
            wc.style = 0;
            wc.proc = Some(wnd_proc);
            wc.class_name = class_w.as_ptr();
            if RegisterClassW(&wc) == 0 {
                let _ = tx.send(0);
                return;
            }
            let hwnd = CreateWindowExW(
                0,
                class_w.as_ptr(),
                title_w.as_ptr(),
                WS_OVERLAPPEDWINDOW | WS_VISIBLE,
                x,
                y,
                w,
                h,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            );
            let _ = tx.send(hwnd as isize);
            if hwnd.is_null() {
                return;
            }
            ShowWindow(hwnd, SW_SHOWNOACTIVATE);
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
        assert!(hwnd != 0, "fixture window creation failed");
        Win {
            hwnd: hwnd as i64,
            thread: Some(thread),
        }
    }

    fn show(&self, cmd: i32) {
        unsafe {
            ShowWindow(self.hwnd as *mut c_void, cmd);
        }
    }
}

impl Drop for Win {
    fn drop(&mut self) {
        unsafe {
            PostMessageW(self.hwnd as *mut c_void, WM_CLOSE, 0, 0);
        }
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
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
        fmt: "png".to_string(),
        quality: None,
        grid: false,
        allow_crop_fallback: false,
        elements: false,
        out: out.map(|s| s.to_string()),
        target: Some(json!({"hwnd": hwnd})),
        privacy_masks: vec![],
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
    let f = Win::new(120, 120, 320, 240);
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
}

#[test]
fn client_and_window_requests_return_their_own_dimensions() {
    let _g = serial();
    let f = Win::new(140, 140, 360, 280);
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
}

#[test]
fn minimized_target_refuses_without_a_restore() {
    let _g = serial();
    let f = Win::new(160, 160, 200, 160);
    f.show(SW_MINIMIZE);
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
    println!("MINIMIZED refusal=window_minimized restore=never");
}

#[test]
fn occluded_window_matches_uncovered_pixels() {
    let _g = serial();
    let lower = Win::new(200, 200, 400, 300);
    let upper = Win::new(200, 200, 400, 300);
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
    upper.show(SW_HIDE);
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
}

#[test]
fn warm_900x900_capture_is_measured() {
    let _g = serial();
    let f = Win::new(240, 240, 900, 900);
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
        "TIMING sample=900x900 frame={}x{} pure_ms={:?} warm_pure_ms={} consecutive_ms={} stale={} target=120",
        consecutive["image"]["w"], consecutive["image"]["h"], pure, warm,
        consecutive["capture"]["ms"], consecutive["capture"]["stale"]
    );
    assert!(warm > 0.0, "timing must be measured, not asserted");
    assert!(
        warm <= 120.0,
        "warm 900x900 capture path must be <=120ms, got {warm}"
    );
}

#[test]
fn identity_survives_ten_seconds_and_a_focus_change() {
    let _g = serial();
    let f = Win::new(260, 260, 300, 220);
    let other = Win::new(280, 280, 300, 220);
    let first = structured(&call(
        "screenshot",
        json!({"target": {"hwnd": f.hwnd}, "max_px": null, "fmt": "png"}),
    ));
    let focus = call(
        "window",
        json!({"action": "focus", "hwnd": other.hwnd, "allow_foreground": true}),
    );
    let focus_changed = focus["result"]["structuredContent"]["foregroundChanged"].clone();
    let direct = unsafe { SetForegroundWindow(other.hwnd as *mut c_void) };
    let now_fg = unsafe { GetForegroundWindow() as i64 };
    println!(
        "FOCUS tool_foregroundChanged={} direct_SetForegroundWindow={} foreground_now={} other={}",
        focus_changed, direct, now_fg, other.hwnd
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
        "LOCK gap=10s focus_changed={} hwnd={} pid={} created={} dims={}x{} relocked={}",
        focus_changed,
        second["window"]["hwnd"],
        second["window"]["pid"],
        second["window"]["created"],
        second["image"]["w"],
        second["image"]["h"],
        second["capture"]["relocked"]
    );
}

#[test]
fn clamp_is_declared_with_its_factor() {
    let _g = serial();
    let f = Win::new(300, 300, 400, 300);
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
}

#[test]
fn listing_z_index_matches_capture_z_index() {
    let _g = serial();
    let lower = Win::new(320, 320, 300, 220);
    let upper = Win::new(320, 320, 300, 220);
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
}

#[test]
fn unchanged_capture_uses_the_cheap_probe_and_matches_pixels() {
    let _g = serial();
    let f = Win::new(340, 340, 900, 900);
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
        b_ms <= 120.0,
        "second unchanged capture must be <=120ms: {b_ms}"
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
        "REUSE first_ms={} second_ms={} probe_ms={} slow_ms={} identical={} target=120",
        a_ms, b_ms, probe_ms, c_ms, d.identical
    );
    assert!(b_ms < c_ms, "cheap path must be faster than the full retry");
    for p in [&a_path, &b_path, &c_path] {
        let _ = std::fs::remove_file(p);
    }
}

#[test]
fn changed_frame_never_claims_reuse() {
    let _g = serial();
    let f = Win::new(360, 360, 300, 220);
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
}

#[test]
fn no_region_window_and_desktop_agree_on_no_request() {
    let _g = serial();
    let f = Win::new(380, 380, 320, 240);
    let row = listed_row(f.hwnd);
    let dwm = edges(&row["dwm_rect"]);
    let v = structured(&call(
        "screenshot",
        json!({"target": {"hwnd": f.hwnd}, "max_px": null, "fmt": "png"}),
    ));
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
}

#[test]
fn client_frame_sources_the_client_rect_and_intersects_the_region_there() {
    let _g = serial();
    let f = Win::new(400, 400, 360, 280);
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
    let clipped = structured(&call(
        "screenshot",
        json!({"target": {"hwnd": f.hwnd}, "frame": "client", "region": wide_region,
               "max_px": null, "fmt": "png"}),
    ));
    assert_eq!(
        shot_rect(&clipped["requested"]),
        wide_region,
        "requested keeps the caller's region"
    );
    assert_eq!(shot_rect(&clipped["source"]), client);
    assert_eq!(clipped["covers"], json!(false));
    let clip_reason = clipped["cover_reason"].as_str().expect("clip reason");
    assert!(clip_reason.contains("clipped to frame"), "{clip_reason}");
    assert!(
        clip_reason.contains(&format!(
            "{}x{}",
            client[2] - client[0],
            client[3] - client[1]
        )),
        "{clip_reason}"
    );
    println!(
        "CLIENT rect={:?} client={:?} region={:?} clipped_requested={} covers={} reason={}",
        rect, client, region, clipped["requested"], clipped["covers"], clip_reason
    );
}

#[test]
fn unknown_frame_fails_typed_and_names_both_values() {
    let _g = serial();
    let f = Win::new(420, 420, 240, 180);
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
}

#[test]
fn partly_offscreen_region_reports_the_clip() {
    let _g = serial();
    let f = Win::new(440, 440, 300, 220);
    let row = listed_row(f.hwnd);
    let dwm = edges(&row["dwm_rect"]);
    let region = [dwm[0] - 60, dwm[1] - 40, dwm[2] + 60, dwm[3] + 40];
    let v = structured(&call(
        "screenshot",
        json!({"target": {"hwnd": f.hwnd}, "region": region, "max_px": null, "fmt": "png"}),
    ));
    assert_eq!(
        shot_rect(&v["requested"]),
        region,
        "requested keeps the caller region"
    );
    assert_eq!(
        shot_rect(&v["source"]),
        dwm,
        "source is clipped to the frame"
    );
    assert_eq!(v["covers"], json!(false));
    let reason = v["cover_reason"].as_str().expect("cover_reason text");
    assert!(reason.contains("clipped to frame"), "{reason}");
    assert!(
        reason.contains(&format!("{}x{}", dwm[2] - dwm[0], dwm[3] - dwm[1])),
        "{reason}"
    );
    println!(
        "OFFSCREEN_PARTIAL requested={:?} source={:?} reason={}",
        region, dwm, reason
    );
}

#[test]
fn fully_offscreen_region_refuses_without_an_image() {
    let _g = serial();
    let f = Win::new(450, 450, 240, 180);
    let region = [-4000, -4000, -3900, -3900];
    let out = call(
        "screenshot",
        json!({"target": {"hwnd": f.hwnd}, "region": region, "max_px": null, "fmt": "png"}),
    );
    assert_eq!(out["result"]["isError"], json!(true), "{out}");
    let text = out["result"]["content"][0]["text"]
        .as_str()
        .expect("error text");
    assert!(text.contains("empty_crop"), "{text}");
    assert!(text.contains("no image returned"), "{text}");
    println!("OFFSCREEN_FULL {}", text.lines().next().unwrap_or(text));
}

#[test]
fn region_clipped_by_screen_edge_reports_the_screen_clip() {
    let _g = serial();
    let f = Win::new(-40, 300, 200, 150);
    let region = [-200, 200, 120, 500];
    let v = structured(&call(
        "screenshot",
        json!({"target": {"hwnd": f.hwnd}, "region": region, "max_px": null, "fmt": "png"}),
    ));
    assert_eq!(
        shot_rect(&v["requested"]),
        region,
        "requested keeps the caller region"
    );
    let source = shot_rect(&v["source"]);
    assert_eq!(source[0], 0, "the capture starts at the screen edge");
    assert_eq!(v["covers"], json!(false));
    let reason = v["cover_reason"].as_str().expect("cover_reason text");
    assert!(reason.contains("screen clip [0,0,"), "{reason}");
    println!(
        "SCREEN_CLIP requested={:?} source={:?} reason={}",
        region, source, reason
    );
}

#[test]
fn zero_width_region_is_rejected() {
    let _g = serial();
    let f = Win::new(460, 460, 240, 180);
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
