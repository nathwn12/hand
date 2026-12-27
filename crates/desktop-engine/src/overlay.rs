//! Opt-in on-screen annotation overlay (ADR 0010 carve-out).
//!
//! A transparent, topmost, click-through, non-activating layered window draws
//! circles, highlights and text from a premultiplied BGRA buffer, then clears
//! itself after `ms`. It never activates a window, moves the cursor, injects
//! input, plays sound, or touches the clipboard. Nothing is created unless the
//! caller explicitly opts in with `allow_overlay:true`.

use serde_json::{Map, Value};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use windows_sys::core::PCWSTR;
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, SIZE, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{
    CreateCompatibleDC, CreateDIBSection, CreateFontW, DeleteDC, DeleteObject, SelectObject,
    SetBkMode, SetTextColor, TextOutW, AC_SRC_ALPHA, AC_SRC_OVER, ANSI_CHARSET, BITMAPINFO,
    BITMAPINFOHEADER, BI_RGB, BLENDFUNCTION, CLIP_DEFAULT_PRECIS, DEFAULT_PITCH, DEFAULT_QUALITY,
    DIB_RGB_COLORS, FF_DONTCARE, FW_NORMAL, HBITMAP, HFONT, HGDIOBJ, OUT_DEFAULT_PRECIS,
    TRANSPARENT,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, GetMessageW, IsWindow, PostMessageW,
    RegisterClassExW, UpdateLayeredWindow, CS_HREDRAW, CS_VREDRAW, MSG, ULW_ALPHA, WM_CLOSE,
    WM_DESTROY, WNDCLASSEXW, WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOPMOST, WS_EX_TRANSPARENT,
    WS_POPUP, WS_VISIBLE,
};

pub const DEFAULT_MS: u64 = 3000;
pub const MIN_MS: u64 = 100;
pub const MAX_MS: u64 = 60_000;
pub const DEFAULT_R: i64 = 32;
pub const MIN_R: i64 = 4;
pub const MAX_R: i64 = 512;
pub const MAX_TEXT_CHARS: usize = 200;
pub const OVERLAY_POLICY_NEXT_ACTION: &str = "set allow_overlay:true to draw on-screen annotations";
const DEFAULT_COLOR: (u8, u8, u8) = (0xF9, 0x72, 0x6E);
const CLASS_NAME: &[u16] = &[
    72, 97, 110, 100, 79, 118, 101, 114, 108, 97, 121, 87, 105, 110, 100, 111, 119, 0,
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Shape {
    Circle,
    Highlight,
    Text,
}

impl Shape {
    pub fn as_str(self) -> &'static str {
        match self {
            Shape::Circle => "circle",
            Shape::Highlight => "highlight",
            Shape::Text => "text",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "circle" => Some(Shape::Circle),
            "highlight" | "rect" | "box" => Some(Shape::Highlight),
            "text" | "label" => Some(Shape::Text),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Annotation {
    pub shape: Shape,
    pub text: String,
    pub x: i64,
    pub y: i64,
    pub r: i64,
    pub color: (u8, u8, u8),
    pub ms: u64,
}

/// Parse `#RRGGBB` or `#RGB`; no named colours, no alpha suffix.
pub fn parse_color(s: &str) -> Result<(u8, u8, u8), String> {
    let hex = s
        .trim()
        .strip_prefix('#')
        .ok_or_else(|| "annotate color must be a hex string like #F9726E".to_string())?;
    let byte = |a: u8, b: u8| -> Option<u8> {
        let d = |c: u8| match c {
            b'0'..=b'9' => Some(c - b'0'),
            b'a'..=b'f' => Some(c - b'a' + 10),
            b'A'..=b'F' => Some(c - b'A' + 10),
            _ => None,
        };
        Some(d(a)? * 16 + d(b)?)
    };
    match hex.as_bytes() {
        [r1, r2, g1, g2, b1, b2] => Ok((
            byte(*r1, *r2).ok_or_else(|| format!("bad hex color \"{s}\""))?,
            byte(*g1, *g2).ok_or_else(|| format!("bad hex color \"{s}\""))?,
            byte(*b1, *b2).ok_or_else(|| format!("bad hex color \"{s}\""))?,
        )),
        [r, g, b] => Ok((
            byte(*r, *r).ok_or_else(|| format!("bad hex color \"{s}\""))?,
            byte(*g, *g).ok_or_else(|| format!("bad hex color \"{s}\""))?,
            byte(*b, *b).ok_or_else(|| format!("bad hex color \"{s}\""))?,
        )),
        _ => Err(format!("bad hex color \"{s}\" (want #RRGGBB or #RGB)")),
    }
}

fn int_arg(ad: &Map<String, Value>, key: &str, default: i64) -> Result<i64, String> {
    match ad.get(key) {
        None | Some(Value::Null) => Ok(default),
        Some(Value::Number(n)) if n.as_i64().is_some() => Ok(n.as_i64().unwrap()),
        Some(v) => {
            crate::burst::py_int(v).map_err(|e| format!("annotate {key} must be an integer: {e}"))
        }
    }
}

pub fn parse_annotation(ad: &Map<String, Value>) -> Result<Annotation, String> {
    let x = match ad.get("x") {
        Some(v) => {
            crate::burst::py_int(v).map_err(|e| format!("annotate x must be an integer: {e}"))?
        }
        None => return Err("annotate needs an integer x (screen pixels)".to_string()),
    };
    let y = match ad.get("y") {
        Some(v) => {
            crate::burst::py_int(v).map_err(|e| format!("annotate y must be an integer: {e}"))?
        }
        None => return Err("annotate needs an integer y (screen pixels)".to_string()),
    };
    let text = match ad.get("text") {
        None | Some(Value::Null) => String::new(),
        Some(v) => crate::burst::py_str(v)
            .chars()
            .take(MAX_TEXT_CHARS)
            .collect(),
    };
    let shape = match ad.get("shape") {
        None | Some(Value::Null) => {
            if text.is_empty() {
                Shape::Circle
            } else {
                Shape::Text
            }
        }
        Some(v) => {
            let raw = crate::burst::py_str(v);
            Shape::parse(&raw).ok_or_else(|| {
                format!("unknown annotate shape \"{raw}\" (want circle|highlight|text)")
            })?
        }
    };
    let color = match ad.get("color") {
        None | Some(Value::Null) => DEFAULT_COLOR,
        Some(v) => parse_color(&crate::burst::py_str(v))?,
    };
    let r = int_arg(ad, "r", DEFAULT_R)?.clamp(MIN_R, MAX_R);
    let ms = int_arg(ad, "ms", DEFAULT_MS as i64)?.clamp(MIN_MS as i64, MAX_MS as i64) as u64;
    Ok(Annotation {
        shape,
        text,
        x,
        y,
        r,
        color,
        ms,
    })
}

/// Grayscale text coverage mask in a screen-aligned rectangle.
#[derive(Clone, Debug)]
pub struct TextMask {
    pub x: i64,
    pub y: i64,
    pub w: usize,
    pub h: usize,
    pub alpha: Vec<u8>,
}

fn premultiply_over(
    buf: &mut [u8],
    w: usize,
    h: usize,
    px: i64,
    py: i64,
    rgb: (u8, u8, u8),
    alpha: u8,
) {
    if alpha == 0 || px < 0 || py < 0 || px >= w as i64 || py >= h as i64 {
        return;
    }
    let idx = ((py as usize) * w + (px as usize)) * 4;
    let sa = alpha as u32;
    let da = buf[idx + 3] as u32;
    let out_a = sa + da * (255 - sa) / 255;
    if out_a == 0 {
        return;
    }
    let inv = 255 - sa;
    for (offset, v) in (0..3).zip([rgb.2 as u32, rgb.1 as u32, rgb.0 as u32]) {
        let premul = v * sa / 255;
        let dst = (buf[idx + offset] as u32) * inv / 255;
        buf[idx + offset] = premul.saturating_add(dst).min(255) as u8;
    }
    buf[idx + 3] = out_a as u8;
}

/// Pure BGRA premultiplied rasteriser for annotation shapes plus optional text.
/// `origin` is the window position in screen pixels and `size` its dimensions.
pub fn render_bgra(
    ann: &Annotation,
    origin: (i64, i64),
    size: (usize, usize),
    mask: Option<&TextMask>,
) -> Vec<u8> {
    let (w, h) = size;
    let mut buf = vec![0u8; w.saturating_mul(h).saturating_mul(4)];
    if w == 0 || h == 0 {
        return buf;
    }
    let cx = ann.x - origin.0;
    let cy = ann.y - origin.1;
    let r = ann.r;
    match ann.shape {
        Shape::Circle => {
            let x0 = (cx - r - 4).max(0);
            let x1 = (cx + r + 4).min(w as i64 - 1);
            let y0 = (cy - r - 4).max(0);
            let y1 = (cy + r + 4).min(h as i64 - 1);
            for py in y0..=y1 {
                for px in x0..=x1 {
                    let dx = (px - cx) as f64;
                    let dy = (py - cy) as f64;
                    let d = (dx * dx + dy * dy).sqrt();
                    let a = if (d - r as f64).abs() <= 2.5 {
                        230
                    } else if d < r as f64 {
                        28
                    } else {
                        0
                    };
                    premultiply_over(&mut buf, w, h, px, py, ann.color, a);
                }
            }
        }
        Shape::Highlight => {
            let x0 = (cx - 2 * r).max(0);
            let x1 = (cx + 2 * r).min(w as i64 - 1);
            let y0 = (cy - r).max(0);
            let y1 = (cy + r).min(h as i64 - 1);
            for py in y0..=y1 {
                for px in x0..=x1 {
                    let border = px - x0 <= 2 || x1 - px <= 2 || py - y0 <= 2 || y1 - py <= 2;
                    premultiply_over(
                        &mut buf,
                        w,
                        h,
                        px,
                        py,
                        ann.color,
                        if border { 210 } else { 70 },
                    );
                }
            }
        }
        Shape::Text => {}
    }
    if let Some(m) = mask {
        for my in 0..m.h {
            for mx in 0..m.w {
                let a = m.alpha[my * m.w + mx];
                if a > 0 {
                    premultiply_over(
                        &mut buf,
                        w,
                        h,
                        m.x - origin.0 + mx as i64,
                        m.y - origin.1 + my as i64,
                        ann.color,
                        a,
                    );
                }
            }
        }
    }
    buf
}

unsafe fn text_mask(
    ann: &Annotation,
    origin: (i64, i64),
    desktop: (usize, usize),
) -> Option<TextMask> {
    if ann.text.is_empty() {
        return None;
    }
    let x = ann.x - origin.0;
    let y = ann.y - origin.1;
    if x < 0 || y < 0 || x >= desktop.0 as i64 || y >= desktop.1 as i64 {
        return None;
    }
    let w = 1024usize.min(desktop.0.saturating_sub(x as usize));
    let h = 48usize.min(desktop.1.saturating_sub(y as usize));
    if w == 0 || h == 0 {
        return None;
    }
    let bmi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: w as i32,
            biHeight: -(h as i32), // top-down
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB,
            biSizeImage: (w * h * 4) as u32,
            ..Default::default()
        },
        ..Default::default()
    };
    let dc = CreateCompatibleDC(std::ptr::null_mut());
    if dc.is_null() {
        return None;
    }
    let mut bits: *mut std::ffi::c_void = std::ptr::null_mut();
    let bmp: HBITMAP =
        CreateDIBSection(dc, &bmi, DIB_RGB_COLORS, &mut bits, std::ptr::null_mut(), 0);
    if bmp.is_null() || bits.is_null() {
        DeleteDC(dc);
        return None;
    }
    let old_bmp = SelectObject(dc, bmp as HGDIOBJ);
    let font: HFONT = CreateFontW(
        -20,
        0,
        0,
        0,
        FW_NORMAL as i32,
        0,
        0,
        0,
        ANSI_CHARSET as u32,
        OUT_DEFAULT_PRECIS as u32,
        CLIP_DEFAULT_PRECIS as u32,
        DEFAULT_QUALITY as u32,
        (DEFAULT_PITCH | FF_DONTCARE) as u32,
        std::ptr::null(),
    );
    let old_font = if font.is_null() {
        std::ptr::null_mut()
    } else {
        SelectObject(dc, font as HGDIOBJ)
    };
    SetBkMode(dc, TRANSPARENT as i32);
    SetTextColor(dc, 0x00FF_FFFF);
    let units: Vec<u16> = ann.text.encode_utf16().collect();
    TextOutW(dc, 0, 0, units.as_ptr(), units.len() as i32);
    let raw = std::slice::from_raw_parts(bits as *const u8, w * h * 4);
    let alpha: Vec<u8> = raw
        .as_chunks::<4>()
        .0
        .iter()
        .map(|px| px[0].max(px[1]).max(px[2]))
        .collect();
    if !old_font.is_null() {
        SelectObject(dc, old_font);
    }
    if !font.is_null() {
        DeleteObject(font as HGDIOBJ);
    }
    SelectObject(dc, old_bmp);
    DeleteObject(bmp as HGDIOBJ);
    DeleteDC(dc);
    Some(TextMask {
        x: ann.x,
        y: ann.y,
        w,
        h,
        alpha,
    })
}

struct ActiveOverlay {
    hwnd: isize,
}

static ACTIVE: Mutex<Option<ActiveOverlay>> = Mutex::new(None);
static DESTROYED: AtomicBool = AtomicBool::new(true);
static CLASS_READY: AtomicBool = AtomicBool::new(false);

unsafe extern "system" fn overlay_proc(
    hwnd: HWND,
    msg: u32,
    _wparam: WPARAM,
    _lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_CLOSE => {
            DestroyWindow(hwnd);
            0
        }
        WM_DESTROY => {
            DESTROYED.store(true, Ordering::Release);
            0
        }
        _ => DefWindowProcW(hwnd, msg, _wparam, _lparam),
    }
}

unsafe fn ensure_class() -> bool {
    if CLASS_READY.load(Ordering::Acquire) {
        return true;
    }
    let instance = GetModuleHandleW(std::ptr::null());
    let mut wc: WNDCLASSEXW = std::mem::zeroed();
    wc.cbSize = std::mem::size_of::<WNDCLASSEXW>() as u32;
    wc.style = CS_HREDRAW | CS_VREDRAW;
    wc.lpfnWndProc = Some(overlay_proc);
    wc.hInstance = instance;
    wc.lpszClassName = CLASS_NAME.as_ptr();
    let atom = RegisterClassExW(&wc);
    if atom != 0 {
        CLASS_READY.store(true, Ordering::Release);
        true
    } else {
        // ERROR_CLASS_ALREADY_EXISTS (1410) is fine: another module registered it.
        windows_sys::Win32::Foundation::GetLastError() == 1410
    }
}

unsafe fn create_and_paint(origin: (i64, i64), size: (usize, usize), bgra: &[u8]) -> HWND {
    if !ensure_class() {
        return std::ptr::null_mut();
    }
    const EX_STYLE: u32 = WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_TRANSPARENT | WS_EX_NOACTIVATE;
    let instance = GetModuleHandleW(std::ptr::null());
    let hwnd = CreateWindowExW(
        EX_STYLE,
        CLASS_NAME.as_ptr() as PCWSTR,
        std::ptr::null(),
        WS_POPUP | WS_VISIBLE,
        origin.0 as i32,
        origin.1 as i32,
        size.0 as i32,
        size.1 as i32,
        std::ptr::null_mut(),
        std::ptr::null_mut(),
        instance,
        std::ptr::null(),
    );
    if hwnd.is_null() {
        return hwnd;
    }
    let bmi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: size.0 as i32,
            biHeight: -(size.1 as i32),
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB,
            biSizeImage: bgra.len() as u32,
            ..Default::default()
        },
        ..Default::default()
    };
    let dc = CreateCompatibleDC(std::ptr::null_mut());
    if dc.is_null() {
        DestroyWindow(hwnd);
        return std::ptr::null_mut();
    }
    let mut bits: *mut std::ffi::c_void = std::ptr::null_mut();
    let bmp = CreateDIBSection(dc, &bmi, DIB_RGB_COLORS, &mut bits, std::ptr::null_mut(), 0);
    if bmp.is_null() || bits.is_null() {
        if !bmp.is_null() {
            DeleteObject(bmp as HGDIOBJ);
        }
        DeleteDC(dc);
        DestroyWindow(hwnd);
        return std::ptr::null_mut();
    }
    let old = SelectObject(dc, bmp as HGDIOBJ);
    std::ptr::copy_nonoverlapping(bgra.as_ptr(), bits as *mut u8, bgra.len());
    let blend = BLENDFUNCTION {
        BlendOp: AC_SRC_OVER as u8,
        BlendFlags: 0,
        SourceConstantAlpha: 255,
        AlphaFormat: AC_SRC_ALPHA as u8,
    };
    let pt_dst = POINT {
        x: origin.0 as i32,
        y: origin.1 as i32,
    };
    let sz = SIZE {
        cx: size.0 as i32,
        cy: size.1 as i32,
    };
    let pt_src = POINT { x: 0, y: 0 };
    let ok = UpdateLayeredWindow(
        hwnd,
        std::ptr::null_mut(),
        &pt_dst,
        &sz,
        dc,
        &pt_src,
        0,
        &blend,
        ULW_ALPHA,
    );
    SelectObject(dc, old);
    DeleteObject(bmp as HGDIOBJ);
    DeleteDC(dc);
    if ok == 0 {
        DestroyWindow(hwnd);
        return std::ptr::null_mut();
    }
    hwnd
}

/// Dismiss the current overlay if one exists. Returns true when a window was
/// live and a close was posted; safe to call when no overlay exists.
pub fn clear() -> bool {
    let hwnd = {
        let mut guard = ACTIVE.lock().unwrap();
        match guard.take() {
            Some(a) => a.hwnd as HWND,
            None => return false,
        }
    };
    unsafe {
        if IsWindow(hwnd) != 0 {
            PostMessageW(hwnd, WM_CLOSE, 0, 0);
            let deadline = std::time::Instant::now() + std::time::Duration::from_millis(1000);
            while !DESTROYED.load(Ordering::Acquire) && std::time::Instant::now() < deadline {
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            true
        } else {
            DESTROYED.store(true, Ordering::Release);
            false
        }
    }
}

/// Draw an annotation on a dedicated, non-activating layered window and arm
/// the detached timer that destroys it after `ann.ms`.
pub fn draw(ann: &Annotation) -> Result<(), String> {
    let (vx, vy, vr, vb) = crate::virtual_rect();
    let origin = (vx as i64, vy as i64);
    let size = (
        (vr as i64 - vx as i64).clamp(1, 16384) as usize,
        (vb as i64 - vy as i64).clamp(1, 16384) as usize,
    );
    let mask = unsafe { text_mask(ann, origin, size) };
    let bgra = render_bgra(ann, origin, size, mask.as_ref());
    clear();
    DESTROYED.store(false, Ordering::Release);

    let ms = ann.ms;
    let (ready_tx, ready_rx) = std::sync::mpsc::channel::<isize>();
    let thread = std::thread::Builder::new()
        .name("hand-overlay".to_string())
        .spawn(move || {
            let hwnd = unsafe { create_and_paint(origin, size, &bgra) };
            if hwnd.is_null() {
                DESTROYED.store(true, Ordering::Release);
                let _ = ready_tx.send(0);
                return;
            }
            {
                let mut guard = ACTIVE.lock().unwrap();
                *guard = Some(ActiveOverlay {
                    hwnd: hwnd as isize,
                });
            }
            let _ = ready_tx.send(hwnd as isize);
            let timer_hwnd = hwnd as usize;
            std::thread::Builder::new()
                .name("hand-overlay-timer".to_string())
                .spawn(move || {
                    std::thread::sleep(std::time::Duration::from_millis(ms));
                    unsafe {
                        if IsWindow(timer_hwnd as HWND) != 0 {
                            PostMessageW(timer_hwnd as HWND, WM_CLOSE, 0, 0);
                        }
                    }
                })
                .ok();
            let mut msg: MSG = unsafe { std::mem::zeroed() };
            loop {
                let ret = unsafe { GetMessageW(&mut msg, hwnd, 0, 0) };
                if ret <= 0 {
                    break;
                }
            }
            DESTROYED.store(true, Ordering::Release);
        });
    match thread {
        Ok(_) => match ready_rx.recv_timeout(std::time::Duration::from_secs(2)) {
            Ok(hwnd) if hwnd != 0 => Ok(()),
            Ok(_) => Err("overlay_unavailable: layered window creation failed".to_string()),
            Err(e) => Err(format!(
                "overlay_unavailable: overlay window did not become ready: {e}"
            )),
        },
        Err(e) => {
            DESTROYED.store(true, Ordering::Release);
            Err(format!(
                "overlay_unavailable: cannot start overlay thread: {e}"
            ))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn obj(pairs: Vec<(&str, Value)>) -> Map<String, Value> {
        pairs.into_iter().map(|(k, v)| (k.to_string(), v)).collect()
    }

    #[test]
    fn color_parsing_accepts_six_and_three_digit_hex_and_refuses_garbage() {
        assert_eq!(parse_color("#F9726E").unwrap(), (0xF9, 0x72, 0x6E));
        assert_eq!(parse_color("#f00").unwrap(), (0xFF, 0x00, 0x00));
        assert!(parse_color("F9726E").is_err());
        assert!(parse_color("#12345").is_err());
        assert!(parse_color("#GGGGGG").is_err());
    }

    #[test]
    fn annotation_parsing_defaults_shape_color_radius_and_ms() {
        let a =
            parse_annotation(&obj(vec![("x", Value::from(100)), ("y", Value::from(200))])).unwrap();
        assert_eq!(a.shape, Shape::Circle);
        assert_eq!(a.color, DEFAULT_COLOR);
        assert_eq!(a.r, DEFAULT_R);
        assert_eq!(a.ms, DEFAULT_MS);
        let t = parse_annotation(&obj(vec![
            ("x", Value::from(10)),
            ("y", Value::from(20)),
            ("text", Value::from("look here")),
            ("color", Value::from("#00ff00")),
            ("r", Value::from(9999)),
            ("ms", Value::from(1)),
        ]))
        .unwrap();
        assert_eq!(t.shape, Shape::Text);
        assert_eq!(t.text, "look here");
        assert_eq!(t.color, (0, 255, 0));
        assert_eq!(t.r, MAX_R);
        assert_eq!(t.ms, MIN_MS);
        let h = parse_annotation(&obj(vec![
            ("x", Value::from(1)),
            ("y", Value::from(2)),
            ("shape", Value::from("highlight")),
        ]))
        .unwrap();
        assert_eq!(h.shape, Shape::Highlight);
        assert!(parse_annotation(&obj(vec![("x", Value::from(1))])).is_err());
        assert!(parse_annotation(&obj(vec![
            ("x", Value::from(1)),
            ("y", Value::from(2)),
            ("shape", Value::from("arrow")),
        ]))
        .is_err());
    }

    #[test]
    fn render_bgra_produces_premultiplied_pixels_and_stays_bounded() {
        let mut ad = obj(vec![
            ("x", Value::from(10)),
            ("y", Value::from(10)),
            ("shape", Value::from("circle")),
            ("r", Value::from(5)),
            ("color", Value::from("#F9726E")),
        ]);
        let ann = parse_annotation(&ad).unwrap();
        let buf = render_bgra(&ann, (0, 0), (40, 40), None);
        assert_eq!(buf.len(), 40 * 40 * 4);
        assert_eq!(&buf[0..4], &[0, 0, 0, 0], "corner stays transparent");
        let ring = (10 * 40 + 15) * 4;
        assert_eq!(buf[ring + 3], 230);
        assert_eq!(buf[ring], (0x6E_u32 * 230 / 255) as u8, "B premultiplied");
        assert_eq!(
            buf[ring + 2],
            (0xF9_u32 * 230 / 255) as u8,
            "R premultiplied"
        );
        for chunk in buf.as_chunks::<4>().0 {
            assert!(
                chunk[0] as u32 <= chunk[3] as u32
                    && chunk[1] as u32 <= chunk[3] as u32
                    && chunk[2] as u32 <= chunk[3] as u32,
                "every channel must be <= alpha"
            );
        }
        ad.insert("shape".to_string(), Value::from("highlight"));
        let hl = parse_annotation(&ad).unwrap();
        let hbuf = render_bgra(&hl, (0, 0), (40, 40), None);
        assert!(hbuf.iter().any(|b| *b > 0));
        assert_eq!(render_bgra(&hl, (0, 0), (0, 0), None).len(), 0);
    }

    #[test]
    fn unit_tests_never_create_an_overlay_window() {
        assert!(!clear(), "no live overlay in unit tests");
    }
}
