use crate::target::{TargetError, TargetLock, TargetSpec};
use crate::{cand_public, candidates, py_repr_str, py_round_half_even, py_round_n, Cand};
use serde_json::{Map, Value};
use windows_sys::Win32::Foundation::{HWND, POINT};
use windows_sys::Win32::Graphics::Gdi::{
    BitBlt, CreateCompatibleBitmap, CreateCompatibleDC, DeleteDC, DeleteObject, GetDIBits,
    SelectObject, BITMAPINFO, BITMAPINFOHEADER, DIB_RGB_COLORS, SRCCOPY,
};
use windows_sys::Win32::UI::WindowsAndMessaging::*;

type Resolve = (
    Option<HWND>,
    Option<String>,
    Option<Vec<Map<String, Value>>>,
);

fn pubc_json(pubc: &[Map<String, Value>]) -> String {
    crate::py_dumps(&Value::Array(
        pubc.iter().cloned().map(Value::Object).collect(),
    ))
}

pub fn resolve_selector(sel: &str) -> Resolve {
    let (kind, val) = crate::parse_selector(sel);
    match kind.as_str() {
        "hwnd" => match crate::parse_int_loose(&val) {
            None => (
                None,
                Some(format!("bad_window: bad hwnd {}", py_repr_str(&val))),
                None,
            ),
            Some(h) => unsafe {
                let hwnd: HWND = h as HWND;
                if IsWindow(hwnd) != 0 {
                    (Some(hwnd), None, None)
                } else {
                    (
                        None,
                        Some(format!("bad_window: hwnd recycled/closed (hwnd={h})")),
                        None,
                    )
                }
            },
        },
        "pid" => match crate::parse_int_loose(&val) {
            None => (
                None,
                Some(format!("bad_window: bad pid {}", py_repr_str(&val))),
                None,
            ),
            Some(want) => {
                let cands = candidates();
                let hits: Vec<&Cand> = cands.iter().filter(|c| c.pid as i64 == want).collect();
                if hits.is_empty() {
                    (
                        None,
                        Some(format!("bad_window: no window with pid={want}")),
                        None,
                    )
                } else if hits.len() > 1 {
                    let pubc: Vec<Map<String, Value>> =
                        hits.iter().map(|c| cand_public(c)).collect();
                    let err = format!(
                        "ambiguous_window: {} windows share pid={want}: {}",
                        hits.len(),
                        pubc_json(&pubc)
                    );
                    (None, Some(err), Some(pubc))
                } else {
                    (Some(hits[0].hwnd), None, None)
                }
            }
        },
        "exe" => {
            if val.is_empty() {
                return (
                    None,
                    Some("bad_window: empty exe: selector".to_string()),
                    None,
                );
            }
            let want = crate::exe_stem(&val);
            let cands = candidates();
            let hits: Vec<&Cand> = cands
                .iter()
                .filter(|c| crate::exe_stem(&c.exe) == want)
                .collect();
            if hits.is_empty() {
                (
                    None,
                    Some(format!(
                        "bad_window: no window with exe={}",
                        py_repr_str(&val)
                    )),
                    None,
                )
            } else if hits.len() > 1 {
                let pubc: Vec<Map<String, Value>> = hits.iter().map(|c| cand_public(c)).collect();
                let err = format!(
                    "ambiguous_window: {} windows share exe={}: {}",
                    hits.len(),
                    py_repr_str(&val),
                    pubc_json(&pubc)
                );
                (None, Some(err), Some(pubc))
            } else {
                (Some(hits[0].hwnd), None, None)
            }
        }
        "title" => {
            if val.is_empty() {
                return (
                    None,
                    Some("bad_window: empty title: selector".to_string()),
                    None,
                );
            }
            let needle = val.to_lowercase();
            let cands = candidates();
            let hits: Vec<&Cand> = cands
                .iter()
                .filter(|c| c.title.to_lowercase().contains(&needle))
                .collect();
            if hits.is_empty() {
                (
                    None,
                    Some(format!("bad_window: no window matching title \"{val}\"")),
                    None,
                )
            } else if hits.len() > 1 {
                let pubc: Vec<Map<String, Value>> = hits.iter().map(|c| cand_public(c)).collect();
                let err = format!(
                    "ambiguous_window: {} windows match title \"{val}\": {}",
                    hits.len(),
                    pubc_json(&pubc)
                );
                (None, Some(err), Some(pubc))
            } else {
                (Some(hits[0].hwnd), None, None)
            }
        }
        "class" => {
            if val.is_empty() {
                return (
                    None,
                    Some("bad_window: empty class: selector".to_string()),
                    None,
                );
            }
            let needle = val.to_lowercase();
            let cands = candidates();
            let hits: Vec<&Cand> = cands
                .iter()
                .filter(|c| c.class.to_lowercase().contains(&needle))
                .collect();
            if hits.is_empty() {
                (
                    None,
                    Some(format!("bad_window: no window matching class \"{val}\"")),
                    None,
                )
            } else if hits.len() > 1 {
                let pubc: Vec<Map<String, Value>> = hits.iter().map(|c| cand_public(c)).collect();
                let err = format!(
                    "ambiguous_window: {} windows match class \"{val}\": {}",
                    hits.len(),
                    pubc_json(&pubc)
                );
                (None, Some(err), Some(pubc))
            } else {
                (Some(hits[0].hwnd), None, None)
            }
        }
        _ => {
            let text = val;
            if text.is_empty() {
                return (
                    None,
                    Some("bad_window: need title or hwnd".to_string()),
                    None,
                );
            }
            let cands = candidates();
            let low = text.to_lowercase();
            let exact: Vec<&Cand> = cands.iter().filter(|c| c.title == text).collect();
            if exact.len() > 1 {
                let pubc: Vec<Map<String, Value>> = exact.iter().map(|c| cand_public(c)).collect();
                let err = format!(
                    "ambiguous_window: {} windows share title {}: {}",
                    exact.len(),
                    py_repr_str(&text),
                    pubc_json(&pubc)
                );
                return (None, Some(err), Some(pubc));
            }
            if exact.len() == 1 {
                return (Some(exact[0].hwnd), None, None);
            }
            let stem = crate::exe_stem(&text);
            let sole: Vec<&Cand> = cands
                .iter()
                .filter(|c| crate::exe_stem(&c.exe) == stem)
                .collect();
            if sole.len() > 1 {
                let pubc: Vec<Map<String, Value>> = sole.iter().map(|c| cand_public(c)).collect();
                let err = format!(
                    "ambiguous_window: {} windows share exe={}: {}",
                    sole.len(),
                    py_repr_str(&text),
                    pubc_json(&pubc)
                );
                return (None, Some(err), Some(pubc));
            }
            if sole.len() == 1 {
                return (Some(sole[0].hwnd), None, None);
            }
            let sub_t: Vec<&Cand> = cands
                .iter()
                .filter(|c| c.title.to_lowercase().contains(&low))
                .collect();
            if sub_t.len() > 1 {
                let pubc: Vec<Map<String, Value>> = sub_t.iter().map(|c| cand_public(c)).collect();
                let err = format!(
                    "ambiguous_window: {} windows match \"{text}\": {}",
                    sub_t.len(),
                    pubc_json(&pubc)
                );
                return (None, Some(err), Some(pubc));
            }
            if sub_t.len() == 1 {
                return (Some(sub_t[0].hwnd), None, None);
            }
            let sub_e: Vec<&Cand> = cands
                .iter()
                .filter(|c| c.exe.to_lowercase().contains(&low))
                .collect();
            if sub_e.len() > 1 {
                let pubc: Vec<Map<String, Value>> = sub_e.iter().map(|c| cand_public(c)).collect();
                let err = format!(
                    "ambiguous_window: {} windows match \"{text}\": {}",
                    sub_e.len(),
                    pubc_json(&pubc)
                );
                return (None, Some(err), Some(pubc));
            }
            if sub_e.len() == 1 {
                return (Some(sub_e[0].hwnd), None, None);
            }
            (
                None,
                Some(format!("bad_window: no window matching \"{text}\"")),
                None,
            )
        }
    }
}

pub fn legacy_spec(hwnd: Option<i64>, title: Option<&str>) -> Result<TargetSpec, TargetError> {
    if let Some(h) = hwnd {
        return Ok(TargetSpec {
            hwnd: Some(h),
            ..TargetSpec::default()
        });
    }
    if let Some(t) = title {
        if !t.trim().is_empty() {
            return Ok(TargetSpec {
                title_contains: Some(t.to_string()),
                ..TargetSpec::default()
            });
        }
    }
    Err(TargetError {
        code: crate::target::BAD,
        message: "bad_window: need title or hwnd".to_string(),
        candidates: None,
    })
}

pub fn lock_legacy(hwnd: Option<i64>, title: Option<&str>) -> Result<TargetLock, TargetError> {
    crate::target::lock(&legacy_spec(hwnd, title)?)
}

pub struct Img {
    pub w: i32,
    pub h: i32,
    pub px: Vec<u8>,
}

fn null_hwnd() -> HWND {
    std::ptr::null_mut()
}

fn grab_bits(
    w: i32,
    h: i32,
    paint: impl FnOnce(windows_sys::Win32::Graphics::Gdi::HDC) -> Result<(), String>,
) -> Result<Img, String> {
    use windows_sys::Win32::Graphics::Gdi::HDC;
    use windows_sys::Win32::Graphics::Gdi::{GetDC, ReleaseDC};
    unsafe {
        let sdc: HDC = GetDC(null_hwnd());
        if sdc.is_null() {
            return Err("GetDC(NULL) failed".to_string());
        }
        let memdc = CreateCompatibleDC(sdc);
        if memdc.is_null() {
            ReleaseDC(null_hwnd(), sdc);
            return Err("CreateCompatibleDC failed".to_string());
        }
        let hbm = CreateCompatibleBitmap(sdc, w, h);
        if hbm.is_null() {
            DeleteDC(memdc);
            ReleaseDC(null_hwnd(), sdc);
            return Err("CreateCompatibleBitmap failed".to_string());
        }
        let old = SelectObject(memdc, hbm);
        let pr = paint(memdc);
        SelectObject(memdc, old);
        let out = if let Err(e) = pr {
            Err(e)
        } else {
            let mut bmi = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: w,
                    biHeight: -h,
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: 0,
                    biSizeImage: 0,
                    biXPelsPerMeter: 0,
                    biYPelsPerMeter: 0,
                    biClrUsed: 0,
                    biClrImportant: 0,
                },
                bmiColors: [Default::default()],
            };
            let mut buf = vec![0u8; (w as usize) * (h as usize) * 4];
            let lines = GetDIBits(
                memdc,
                hbm,
                0,
                h as u32,
                buf.as_mut_ptr() as *mut _,
                &mut bmi,
                DIB_RGB_COLORS,
            );
            if lines != h {
                Err(format!("GetDIBits returned {lines}/{h} lines"))
            } else {
                let n = (w as usize) * (h as usize);
                let mut px = vec![0u8; n * 3];
                for i in 0..n {
                    px[3 * i] = buf[4 * i + 2];
                    px[3 * i + 1] = buf[4 * i + 1];
                    px[3 * i + 2] = buf[4 * i];
                }
                Ok(Img { w, h, px })
            }
        };
        DeleteObject(hbm);
        DeleteDC(memdc);
        ReleaseDC(null_hwnd(), sdc);
        out
    }
}

/// PrintWindow flag asking the window to render its full content,
/// including parts outside the visible region. This is what makes
/// occluded and background capture possible without activating
/// the window: the app paints into our memory DC, never the screen.
pub const PW_RENDERFULLCONTENT: u32 = 0x0000_0002;

/// PrintWindow with no flags; the fallback attempt when an app
/// refuses [`PW_RENDERFULLCONTENT`].
pub const PW_DEFAULT: u32 = 0;

/// Flag attempt order for background capture: full-content first,
/// default second. No attempt ever activates or restores the window.
pub const PW_ATTEMPT_ORDER: [u32; 2] = [PW_RENDERFULLCONTENT, PW_DEFAULT];

/// # Safety
/// `hwnd` must be a live window handle; it is passed to `PrintWindow` as a raw pointer.
pub unsafe fn printwindow_grab(hwnd: HWND, w: i32, h: i32, flags: u32) -> Result<Img, String> {
    use windows_sys::Win32::Storage::Xps::PrintWindow;
    if w <= 0 || h <= 0 {
        return Err("zero-size bitmap request".to_string());
    }
    grab_bits(w, h, |memdc| unsafe {
        if PrintWindow(hwnd, memdc, flags) != 0 {
            Ok(())
        } else {
            Err(format!("PrintWindow refused (flags={flags:#x})"))
        }
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Occlusion {
    Unoccluded,
    Partial,
    Full,
    Unknown,
}

impl Occlusion {
    pub fn label(self) -> &'static str {
        match self {
            Occlusion::Unoccluded => "unoccluded",
            Occlusion::Partial => "partial",
            Occlusion::Full => "full",
            Occlusion::Unknown => "unknown",
        }
    }
}

#[allow(clippy::not_unsafe_ptr_arg_deref)]
pub fn occlusion_of(hwnd: HWND, rect: [i32; 4]) -> Occlusion {
    if hwnd.is_null() || rect[2] <= rect[0] || rect[3] <= rect[1] {
        return Occlusion::Unknown;
    }
    const GA_ROOT: u32 = 2;
    let (l, t, r, b) = (rect[0], rect[1], rect[2], rect[3]);
    let xs = [l + (r - l) / 4, l + (r - l) / 2, l + 3 * (r - l) / 4];
    let ys = [t + (b - t) / 4, t + (b - t) / 2, t + 3 * (b - t) / 4];
    let points = [
        (xs[0], ys[0]),
        (xs[1], ys[0]),
        (xs[2], ys[0]),
        (xs[0], ys[1]),
        (xs[1], ys[1]),
        (xs[2], ys[1]),
        (xs[0], ys[2]),
        (xs[1], ys[2]),
        (xs[2], ys[2]),
    ];
    let target_root = unsafe { GetAncestor(hwnd, GA_ROOT) };
    let mut visible = 0usize;
    let mut answered = 0usize;
    for (x, y) in points {
        unsafe {
            let at = WindowFromPoint(POINT { x, y });
            if at.is_null() {
                continue;
            }
            answered += 1;
            if at == hwnd || GetAncestor(at, GA_ROOT) == target_root {
                visible += 1;
            }
        }
    }
    if answered == 0 {
        Occlusion::Unknown
    } else if visible == 0 {
        Occlusion::Full
    } else if visible == answered {
        Occlusion::Unoccluded
    } else {
        Occlusion::Partial
    }
}

/// Validate the desktop BitBlt path without pixel readback (no OCR, no PNG).
/// Used for `ocr:false` screen/watch frames where only capture success and
/// timing are needed; removes dead BGRA->RGB conversion and PNG encoding.
pub fn bitblt_probe(l: i32, t: i32, w: i32, h: i32) -> Result<(), String> {
    use windows_sys::Win32::Graphics::Gdi::{GetDC, ReleaseDC};
    unsafe {
        let sdc = GetDC(null_hwnd());
        if sdc.is_null() {
            return Err("GetDC(NULL) failed".to_string());
        }
        let memdc = CreateCompatibleDC(sdc);
        if memdc.is_null() {
            ReleaseDC(null_hwnd(), sdc);
            return Err("CreateCompatibleDC failed".to_string());
        }
        let hbm = CreateCompatibleBitmap(sdc, w, h);
        if hbm.is_null() {
            DeleteDC(memdc);
            ReleaseDC(null_hwnd(), sdc);
            return Err("CreateCompatibleBitmap failed".to_string());
        }
        let old = SelectObject(memdc, hbm);
        let r = BitBlt(memdc, 0, 0, w, h, sdc, l, t, SRCCOPY);
        SelectObject(memdc, old);
        DeleteObject(hbm);
        DeleteDC(memdc);
        ReleaseDC(null_hwnd(), sdc);
        if r == 0 {
            Err("BitBlt failed".to_string())
        } else {
            Ok(())
        }
    }
}

/// BitBlt + GetDIBits straight into a BGRA buffer (no RGB conversion).
/// Fed directly to WinRT `SoftwareBitmap::CreateCopyFromBuffer(Bgra8)` for OCR.
pub fn bitblt_bgra(l: i32, t: i32, w: i32, h: i32) -> Result<Vec<u8>, String> {
    use windows_sys::Win32::Graphics::Gdi::{GetDC, ReleaseDC};
    unsafe {
        let sdc = GetDC(null_hwnd());
        if sdc.is_null() {
            return Err("GetDC(NULL) failed".to_string());
        }
        let memdc = CreateCompatibleDC(sdc);
        if memdc.is_null() {
            ReleaseDC(null_hwnd(), sdc);
            return Err("CreateCompatibleDC failed".to_string());
        }
        let hbm = CreateCompatibleBitmap(sdc, w, h);
        if hbm.is_null() {
            DeleteDC(memdc);
            ReleaseDC(null_hwnd(), sdc);
            return Err("CreateCompatibleBitmap failed".to_string());
        }
        let old = SelectObject(memdc, hbm);
        let r = BitBlt(memdc, 0, 0, w, h, sdc, l, t, SRCCOPY);
        let out = if r == 0 {
            Err("BitBlt failed".to_string())
        } else {
            let mut bmi = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: w,
                    biHeight: -h,
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: 0,
                    biSizeImage: 0,
                    biXPelsPerMeter: 0,
                    biYPelsPerMeter: 0,
                    biClrUsed: 0,
                    biClrImportant: 0,
                },
                bmiColors: [Default::default()],
            };
            let mut buf = vec![0u8; (w as usize) * (h as usize) * 4];
            let lines = GetDIBits(
                memdc,
                hbm,
                0,
                h as u32,
                buf.as_mut_ptr() as *mut _,
                &mut bmi,
                DIB_RGB_COLORS,
            );
            if lines != h {
                Err(format!("GetDIBits returned {lines}/{h} lines"))
            } else {
                Ok(buf)
            }
        };
        SelectObject(memdc, old);
        DeleteObject(hbm);
        DeleteDC(memdc);
        ReleaseDC(null_hwnd(), sdc);
        out
    }
}
pub fn bitblt_grab(l: i32, t: i32, w: i32, h: i32) -> Result<Img, String> {
    use windows_sys::Win32::Graphics::Gdi::{GetDC, ReleaseDC};
    grab_bits(w, h, |memdc| unsafe {
        let sdc = GetDC(null_hwnd());
        if sdc.is_null() {
            return Err("GetDC(NULL) failed".to_string());
        }
        let r = BitBlt(memdc, 0, 0, w, h, sdc, l, t, SRCCOPY);
        ReleaseDC(null_hwnd(), sdc);
        if r == 0 {
            return Err("BitBlt failed".to_string());
        }
        Ok(())
    })
}

#[derive(Debug)]
pub struct Verdict {
    pub rejected: bool,
    pub reason: Option<String>,
    pub mean: f64,
    pub var: f64,
    pub black_ratio: f64,
    pub max_channel: u8,
    pub threshold: u8,
}

pub const BLANK_THRESHOLD: u8 = 8;

/// C91: blank threshold derived from the frame histogram:
/// mean + 2*sigma banded 2..32 (a noisy dark frame raises the bar,
/// a clean frame lowers it). BLANK_THRESHOLD stays the fallback.
pub fn derived_blank_threshold(mean: f64, var: f64) -> u8 {
    let thr = mean + 2.0 * var.sqrt();
    (thr.round() as i64).clamp(2, 32) as u8
}

/// C92: grayscale entropy (bits/pixel, 0..8) of an image histogram.
pub fn frame_entropy(img: &Img) -> f64 {
    let n = img.w as usize * img.h as usize;
    if n == 0 || img.px.len() < n * 3 {
        return 0.0;
    }
    let mut hist = [0u64; 256];
    for i in 0..n {
        hist[gray(img.px[3 * i], img.px[3 * i + 1], img.px[3 * i + 2]) as usize] += 1;
    }
    let nf = n as f64;
    let mut ent = 0.0f64;
    for c in hist.iter() {
        if *c > 0 {
            let pr = *c as f64 / nf;
            ent -= pr * pr.log2();
        }
    }
    ent
}

/// C92: default jpeg quality from content entropy (flat frames need
/// less; photographic frames get more), banded 60..92.
pub fn derived_quality_default(img: &Img) -> i64 {
    let ent = frame_entropy(img);
    (60.0 + ent * 4.0).round().clamp(60.0, 92.0) as i64
}

/// C89/C90: effective max grab edge = min(protocol ceiling 8192,
/// virtual-screen union long edge, RAM-derived edge sqrt(ram/24)
/// for a w*h*3 buffer within 1/8 of RAM). Governs the exact-size
/// validation (an allocation); max_px requests validate against
/// the 8192 protocol ceiling in `finalize` instead.
pub fn effective_max_edge() -> i64 {
    let mut edge: i64 = 8192;
    let rects = crate::display_monitors();
    if !rects.is_empty() {
        let minx = rects.iter().map(|r| r[0]).min().unwrap_or(0);
        let miny = rects.iter().map(|r| r[1]).min().unwrap_or(0);
        let maxx = rects.iter().map(|r| r[0] + r[2]).max().unwrap_or(0);
        let maxy = rects.iter().map(|r| r[1] + r[3]).max().unwrap_or(0);
        let union = (maxx - minx).max(maxy - miny) as i64;
        if union > 0 {
            edge = edge.min(union);
        }
    }
    if let Some(ram) = crate::shot::total_ram_bytes() {
        let ram_edge = (((ram / 8) / 3) as f64).sqrt() as i64;
        if ram_edge > 0 {
            edge = edge.min(ram_edge);
        }
    }
    edge.max(320)
}

pub fn max_channel_of(img: &Img) -> u8 {
    let mut hi = 0u8;
    for i in 0..(img.w as usize * img.h as usize) {
        for c in 0..3 {
            let v = img.px[3 * i + c];
            if v > hi {
                hi = v;
            }
        }
    }
    hi
}

pub fn blank_check_json(max_channel: u8) -> Map<String, Value> {
    blank_check_json_thr(max_channel, BLANK_THRESHOLD)
}

pub fn blank_check_json_thr(max_channel: u8, threshold: u8) -> Map<String, Value> {
    let mut m = Map::new();
    m.insert("max_channel".to_string(), Value::from(max_channel));
    m.insert(
        "verdict".to_string(),
        Value::from(if max_channel < threshold {
            "full_blank"
        } else {
            "content"
        }),
    );
    m.insert("threshold".to_string(), Value::from(threshold));
    m
}

fn gray(r: u8, g: u8, b: u8) -> u8 {
    ((r as u32 * 299 + g as u32 * 587 + b as u32 * 114 + 500) / 1000) as u8
}

pub(crate) fn gray_of(r: u8, g: u8, b: u8) -> u8 {
    gray(r, g, b)
}

pub fn detector_verdict(img: &Img) -> Verdict {
    let w = img.w as usize;
    let h = img.h as usize;
    if w == 0 || h == 0 {
        return Verdict {
            rejected: true,
            reason: Some("empty_crop".to_string()),
            mean: 0.0,
            var: 0.0,
            black_ratio: 1.0,
            max_channel: 0,
            threshold: BLANK_THRESHOLD,
        };
    }
    let n = w * h;
    let mut hi: u8 = 0;
    let mut hist = [0u64; 256];
    for i in 0..n {
        let (r, g, b) = (img.px[3 * i], img.px[3 * i + 1], img.px[3 * i + 2]);
        if r > hi {
            hi = r;
        }
        if g > hi {
            hi = g;
        }
        if b > hi {
            hi = b;
        }
        hist[gray(r, g, b) as usize] += 1;
    }
    let nf = n as f64;
    let mut mean = 0.0;
    for (i, c) in hist.iter().enumerate() {
        mean += i as f64 * *c as f64;
    }
    mean /= nf;
    let mut var = 0.0;
    for (i, c) in hist.iter().enumerate() {
        let d = i as f64 - mean;
        var += *c as f64 * d * d;
    }
    var /= nf;
    let threshold = derived_blank_threshold(mean, var);
    if hi < threshold {
        return Verdict {
            rejected: true,
            reason: Some("all-black".to_string()),
            mean: py_round_n(mean, 2),
            var: py_round_n(var, 2),
            black_ratio: 1.0,
            max_channel: hi,
            threshold,
        };
    }
    let thumb = pillow_resample(img, 64, 64, ResF::Bicubic);
    let mut black = 0u32;
    for i in 0..64 * 64 {
        if thumb.px[3 * i] < 8 && thumb.px[3 * i + 1] < 8 && thumb.px[3 * i + 2] < 8 {
            black += 1;
        }
    }
    let uniform = var == 0.0;
    Verdict {
        rejected: uniform,
        reason: if uniform {
            Some("uniform_frame".to_string())
        } else {
            None
        },
        mean: py_round_n(mean, 2),
        var: py_round_n(var, 2),
        black_ratio: py_round_n(black as f64 / 4096.0, 4),
        max_channel: hi,
        threshold,
    }
}

pub fn detector_json(v: &Verdict) -> Map<String, Value> {
    let mut m = Map::new();
    m.insert("rejected".to_string(), Value::from(v.rejected));
    m.insert(
        "reason".to_string(),
        match &v.reason {
            Some(r) => Value::from(r.clone()),
            None => Value::Null,
        },
    );
    m.insert("mean".to_string(), Value::from(v.mean));
    m.insert("var".to_string(), Value::from(v.var));
    m.insert("black_ratio".to_string(), Value::from(v.black_ratio));
    m
}

pub fn detector_tag(v: &Verdict) -> String {
    format!(
        "detector{{mean={},var={},black_ratio={}}} blank_check{}",
        v.mean,
        v.var,
        v.black_ratio,
        tag_of(&blank_check_json_thr(v.max_channel, v.threshold))
    )
}

fn tag_of(m: &Map<String, Value>) -> String {
    let body: Vec<String> = m
        .iter()
        .map(|(k, v)| match v {
            Value::String(s) => format!("{k}={s}"),
            other => format!("{k}={other}"),
        })
        .collect();
    format!("{{{}}}", body.join(","))
}

const PREC_BITS: i64 = 22;

fn bicubic_kernel(x: f64) -> f64 {
    let a = -0.5;
    let mut x = x;
    if x < 0.0 {
        x = -x;
    }
    if x < 1.0 {
        return ((a + 2.0) * x - (a + 3.0)) * x * x + 1.0;
    }
    if x < 2.0 {
        return (((x - 5.0) * x + 8.0) * x - 4.0) * a;
    }
    0.0
}

fn bilinear_kernel(x: f64) -> f64 {
    let mut x = x;
    if x < 0.0 {
        x = -x;
    }
    if x < 1.0 {
        return 1.0 - x;
    }
    0.0
}

#[derive(Clone, Copy)]
pub enum ResF {
    Bilinear,
    Bicubic,
}

fn kernel_support(f: ResF) -> f64 {
    match f {
        ResF::Bilinear => 1.0,
        ResF::Bicubic => 2.0,
    }
}

fn kernel_fn(f: ResF, x: f64) -> f64 {
    match f {
        ResF::Bilinear => bilinear_kernel(x),
        ResF::Bicubic => bicubic_kernel(x),
    }
}

fn precompute(in_size: i32, out_size: i32, f: ResF) -> (Vec<(i32, i32)>, Vec<i32>, usize) {
    let scale = in_size as f64 / out_size as f64;
    let filterscale = if scale < 1.0 { 1.0 } else { scale };
    let support = kernel_support(f) * filterscale;
    let ksize = (support.ceil() as usize) * 2 + 1;
    let inv = 1.0 / filterscale;
    let mut bounds = Vec::with_capacity(out_size as usize);
    let mut raw = vec![0.0f64; out_size as usize * ksize];
    for o in 0..out_size as usize {
        let center = (o as f64 + 0.5) * scale;
        let mut xmin = (center - support + 0.5) as i32;
        if xmin < 0 {
            xmin = 0;
        }
        let mut xmax = (center + support + 0.5) as i32;
        if xmax > in_size {
            xmax = in_size;
        }
        xmax -= xmin;
        let mut ww = 0.0;
        for x in 0..xmax {
            let w = kernel_fn(f, ((x + xmin) as f64 - center + 0.5) * inv);
            raw[o * ksize + x as usize] = w;
            ww += w;
        }
        if ww != 0.0 {
            for x in 0..xmax {
                let w = raw[o * ksize + x as usize] / ww;
                raw[o * ksize + x as usize] = w;
            }
        }
        bounds.push((xmin, xmax));
    }
    let mut kk = vec![0i32; out_size as usize * ksize];
    for (i, w) in raw.iter().enumerate() {
        kk[i] = if *w < 0.0 {
            (-0.5 + *w * (1i64 << PREC_BITS) as f64) as i32
        } else {
            (0.5 + *w * (1i64 << PREC_BITS) as f64) as i32
        };
    }
    (bounds, kk, ksize)
}

fn clip8(ss: i64) -> u8 {
    (ss >> PREC_BITS).clamp(0, 255) as u8
}

fn par_rows(dst: &mut [u8], rows: usize, stride: usize, f: impl Fn(&mut [u8], usize) + Sync) {
    let nt = if rows < 256 { 1 } else { 8.min(rows) };
    if nt == 1 {
        f(dst, 0);
        return;
    }
    let chunk_rows = rows.div_ceil(nt);
    let fr = &f;
    std::thread::scope(|s| {
        let mut rest = dst;
        let mut y0 = 0;
        while y0 < rows {
            let nr = chunk_rows.min(rows - y0);
            let (head, tail) = rest.split_at_mut(nr * stride);
            rest = tail;
            s.spawn(move || fr(head, y0));
            y0 += nr;
        }
    });
}

pub fn pillow_resample(src: &Img, dw: i32, dh: i32, f: ResF) -> Img {
    let (sw, sh) = (src.w, src.h);
    if dw == sw && dh == sh {
        return Img {
            w: dw,
            h: dh,
            px: src.px.clone(),
        };
    }
    let horizontal_first = !((sh - dh > 0) && (sh - dh) > (sw - dw) * 2);
    let tmp: Img;
    let src_h: &Img;
    if horizontal_first {
        let (b, k, ks) = precompute(sw, dw, f);
        let mut px = vec![0u8; dw as usize * sh as usize * 3];
        {
            let swu = sw as usize;
            let dwu = dw as usize;
            let stride = dwu * 3;
            par_rows(&mut px, sh as usize, stride, |chunk, y0| unsafe {
                let s = src.px.as_ptr();
                let kk = k.as_ptr();
                let dc = chunk.as_mut_ptr();
                for ry in 0..chunk.len() / stride {
                    let y = y0 + ry;
                    for (xx, &(xmin, xmax)) in b.iter().enumerate() {
                        let mut s0: i64 = 1 << (PREC_BITS - 1);
                        let mut s1: i64 = 1 << (PREC_BITS - 1);
                        let mut s2: i64 = 1 << (PREC_BITS - 1);
                        let kr = kk.add(xx * ks);
                        let mut sp = s.add((y * swu + xmin as usize) * 3);
                        for x in 0..xmax as usize {
                            let kv = *kr.add(x) as i64;
                            s0 += *sp as i64 * kv;
                            s1 += *sp.add(1) as i64 * kv;
                            s2 += *sp.add(2) as i64 * kv;
                            sp = sp.add(3);
                        }
                        let dp = dc.add(ry * stride + xx * 3);
                        *dp = clip8(s0);
                        *dp.add(1) = clip8(s1);
                        *dp.add(2) = clip8(s2);
                    }
                }
            });
        }
        tmp = Img { w: dw, h: sh, px };
        src_h = &tmp;
        let (b, k, ks) = precompute(sh, dh, f);
        let mut px = vec![0u8; dw as usize * dh as usize * 3];
        {
            let dwu = dw as usize;
            let stride = dwu * 3;
            par_rows(&mut px, dh as usize, stride, |chunk, yy0| unsafe {
                let s = src_h.px.as_ptr();
                let kk = k.as_ptr();
                let dc = chunk.as_mut_ptr();
                for ryy in 0..chunk.len() / stride {
                    let yy = yy0 + ryy;
                    for xx in 0..dwu {
                        let (ymin, ymax) = b[yy];
                        let mut s0: i64 = 1 << (PREC_BITS - 1);
                        let mut s1: i64 = 1 << (PREC_BITS - 1);
                        let mut s2: i64 = 1 << (PREC_BITS - 1);
                        let kr = kk.add(yy * ks);
                        let mut sp = s.add((ymin as usize * dwu + xx) * 3);
                        for y in 0..ymax as usize {
                            let kv = *kr.add(y) as i64;
                            s0 += *sp as i64 * kv;
                            s1 += *sp.add(1) as i64 * kv;
                            s2 += *sp.add(2) as i64 * kv;
                            sp = sp.add(dwu * 3);
                        }
                        let dp = dc.add(ryy * stride + xx * 3);
                        *dp = clip8(s0);
                        *dp.add(1) = clip8(s1);
                        *dp.add(2) = clip8(s2);
                    }
                }
            });
        }
        Img { w: dw, h: dh, px }
    } else {
        let (b, k, ks) = precompute(sh, dh, f);
        let mut px = vec![0u8; sw as usize * dh as usize * 3];
        {
            let swu = sw as usize;
            let stride = swu * 3;
            par_rows(&mut px, dh as usize, stride, |chunk, yy0| unsafe {
                let s = src.px.as_ptr();
                let kk = k.as_ptr();
                let dc = chunk.as_mut_ptr();
                for ryy in 0..chunk.len() / stride {
                    let yy = yy0 + ryy;
                    for xx in 0..swu {
                        let (ymin, ymax) = b[yy];
                        let mut s0: i64 = 1 << (PREC_BITS - 1);
                        let mut s1: i64 = 1 << (PREC_BITS - 1);
                        let mut s2: i64 = 1 << (PREC_BITS - 1);
                        let kr = kk.add(yy * ks);
                        let mut sp = s.add((ymin as usize * swu + xx) * 3);
                        for y in 0..ymax as usize {
                            let kv = *kr.add(y) as i64;
                            s0 += *sp as i64 * kv;
                            s1 += *sp.add(1) as i64 * kv;
                            s2 += *sp.add(2) as i64 * kv;
                            sp = sp.add(swu * 3);
                        }
                        let dp = dc.add(ryy * stride + xx * 3);
                        *dp = clip8(s0);
                        *dp.add(1) = clip8(s1);
                        *dp.add(2) = clip8(s2);
                    }
                }
            });
        }
        tmp = Img { w: sw, h: dh, px };
        src_h = &tmp;
        let (b, k, ks) = precompute(sw, dw, f);
        let mut px = vec![0u8; dw as usize * dh as usize * 3];
        {
            let swu = sw as usize;
            let dwu = dw as usize;
            let stride = dwu * 3;
            par_rows(&mut px, dh as usize, stride, |chunk, y0| unsafe {
                let s = src_h.px.as_ptr();
                let kk = k.as_ptr();
                let dc = chunk.as_mut_ptr();
                for ry in 0..chunk.len() / stride {
                    let y = y0 + ry;
                    for (xx, &(xmin, xmax)) in b.iter().enumerate() {
                        let mut s0: i64 = 1 << (PREC_BITS - 1);
                        let mut s1: i64 = 1 << (PREC_BITS - 1);
                        let mut s2: i64 = 1 << (PREC_BITS - 1);
                        let kr = kk.add(xx * ks);
                        let mut sp = s.add((y * swu + xmin as usize) * 3);
                        for x in 0..xmax as usize {
                            let kv = *kr.add(x) as i64;
                            s0 += *sp as i64 * kv;
                            s1 += *sp.add(1) as i64 * kv;
                            s2 += *sp.add(2) as i64 * kv;
                            sp = sp.add(3);
                        }
                        let dp = dc.add(ry * stride + xx * 3);
                        *dp = clip8(s0);
                        *dp.add(1) = clip8(s1);
                        *dp.add(2) = clip8(s2);
                    }
                }
            });
        }
        Img { w: dw, h: dh, px }
    }
}

pub fn draw_grid(img: &mut Img) {
    let (iw, ih) = (img.w as usize, img.h as usize);
    let set = |img: &mut Img, x: usize, y: usize, r: u8, g: u8, b: u8| {
        if x < iw && y < ih {
            img.px[(y * iw + x) * 3] = r;
            img.px[(y * iw + x) * 3 + 1] = g;
            img.px[(y * iw + x) * 3 + 2] = b;
        }
    };
    let step = 128usize;
    let mut gx = step;
    while gx < iw {
        for y in 0..ih {
            set(img, gx, y, 192, 192, 192);
        }
        gx += step;
    }
    let mut gy = step;
    while gy < ih {
        for x in 0..iw {
            set(img, x, gy, 192, 192, 192);
        }
        gy += step;
    }
    gx = 0;
    while gx < iw {
        for k in 0..8 {
            set(img, gx, k, 255, 255, 255);
            if ih > k {
                set(img, gx, ih - 1 - k, 255, 255, 255);
            }
        }
        gx += step;
    }
    gy = 0;
    while gy < ih {
        for k in 0..8 {
            set(img, k, gy, 255, 255, 255);
            if iw > k {
                set(img, iw - 1 - k, gy, 255, 255, 255);
            }
        }
        gy += step;
    }
}

pub fn encode_png(img: &Img) -> Result<Vec<u8>, String> {
    let mut buf = Vec::new();
    let mut enc = png::Encoder::new(&mut buf, img.w as u32, img.h as u32);
    enc.set_color(png::ColorType::Rgb);
    enc.set_depth(png::BitDepth::Eight);
    enc.set_compression(png::Compression::Fast);
    enc.set_filter(png::Filter::Up);
    let mut w = enc.write_header().map_err(|e| format!("{e}"))?;
    w.write_image_data(&img.px).map_err(|e| format!("{e}"))?;
    drop(w);
    Ok(buf)
}

pub struct RgbaImg {
    pub w: i32,
    pub h: i32,
    pub rgba: Vec<u8>,
}

pub fn encode_png_rgba(img: &RgbaImg) -> Result<Vec<u8>, String> {
    let mut buf = Vec::new();
    let mut enc = png::Encoder::new(&mut buf, img.w as u32, img.h as u32);
    enc.set_color(png::ColorType::Rgba);
    enc.set_depth(png::BitDepth::Eight);
    let mut w = enc.write_header().map_err(|e| format!("{e}"))?;
    w.write_image_data(&img.rgba).map_err(|e| format!("{e}"))?;
    drop(w);
    Ok(buf)
}

pub fn decode_png_rgba(bytes: &[u8]) -> Result<RgbaImg, String> {
    use std::io::Cursor;
    let dec = png::Decoder::new(Cursor::new(bytes));
    let mut reader = dec.read_info().map_err(|e| format!("{e}"))?;
    let buf_len = reader
        .output_buffer_size()
        .ok_or_else(|| "error: bad_png: cannot size the decode buffer".to_string())?;
    let mut buf = vec![0u8; buf_len];
    let info = reader.next_frame(&mut buf).map_err(|e| format!("{e}"))?;
    if info.bit_depth != png::BitDepth::Eight {
        return Err(format!(
            "error: bad_png: only 8-bit PNGs decode (got {:?})",
            info.bit_depth
        ));
    }
    let (w, h) = (info.width as i32, info.height as i32);
    let n = (w as usize) * (h as usize);
    let rgba: Vec<u8> = match info.color_type {
        png::ColorType::Rgba => {
            if buf.len() < n * 4 {
                return Err(format!(
                    "error: bad_png: short RGBA frame ({} bytes for a {w}x{h} image)",
                    buf.len()
                ));
            }
            buf[..n * 4].to_vec()
        }
        png::ColorType::Rgb => {
            if buf.len() < n * 3 {
                return Err(format!(
                    "error: bad_png: short RGB frame ({} bytes for a {w}x{h} image)",
                    buf.len()
                ));
            }
            let mut out = vec![0u8; n * 4];
            for i in 0..n {
                out[4 * i] = buf[3 * i];
                out[4 * i + 1] = buf[3 * i + 1];
                out[4 * i + 2] = buf[3 * i + 2];
                out[4 * i + 3] = 255;
            }
            out
        }
        png::ColorType::Grayscale => {
            if buf.len() < n {
                return Err(format!(
                    "error: bad_png: short grayscale frame ({} bytes for a {w}x{h} image)",
                    buf.len()
                ));
            }
            let mut out = vec![0u8; n * 4];
            for i in 0..n {
                out[4 * i] = buf[i];
                out[4 * i + 1] = buf[i];
                out[4 * i + 2] = buf[i];
                out[4 * i + 3] = 255;
            }
            out
        }
        png::ColorType::GrayscaleAlpha => {
            if buf.len() < n * 2 {
                return Err(format!(
                    "error: bad_png: short grayscale+alpha frame ({} bytes for a {w}x{h} image)",
                    buf.len()
                ));
            }
            let mut out = vec![0u8; n * 4];
            for i in 0..n {
                out[4 * i] = buf[2 * i];
                out[4 * i + 1] = buf[2 * i];
                out[4 * i + 2] = buf[2 * i];
                out[4 * i + 3] = buf[2 * i + 1];
            }
            out
        }
        t => {
            return Err(format!(
                "error: bad_png: unsupported PNG color type ({t:?}); save an RGB/RGBA PNG"
            ))
        }
    };
    Ok(RgbaImg { w, h, rgba })
}

pub fn encode_jpeg(img: &Img, q: u8) -> Result<Vec<u8>, String> {
    let mut buf = Vec::new();
    let enc = jpeg_encoder::Encoder::new(&mut buf, q);
    enc.encode(
        &img.px,
        img.w as u16,
        img.h as u16,
        jpeg_encoder::ColorType::Rgb,
    )
    .map_err(|e| format!("{e}"))?;
    Ok(buf)
}

pub fn decode_png(bytes: &[u8]) -> Result<Img, String> {
    use std::io::Cursor;
    let dec = png::Decoder::new(Cursor::new(bytes));
    let mut reader = dec.read_info().map_err(|e| format!("{e}"))?;
    let buf_len = reader
        .output_buffer_size()
        .ok_or_else(|| "error: bad_png: cannot size the decode buffer".to_string())?;
    let mut buf = vec![0u8; buf_len];
    let info = reader.next_frame(&mut buf).map_err(|e| format!("{e}"))?;
    if info.bit_depth != png::BitDepth::Eight {
        return Err(format!(
            "error: bad_png: only 8-bit PNGs diff (got {:?})",
            info.bit_depth
        ));
    }
    let (w, h) = (info.width as i32, info.height as i32);
    let n = (w as usize) * (h as usize);
    let px: Vec<u8> = match info.color_type {
        png::ColorType::Rgb => {
            if buf.len() < n * 3 {
                return Err(format!(
                    "error: bad_png: short RGB frame ({} bytes for a {w}x{h} image)",
                    buf.len()
                ));
            }
            buf[..n * 3].to_vec()
        }
        png::ColorType::Rgba => {
            if buf.len() < n * 4 {
                return Err(format!(
                    "error: bad_png: short RGBA frame ({} bytes for a {w}x{h} image)",
                    buf.len()
                ));
            }
            let mut px = vec![0u8; n * 3];
            for i in 0..n {
                px[3 * i] = buf[4 * i];
                px[3 * i + 1] = buf[4 * i + 1];
                px[3 * i + 2] = buf[4 * i + 2];
            }
            px
        }
        png::ColorType::Grayscale => {
            if buf.len() < n {
                return Err(format!(
                    "error: bad_png: short grayscale frame ({} bytes for a {w}x{h} image)",
                    buf.len()
                ));
            }
            let mut px = vec![0u8; n * 3];
            for i in 0..n {
                px[3 * i] = buf[i];
                px[3 * i + 1] = buf[i];
                px[3 * i + 2] = buf[i];
            }
            px
        }
        png::ColorType::GrayscaleAlpha => {
            if buf.len() < n * 2 {
                return Err(format!(
                    "error: bad_png: short grayscale+alpha frame ({} bytes for a {w}x{h} image)",
                    buf.len()
                ));
            }
            let mut px = vec![0u8; n * 3];
            for i in 0..n {
                px[3 * i] = buf[2 * i];
                px[3 * i + 1] = buf[2 * i];
                px[3 * i + 2] = buf[2 * i];
            }
            px
        }
        t => {
            return Err(format!(
                "error: bad_png: unsupported PNG color type ({t:?}); save an RGB/RGBA PNG"
            ));
        }
    };
    Ok(Img { w, h, px })
}

#[derive(Debug)]
pub struct PixelDiff {
    pub changed: i64,
    pub total: i64,
    pub ratio: f64,
    pub bbox: Option<[i64; 4]>,
    pub identical: bool,
    pub masked: i64,
}

pub struct Mask {
    w: i32,
    bits: Vec<bool>,
    count: i64,
}

impl Mask {
    pub fn new(rects: &[[i64; 4]], w: i32, h: i32) -> Result<Mask, String> {
        if w <= 0 || h <= 0 {
            return Err(format!(
                "error: bad_region: mask needs a {w}x{h} frame to mask"
            ));
        }
        let mut bits = vec![false; (w as usize) * (h as usize)];
        let mut count = 0i64;
        for &[l, t, r, b] in rects.iter() {
            if l < 0 || t < 0 || r > w as i64 || b > h as i64 {
                return Err(format!(
                    "error: bad_region: mask rect [{l},{t},{r},{b}] is outside the {w}x{h} frame"
                ));
            }
            if r <= l || b <= t {
                return Err(format!(
                    "error: bad_region: mask rect [{l},{t},{r},{b}] is empty (need right>left and bottom>top)"
                ));
            }
            for y in t..b {
                let row = y as usize * w as usize;
                for x in l..r {
                    let i = row + x as usize;
                    if !bits[i] {
                        bits[i] = true;
                        count += 1;
                    }
                }
            }
        }
        Ok(Mask { w, bits, count })
    }

    pub fn count(&self) -> i64 {
        self.count
    }

    fn covers(&self, x: i64, y: i64) -> bool {
        self.bits[y as usize * self.w as usize + x as usize]
    }
}

pub fn pixel_diff(
    base: &Img,
    next: &Img,
    threshold: u8,
    mask: Option<&Mask>,
) -> Result<PixelDiff, String> {
    if base.w != next.w || base.h != next.h {
        return Err(format!(
            "error: size_mismatch: base {}x{} vs next {}x{} (same pixel dimensions required; refusing to scale silently)",
            base.w, base.h, next.w, next.h
        ));
    }
    let n = (base.w as usize) * (base.h as usize);
    let mut changed: i64 = 0;
    let (mut x0, mut y0) = (base.w as i64, base.h as i64);
    let (mut x1, mut y1) = (-1i64, -1i64);
    let w = base.w as usize;
    for p in 0..n {
        let (x, y) = ((p % w) as i64, (p / w) as i64);
        if mask.is_some_and(|m| m.covers(x, y)) {
            continue;
        }
        let mut d: u8 = 0;
        for c in 0..3 {
            let a = base.px[3 * p + c];
            let b = next.px[3 * p + c];
            let dd = a.abs_diff(b);
            if dd > d {
                d = dd;
            }
        }
        if d > threshold {
            changed += 1;
            if x < x0 {
                x0 = x;
            }
            if y < y0 {
                y0 = y;
            }
            if x > x1 {
                x1 = x;
            }
            if y > y1 {
                y1 = y;
            }
        }
    }
    let masked = mask.map(Mask::count).unwrap_or(0);
    let total = n as i64 - masked;
    let identical = changed == 0;
    Ok(PixelDiff {
        changed,
        total,
        ratio: if total > 0 {
            changed as f64 / total as f64
        } else {
            0.0
        },
        bbox: if identical {
            None
        } else {
            Some([x0, y0, x1 - x0 + 1, y1 - y0 + 1])
        },
        identical,
        masked,
    })
}

pub fn diff_image(
    base: &Img,
    next: &Img,
    threshold: u8,
    mask: Option<&Mask>,
) -> Result<Img, String> {
    if base.w != next.w || base.h != next.h {
        return Err(format!(
            "error: size_mismatch: base {}x{} vs next {}x{} (same pixel dimensions required; refusing to scale silently)",
            base.w, base.h, next.w, next.h
        ));
    }
    let n = (base.w as usize) * (base.h as usize);
    let w = base.w as usize;
    let mut px = vec![0u8; n * 3];
    for p in 0..n {
        let (r, g, b) = (base.px[3 * p], base.px[3 * p + 1], base.px[3 * p + 2]);
        let mut d: u8 = 0;
        if !mask.is_some_and(|m| m.covers((p % w) as i64, (p / w) as i64)) {
            for c in 0..3 {
                let dd = base.px[3 * p + c].abs_diff(next.px[3 * p + c]);
                if dd > d {
                    d = dd;
                }
            }
        }
        if d > threshold {
            px[3 * p] = 255;
            px[3 * p + 1] = 0;
            px[3 * p + 2] = 0;
        } else {
            let dim = (gray(r, g, b) as u32 * 3 / 5) as u8;
            px[3 * p] = dim;
            px[3 * p + 1] = dim;
            px[3 * p + 2] = dim;
        }
    }
    Ok(Img {
        w: base.w,
        h: base.h,
        px,
    })
}

const SHA256_K: [u32; 64] = [
    0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5,
    0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
    0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
    0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
    0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
    0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
    0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
    0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
];

pub fn sha256_hex(bytes: &[u8]) -> String {
    let mut h: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
        0x5be0cd19,
    ];
    let bit_len = (bytes.len() as u64).wrapping_mul(8);
    let mut msg = bytes.to_vec();
    msg.push(0x80);
    while msg.len() % 64 != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bit_len.to_be_bytes());
    for chunk in msg.as_chunks::<64>().0 {
        let mut w = [0u32; 64];
        for (i, word) in w[..16].iter_mut().enumerate() {
            *word = u32::from_be_bytes([
                chunk[i * 4],
                chunk[i * 4 + 1],
                chunk[i * 4 + 2],
                chunk[i * 4 + 3],
            ]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }
        let (mut a, mut b, mut c, mut d) = (h[0], h[1], h[2], h[3]);
        let (mut e, mut f, mut g, mut hh) = (h[4], h[5], h[6], h[7]);
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let t1 = hh
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(SHA256_K[i])
                .wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let t2 = s0.wrapping_add(maj);
            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(t1);
            d = c;
            c = b;
            b = a;
            a = t1.wrapping_add(t2);
        }
        h[0] = h[0].wrapping_add(a);
        h[1] = h[1].wrapping_add(b);
        h[2] = h[2].wrapping_add(c);
        h[3] = h[3].wrapping_add(d);
        h[4] = h[4].wrapping_add(e);
        h[5] = h[5].wrapping_add(f);
        h[6] = h[6].wrapping_add(g);
        h[7] = h[7].wrapping_add(hh);
    }
    h.iter().map(|word| format!("{word:08x}")).collect()
}

pub fn check_out_overwrite(path: &str, overwrite: bool) -> Result<(), String> {
    if !overwrite && std::path::Path::new(path).exists() {
        return Err(format!(
            "error: bad_out: 'out' already exists; refusing to overwrite {path} (pass overwrite:true)"
        ));
    }
    Ok(())
}

pub fn write_bytes_out_overwrite(
    path: &str,
    bytes: &[u8],
    overwrite: bool,
) -> Result<String, String> {
    let p = std::path::Path::new(path);
    if !p.is_absolute() {
        return Err(format!(
            "error: bad_out: out must be an absolute path (got {path})"
        ));
    }
    check_out_overwrite(path, overwrite)?;
    if let Some(parent) = p.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)
                .map_err(|e| format!("error: bad_out: cannot create {}: {e}", parent.display()))?;
        }
    }
    let sha = sha256_hex(bytes);
    if overwrite {
        std::fs::write(p, bytes)
            .map_err(|e| format!("error: bad_out: cannot write {}: {e}", p.display()))?;
    } else {
        use std::io::Write;
        match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(p)
        {
            Ok(mut f) => {
                f.write_all(bytes)
                    .map_err(|e| format!("error: bad_out: cannot write {}: {e}", p.display()))?;
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                return Err(format!(
                    "error: bad_out: 'out' already exists; refusing to overwrite {path} (pass overwrite:true)"
                ));
            }
            Err(e) => {
                return Err(format!("error: bad_out: cannot write {}: {e}", p.display()));
            }
        }
    }
    Ok(sha)
}

pub fn write_bytes_out(path: &str, bytes: &[u8]) -> Result<(), String> {
    write_bytes_out_overwrite(path, bytes, true).map(|_| ())
}

pub fn out_object(path: &str, bytes_len: usize, fmt: &str) -> Map<String, Value> {
    let mut o = Map::new();
    o.insert("path".to_string(), Value::from(path.to_string()));
    o.insert("bytes".to_string(), Value::from(bytes_len as i64));
    o.insert("fmt".to_string(), Value::from(fmt.to_string()));
    o
}

pub fn out_object_with_sha(
    path: &str,
    bytes_len: usize,
    fmt: &str,
    sha256: &str,
) -> Map<String, Value> {
    let mut o = out_object(path, bytes_len, fmt);
    o.insert("sha256".to_string(), Value::from(sha256.to_string()));
    o
}
type Finalized = (Vec<u8>, i64, i64, f64, String, i64);

fn scale_preferred_with<F>(img: &Img, tw: i32, th: i32, gpu: F) -> Result<Img, String>
where
    F: FnOnce(&Img, i32, i32) -> Result<Img, String>,
{
    if tw <= 0 || th <= 0 {
        return Err("error: bad_region: exact size must be positive".to_string());
    }
    match gpu(img, tw, th) {
        Ok(v) => Ok(v),
        Err(e) if e.contains("bad_region:") => Err(e),
        Err(_) => Ok(pillow_resample(img, tw, th, ResF::Bilinear)),
    }
}

fn scale_preferred(img: &Img, tw: i32, th: i32) -> Result<Img, String> {
    scale_preferred_with(img, tw, th, crate::gpu::gpu_scale)
}

pub fn finalize(
    mut img: Img,
    max_px: Option<i64>,
    fmt: &str,
    quality: Option<i64>,
    grid: bool,
    exact: Option<(i64, i64)>,
) -> Result<Finalized, String> {
    let mp = match max_px {
        None => None,
        Some(m) => {
            if m <= 0 {
                return Err("error: bad_region: max_px must be a positive int or null".to_string());
            }
            // max_px only ever downscales (it never allocates beyond
            // the native frame), so "absurd" is the 8192 protocol
            // ceiling the schema declares. The derived display/RAM
            // edge governs exact-size allocation below, not this
            // request cap: a runner with a 1024px display must not
            // refuse a sane 1280 request.
            if m > 8192 {
                return Err(format!("error: too_large: max_px absurd (>8192): {m}"));
            }
            Some(m)
        }
    };
    let mut f = fmt.to_lowercase();
    if f.is_empty() {
        f = "jpeg".to_string();
    }
    if f == "jpg" {
        f = "jpeg".to_string();
    }
    if f != "png" && f != "jpeg" {
        return Err("error: bad_fmt: fmt must be \"png\" or \"jpeg\"".to_string());
    }
    let mut q: i64 = quality.unwrap_or_else(|| derived_quality_default(&img));
    q = q.clamp(1, 100);
    let (sw, sh) = (img.w, img.h);
    let (mut iw, mut ih) = (sw as i64, sh as i64);
    if let Some((ew, eh)) = exact {
        if ew <= 0 || eh <= 0 {
            return Err("error: bad_region: exact width/height must be positive".to_string());
        }
        let cap_edge = effective_max_edge();
        if ew > cap_edge || eh > cap_edge {
            return Err(format!(
                "error: too_large: exact size absurd (>{cap_edge}; derived from display union and RAM, protocol ceiling 8192): {ew}x{eh}"
            ));
        }
        if ew != sw as i64 || eh != sh as i64 {
            img = scale_preferred(&img, ew as i32, eh as i32)
                .map_err(|e| format!("error: capture_failed: exact scale: {e}"))?;
            iw = ew;
            ih = eh;
        }
    } else if let Some(m) = mp {
        if sw.max(sh) as i64 > m {
            let k = m as f64 / sw.max(sh) as f64;
            iw = py_round_half_even(sw as f64 * k) as i64;
            ih = py_round_half_even(sh as f64 * k) as i64;
            if iw < 1 {
                iw = 1;
            }
            if ih < 1 {
                ih = 1;
            }
            img = scale_preferred(&img, iw as i32, ih as i32)
                .map_err(|e| format!("error: capture_failed: gpu scale: {e}"))?;
        }
    }
    let scale = iw as f64 / sw as f64;
    if grid {
        draw_grid(&mut img);
    }
    let data = if f == "jpeg" {
        encode_jpeg(&img, q as u8).map_err(|e| format!("error: capture_failed: {e}"))?
    } else {
        encode_png(&img).map_err(|e| format!("error: capture_failed: {e}"))?
    };
    Ok((data, iw, ih, scale, f, q))
}

pub const SCALE_KIND_CLAMP: &str = "clamp";
pub const SCALE_KIND_EXACT: &str = "exact";

pub fn scale_notice(
    kind: &str,
    scale: f64,
    max_px: Option<i64>,
    native: (i64, i64),
    image: (i64, i64),
) -> Map<String, Value> {
    let mut m = Map::new();
    m.insert("kind".to_string(), Value::from(kind));
    m.insert(
        "max_px".to_string(),
        match max_px {
            Some(v) => Value::from(v),
            None => Value::Null,
        },
    );
    m.insert("applied".to_string(), Value::from(native != image));
    m.insert("factor".to_string(), Value::from(scale));
    m.insert("native".to_string(), Value::from(vec![native.0, native.1]));
    m.insert("image".to_string(), Value::from(vec![image.0, image.1]));
    m
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tiny() -> Img {
        Img {
            w: 4,
            h: 4,
            px: vec![128u8; 4 * 4 * 3],
        }
    }

    #[test]
    fn batch3_blank_and_quality_derivations() {
        assert_eq!(derived_blank_threshold(0.0, 0.0), 2);
        assert!(derived_blank_threshold(100.0, 400.0) > derived_blank_threshold(10.0, 4.0));
        let flat = Img {
            w: 8,
            h: 8,
            px: vec![128u8; 8 * 8 * 3],
        };
        assert!(frame_entropy(&flat) < 0.01);
        assert_eq!(derived_quality_default(&flat), 60);
        let edge = effective_max_edge();
        assert!((320..=8192).contains(&edge), "edge {edge}");
    }

    #[test]
    fn finalize_rejects_absurd_max_px() {
        let err = finalize(
            tiny(),
            Some(1_000_000_000_000),
            "jpeg",
            Some(80),
            false,
            None,
        )
        .expect_err("absurd max_px must be rejected");
        assert!(
            err.contains("too_large"),
            "absurd max_px must be typed too_large, got: {err}"
        );
    }

    #[test]
    fn sha256_hex_matches_known_vectors() {
        assert_eq!(
            sha256_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert_eq!(
            sha256_hex(b""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
    }

    #[test]
    fn checked_write_refuses_overwrite_and_reports_sha() {
        let dir = std::env::temp_dir().join(format!("puppet-cap-out-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("temp dir");
        let path = dir.join("shot.png");
        let p = path.to_string_lossy().to_string();
        let _ = std::fs::remove_file(&path);
        let sha = write_bytes_out_overwrite(&p, b"abc", false).expect("first write");
        assert_eq!(sha, sha256_hex(b"abc"));
        assert_eq!(std::fs::read(&path).expect("read back"), b"abc");
        let err =
            write_bytes_out_overwrite(&p, b"xyz", false).expect_err("second write must refuse");
        assert!(
            err.contains("bad_out")
                && err.contains("refusing to overwrite")
                && err.contains("overwrite:true"),
            "typed refusal, got: {err}"
        );
        assert_eq!(
            std::fs::read(&path).expect("read back"),
            b"abc",
            "refusal must not clobber"
        );
        let sha2 = write_bytes_out_overwrite(&p, b"xyz", true).expect("overwrite opt-in");
        assert_eq!(sha2, sha256_hex(b"xyz"));
        assert_eq!(std::fs::read(&path).expect("read back"), b"xyz");
        let obj = out_object_with_sha(&p, 3, "png", &sha2);
        assert_eq!(
            obj.get("sha256").and_then(Value::as_str),
            Some(sha2.as_str())
        );
        assert!(check_out_overwrite(&p, true).is_ok());
        assert!(check_out_overwrite(&p, false).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn finalize_rejects_nonpositive_max_px() {
        assert!(finalize(tiny(), Some(0), "jpeg", Some(80), false, None).is_err());
        assert!(finalize(tiny(), Some(-5), "jpeg", Some(80), false, None).is_err());
    }

    #[test]
    fn finalize_none_max_px_preserves_a_large_native_frame() {
        let big = solid_rgb(2000, 10, 40, 80, 120);
        let (data, iw, ih, scale, f, _) =
            finalize(big, None, "png", None, false, None).expect("pristine finalize");
        assert_eq!((iw, ih), (2000, 10));
        assert_eq!(scale, 1.0);
        assert_eq!(f, "png");
        assert!(!data.is_empty());
    }

    #[test]
    fn finalize_accepts_sane_max_px() {
        let (data, iw, ih, _, f, q) =
            finalize(tiny(), Some(1280), "jpeg", Some(80), false, None).expect("sane max_px");
        assert_eq!((iw, ih), (4, 4));
        assert_eq!(f, "jpeg");
        assert_eq!(q, 80);
        assert!(!data.is_empty());
    }

    #[test]
    fn preferred_scale_falls_back_to_cpu_on_gpu_failure() {
        fn failing_gpu(_: &Img, _: i32, _: i32) -> Result<Img, String> {
            Err("error: gpu_unavailable: stub device failure".to_string())
        }
        let out = scale_preferred_with(&tiny(), 8, 2, failing_gpu).expect("cpu fallback");
        assert_eq!((out.w, out.h), (8, 2));
        assert_eq!(out.px.len(), 8 * 2 * 3);
        let out = scale_preferred_with(&tiny(), 7, 3, failing_gpu).expect("cpu fallback");
        assert_eq!((out.w, out.h), (7, 3));
        assert_eq!(out.px.len(), 7 * 3 * 3);
        let out = scale_preferred_with(&tiny(), 4, 4, failing_gpu).expect("cpu fallback");
        assert_eq!((out.w, out.h), (4, 4));
        assert_eq!(out.px, tiny().px);
    }

    #[test]
    fn preferred_scale_uses_gpu_result_when_available() {
        fn ok_gpu(_: &Img, tw: i32, th: i32) -> Result<Img, String> {
            Ok(Img {
                w: tw,
                h: th,
                px: vec![9u8; (tw * th * 3) as usize],
            })
        }
        let out = scale_preferred_with(&tiny(), 8, 2, ok_gpu).expect("gpu result");
        assert_eq!((out.w, out.h), (8, 2));
        assert!(out.px.iter().all(|&v| v == 9));
    }

    #[test]
    fn preferred_scale_preserves_bad_region_errors() {
        fn bad_region_gpu(_: &Img, _: i32, _: i32) -> Result<Img, String> {
            Err("error: bad_region: stub".to_string())
        }
        let err = match scale_preferred_with(&tiny(), 8, 2, bad_region_gpu) {
            Err(e) => e,
            Ok(_) => panic!("bad_region must not fall back"),
        };
        assert!(err.contains("bad_region"), "got: {err}");
        let err = match scale_preferred_with(&tiny(), 0, 2, bad_region_gpu) {
            Err(e) => e,
            Ok(_) => panic!("nonpositive target must fail before scaling"),
        };
        assert!(err.contains("bad_region"), "got: {err}");
    }

    #[test]
    fn detector_rejects_uniform_white_and_gray_frames() {
        for (name, img) in [
            ("white", solid_rgb(64, 64, 255, 255, 255)),
            ("gray", solid_rgb(64, 64, 128, 128, 128)),
            ("red", solid_rgb(64, 64, 255, 0, 0)),
        ] {
            let v = detector_verdict(&img);
            assert!(v.rejected, "uniform {name} must be rejected");
            assert_eq!(v.reason.as_deref(), Some("uniform_frame"), "{name}");
            assert_eq!(v.var, 0.0, "{name}");
        }
        let black = detector_verdict(&solid_rgb(64, 64, 0, 0, 0));
        assert!(black.rejected);
        assert_eq!(black.reason.as_deref(), Some("all-black"));
    }

    #[test]
    fn detector_accepts_a_two_tone_frame() {
        let mut img = solid_rgb(64, 64, 255, 255, 255);
        for y in 32..64 {
            for x in 0..64usize {
                let i = (y * 64 + x) * 3;
                img.px[i] = 200;
                img.px[i + 1] = 0;
                img.px[i + 2] = 0;
            }
        }
        let v = detector_verdict(&img);
        assert!(!v.rejected, "two-tone content must pass: {v:?}");
        assert!(v.var > 0.0);
    }

    fn solid_rgb(w: i32, h: i32, r: u8, g: u8, b: u8) -> Img {
        let mut px = vec![0u8; w as usize * h as usize * 3];
        for i in 0..w as usize * h as usize {
            px[3 * i] = r;
            px[3 * i + 1] = g;
            px[3 * i + 2] = b;
        }
        Img { w, h, px }
    }

    #[test]
    fn png_rgba_roundtrip_preserves_alpha_exactly() {
        let mut rgba = vec![0u8; 16 * 16 * 4];
        for i in 0..16 * 16 {
            rgba[4 * i] = (i % 251) as u8;
            rgba[4 * i + 1] = ((i * 7) % 253) as u8;
            rgba[4 * i + 2] = ((i * 13) % 255) as u8;
            rgba[4 * i + 3] = [0u8, 128, 255, 64][i % 4];
        }
        let img = RgbaImg {
            w: 16,
            h: 16,
            rgba: rgba.clone(),
        };
        let png = encode_png_rgba(&img).expect("encode rgba png");
        let back = decode_png_rgba(&png).expect("decode rgba png");
        assert_eq!((back.w, back.h), (16, 16));
        assert_eq!(
            back.rgba, rgba,
            "alpha must round-trip pixel-exact, never flattened to 255"
        );
        assert_eq!(back.rgba[3], 0);
        assert_eq!(back.rgba[7], 128);
        assert_eq!(back.rgba[11], 255);
        let rgb = decode_png(&png).expect("rgb decode still works");
        assert_eq!(rgb.px.len(), 16 * 16 * 3);
    }

    #[test]
    fn diff_identical_pngs_are_identical() {
        let a = solid_rgb(10, 10, 60, 120, 200);
        let b = solid_rgb(10, 10, 60, 120, 200);
        let da = decode_png(&encode_png(&a).expect("encode a")).expect("decode a");
        let db = decode_png(&encode_png(&b).expect("encode b")).expect("decode b");
        let d = pixel_diff(&da, &db, 0, None).expect("same sizes diff");
        assert!(d.identical, "identical PNGs must be identical");
        assert_eq!(d.changed, 0);
        assert_eq!(d.total, 100);
        assert!(d.bbox.is_none(), "identical diff has no bbox");
    }

    #[test]
    fn diff_three_by_three_block_reports_exact_bbox_and_count() {
        let base = solid_rgb(10, 10, 60, 120, 200);
        let mut altered = solid_rgb(10, 10, 60, 120, 200);
        for y in 2..5 {
            for x in 4..7 {
                let p = (y * 10 + x) as usize;
                altered.px[3 * p] = 255;
                altered.px[3 * p + 1] = 0;
                altered.px[3 * p + 2] = 0;
            }
        }
        let db = decode_png(&encode_png(&base).expect("encode base")).expect("decode base");
        let dn = decode_png(&encode_png(&altered).expect("encode next")).expect("decode next");
        let d = pixel_diff(&db, &dn, 0, None).expect("same sizes diff");
        assert!(!d.identical);
        assert_eq!(d.changed, 9);
        assert_eq!(d.bbox, Some([4, 2, 3, 3]));
    }

    #[test]
    fn diff_size_mismatch_names_both_sizes() {
        let a = solid_rgb(4, 4, 1, 2, 3);
        let b = solid_rgb(5, 4, 1, 2, 3);
        let e = pixel_diff(&a, &b, 0, None).expect_err("different widths must refuse");
        assert!(
            e.contains("size_mismatch"),
            "refusal must be typed size_mismatch, got: {e}"
        );
        assert!(
            e.contains("4x4") && e.contains("5x4"),
            "refusal must name both sizes, got: {e}"
        );
        let c = solid_rgb(4, 6, 1, 2, 3);
        let e2 = pixel_diff(&a, &c, 0, None).expect_err("different heights must refuse");
        assert!(e2.contains("size_mismatch"), "got: {e2}");
        assert!(e2.contains("4x4") && e2.contains("4x6"), "got: {e2}");
    }

    #[test]
    #[ignore = "target discovery enumerates owner-desktop windows only"]
    fn legacy_selectors_share_the_target_lock() {
        let _g = crate::fixture::desktop();
        let f = crate::fixture::Fixture::private();
        let top = f.hwnd_i64();
        let by_hwnd = lock_legacy(Some(top), None).expect("legacy hwnd locks");
        assert_eq!(by_hwnd.hwnd, top);
        assert_eq!(by_hwnd.pid, std::process::id());
        assert_ne!(by_hwnd.created, 0, "the lock carries the creation time");
        by_hwnd.revalidate().expect("a fresh legacy lock validates");

        let title = unsafe { crate::win_text(f.hwnd()) };
        let by_title = lock_legacy(None, Some(title.as_str())).expect("legacy title locks");
        assert_eq!(by_title.hwnd, top);
        assert_eq!(by_title.class, by_hwnd.class);
        assert_eq!(by_title.created, by_hwnd.created);

        let mut forged = by_hwnd.clone();
        forged.created = by_hwnd.created.wrapping_add(1);
        let e = forged
            .revalidate()
            .expect_err("a recycled pid must be refused");
        assert_eq!(e.code, crate::target::GONE, "{}", e.text());
        assert!(
            e.text().contains("creation time"),
            "the refusal must name the creation time: {}",
            e.text()
        );

        let e = lock_legacy(None, None).expect_err("no selector is an error");
        assert_eq!(e.code, crate::target::BAD);
    }
}
