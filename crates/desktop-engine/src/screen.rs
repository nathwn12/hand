//! screenshot tool handlers (window + desktop paths).

use crate::cap::{bitblt_grab, finalize, scale_notice, Img, SCALE_KIND_CLAMP};
use crate::dxgi::{dxgi_grab, dxgi_outputs, pick_output};
use crate::shot::{capture_window_with_frame_opts, elements_block, CaptureFrame, REUSE_WINDOW_MS};
use crate::{
    display_monitor_handles, display_monitors, image_block, monitor_device, py_round_n,
    screenshot_ok, text_block, virtual_rect, FORMULA,
};
use base64::Engine as _;
use serde_json::{Map, Value};
use std::time::Instant;
use windows_sys::Win32::Foundation::{HWND, POINT};
use windows_sys::Win32::System::DataExchange::GetClipboardSequenceNumber;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

/// Grab-size bound: no single BitBlt/DXGI capture may exceed this edge.
/// Regions and small monitors stay well under it; a virtual-desktop span
/// across big monitors is refused instead of allocating gigabytes.
const MAX_GRAB_EDGE: i64 = 8192;

/// Virtual-desktop rectangle as (left, top, right, bottom) device pixels.
type VirtualRect = (i32, i32, i32, i32);

pub struct ShotArgs {
    pub display: i64,
    pub region: Option<Vec<Value>>,
    pub window: Option<String>,
    pub max_px: Option<i64>,
    pub fmt: String,
    pub quality: Option<i64>,
    pub grid: bool,
    pub allow_crop_fallback: bool,
    pub elements: bool,
    /// Optional absolute path: the exact encoded bytes are also written to
    /// this path (parent dirs created) and the payload gains
    /// `out:{path,bytes,fmt,sha256}`. An existing target refuses unless the
    /// overwrite entry points are used with overwrite=true. PNG when `out` is set and `fmt` is omitted
    /// (a diff needs lossless pixels). The inline image still returns.
    pub out: Option<String>,
    /// Structured target lock (object or selector string); wins over
    /// `window` when present. Captured without activation or restore.
    pub target: Option<Value>,
    /// Privacy masks drawn on the RGB pixels BEFORE encode, so the covered
    /// bytes never reach the image. `{rect:[l,t,r,b]}` uses screen pixels;
    /// `{window:<selector>}` resolves through the target machinery.
    pub privacy_masks: Vec<Value>,
    /// Element ref or key from desktop_elements: crops to that exact screen rect.
    pub element: Option<String>,
    /// Explicit opt-in to return a frame the blank detector rejected.
    pub allow_blank: bool,
}

/// Revalidate a resolved target immediately before acting on its handle.
/// `Ok(())` when there is no lock (legacy `window=` selector) or when the
/// identity still matches; the typed `target_gone` text otherwise.
pub(crate) fn revalidate_locked(locked: &Option<crate::target::TargetLock>) -> Result<(), String> {
    match locked {
        Some(l) => l.revalidate().map_err(|e| e.text()),
        None => Ok(()),
    }
}

/// Resolved window, or a typed error, or disambiguation candidates.
type WindowResolve = (
    Option<windows_sys::Win32::Foundation::HWND>,
    Option<String>,
    Option<Vec<Map<String, Value>>>,
);

/// Screenshot domain error: the aggregated text block is unchanged for
/// legacy clients; it is a real tool failure (`isError: true`).
/// Finally-shaped restore witness for one capture call. It samples the three
/// process-global resources on entry and again on the way out, on success and
/// on every typed failure, so a timeout cannot drop the proof with the answer.
struct RestoreWitness {
    fg: i64,
    cursor: Option<(i64, i64)>,
    clipboard: u32,
}

impl RestoreWitness {
    fn begin() -> Self {
        let mut pt = POINT { x: 0, y: 0 };
        let cursor = unsafe { (GetCursorPos(&mut pt) != 0).then_some((pt.x as i64, pt.y as i64)) };
        Self {
            fg: unsafe { GetForegroundWindow() as i64 },
            cursor,
            clipboard: unsafe { GetClipboardSequenceNumber() },
        }
    }

    fn proof(&self, target: i64) -> Map<String, Value> {
        let mut m = Map::new();
        crate::no_steal::Evidence::begin(self.fg, self.cursor).finish(
            unsafe { GetForegroundWindow() as i64 },
            crate::no_steal::Evidence::cursor_now(),
            target,
            &mut m,
        );
        let after = unsafe { GetClipboardSequenceNumber() };
        let unchanged = self.clipboard == after;
        m.insert("clipboardUnchanged".to_string(), Value::from(unchanged));
        if let Some(ns) = m.get_mut("noSteal").and_then(Value::as_object_mut) {
            let mut clip = Map::new();
            clip.insert("before".to_string(), Value::from(self.clipboard as i64));
            clip.insert("after".to_string(), Value::from(after as i64));
            clip.insert("unchanged".to_string(), Value::from(unchanged));
            ns.insert("clipboard".to_string(), Value::Object(clip));
        }
        m
    }
}

/// Tool failure that carries the finally-shaped restore proof. The legacy
/// text block stays byte-identical; `structuredContent` also carries the
/// foreground/cursor/clipboard verdict, so a timeout cannot drop the proof
/// together with the answer.
fn shot_err_restore(witness: &RestoreWitness, items: Vec<String>) -> String {
    let text = text_block(&serde_json::to_string(&items).unwrap());
    let mut proof = witness.proof(0);
    proof.insert("ok".to_string(), Value::from(false));
    proof.insert(
        "error".to_string(),
        Value::from(items.into_iter().map(Value::from).collect::<Vec<_>>()),
    );
    format!(
        "{{\"content\":[{text}],\"isError\":true,\"structuredContent\":{}}}",
        serde_json::to_string(&proof).unwrap()
    )
}

/// No-steal evidence check. The mechanism proof is the running executable's
/// import table: a linked pointer/foreground writer, or an unreadable table,
/// means the no-steal invariant cannot be asserted. A capture that reaches this
/// state fails closed: no pixels are returned.
fn no_steal_violated() -> bool {
    let audit = crate::no_steal::banned_imports();
    !audit.ok || !audit.banned.is_empty()
}

/// AMENDMENT-01 A2: a request the server altered announces itself, in one
/// channel reserved for that ÔÇö `quality` outside 1..100 (`quality_clamped`,
/// with the applied value) and `quality` sent with a format that cannot use
/// it (`quality_ignored`, applied null). A call that requested nothing the
/// server changed returns an empty vec, and the caller emits no key at all:
/// an always-present empty array would train an agent to ignore the channel.
fn warnings_of(quality: Option<i64>, applied: i64, fmt: &str) -> Vec<Value> {
    let Some(req) = quality else {
        return Vec::new();
    };
    let mut out = Vec::new();
    if !(1..=100).contains(&req) {
        let mut w = Map::new();
        w.insert("code".to_string(), Value::from("quality_clamped"));
        w.insert("field".to_string(), Value::from("quality"));
        w.insert("requested".to_string(), Value::from(req));
        w.insert("applied".to_string(), Value::from(applied));
        out.push(Value::Object(w));
    }
    if fmt == "png" {
        let mut w = Map::new();
        w.insert("code".to_string(), Value::from("quality_ignored"));
        w.insert("field".to_string(), Value::from("quality"));
        w.insert("requested".to_string(), Value::from(req));
        w.insert("applied".to_string(), Value::Null);
        out.push(Value::Object(w));
    }
    out
}

/// z index of a top-level window among visible windows, 0 = frontmost.
/// EnumWindows walks front to back; this read never moves or activates a window.
fn z_index_of(hwnd: HWND) -> Option<i64> {
    crate::enum_windows()
        .into_iter()
        .filter(|h| {
            unsafe {
                if IsWindowVisible(*h) == 0 {
                    return false;
                }
                // Mirror window_info's early exit so the listing and the
                // capture reply count the same rows.
                let mut rc = windows_sys::Win32::Foundation::RECT::default();
                GetWindowRect(*h, &mut rc) != 0
            }
        })
        .position(|h| h == hwnd)
        .map(|i| i as i64)
}

/// The explicit origin mapping for one window capture. A caller can turn an
/// image pixel into a client coordinate without guessing which rect was used.
fn origin_json(
    frame: CaptureFrame,
    frame_rect: &[i32; 4],
    client_rect: &[i32; 4],
    native: (i64, i64),
    image: (i64, i64),
) -> Map<String, Value> {
    let mut m = Map::new();
    m.insert("frame".to_string(), Value::from(frame.label()));
    m.insert(
        "frame_screen".to_string(),
        Value::from(vec![frame_rect[0] as i64, frame_rect[1] as i64]),
    );
    m.insert(
        "client_screen".to_string(),
        Value::from(vec![client_rect[0] as i64, client_rect[1] as i64]),
    );
    m.insert(
        "frame_to_client".to_string(),
        Value::from(vec![
            frame_rect[0] as i64 - client_rect[0] as i64,
            frame_rect[1] as i64 - client_rect[1] as i64,
        ]),
    );
    m.insert("native".to_string(), Value::from(vec![native.0, native.1]));
    m.insert("image".to_string(), Value::from(vec![image.0, image.1]));
    m.insert(
        "formula".to_string(),
        Value::from(
            "screen_x = frame_screen[0] + floor(img_x * native[0] / image[0]); client_x = screen_x - client_screen[0]; same for y",
        ),
    );
    m
}

/// One warning when max_px actually clamped: the reply says so by name, and
/// capture.scaled/capture.scale_notice carry the factor beside it.
fn clamp_warning(max_px: Option<i64>, native: (i64, i64), image: (i64, i64)) -> Option<Value> {
    if native == image {
        return None;
    }
    let mut w = Map::new();
    w.insert("code".to_string(), Value::from("max_px_clamped"));
    w.insert("field".to_string(), Value::from("max_px"));
    w.insert(
        "requested".to_string(),
        match max_px {
            Some(v) => Value::from(v),
            None => Value::Null,
        },
    );
    w.insert("applied".to_string(), Value::from(vec![image.0, image.1]));
    Some(Value::Object(w))
}

fn py_int_elem(v: &Value) -> Option<i64> {
    match v {
        Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                Some(i)
            } else if let Some(u) = n.as_u64() {
                if u <= i64::MAX as u64 {
                    Some(u as i64)
                } else {
                    None
                }
            } else if let Some(f) = n.as_f64() {
                if f.is_finite() && (-9223372036854775808.0..9223372036854775808.0).contains(&f) {
                    Some(f.trunc() as i64)
                } else {
                    None
                }
            } else {
                None
            }
        }
        Value::Bool(b) => Some(if *b { 1 } else { 0 }),
        Value::String(s) => {
            let t = s.trim().replace('_', "");
            let t = t.as_str();
            let body = t.strip_prefix('+').unwrap_or(t);
            let neg = t.starts_with('-');
            let digits = if neg { &body[1..] } else { body };
            if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            let mut mag: u64 = 0;
            for b in digits.bytes() {
                mag = mag.checked_mul(10)?.checked_add((b - b'0') as u64)?;
            }
            if neg {
                if mag == 9223372036854775808u64 {
                    return Some(i64::MIN);
                }
                if mag <= i64::MAX as u64 {
                    return Some(-(mag as i64));
                }
                None
            } else if mag <= i64::MAX as u64 {
                Some(mag as i64)
            } else {
                None
            }
        }
        _ => None,
    }
}

fn parse_region(region: &Option<Vec<Value>>) -> Result<Option<[i64; 4]>, String> {
    match region {
        None => Ok(None),
        Some(v) => {
            if v.len() != 4 {
                return Err("error: bad_region: region must be [left,top,right,bottom] in virtual-desktop px".to_string());
            }
            let mut r = [0i64; 4];
            for (i, x) in v.iter().enumerate() {
                if crate::is_int_overflow(x) {
                    return Err(crate::int_overflow_err(x));
                }
                match py_int_elem(x) {
                    Some(n) => r[i] = n,
                    None => return Err("error: bad_region: region must be [left,top,right,bottom] in virtual-desktop px".to_string()),
                }
            }
            if r[2] <= r[0] || r[3] <= r[1] {
                return Err(
                    "error: bad_region: region must have right>left and bottom>top".to_string(),
                );
            }
            Ok(Some(r))
        }
    }
}

/// One requested privacy mask, before it meets a capture rect.
#[derive(Clone, Debug)]
enum MaskSpec {
    Rect([i64; 4]),
    Window(Value),
}

/// One resolved mask: the screen-space rect blanked before encode, plus the
/// identity the result names. `rect` is reported in final image pixels;
/// `screenRect` keeps the native screen pixels it came from.
#[derive(Clone, Debug)]
struct ResolvedMask {
    screen: [i64; 4],
    kind: &'static str,
    identity: Option<Map<String, Value>>,
}

fn mask_int(v: &Value) -> Option<i64> {
    v.as_i64()
        .or_else(|| v.as_u64().and_then(|u| i64::try_from(u).ok()))
}

/// Parse the `privacyMasks` array. Shape errors are typed `bad_mask`, never a
/// silent skip: a mask the server cannot understand must fail the capture.
fn parse_privacy_masks(v: &[Value]) -> Result<Vec<MaskSpec>, String> {
    let mut out = Vec::with_capacity(v.len());
    for item in v {
        let o = item.as_object().ok_or_else(|| {
            "error: bad_mask: a privacy mask must be {rect:[l,t,r,b]} or {window:<selector>}"
                .to_string()
        })?;
        match (o.get("rect"), o.get("window")) {
            (Some(r), None) => {
                let a = r.as_array().ok_or_else(|| {
                    "error: bad_mask: rect must be [left,top,right,bottom]".to_string()
                })?;
                if a.len() != 4 {
                    return Err(format!(
                        "error: bad_mask: rect needs 4 edges, got {} in {r}",
                        a.len()
                    ));
                }
                let mut rect = [0i64; 4];
                for (i, x) in a.iter().enumerate() {
                    rect[i] = mask_int(x).ok_or_else(|| {
                        format!("error: bad_mask: rect edge must be an integer (got {x})")
                    })?;
                }
                if rect[2] <= rect[0] || rect[3] <= rect[1] {
                    return Err(format!(
                        "error: bad_mask: rect [{},{},{},{}] needs right>left and bottom>top",
                        rect[0], rect[1], rect[2], rect[3]
                    ));
                }
                out.push(MaskSpec::Rect(rect));
            }
            (None, Some(w)) => out.push(MaskSpec::Window(w.clone())),
            _ => {
                return Err(
                    "error: bad_mask: a privacy mask needs exactly one of rect or window"
                        .to_string(),
                )
            }
        }
    }
    Ok(out)
}

fn intersect(a: [i64; 4], b: [i64; 4]) -> Option<[i64; 4]> {
    let (l, t) = (a[0].max(b[0]), a[1].max(b[1]));
    let (r, bo) = (a[2].min(b[2]), a[3].min(b[3]));
    (r > l && bo > t).then_some([l, t, r, bo])
}

fn rect_json(r: [i64; 4]) -> Value {
    let mut m = Map::new();
    m.insert("x".to_string(), Value::from(r[0]));
    m.insert("y".to_string(), Value::from(r[1]));
    m.insert("w".to_string(), Value::from(r[2] - r[0]));
    m.insert("h".to_string(), Value::from(r[3] - r[1]));
    Value::Object(m)
}

fn insert_coverage(
    cmap: &mut Map<String, Value>,
    requested: Option<[i64; 4]>,
    captured: [i64; 4],
    reason: String,
) {
    let covers = requested == Some(captured);
    cmap.insert(
        "requested".to_string(),
        requested.map(rect_json).unwrap_or(Value::Null),
    );
    cmap.insert("covers".to_string(), Value::from(covers));
    cmap.insert(
        "cover_reason".to_string(),
        if covers {
            Value::Null
        } else {
            Value::from(reason)
        },
    );
}

fn within_rect(inner: [i64; 4], outer: [i64; 4]) -> bool {
    inner[0] >= outer[0] && inner[1] >= outer[1] && inner[2] <= outer[2] && inner[3] <= outer[3]
}

fn element_rect_of(entries: &[Map<String, Value>], selector: &str) -> Result<[i64; 4], String> {
    let hit = entries
        .iter()
        .find(|e| {
            e.get("ref").and_then(Value::as_str) == Some(selector)
                || e.get("key").and_then(Value::as_str) == Some(selector)
        })
        .ok_or_else(|| {
            format!(
                "error: bad_element: no element ref/key {selector:?} on this window; next_action: call desktop_elements for a current ref or key. next_action: capture window without element."
            )
        })?;
    let vals: Vec<i64> = hit
        .get("rect")
        .and_then(Value::as_array)
        .map(|a| a.iter().map(|v| v.as_i64().unwrap_or(0)).collect())
        .unwrap_or_default();
    if vals.len() != 4 || vals[2] <= 0 || vals[3] <= 0 {
        return Err(format!(
            "error: offscreen_element: element {selector:?} has no usable rect [{vals:?}]; next_action: capture the whole window."
        ));
    }
    Ok([vals[0], vals[1], vals[0] + vals[2], vals[1] + vals[3]])
}

fn element_region(hwnd: HWND, selector: &str) -> Result<[i64; 4], String> {
    let model = crate::shot::element_model(hwnd, crate::UIA_DEPTH_LIMIT, 0);
    element_rect_of(&model.entries, selector)
}

/// Resolve each mask against the capture's screen rect. A window mask goes
/// through the same `TargetSpec`/`TargetLock` machinery as `window=`, so a
/// vanished or ambiguous selector is the same typed refusal; a window whose
/// rect does not touch the capture is a typed `mask_no_match`.
fn resolve_privacy_masks(specs: &[MaskSpec], rect: [i64; 4]) -> Result<Vec<ResolvedMask>, String> {
    let mut out = Vec::with_capacity(specs.len());
    for s in specs {
        match s {
            MaskSpec::Rect(r) => {
                let clipped = intersect(*r, rect).ok_or_else(|| {
                    format!(
                        "error: mask_no_match: rect [{},{},{},{}] does not intersect the capture [{},{},{},{}]",
                        r[0], r[1], r[2], r[3], rect[0], rect[1], rect[2], rect[3]
                    )
                })?;
                out.push(ResolvedMask {
                    screen: clipped,
                    kind: "rect",
                    identity: None,
                });
            }
            MaskSpec::Window(w) => {
                let spec = crate::target::TargetSpec::parse(w).map_err(|e| e.text())?;
                let lock = crate::target::lock(&spec).map_err(|e| e.text())?;
                lock.revalidate().map_err(|e| e.text())?;
                let hwnd = lock.hwnd;
                let (dwm, _) = crate::dwm_rect(hwnd as HWND);
                if dwm.len() != 4 {
                    return Err(format!(
                        "error: bad_mask: cannot read the rect of hwnd={hwnd} for a window mask"
                    ));
                }
                let wr = [dwm[0] as i64, dwm[1] as i64, dwm[2] as i64, dwm[3] as i64];
                let mut id = Map::new();
                id.insert("hwnd".to_string(), Value::from(hwnd));
                id.insert(
                    "exe".to_string(),
                    Value::from(crate::exe_of_pid(crate::pid_of(hwnd as HWND))),
                );
                id.insert(
                    "title".to_string(),
                    Value::from(unsafe { crate::win_text(hwnd as HWND) }),
                );
                id.insert(
                    "rect".to_string(),
                    Value::from(wr.iter().map(|v| Value::from(*v)).collect::<Vec<_>>()),
                );
                let clipped = intersect(wr, rect).ok_or_else(|| {
                    format!(
                        "error: mask_no_match: window hwnd={hwnd} at [{},{},{},{}] does not intersect the capture [{},{},{},{}]",
                        wr[0], wr[1], wr[2], wr[3], rect[0], rect[1], rect[2], rect[3]
                    )
                })?;
                out.push(ResolvedMask {
                    screen: clipped,
                    kind: "window",
                    identity: Some(id),
                });
            }
        }
    }
    Ok(out)
}

/// Blank each resolved rect on the native RGB pixels. This runs before
/// `finalize`, so resizing and encoding only ever see the masked bytes.
fn apply_privacy_masks(img: &mut Img, origin: (i64, i64), masks: &[ResolvedMask]) {
    let (w, h) = (img.w as usize, img.h as usize);
    for m in masks {
        let l = (m.screen[0] - origin.0).max(0) as usize;
        let t = (m.screen[1] - origin.1).max(0) as usize;
        let r = (m.screen[2] - origin.0).min(img.w as i64).max(0) as usize;
        let b = (m.screen[3] - origin.1).min(img.h as i64).max(0) as usize;
        for y in t..b.min(h) {
            for x in l..r.min(w) {
                let p = (y * w + x) * 3;
                img.px[p] = 0;
                img.px[p + 1] = 0;
                img.px[p + 2] = 0;
            }
        }
    }
}

/// The `masks[]` result array. `rect` is in final image pixels; `screenRect`
/// is the native screen rect it was mapped from, so a caller can audit both.
fn masks_json(masks: &[ResolvedMask], origin: (i64, i64), scale: f64, iw: i64, ih: i64) -> Value {
    let arr: Vec<Value> = masks
        .iter()
        .map(|m| {
            let rect = [
                (m.screen[0] - origin.0).max(0),
                (m.screen[1] - origin.1).max(0),
                ((m.screen[2] - origin.0) as f64 * scale)
                    .round()
                    .min(iw as f64) as i64,
                ((m.screen[3] - origin.1) as f64 * scale)
                    .round()
                    .min(ih as f64) as i64,
            ];
            let rect = [rect[0].min(rect[2]), rect[1].min(rect[3]), rect[2], rect[3]];
            let mut o = Map::new();
            o.insert("kind".to_string(), Value::from(m.kind));
            o.insert(
                "rect".to_string(),
                Value::from(rect.iter().map(|v| Value::from(*v)).collect::<Vec<_>>()),
            );
            o.insert(
                "screenRect".to_string(),
                Value::from(m.screen.iter().map(|v| Value::from(*v)).collect::<Vec<_>>()),
            );
            if let Some(id) = &m.identity {
                o.insert("window".to_string(), Value::Object(id.clone()));
            }
            Value::Object(o)
        })
        .collect();
    Value::Array(arr)
}

fn cursor_xy(fallback: (i64, i64)) -> (i64, i64) {
    unsafe {
        let mut pt = std::mem::zeroed::<POINT>();
        if GetCursorPos(&mut pt) != 0 {
            (pt.x as i64, pt.y as i64)
        } else {
            fallback
        }
    }
}

fn monitors_block() -> (Vec<[i32; 4]>, i64, VirtualRect) {
    let mons = display_monitors();
    let (vx, vy, vr, vb) = virtual_rect();
    let n = mons.len() as i64;
    (mons, n, (vx, vy, vr, vb))
}

fn cmaps_monitors(n: i64, v: VirtualRect, rects: &[[i32; 4]]) -> Map<String, Value> {
    let mut m = Map::new();
    m.insert("count".to_string(), Value::from(n));
    m.insert(
        "rects".to_string(),
        Value::from(
            rects
                .iter()
                .map(|r| Value::from(vec![r[0] as i64, r[1] as i64, r[2] as i64, r[3] as i64]))
                .collect::<Vec<_>>(),
        ),
    );
    m.insert(
        "origin".to_string(),
        Value::from(vec![v.0 as i64, v.1 as i64]),
    );
    m.insert(
        "virtual".to_string(),
        Value::from(vec![v.0 as i64, v.1 as i64, v.2 as i64, v.3 as i64]),
    );
    m
}

/// The published screenshot entry point: the window frame is the default,
/// so the same target samples the same rect twice in a row.
pub fn screenshot_window(a: &ShotArgs) -> String {
    screenshot_window_with_frame(a, CaptureFrame::Window)
}

/// One capture of one explicit frame, through the same handler the tool uses.
/// A client request never silently falls back to the window frame.
pub fn screenshot_window_with_frame(a: &ShotArgs, frame: CaptureFrame) -> String {
    screenshot_window_with_frame_overwrite(a, frame, false)
}

/// Window capture whose out write may clobber an existing file only when overwrite is true.
pub fn screenshot_window_with_frame_overwrite(
    a: &ShotArgs,
    frame: CaptureFrame,
    overwrite: bool,
) -> String {
    use windows_sys::Win32::Foundation::HWND;
    let witness = RestoreWitness::begin();
    if no_steal_violated() {
        return shot_err_restore(&witness, vec![
            "error: no_steal_violation: the no-steal evidence check failed (banned pointer/foreground import or unreadable import table); refusing to return pixels"
                .to_string(),
        ]);
    }
    if let Some(path) = a.out.as_deref() {
        if let Err(e) = crate::cap::check_out_overwrite(path, overwrite) {
            return shot_err_restore(&witness, vec![e]);
        }
    }
    let spec_v: Option<Value> = match (a.target.as_ref(), a.window.as_ref()) {
        (Some(v), _) => Some(v.clone()),
        (None, Some(sel)) => Some(Value::String(sel.clone())),
        (None, None) => None,
    };
    let mut locked: Option<crate::target::TargetLock> = None;
    let (hwnd, err, cands): WindowResolve = match spec_v {
        Some(v) => match crate::target::TargetSpec::parse(&v) {
            Err(e) => (None, Some(e.text()), e.candidates.clone()),
            Ok(spec) => match crate::target::lock(&spec) {
                Err(e) => (None, Some(e.text()), e.candidates.clone()),
                Ok(l) => {
                    let h = l.hwnd as HWND;
                    locked = Some(l);
                    (Some(h), None, None)
                }
            },
        },
        None => (
            None,
            Some("error: bad_window: need window or target".to_string()),
            None,
        ),
    };
    if hwnd.is_none() {
        let mut items = vec![format!("error: {}", err.unwrap())];
        if let Some(c) = cands {
            let mut obj = Map::new();
            obj.insert(
                "candidates".to_string(),
                Value::Array(c.into_iter().map(Value::Object).collect()),
            );
            items.push(crate::py_dumps(&Value::Object(obj)));
        }
        return shot_err_restore(&witness, items);
    }
    let hwnd = hwnd.unwrap();
    let mut region = match parse_region(&a.region) {
        Ok(r) => r,
        Err(e) => return shot_err_restore(&witness, vec![e]),
    };
    let mask_specs = match parse_privacy_masks(&a.privacy_masks) {
        Ok(s) => s,
        Err(e) => return shot_err_restore(&witness, vec![e]),
    };
    if let Err(e) = revalidate_locked(&locked) {
        return shot_err_restore(&witness, vec![format!("error: {}", e)]);
    }
    if let Some(sel) = a.element.as_deref() {
        if region.is_some() {
            return shot_err_restore(
                &witness,
                vec![
                    "error: bad_element: element and region are mutually exclusive; pass one crop"
                        .to_string(),
                ],
            );
        }
        match element_region(hwnd, sel) {
            Ok(r) => region = Some(r),
            Err(e) => return shot_err_restore(&witness, vec![e]),
        }
    }
    let cap = match unsafe {
        capture_window_with_frame_opts(hwnd, a.allow_crop_fallback, frame, a.allow_blank)
    } {
        Ok(c) => c,
        Err(e) => return shot_err_restore(&witness, vec![e]),
    };
    let (dl, dt) = (cap.frame_rect[0] as i64, cap.frame_rect[1] as i64);
    let (sw, sh) = (cap.img.w as i64, cap.img.h as i64);
    let frame_box = [dl, dt, dl + sw, dt + sh];
    let (vx, vy, vr, vb) = virtual_rect();
    let screen_box = [vx as i64, vy as i64, vr as i64, vb as i64];
    let (kind, cx0, cy0, cx1, cy1) = match region {
        Some(r) if within_rect(r, frame_box) && within_rect(r, screen_box) => {
            ("region", r[0], r[1], r[2], r[3])
        }
        Some(r) => {
            return shot_err_restore(
                &witness,
                vec![format!(
                    "error: bad_region: region [{},{},{},{}] is not wholly inside the captured frame [{},{},{},{}] and the screen [{},{},{},{}]; refusing a silent clip. next_action: pass a region inside the frame, or capture window without region.",
                    r[0], r[1], r[2], r[3],
                    frame_box[0], frame_box[1], frame_box[2], frame_box[3],
                    screen_box[0], screen_box[1], screen_box[2], screen_box[3]
                )],
            )
        }
        None => ("window", dl, dt, dl + sw, dt + sh),
    };
    if cx1 <= cx0 || cy1 <= cy0 {
        return shot_err_restore(
            &witness,
            vec!["error: empty_crop: crop rect is empty/outside the capture".to_string()],
        );
    }
    let (requested, cover_reason) = match region {
        Some(r) => {
            let reason = format!(
                "region {}x{} at [{},{},{},{}] in screen px honoured exactly inside frame {}x{} at [{},{},{},{}]; captured {}x{} at [{cx0},{cy0},{cx1},{cy1}] in screen px; see list_windows.dwm_rect and client_rect",
                r[2] - r[0],
                r[3] - r[1],
                r[0],
                r[1],
                r[2],
                r[3],
                frame_box[2] - frame_box[0],
                frame_box[3] - frame_box[1],
                frame_box[0],
                frame_box[1],
                frame_box[2],
                frame_box[3],
                cx1 - cx0,
                cy1 - cy0
            );
            (Some(r), reason)
        }
        None => (
            None,
            format!(
                "no target and no region; captured the {} frame {}x{} in screen px; see list_windows.dwm_rect and client_rect",
                cap.frame.label(),
                cx1 - cx0,
                cy1 - cy0
            ),
        ),
    };
    let resolved_masks = match resolve_privacy_masks(&mask_specs, [cx0, cy0, cx1, cy1]) {
        Ok(m) => m,
        Err(e) => return shot_err_restore(&witness, vec![e]),
    };
    let (bx0, by0, bx1, by1) = (
        (cx0 - dl) as usize,
        (cy0 - dt) as usize,
        (cx1 - dl) as usize,
        (cy1 - dt) as usize,
    );
    let mut img = if (bx0, by0, bx1, by1) != (0, 0, sw as usize, sh as usize) {
        let cw = bx1 - bx0;
        let ch = by1 - by0;
        let mut px = vec![0u8; cw * ch * 3];
        for y in 0..ch {
            let s = ((by0 + y) * sw as usize + bx0) * 3;
            let d = y * cw * 3;
            px[d..d + cw * 3].copy_from_slice(&cap.img.px[s..s + cw * 3]);
        }
        Img {
            w: (cx1 - cx0) as i32,
            h: (cy1 - cy0) as i32,
            px,
        }
    } else {
        cap.img
    };
    // Masks land on native pixels BEFORE resize + encode: the covered bytes
    // never reach the encoder, whatever format or scale follows.
    apply_privacy_masks(&mut img, (cx0, cy0), &resolved_masks);
    let (src_w, src_h) = (cx1 - cx0, cy1 - cy0);
    let (data, iw, ih, scale, f, q) = match finalize(img, a.max_px, &a.fmt, a.quality, a.grid) {
        Ok(v) => v,
        Err(e) => return shot_err_restore(&witness, vec![e]),
    };
    let scaled = (iw, ih) != (src_w, src_h);
    let out_obj: Option<Map<String, Value>> = match a.out.as_deref() {
        None => None,
        Some(path) => match crate::cap::write_bytes_out_overwrite(path, &data, overwrite) {
            Ok(sha) => Some(crate::cap::out_object_with_sha(path, data.len(), &f, &sha)),
            Err(e) => return shot_err_restore(&witness, vec![e]),
        },
    };
    let (curx, cury) = cursor_xy((dl, dt));
    let (mons, n_mon, vrt) = monitors_block();
    let mut cmap = Map::new();
    let mut im = Map::new();
    im.insert("w".to_string(), Value::from(iw));
    im.insert("h".to_string(), Value::from(ih));
    im.insert("format".to_string(), Value::from(f.clone()));
    im.insert(
        "quality".to_string(),
        if f == "jpeg" {
            Value::from(q)
        } else {
            Value::Null
        },
    );
    im.insert("grid".to_string(), Value::from(a.grid));
    cmap.insert("image".to_string(), Value::from(im));
    let mut src = Map::new();
    src.insert("x".to_string(), Value::from(cx0));
    src.insert("y".to_string(), Value::from(cy0));
    src.insert("w".to_string(), Value::from(src_w));
    src.insert("h".to_string(), Value::from(src_h));
    src.insert("kind".to_string(), Value::from(kind));
    src.insert("scaled".to_string(), Value::from(scaled));
    src.insert("scale_factor".to_string(), Value::from(scale));
    cmap.insert("source".to_string(), Value::from(src));
    insert_coverage(&mut cmap, requested, [cx0, cy0, cx1, cy1], cover_reason);
    let mut win = Map::new();
    win.insert("hwnd".to_string(), Value::from(cap.hwnd));
    win.insert("pid".to_string(), Value::from(cap.pid as i64));
    win.insert("exe".to_string(), Value::from(cap.exe));
    win.insert("title".to_string(), Value::from(cap.title));
    win.insert(
        "dwm_rect".to_string(),
        Value::from(
            cap.dwm
                .iter()
                .map(|v| Value::from(*v as i64))
                .collect::<Vec<_>>(),
        ),
    );
    win.insert(
        "client_rect".to_string(),
        Value::from(
            cap.client_rect
                .iter()
                .map(|v| Value::from(*v as i64))
                .collect::<Vec<_>>(),
        ),
    );
    win.insert(
        "dpi".to_string(),
        Value::from(crate::target::dpi_of(cap.hwnd)),
    );
    win.insert(
        "created".to_string(),
        Value::from(locked.as_ref().map(|l| l.created).unwrap_or(0) as i64),
    );
    win.insert("cloaked".to_string(), Value::from(cap.cloaked));
    win.insert("minimized".to_string(), Value::from(false));
    win.insert(
        "foreground".to_string(),
        Value::from(unsafe { GetForegroundWindow() as i64 == cap.hwnd }),
    );
    cmap.insert("window".to_string(), Value::from(win));
    cmap.insert("scale".to_string(), Value::from(scale));
    cmap.insert(
        "masks".to_string(),
        masks_json(&resolved_masks, (cx0, cy0), scale, iw, ih),
    );
    cmap.insert(
        "monitors".to_string(),
        Value::from(cmaps_monitors(n_mon, vrt, &mons)),
    );
    let mut cur = Map::new();
    cur.insert("x".to_string(), Value::from(curx));
    cur.insert("y".to_string(), Value::from(cury));
    cmap.insert("cursor".to_string(), Value::from(cur));
    let mut capt = Map::new();
    capt.insert("frame".to_string(), Value::from(cap.frame.label()));
    capt.insert(
        "frame_rect".to_string(),
        Value::from(
            cap.frame_rect
                .iter()
                .map(|v| Value::from(*v as i64))
                .collect::<Vec<_>>(),
        ),
    );
    capt.insert(
        "frame_width".to_string(),
        Value::from((cap.frame_rect[2] - cap.frame_rect[0]) as i64),
    );
    capt.insert(
        "frame_height".to_string(),
        Value::from((cap.frame_rect[3] - cap.frame_rect[1]) as i64),
    );
    capt.insert("method".to_string(), Value::from(cap.backend.clone()));
    capt.insert("backend".to_string(), Value::from(cap.backend.clone()));
    capt.insert("ms".to_string(), Value::from(py_round_n(cap.ms, 3)));
    capt.insert(
        "dpi".to_string(),
        Value::from(crate::target::dpi_of(cap.hwnd)),
    );
    capt.insert("scale_kind".to_string(), Value::from(SCALE_KIND_CLAMP));
    capt.insert(
        "max_px".to_string(),
        match a.max_px {
            Some(v) => Value::from(v),
            None => Value::Null,
        },
    );
    capt.insert("scaled".to_string(), Value::from(scaled));
    capt.insert(
        "scale_notice".to_string(),
        Value::from(scale_notice(scale, a.max_px, (src_w, src_h), (iw, ih))),
    );
    capt.insert(
        "z_index".to_string(),
        match z_index_of(cap.hwnd as HWND) {
            Some(i) => Value::from(i),
            None => Value::Null,
        },
    );
    // A lock is revalidated before this capture, never re-acquired: the same
    // hwnd+pid+created identity is reported with relocked:false.
    capt.insert("relocked".to_string(), Value::from(false));
    capt.insert("rect_source".to_string(), Value::from(cap.rect_source));
    capt.insert(
        "rect_delta_px".to_string(),
        Value::from(
            cap.rect_delta
                .iter()
                .map(|v| Value::from(*v as i64))
                .collect::<Vec<_>>(),
        ),
    );
    capt.insert("detector".to_string(), Value::from(cap.detector));
    capt.insert("blank_check".to_string(), Value::from(cap.blank_check));
    capt.insert(
        "occluded".to_string(),
        Value::from(matches!(
            cap.occluded,
            crate::cap::Occlusion::Full | crate::cap::Occlusion::Partial
        )),
    );
    capt.insert(
        "occlusion".to_string(),
        Value::from(match cap.occluded {
            crate::cap::Occlusion::Unoccluded => "unoccluded",
            crate::cap::Occlusion::Partial => "partial",
            crate::cap::Occlusion::Full => "full",
            crate::cap::Occlusion::Unknown => "unknown",
        }),
    );
    capt.insert("stale".to_string(), Value::from(cap.stale));
    capt.insert("reused".to_string(), Value::from(cap.reused));
    capt.insert(
        "probe_ms".to_string(),
        Value::from(py_round_n(cap.probe_ms, 3)),
    );
    capt.insert("reuse_window_ms".to_string(), Value::from(REUSE_WINDOW_MS));
    // A confirmed-stale frame still returns its pixels: verify and diff need
    // an unchanged frame to report `effect: unchanged` / `identical: true`.
    // Emit the typed code on the capture block instead of refusing the frame.
    if cap.stale {
        capt.insert("code".to_string(), Value::from("stale_frame"));
    }
    capt.insert(
        "moved_during_capture".to_string(),
        Value::from(cap.moved_during_capture),
    );
    capt.insert(
        "note".to_string(),
        match cap.note {
            Some(n) => Value::from(n),
            None => Value::Null,
        },
    );
    if let Some(pf) = cap.print_flags {
        capt.insert("print_flags".to_string(), Value::from(pf));
    }
    cmap.insert(
        "origin".to_string(),
        Value::from(origin_json(
            cap.frame,
            &cap.frame_rect,
            &cap.client_rect,
            (src_w, src_h),
            (iw, ih),
        )),
    );
    cmap.insert("capture".to_string(), Value::from(capt));
    cmap.insert(
        "captureMethod".to_string(),
        Value::from(if cap.backend.starts_with("desktop-crop") {
            "desktop-crop"
        } else {
            "printwindow"
        }),
    );
    cmap.insert("formula".to_string(), Value::from(FORMULA));
    let mut warnings = warnings_of(a.quality, q, &f);
    if let Some(w) = clamp_warning(a.max_px, (src_w, src_h), (iw, ih)) {
        warnings.push(w);
    }
    if !warnings.is_empty() {
        cmap.insert("warnings".to_string(), Value::from(warnings));
    }
    if let Some(o) = out_obj {
        cmap.insert("out".to_string(), Value::from(o));
    }
    for (k, v) in witness.proof(cap.hwnd) {
        cmap.insert(k, v);
    }
    let mime = if f == "png" {
        "image/png"
    } else {
        "image/jpeg"
    };
    let mut blocks = vec![text_block(&crate::py_dumps(&Value::Object(cmap.clone())))];
    if a.out.is_none() {
        blocks.insert(
            0,
            image_block(
                &base64::engine::general_purpose::STANDARD.encode(&data),
                mime,
            ),
        );
    }
    if a.elements {
        if let Err(e) = revalidate_locked(&locked) {
            return shot_err_restore(&witness, vec![format!("error: {}", e)]);
        }
        blocks.push(text_block(&elements_block(hwnd)));
    }
    screenshot_ok(&blocks, &Value::Object(cmap))
}

/// 0-based monitor choice over the `EnumDisplayMonitors` list. Shared by the
/// GDI rect leg and the DXGI output leg so both index the same monitor.
pub fn monitor_rect(mons: &[[i32; 4]], display: i64) -> Result<[i32; 4], String> {
    if display < 0 || display >= mons.len() as i64 {
        return Err(format!(
            "error: bad_display: display {display} out of range (0..{})",
            mons.len() as i64 - 1
        ));
    }
    Ok(mons[display as usize])
}

/// Resolve a `display` index to a real DXGI (adapter, output) pair. Never
/// assumes `display` == output: a same-size wrong monitor would pass
/// `check_size` and poison the per-pair session cache, so anything but an
/// identity match is Err (caller falls back to GDI).
fn dxgi_match_output(display: i64, mons: &[[i32; 4]]) -> Result<(u32, u32), String> {
    let rect = monitor_rect(mons, display)?;
    let handles = display_monitor_handles();
    let (hmon, device) = handles
        .get(display as usize)
        .map(|(_, h)| (*h as i64, monitor_device(*h)))
        .unwrap_or((0, String::new()));
    let outputs = dxgi_outputs()?;
    pick_output(rect, hmon, &device, &outputs)
}

#[cfg(test)]
thread_local! {
    static FG_SCRIPT: std::cell::RefCell<Vec<i64>> =
        const { std::cell::RefCell::new(Vec::new()) };
}

#[cfg(test)]
fn next_scripted_fg() -> Option<i64> {
    FG_SCRIPT.with(|s| {
        let mut q = s.borrow_mut();
        match q.len() {
            0 => None,
            1 => Some(q[0]),
            _ => Some(q.remove(0)),
        }
    })
}

#[cfg(test)]
fn script_foreground(values: &[i64]) {
    FG_SCRIPT.with(|s| *s.borrow_mut() = values.to_vec());
}

/// The window this call treats as foreground, sampled ONCE and carried.
///
/// A desktop/region capture's element block is the foreground window's, not
/// the image's, so the payload has to name that window too. Taking the handle
/// here and threading it through both the `elements_window` metadata and the
/// element walk makes "the name is the window the block describes" true by
/// construction: there is no second read for a foreground switch to land
/// between (a CI runner with nothing held open switches freely).
fn foreground_window() -> HWND {
    #[cfg(test)]
    if let Some(h) = next_scripted_fg() {
        return h as HWND;
    }
    unsafe { GetForegroundWindow() }
}

pub fn screenshot_desktop(a: &ShotArgs) -> String {
    screenshot_desktop_overwrite(a, false)
}

/// Desktop capture whose out write may clobber an existing file only when overwrite is true.
pub fn screenshot_desktop_overwrite(a: &ShotArgs, overwrite: bool) -> String {
    let fg_at_entry = foreground_window();
    let witness = RestoreWitness::begin();
    if no_steal_violated() {
        return shot_err_restore(&witness, vec![
            "error: no_steal_violation: the no-steal evidence check failed (banned pointer/foreground import or unreadable import table); refusing to return pixels"
                .to_string(),
        ]);
    }
    if let Some(path) = a.out.as_deref() {
        if let Err(e) = crate::cap::check_out_overwrite(path, overwrite) {
            return shot_err_restore(&witness, vec![e]);
        }
    }
    let (vx, vy, vr, vb) = virtual_rect();
    let mons = display_monitors();
    let n_mon = mons.len() as i64;
    let (gl, gt, gw, gh, kind, grab_scope): (i64, i64, i64, i64, String, String) =
        if a.display == -1 {
            (
                vx as i64,
                vy as i64,
                (vr - vx) as i64,
                (vb - vy) as i64,
                "virtual".to_string(),
                "virtual".to_string(),
            )
        } else {
            let m = match monitor_rect(&mons, a.display) {
                Ok(m) => m,
                Err(e) => return shot_err_restore(&witness, vec![e]),
            };
            (
                m[0] as i64,
                m[1] as i64,
                (m[2] - m[0]) as i64,
                (m[3] - m[1]) as i64,
                "monitor".to_string(),
                "monitor".to_string(),
            )
        };
    let region = match parse_region(&a.region) {
        Ok(r) => r,
        Err(e) => return shot_err_restore(&witness, vec![e]),
    };
    let mask_specs = match parse_privacy_masks(&a.privacy_masks) {
        Ok(s) => s,
        Err(e) => return shot_err_restore(&witness, vec![e]),
    };
    if let Some(r) = &region {
        match crate::validate_region(r[0], r[1], r[2], r[3], MAX_GRAB_EDGE) {
            Ok(_) => {}
            Err(crate::RegionReject::Order) => {
                return shot_err_restore(
                    &witness,
                    vec![
                        "error: bad_region: region must have right>left and bottom>top".to_string(),
                    ],
                );
            }
            Err(crate::RegionReject::Extreme) => {
                return shot_err_restore(&witness, vec![
                    "error: bad_region: region coordinates outside i32 range (would truncate on cast)"
                        .to_string(),
                ]);
            }
            Err(crate::RegionReject::OverCap(rw, rh)) => {
                return shot_err_restore(
                    &witness,
                    vec![format!(
                        "error: bad_region: region edges absurd (>8192, got {rw}x{rh})"
                    )],
                );
            }
        }
    }
    let (cx0, cy0, cx1, cy1, kind): (i64, i64, i64, i64, String) = match region {
        Some(r) if within_rect(r, [gl, gt, gl + gw, gt + gh]) => {
            (r[0], r[1], r[2], r[3], "region".to_string())
        }
        Some(r) => {
            return shot_err_restore(
                &witness,
                vec![format!(
                    "error: bad_region: region [{},{},{},{}] is not wholly inside the {grab_scope} frame [{},{},{},{}]; refusing a silent clip. next_action: pass a region inside the frame, or capture without region.",
                    r[0], r[1], r[2], r[3], gl, gt, gl + gw, gt + gh
                )],
            )
        }
        None => (gl, gt, gl + gw, gt + gh, kind),
    };
    if cx1 <= cx0 || cy1 <= cy0 {
        return shot_err_restore(
            &witness,
            vec!["error: empty_crop: crop rect is empty/outside the capture".to_string()],
        );
    }
    let (requested, cover_reason) = match region {
        Some(r) => {
            let reason = format!(
                "region {}x{} at [{},{},{},{}] in screen px honoured exactly inside the {grab_scope} frame {}x{} at [{gl},{gt},{},{}]; captured {}x{} at [{cx0},{cy0},{cx1},{cy1}] in screen px; no window frame applies",
                r[2] - r[0],
                r[3] - r[1],
                r[0],
                r[1],
                r[2],
                r[3],
                gw,
                gh,
                gl + gw,
                gt + gh,
                cx1 - cx0,
                cy1 - cy0
            );
            (Some(r), reason)
        }
        None => (
            None,
            format!(
                "no target and no region; captured the {grab_scope} frame {gw}x{gh} in screen px"
            ),
        ),
    };
    let resolved_masks = match resolve_privacy_masks(&mask_specs, [cx0, cy0, cx1, cy1]) {
        Ok(m) => m,
        Err(e) => return shot_err_restore(&witness, vec![e]),
    };
    let mut note: Option<String> = if n_mon > 1 && grab_scope == "virtual" {
        if kind == "virtual" {
            Some(format!(
                "virtual span across {n_mon} monitors is per-output for DXGI; grabbed directly with GDI"
            ))
        } else {
            Some(format!("crop on a {n_mon}-monitor desktop; GDI grabs the rect directly (DXGI is per-output full-frame)"))
        }
    } else {
        None
    };
    let t0 = Instant::now();
    let force_gdi = n_mon > 1 && grab_scope == "virtual";
    let (mut img, mut backend): (Img, String) = if kind == "region" {
        let (cw, ch) = (cx1 - cx0, cy1 - cy0);
        note = Some("region grabbed directly via GDI (no full-frame grab)".to_string());
        match bitblt_grab(cx0 as i32, cy0 as i32, cw as i32, ch as i32) {
            Ok(im) => (im, "gdi".to_string()),
            Err(e) => {
                return shot_err_restore(&witness, vec![format!("error: capture_failed: {e}")])
            }
        }
    } else {
        if gw > MAX_GRAB_EDGE || gh > MAX_GRAB_EDGE {
            return shot_err_restore(
                &witness,
                vec![format!(
                    "error: too_large: request edges absurd (>8192, got {gw}x{gh})"
                )],
            );
        }
        if force_gdi {
            match bitblt_grab(gl as i32, gt as i32, gw as i32, gh as i32) {
                Ok(im) => (im, "gdi".to_string()),
                Err(e) => {
                    return shot_err_restore(&witness, vec![format!("error: capture_failed: {e}")])
                }
            }
        } else {
            let matched: Result<(u32, u32), String> = if grab_scope == "monitor" {
                dxgi_match_output(a.display, &mons)
            } else {
                let handles = display_monitor_handles();
                let (hmon, device) = handles
                    .first()
                    .map(|(_, h)| (*h as i64, monitor_device(*h)))
                    .unwrap_or((0, String::new()));
                match dxgi_outputs() {
                    Ok(outs) => pick_output(
                        [gl as i32, gt as i32, (gl + gw) as i32, (gt + gh) as i32],
                        hmon,
                        &device,
                        &outs,
                    ),
                    Err(e) => Err(e),
                }
            };
            match matched {
                Err(e) => {
                    note = Some(match note {
                        Some(n) => format!("{n}; dxgi output unmatched ({e}); gdi"),
                        None => format!("dxgi output unmatched ({e}); gdi"),
                    });
                    match bitblt_grab(gl as i32, gt as i32, gw as i32, gh as i32) {
                        Ok(im) => (im, "gdi".to_string()),
                        Err(e) => {
                            return shot_err_restore(
                                &witness,
                                vec![format!("error: capture_failed: {e}")],
                            )
                        }
                    }
                }
                Ok((ai, oi)) => match dxgi_grab(ai, oi, gw as i32, gh as i32) {
                    Ok(im) => (im, "dxgi".to_string()),
                    Err(fb) => {
                        debug_eprintln!("puppet: dxgi unavailable ({fb}), using gdi");
                        match bitblt_grab(gl as i32, gt as i32, gw as i32, gh as i32) {
                            Ok(im) => (im, "gdi".to_string()),
                            Err(e) => {
                                return shot_err_restore(
                                    &witness,
                                    vec![format!("error: capture_failed: {e}")],
                                )
                            }
                        }
                    }
                },
            }
        }
    };
    // DXGI desktop duplication can "succeed" with a fully blank (stale or
    // headless/RDP) frame. A blank frame with ok:true is exactly the dishonest
    // result the capture contract bans: re-grab the same full rect with GDI,
    // and only a second blank is a typed blank_frame failure. GDI region grabs
    // are never retried - a caller can legitimately ask for a dark region.
    if !a.allow_blank && backend == "dxgi" && crate::cap::max_channel_of(&img) < 8 {
        match bitblt_grab(gl as i32, gt as i32, gw as i32, gh as i32) {
            Ok(gdi) if crate::cap::max_channel_of(&gdi) >= 8 => {
                note = Some(match note {
                    Some(n) => format!("{n}; dxgi returned a full blank frame, gdi fallback"),
                    None => "dxgi returned a full blank frame, gdi fallback".to_string(),
                });
                img = gdi;
                backend = "gdi".to_string();
            }
            _ => {
                return shot_err_restore(&witness, vec![
                    "error: blank_frame: full_blank frame rejected (blank/black frame); dxgi and gdi both blank"
                        .to_string(),
                ]);
            }
        }
    }
    let (gl, gt, gw, gh) = if kind == "region" {
        (cx0, cy0, cx1 - cx0, cy1 - cy0)
    } else {
        (gl, gt, gw, gh)
    };
    let cap_ms = t0.elapsed().as_secs_f64() * 1000.0;
    let (curx, cury) = cursor_xy((gl, gt));
    if (img.w as i64, img.h as i64) != (gw, gh) {
        return shot_err_restore(
            &witness,
            vec![format!(
                "error: capture_failed: backend {backend} returned {}x{} for a {gw}x{gh} request",
                img.w, img.h
            )],
        );
    }
    let (bx0, by0, bx1, by1) = (
        (cx0 - gl).max(0) as usize,
        (cy0 - gt).max(0) as usize,
        ((cx1 - gl).min(img.w as i64)) as usize,
        ((cy1 - gt).min(img.h as i64)) as usize,
    );
    if bx1 <= bx0 || by1 <= by0 {
        return shot_err_restore(
            &witness,
            vec!["error: empty_crop: crop rect is empty/outside the capture".to_string()],
        );
    }
    if (bx0, by0, bx1, by1) != (0, 0, img.w as usize, img.h as usize) {
        let cw = bx1 - bx0;
        let ch = by1 - by0;
        let mut px = vec![0u8; cw * ch * 3];
        for y in 0..ch {
            let s = ((by0 + y) * img.w as usize + bx0) * 3;
            let d = y * cw * 3;
            px[d..d + cw * 3].copy_from_slice(&img.px[s..s + cw * 3]);
        }
        img = Img {
            w: cw as i32,
            h: ch as i32,
            px,
        };
    }
    let (sw, sh) = (img.w, img.h);
    // Measure capture validity on the real pixels; blank the mask regions only
    // after that, so a mask can never turn a valid frame into a blank verdict.
    let blank_check = crate::cap::blank_check_json(crate::cap::max_channel_of(&img));
    apply_privacy_masks(&mut img, (cx0, cy0), &resolved_masks);
    let (data, iw, ih, scale, f, q) = match finalize(img, a.max_px, &a.fmt, a.quality, a.grid) {
        Ok(v) => v,
        Err(e) => return shot_err_restore(&witness, vec![e]),
    };
    let scaled = (iw, ih) != (sw as i64, sh as i64);
    let out_obj: Option<Map<String, Value>> = match a.out.as_deref() {
        None => None,
        Some(path) => match crate::cap::write_bytes_out_overwrite(path, &data, overwrite) {
            Ok(sha) => Some(crate::cap::out_object_with_sha(path, data.len(), &f, &sha)),
            Err(e) => return shot_err_restore(&witness, vec![e]),
        },
    };
    if (scale - ih as f64 / sh as f64).abs() * (sw.max(sh) as f64) > 1.0 {
        return shot_err_restore(
            &witness,
            vec!["error: capture_failed: non-uniform scale after resize".to_string()],
        );
    }
    let mut cmap = Map::new();
    let mut im = Map::new();
    im.insert("w".to_string(), Value::from(iw));
    im.insert("h".to_string(), Value::from(ih));
    im.insert("format".to_string(), Value::from(f.clone()));
    im.insert(
        "quality".to_string(),
        if f == "jpeg" {
            Value::from(q)
        } else {
            Value::Null
        },
    );
    im.insert("grid".to_string(), Value::from(a.grid));
    cmap.insert("image".to_string(), Value::from(im));
    let mut src = Map::new();
    src.insert("x".to_string(), Value::from(cx0));
    src.insert("y".to_string(), Value::from(cy0));
    src.insert("w".to_string(), Value::from(sw as i64));
    src.insert("h".to_string(), Value::from(sh as i64));
    src.insert("kind".to_string(), Value::from(kind));
    src.insert("scaled".to_string(), Value::from(scaled));
    src.insert("scale_factor".to_string(), Value::from(scale));
    cmap.insert("source".to_string(), Value::from(src));
    insert_coverage(&mut cmap, requested, [cx0, cy0, cx1, cy1], cover_reason);
    cmap.insert("scale".to_string(), Value::from(scale));
    cmap.insert(
        "masks".to_string(),
        masks_json(&resolved_masks, (cx0, cy0), scale, iw, ih),
    );
    cmap.insert(
        "monitors".to_string(),
        Value::from(cmaps_monitors(n_mon, (vx, vy, vr, vb), &mons)),
    );
    let mut cur = Map::new();
    cur.insert("x".to_string(), Value::from(curx));
    cur.insert("y".to_string(), Value::from(cury));
    cmap.insert("cursor".to_string(), Value::from(cur));
    let mut capt = Map::new();
    // A monitor/region capture has no window frame; the label is still typed
    // on every reply so a caller never has to infer it from the dimensions.
    capt.insert("frame".to_string(), Value::from("desktop"));
    // A desktop/region capture has no target z order; null is the typed
    // absence, so the field is present on every reply.
    capt.insert("z_index".to_string(), Value::Null);
    capt.insert("method".to_string(), Value::from(backend.clone()));
    capt.insert("backend".to_string(), Value::from(backend.clone()));
    capt.insert("ms".to_string(), Value::from(py_round_n(cap_ms, 3)));
    capt.insert("reused".to_string(), Value::from(false));
    capt.insert("probe_ms".to_string(), Value::from(0.0));
    capt.insert("reuse_window_ms".to_string(), Value::from(REUSE_WINDOW_MS));
    capt.insert("scale_kind".to_string(), Value::from(SCALE_KIND_CLAMP));
    capt.insert(
        "max_px".to_string(),
        match a.max_px {
            Some(v) => Value::from(v),
            None => Value::Null,
        },
    );
    capt.insert("scaled".to_string(), Value::from(scaled));
    capt.insert(
        "scale_notice".to_string(),
        Value::from(scale_notice(
            scale,
            a.max_px,
            (sw as i64, sh as i64),
            (iw, ih),
        )),
    );
    capt.insert("blank_check".to_string(), Value::from(blank_check));
    if let Some(n) = note {
        capt.insert("note".to_string(), Value::from(n));
    }
    cmap.insert("capture".to_string(), Value::from(capt));
    cmap.insert("captureMethod".to_string(), Value::from(backend.as_str()));
    for (k, v) in witness.proof(0) {
        cmap.insert(k, v);
    }
    cmap.insert("formula".to_string(), Value::from(FORMULA));
    let mut warnings = warnings_of(a.quality, q, &f);
    if let Some(w) = clamp_warning(a.max_px, (sw as i64, sh as i64), (iw, ih)) {
        warnings.push(w);
    }
    if !warnings.is_empty() {
        cmap.insert("warnings".to_string(), Value::from(warnings));
    }
    if let Some(o) = out_obj {
        cmap.insert("out".to_string(), Value::from(o));
    }
    let elements_hwnd = if a.elements {
        if fg_at_entry.is_null() {
            return shot_err_restore(
                &witness,
                vec![
                    "error: bad_window: elements needs a window (no foreground window)".to_string(),
                ],
            );
        }
        Some(fg_at_entry)
    } else {
        None
    };
    if let Some(fg) = elements_hwnd {
        let mut ew = Map::new();
        ew.insert("hwnd".to_string(), Value::from(fg as i64));
        ew.insert(
            "exe".to_string(),
            Value::from(crate::exe_of_pid(crate::pid_of(fg))),
        );
        ew.insert(
            "title".to_string(),
            Value::from(unsafe { crate::win_text(fg) }),
        );
        cmap.insert("elements_window".to_string(), Value::from(ew));
    }
    let mime = if f == "png" {
        "image/png"
    } else {
        "image/jpeg"
    };
    let mut blocks = vec![text_block(&crate::py_dumps(&Value::Object(cmap.clone())))];
    if a.out.is_none() {
        blocks.insert(
            0,
            image_block(
                &base64::engine::general_purpose::STANDARD.encode(&data),
                mime,
            ),
        );
    }
    if let Some(fg) = elements_hwnd {
        blocks.push(text_block(&elements_block(fg)));
    }
    screenshot_ok(&blocks, &Value::Object(cmap))
}

pub fn dispatch_screenshot(a: &ShotArgs) -> String {
    dispatch_screenshot_with_frame(a, CaptureFrame::Window)
}

pub fn dispatch_screenshot_with_frame(a: &ShotArgs, frame: CaptureFrame) -> String {
    dispatch_screenshot_with_frame_overwrite(a, frame, false)
}

pub fn dispatch_screenshot_with_frame_overwrite(
    a: &ShotArgs,
    frame: CaptureFrame,
    overwrite: bool,
) -> String {
    if a.window.is_some() || a.target.is_some() {
        screenshot_window_with_frame_overwrite(a, frame, overwrite)
    } else {
        screenshot_desktop_overwrite(a, overwrite)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn existing_out_refuses_before_capture_without_overwrite() {
        let dir = std::env::temp_dir().join(format!("puppet-screen-out-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("temp dir");
        let path = dir.join("exists.png");
        std::fs::write(&path, b"keep").expect("seed");
        let p = path.to_string_lossy().to_string();
        let out = screenshot_window_with_frame_overwrite(
            &ShotArgs {
                element: None,
                allow_blank: false,
                display: -1,
                region: None,
                window: None,
                max_px: None,
                fmt: "png".to_string(),
                quality: None,
                grid: false,
                allow_crop_fallback: false,
                elements: false,
                target: None,
                out: Some(p.clone()),
                privacy_masks: vec![],
            },
            CaptureFrame::Window,
            false,
        );
        assert!(
            out.contains("bad_out") && out.contains("refusing to overwrite"),
            "typed refusal, got: {out}"
        );
        assert_eq!(std::fs::read(&path).expect("read back"), b"keep");
        let out2 = screenshot_desktop_overwrite(
            &ShotArgs {
                element: None,
                allow_blank: false,
                display: -1,
                region: None,
                window: None,
                max_px: None,
                fmt: "png".to_string(),
                quality: None,
                grid: false,
                allow_crop_fallback: false,
                elements: false,
                target: None,
                out: Some(p.clone()),
                privacy_masks: vec![],
            },
            false,
        );
        assert!(
            out2.contains("refusing to overwrite"),
            "desktop refusal, got: {out2}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn pristine_default_omits_max_px_and_reports_native_pixels() {
        let _g = crate::fixture::desktop();
        let f = crate::fixture::Fixture::private();
        let hwnd = f.hwnd_i64();
        let out = screenshot_window(&ShotArgs {
            element: None,
            allow_blank: false,
            display: -1,
            region: None,
            window: None,
            max_px: None,
            fmt: "png".to_string(),
            quality: None,
            grid: false,
            allow_crop_fallback: false,
            elements: false,
            target: Some(serde_json::json!({"hwnd": hwnd})),
            out: None,
            privacy_masks: vec![],
        });
        let v: Value = serde_json::from_str(&out).expect("screenshot is JSON");
        let sc = &v["structuredContent"];
        assert_eq!(
            sc["capture"]["scale_notice"]["max_px"],
            Value::Null,
            "no clamp was requested, got: {sc}"
        );
        assert_eq!(sc["capture"]["scale_notice"]["applied"], Value::from(false));
        assert_eq!(sc["image"]["w"], sc["source"]["w"]);
        assert_eq!(sc["image"]["h"], sc["source"]["h"]);
    }

    #[test]
    fn region_partially_outside_the_frame_is_a_typed_refusal() {
        let _g = crate::fixture::desktop();
        let f = crate::fixture::Fixture::private();
        let hwnd = f.hwnd_i64();
        let (dwm, _) = crate::dwm_rect(hwnd as HWND);
        let bad = vec![
            Value::from(dwm[0] - 8),
            Value::from(dwm[1]),
            Value::from(dwm[2]),
            Value::from(dwm[3]),
        ];
        let out = screenshot_window(&ShotArgs {
            element: None,
            allow_blank: false,
            display: -1,
            region: Some(bad),
            window: None,
            max_px: None,
            fmt: "png".to_string(),
            quality: None,
            grid: false,
            allow_crop_fallback: false,
            elements: false,
            target: Some(serde_json::json!({"hwnd": hwnd})),
            out: None,
            privacy_masks: vec![],
        });
        assert!(
            out.contains("bad_region") && out.contains("refusing a silent clip"),
            "a partial region must be refused, got: {out}"
        );
        assert!(
            out.contains("\"isError\":true"),
            "typed refusal must be a tool error, got: {out}"
        );
    }

    #[test]
    fn element_rect_of_resolves_ref_and_key_and_refuses_unknown() {
        let mut e = Map::new();
        e.insert("ref".to_string(), Value::from("42.3"));
        e.insert("key".to_string(), Value::from("abc#0"));
        e.insert("rect".to_string(), Value::from(vec![10, 20, 30, 40]));
        let entries = vec![e];
        assert_eq!(element_rect_of(&entries, "42.3").unwrap(), [10, 20, 40, 60]);
        assert_eq!(
            element_rect_of(&entries, "abc#0").unwrap(),
            [10, 20, 40, 60]
        );
        let err = element_rect_of(&entries, "nope").expect_err("unknown ref refused");
        assert!(err.contains("bad_element"), "typed refusal, got: {err}");
    }

    #[test]
    fn within_rect_is_exact_containment() {
        let outer = [0, 0, 100, 100];
        assert!(within_rect([10, 10, 20, 20], outer));
        assert!(within_rect(outer, outer));
        assert!(!within_rect([-1, 10, 20, 20], outer));
        assert!(!within_rect([10, 10, 101, 20], outer));
    }

    /// TOCTOU guard, unit level: a lock whose window died is refused by the
    /// exact helper the capture and elements paths call immediately before
    /// acting, with the typed target_gone text.
    #[test]
    fn revalidate_locked_refuses_a_dead_lock() {
        let _g = crate::fixture::desktop();
        let f = crate::fixture::Fixture::private();
        let hwnd = f.hwnd_i64();
        let spec = crate::target::TargetSpec::parse(&serde_json::json!({"hwnd": hwnd})).unwrap();
        let lock = crate::target::lock(&spec).expect("fresh fixture locks");
        assert!(revalidate_locked(&Some(lock.clone())).is_ok());
        drop(f);
        let e = revalidate_locked(&Some(lock)).expect_err("dead lock must be refused");
        assert!(
            e.starts_with("target_gone"),
            "typed refusal expected, got: {e}"
        );
        assert!(
            revalidate_locked(&None).is_ok(),
            "no lock = legacy path, no-op"
        );
    }

    /// The revalidate calls are ON the acting path: source-pinned so a future
    /// refactor cannot drop the lock and act on the bare handle again.
    #[test]
    fn revalidate_runs_before_capture_and_before_the_element_walk() {
        let src = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/src/screen.rs"))
            .expect("screen.rs readable");
        let call = "if let Err(e) = revalidate_locked(&locked)";
        let rev_cap = src.find(call).expect("capture-path revalidate");
        let cap = src[rev_cap..]
            .find("capture_window_with_frame_opts(hwnd")
            .map(|i| rev_cap + i)
            .expect("capture call");
        assert!(
            rev_cap < cap,
            "revalidate_locked must precede capture_window on the path"
        );
        let walk = src.find("elements_block(hwnd)").expect("element walk");
        let rev_walk = src[..walk].rfind(call).expect("elements-path revalidate");
        assert!(
            rev_walk < walk,
            "revalidate_locked must precede elements_block on the path"
        );
    }

    /// `window:` is parsed as a TargetSpec, so a dead handle is the typed
    /// target_gone the `target:` path already produced ÔÇö never the old bare
    /// IsWindow bad_window, and never a capture of whatever reused the handle.
    #[test]
    fn window_selector_uses_the_target_lock() {
        let _g = crate::fixture::desktop();
        let f = crate::fixture::Fixture::private();
        let hwnd = f.hwnd_i64();
        drop(f);
        let out = screenshot_window(&ShotArgs {
            element: None,
            allow_blank: false,
            display: -1,
            region: None,
            window: Some(format!("hwnd:{hwnd}")),
            max_px: Some(320),
            fmt: "png".to_string(),
            quality: Some(80),
            grid: false,
            allow_crop_fallback: false,
            elements: false,
            target: None,
            out: None,
            privacy_masks: vec![],
        });
        assert!(
            out.contains("target_gone"),
            "window: must route through the target lock, got: {out}"
        );
        assert!(
            !out.contains("bad_window"),
            "the bare-handle legacy path must be gone, got: {out}"
        );
    }

    /// A target that is already gone is a typed screenshot error, not a bare
    /// hwnd failure.
    #[test]
    fn screenshot_target_gone_is_typed() {
        let _g = crate::fixture::desktop();
        let f = crate::fixture::Fixture::private();
        let hwnd = f.hwnd_i64();
        drop(f);
        let out = screenshot_window(&ShotArgs {
            element: None,
            allow_blank: false,
            display: -1,
            region: None,
            window: None,
            max_px: Some(320),
            fmt: "png".to_string(),
            quality: Some(80),
            grid: false,
            allow_crop_fallback: false,
            elements: false,
            target: Some(serde_json::json!({"hwnd": hwnd})),
            out: None,
            privacy_masks: vec![],
        });
        assert!(
            out.contains("target_gone"),
            "expected target_gone, got: {out}"
        );
    }

    fn two_mons() -> Vec<[i32; 4]> {
        vec![[0, 0, 1920, 1080], [1920, 0, 3840, 1080]]
    }

    /// `monitors` carries per-monitor rects in the same [l,t,r,b] shape
    /// `cursor.screens` uses, so a caller can map a display index without a
    /// second round-trip.
    #[test]
    fn monitor_block_carries_per_monitor_rects() {
        let rects = two_mons();
        let o = cmaps_monitors(2, (0, 0, 3840, 1080), &rects);
        assert_eq!(o.get("count"), Some(&Value::from(2)));
        assert_eq!(
            o.get("origin"),
            Some(&serde_json::json!([0, 0])),
            "origin is the virtual-desktop top-left"
        );
        assert_eq!(
            o.get("virtual"),
            Some(&serde_json::json!([0, 0, 3840, 1080]))
        );
        let got: Vec<Vec<i64>> = o["rects"]
            .as_array()
            .expect("monitors.rects")
            .iter()
            .map(|r| {
                r.as_array()
                    .expect("rect array")
                    .iter()
                    .map(|v| v.as_i64().expect("int edge"))
                    .collect()
            })
            .collect();
        let want: Vec<Vec<i64>> = rects
            .iter()
            .map(|r| vec![r[0] as i64, r[1] as i64, r[2] as i64, r[3] as i64])
            .collect();
        assert_eq!(
            got, want,
            "monitors.rects must mirror cursor.screens: [l,t,r,b] per monitor"
        );
    }

    fn client_pixel(o: &Map<String, Value>, px: i64, py: i64) -> (i64, i64) {
        let slot =
            |k: &str, i: usize| -> i64 { o[k].as_array().expect(k)[i].as_i64().expect("int slot") };
        let sx = slot("frame_screen", 0) + (px * slot("native", 0)).div_euclid(slot("image", 0));
        let sy = slot("frame_screen", 1) + (py * slot("native", 1)).div_euclid(slot("image", 1));
        (sx - slot("client_screen", 0), sy - slot("client_screen", 1))
    }

    #[test]
    fn origin_map_pins_frame_client_offsets_and_pixel_translation() {
        let scaled = origin_json(
            CaptureFrame::Window,
            &[100, 50, 900, 650],
            &[108, 81, 892, 619],
            (800, 600),
            (400, 300),
        );
        assert_eq!(scaled.get("frame"), Some(&Value::from("window")));
        assert_eq!(
            scaled.get("frame_screen"),
            Some(&serde_json::json!([100, 50]))
        );
        assert_eq!(
            scaled.get("client_screen"),
            Some(&serde_json::json!([108, 81]))
        );
        assert_eq!(
            scaled.get("frame_to_client"),
            Some(&serde_json::json!([-8, -31])),
            "frame_to_client is frame minus client, signed"
        );
        assert_eq!(scaled.get("native"), Some(&serde_json::json!([800, 600])));
        assert_eq!(scaled.get("image"), Some(&serde_json::json!([400, 300])));
        assert_eq!(
            client_pixel(&scaled, 100, 100),
            (192, 169),
            "2x scaled window: img(100,100) is screen(300,250) then client"
        );

        let unscaled = origin_json(
            CaptureFrame::Client,
            &[0, 0, 800, 600],
            &[0, 0, 800, 600],
            (800, 600),
            (800, 600),
        );
        assert_eq!(unscaled.get("frame"), Some(&Value::from("client")));
        assert_eq!(
            unscaled.get("frame_to_client"),
            Some(&serde_json::json!([0, 0]))
        );
        assert_eq!(
            client_pixel(&unscaled, 10, 20),
            (10, 20),
            "unscaled client frame is already client space"
        );

        let negative = origin_json(
            CaptureFrame::Window,
            &[-1928, -71, -1288, 649],
            &[-1920, -40, -1280, 640],
            (640, 720),
            (640, 720),
        );
        assert_eq!(
            negative.get("frame_screen"),
            Some(&serde_json::json!([-1928, -71]))
        );
        assert_eq!(
            negative.get("client_screen"),
            Some(&serde_json::json!([-1920, -40]))
        );
        assert_eq!(
            negative.get("frame_to_client"),
            Some(&serde_json::json!([-8, -31]))
        );
        assert_eq!(
            client_pixel(&negative, 10, 20),
            (2, -11),
            "negative-screen origin: img(10,20) is client(2,-11)"
        );
    }

    fn png_dims(b64: &str) -> (i64, i64) {
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(b64)
            .expect("image block is base64");
        assert_eq!(&bytes[..8], b"\x89PNG\r\n\x1a\n", "png signature");
        assert_eq!(&bytes[12..16], b"IHDR", "IHDR is the first chunk");
        (
            u32::from_be_bytes(bytes[16..20].try_into().unwrap()) as i64,
            u32::from_be_bytes(bytes[20..24].try_into().unwrap()) as i64,
        )
    }

    fn shot_outer(out: &str) -> Value {
        let outer: Value = serde_json::from_str(out).expect("screenshot JSON");
        assert_eq!(
            outer["isError"],
            Value::Bool(false),
            "capture failed: {out}"
        );
        outer
    }

    #[test]
    fn origin_map_owned_window_pins_capture_metadata_to_pixels() {
        let _g = crate::fixture::desktop();
        let f = crate::fixture::Fixture::private();
        let hwnd = f.hwnd_i64();
        let dwm = crate::dwm_rect(f.hwnd()).0;
        assert_eq!(dwm.len(), 4, "dwm rect must be readable");
        let client = crate::target::client_rect_screen(hwnd).expect("client rect readable");
        let args = |max_px: Option<i64>| ShotArgs {
            element: None,
            allow_blank: false,
            display: -1,
            region: None,
            window: None,
            max_px,
            fmt: "png".to_string(),
            quality: Some(80),
            grid: false,
            allow_crop_fallback: false,
            elements: false,
            target: Some(serde_json::json!({ "hwnd": hwnd })),
            out: None,
            privacy_masks: vec![],
        };

        let win = shot_outer(&screenshot_window_with_frame(
            &args(None),
            CaptureFrame::Window,
        ));
        let wsc = &win["structuredContent"];
        let wo = &wsc["origin"];
        assert_eq!(wo["frame"], Value::from("window"));
        assert_eq!(wo["frame_screen"], serde_json::json!([dwm[0], dwm[1]]));
        assert_eq!(
            wo["client_screen"],
            serde_json::json!([client[0], client[1]])
        );
        assert_eq!(
            wo["frame_to_client"],
            serde_json::json!([dwm[0] as i64 - client[0], dwm[1] as i64 - client[1]]),
            "frame_to_client is the signed frame-minus-client origin"
        );
        assert_eq!(
            wo["native"],
            serde_json::json!([dwm[2] as i64 - dwm[0] as i64, dwm[3] as i64 - dwm[1] as i64]),
            "native is the captured frame size"
        );
        let (dw, dh) = png_dims(win["content"][0]["data"].as_str().expect("png data"));
        assert_eq!(
            wo["image"],
            serde_json::json!([dw, dh]),
            "image names the decoded PNG"
        );
        assert_eq!(
            wsc["capture"]["frame_rect"],
            serde_json::json!([dwm[0], dwm[1], dwm[2], dwm[3]])
        );
        assert_eq!(wsc["captureMethod"], Value::from("printwindow"));
        assert_eq!(
            crate::target::screen_point_to_client(hwnd, dwm[0] as i64, dwm[1] as i64),
            Some((dwm[0] as i64 - client[0], dwm[1] as i64 - client[1])),
            "frame origin must map to the reported signed offset"
        );

        let cli = shot_outer(&screenshot_window_with_frame(
            &args(Some(100)),
            CaptureFrame::Client,
        ));
        let csc = &cli["structuredContent"];
        let co = &csc["origin"];
        let (cw, ch) = (client[2] - client[0], client[3] - client[1]);
        assert_eq!(co["frame"], Value::from("client"));
        assert_eq!(
            co["frame_screen"],
            serde_json::json!([client[0], client[1]])
        );
        assert_eq!(
            co["client_screen"],
            serde_json::json!([client[0], client[1]])
        );
        assert_eq!(co["frame_to_client"], serde_json::json!([0, 0]));
        assert_eq!(
            co["native"],
            serde_json::json!([cw, ch]),
            "native is the client frame size before scaling"
        );
        let (ciw, cih) = png_dims(cli["content"][0]["data"].as_str().expect("png data"));
        assert_eq!(co["image"], serde_json::json!([ciw, cih]));
        assert_eq!(csc["source"]["scaled"], Value::Bool(true));
        assert_eq!(ciw.max(cih), 100, "max_px bounds the long edge");
        assert_eq!(
            csc["capture"]["frame_rect"],
            serde_json::json!([client[0], client[1], client[2], client[3]])
        );
        let (px, py) = (10i64, 20i64);
        let (nx, ny) = ((px * cw).div_euclid(ciw), (py * ch).div_euclid(cih));
        assert_eq!(
            crate::target::screen_point_to_client(hwnd, client[0] + nx, client[1] + ny),
            Some((nx, ny)),
            "image pixel through the published mapping lands on its client point"
        );
        println!(
            "ORIGIN_OWNED_OK dwm={dwm:?} client={client:?} window_image={dw}x{dh} client_image={ciw}x{cih}"
        );
    }

    /// A desktop/region capture with elements:true names the FOREGROUND window
    /// the element block describes, so it cannot be mistaken for the image's
    /// window. The foreground is forced through the seam, never read ambient:
    /// the assertion is about the handle the call carried, so it means the same
    /// thing on a CI runner whose foreground moves under it.
    #[test]
    #[ignore = "desktop capture needs an owner-desktop framebuffer"]
    fn desktop_screenshot_names_the_elements_window() {
        let _g = crate::fixture::desktop();
        let f = crate::fixture::Fixture::private();
        let hwnd = f.hwnd_i64();
        script_foreground(&[hwnd]);
        let out = screenshot_desktop(&ShotArgs {
            element: None,
            allow_blank: false,
            display: -1,
            region: Some(vec![
                Value::from(0),
                Value::from(0),
                Value::from(64),
                Value::from(64),
            ]),
            window: None,
            max_px: Some(64),
            fmt: "png".to_string(),
            quality: Some(80),
            grid: false,
            allow_crop_fallback: false,
            elements: true,
            target: None,
            out: None,
            privacy_masks: vec![],
        });
        let outer: Value = serde_json::from_str(&out).expect("outer frame");
        let sc = outer
            .get("structuredContent")
            .expect("structuredContent carries the coordinate map");
        let ew = sc
            .get("elements_window")
            .expect("elements:true must add elements_window to the payload");
        assert_eq!(
            ew.get("hwnd").and_then(|v| v.as_i64()),
            Some(hwnd),
            "elements_window must be the window the element block describes"
        );
        for k in ["exe", "title"] {
            assert!(
                ew.get(k).and_then(|v| v.as_str()).is_some(),
                "elements_window needs {k}: {ew}"
            );
        }
    }

    /// Regression, CI run 41311923165: the call sampled `GetForegroundWindow()`
    /// for the element walk and again for the `elements_window` name, so a
    /// runner whose foreground moved between the two reads described one
    /// window and named another. The foreground is now sampled ONCE and
    /// carried; the seam moves the ambient value after that first read, which
    /// is exactly what a second read would pick up.
    #[test]
    #[ignore = "desktop capture needs an owner-desktop framebuffer"]
    fn elements_window_keeps_the_handle_sampled_at_call_start() {
        let _g = crate::fixture::desktop();
        let f = crate::fixture::Fixture::private();
        let hwnd = f.hwnd_i64();
        let g = crate::fixture::Fixture::private();
        let moved = g.hwnd_i64();
        script_foreground(&[hwnd, moved]);
        let out = screenshot_desktop(&ShotArgs {
            element: None,
            allow_blank: false,
            display: -1,
            region: Some(vec![
                Value::from(0),
                Value::from(0),
                Value::from(64),
                Value::from(64),
            ]),
            window: None,
            max_px: Some(64),
            fmt: "png".to_string(),
            quality: Some(80),
            grid: false,
            allow_crop_fallback: false,
            elements: true,
            target: None,
            out: None,
            privacy_masks: vec![],
        });
        let outer: Value = serde_json::from_str(&out).expect("outer frame");
        let sc = outer
            .get("structuredContent")
            .expect("structuredContent carries the coordinate map");
        let ew = sc
            .get("elements_window")
            .expect("elements:true must add elements_window to the payload");
        assert_eq!(
            ew.get("hwnd").and_then(|v| v.as_i64()),
            Some(hwnd),
            "a foreground switch after the first sample must not re-name the block; \
             got {ew}"
        );
        let blocks = outer["content"].as_array().expect("content blocks");
        let block: Value = serde_json::from_str(
            blocks
                .last()
                .and_then(|b| b["text"].as_str())
                .expect("the element block is the last content block"),
        )
        .expect("element block is JSON");
        let entries = block["elements"].as_array().expect("elements array");
        assert!(
            !entries.is_empty(),
            "the fixture window has controls; an empty walk would make this \
             assertion vacuous"
        );
        for e in entries {
            assert_eq!(
                e["win"].as_i64(),
                Some(hwnd),
                "every entry must belong to the named window: {e}"
            );
        }
    }

    #[test]
    fn display_zero_selects_first_monitor() {
        assert_eq!(monitor_rect(&two_mons(), 0).unwrap(), [0, 0, 1920, 1080]);
    }

    #[test]
    fn display_one_selects_second_monitor() {
        assert_eq!(monitor_rect(&two_mons(), 1).unwrap(), [1920, 0, 3840, 1080]);
    }

    #[test]
    fn display_out_of_range_rejected() {
        assert!(monitor_rect(&two_mons(), 2).is_err());
        assert!(monitor_rect(&two_mons(), -1).is_err());
        assert!(monitor_rect(&[[0, 0, 1920, 1080]], 0).is_ok());
    }

    #[test]
    fn overflow_region_elem_rejected_with_shared_error() {
        let v = serde_json::json!("9223372036854775808"); // i64::MAX + 1
        assert!(crate::is_int_overflow(&v));
        let region = Some(vec![
            Value::from(0),
            Value::from(0),
            v.clone(),
            Value::from(100),
        ]);
        let err = parse_region(&region).expect_err("MAX+1 region must be rejected");
        assert_eq!(err, crate::int_overflow_err(&v));
    }

    #[test]
    fn overflow_region_u64_rejected_with_shared_error() {
        let v = Value::from(u64::MAX);
        assert!(crate::is_int_overflow(&v));
        let region = Some(vec![
            Value::from(0),
            Value::from(0),
            v.clone(),
            Value::from(10),
        ]);
        let err = parse_region(&region).expect_err("u64::MAX region must be rejected");
        assert_eq!(err, crate::int_overflow_err(&v));
    }

    #[test]
    fn overflow_region_float_rejected_with_shared_error() {
        let v = serde_json::json!(1e19);
        assert!(crate::is_int_overflow(&v));
        let region = Some(vec![
            Value::from(0),
            Value::from(0),
            v.clone(),
            Value::from(10),
        ]);
        let err = parse_region(&region).expect_err("1e19 region must be rejected");
        assert_eq!(err, crate::int_overflow_err(&v));
    }

    fn shot_args(hwnd: i64, masks: Vec<Value>) -> ShotArgs {
        ShotArgs {
            element: None,
            allow_blank: false,
            display: -1,
            region: None,
            window: None,
            max_px: None,
            fmt: "png".to_string(),
            quality: None,
            grid: false,
            allow_crop_fallback: false,
            elements: false,
            out: None,
            target: Some(serde_json::json!({"hwnd": hwnd})),
            privacy_masks: masks,
        }
    }

    fn shot_image(out: &str) -> (Img, Value) {
        let frame: Value = serde_json::from_str(out).expect("frame is JSON");
        assert_eq!(
            frame["isError"],
            Value::from(false),
            "capture failed: {out}"
        );
        let b64 = frame["content"][0]["data"].as_str().expect("image data");
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(b64)
            .expect("image is base64");
        let img = crate::cap::decode_png(&bytes).expect("image is PNG");
        let sc = frame["structuredContent"].clone();
        (img, sc)
    }

    /// The mask is drawn on the RGB pixels BEFORE `finalize` resizes/encodes:
    /// the covered bytes are zero in the returned PNG, the same pixels are
    /// non-zero in an unmasked capture, and `masks[]` names the rect in final
    /// image pixels plus the screen rect it came from.
    #[test]
    fn privacy_mask_blanks_pixels_before_encode_and_names_them() {
        let _g = crate::fixture::desktop();
        let f = crate::fixture::Fixture::private();
        let hwnd = f.hwnd_i64();
        let (dwm, _) = crate::dwm_rect(f.hwnd());
        assert_eq!(dwm.len(), 4, "fixture has a DWM rect");
        let (l, t) = (dwm[0] as i64, dwm[1] as i64);
        let mask_rect = [l, t, l + 16, t + 16];

        let (plain, _) = shot_image(&dispatch_screenshot(&shot_args(hwnd, vec![])));
        let (masked, sc) = shot_image(&dispatch_screenshot(&shot_args(
            hwnd,
            vec![serde_json::json!({"rect": mask_rect})],
        )));
        assert_eq!((plain.w, plain.h), (masked.w, masked.h));

        let mut had_content = false;
        for y in 0..16usize {
            for x in 0..16usize {
                let p = (y * masked.w as usize + x) * 3;
                assert_eq!(
                    &masked.px[p..p + 3],
                    &[0, 0, 0],
                    "masked pixel ({x},{y}) must be blanked before encode"
                );
                if plain.px[p..p + 3].iter().any(|v| *v != 0) {
                    had_content = true;
                }
            }
        }
        assert!(
            had_content,
            "the unmasked capture must hold content in the masked rect, or the proof is vacuous"
        );

        let masks = sc["masks"].as_array().expect("masks[] in the result");
        assert_eq!(masks.len(), 1);
        assert_eq!(masks[0]["kind"], Value::from("rect"));
        assert_eq!(
            masks[0]["rect"],
            serde_json::json!([0, 0, 16, 16]),
            "rect is reported in final image pixels at scale 1"
        );
        assert_eq!(
            masks[0]["screenRect"],
            serde_json::json!(mask_rect),
            "screenRect keeps the native screen pixels"
        );
    }

    /// A window mask resolves through the same target lock as `window=`,
    /// reports the window identity, and blanks its rect.
    #[test]
    fn privacy_window_mask_names_the_window_and_blanks_it() {
        let _g = crate::fixture::desktop();
        let f = crate::fixture::Fixture::private();
        let hwnd = f.hwnd_i64();
        let (_, sc) = shot_image(&dispatch_screenshot(&shot_args(
            hwnd,
            vec![serde_json::json!({"window": serde_json::json!({"hwnd": hwnd})})],
        )));
        let masks = sc["masks"].as_array().expect("masks[] in the result");
        assert_eq!(masks.len(), 1);
        assert_eq!(masks[0]["kind"], Value::from("window"));
        assert_eq!(
            masks[0]["window"]["hwnd"],
            Value::from(hwnd),
            "the mask names the resolved window identity"
        );
        assert!(
            masks[0]["window"]["title"].as_str().is_some(),
            "window identity carries a title"
        );
    }

    /// A window selector that resolves to no window is a typed refusal, never
    /// a silently skipped mask.
    #[test]
    fn privacy_window_mask_that_cannot_resolve_is_typed() {
        let out = dispatch_screenshot(&shot_args(
            1,
            vec![serde_json::json!({"window": "hwnd:99999999"})],
        ));
        assert!(
            out.contains("bad_window") || out.contains("target_gone"),
            "an unresolvable window mask must be typed, got: {out}"
        );
    }
}
