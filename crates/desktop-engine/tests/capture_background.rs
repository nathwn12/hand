use desktop_engine::cap::Img;
use desktop_engine::no_steal::{
    assemble_pointer_facts, classify_pointer, delivery_mark, pointer_test_decision,
    PointerAttribution, PointerEvidence, PointerTestDecision,
};
use desktop_engine::private_desk::{self, WindowKind};
use serde_json::json;
use std::ffi::c_void;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

const GW_HWNDPREV: u32 = 3;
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
#[derive(Clone, Copy)]
struct Point {
    x: i32,
    y: i32,
}

#[repr(C)]
struct LastInputInfo {
    cb_size: u32,
    dw_time: u32,
}

#[link(name = "user32")]
extern "system" {
    fn GetForegroundWindow() -> *mut c_void;
    fn GetWindowRect(hwnd: *mut c_void, rc: *mut Rect) -> i32;
    fn GetLastInputInfo(info: *mut LastInputInfo) -> i32;
    fn GetWindow(hwnd: *mut c_void, cmd: u32) -> *mut c_void;
    fn GetCursorPos(pt: *mut Point) -> i32;
    fn ShowWindow(hwnd: *mut c_void, cmd: i32) -> i32;
    fn IsIconic(hwnd: *mut c_void) -> i32;
    fn IsWindowVisible(hwnd: *mut c_void) -> i32;
    fn OpenClipboard(hwnd: *mut c_void) -> i32;
    fn CloseClipboard() -> i32;
    fn GetClipboardData(fmt: u32) -> *mut c_void;
}

#[link(name = "kernel32")]
extern "system" {
    fn GlobalLock(mem: *mut c_void) -> *mut c_void;
    fn GlobalUnlock(mem: *mut c_void) -> i32;
    fn GlobalSize(mem: *mut c_void) -> usize;
}

const SW_MINIMIZE: i32 = 6;
const CF_UNICODETEXT: u32 = 13;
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
    private_desk::request_paint(hwnd).map_err(|e| e.to_string())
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
    let desk = private_desk::PrivateDesk::start().expect("private desk");
    let fixture = desk.fixture(WindowKind::Paint).expect("paint fixture");
    desk.enter().expect("enter private desktop");
    let private_fg = foreground();
    let z_before = unsafe { GetWindow(fixture.hwnd as *mut c_void, GW_HWNDPREV) as i64 };
    assert_ne!(
        private_fg, fixture.hwnd,
        "the fixture must not be foreground on its own desktop"
    );

    let warm_path = out_path();
    let warm = desktop_engine::call_tool(
        json!(1),
        "1",
        json!({"name": "screenshot", "arguments": {
            "target": {"hwnd": fixture.hwnd},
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
    let _pre_settled = settled_frame(fixture.hwnd, probe_w as i32, probe_h as i32, probe_flags)
        .expect("the fixture reached a stable frame");
    let _ = std::fs::remove_file(&warm_path);

    let path = out_path();
    let frame = desktop_engine::call_tool(
        json!(1),
        "1",
        json!({"name": "screenshot", "arguments": {
            "target": {"hwnd": fixture.hwnd},
            "fmt": "png",
            "max_px": null,
            "out": path.to_string_lossy()
        }}),
    )
    .expect("tool answered");
    let out = frame["result"]["structuredContent"].clone();
    let (reference, comparisons) =
        settled_frame(fixture.hwnd, probe_w as i32, probe_h as i32, probe_flags)
            .expect("the fixture reached a stable frame");
    let z_after = unsafe { GetWindow(fixture.hwnd as *mut c_void, GW_HWNDPREV) as i64 };
    let private_fg_after = foreground();
    desk.leave().expect("leave private desktop");

    assert_eq!(z_after, z_before, "capture did not change the z order");
    assert_eq!(private_fg_after, private_fg, "no window was activated");
    assert_eq!(out["noSteal"]["stolen"], json!(false), "{out}");
    assert_eq!(out["capture"]["backend"], json!("printwindow"), "{out}");
    assert_eq!(out["capture"]["frame"], json!("window"), "{out}");
    assert_eq!(out["foregroundUnchanged"], json!(true), "{out}");
    assert_eq!(out["cursorUnchanged"], json!(true), "{out}");
    assert_ne!(out["foreground"]["target"], json!(fixture.hwnd), "{out}");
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

#[test]
fn occluded_target_matches_uncovered_without_touching_the_owner() {
    let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let owner_fg = foreground();
    let cursor_before = cursor();
    let tick_before = input_tick();
    let mark = delivery_mark();
    let desk = private_desk::PrivateDesk::start().expect("private desk");
    let lower = desk.fixture(WindowKind::Paint).expect("lower fixture");
    let upper = desk.fixture(WindowKind::Paint).expect("upper fixture");
    desk.enter().expect("enter private desktop");
    let private_fg = foreground();
    let z_before = unsafe { GetWindow(lower.hwnd as *mut c_void, GW_HWNDPREV) as i64 };
    std::thread::sleep(Duration::from_millis(200));

    let mut rc = Rect::default();
    assert_ne!(
        unsafe { GetWindowRect(lower.hwnd as *mut c_void, &mut rc) },
        0,
        "window rect"
    );
    let rect = [rc.left, rc.top, rc.right, rc.bottom];
    assert_eq!(
        desktop_engine::cap::occlusion_of(lower.hwnd as *mut c_void, rect),
        desktop_engine::cap::Occlusion::Full,
        "the upper fixture must fully cover the lower one"
    );

    let covered_path = out_path();
    let covered = capture_to(lower.hwnd, &covered_path);
    assert_eq!(covered["foregroundUnchanged"], json!(true), "{covered}");
    assert_eq!(covered["cursorUnchanged"], json!(true), "{covered}");
    let z_covered = unsafe { GetWindow(lower.hwnd as *mut c_void, GW_HWNDPREV) as i64 };

    desk.hide(upper.hwnd).expect("hide upper fixture");
    assert_eq!(
        desktop_engine::cap::occlusion_of(lower.hwnd as *mut c_void, rect),
        desktop_engine::cap::Occlusion::Unoccluded,
        "hiding the cover must uncover the lower window"
    );
    std::thread::sleep(Duration::from_millis(2200));
    let z_pre_clear = unsafe { GetWindow(lower.hwnd as *mut c_void, GW_HWNDPREV) as i64 };
    let clear_path = out_path();
    let clear = capture_to(lower.hwnd, &clear_path);
    assert_eq!(clear["capture"]["reused"], json!(false), "{clear}");

    let z_after = unsafe { GetWindow(lower.hwnd as *mut c_void, GW_HWNDPREV) as i64 };
    let private_fg_after = foreground();
    desk.leave().expect("leave private desktop");
    assert_eq!(
        z_covered, z_before,
        "covered capture did not change the z order"
    );
    assert_eq!(
        z_after, z_pre_clear,
        "clear capture did not change the z order"
    );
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

// ---- lane C: observe/act/shot on occluded, minimized and hidden windows ----

/// Read-only clipboard snapshot (text only, compared by equality, never
/// printed). `None` means no readable unicode text was present.
fn clipboard_text() -> Option<String> {
    for _ in 0..5 {
        if unsafe { OpenClipboard(std::ptr::null_mut()) } != 0 {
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

fn call(name: &str, args: serde_json::Value) -> serde_json::Value {
    desktop_engine::call_tool(json!(1), "1", json!({"name": name, "arguments": args}))
        .expect("tool answered")
}

fn structured(frame: &serde_json::Value) -> serde_json::Value {
    frame["result"]["structuredContent"].clone()
}

/// The reply-side no-steal fields. With `strict` they must all be present
/// and true (screenshot/do replies); without it a present field must be
/// true and an absent one is tolerated (elements replies vary).
fn assert_reply_unchanged(sc: &serde_json::Value, strict: bool, what: &str) {
    for key in [
        "foregroundUnchanged",
        "cursorUnchanged",
        "clipboardUnchanged",
    ] {
        match sc.get(key) {
            Some(v) => assert_eq!(v, &json!(true), "{what}: {key} must be true: {sc}"),
            None => assert!(!strict, "{what}: {key} missing from reply: {sc}"),
        }
    }
}

/// `do` replies carry foreground/cursor fields plus a `clipboard` writes
/// object instead of a top-level `clipboardUnchanged`; assert both shapes,
/// and rely on the direct clipboard read in each test for the strict check.
fn assert_do_unchanged(sc: &serde_json::Value, what: &str) {
    for key in ["foregroundUnchanged", "cursorUnchanged"] {
        assert_eq!(
            sc.get(key),
            Some(&json!(true)),
            "{what}: {key} must be present and true: {sc}"
        );
    }
    if let Some(v) = sc.get("clipboardUnchanged") {
        assert_eq!(v, &json!(true), "{what}: clipboardUnchanged: {sc}");
    }
    if let Some(clip) = sc.get("clipboard") {
        assert_eq!(clip["writes"], json!(0), "{what}: clipboard writes: {sc}");
        assert_eq!(
            clip["restores"],
            json!(0),
            "{what}: clipboard restores: {sc}"
        );
    }
}

fn listed_row(list: &serde_json::Value, hwnd: i64) -> Option<serde_json::Value> {
    list["windows"]
        .as_array()?
        .iter()
        .find(|w| w["hwnd"].as_i64() == Some(hwnd))
        .cloned()
}

/// Leave the private desktop without letting a teardown refusal mask the
/// invariant asserts. Returns true when the thread is back on the owner
/// desktop (only then is a direct foreground comparison meaningful).
fn try_leave(desk: &private_desk::PrivateDesk, what: &str) -> bool {
    match desk.leave() {
        Ok(()) => true,
        Err(e) => {
            eprintln!("LEAVE_REFUSED {what}: {e} (reply-field asserts already ran)");
            false
        }
    }
}

#[test]
fn occluded_observe_act_and_shot_leave_owner_state_unchanged() {
    let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let owner_fg = foreground();
    let cursor_before = cursor();
    let tick_before = input_tick();
    let mark = delivery_mark();
    let clip_before = clipboard_text();
    let desk = private_desk::PrivateDesk::start().expect("private desk");
    let lower = desk.fixture(WindowKind::Controls).expect("lower fixture");
    let _upper = desk.fixture(WindowKind::Paint).expect("upper fixture");
    desk.enter().expect("enter private desktop");
    let private_fg = foreground();
    std::thread::sleep(Duration::from_millis(200));

    let mut rc = Rect::default();
    assert_ne!(
        unsafe { GetWindowRect(lower.hwnd as *mut c_void, &mut rc) },
        0,
        "window rect"
    );
    let rect = [rc.left, rc.top, rc.right, rc.bottom];
    assert_eq!(
        desktop_engine::cap::occlusion_of(lower.hwnd as *mut c_void, rect),
        desktop_engine::cap::Occlusion::Full,
        "the upper fixture must fully cover the lower one"
    );

    // Observe: the covered window stays listed, flagged occluded, and its
    // element tree still walks.
    let list = structured(&call("list_windows", json!({})));
    let row = listed_row(&list, lower.hwnd).expect("occluded window must stay listed");
    assert_eq!(row["occluded"], json!(true), "listing row: {row}");
    assert_eq!(row["minimized"], json!(false), "listing row: {row}");
    // The elements walk runs inline here: it used to leave the calling
    // thread unable to switch desktops (SetThreadDesktop ERROR_BUSY 170),
    // which forced it last in this test. The `uia_available` probe now runs
    // on a helper thread, and
    // `elements_walk_leaves_thread_able_to_switch_desktop_immediately`
    // pins the immediate-switch behaviour.
    let els = structured(&call("elements", json!({"target": {"hwnd": lower.hwnd}})));
    assert_eq!(els["backend"], json!("uia"), "elements: {els}");
    assert_reply_unchanged(&els, false, "occluded elements");

    // Act: posted delivery only, zero injected events, no clipboard write.
    let act = structured(&call(
        "do",
        json!({"target": {"hwnd": lower.hwnd}, "actions": [
            {"type": "click", "x": 4, "y": 6, "auto_postcondition": false},
            {"type": "type", "text": "hi", "verify": false},
            {"type": "key", "name": "a", "verify": false}
        ]}),
    ));
    assert_do_unchanged(&act, "occluded do");
    assert_eq!(act["sendinput_calls"], json!(0), "{act}");
    assert_eq!(act["events"], json!(0), "{act}");
    for r in act["results"].as_array().expect("results") {
        assert_eq!(r["ok"], json!(true), "posted act on occluded: {r}");
        assert_eq!(r["delivery"], json!("posted"), "{r}");
    }

    // Shot: PrintWindow to a memory DC, occluded-full named, nothing stolen.
    let covered = capture_to(lower.hwnd, &out_path());
    assert_reply_unchanged(&covered, true, "occluded screenshot");
    assert_eq!(covered["capture"]["occlusion"], json!("full"), "{covered}");
    assert_eq!(
        covered["capture"]["backend"],
        json!("printwindow"),
        "{covered}"
    );
    assert_eq!(covered["noSteal"]["stolen"], json!(false), "{covered}");
    assert_eq!(
        foreground(),
        private_fg,
        "no activation on the private desktop"
    );
    assert_eq!(
        clipboard_text(),
        clip_before,
        "clipboard text unchanged (lengths: {:?} -> {:?})",
        clip_before.as_ref().map(|s| s.len()),
        clipboard_text().as_ref().map(|s| s.len())
    );

    let left = try_leave(&desk, "occluded_observe_act_shot");
    if left {
        assert_eq!(foreground(), owner_fg, "owner foreground never changed");
    }
    assert_no_unattributed_pointer_move(cursor_before, tick_before, mark);
}

#[test]
fn minimized_observe_act_and_shot_never_restore_or_steal() {
    let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let owner_fg = foreground();
    let cursor_before = cursor();
    let tick_before = input_tick();
    let mark = delivery_mark();
    let clip_before = clipboard_text();
    let desk = private_desk::PrivateDesk::start().expect("private desk");
    let f = desk.fixture(WindowKind::Controls).expect("fixture");
    desk.enter().expect("enter private desktop");
    let private_fg = foreground();
    unsafe {
        ShowWindow(f.hwnd as *mut c_void, SW_MINIMIZE);
    }
    std::thread::sleep(Duration::from_millis(200));
    assert_ne!(
        unsafe { IsIconic(f.hwnd as *mut c_void) },
        0,
        "fixture must be minimized"
    );

    // Observe: minimized stays listed with minimized:true and the tree walks.
    let list = structured(&call("list_windows", json!({})));
    let row = listed_row(&list, f.hwnd).expect("minimized window must stay listed");
    assert_eq!(row["minimized"], json!(true), "listing row: {row}");
    // Elements walk runs inline (see the regression test at the end of
    // this file for the thread-desktop defect it used to trigger).
    let els = structured(&call("elements", json!({"target": {"hwnd": f.hwnd}})));
    assert_eq!(els["backend"], json!("uia"), "elements: {els}");
    assert_reply_unchanged(&els, false, "minimized elements");

    // Shot: typed window_minimized refusal, never a restore.
    let shot = call(
        "screenshot",
        json!({"target": {"hwnd": f.hwnd}, "max_px": null, "fmt": "png"}),
    );
    assert_eq!(shot["result"]["isError"], json!(true), "{shot}");
    let text = shot["result"]["content"][0]["text"]
        .as_str()
        .expect("error text")
        .to_string();
    assert!(text.contains("window_minimized"), "got: {text}");
    assert_reply_unchanged(&structured(&shot), true, "minimized screenshot refusal");

    // Act: messages may post best-effort, but nothing is injected, nothing
    // takes the foreground, and the window is never restored to click it.
    let act = structured(&call(
        "do",
        json!({"target": {"hwnd": f.hwnd}, "actions": [
            {"type": "click", "x": 4, "y": 6, "auto_postcondition": false},
            {"type": "type", "text": "hi", "verify": false}
        ]}),
    ));
    assert_do_unchanged(&act, "minimized do");
    assert_eq!(act["sendinput_calls"], json!(0), "{act}");
    assert_eq!(act["events"], json!(0), "{act}");
    for r in act["results"].as_array().expect("results") {
        assert_ne!(
            r["delivery"],
            json!("sendinput"),
            "minimized act must never use SendInput: {r}"
        );
        if r["ok"] != json!(true) {
            let code = r["code"].as_str().unwrap_or("");
            assert!(
                [
                    "effect_unverified",
                    "background_unavailable",
                    "offscreen_element"
                ]
                .contains(&code),
                "minimized refusal must be typed, got code={code:?}: {r}"
            );
        }
    }
    assert_ne!(
        unsafe { IsIconic(f.hwnd as *mut c_void) },
        0,
        "act/shot must never restore a minimized window"
    );
    assert_eq!(
        foreground(),
        private_fg,
        "no activation on the private desktop"
    );
    assert_eq!(clipboard_text(), clip_before, "clipboard text unchanged");

    let left = try_leave(&desk, "minimized_observe_act_shot");
    if left {
        assert_eq!(foreground(), owner_fg, "owner foreground never changed");
    }
    assert_no_unattributed_pointer_move(cursor_before, tick_before, mark);
}

#[test]
fn hidden_window_unlisted_typed_shot_and_posted_act_without_steal() {
    let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let owner_fg = foreground();
    let cursor_before = cursor();
    let tick_before = input_tick();
    let mark = delivery_mark();
    let clip_before = clipboard_text();
    let desk = private_desk::PrivateDesk::start().expect("private desk");
    let f = desk.fixture(WindowKind::Paint).expect("fixture");
    desk.enter().expect("enter private desktop");
    let private_fg = foreground();
    desk.hide(f.hwnd).expect("hide fixture");
    std::thread::sleep(Duration::from_millis(150));
    assert_eq!(
        unsafe { IsWindowVisible(f.hwnd as *mut c_void) },
        0,
        "fixture must be hidden"
    );

    // Observe: fully hidden stays OUT of the default listing, but an
    // explicit-hwnd lock still walks its tree.
    let list = structured(&call("list_windows", json!({})));
    assert!(
        listed_row(&list, f.hwnd).is_none(),
        "hidden window must not appear in the default listing"
    );
    // Elements walk runs inline (see the regression test at the end of
    // this file for the thread-desktop defect it used to trigger).
    let els = structured(&call("elements", json!({"target": {"hwnd": f.hwnd}})));
    assert_eq!(els["backend"], json!("uia"), "elements by hwnd: {els}");
    assert_reply_unchanged(&els, false, "hidden elements");

    // Shot: a typed refusal (the memory-DC frame is blank while hidden),
    // never a show/restore/activate to make pixels appear.
    let shot = call(
        "screenshot",
        json!({"target": {"hwnd": f.hwnd}, "max_px": null, "fmt": "png"}),
    );
    assert_eq!(shot["result"]["isError"], json!(true), "{shot}");
    let text = shot["result"]["content"][0]["text"]
        .as_str()
        .expect("error text")
        .to_string();
    assert!(
        text.contains("blank_frame") || text.contains("bad_window"),
        "hidden shot must refuse typed, got: {text}"
    );
    assert_reply_unchanged(&structured(&shot), true, "hidden screenshot refusal");
    assert_eq!(
        unsafe { IsWindowVisible(f.hwnd as *mut c_void) },
        0,
        "shot must never show a hidden window"
    );

    // Act: posted only, zero injected events, window stays hidden.
    let act = structured(&call(
        "do",
        json!({"target": {"hwnd": f.hwnd}, "actions": [
            {"type": "click", "x": 4, "y": 6, "auto_postcondition": false}
        ]}),
    ));
    assert_do_unchanged(&act, "hidden do");
    assert_eq!(act["sendinput_calls"], json!(0), "{act}");
    assert_eq!(act["events"], json!(0), "{act}");
    assert_eq!(
        unsafe { IsWindowVisible(f.hwnd as *mut c_void) },
        0,
        "act must never show a hidden window"
    );
    assert_eq!(
        foreground(),
        private_fg,
        "no activation on the private desktop"
    );
    assert_eq!(clipboard_text(), clip_before, "clipboard text unchanged");

    let left = try_leave(&desk, "hidden_observe_act_shot");
    if left {
        assert_eq!(foreground(), owner_fg, "owner foreground never changed");
    }
    assert_no_unattributed_pointer_move(cursor_before, tick_before, mark);
}

/// Regression: a full `elements` call (target lock, then a UIA walk of a
/// window on another desktop) used to leave the calling thread unable to
/// switch desktops afterwards (`SetThreadDesktop` ERROR_BUSY 170,
/// persisting past 2 s), forcing lane-C tests to run `elements` last.
/// The caller-thread `uia_available` probe was the trigger; it now runs
/// on a helper thread. This pins the immediate switch in both
/// configurations plus a following list/screenshot on the same thread.
#[test]
fn elements_walk_leaves_thread_able_to_switch_desktop_immediately() {
    let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let desk = private_desk::PrivateDesk::start().expect("private desk");
    let f = desk.fixture(WindowKind::Controls).expect("fixture");

    // From the owner desktop (the original repro): elements on the
    // cross-desktop fixture, then enter the private desktop immediately.
    let els = structured(&call("elements", json!({"target": {"hwnd": f.hwnd}})));
    assert_eq!(els["backend"], json!("uia"), "elements: {els}");
    assert_reply_unchanged(&els, false, "elements from owner");
    desk.enter()
        .expect("enter private desktop immediately after elements walk");

    // Entered: elements again on the target desktop, then leave at once.
    let els2 = structured(&call("elements", json!({"target": {"hwnd": f.hwnd}})));
    assert_eq!(els2["backend"], json!("uia"), "elements entered: {els2}");
    assert_reply_unchanged(&els2, false, "elements entered");
    desk.leave()
        .expect("leave to owner desktop immediately after elements walk");

    // Following calls on the same thread still work.
    let list = structured(&call("list_windows", json!({})));
    assert!(
        list["windows"].is_array(),
        "list_windows after elements: {list}"
    );
    let shot_path = out_path();
    let shot = capture_to(f.hwnd, &shot_path);
    assert_eq!(shot["capture"]["backend"], json!("printwindow"), "{shot}");
    assert_eq!(shot["foregroundUnchanged"], json!(true), "{shot}");
    assert_eq!(shot["noSteal"]["stolen"], json!(false), "{shot}");
    let _ = std::fs::remove_file(&shot_path);
}

// ---- lane hand-2: foreign-desktop resolution from the owner thread ----

#[test]
fn foreign_desktop_window_captures_by_title_and_pid_from_owner() {
    let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let cursor_before = cursor();
    let tick_before = input_tick();
    let mark = delivery_mark();
    let desk = private_desk::PrivateDesk::start().expect("private desk");
    let fixture = desk.fixture(WindowKind::Paint).expect("paint fixture");
    // No desk.enter(): every call below runs on the owner desktop thread.
    let membership = desk.membership(fixture.hwnd);
    assert!(
        membership.absent_from_owner_enum_windows
            && membership.present_in_private_enum_desktop_windows,
        "fixture lives only on the private desktop: {membership:?}"
    );

    // Title carries the in-process legs: this process also owns transient
    // UAC-indicator top-levels, so a bare pid/exe spec is honestly
    // ambiguous here. The pid field still participates via the combined
    // spec, and the hidden-process test below proves a bare foreign pid.
    let targets = [
        json!({"titleContains": fixture.title}),
        json!({"titleContains": fixture.title, "pid": std::process::id()}),
    ];
    for target in &targets {
        let path = out_path();
        let out = structured(&call(
            "screenshot",
            json!({"target": target, "fmt": "png", "max_px": null, "out": path.to_string_lossy()}),
        ));
        assert_eq!(
            out["capture"]["backend"],
            json!("printwindow"),
            "{target}: {out}"
        );
        assert_eq!(out["capture"]["frame"], json!("window"), "{target}: {out}");
        assert_eq!(out["foregroundUnchanged"], json!(true), "{target}: {out}");
        assert_eq!(out["cursorUnchanged"], json!(true), "{target}: {out}");
        assert_eq!(out["noSteal"]["stolen"], json!(false), "{target}: {out}");
        let img = desktop_engine::cap::decode_png(&std::fs::read(&path).expect("out file"))
            .expect("decode png");
        let verdict = desktop_engine::cap::detector_verdict(&img);
        assert!(
            !verdict.rejected,
            "{target}: real pixels, not blank: {verdict:?}"
        );
        assert!(verdict.var > 0.0, "{target}: fixture bands are content");
        let _ = std::fs::remove_file(&path);
    }

    let elements = structured(&call(
        "elements",
        json!({"target": {"titleContains": fixture.title}}),
    ));
    assert_reply_unchanged(&elements, false, "foreign elements");
    assert!(
        !elements["elements"]
            .as_array()
            .map(|a| a.is_empty())
            .unwrap_or(true),
        "foreign window yields elements from the owner thread: {elements}"
    );

    assert_ne!(
        foreground(),
        fixture.hwnd,
        "harness never made its window foreground"
    );
    assert_no_unattributed_pointer_move(cursor_before, tick_before, mark);
    // Settle beat for the property-store RPC aftermath on the desk thread
    // (see the target.rs unit twin) so teardown restore is not raced.
    std::thread::sleep(Duration::from_millis(250));
    let proof = desk.close();
    assert!(proof.proven, "teardown proven: {proof:?}");
}

#[test]
fn hidden_process_window_resolves_and_captures_from_owner() {
    let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let cursor_before = cursor();
    let tick_before = input_tick();
    let mark = delivery_mark();

    let hidden = desktop_engine::hidden::spawn("notepad.exe", &[]);
    let ready = &hidden.ready;
    assert!(
        ready.created && ready.on_desktop,
        "hidden notepad ready: error={:?}",
        ready.error
    );
    let hwnd = ready.hwnd.expect("hidden notepad hwnd");
    let window_pid = ready.hwnd_pid;
    assert_ne!(window_pid, 0, "hidden notepad window pid");
    let target = json!({"titleContains": ready.hwnd_title, "pid": window_pid});

    let spec = desktop_engine::target::TargetSpec::parse(&target).expect("spec parses");
    let locked =
        desktop_engine::target::lock(&spec).expect("foreign-process window locks from owner");
    assert_eq!(
        locked.hwnd, hwnd,
        "the lock names the hidden-desktop window"
    );

    let path = out_path();
    let out = structured(&call(
        "screenshot",
        json!({"target": target, "fmt": "png", "max_px": null, "out": path.to_string_lossy()}),
    ));
    assert_eq!(out["capture"]["backend"], json!("printwindow"), "{out}");
    assert_eq!(out["foregroundUnchanged"], json!(true), "{out}");
    assert_eq!(out["cursorUnchanged"], json!(true), "{out}");
    assert_eq!(out["noSteal"]["stolen"], json!(false), "{out}");
    let img = desktop_engine::cap::decode_png(&std::fs::read(&path).expect("out file"))
        .expect("decode png");
    let verdict = desktop_engine::cap::detector_verdict(&img);
    assert!(
        !verdict.rejected && verdict.var > 0.0,
        "real Notepad pixels from the owner thread: {verdict:?}"
    );
    let _ = std::fs::remove_file(&path);

    let elements = structured(&call("elements", json!({"target": target})));
    assert_reply_unchanged(&elements, false, "hidden-process elements");
    assert!(
        !elements["elements"]
            .as_array()
            .map(|a| a.is_empty())
            .unwrap_or(true),
        "hidden-process window yields elements from the owner thread: {elements}"
    );

    let done = hidden.teardown();
    assert!(
        done.teardown_proven,
        "hidden teardown proven: close={} exited={} empty={} err={:?}",
        done.close_posted, done.process_exited, done.desktop_empty, done.error
    );
    assert_ne!(
        foreground(),
        hwnd,
        "harness never made its window foreground"
    );
    assert_no_unattributed_pointer_move(cursor_before, tick_before, mark);
}
