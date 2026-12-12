//! Window capture chain (Mode A + Mode C; B deferred) + element model.

use crate::cap::{
    bitblt_grab, blank_check_json, detector_json, detector_tag, detector_verdict, printwindow_grab,
    Img,
};
use crate::{
    cloaked, dwm_rect, enum_child_windows, exe_of_pid, pid_of, win_class, win_text, ELEMENT_CAP,
    MODE_B_NOTE, STALE, UIA_DEPTH_LIMIT, WDA_EXCLUDEFROMCAPTURE,
};
use serde_json::{Map, Value};
use std::collections::hash_map::DefaultHasher;
use std::collections::{HashMap, VecDeque};
use std::hash::{Hash, Hasher};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, Mutex, RwLock, RwLockReadGuard};
use std::time::{Duration, Instant};
use windows_sys::Win32::Foundation::{GetLastError, HWND, RECT};
use windows_sys::Win32::UI::WindowsAndMessaging::*;

/// Filtered list has matches, but this `offset` starts past its last entry.
pub const ELEMENT_PAGE_PAST_END: &str = "page_past_end";

/// The pixel frame one capture samples. Window is the DWM frame bounds
/// (title bar + borders, what PrintWindow and DXGI already produce); Client
/// is the client area only. A capture picks exactly one and names it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CaptureFrame {
    Window,
    Client,
}

impl CaptureFrame {
    pub fn label(self) -> &'static str {
        match self {
            CaptureFrame::Window => "window",
            CaptureFrame::Client => "client",
        }
    }

    /// One typed cause and one next_action for an unknown frame request.
    pub fn parse(value: &str) -> Result<Self, String> {
        match value.to_ascii_lowercase().as_str() {
            "window" => Ok(CaptureFrame::Window),
            "client" => Ok(CaptureFrame::Client),
            _ => Err(format!(
                "error: bad_frame: unknown frame {value:?}; expected window or client. next_action: pass frame=window (default) or frame=client."
            )),
        }
    }
}

/// The screen-pixel rect for one frame: window is the DWM frame, client is the
/// client rect in screen pixels. Both reads are non-mutating.
fn frame_rect_of(hwnd: HWND, frame: CaptureFrame, dwm: &[i32; 4]) -> Result<[i32; 4], String> {
    match frame {
        CaptureFrame::Window => Ok(*dwm),
        CaptureFrame::Client => {
            let c = crate::target::client_rect_screen(hwnd as i64).ok_or_else(|| {
                format!(
                    "error: bad_frame: cannot read the client rect of hwnd={}; next_action: capture frame=window instead.",
                    hwnd as i64
                )
            })?;
            if c[2] <= c[0] || c[3] <= c[1] {
                return Err(format!(
                    "error: bad_frame: empty client rect [{},{},{},{}] of hwnd={}; next_action: capture frame=window instead.",
                    c[0], c[1], c[2], c[3], hwnd as i64
                ));
            }
            Ok([c[0] as i32, c[1] as i32, c[2] as i32, c[3] as i32])
        }
    }
}

pub struct CapOk {
    /// The frame this capture actually sampled, never inferred from the size.
    pub frame: CaptureFrame,
    /// The exact screen-pixel rect sampled for frame.
    pub frame_rect: [i32; 4],
    /// Client rect in screen pixels at capture time, for the origin mapping.
    pub client_rect: [i32; 4],
    pub img: Img,
    pub backend: String,
    pub ms: f64,
    pub print_flags: Option<i64>,
    pub rect_source: String,
    pub rect_delta: [i32; 4],
    pub detector: Map<String, Value>,
    /// W3.4: the blank-frame measurement the capture made, reported on every
    /// success so a partial-black frame is visibly measured, never assumed.
    pub blank_check: Map<String, Value>,
    pub stale: bool,
    /// True when this capture reused the previous frame of the same hwnd at
    /// the same rect, verified by the cheap scanline probe. Never set on a
    /// frame that went through the full stale retry.
    pub reused: bool,
    /// Wall time of the cheap change probe itself, in milliseconds.
    pub probe_ms: f64,
    /// True when the DWM frame rect changed between the pre-capture read and
    /// the final read: `dwm` is then the POST-capture rect, so the mapping
    /// always names a current origin. A pure translation is recaptured once.
    pub moved_during_capture: bool,
    pub dwm: [i32; 4],
    pub hwnd: i64,
    pub pid: u32,
    pub exe: String,
    pub title: String,
    pub cloaked: i64,
    /// Visibility-region occlusion measured on this call, not DWM cloaking.
    pub occluded: crate::cap::Occlusion,
    pub note: Option<String>,
}

fn frame_sig(img: &Img, title: &str, dwm: &[i32; 4]) -> (String, (i32, i32, i32, i32), u64) {
    let mut h = DefaultHasher::new();
    img.px.hash(&mut h);
    (
        title.to_string(),
        (dwm[0], dwm[1], dwm[2], dwm[3]),
        h.finish(),
    )
}

/// A probe-verified frame may be reused for this long. Two seconds covers a
/// burst of consecutive captures (the measured target is the SECOND one) and
/// is short enough that any content drift inside it is caught by the sparse
/// probe plus the full-pixel signature. Later than this, the full retry is
/// mandatory: no freshness claim is made on an old frame.
pub const REUSE_WINDOW_MS: u64 = 2000;
const PROBE_ROWS: usize = 8;
const PROBE_COLS: usize = 24;

#[derive(Clone, Copy)]
struct ReuseMemo {
    probe: u64,
    rect: [i32; 4],
    at: Instant,
}

/// Per-hwnd probe memo. Kept separate from STALE (which lib.rs owns) so the
/// existing stale retry and its test-only reset stay byte-for-byte unchanged.
static REUSE: LazyLock<Mutex<HashMap<i64, ReuseMemo>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

/// Cheap change probe: 8 evenly spaced scanlines times 24 evenly spaced
/// pixels, 192 samples instead of w*h. It is a doubt check, not a replacement
/// for the full signature: reuse also requires the full-pixel signature and
/// the sampled rect to match the previous capture of this hwnd.
fn probe_of(img: &Img) -> u64 {
    let mut h = DefaultHasher::new();
    let w = img.w.max(1) as usize;
    let ht = img.h.max(1) as usize;
    for r in 0..PROBE_ROWS {
        let y = (r * ht / PROBE_ROWS).min(ht - 1);
        for c in 0..PROBE_COLS {
            let x = (c * w / PROBE_COLS).min(w - 1);
            let p = (y * w + x) * 3;
            if p + 2 < img.px.len() {
                img.px[p].hash(&mut h);
                img.px[p + 1].hash(&mut h);
                img.px[p + 2].hash(&mut h);
            }
        }
    }
    h.finish()
}

/// How a post-render DWM rect read relates to the pre-render rect.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RectChange {
    Unchanged,
    /// Same size, different origin: one recapture is safe and cheap.
    Translated,
    /// Size changed: the frame no longer describes the current rect; report
    /// the post rect and flag the capture instead of recapturing.
    Resized,
}

pub(crate) fn classify_rect_change(before: [i32; 4], after: [i32; 4]) -> RectChange {
    if before == after {
        RectChange::Unchanged
    } else if after[2] - after[0] == before[2] - before[0]
        && after[3] - after[1] == before[3] - before[1]
    {
        RectChange::Translated
    } else {
        RectChange::Resized
    }
}

/// The origin a capture reports: the post-capture rect whenever the window
/// moved, so a stale pre-capture origin is never presented as current.
pub(crate) fn reported_rect(before: [i32; 4], after: [i32; 4]) -> [i32; 4] {
    if after == before {
        before
    } else {
        after
    }
}

/// What a post-render TRANSLATION reports. The pixels are at `post` only when
/// the recapture that re-rendered them succeeded; when it failed the image
/// still comes from `before`, so `before` is the rect the caller is told and
/// the failure is named instead of silently pairing a new origin with old
/// pixels (`rect_source` would otherwise describe a rect the image predates).
pub(crate) fn translation_rect(
    before: [i32; 4],
    post: [i32; 4],
    recaptured: bool,
) -> ([i32; 4], Option<String>) {
    if recaptured {
        return (post, None);
    }
    (
        before,
        Some(format!(
            "the window moved during the capture (rendered at [{},{},{},{}], now at \
             [{},{},{},{}]) but the recapture failed, so `source` is the PRE-capture rect the \
             image was rendered at and must not be mapped to the current window position; \
             capture again to get current coordinates",
            before[0], before[1], before[2], before[3], post[0], post[1], post[2], post[3]
        )),
    )
}

/// One PrintWindow frame at `ww`x`wh`, trying PW_RENDERFULLCONTENT then the
/// plain flag. The caller keeps the last error for the fallback/refusal text.
unsafe fn render_frame(hwnd: HWND, ww: i32, wh: i32) -> Result<(Img, u32), String> {
    let mut last_err = String::from("PrintWindow refused");
    for flags in [2u32, 0u32] {
        match printwindow_grab(hwnd, ww, wh, flags) {
            Ok(im) => return Ok((im, flags)),
            Err(e) => last_err = e,
        }
    }
    Err(last_err)
}

/// The typed code for a capture that produced no pixels. `occluded_unavailable`
/// is reserved for a window whose content is genuinely unreachable — fully
/// covered on the visible desktop — and is never emitted for a capture that
/// worked or for a refusal with another cause.
pub(crate) fn capture_failure_code(occlusion: crate::cap::Occlusion) -> &'static str {
    match occlusion {
        crate::cap::Occlusion::Full => "occluded_unavailable",
        _ => "capture_unavailable",
    }
}

/// # Safety
/// `hwnd` must be a live window handle; it is passed to the Win32 window APIs as a raw pointer.
pub unsafe fn capture_window(hwnd: HWND, allow_crop_fallback: bool) -> Result<CapOk, String> {
    capture_window_with_frame(hwnd, allow_crop_fallback, CaptureFrame::Window)
}

/// Capture one explicit frame. The window frame is the default entry point's
/// frame; a caller that needs client pixels asks for them by name and never
/// gets a silently mixed rect.
///
/// # Safety
/// hwnd must be a live window handle; it is passed to the Win32 window APIs as a raw pointer.
pub unsafe fn capture_window_with_frame(
    hwnd: HWND,
    allow_crop_fallback: bool,
    frame: CaptureFrame,
) -> Result<CapOk, String> {
    capture_window_with_frame_opts(hwnd, allow_crop_fallback, frame, false)
}

/// Capture one frame with an explicit blank-frame override. `allow_blank`
/// skips only the detector refusal; every reply still reports the measured
/// blank_check and detector verdict.
///
/// # Safety
/// hwnd must be a live window handle.
pub unsafe fn capture_window_with_frame_opts(
    hwnd: HWND,
    allow_crop_fallback: bool,
    frame: CaptureFrame,
    allow_blank: bool,
) -> Result<CapOk, String> {
    let h = hwnd as i64;
    crate::deadline::bound(
        crate::deadline::Family::Capture,
        "capture_window",
        move || unsafe { capture_window_inner(h as HWND, allow_crop_fallback, frame, allow_blank) },
    )?
}

/// # Safety
/// `hwnd` must be a live window handle; it is passed to the Win32 window APIs as a raw pointer.
unsafe fn capture_window_inner(
    hwnd: HWND,
    allow_crop_fallback: bool,
    frame: CaptureFrame,
    allow_blank: bool,
) -> Result<CapOk, String> {
    let t0 = Instant::now();
    let h = hwnd as i64;
    unsafe {
        if IsWindow(hwnd) == 0 {
            return Err(format!(
                "error: bad_window: hwnd recycled/closed (hwnd={h})"
            ));
        }
    }
    let title = unsafe { win_text(hwnd) };
    if unsafe { IsIconic(hwnd) } != 0 {
        return Err("error: window_minimized: the target window is minimized; capturing it would need a restore, which puppet refuses. Restore it yourself, or capture another window.".to_string());
    }
    let cloak = cloaked(hwnd);
    if cloak != 0 {
        return Err(format!("error: bad_window: cloaked (cloak={cloak})"));
    }
    let (dwm_v, dwm_fb) = dwm_rect(hwnd);
    let mut rect_source = if dwm_fb { "gwr_fallback" } else { "dwm" }.to_string();
    let (gl, gt, gr, gb) = unsafe {
        let mut rc = RECT::default();
        if GetWindowRect(hwnd, &mut rc) != 0 {
            (rc.left, rc.top, rc.right, rc.bottom)
        } else {
            let e = crate::win32_text(GetLastError());
            return Err(format!(
                "error: bad_window: cannot read rect of hwnd={h}: {e}"
            ));
        }
    };
    let mut dwm = [dwm_v[0], dwm_v[1], dwm_v[2], dwm_v[3]];
    let occlusion = crate::cap::occlusion_of(hwnd, dwm);
    let client_rect = crate::target::client_rect_screen(h)
        .map(|c| [c[0] as i32, c[1] as i32, c[2] as i32, c[3] as i32])
        .unwrap_or([0, 0, 0, 0]);
    let mut frame_rect = frame_rect_of(hwnd, frame, &dwm)?;
    let (ww, wh) = (frame_rect[2] - frame_rect[0], frame_rect[3] - frame_rect[1]);
    if ww <= 0 || wh <= 0 {
        return Err("error: bad_window: zero-size".to_string());
    }
    unsafe {
        let mut aff: u32 = 0;
        if GetWindowDisplayAffinity(hwnd, &mut aff) != 0 && aff == WDA_EXCLUDEFROMCAPTURE {
            return Err("error: capture_unavailable: the window is excluded from capture (WDA_EXCLUDEFROMCAPTURE)".to_string());
        }
    }
    let mut img: Option<Img> = None;
    let mut print_flags: Option<u32> = None;
    let mut last_err = String::from("PrintWindow refused");
    for flags in [2u32, 0u32] {
        match printwindow_grab(hwnd, ww, wh, flags) {
            Ok(im) => {
                img = Some(im);
                print_flags = Some(flags);
                break;
            }
            Err(e) => {
                last_err = e;
            }
        }
    }
    if let Some(im) = img {
        if im.w != ww || im.h != wh {
            return Err(format!(
                "error: capture_unavailable: PrintWindow returned {}x{} for a {ww}x{wh} {frame:?} frame; one cause: this backend cannot produce that frame at native size. next_action: request frame=window (the PrintWindow/DXGI frame) or capture a different target.",
                im.w, im.h
            ));
        }
        let verdict = detector_verdict(&im);
        if verdict.rejected && !allow_blank {
            return Err(format!(
                "error: blank_frame: {}: {} frame rejected (blank/black frame)",
                detector_tag(&verdict),
                verdict.reason.clone().unwrap()
            ));
        }
        let mut stale = false;
        let mut sig = frame_sig(&im, &title, &dwm);
        // Cheap probe FIRST: 192 samples, timed. Only a matching full-pixel
        // signature, matching rect and a fresh memo allow the fast path.
        let t_probe = Instant::now();
        let first_probe = probe_of(&im);
        let probe_ms = t_probe.elapsed().as_secs_f64() * 1000.0;
        let memo_ok = REUSE.lock().unwrap().get(&h).is_some_and(|m| {
            m.probe == first_probe
                && m.rect == frame_rect
                && m.at.elapsed() <= Duration::from_millis(REUSE_WINDOW_MS)
        });
        let mut img = im;
        let prev = STALE.lock().unwrap().get(&h).cloned();
        let mut reused = false;
        if let Some(p) = prev {
            if p == sig {
                if memo_ok {
                    // The probe verified this render is identical to the
                    // previous capture of this hwnd at this rect. No 100 ms
                    // sleep, no second render, and no stale claim.
                    reused = true;
                } else {
                    std::thread::sleep(std::time::Duration::from_millis(100));
                    let pf = print_flags.unwrap();
                    match printwindow_grab(hwnd, ww, wh, pf) {
                        Ok(im2) => {
                            let v2 = detector_verdict(&im2);
                            if v2.rejected && !allow_blank {
                                return Err(format!(
                                    "error: blank_frame: {}: {} frame rejected (blank/black frame)",
                                    detector_tag(&v2),
                                    v2.reason.clone().unwrap()
                                ));
                            }
                            img = im2;
                            sig = frame_sig(&img, &title, &dwm);
                            stale = sig == p;
                        }
                        Err(e) => {
                            return Err(format!(
                                "error: capture_unavailable: stale retry failed: {e}"
                            ));
                        }
                    }
                }
            }
        }
        let (post_v, post_fb) = dwm_rect(hwnd);
        let post = [post_v[0], post_v[1], post_v[2], post_v[3]];
        let mut moved = false;
        let mut translation_note: Option<String> = None;
        match classify_rect_change(dwm, post) {
            RectChange::Unchanged => {}
            RectChange::Translated => {
                moved = true;
                let post_frame = frame_rect_of(hwnd, frame, &post)?;
                let (pww, pwh) = (post_frame[2] - post_frame[0], post_frame[3] - post_frame[1]);
                let mut recaptured: Option<([i32; 4], String)> = None;
                if pww > 0 && pwh > 0 {
                    if let Ok((im2, pf2)) = unsafe { render_frame(hwnd, pww, pwh) } {
                        if im2.w == pww
                            && im2.h == pwh
                            && (!detector_verdict(&im2).rejected || allow_blank)
                        {
                            img = im2;
                            print_flags = Some(pf2);
                            let mut rect = post;
                            let mut source =
                                if post_fb { "gwr_fallback" } else { "dwm" }.to_string();
                            let (last_v, last_fb) = dwm_rect(hwnd);
                            let last = [last_v[0], last_v[1], last_v[2], last_v[3]];
                            if last != post {
                                rect = reported_rect(post, last);
                                source = if last_fb { "gwr_fallback" } else { "dwm" }.to_string();
                            }
                            recaptured = Some((rect, source));
                        }
                    }
                }
                match recaptured {
                    Some((rect, source)) => {
                        dwm = rect;
                        rect_source = source;
                    }
                    None => {
                        let (rect, note) = translation_rect(dwm, post, false);
                        dwm = rect;
                        translation_note = note;
                    }
                }
            }
            RectChange::Resized => {
                moved = true;
                dwm = reported_rect(dwm, post);
                rect_source = if post_fb { "gwr_fallback" } else { "dwm" }.to_string();
            }
        }
        let rect_delta = [dwm[0] - gl, dwm[1] - gt, dwm[2] - gr, dwm[3] - gb];
        frame_rect = frame_rect_of(hwnd, frame, &dwm).unwrap_or(frame_rect);
        sig = frame_sig(&img, &title, &dwm);
        {
            let mut st = STALE.lock().unwrap();
            if st.len() > 64 {
                st.clear();
            }
            st.insert(h, sig);
        }
        {
            let mut m = REUSE.lock().unwrap();
            if m.len() > 64 {
                m.clear();
            }
            m.insert(
                h,
                ReuseMemo {
                    probe: probe_of(&img),
                    rect: frame_rect,
                    at: Instant::now(),
                },
            );
        }
        let ms = t0.elapsed().as_secs_f64() * 1000.0;
        let pid = pid_of(hwnd);
        let _fg = unsafe { GetForegroundWindow() == hwnd };
        return Ok(CapOk {
            frame,
            frame_rect,
            client_rect,
            img,
            backend: "printwindow".to_string(),
            ms,
            print_flags: print_flags.map(|f| f as i64),
            rect_source,
            rect_delta,
            detector: detector_json(&verdict),
            blank_check: blank_check_json(verdict.max_channel),
            stale,
            reused,
            probe_ms,
            moved_during_capture: moved,
            dwm,
            hwnd: h,
            pid,
            exe: exe_of_pid(pid),
            title,
            cloaked: cloak,
            occluded: occlusion,
            note: Some({
                let base = match translation_note {
                    Some(n) => format!("{n} {MODE_B_NOTE}"),
                    None => MODE_B_NOTE.to_string(),
                };
                if allow_blank && verdict.rejected {
                    format!("blank_frame override: allow_blank:true returned a frame the detector rejected; blank_check reports the measurement. {base}")
                } else {
                    base
                }
            }),
        });
    }
    let fg = unsafe { GetForegroundWindow() == hwnd };
    if allow_crop_fallback && fg {
        match bitblt_grab(frame_rect[0], frame_rect[1], ww, wh) {
            Ok(crop) => {
                let verdict = detector_verdict(&crop);
                if verdict.rejected && !allow_blank {
                    return Err(format!(
                        "error: blank_frame: {}: {} frame rejected (blank/black frame)",
                        detector_tag(&verdict),
                        verdict.reason.clone().unwrap()
                    ));
                }
                let (crop_v, crop_fb) = dwm_rect(hwnd);
                let crop_post = [crop_v[0], crop_v[1], crop_v[2], crop_v[3]];
                let crop_moved = crop_post != dwm;
                let crop_dwm = reported_rect(dwm, crop_post);
                let crop_frame = frame_rect_of(hwnd, frame, &crop_dwm).unwrap_or(frame_rect);
                let crop_delta = [
                    crop_dwm[0] - gl,
                    crop_dwm[1] - gt,
                    crop_dwm[2] - gr,
                    crop_dwm[3] - gb,
                ];
                let crop_source = if crop_fb { "gwr_fallback" } else { "dwm" }.to_string();
                let ms = t0.elapsed().as_secs_f64() * 1000.0;
                let pid = pid_of(hwnd);
                return Ok(CapOk {
                    frame,
                    frame_rect: crop_frame,
                    client_rect,
                    img: crop,
                    backend: "desktop-crop:gdi".to_string(),
                    ms,
                    print_flags: None,
                    rect_source: crop_source,
                    rect_delta: crop_delta,
                    detector: detector_json(&verdict),
                    blank_check: blank_check_json(verdict.max_channel),
                    stale: false,
                    reused: false,
                    probe_ms: 0.0,
                    moved_during_capture: crop_moved,
                    dwm: crop_dwm,
                    hwnd: h,
                    pid,
                    exe: exe_of_pid(pid),
                    title,
                    cloaked: cloak,
                    occluded: occlusion,
                    note: Some({
                        let base = format!(
                            "PrintWindow refused ({last_err}); foreground-only desktop crop to dwm_rect. {MODE_B_NOTE}"
                        );
                        if allow_blank && verdict.rejected {
                            format!("blank_frame override: allow_blank:true returned a frame the detector rejected; blank_check reports the measurement. {base}")
                        } else {
                            base
                        }
                    }),
                });
            }
            Err(e) => {
                let code = capture_failure_code(occlusion);
                return Err(format!(
                    "error: {code}: crop fallback failed ({e}); occlusion={occlusion:?}"
                ));
            }
        }
    }
    let code = capture_failure_code(occlusion);
    let why = format!("PrintWindow refused ({last_err})");
    Err(format!(
        "error: {code}: PrintWindow refused ({why}); refusing an occlusion-prone desktop crop (the window is not foreground, or allow_crop_fallback is false). Capture without activation does not fall back to the foreground. occlusion={occlusion:?}. {MODE_B_NOTE}"
    ))
}

fn role_of_class(cls: &str) -> &str {
    match cls {
        "Button" => "Button",
        "Edit" => "Edit",
        "Static" => "Text",
        "ComboBox" => "ComboBox",
        "ListBox" => "List",
        "SysListView32" => "List",
        "SysTreeView32" => "Tree",
        "SysTabControl32" => "Tab",
        "msctls_statusbar32" => "StatusBar",
        "msctls_progress32" => "ProgressBar",
        "msctls_trackbar32" => "Slider",
        "ScrollBar" => "ScrollBar",
        "" => "Unknown",
        c => c,
    }
}

/// One page of the element walk: entries plus the legacy truncated flag
/// plus the next-page offset (Some only when more accepted entries remain
/// past the returned page).
type ElementPage = (Vec<Map<String, Value>>, bool, Option<usize>);

fn win32_element_walk(hwnd: HWND, offset: usize, cap: usize) -> Result<ElementPage, String> {
    let kids = enum_child_windows(hwnd)?;
    let mut pager = crate::uia::Pager::new(offset, cap);
    let mut entries: Vec<Map<String, Value>> = Vec::new();
    for (i, h) in kids.iter().enumerate() {
        let name = unsafe { win_text(*h) };
        let cls = unsafe { win_class(*h) };
        let cid = unsafe { GetDlgCtrlID(*h) };
        let aid = if cid > 0 {
            cid.to_string()
        } else {
            String::new()
        };
        let inv = cls == "Button";
        match pager.observe(!name.is_empty() || !aid.is_empty() || inv) {
            crate::uia::PageAction::Collect => {
                let role = role_of_class(&cls).to_string();
                let rect = unsafe {
                    let mut rc = RECT::default();
                    if GetWindowRect(*h, &mut rc) != 0 {
                        vec![
                            rc.left as i64,
                            rc.top as i64,
                            (rc.right - rc.left) as i64,
                            (rc.bottom - rc.top) as i64,
                        ]
                    } else {
                        vec![0, 0, 0, 0]
                    }
                };
                let mut e = Map::new();
                e.insert("win".to_string(), Value::from(hwnd as i64));
                e.insert("role".to_string(), Value::from(role.clone()));
                e.insert("name".to_string(), Value::from(name.clone()));
                e.insert("auto_id".to_string(), Value::from(aid.clone()));
                e.insert("rect".to_string(), Value::from(rect.clone()));
                e.insert(
                    "offscreen".to_string(),
                    Value::from(rect[2] <= 0 || rect[3] <= 0),
                );
                e.insert("invokable".to_string(), Value::from(inv));
                e.insert("path".to_string(), Value::from(i.to_string()));
                e.insert("hwnd".to_string(), Value::from(*h as i64));
                e.insert(
                    "ref".to_string(),
                    Value::from(format!("{}.{i}", hwnd as i64)),
                );
                e.insert(
                    "fp".to_string(),
                    Value::from(element_fp(
                        &role,
                        &name,
                        &aid,
                        inv,
                        [rect[0], rect[1], rect[2], rect[3]],
                    )),
                );
                entries.push(e);
            }
            crate::uia::PageAction::Stop => break,
            crate::uia::PageAction::Skip => {}
        }
    }
    let truncated = pager.truncated;
    let next_offset = pager.next_offset();
    Ok((entries, truncated, next_offset))
}

fn win32_element_list(hwnd: HWND, offset: usize) -> Result<ElementPage, String> {
    win32_element_walk(hwnd, offset, ELEMENT_CAP)
}

#[derive(Clone)]
pub struct ElementModel {
    pub entries: Vec<Map<String, Value>>,
    pub truncated: bool,
    pub backend: String,
    pub detail: Map<String, Value>,
    pub next_offset: Option<usize>,
}

/// Per-element fingerprint: FNV-1a 64 over role/name/auto_id/invokable,
/// the entry rect, and the window-geometry generation, rendered as 16
/// lowercase hex digits. Deliberately NOT DefaultHasher (random seed per
/// process). A resize or move changes rects and bumps the geometry
/// generation, so a pre-resize fp refuses stale_ref after resize while a
/// same-geometry fp still validates. Text and control state never
/// participate. The path is the enumeration address, never identity.
pub static WINDOW_GEOMETRY_GENERATION: AtomicU64 = AtomicU64::new(0);

pub fn bump_window_geometry_generation() -> u64 {
    WINDOW_GEOMETRY_GENERATION.fetch_add(1, Ordering::Relaxed) + 1
}

pub fn window_geometry_generation() -> u64 {
    WINDOW_GEOMETRY_GENERATION.load(Ordering::Relaxed)
}

pub fn element_fp(
    role: &str,
    name: &str,
    auto_id: &str,
    invokable: bool,
    rect: [i64; 4],
) -> String {
    element_fp_geo(
        role,
        name,
        auto_id,
        invokable,
        rect,
        window_geometry_generation(),
    )
}

pub fn element_fp_geo(
    role: &str,
    name: &str,
    auto_id: &str,
    invokable: bool,
    rect: [i64; 4],
    geom_gen: u64,
) -> String {
    let s = format!(
        "{role}\0{name}\0{auto_id}\0{invokable}\0{},{},{},{}\0{geom_gen}",
        rect[0], rect[1], rect[2], rect[3]
    );
    let mut h: u64 = 0xcbf29ce484222325;
    for b in s.bytes() {
        h ^= b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    format!("{h:016x}")
}

pub fn rect4_of(entry: &Map<String, Value>) -> [i64; 4] {
    let g = |i: usize| {
        entry
            .get("rect")
            .and_then(Value::as_array)
            .and_then(|a| a.get(i))
            .and_then(Value::as_i64)
            .unwrap_or(0)
    };
    [g(0), g(1), g(2), g(3)]
}

pub const ELEMENT_TEXT_CAP: usize = 4000;

/// Cap element text at `ELEMENT_TEXT_CAP` chars, reporting truncation.
/// Char-based (matches the documented "4000 chars" contract).
pub fn cap_text(s: &str) -> (String, bool) {
    if s.chars().count() <= ELEMENT_TEXT_CAP {
        (s.to_string(), false)
    } else {
        (s.chars().take(ELEMENT_TEXT_CAP).collect(), true)
    }
}

/// FNV-1a 64 over the walked entry shape (role/name/auto_id/rect/invokable/
/// offscreen), 16 lowercase hex digits. Advisory freshness signal over data
/// already walked: no new UIA walk, and expect_fp semantics are unchanged.
pub fn tree_hash(entries: &[Map<String, Value>]) -> String {
    let mut h: u64 = 0xcbf29ce484222325;
    let mut feed = |s: &str| {
        for b in s.bytes() {
            h ^= b as u64;
            h = h.wrapping_mul(0x100000001b3);
        }
        h ^= 0;
        h = h.wrapping_mul(0x100000001b3);
    };
    for e in entries {
        feed(entry_text(e, "role"));
        feed(entry_text(e, "name"));
        feed(entry_text(e, "auto_id"));
        let rect = e.get("rect").map(|v| v.to_string()).unwrap_or_default();
        feed(&rect);
        feed(
            if e.get("invokable").and_then(Value::as_bool).unwrap_or(false) {
                "1"
            } else {
                "0"
            },
        );
        feed(
            if e.get("offscreen").and_then(Value::as_bool).unwrap_or(false) {
                "1"
            } else {
                "0"
            },
        );
    }
    format!("{h:016x}")
}

/// Monotonic element-tree generation. Incremented on every fresh stamped
/// walk and on retire_snapshots (this process's tree mutation). A memo hit
/// keeps the generation of the walk that stored it.
pub static ELEMENT_GENERATION: AtomicU64 = AtomicU64::new(0);

pub fn next_element_generation() -> u64 {
    ELEMENT_GENERATION.fetch_add(1, Ordering::Relaxed) + 1
}

/// Stamp a freshly walked model with its generation and tree hash. Both
/// also ride in detail so elements_object surfaces them with no serve change.
pub fn stamp_model(mut model: ElementModel) -> ElementModel {
    let generation = next_element_generation();
    let hash = tree_hash(&model.entries);
    model
        .detail
        .insert("generation".to_string(), Value::from(generation));
    model
        .detail
        .insert("tree_hash".to_string(), Value::from(hash));
    model
}

fn entry_text<'a>(entry: &'a Map<String, Value>, field: &str) -> &'a str {
    entry.get(field).and_then(Value::as_str).unwrap_or("")
}

/// Ordinals count only earlier entries with the same fp in the same walk, so
/// identical controls get distinct keys without changing fp itself.
pub fn element_keys(entries: &[Map<String, Value>]) -> Vec<String> {
    let mut seen: HashMap<String, usize> = HashMap::new();
    entries
        .iter()
        .map(|entry| {
            let fp = entry_text(entry, "fp");
            let ordinal = seen.entry(fp.to_string()).or_insert(0);
            let key = format!("{fp}#{ordinal}");
            *ordinal += 1;
            key
        })
        .collect()
}

pub fn attach_element_keys(entries: &mut [Map<String, Value>]) {
    let keys = element_keys(entries);
    for (entry, key) in entries.iter_mut().zip(keys) {
        entry.insert("key".to_string(), Value::from(key));
    }
}

/// One filter predicate shared by the walk-time filter and its vector form.
/// An omitted or empty string is no filter: callers pass "" for "unset".
pub fn entry_matches(entry: &Map<String, Value>, query: Option<&str>, role: Option<&str>) -> bool {
    let query = query.filter(|s| !s.is_empty()).map(str::to_lowercase);
    let role = role.filter(|s| !s.is_empty()).map(str::to_lowercase);
    query.as_ref().is_none_or(|q| {
        entry_text(entry, "name").to_lowercase().contains(q)
            || entry_text(entry, "auto_id").to_lowercase().contains(q)
    }) && role
        .as_ref()
        .is_none_or(|r| entry_text(entry, "role").to_lowercase() == *r)
}

pub fn split_role_prefix(s: &str) -> (Option<&str>, &str) {
    let t = s.trim_start();
    if t.len() < 5 || !t.as_bytes()[..5].eq_ignore_ascii_case(b"role:") {
        return (None, s);
    }
    let rest = &t[5..];
    match rest.find(';') {
        Some(p) => (Some(rest[..p].trim()), rest[p + 1..].trim_start()),
        None => (Some(rest.trim()), ""),
    }
}

pub fn filter_element_entries(
    entries: Vec<Map<String, Value>>,
    query: Option<&str>,
    role: Option<&str>,
) -> Vec<Map<String, Value>> {
    if query.is_none_or(|s| s.is_empty()) && role.is_none_or(|s| s.is_empty()) {
        return entries;
    }
    entries
        .into_iter()
        .filter(|entry| entry_matches(entry, query, role))
        .collect()
}

pub fn element_model(hwnd: HWND, max_depth: i64, offset: usize) -> ElementModel {
    stamp_model(element_model_walk(hwnd, max_depth, offset))
}

fn element_model_walk(hwnd: HWND, max_depth: i64, offset: usize) -> ElementModel {
    let uia_avail = crate::uia::uia_available();
    let mut uia_error: Option<String> = None;
    match crate::uia::uia_element_list(hwnd, max_depth, offset) {
        Ok((entries, trunc, dcapped, next)) => {
            if !entries.is_empty() {
                let mut detail = Map::new();
                detail.insert("uia_available".to_string(), Value::from(true));
                detail.insert("uia_error".to_string(), Value::Null);
                detail.insert("fallback".to_string(), Value::Null);
                detail.insert("empty".to_string(), Value::from(false));
                detail.insert("depth_capped".to_string(), Value::from(dcapped));
                detail.insert("depth_limit".to_string(), Value::from(max_depth));
                return ElementModel {
                    entries,
                    truncated: trunc,
                    backend: "uia".to_string(),
                    detail,
                    next_offset: next,
                };
            }
            let _ = dcapped;
        }
        Err(e) => {
            uia_error = Some(e);
        }
    }
    let mut detail = Map::new();
    detail.insert("uia_available".to_string(), Value::from(uia_avail));
    detail.insert(
        "uia_error".to_string(),
        uia_error.clone().map(Value::from).unwrap_or(Value::Null),
    );
    detail.insert("fallback".to_string(), Value::from("win32"));
    detail.insert("depth_capped".to_string(), Value::from(false));
    detail.insert("depth_limit".to_string(), Value::from(max_depth));
    match win32_element_list(hwnd, offset) {
        Err(e) => {
            detail.insert("empty".to_string(), Value::from(true));
            detail.insert(
                "empty_reason".to_string(),
                Value::from(format!("win32 fallback failed: {e}")),
            );
            ElementModel {
                entries: vec![],
                truncated: false,
                backend: "win32".to_string(),
                detail,
                next_offset: None,
            }
        }
        Ok((entries, trunc, next)) => {
            if entries.is_empty() {
                let reason = format!(
                    "UIA yielded no entries{} and the win32 fallback found no children",
                    uia_error.map(|s| format!(" ({s})")).unwrap_or_default()
                );
                detail.insert("empty".to_string(), Value::from(true));
                detail.insert("empty_reason".to_string(), Value::from(reason));
                ElementModel {
                    entries: vec![],
                    truncated: trunc,
                    backend: "win32".to_string(),
                    detail,
                    next_offset: next,
                }
            } else {
                detail.insert("empty".to_string(), Value::from(false));
                ElementModel {
                    entries,
                    truncated: trunc,
                    backend: "win32".to_string(),
                    detail,
                    next_offset: next,
                }
            }
        }
    }
}

/// One uncapped UIA walk, then the Win32 fallback when it yields nothing.
/// Filtered discovery pages this result in memory: re-calling `element_model`
/// per 200-entry page would revisit every tree node for each page.
fn all_elements_model(hwnd: HWND, max_depth: i64) -> ElementModel {
    stamp_model(all_elements_model_walk(hwnd, max_depth))
}

fn all_elements_model_walk(hwnd: HWND, max_depth: i64) -> ElementModel {
    let uia_avail = crate::uia::uia_available();
    let mut uia_error: Option<String> = None;
    match crate::uia::uia_element_walk_all(hwnd, max_depth) {
        Ok((entries, truncated, dcapped)) if !entries.is_empty() => {
            let mut detail = Map::new();
            detail.insert("uia_available".to_string(), Value::from(true));
            detail.insert("uia_error".to_string(), Value::Null);
            detail.insert("fallback".to_string(), Value::Null);
            detail.insert("empty".to_string(), Value::from(false));
            detail.insert("depth_capped".to_string(), Value::from(dcapped));
            detail.insert("depth_limit".to_string(), Value::from(max_depth));
            return ElementModel {
                entries,
                truncated,
                backend: "uia".to_string(),
                detail,
                next_offset: None,
            };
        }
        Ok((_, _, dcapped)) => {
            let _ = dcapped;
        }
        Err(e) => uia_error = Some(e),
    }
    let mut detail = Map::new();
    detail.insert("uia_available".to_string(), Value::from(uia_avail));
    detail.insert(
        "uia_error".to_string(),
        uia_error.clone().map(Value::from).unwrap_or(Value::Null),
    );
    detail.insert("fallback".to_string(), Value::from("win32"));
    detail.insert("depth_capped".to_string(), Value::from(false));
    detail.insert("depth_limit".to_string(), Value::from(max_depth));
    match win32_element_walk(hwnd, 0, usize::MAX) {
        Err(e) => {
            detail.insert("empty".to_string(), Value::from(true));
            detail.insert(
                "empty_reason".to_string(),
                Value::from(format!("win32 fallback failed: {e}")),
            );
            ElementModel {
                entries: vec![],
                truncated: false,
                backend: "win32".to_string(),
                detail,
                next_offset: None,
            }
        }
        Ok((entries, truncated, _)) if entries.is_empty() => {
            let reason = format!(
                "UIA yielded no entries{} and the win32 fallback found no children",
                uia_error.map(|s| format!(" ({s})")).unwrap_or_default()
            );
            detail.insert("empty".to_string(), Value::from(true));
            detail.insert("empty_reason".to_string(), Value::from(reason));
            ElementModel {
                entries: vec![],
                truncated,
                backend: "win32".to_string(),
                detail,
                next_offset: None,
            }
        }
        Ok((entries, truncated, _)) => {
            detail.insert("empty".to_string(), Value::from(false));
            ElementModel {
                entries,
                truncated,
                backend: "win32".to_string(),
                detail,
                next_offset: None,
            }
        }
    }
}

/// Page an in-memory entry list. `next_offset` is the first entry of the
/// following page, or None when no entry remains past this one.
pub fn page_entries(
    entries: Vec<Map<String, Value>>,
    offset: usize,
) -> (Vec<Map<String, Value>>, Option<usize>) {
    let total = entries.len();
    let page = entries.into_iter().skip(offset).take(ELEMENT_CAP).collect();
    let next = (total > offset.saturating_add(ELEMENT_CAP)).then_some(offset + ELEMENT_CAP);
    (page, next)
}

/// Filter after one walk and before the 200-entry page. A match on a later
/// raw page stays discoverable; no match is `no_matching_elements` and an
/// offset past the filtered end is `page_past_end`, neither of which means
/// "the window has no controls".
pub fn element_model_matching(
    hwnd: HWND,
    max_depth: i64,
    offset: usize,
    query: Option<&str>,
    role: Option<&str>,
) -> ElementModel {
    let mut model = all_elements_model(hwnd, max_depth);
    let raw_count = model.entries.len();
    model.entries = filter_element_entries(std::mem::take(&mut model.entries), query, role);
    let total = model.entries.len();
    let (entries, next_offset) = page_entries(std::mem::take(&mut model.entries), offset);
    model.entries = entries;
    model.next_offset = next_offset;
    model.truncated = model.truncated || next_offset.is_some();
    if raw_count > 0 && total == 0 {
        model
            .detail
            .insert("no_matching_elements".to_string(), Value::from(true));
        model.detail.insert("empty".to_string(), Value::from(true));
        model.detail.insert(
            "empty_reason".to_string(),
            Value::from("no_matching_elements"),
        );
    } else {
        model
            .detail
            .insert("empty".to_string(), Value::from(model.entries.is_empty()));
        if total > 0 && model.entries.is_empty() {
            model
                .detail
                .insert("page_past_end".to_string(), Value::from(true));
            model.detail.insert(
                "empty_reason".to_string(),
                Value::from(ELEMENT_PAGE_PAST_END),
            );
        }
    }
    model
}
/// Process-wide mutation generation. A completed `do` increments it, which
/// retires every read snapshot issued under the previous generation.
pub static MUTATION_GENERATION: AtomicU64 = AtomicU64::new(0);

/// Process-wide monotonic snapshot ids. Ids are never reused in one process.
static SNAPSHOT_SEQ: AtomicU64 = AtomicU64::new(0);

/// Bound on simultaneous stored read snapshots; the oldest is evicted first.
const MEMO_CAP: usize = 4;
/// Eviction-only TTL default. An unexpired entry says nothing about tree currency.
const MEMO_EVICT_AFTER_MS_DEFAULT: u64 = 30000;

/// MEMO_EVICT_AFTER_MS override, deadline.rs pattern: trim, parse u64, fall back
/// to the 30000ms default on absent/invalid/zero. Read per lookup/store.
fn parse_memo_evict_ms(raw: Option<&str>) -> Duration {
    match raw.map(str::trim).and_then(|s| s.parse::<u64>().ok()) {
        Some(ms) if ms > 0 => Duration::from_millis(ms),
        _ => Duration::from_millis(MEMO_EVICT_AFTER_MS_DEFAULT),
    }
}

fn memo_evict_after() -> Duration {
    parse_memo_evict_ms(std::env::var("MEMO_EVICT_AFTER_MS").ok().as_deref())
}

struct MemoEntry {
    id: u64,
    hwnd: i64,
    max_depth: i64,
    generation: u64,
    stored: Instant,
    /// The whole uncapped walk, shared with read leases. Filters and paging
    /// are applied per read without deep-cloning the memo on a hit.
    model: Arc<ElementModel>,
}

static READ_MEMO: LazyLock<Mutex<VecDeque<MemoEntry>>> =
    LazyLock::new(|| Mutex::new(VecDeque::new()));

fn memo_lock() -> std::sync::MutexGuard<'static, VecDeque<MemoEntry>> {
    READ_MEMO.lock().unwrap_or_else(|e| e.into_inner())
}

/// Shared read gate held from snapshot resolution until the reply is built.
/// `retire_snapshots` takes it exclusively, so a `do` cannot advance the
/// generation or clear the memo under a served reply. Reads share the gate.
static REPLY_GATE: RwLock<()> = RwLock::new(());

/// Lease returned by `read_model`. The caller keeps it alive until the reply
/// body exists; dropping it releases the shared gate for a pending retire.
pub struct ReadLease(#[allow(dead_code)] RwLockReadGuard<'static, ()>);

/// Retire every stored snapshot. Called after a `do` has run; a timed-out
/// walk never stores an entry, so it has nothing to retire.
pub fn retire_snapshots() {
    // Exclusive gate: wait for every in-flight read reply before retiring.
    let _gate = REPLY_GATE.write().unwrap_or_else(|e| e.into_inner());
    MUTATION_GENERATION.fetch_add(1, Ordering::Relaxed);
    ELEMENT_GENERATION.fetch_add(1, Ordering::Relaxed);
    memo_lock().clear();
    walk_cache_lock().clear();
}

struct WalkCacheEntry {
    hwnd: i64,
    max_depth: i64,
    mutation: u64,
    geom: u64,
    stored: Instant,
    model: Arc<ElementModel>,
}

static WALK_CACHE: LazyLock<Mutex<VecDeque<WalkCacheEntry>>> =
    LazyLock::new(|| Mutex::new(VecDeque::new()));

fn walk_cache_lock() -> std::sync::MutexGuard<'static, VecDeque<WalkCacheEntry>> {
    WALK_CACHE.lock().unwrap_or_else(|e| e.into_inner())
}

pub fn invalidate_walk_cache() {
    walk_cache_lock().clear();
}

pub fn cached_model(hwnd: HWND, max_depth: i64) -> Arc<ElementModel> {
    let key_mutation = MUTATION_GENERATION.load(Ordering::Relaxed);
    let key_geom = window_geometry_generation();
    {
        let mut cache = walk_cache_lock();
        cache.retain(|e| e.stored.elapsed() < memo_evict_after());
        if let Some(pos) = cache.iter().position(|e| {
            e.hwnd == hwnd as i64
                && e.max_depth == max_depth
                && e.mutation == key_mutation
                && e.geom == key_geom
        }) {
            cache[pos].stored = Instant::now();
            let hit = cache.remove(pos).expect("position came from iter");
            let model = Arc::clone(&hit.model);
            cache.push_back(hit);
            return model;
        }
    }
    let model = Arc::new(all_elements_model(hwnd, max_depth));
    if !has_walk_error(&model) {
        let mut cache = walk_cache_lock();
        cache.retain(|e| e.stored.elapsed() < memo_evict_after());
        while cache.len() >= 8 {
            cache.pop_front();
        }
        cache.push_back(WalkCacheEntry {
            hwnd: hwnd as i64,
            max_depth,
            mutation: key_mutation,
            geom: key_geom,
            stored: Instant::now(),
            model: Arc::clone(&model),
        });
    }
    model
}

pub fn fresh_model(hwnd: HWND, max_depth: i64) -> ElementModel {
    all_elements_model(hwnd, max_depth)
}

pub fn refresh_model(hwnd: HWND, max_depth: i64) -> Arc<ElementModel> {
    {
        let mut cache = walk_cache_lock();
        cache.retain(|e| !(e.hwnd == hwnd as i64 && e.max_depth == max_depth));
    }
    cached_model(hwnd, max_depth)
}

fn memo_lookup(id: u64, hwnd: i64, max_depth: i64, generation: u64) -> Option<Arc<ElementModel>> {
    let mut memo = memo_lock();
    // Expiry only removes memory. It is never a freshness condition.
    memo.retain(|s| s.stored.elapsed() < memo_evict_after());
    let pos = memo.iter().position(|s| {
        s.id == id && s.hwnd == hwnd && s.max_depth == max_depth && s.generation == generation
    })?;
    // A hit refreshes recency: TTL runs from last use, and the entry moves
    // to the back so a hot id is not evicted by insertion order.
    memo[pos].stored = Instant::now();
    let hit = memo.remove(pos).expect("position came from iter");
    let model = Arc::clone(&hit.model);
    memo.push_back(hit);
    Some(model)
}

fn memo_store(hwnd: i64, max_depth: i64, generation: u64, model: Arc<ElementModel>) -> u64 {
    let mut memo = memo_lock();
    memo.retain(|s| s.stored.elapsed() < memo_evict_after());
    while memo.len() >= MEMO_CAP {
        memo.pop_front();
    }
    let id = SNAPSHOT_SEQ.fetch_add(1, Ordering::Relaxed) + 1;
    memo.push_back(MemoEntry {
        id,
        hwnd,
        max_depth,
        generation,
        stored: Instant::now(),
        model,
    });
    id
}

/// A walk error is never stored as a snapshot. UIA errors (including
/// `uia_timeout`) set `uia_error`; a failed Win32 fallback leaves that null
/// but sets `empty_reason` to the `win32 fallback failed` prefix. Both mean
/// the model build failed, so neither may back a reusable id.
fn has_walk_error(model: &ElementModel) -> bool {
    model.detail.get("uia_error").is_some_and(|v| !v.is_null())
        || model
            .detail
            .get("empty_reason")
            .and_then(Value::as_str)
            .is_some_and(|s| s.starts_with("win32 fallback failed"))
}

/// Store a successful model and issue its reusable id. A failed build
/// issues 0 and leaves the memo untouched; the next successful build is
/// free to store. This is the single store decision, so it is testable
/// without forcing an OS-level UIA or Win32 failure.
fn store_snapshot(hwnd: i64, max_depth: i64, generation: u64, model: Arc<ElementModel>) -> u64 {
    if has_walk_error(&model) {
        return 0;
    }
    memo_store(hwnd, max_depth, generation, model)
}

/// Apply the per-call view to one whole-tree model. Filter, page and key
/// attachment stay in the same order as the unpinned paths, so `fp#ordinal`
/// is byte-for-byte identical to a fresh walk of the same tree.
fn view_model(
    whole: &ElementModel,
    offset: usize,
    query: Option<&str>,
    role: Option<&str>,
) -> ElementModel {
    let filtering = query.is_some_and(|s| !s.is_empty()) || role.is_some_and(|s| !s.is_empty());
    let raw_count = whole.entries.len();
    let mut entries = whole.entries.clone();
    if filtering {
        entries = filter_element_entries(entries, query, role);
    }
    let total = entries.len();
    let (entries, next_offset) = page_entries(entries, offset);
    let mut model = ElementModel {
        entries,
        truncated: whole.truncated,
        backend: whole.backend.clone(),
        detail: whole.detail.clone(),
        next_offset,
    };
    // Unfiltered reads must match `element_model` byte-for-byte: its pager
    // sets `truncated` when a full 200-entry page is collected, while
    // `next_offset` needs an accepted entry past that page. A whole-tree
    // walk has no page cap, so reproduce both flags here.
    model.truncated = if filtering {
        model.truncated || next_offset.is_some()
    } else {
        model.truncated || total >= offset.saturating_add(ELEMENT_CAP)
    };
    if filtering && raw_count > 0 && total == 0 {
        model
            .detail
            .insert("no_matching_elements".to_string(), Value::from(true));
        model.detail.insert("empty".to_string(), Value::from(true));
        model.detail.insert(
            "empty_reason".to_string(),
            Value::from("no_matching_elements"),
        );
    } else {
        model
            .detail
            .insert("empty".to_string(), Value::from(model.entries.is_empty()));
        if filtering && total > 0 && model.entries.is_empty() {
            model
                .detail
                .insert("page_past_end".to_string(), Value::from(true));
            model.detail.insert(
                "empty_reason".to_string(),
                Value::from(ELEMENT_PAGE_PAST_END),
            );
        } else if !filtering && total > 0 && model.entries.is_empty() {
            // Match `element_model`: a failed UIA walk adds its error suffix
            // to the reason the Win32 fallback then reported.
            let suffix = whole
                .detail
                .get("uia_error")
                .and_then(Value::as_str)
                .map(|e| format!(" ({e})"))
                .unwrap_or_default();
            model.detail.insert(
                "empty_reason".to_string(),
                Value::from(format!(
                    "UIA yielded no entries{suffix} and the win32 fallback found no children"
                )),
            );
        }
    }
    model
}

/// Read-path locator with an explicitly pinned snapshot. Omit `snapshot_id`
/// and the call always walks fresh; callers needing live text must omit it.
/// A hit accepts two conditions: the caller named an id issued for this hwnd
/// and depth, and this process's mutation generation still matches. The shared
/// read lease is held from resolution until the caller builds the reply, so a
/// `do` cannot retire the generation beneath a served hit. Acceptance is not
/// proof of tree currency: external edits, typing, animation, background
/// updates and another process's `do` are invisible. `query`, `role` and
/// `offset` are view parameters, never key fields. A failed build issues id
/// 0; a hit echoes the accepted id.
pub fn read_model(
    hwnd: HWND,
    max_depth: i64,
    offset: usize,
    query: Option<&str>,
    role: Option<&str>,
    snapshot_id: Option<u64>,
) -> (ElementModel, u64, ReadLease) {
    // One shared read gate for the whole resolution-to-reply window. A retire
    // takes the write gate, so generation cannot advance while this lease is
    // alive. Reads share the gate and never queue behind one another.
    let lease = ReadLease(REPLY_GATE.read().unwrap_or_else(|e| e.into_inner()));
    let generation = MUTATION_GENERATION.load(Ordering::Relaxed);
    if let Some(id) = snapshot_id {
        if let Some(whole) = memo_lookup(id, hwnd as i64, max_depth, generation) {
            return (view_model(&whole, offset, query, role), id, lease);
        }
    }
    let whole = cached_model(hwnd, max_depth);
    let model = view_model(&whole, offset, query, role);
    let id = store_snapshot(hwnd as i64, max_depth, generation, whole);
    (model, id, lease)
}
/// Compact default per-entry shape for the standalone `elements` tool:
/// everything except the raw `win` (and `hwnd` on the Win32 fallback)
/// identifiers, which `detail=true` retains.
pub const COMPACT_ELEMENT_KEYS: [&str; 10] = [
    "ref",
    "role",
    "name",
    "auto_id",
    "rect",
    "offscreen",
    "invokable",
    "path",
    "fp",
    "key",
];

/// Project one full walk entry to the compact default shape.
pub fn compact_entry(e: &Map<String, Value>) -> Map<String, Value> {
    let mut m = Map::new();
    for k in COMPACT_ELEMENT_KEYS {
        if let Some(v) = e.get(k) {
            m.insert(k.to_string(), v.clone());
        }
    }
    m
}

/// Assemble the top-level elements object. `elements_block` (screenshot
/// path) and the standalone `elements` tool both build through here, so
/// the two stay the same top-level object by construction; only the
/// entries slice differs (full walk entries vs compact projections).
/// `next_offset` is the paging continuation (integer) or null when no
/// more controls remain past the returned page.
pub fn elements_object(
    backend: &str,
    truncated: bool,
    entries: Vec<Value>,
    detail: &Map<String, Value>,
    next_offset: Option<usize>,
) -> Map<String, Value> {
    let fallback_hash = {
        let objs: Vec<Map<String, Value>> = entries
            .iter()
            .filter_map(Value::as_object)
            .cloned()
            .collect();
        tree_hash(&objs)
    };
    let mut o = Map::new();
    o.insert("backend".to_string(), Value::from(backend));
    o.insert("truncated".to_string(), Value::from(truncated));
    o.insert("rect_space".to_string(), Value::from("screen"));
    o.insert("elements".to_string(), Value::from(entries));
    o.insert(
        "uia_available".to_string(),
        detail.get("uia_available").cloned().unwrap_or(Value::Null),
    );
    o.insert(
        "uia_error".to_string(),
        detail.get("uia_error").cloned().unwrap_or(Value::Null),
    );
    o.insert(
        "fallback".to_string(),
        detail.get("fallback").cloned().unwrap_or(Value::Null),
    );
    o.insert(
        "empty".to_string(),
        detail.get("empty").cloned().unwrap_or(Value::from(false)),
    );
    if detail.get("empty") == Some(&Value::from(true)) {
        if let Some(r) = detail.get("empty_reason") {
            o.insert("empty_reason".to_string(), r.clone());
        }
    }
    o.insert(
        "depth_capped".to_string(),
        detail
            .get("depth_capped")
            .cloned()
            .unwrap_or(Value::from(false)),
    );
    o.insert(
        "depth_limit".to_string(),
        detail.get("depth_limit").cloned().unwrap_or(Value::from(8)),
    );
    o.insert(
        "generation".to_string(),
        detail.get("generation").cloned().unwrap_or(Value::from(0)),
    );
    o.insert(
        "tree_hash".to_string(),
        detail
            .get("tree_hash")
            .cloned()
            .unwrap_or_else(|| Value::from(fallback_hash.clone())),
    );
    o.insert(
        "next_offset".to_string(),
        next_offset
            .map(|n| Value::from(n as i64))
            .unwrap_or(Value::Null),
    );
    o
}

pub fn elements_block(hwnd: HWND) -> String {
    let m = element_model(hwnd, UIA_DEPTH_LIMIT, 0);
    let entries: Vec<Value> = m.entries.into_iter().map(Value::Object).collect();
    let o = elements_object(&m.backend, m.truncated, entries, &m.detail, m.next_offset);
    crate::py_dumps_compact(&Value::Object(o))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn blank_refusal_is_explicitly_overridable_on_the_real_path() {
        let src = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/src/shot.rs"))
            .expect("shot.rs readable");
        let guards = src.matches("rejected && !allow_blank").count();
        assert!(
            guards >= 3,
            "every detector refusal must carry the override guard, got {guards}"
        );
        assert!(
            src.contains("pub unsafe fn capture_window_with_frame_opts("),
            "the override entry point must be published"
        );
    }
    /// The typed code is earned by a fully covered window only. A partial
    /// cover, a clear window and an unreadable signal keep the generic code;
    /// a capture that worked never reaches this decision at all.
    #[test]
    fn occluded_unavailable_is_only_for_unreachable_content() {
        use crate::cap::Occlusion;
        assert_eq!(
            capture_failure_code(Occlusion::Full),
            "occluded_unavailable"
        );
        assert_eq!(
            capture_failure_code(Occlusion::Partial),
            "capture_unavailable"
        );
        assert_eq!(
            capture_failure_code(Occlusion::Unoccluded),
            "capture_unavailable"
        );
        assert_eq!(
            capture_failure_code(Occlusion::Unknown),
            "capture_unavailable"
        );
    }

    /// A full Win32-fallback-style entry, keyed exactly as
    /// `win32_element_list` builds one (`win` + `hwnd` identifiers plus
    /// the shared `ref`/role/name/auto_id/rect/invokable/path fields).
    fn full_win32_entry() -> Map<String, Value> {
        let mut e = Map::new();
        e.insert("win".to_string(), Value::from(199210));
        e.insert("role".to_string(), Value::from("Button"));
        e.insert("name".to_string(), Value::from("OK"));
        e.insert("auto_id".to_string(), Value::from("2"));
        e.insert(
            "rect".to_string(),
            Value::from(vec![
                Value::from(10),
                Value::from(20),
                Value::from(80),
                Value::from(24),
            ]),
        );
        e.insert("invokable".to_string(), Value::from(true));
        e.insert("offscreen".to_string(), Value::from(false));
        e.insert("path".to_string(), Value::from("3"));
        e.insert("hwnd".to_string(), Value::from(199340));
        e.insert("ref".to_string(), Value::from("199210.3"));
        let fp = element_fp("Button", "OK", "2", true, [10, 20, 80, 24]);
        e.insert("fp".to_string(), Value::from(fp.clone()));
        e.insert("key".to_string(), Value::from(format!("{fp}#0")));
        e
    }

    fn test_detail(empty: bool) -> Map<String, Value> {
        let mut d = Map::new();
        d.insert("uia_available".to_string(), Value::from(false));
        d.insert(
            "uia_error".to_string(),
            Value::from("UIA unavailable in test"),
        );
        d.insert("fallback".to_string(), Value::from("win32"));
        d.insert("empty".to_string(), Value::from(empty));
        if empty {
            d.insert(
                "empty_reason".to_string(),
                Value::from("UIA yielded no entries and the win32 fallback found no children"),
            );
        }
        d.insert("depth_capped".to_string(), Value::from(false));
        d.insert("depth_limit".to_string(), Value::from(8));
        d
    }

    #[test]
    fn compact_entry_carries_documented_keys_only() {
        let full = full_win32_entry();
        let c = compact_entry(&full);
        let keys: Vec<&str> = c.keys().map(|k| k.as_str()).collect();
        assert_eq!(
            keys,
            vec![
                "ref",
                "role",
                "name",
                "auto_id",
                "rect",
                "offscreen",
                "invokable",
                "path",
                "fp",
                "key"
            ],
            "compact default must carry exactly the documented keys, got: {keys:?}"
        );
        assert!(!c.contains_key("win"), "compact must omit win");
        assert!(!c.contains_key("hwnd"), "compact must omit hwnd");
    }

    #[test]
    fn split_role_prefix_only_leading_role_colon() {
        assert_eq!(split_role_prefix("name:OK"), (None, "name:OK"));
        assert_eq!(
            split_role_prefix("name:role:Edit"),
            (None, "name:role:Edit")
        );
        assert_eq!(
            split_role_prefix("rolex:Edit;name:OK"),
            (None, "rolex:Edit;name:OK")
        );
        assert_eq!(
            split_role_prefix("role:Edit;name:OK"),
            (Some("Edit"), "name:OK")
        );
        assert_eq!(split_role_prefix("ROLE:Edit"), (Some("Edit"), ""));
        assert_eq!(
            split_role_prefix("role:Edit;name:café"),
            (Some("Edit"), "name:café")
        );
    }

    fn synthetic_entry(role: &str, name: &str, aid: &str, path: &str) -> Map<String, Value> {
        let fp = element_fp(role, name, aid, true, [0, 0, 0, 0]);
        let mut e = Map::new();
        e.insert("ref".to_string(), Value::from(format!("42.{path}")));
        e.insert("role".to_string(), Value::from(role));
        e.insert("name".to_string(), Value::from(name));
        e.insert("auto_id".to_string(), Value::from(aid));
        e.insert("path".to_string(), Value::from(path));
        e.insert("fp".to_string(), Value::from(fp));
        e
    }

    fn paths(entries: &[Map<String, Value>]) -> Vec<&str> {
        entries.iter().map(|e| entry_text(e, "path")).collect()
    }

    #[test]
    fn page_entries_pages_the_200_entry_boundary_in_memory() {
        let entries: Vec<Map<String, Value>> = (0..250)
            .map(|i| synthetic_entry("Button", &format!("OK{i}"), "", &i.to_string()))
            .collect();
        let (first, next) = page_entries(entries.clone(), 0);
        assert_eq!(first.len(), 200, "first page is the full cap");
        assert_eq!(
            next,
            Some(200),
            "next_offset is the first entry of page two"
        );
        assert_eq!(entry_text(&first[0], "name"), "OK0");
        assert_eq!(entry_text(&first[199], "name"), "OK199");
        let (second, next) = page_entries(entries.clone(), 200);
        assert_eq!(second.len(), 50, "the boundary page holds the remainder");
        assert_eq!(next, None, "no page follows a short boundary page");
        assert_eq!(entry_text(&second[0], "name"), "OK200");
        let (past, next) = page_entries(entries, 250);
        assert!(past.is_empty(), "an offset at the end returns no entries");
        assert_eq!(next, None, "no continuation past the last entry");
    }

    #[test]
    fn element_keys_distinguish_duplicate_fingerprints() {
        let _g = crate::fixture::desktop();
        let entries = vec![
            synthetic_entry("Button", "OK", "", "0"),
            synthetic_entry("Edit", "", "100", "1"),
            synthetic_entry("Button", "OK", "", "2"),
        ];
        let fp = entry_text(&entries[0], "fp").to_string();
        assert_eq!(
            entry_text(&entries[2], "fp"),
            fp.as_str(),
            "duplicate synthetic entries must share one fp"
        );
        let keys = element_keys(&entries);
        assert_eq!(keys[0], format!("{fp}#0"));
        assert_eq!(keys[2], format!("{fp}#1"));
        let unique: std::collections::HashSet<&str> = keys.iter().map(String::as_str).collect();
        assert_eq!(
            unique.len(),
            entries.len(),
            "every key must be unique, got: {keys:?}"
        );
        assert_eq!(
            keys,
            element_keys(&entries),
            "the same walk order must produce the same keys"
        );
    }

    #[test]
    fn attach_element_keys_leaves_existing_fields_untouched() {
        let mut entries = vec![
            synthetic_entry("Button", "OK", "", "0"),
            synthetic_entry("Button", "OK", "", "2"),
        ];
        let before: Vec<Map<String, Value>> = entries.clone();
        attach_element_keys(&mut entries);
        for (entry, original) in entries.iter().zip(before.iter()) {
            for (field, value) in original {
                assert_eq!(
                    entry.get(field),
                    Some(value),
                    "{field} changed while attaching key"
                );
            }
        }
        assert_ne!(
            entry_text(&entries[0], "key"),
            entry_text(&entries[1], "key")
        );
    }

    #[test]
    fn filter_element_entries_without_arguments_is_identity() {
        let entries = vec![
            synthetic_entry("Button", "OK", "", "0"),
            synthetic_entry("Edit", "", "100", "1"),
        ];
        assert_eq!(
            filter_element_entries(entries.clone(), None, None),
            entries,
            "omitting both filters must return the walk unchanged"
        );
    }

    #[test]
    fn filter_element_entries_query_matches_name_and_auto_id_case_insensitively() {
        let entries = vec![
            synthetic_entry("Button", "OK", "", "0"),
            synthetic_entry("Edit", "", "EditBox100", "1"),
            synthetic_entry("Static", "Cancel", "999", "2"),
        ];
        assert_eq!(
            paths(&filter_element_entries(entries.clone(), Some("oK"), None)),
            vec!["0"]
        );
        assert_eq!(
            paths(&filter_element_entries(
                entries.clone(),
                Some("editbox"),
                None
            )),
            vec!["1"]
        );
        assert!(filter_element_entries(entries, Some("nothing"), None).is_empty());
    }

    #[test]
    fn filter_element_entries_role_matches_control_type_case_insensitively() {
        let entries = vec![
            synthetic_entry("Button", "OK", "", "0"),
            synthetic_entry("Edit", "", "100", "1"),
        ];
        assert_eq!(
            paths(&filter_element_entries(entries.clone(), None, Some("eDiT"))),
            vec!["1"]
        );
        assert!(
            filter_element_entries(entries, None, Some("edi")).is_empty(),
            "role must match the whole control type, not a substring"
        );
    }

    #[test]
    fn filter_element_entries_combines_query_and_role() {
        let entries = vec![
            synthetic_entry("Button", "OK", "", "0"),
            synthetic_entry("Button", "Cancel", "", "1"),
            synthetic_entry("Edit", "OK", "100", "2"),
        ];
        assert_eq!(
            paths(&filter_element_entries(entries, Some("ok"), Some("Button"))),
            vec!["0"]
        );
    }
    #[test]
    fn filter_element_entries_treats_empty_strings_as_no_filter() {
        let entries = vec![
            synthetic_entry("Button", "OK", "", "0"),
            synthetic_entry("Edit", "", "100", "1"),
        ];
        for (query, role) in [(Some(""), None), (None, Some("")), (Some(""), Some(""))] {
            assert_eq!(
                filter_element_entries(entries.clone(), query, role),
                entries,
                "empty query/role must mean no filter: {query:?} {role:?}"
            );
        }
    }

    #[test]
    fn element_fp_stable_and_identity_sensitive() {
        let a = element_fp("Button", "OK", "2", true, [10, 20, 80, 24]);
        assert_eq!(a.len(), 16, "fp is 16 hex chars, got: {a}");
        assert_eq!(a, element_fp("Button", "OK", "2", true, [10, 20, 80, 24]));
        assert_ne!(
            a,
            element_fp("Button", "Cancel", "2", true, [10, 20, 80, 24]),
            "name is identity"
        );
        assert_ne!(
            a,
            element_fp("Edit", "OK", "2", true, [10, 20, 80, 24]),
            "role is identity"
        );
        assert_ne!(
            a,
            element_fp("Button", "OK", "3", true, [10, 20, 80, 24]),
            "auto_id is identity"
        );
        assert_ne!(
            a,
            element_fp("Button", "OK", "2", false, [10, 20, 80, 24]),
            "invokable is identity"
        );
    }

    #[test]
    fn element_fp_binds_geometry_and_generation() {
        let before = element_fp_geo("Button", "OK", "2", true, [10, 20, 80, 24], 7);
        assert_ne!(
            before,
            element_fp_geo("Button", "OK", "2", true, [510, 320, 80, 24], 7),
            "moved rect must change fp"
        );
        assert_ne!(
            before,
            element_fp_geo("Button", "OK", "2", true, [10, 20, 800, 240], 7),
            "resized rect must change fp"
        );
        assert_ne!(
            before,
            element_fp_geo("Button", "OK", "2", true, [10, 20, 80, 24], 8),
            "geometry generation bump must change fp"
        );
        assert_eq!(
            before,
            element_fp_geo("Button", "OK", "2", true, [10, 20, 80, 24], 7),
            "same geometry and generation must validate"
        );
        assert_eq!(
            element_fp("Button", "OK", "2", true, [10, 20, 80, 24]),
            element_fp("Button", "OK", "2", true, [10, 20, 80, 24])
        );
        let e = full_win32_entry();
        assert_eq!(
            e.get("fp").and_then(|v| v.as_str()),
            Some(element_fp("Button", "OK", "2", true, [10, 20, 80, 24]).as_str()),
            "walk stores the production fp"
        );
    }

    #[test]
    fn element_fp_changes_with_name() {
        assert_ne!(
            element_fp("Button", "OK", "2", true, [10, 20, 80, 24]),
            element_fp("Button", "Cancel", "2", true, [10, 20, 80, 24]),
            "a changed name must re-hash"
        );
    }

    #[test]
    fn rect_change_classifies_translation_and_resize() {
        let pre = [100, 200, 900, 800];
        assert_eq!(classify_rect_change(pre, pre), RectChange::Unchanged);
        assert_eq!(
            classify_rect_change(pre, [140, 260, 940, 860]),
            RectChange::Translated
        );
        assert_eq!(
            classify_rect_change(pre, [100, 200, 1000, 800]),
            RectChange::Resized
        );
        assert_eq!(
            classify_rect_change(pre, [100, 200, 900, 760]),
            RectChange::Resized
        );
    }

    #[test]
    fn reported_rect_is_the_post_capture_rect_when_the_window_moved() {
        let pre = [100, 200, 900, 800];
        let translated = [140, 260, 940, 860];
        assert_eq!(reported_rect(pre, translated), translated);
        assert_ne!(
            reported_rect(pre, translated),
            pre,
            "a stale pre-capture origin must never be reported as current"
        );
        let resized = [100, 200, 1100, 900];
        assert_eq!(reported_rect(pre, resized), resized);
        assert_eq!(
            reported_rect(pre, pre),
            pre,
            "an unmoved window reports its one rect"
        );
    }

    /// Honesty rule: a translation is only adopted when the recapture that
    /// re-rendered the pixels succeeded. When it failed the image still comes
    /// from the pre-capture rect, so that rect is what must be reported (with
    /// a note) - reporting the post rect would pair new coordinates with old
    /// pixels and make `rect_source` describe a frame the image predates.
    #[test]
    fn translation_rect_keeps_the_pre_capture_origin_when_the_recapture_failed() {
        let pre = [100, 200, 900, 800];
        let post = [140, 260, 940, 860];
        assert_eq!(translation_rect(pre, post, true), (post, None));
        let (rect, note) = translation_rect(pre, post, false);
        assert_eq!(
            rect, pre,
            "a failed recapture must not report an origin the image predates"
        );
        let note = note.expect("a failed recapture must say so");
        assert!(note.contains("recapture failed"), "{note}");
        assert!(note.contains("PRE-capture rect"), "{note}");
        assert!(note.contains("[100,200,900,800]"), "{note}");
        assert!(note.contains("[140,260,940,860]"), "{note}");
    }

    #[test]
    fn live_stationary_capture_reports_the_current_rect() {
        if std::env::var("PUPPET_LIVE_DESKTOP").as_deref() != Ok("1") {
            println!(
                "SKIP live_stationary_capture_reports_the_current_rect: set PUPPET_LIVE_DESKTOP=1 to run (needs an interactive Windows session)"
            );
            return;
        }
        let _g = crate::fixture::desktop();
        let f = crate::fixture::Fixture::private();
        let cap = unsafe { capture_window(f.hwnd(), false) }.expect("fixture captures");
        assert!(
            !cap.moved_during_capture,
            "a stationary window must not be flagged moved_during_capture"
        );
        let (now, _) = dwm_rect(f.hwnd());
        assert_eq!(
            cap.dwm.to_vec(),
            now,
            "the reported rect must be the post-capture rect"
        );
    }

    #[test]
    fn element_fp_changes_with_invokable() {
        assert_ne!(
            element_fp("Button", "OK", "2", true, [10, 20, 80, 24]),
            element_fp("Button", "OK", "2", false, [10, 20, 80, 24]),
            "a changed invokable must re-hash"
        );
    }

    #[test]
    fn cap_text_bounds_and_flag() {
        let (s, t) = cap_text("");
        assert_eq!((s.as_str(), t), ("", false));
        let (s, t) = cap_text("hello");
        assert_eq!((s.as_str(), t), ("hello", false));
        let exact: String = "x".repeat(ELEMENT_TEXT_CAP);
        let (s, t) = cap_text(&exact);
        assert_eq!((s, t), (exact, false));
        let long: String = "y".repeat(ELEMENT_TEXT_CAP + 1);
        let (s, t) = cap_text(&long);
        assert_eq!(s.chars().count(), ELEMENT_TEXT_CAP);
        assert!(t, "over-cap text must set the truncated flag");
    }

    #[test]
    fn element_fp_excludes_text() {
        let mut e = full_win32_entry();
        let fp_of = |e: &Map<String, Value>| {
            element_fp(
                entry_text(e, "role"),
                entry_text(e, "name"),
                entry_text(e, "auto_id"),
                e.get("invokable").and_then(Value::as_bool).unwrap_or(false),
                rect4_of(e),
            )
        };
        let before = fp_of(&e);
        assert_eq!(
            e.get("fp").and_then(|v| v.as_str()),
            Some(before.as_str()),
            "fixture entry carries the production fp"
        );
        e.insert("text".to_string(), Value::from("hello"));
        e.insert("text_truncated".to_string(), Value::from(false));
        assert_eq!(before, fp_of(&e), "text must not participate in fp");
    }

    #[test]
    fn element_fp_same_control_across_rewalks() {
        let _g = crate::fixture::desktop();
        let f = crate::fixture::Fixture::private();
        let first = element_model(f.hwnd(), UIA_DEPTH_LIMIT, 0);
        let second = element_model(f.hwnd(), UIA_DEPTH_LIMIT, 0);
        let fp_of = |m: &ElementModel| {
            m.entries
                .iter()
                .find(|e| {
                    e.get("role").and_then(|v| v.as_str()) == Some("Button")
                        && e.get("name").and_then(|v| v.as_str()) == Some("OK")
                })
                .and_then(|e| e.get("fp").cloned())
        };
        let a = fp_of(&first).expect("first walk lists the OK button");
        let b = fp_of(&second).expect("second walk lists the OK button");
        assert_eq!(a, b, "same control must carry the same fp across walks");
    }

    #[test]
    fn detail_entry_retains_win_and_hwnd() {
        let full = full_win32_entry();
        assert_eq!(full.get("win").and_then(|v| v.as_i64()), Some(199210));
        assert_eq!(full.get("hwnd").and_then(|v| v.as_i64()), Some(199340));
        assert_eq!(
            full.get("ref").and_then(|v| v.as_str()),
            Some("199210.3"),
            "detail keeps ref as a per-enumeration correlation token"
        );
    }

    #[test]
    fn top_level_key_set_matches_screenshot_block_shape() {
        let entries = vec![Value::Object(compact_entry(&full_win32_entry()))];
        let o = elements_object("win32", false, entries, &test_detail(false), None);
        let keys: Vec<&str> = o.keys().map(|k| k.as_str()).collect();
        assert_eq!(
            keys,
            vec![
                "backend",
                "truncated",
                "rect_space",
                "elements",
                "uia_available",
                "uia_error",
                "fallback",
                "empty",
                "depth_capped",
                "depth_limit",
                "generation",
                "tree_hash",
                "next_offset",
            ],
            "top-level keys must match the documented elements object, got: {keys:?}"
        );
        assert!(
            !o.contains_key("empty_reason"),
            "empty_reason appears only when empty:true"
        );
        let o_empty = elements_object("win32", false, vec![], &test_detail(true), None);
        assert!(
            o_empty.contains_key("empty_reason"),
            "empty:true must carry empty_reason"
        );
        assert_eq!(
            o_empty.get("next_offset"),
            Some(&Value::Null),
            "no next page without entries or offset"
        );
    }

    #[test]
    fn next_offset_round_trips_through_envelope() {
        let entries = vec![Value::Object(compact_entry(&full_win32_entry()))];
        let o = elements_object("win32", true, entries, &test_detail(false), Some(200));
        assert_eq!(
            o.get("next_offset"),
            Some(&Value::from(200)),
            "next_offset carries the offset of the next page"
        );
        assert_eq!(
            o.get("truncated"),
            Some(&Value::from(true)),
            "a capped page stays truncated"
        );
    }

    #[test]
    fn win32_offset_skips_leading_controls() {
        let _g = crate::fixture::desktop();
        let f = crate::fixture::Fixture::private();
        let (all, _, next_all) =
            win32_element_list(f.hwnd(), 0).expect("fixture window enumerates");
        assert_eq!(all.len(), 10, "fixture exposes ten accepted controls");
        assert_eq!(next_all, None);
        let (page, trunc, next) =
            win32_element_list(f.hwnd(), 1).expect("fixture window enumerates");
        assert_eq!(page.len(), 9, "offset 1 skips the first control");
        assert!(!trunc);
        assert_eq!(next, None, "short tail has no next page");
        assert_eq!(page.len(), 9, "offset 1 skips the first control");
        assert!(!trunc);
        assert_eq!(next, None, "short tail has no next page");
        let paths_of = |es: &[Map<String, Value>]| {
            es.iter()
                .map(|e| {
                    e.get("path")
                        .and_then(|v| v.as_str())
                        .unwrap_or("?")
                        .to_string()
                })
                .collect::<Vec<_>>()
        };
        assert_eq!(
            paths_of(&page),
            paths_of(&all[1..]),
            "page 2 must be the tail of page 1"
        );
        let (empty, _, next_empty) =
            win32_element_list(f.hwnd(), 99).expect("fixture window enumerates");
        assert!(empty.is_empty());
        assert_eq!(next_empty, None);
    }

    #[test]
    fn element_fp_is_identity_and_never_state() {
        let fp_of = |e: &Map<String, Value>| {
            element_fp(
                entry_text(e, "role"),
                entry_text(e, "name"),
                entry_text(e, "auto_id"),
                e.get("invokable").and_then(Value::as_bool).unwrap_or(false),
                rect4_of(e),
            )
        };
        let entry = |rect: [i64; 4], path: &str, text: &str| {
            let mut e = Map::new();
            e.insert("role".to_string(), Value::from("Button"));
            e.insert("name".to_string(), Value::from("OK"));
            e.insert("auto_id".to_string(), Value::from("101"));
            e.insert("invokable".to_string(), Value::from(true));
            e.insert(
                "rect".to_string(),
                Value::from(rect.iter().map(|v| Value::from(*v)).collect::<Vec<_>>()),
            );
            e.insert("path".to_string(), Value::from(path));
            e.insert("text".to_string(), Value::from(text));
            e
        };
        let base = fp_of(&entry([10, 10, 80, 24], "0/1", ""));
        assert_ne!(
            fp_of(&entry([400, 900, 4, 4], "0/1", "")),
            base,
            "rect participates in fp: a moved control is stale"
        );
        assert_eq!(
            fp_of(&entry([10, 10, 80, 24], "0/7", "")),
            base,
            "path must never participate in fp"
        );
        assert_eq!(
            fp_of(&entry([10, 10, 80, 24], "0/1", "the button text changed")),
            base,
            "text must never participate in fp"
        );
        for (role, name, auto_id, invokable) in [
            ("Edit", "OK", "101", true),
            ("Button", "Cancel", "101", true),
            ("Button", "OK", "102", true),
            ("Button", "OK", "101", false),
        ] {
            assert_ne!(
                element_fp(role, name, auto_id, invokable, [10, 10, 80, 24]),
                base,
                "({role}, {name}, {auto_id}, {invokable}) must differ"
            );
        }
    }

    #[test]
    fn memo_evict_ms_parses_env_with_30000_default() {
        assert_eq!(parse_memo_evict_ms(None), Duration::from_millis(30000));
        assert_eq!(
            parse_memo_evict_ms(Some(" 5000 ")),
            Duration::from_millis(5000)
        );
        assert_eq!(
            parse_memo_evict_ms(Some("junk")),
            Duration::from_millis(30000)
        );
        assert_eq!(parse_memo_evict_ms(Some("0")), Duration::from_millis(30000));
        assert_eq!(
            memo_evict_after(),
            parse_memo_evict_ms(std::env::var("MEMO_EVICT_AFTER_MS").ok().as_deref())
        );
    }

    #[test]
    fn snapshot_pin_survives_cadence_within_generation() {
        let _g = crate::fixture::desktop();
        let f = crate::fixture::Fixture::private();
        let (m1, id1, _l1) = read_model(f.hwnd(), UIA_DEPTH_LIMIT, 0, None, None, None);
        assert!(id1 > 0, "first read issues a snapshot id");
        drop(_l1);
        std::thread::sleep(Duration::from_millis(2100));
        let (m2, id2, _l2) = read_model(f.hwnd(), UIA_DEPTH_LIMIT, 0, None, None, Some(id1));
        assert_eq!(
            id2, id1,
            "pin must survive the 2100ms cadence within one generation"
        );
        assert_eq!(
            m2.detail.get("generation"),
            m1.detail.get("generation"),
            "pin hit keeps the storing generation"
        );
        drop(_l2);
        retire_snapshots();
        let (_m3, id3, _l3) = read_model(f.hwnd(), UIA_DEPTH_LIMIT, 0, None, None, Some(id1));
        assert_ne!(id3, id1, "generation change must invalidate the pin");
    }

    #[test]
    fn tree_hash_tracks_rect_and_name_but_generation_increments_per_stamp() {
        let mut a = synthetic_entry("Button", "OK", "1", "0");
        a.insert("rect".to_string(), Value::from(vec![1, 2, 3, 4]));
        let mut b = a.clone();
        assert_eq!(
            tree_hash(std::slice::from_ref(&a)),
            tree_hash(std::slice::from_ref(&b))
        );
        b.insert("rect".to_string(), Value::from(vec![9, 2, 3, 4]));
        assert_ne!(
            tree_hash(std::slice::from_ref(&a)),
            tree_hash(std::slice::from_ref(&b)),
            "a moved control must change the tree hash"
        );
        let mut c = a.clone();
        c.insert("name".to_string(), Value::from("Cancel"));
        assert_ne!(
            tree_hash(std::slice::from_ref(&a)),
            tree_hash(std::slice::from_ref(&c))
        );
        let mk = || ElementModel {
            entries: vec![a.clone()],
            truncated: false,
            backend: "uia".to_string(),
            detail: Map::new(),
            next_offset: None,
        };
        let m1 = stamp_model(mk());
        let g1 = m1
            .detail
            .get("generation")
            .and_then(Value::as_u64)
            .expect("generation stamped");
        let m2 = stamp_model(mk());
        let g2 = m2
            .detail
            .get("generation")
            .and_then(Value::as_u64)
            .expect("generation stamped");
        assert!(
            g2 > g1,
            "each fresh stamp must advance generation: {g1} -> {g2}"
        );
        assert_eq!(
            m1.detail.get("tree_hash"),
            m2.detail.get("tree_hash"),
            "same walked entries, same hash"
        );
        let o = elements_object(
            "uia",
            false,
            vec![Value::Object(a.clone())],
            &m1.detail,
            None,
        );
        assert_eq!(o.get("generation").and_then(Value::as_u64), Some(g1));
        assert!(o
            .get("tree_hash")
            .and_then(Value::as_str)
            .is_some_and(|s| s.len() == 16));
    }

    #[test]
    fn failed_win32_fallback_stores_nothing_and_the_next_build_stores() {
        // The failed branch leaves uia_error null and sets empty_reason to
        // the win32 prefix. It must be classified as a failed build.
        let mut failed = ElementModel {
            entries: vec![],
            truncated: false,
            backend: "win32".to_string(),
            detail: Map::new(),
            next_offset: None,
        };
        failed.detail.insert("uia_error".to_string(), Value::Null);
        failed.detail.insert("empty".to_string(), Value::from(true));
        failed.detail.insert(
            "empty_reason".to_string(),
            Value::from("win32 fallback failed: access denied"),
        );
        assert!(has_walk_error(&failed));
        let gen = u64::MAX - 7;
        assert_eq!(
            store_snapshot(99991, 1, gen, Arc::new(failed)),
            0,
            "a failed build issues no reusable id"
        );
        assert!(
            memo_lock().iter().all(|s| s.generation != gen),
            "a failed build must store no snapshot under this generation"
        );

        let mut good = ElementModel {
            entries: vec![full_win32_entry()],
            truncated: false,
            backend: "win32".to_string(),
            detail: test_detail(false),
            next_offset: None,
        };
        good.detail.insert("uia_error".to_string(), Value::Null);
        let id = store_snapshot(99991, 1, gen, Arc::new(good));
        assert!(id > 0, "the next successful build must issue an id");
        assert!(
            memo_lookup(id, 99991, 1, gen).is_some(),
            "the next build must store a reusable snapshot"
        );
    }

    #[test]
    fn unfiltered_view_keeps_the_legacy_pager_flags_at_199_200_and_201() {
        for (count, truncated, next_offset) in [
            (199usize, false, None),
            (200, true, None),
            (201, true, Some(200usize)),
        ] {
            let whole = ElementModel {
                entries: (0..count)
                    .map(|i| synthetic_entry("Button", &format!("OK{i}"), "", &i.to_string()))
                    .collect(),
                truncated: false,
                backend: "uia".to_string(),
                detail: Map::new(),
                next_offset: None,
            };
            let model = view_model(&whole, 0, None, None);
            assert_eq!(model.entries.len(), count.min(ELEMENT_CAP), "count {count}");
            assert_eq!(model.truncated, truncated, "truncated at {count}");
            assert_eq!(model.next_offset, next_offset, "next_offset at {count}");
        }
        let whole = ElementModel {
            entries: vec![synthetic_entry("Button", "OK", "", "0")],
            truncated: false,
            backend: "uia".to_string(),
            detail: Map::new(),
            next_offset: None,
        };
        let past = view_model(&whole, 200, None, None);
        assert!(past.entries.is_empty(), "offset past the end is empty");
        assert_eq!(
            past.detail.get("empty_reason").and_then(Value::as_str),
            Some("UIA yielded no entries and the win32 fallback found no children"),
            "an unfiltered past-end page must keep the legacy reason"
        );

        // On a UIA-error path the legacy reason carries the error suffix.
        let mut errored = ElementModel {
            entries: vec![synthetic_entry("Button", "OK", "", "0")],
            truncated: false,
            backend: "win32".to_string(),
            detail: Map::new(),
            next_offset: None,
        };
        errored
            .detail
            .insert("uia_error".to_string(), Value::from("uia failed"));
        let past_err = view_model(&errored, 200, None, None);
        assert_eq!(
            past_err.detail.get("empty_reason").and_then(Value::as_str),
            Some("UIA yielded no entries (uia failed) and the win32 fallback found no children"),
            "the past-end reason must carry the UIA error suffix"
        );
    }
}
