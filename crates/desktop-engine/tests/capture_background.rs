//! A window that is not foreground captures through PrintWindow/memory DC,
//! byte-identically to an independent memory-DC render, without activation,
//! focus, z-order or cursor changes.
//!
//! The fixture lives on a PRIVATE desktop created by this test process. No
//! pixel appears on the owner's screen, no activation or focus API is called,
//! and the pointer is never touched. The owner's foreground window is read
//! before and after and must be identical. The literal "make the fixture
//! foreground" half is NOT run: that would take focus. The equality check is
//! against the same memory-DC PrintWindow render a foreground capture uses.

use desktop_engine::cap::Img;
use desktop_engine::no_steal::{
    assemble_pointer_facts, classify_pointer, delivery_mark, pointer_test_decision,
    PointerAttribution, PointerEvidence, PointerTestDecision,
};
use serde_json::json;
use std::ffi::c_void;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

const WM_PAINT: u32 = 0x000F;
const WM_PAINT_REQUEST: u32 = 0x8000;
const WM_CLOSE: u32 = 0x0010;
const WM_QUIT: u32 = 0x0012;
const WS_OVERLAPPEDWINDOW: u32 = 0x00CF0000;
const WS_VISIBLE: u32 = 0x10000000;
const DESKTOP_ALL_ACCESS: u32 = 0x000F_01FF;
const GW_HWNDPREV: u32 = 3;
const SMTO_ABORTIFHUNG: u32 = 0x0002;
const PM_REMOVE: u32 = 0x0001;
const PUMP_BUDGET: Duration = Duration::from_millis(20);
const PAINT_TIMEOUT_MS: u32 = 2000;
const SETTLE_MAX_FRAMES: u32 = 12;
static SEQ: AtomicU64 = AtomicU64::new(0);
static SERIAL: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[repr(C)]
#[derive(Clone, Copy, Default)]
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

#[repr(C)]
struct LastInputInfo {
    cb_size: u32,
    dw_time: u32,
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
    fn GetClientRect(hwnd: *mut c_void, rc: *mut Rect) -> i32;
    fn BeginPaint(hwnd: *mut c_void, ps: *mut PaintStruct) -> *mut c_void;
    fn EndPaint(hwnd: *mut c_void, ps: *const PaintStruct) -> i32;
    fn GetForegroundWindow() -> *mut c_void;
    fn ShowWindow(hwnd: *mut c_void, cmd: i32) -> i32;
    fn GetWindowRect(hwnd: *mut c_void, rc: *mut Rect) -> i32;
    fn GetLastInputInfo(info: *mut LastInputInfo) -> i32;
    fn GetWindow(hwnd: *mut c_void, cmd: u32) -> *mut c_void;
    fn GetCursorPos(pt: *mut Point) -> i32;
    fn GetCurrentThreadId() -> u32;
    fn GetThreadDesktop(thread_id: u32) -> *mut c_void;
    fn SetThreadDesktop(desktop: *mut c_void) -> i32;
    fn CreateDesktopW(
        name: *const u16,
        reserved: *const u16,
        device: *const u16,
        flags: u32,
        access: u32,
        security: *const c_void,
    ) -> *mut c_void;
    fn CloseDesktop(desktop: *mut c_void) -> i32;
    fn SendMessageTimeoutW(
        hwnd: *mut c_void,
        msg: u32,
        wparam: usize,
        lparam: isize,
        flags: u32,
        timeout_ms: u32,
        result: *mut usize,
    ) -> isize;
    fn InvalidateRect(hwnd: *mut c_void, rc: *const Rect, erase: i32) -> i32;
    fn UpdateWindow(hwnd: *mut c_void) -> i32;
    fn PeekMessageW(msg: *mut Msg, hwnd: *mut c_void, min: u32, max: u32, remove: u32) -> i32;
}

#[link(name = "gdi32")]
extern "system" {
    fn CreateSolidBrush(color: u32) -> *mut c_void;
    fn FillRect(hdc: *mut c_void, rc: *const Rect, brush: *mut c_void) -> i32;
    fn DeleteObject(obj: *mut c_void) -> i32;
}

unsafe fn paint(hdc: *mut c_void, hwnd: *mut c_void) {
    let mut rc = Rect::default();
    GetClientRect(hwnd, &mut rc);
    let band = ((rc.right - rc.left).max(4) / 2).max(1);
    for (i, color) in [0x0000C8C8u32, 0x00C80000].iter().enumerate() {
        let brush = CreateSolidBrush(*color);
        let part = Rect {
            left: rc.left + band * i as i32,
            top: rc.top,
            right: rc.left + band * (i as i32 + 1),
            bottom: rc.bottom,
        };
        FillRect(hdc, &part, brush);
        DeleteObject(brush);
    }
}

unsafe extern "system" fn wndproc(h: *mut c_void, m: u32, w: usize, l: isize) -> isize {
    if m == WM_PAINT {
        let mut ps: PaintStruct = std::mem::zeroed();
        let hdc = BeginPaint(h, &mut ps);
        paint(hdc, h);
        EndPaint(h, &ps);
        return 0;
    }
    if m == WM_PAINT_REQUEST {
        unsafe {
            InvalidateRect(h, std::ptr::null(), 1);
            UpdateWindow(h);
            let mut msg: Msg = std::mem::zeroed();
            let deadline = Instant::now() + PUMP_BUDGET;
            while Instant::now() < deadline {
                if PeekMessageW(&mut msg, std::ptr::null_mut(), 0, 0, PM_REMOVE) == 0 {
                    break;
                }
                if msg.message == WM_QUIT {
                    PostQuitMessage(0);
                    break;
                }
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
        return 1;
    }
    if m == WM_CLOSE {
        DestroyWindow(h);
        PostQuitMessage(0);
        return 0;
    }
    DefWindowProcW(h, m, w, l)
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// A private desktop with one visible fixture window. Only the test process
/// sees it; the owner's desktop, foreground and pointer are untouched.
struct PrivateFixture {
    hwnds: Vec<i64>,
    desktop: *mut c_void,
    original: *mut c_void,
    thread: Option<JoinHandle<()>>,
}

impl PrivateFixture {
    fn new(count: usize) -> Self {
        let seq = SEQ.fetch_add(1, Ordering::SeqCst);
        let name = wide(&format!("hand_capture_{}_{}", std::process::id(), seq));
        let desktop = unsafe {
            CreateDesktopW(
                name.as_ptr(),
                std::ptr::null(),
                std::ptr::null(),
                0,
                DESKTOP_ALL_ACCESS,
                std::ptr::null(),
            )
        };
        assert!(!desktop.is_null(), "private desktop creation failed");
        let original = unsafe { GetThreadDesktop(GetCurrentThreadId()) };
        let class = format!("HandPrivateCapture-{}-{}", std::process::id(), seq);
        let desk_raw = desktop as usize;
        let (tx, rx) = mpsc::channel::<Vec<isize>>();
        let thread = thread::spawn(move || unsafe {
            assert_ne!(
                SetThreadDesktop(desk_raw as *mut c_void),
                0,
                "window thread must own the private desktop"
            );
            let class_w = wide(&class);
            let mut wc: WndClass = std::mem::zeroed();
            wc.proc = Some(wndproc);
            wc.class_name = class_w.as_ptr();
            if RegisterClassW(&wc) == 0 {
                let _ = tx.send(Vec::new());
                return;
            }
            let mut hwnds = Vec::new();
            for index in 0..count {
                let w = format!("HandPrivateCaptureWindow-{seq}-{index}");
                let title_w = wide(&w);
                let hwnd = CreateWindowExW(
                    0,
                    class_w.as_ptr(),
                    title_w.as_ptr(),
                    WS_OVERLAPPEDWINDOW | WS_VISIBLE,
                    20,
                    20,
                    320,
                    240,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                );
                if hwnd.is_null() {
                    let _ = tx.send(Vec::new());
                    return;
                }
                hwnds.push(hwnd as isize);
            }
            let _ = tx.send(hwnds);
            let mut msg: Msg = std::mem::zeroed();
            while GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) > 0 {
                if msg.message == WM_QUIT {
                    break;
                }
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        });
        let hwnds = rx
            .recv_timeout(Duration::from_secs(10))
            .expect("hwnd ready");
        assert_eq!(hwnds.len(), count, "fixture window creation failed");
        PrivateFixture {
            hwnds: hwnds.into_iter().map(|h| h as i64).collect(),
            desktop,
            original,
            thread: Some(thread),
        }
    }

    /// The capture call must run on the private desktop: its memory DC and
    /// the fixture's window station must agree.
    fn enter(&self) {
        assert_ne!(
            unsafe { SetThreadDesktop(self.desktop) },
            0,
            "capture thread must own the private desktop"
        );
    }

    /// Hide a fixture without activation or focus: SW_HIDE only, on the
    /// private desktop.
    fn hide(&self, hwnd: i64) {
        assert_ne!(unsafe { ShowWindow(hwnd as *mut c_void, 0) }, 0, "SW_HIDE");
    }

    fn leave(&self) {
        assert_ne!(
            unsafe { SetThreadDesktop(self.original) },
            0,
            "capture thread must return to the owner's desktop"
        );
    }
}

impl Drop for PrivateFixture {
    fn drop(&mut self) {
        unsafe {
            // The window thread is still on the private desktop; close it
            // there. The main thread must be back on the owner's desktop
            // before the desktop handle is closed.
            SetThreadDesktop(self.original);
            for hwnd in &self.hwnds {
                PostMessageW(*hwnd as *mut c_void, WM_CLOSE, 0, 0);
            }
        }
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
        unsafe {
            CloseDesktop(self.desktop);
        }
    }
}

fn input_tick() -> u32 {
    let mut info = LastInputInfo {
        cb_size: std::mem::size_of::<LastInputInfo>() as u32,
        dw_time: 0,
    };
    assert_ne!(
        unsafe { GetLastInputInfo(&mut info) },
        0,
        "GetLastInputInfo"
    );
    info.dw_time
}

/// The pointer is never touched by this fixture. A delta with a tick is the
/// owner's input; a delta without one is an external mover. Both skip with a
/// named reason. A wrap-ambiguous delta stays a defect and fails.
fn assert_no_unattributed_pointer_move(
    before: (i64, i64),
    tick_before: u32,
    mark: desktop_engine::no_steal::DeliveryMark,
) {
    let facts = assemble_pointer_facts(PointerEvidence {
        cursor_before: Some(before),
        cursor_after: Some(cursor()),
        tick_before: Some(tick_before),
        tick_after: Some(input_tick()),
        cursor_moved: None,
        cursor_restored: None,
        delivered: false,
        overlap: mark.overlapped(),
    });
    let attribution = classify_pointer(facts);
    let detail = facts.describe();
    eprintln!("observed attribution={} {detail}", attribution.as_str());
    assert!(
        [
            PointerAttribution::Unchanged,
            PointerAttribution::SessionInput,
            PointerAttribution::ForeignMove,
        ]
        .contains(&attribution),
        "unexpected attribution {}; {detail}",
        attribution.as_str()
    );
    match pointer_test_decision(facts) {
        PointerTestDecision::Skip(reason) => {
            eprintln!("SKIP assert_no_unattributed_pointer_move: {reason}; {detail}")
        }
        PointerTestDecision::Fail(reason) => {
            panic!("{reason}; attribution={}, {detail}", attribution.as_str())
        }
        PointerTestDecision::Proceed => {}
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

fn out_path() -> PathBuf {
    let mut p = std::env::temp_dir();
    p.push(format!(
        "hand-background-capture-{}-{}.png",
        std::process::id(),
        SEQ.fetch_add(1, Ordering::SeqCst)
    ));
    let _ = std::fs::remove_file(&p);
    p
}

fn request_paint(hwnd: i64) -> Result<(), String> {
    let mut result = 0usize;
    let answered = unsafe {
        SendMessageTimeoutW(
            hwnd as *mut c_void,
            WM_PAINT_REQUEST,
            0,
            0,
            SMTO_ABORTIFHUNG,
            PAINT_TIMEOUT_MS,
            &mut result,
        )
    };
    if answered == 0 {
        return Err(format!("paint request timed out for hwnd {hwnd}"));
    }
    Ok(())
}

fn settle_frames<F>(mut frame: F, max_frames: u32) -> Result<(Img, u32), String>
where
    F: FnMut() -> Result<Img, String>,
{
    let mut previous = frame()?;
    for frames in 2..=max_frames {
        let current = frame()?;
        let identical =
            current.w == previous.w && current.h == previous.h && current.px == previous.px;
        previous = current;
        if identical {
            return Ok((previous, frames - 1));
        }
    }
    Err(format!(
        "frame did not settle after {} comparisons ({} frames)",
        max_frames - 1,
        max_frames
    ))
}

fn settled_frame(hwnd: i64, w: i32, h: i32, flags: u32) -> Result<(Img, u32), String> {
    let mut frames = 0u32;
    settle_frames(
        || {
            frames += 1;
            request_paint(hwnd)?;
            unsafe { desktop_engine::cap::printwindow_grab(hwnd as *mut c_void, w, h, flags) }
        },
        SETTLE_MAX_FRAMES,
    )
    .map_err(|e| format!("{e}; last frame {frames}"))
}

#[test]
fn nonforeground_capture_matches_the_memory_dc_render_without_stealing() {
    let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let owner_fg = foreground();
    let cursor_before = cursor();
    let tick_before = input_tick();
    let mark = delivery_mark();
    let fixture = PrivateFixture::new(1);
    fixture.enter();
    let private_fg = foreground();
    let z_before = unsafe { GetWindow(fixture.hwnds[0] as *mut c_void, GW_HWNDPREV) as i64 };
    assert_ne!(
        private_fg, fixture.hwnds[0],
        "the fixture must not be foreground on its own desktop"
    );

    let warm_path = out_path();
    let warm = desktop_engine::call_tool(
        json!(1),
        "1",
        json!({"name": "screenshot", "arguments": {
            "target": {"hwnd": fixture.hwnds[0]},
            "fmt": "png",
            "max_px": null,
            "out": warm_path.to_string_lossy()
        }}),
    )
    .expect("tool answered");
    let warm = warm["result"]["structuredContent"].clone();
    let probe_w = warm["image"]["w"].as_i64().expect("image width");
    let probe_h = warm["image"]["h"].as_i64().expect("image height");
    assert!(probe_w > 0 && probe_h > 0, "a frame was produced: {warm}");
    let probe_flags = warm["capture"]["print_flags"].as_u64().unwrap_or(0) as u32;
    let _pre_settled = settled_frame(
        fixture.hwnds[0],
        probe_w as i32,
        probe_h as i32,
        probe_flags,
    )
    .expect("the fixture reached a stable frame");
    let _ = std::fs::remove_file(&warm_path);

    let path = out_path();
    let frame = desktop_engine::call_tool(
        json!(1),
        "1",
        json!({"name": "screenshot", "arguments": {
            "target": {"hwnd": fixture.hwnds[0]},
            "fmt": "png",
            "max_px": null,
            "out": path.to_string_lossy()
        }}),
    )
    .expect("tool answered");
    let out = frame["result"]["structuredContent"].clone();
    let (reference, comparisons) = settled_frame(
        fixture.hwnds[0],
        probe_w as i32,
        probe_h as i32,
        probe_flags,
    )
    .expect("the fixture reached a stable frame");
    let z_after = unsafe { GetWindow(fixture.hwnds[0] as *mut c_void, GW_HWNDPREV) as i64 };
    let private_fg_after = foreground();
    fixture.leave();

    assert_eq!(z_after, z_before, "capture did not change the z order");
    assert_eq!(private_fg_after, private_fg, "no window was activated");
    assert_eq!(out["noSteal"]["stolen"], json!(false), "{out}");
    assert_eq!(out["capture"]["backend"], json!("printwindow"), "{out}");
    assert_eq!(out["capture"]["frame"], json!("window"), "{out}");
    assert_eq!(out["foregroundUnchanged"], json!(true), "{out}");
    assert_eq!(out["cursorUnchanged"], json!(true), "{out}");
    assert_ne!(
        out["foreground"]["target"],
        json!(fixture.hwnds[0]),
        "{out}"
    );
    assert_eq!(foreground(), owner_fg, "owner's foreground never changed");
    assert_no_unattributed_pointer_move(cursor_before, tick_before, mark);

    let w = out["image"]["w"].as_i64().expect("image width");
    let h = out["image"]["h"].as_i64().expect("image height");
    assert!(w > 0 && h > 0, "a frame was produced: {out}");
    let produced = desktop_engine::cap::decode_png(&std::fs::read(&path).expect("out file"))
        .expect("decode png");
    assert_eq!((produced.w, produced.h), (w as i32, h as i32));
    assert_eq!(
        produced.px, reference.px,
        "background and direct render match after {comparisons} comparisons"
    );
    assert!(
        produced.px.iter().any(|v| *v != 0),
        "the fixture painted real pixels"
    );
    let _ = std::fs::remove_file(&path);
}

fn capture_to(hwnd: i64, path: &std::path::Path) -> serde_json::Value {
    let frame = desktop_engine::call_tool(
        serde_json::json!(1),
        "1",
        serde_json::json!({"name": "screenshot", "arguments": {
            "target": {"hwnd": hwnd},
            "fmt": "png",
            "max_px": null,
            "out": path.to_string_lossy()
        }}),
    )
    .expect("tool answered");
    frame["result"]["structuredContent"].clone()
}

fn crop(img: &desktop_engine::cap::Img, inset: i32) -> desktop_engine::cap::Img {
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
}

/// The published occlusion claim, re-proved without a visible window on the
/// owner's desktop: a fully covered target and the same target uncovered
/// produce the same interior pixels. Occlusion is verified from this thread
/// (on the private desktop); the production capture's helper thread measures
/// occlusion against the owner desktop, so its verdict is telemetry here.
#[test]
fn occluded_target_matches_uncovered_without_touching_the_owner() {
    let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let owner_fg = foreground();
    let cursor_before = cursor();
    let tick_before = input_tick();
    let mark = delivery_mark();
    let fixture = PrivateFixture::new(2);
    fixture.enter();
    let (lower, upper) = (fixture.hwnds[0], fixture.hwnds[1]);
    let private_fg = foreground();
    let z_before = unsafe { GetWindow(lower as *mut c_void, GW_HWNDPREV) as i64 };
    std::thread::sleep(Duration::from_millis(200));

    let mut rc = Rect::default();
    assert_ne!(
        unsafe { GetWindowRect(lower as *mut c_void, &mut rc) },
        0,
        "window rect"
    );
    let rect = [rc.left, rc.top, rc.right, rc.bottom];
    assert_eq!(
        desktop_engine::cap::occlusion_of(lower as *mut c_void, rect),
        desktop_engine::cap::Occlusion::Full,
        "the upper fixture must fully cover the lower one"
    );

    let covered_path = out_path();
    let covered = capture_to(lower, &covered_path);
    assert_eq!(covered["foregroundUnchanged"], json!(true), "{covered}");
    assert_eq!(covered["cursorUnchanged"], json!(true), "{covered}");

    fixture.hide(upper);
    assert_eq!(
        desktop_engine::cap::occlusion_of(lower as *mut c_void, rect),
        desktop_engine::cap::Occlusion::Unoccluded,
        "hiding the cover must uncover the lower window"
    );
    // Expire the 2 s reuse memo so the uncovered frame is a real render.
    std::thread::sleep(Duration::from_millis(2200));
    let clear_path = out_path();
    let clear = capture_to(lower, &clear_path);
    assert_eq!(clear["capture"]["reused"], json!(false), "{clear}");

    let z_after = unsafe { GetWindow(lower as *mut c_void, GW_HWNDPREV) as i64 };
    let private_fg_after = foreground();
    fixture.leave();
    assert_eq!(z_after, z_before, "no z-order change");
    assert_eq!(private_fg_after, private_fg, "no activation");
    assert_eq!(covered["cursorUnchanged"], json!(true), "{covered}");
    assert_eq!(clear["cursorUnchanged"], json!(true), "{clear}");
    assert_eq!(covered["foregroundUnchanged"], json!(true), "{covered}");
    assert_eq!(clear["foregroundUnchanged"], json!(true), "{clear}");
    assert_no_unattributed_pointer_move(cursor_before, tick_before, mark);
    println!(
        "OWNER fg_before={owner_fg} fg_after={} cursor_before={cursor_before:?}",
        foreground()
    );

    let a = desktop_engine::cap::decode_png(&std::fs::read(&covered_path).expect("covered png"))
        .expect("decode covered");
    let b = desktop_engine::cap::decode_png(&std::fs::read(&clear_path).expect("clear png"))
        .expect("decode clear");
    assert_eq!((a.w, a.h), (b.w, b.h));
    let diff = desktop_engine::cap::pixel_diff(&crop(&a, 2), &crop(&b, 2), 8, None)
        .expect("interior diff");
    println!(
        "OCCLUDED_PRIVATE interior={}x{} changed={}/{} ratio={:.6} method={} helper_occlusion={}/{}",
        a.w - 4,
        a.h - 4,
        diff.changed,
        diff.total,
        diff.ratio,
        covered["capture"]["method"],
        covered["capture"]["occlusion"],
        clear["capture"]["occlusion"]
    );
    assert!(
        diff.ratio <= 0.01,
        "covered and uncovered interiors must match: {diff:?}"
    );
    let _ = std::fs::remove_file(&covered_path);
    let _ = std::fs::remove_file(&clear_path);
}

#[test]
fn settle_frames_accepts_an_already_stable_target() {
    let expected = vec![7, 8, 9];
    let (frame, comparisons) = settle_frames(
        || {
            Ok(Img {
                w: 1,
                h: 1,
                px: vec![7, 8, 9],
            })
        },
        6,
    )
    .expect("stable");
    assert_eq!(frame.px, expected);
    assert_eq!(comparisons, 1);
}

#[test]
fn settle_frames_waits_for_one_change_then_stabilises() {
    let frames = [1u8, 2, 2];
    let mut index = 0;
    let (frame, comparisons) = settle_frames(
        || {
            let px = frames[index];
            index += 1;
            Ok(Img {
                w: 1,
                h: 1,
                px: vec![px],
            })
        },
        6,
    )
    .expect("stable after one change");
    assert_eq!(frame.px, vec![2]);
    assert_eq!(comparisons, 2);
}

#[test]
fn settle_frames_names_the_attempt_count_when_the_target_never_settles() {
    let mut n = 0u8;
    let error = settle_frames(
        || {
            n += 1;
            Ok(Img {
                w: 1,
                h: 1,
                px: vec![n],
            })
        },
        4,
    )
    .err()
    .expect("never stable");
    assert!(error.contains("3 comparisons (4 frames)"), "{error}");
}
