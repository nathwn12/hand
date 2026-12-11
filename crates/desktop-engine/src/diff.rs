//! Pixel-diff tool: turn "looks right" into "only the intended pixels
//! changed" by comparing two captures pixel by pixel.
//!
//! Each side is either a PNG file (`{path:"<png>"}`) or a live capture
//! target (`{target|window, display, region}` with the same selector
//! grammar as `screenshot`, captured side-effect-free at native pixels).
//! Both sides must land on the SAME pixel dimensions: a mismatch is a
//! typed `size_mismatch` naming both sizes, never a silent scale. The
//! per-pixel rule is the port of
//! the pinned gladius source at `src/visual.rs` (`png_diff`/`DiffOpts`)
//! in `crate::cap` (per-channel delta above `threshold` counts, union
//! bbox, ratio); the returned image marks changed pixels solid red over a
//! dimmed greyscale copy of `base`. Read-only: no activation, no input.

use crate::cap::{decode_png, diff_image, finalize, Img};
use crate::screen::{dispatch_screenshot, ShotArgs};
use base64::Engine as _;
use serde_json::{Map, Value};

pub struct DiffArgs {
    pub base: Value,
    pub next: Value,
    pub threshold: i64,
    pub max_px: Option<i64>,
    pub out: Option<String>,
    pub bbox: bool,
    /// `[[left,top,right,bottom],ÔÇª]` in native operand pixels.
    pub mask: Option<Value>,
}

/// Parse the `mask` input into native-pixel rects. Shape errors are typed
/// `bad_region`, the same code the frame check uses, so a caller has one
/// failure to handle for the whole input.
fn parse_mask(v: &Value) -> Result<Vec<[i64; 4]>, String> {
    let arr = v.as_array().ok_or_else(|| {
        format!("error: bad_region: mask must be [[left,top,right,bottom],...] (got {v})")
    })?;
    let mut out = Vec::with_capacity(arr.len());
    for item in arr {
        let r = item.as_array().ok_or_else(|| {
            format!("error: bad_region: a mask rect must be [left,top,right,bottom] (got {item})")
        })?;
        if r.len() != 4 {
            return Err(format!(
                "error: bad_region: a mask rect must have 4 values, got {} in {item}",
                r.len()
            ));
        }
        let mut rect = [0i64; 4];
        for (i, x) in r.iter().enumerate() {
            rect[i] = x.as_i64().ok_or_else(|| {
                format!("error: bad_region: a mask rect value must be an integer (got {x})")
            })?;
        }
        out.push(rect);
    }
    Ok(out)
}

/// Decode one `diff` operand to RGB pixels and its origin. `{path}` reads a
/// PNG file and has no origin (`null`); anything else is captured through
/// the screenshot path at native pixels (lossless PNG, no grid, no
/// elements) and decoded back, so the window lock, region crop and display
/// routing stay exactly the ones `screenshot` proves, and the capture's own
/// `source{x,y,w,h,kind}` comes back with the pixels instead of being
/// discarded.
fn resolve_operand(side: &str, v: &Value) -> Result<(Img, Value), String> {
    if let Value::Object(o) = v {
        if let Some(p) = o.get("path") {
            if o.get("privacyMasks").is_some_and(|m| !m.is_null()) {
                return Err(format!(
                    "error: bad_mask: {side} privacyMasks need a live capture target; a {{path}} operand has no screen geometry"
                ));
            }
            let path = p.as_str().ok_or_else(|| {
                format!("error: bad_diff: {side} path must be a string (got {p})")
            })?;
            let bytes = std::fs::read(path)
                .map_err(|e| format!("error: bad_diff: cannot read {side} {path}: {e}"))?;
            let img = decode_png(&bytes).map_err(|e| format!("error: bad_diff: {side}: {e}"))?;
            return Ok((img, Value::Null));
        }
    }
    let shot = match v {
        Value::String(s) => ShotArgs {
            element: None,
            allow_blank: false,
            display: -1,
            region: None,
            window: Some(s.clone()),
            max_px: None,
            fmt: "png".to_string(),
            quality: None,
            grid: false,
            allow_crop_fallback: false,
            elements: false,
            out: None,
            target: None,
            privacy_masks: vec![],
        },
        Value::Object(o) => {
            let window = match o.get("window") {
                None | Some(Value::Null) => None,
                Some(Value::String(s)) => Some(s.clone()),
                Some(x) => {
                    return Err(format!(
                        "error: bad_diff: {side} window must be a string (got {x})"
                    ));
                }
            };
            let target = match o.get("target") {
                None | Some(Value::Null) => None,
                Some(t @ (Value::Object(_) | Value::String(_))) => Some(t.clone()),
                Some(x) => {
                    return Err(format!(
                        "error: bad_diff: {side} target must be an object or selector string (got {x})"
                    ));
                }
            };
            let display = match o.get("display") {
                None | Some(Value::Null) => -1,
                Some(Value::Number(n)) => n.as_i64().ok_or_else(|| {
                    format!("error: bad_diff: {side} display must be an integer (got {n})")
                })?,
                Some(x) => {
                    return Err(format!(
                        "error: bad_diff: {side} display must be an integer (got {x})"
                    ));
                }
            };
            let region = match o.get("region") {
                None | Some(Value::Null) => None,
                Some(Value::Array(a)) => Some(a.clone()),
                Some(x) => {
                    return Err(format!(
                        "error: bad_diff: {side} region must be [left,top,right,bottom] (got {x})"
                    ));
                }
            };
            let privacy_masks = match o.get("privacyMasks") {
                None | Some(Value::Null) => Vec::new(),
                Some(Value::Array(a)) => a.clone(),
                Some(x) => {
                    return Err(format!(
                        "error: bad_mask: {side} privacyMasks must be an array (got {x})"
                    ))
                }
            };
            ShotArgs {
                element: None,
                allow_blank: false,
                display,
                region,
                window,
                max_px: None,
                fmt: "png".to_string(),
                quality: None,
                grid: false,
                allow_crop_fallback: false,
                elements: false,
                out: None,
                target,
                privacy_masks,
            }
        }
        x => {
            return Err(format!(
                "error: bad_diff: {side} must be {{path:\"<png>\"}} or a capture target (got {x})"
            ));
        }
    };
    let reply: Value = serde_json::from_str(&dispatch_screenshot(&shot))
        .map_err(|e| format!("error: bad_diff: {side}: capture reply unparseable: {e}"))?;
    if reply.get("isError") == Some(&Value::from(true)) {
        let detail = reply
            .get("content")
            .and_then(|c| c.as_array())
            .map(|blocks| {
                blocks
                    .iter()
                    .filter_map(|b| b.get("text").and_then(|t| t.as_str()))
                    .collect::<Vec<_>>()
                    .join(" | ")
            })
            .unwrap_or_else(|| "capture failed".to_string());
        return Err(format!("error: bad_diff: {side}: {detail}"));
    }
    let b64 = reply
        .get("content")
        .and_then(|c| c.as_array())
        .and_then(|blocks| {
            blocks
                .iter()
                .find_map(|b| b.get("data").and_then(|d| d.as_str()))
        })
        .ok_or_else(|| format!("error: bad_diff: {side}: capture returned no image"))?;
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(b64)
        .map_err(|e| format!("error: bad_diff: {side}: capture bytes are not base64: {e}"))?;
    let img = decode_png(&bytes).map_err(|e| format!("error: bad_diff: {side}: {e}"))?;
    let source = reply.get("source").cloned().unwrap_or(Value::Null);
    Ok((img, source))
}

fn err_payload(items: Vec<(&str, Value)>) -> String {
    let mut m = Map::new();
    m.insert("ok".to_string(), Value::from(false));
    for (k, v) in items {
        m.insert(k.to_string(), v);
    }
    crate::wrapped_text(&crate::py_dumps(&Value::Object(m)))
}

/// The `image{w,h,format,quality}` block for the bytes a diff returns, with
/// the same shape `screenshot` uses (`quality` is null unless the format
/// carries a quality at all).
fn image_object(iw: i64, ih: i64, fmt: &str, quality: i64) -> Value {
    let mut m = Map::new();
    m.insert("w".to_string(), Value::from(iw));
    m.insert("h".to_string(), Value::from(ih));
    m.insert("format".to_string(), Value::from(fmt.to_string()));
    m.insert(
        "quality".to_string(),
        if fmt == "jpeg" {
            Value::from(quality)
        } else {
            Value::Null
        },
    );
    Value::Object(m)
}

pub const REGION_CAP: usize = 128;

fn changed_pixels(base: &Img, next: &Img, thr: u8, mask_rects: &[[i64; 4]]) -> Vec<bool> {
    let w = base.w.max(0) as usize;
    let h = base.h.max(0) as usize;
    let n = w * h;
    let mut masked = vec![false; n];
    for &[l, t, r, b] in mask_rects {
        for y in t.max(0)..b.min(h as i64) {
            for x in l.max(0)..r.min(w as i64) {
                masked[y as usize * w + x as usize] = true;
            }
        }
    }
    let mut changed = vec![false; n];
    for p in 0..n {
        if masked[p] {
            continue;
        }
        let d = (0..3)
            .map(|c| base.px[3 * p + c].abs_diff(next.px[3 * p + c]))
            .max()
            .unwrap_or(0);
        changed[p] = d > thr;
    }
    changed
}

/// regions: 4-connected components of changed pixels (row-major scan, largest first by changed desc then rect y,x), rect=[x,y,w,h] native pixels, capped at REGION_CAP with region_count/regions_truncated stating the full count.
fn compute_regions(changed: &[bool], w: i32, h: i32) -> (Vec<Value>, i64, bool) {
    let wu = w.max(0) as usize;
    let mut visited = vec![false; changed.len()];
    let mut comps: Vec<([i64; 4], i64)> = Vec::new();
    for start in 0..changed.len() {
        if !changed[start] || visited[start] {
            continue;
        }
        let (mut minx, mut miny) = (wu as i64, h.max(0) as i64);
        let (mut maxx, mut maxy) = (-1i64, -1i64);
        let mut count: i64 = 0;
        let mut stack = vec![start];
        visited[start] = true;
        while let Some(p) = stack.pop() {
            let (x, y) = ((p % wu) as i64, (p / wu) as i64);
            count += 1;
            minx = minx.min(x);
            miny = miny.min(y);
            maxx = maxx.max(x);
            maxy = maxy.max(y);
            let push = |q: usize, stack: &mut Vec<usize>, visited: &mut Vec<bool>| {
                if changed[q] && !visited[q] {
                    visited[q] = true;
                    stack.push(q);
                }
            };
            if x > 0 {
                push(p - 1, &mut stack, &mut visited);
            }
            if x + 1 < wu as i64 {
                push(p + 1, &mut stack, &mut visited);
            }
            if y > 0 {
                push(p - wu, &mut stack, &mut visited);
            }
            if y + 1 < h.max(0) as i64 {
                push(p + wu, &mut stack, &mut visited);
            }
        }
        comps.push(([minx, miny, maxx - minx + 1, maxy - miny + 1], count));
    }
    comps.sort_by(|a, b| {
        b.1.cmp(&a.1)
            .then(a.0[1].cmp(&b.0[1]))
            .then(a.0[0].cmp(&b.0[0]))
    });
    let total_count = comps.len() as i64;
    let truncated = comps.len() > REGION_CAP;
    let regions = comps
        .into_iter()
        .take(REGION_CAP)
        .map(|(rect, changed_n)| {
            let area = rect[2] * rect[3];
            let mut m = Map::new();
            m.insert(
                "rect".to_string(),
                Value::from(vec![
                    Value::from(rect[0]),
                    Value::from(rect[1]),
                    Value::from(rect[2]),
                    Value::from(rect[3]),
                ]),
            );
            m.insert("changed".to_string(), Value::from(changed_n));
            m.insert("total".to_string(), Value::from(area));
            m.insert(
                "ratio".to_string(),
                Value::from(if area > 0 {
                    changed_n as f64 / area as f64
                } else {
                    0.0
                }),
            );
            Value::Object(m)
        })
        .collect();
    (regions, total_count, truncated)
}

pub fn dispatch_diff(a: &DiffArgs) -> String {
    dispatch_diff_overwrite(a, false)
}

/// Checked-write entry: caller-facing `out` refuses an existing file unless overwrite; internal test/baseline writes bypass dispatch and stay direct.
pub fn dispatch_diff_overwrite(a: &DiffArgs, overwrite: bool) -> String {
    if !(0..=255).contains(&a.threshold) {
        return err_payload(vec![(
            "error",
            Value::from(format!(
                "error: bad_diff: threshold must be 0-255 (got {})",
                a.threshold
            )),
        )]);
    }
    let thr = a.threshold as u8;
    let (base, base_source) = match resolve_operand("base", &a.base) {
        Ok(v) => v,
        Err(e) => return err_payload(vec![("error", Value::from(e))]),
    };
    let (next, next_source) = match resolve_operand("next", &a.next) {
        Ok(v) => v,
        Err(e) => return err_payload(vec![("error", Value::from(e))]),
    };
    let mut mask_rects: Vec<[i64; 4]> = Vec::new();
    let mask = match a.mask.as_ref() {
        None => None,
        Some(v) => {
            match parse_mask(v).and_then(|rects| {
                let m = crate::cap::Mask::new(&rects, base.w, base.h)?;
                mask_rects = rects;
                Ok(m)
            }) {
                Ok(m) => Some(m),
                Err(e) => {
                    return err_payload(vec![
                        ("code", Value::from("bad_region")),
                        ("error", Value::from(e)),
                    ])
                }
            }
        }
    };
    let d = match crate::cap::pixel_diff(&base, &next, thr, mask.as_ref()) {
        Ok(d) => d,
        Err(e) => {
            return err_payload(vec![
                ("code", Value::from("size_mismatch")),
                ("error", Value::from(e)),
                (
                    "base",
                    Value::from({
                        let mut m = Map::new();
                        m.insert("w".to_string(), Value::from(base.w as i64));
                        m.insert("h".to_string(), Value::from(base.h as i64));
                        m
                    }),
                ),
                (
                    "next",
                    Value::from({
                        let mut m = Map::new();
                        m.insert("w".to_string(), Value::from(next.w as i64));
                        m.insert("h".to_string(), Value::from(next.h as i64));
                        m
                    }),
                ),
            ]);
        }
    };
    let mut payload = Map::new();
    payload.insert("ok".to_string(), Value::from(true));
    payload.insert("changed".to_string(), Value::from(d.changed));
    payload.insert("total".to_string(), Value::from(d.total));
    payload.insert("ratio".to_string(), Value::from(d.ratio));
    payload.insert("masked_px".to_string(), Value::from(d.masked));
    payload.insert(
        "bbox".to_string(),
        match (a.bbox, d.bbox) {
            (true, Some(b)) => Value::from(vec![
                Value::from(b[0]),
                Value::from(b[1]),
                Value::from(b[2]),
                Value::from(b[3]),
            ]),
            _ => Value::Null,
        },
    );
    payload.insert("identical".to_string(), Value::from(d.identical));
    let changed_map = changed_pixels(&base, &next, thr, &mask_rects);
    let (region_values, region_count, regions_truncated) =
        compute_regions(&changed_map, base.w, base.h);
    payload.insert("regions".to_string(), Value::Array(region_values));
    payload.insert("region_count".to_string(), Value::from(region_count));
    payload.insert(
        "regions_truncated".to_string(),
        Value::from(regions_truncated),
    );
    let mut base_o = Map::new();
    base_o.insert("w".to_string(), Value::from(base.w as i64));
    base_o.insert("h".to_string(), Value::from(base.h as i64));
    payload.insert("base".to_string(), Value::from(base_o));
    let mut next_o = Map::new();
    next_o.insert("w".to_string(), Value::from(next.w as i64));
    next_o.insert("h".to_string(), Value::from(next.h as i64));
    payload.insert("next".to_string(), Value::from(next_o));
    payload.insert("threshold".to_string(), Value::from(a.threshold));
    payload.insert("bbox_space".to_string(), Value::from("native"));
    payload.insert("base_source".to_string(), base_source);
    payload.insert("next_source".to_string(), next_source);
    if d.identical {
        if let Some(path) = a.out.as_deref() {
            let flat = Img {
                w: base.w,
                h: base.h,
                px: {
                    let n = base.w as usize * base.h as usize;
                    let mut px = vec![0u8; n * 3];
                    for (i, chunk) in px.as_chunks_mut::<3>().0.iter_mut().enumerate() {
                        let dim = (crate::cap::gray_of(
                            base.px[3 * i],
                            base.px[3 * i + 1],
                            base.px[3 * i + 2],
                        ) as u32
                            * 3
                            / 5) as u8;
                        chunk[0] = dim;
                        chunk[1] = dim;
                        chunk[2] = dim;
                    }
                    px
                },
            };
            let (data, iw, ih, scale, f, q) = match finalize(flat, a.max_px, "png", None, false) {
                Ok(v) => v,
                Err(e) => return err_payload(vec![("error", Value::from(e))]),
            };
            payload.insert("image".to_string(), image_object(iw, ih, &f, q));
            payload.insert("scale".to_string(), Value::from(scale));
            match crate::cap::write_bytes_out_overwrite(path, &data, overwrite) {
                Ok(sha) => {
                    payload.insert(
                        "diff_out".to_string(),
                        Value::from(crate::cap::out_object_with_sha(path, data.len(), &f, &sha)),
                    );
                }
                Err(e) => return err_payload(vec![("error", Value::from(e))]),
            }
        } else {
            payload.insert("diff_out".to_string(), Value::Null);
        }
        return crate::wrapped_text(&crate::py_dumps(&Value::Object(payload)));
    }
    let viz = match diff_image(&base, &next, thr, mask.as_ref()) {
        Ok(im) => im,
        Err(e) => return err_payload(vec![("error", Value::from(e))]),
    };
    let (data, iw, ih, scale, f, q) = match finalize(viz, a.max_px, "png", None, false) {
        Ok(v) => v,
        Err(e) => return err_payload(vec![("error", Value::from(e))]),
    };
    payload.insert("image".to_string(), image_object(iw, ih, &f, q));
    payload.insert("scale".to_string(), Value::from(scale));
    if let Some(path) = a.out.as_deref() {
        match crate::cap::write_bytes_out_overwrite(path, &data, overwrite) {
            Ok(sha) => {
                payload.insert(
                    "diff_out".to_string(),
                    Value::from(crate::cap::out_object_with_sha(path, data.len(), &f, &sha)),
                );
            }
            Err(e) => return err_payload(vec![("error", Value::from(e))]),
        }
    } else {
        payload.insert("diff_out".to_string(), Value::Null);
    }
    let mime = if f == "png" {
        "image/png"
    } else {
        "image/jpeg"
    };
    let blocks = vec![
        crate::image_block(
            &base64::engine::general_purpose::STANDARD.encode(&data),
            mime,
        ),
        crate::text_block(&crate::py_dumps(&Value::Object(payload.clone()))),
    ];
    crate::screenshot_ok(&blocks, &Value::Object(payload))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;

    fn solid_img(w: i32, h: i32, r: u8, g: u8, b: u8) -> crate::cap::Img {
        let mut px = vec![0u8; w as usize * h as usize * 3];
        for i in 0..w as usize * h as usize {
            px[3 * i] = r;
            px[3 * i + 1] = g;
            px[3 * i + 2] = b;
        }
        crate::cap::Img { w, h, px }
    }

    fn allowed_types(prop: &Value) -> Vec<String> {
        let mut out = Vec::new();
        let mut push_t = |t: &Value| match t {
            Value::String(s) => out.push(s.clone()),
            Value::Array(a) => {
                for x in a {
                    if let Some(s) = x.as_str() {
                        out.push(s.to_string());
                    }
                }
            }
            _ => {}
        };
        if let Some(t) = prop.get("type") {
            push_t(t);
        }
        for key in ["anyOf", "oneOf"] {
            if let Some(arr) = prop.get(key).and_then(|v| v.as_array()) {
                for variant in arr {
                    if let Some(t) = variant.get("type") {
                        push_t(t);
                    }
                }
            }
        }
        out
    }

    fn actual_type(v: &Value) -> &'static str {
        match v {
            Value::Null => "null",
            Value::Bool(_) => "boolean",
            Value::Number(n) => {
                if n.is_i64() || n.is_u64() {
                    "integer"
                } else {
                    "number"
                }
            }
            Value::String(_) => "string",
            Value::Array(_) => "array",
            Value::Object(_) => "object",
        }
    }

    fn assert_payload_valid_against_output_schema(payload: &Value) {
        let tool: Value =
            serde_json::from_str(crate::schemas::TOOL_DIFF).expect("TOOL_DIFF parses");
        let schema = tool.get("outputSchema").expect("diff outputSchema present");
        let props = schema
            .get("properties")
            .and_then(|p| p.as_object())
            .expect("outputSchema properties");
        let required: Vec<String> = schema
            .get("required")
            .and_then(|r| r.as_array())
            .map(|a| {
                a.iter()
                    .filter_map(|v| v.as_str().map(str::to_string))
                    .collect()
            })
            .unwrap_or_default();
        for r in &required {
            assert!(
                payload.get(r).is_some(),
                "missing required field {r}, payload: {payload}"
            );
        }
        let obj = payload.as_object().expect("payload is an object");
        for (k, v) in obj {
            let Some(prop) = props.get(k) else {
                continue;
            };
            let allowed = allowed_types(prop);
            let actual = actual_type(v);
            let ok = allowed.iter().any(|a| a == actual)
                || (actual == "integer" && allowed.iter().any(|a| a == "number"));
            assert!(
                ok,
                "field `{k}` value {v} (type {actual}) not allowed by schema {prop}"
            );
        }
    }

    fn write_png(path: &std::path::Path, img: &crate::cap::Img) {
        let bytes = crate::cap::encode_png(img).expect("encode png");
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).expect("create parent");
        }
        std::fs::write(path, bytes).expect("write png");
    }

    fn path_arg(path: &std::path::Path) -> Value {
        let mut m = Map::new();
        m.insert(
            "path".to_string(),
            Value::from(path.to_string_lossy().to_string()),
        );
        Value::Object(m)
    }

    fn structured_of_dispatch(a: &DiffArgs) -> Value {
        let outer_s = dispatch_diff(a);
        let outer: Value = serde_json::from_str(&outer_s).expect("outer envelope parses");
        assert_eq!(
            outer.get("isError"),
            Some(&Value::from(false)),
            "diff must succeed, got: {outer}"
        );
        outer
            .get("structuredContent")
            .cloned()
            .expect("structuredContent present")
    }

    /// The identical-case response (`bbox: null`, `diff_out: null`) and the
    /// differing-case response (real bbox) must both validate against the
    /// tool's own declared `outputSchema`.
    #[test]
    fn diff_payload_matches_declared_output_schema() {
        let dir = std::env::temp_dir().join(format!("puppet-diff-schema-{}", std::process::id()));
        let base_p = dir.join("base.png");
        let next_p = dir.join("next.png");
        let alt_p = dir.join("alt.png");

        let solid = solid_img(10, 10, 60, 120, 200);
        write_png(&base_p, &solid);
        write_png(&next_p, &solid);
        let sc = structured_of_dispatch(&DiffArgs {
            base: path_arg(&base_p),
            next: path_arg(&next_p),
            threshold: 0,
            max_px: None,
            out: None,
            bbox: true,
            mask: None,
        });
        assert_eq!(sc.get("identical"), Some(&Value::from(true)));
        assert_eq!(sc.get("changed"), Some(&Value::from(0)));
        assert_eq!(sc.get("bbox"), Some(&Value::Null));
        assert_payload_valid_against_output_schema(&sc);

        let mut altered = solid_img(10, 10, 60, 120, 200);
        let p = (5 * 10 + 3) as usize;
        altered.px[3 * p] = 255;
        altered.px[3 * p + 1] = 0;
        altered.px[3 * p + 2] = 0;
        write_png(&alt_p, &altered);
        let sc2 = structured_of_dispatch(&DiffArgs {
            base: path_arg(&base_p),
            next: path_arg(&alt_p),
            threshold: 0,
            max_px: None,
            out: None,
            bbox: true,
            mask: None,
        });
        assert_eq!(sc2.get("identical"), Some(&Value::from(false)));
        assert_eq!(sc2.get("changed"), Some(&Value::from(1)));
        let bbox = sc2.get("bbox").expect("bbox present");
        assert!(
            bbox.is_array() && bbox.as_array().map(|a| a.len()) == Some(4),
            "differing bbox is [x,y,w,h], got: {bbox}"
        );
        assert_payload_valid_against_output_schema(&sc2);

        let _ = std::fs::remove_dir_all(&dir);
    }

    fn set_px(img: &mut crate::cap::Img, x: usize, y: usize) {
        let p = y * img.w as usize + x;
        img.px[3 * p] = 255;
        img.px[3 * p + 1] = 0;
        img.px[3 * p + 2] = 0;
    }

    #[test]
    fn regions_group_changed_pixels_into_connected_components() {
        let base = solid_img(12, 8, 60, 120, 200);
        let mut next = solid_img(12, 8, 60, 120, 200);
        for (x, y) in [
            (2usize, 2usize),
            (3, 2),
            (3, 3),
            (9, 5),
            (10, 5),
            (10, 6),
            (4, 4),
            (0, 7),
        ] {
            set_px(&mut next, x, y);
        }
        let changed = changed_pixels(&base, &next, 0, &[]);
        let (regions, count, truncated) = compute_regions(&changed, 12, 8);
        assert_eq!(count, 4, "{regions:?}");
        assert!(!truncated);
        assert_eq!(regions.len(), 4, "{regions:?}");
        assert_eq!(
            regions[0]["rect"],
            serde_json::json!([2, 2, 2, 2]),
            "{regions:?}"
        );
        assert_eq!(regions[0]["changed"], 3, "{regions:?}");
        assert_eq!(regions[0]["total"], 4, "{regions:?}");
        assert_eq!(regions[0]["ratio"], 0.75, "{regions:?}");
        assert_eq!(
            regions[1]["rect"],
            serde_json::json!([9, 5, 2, 2]),
            "{regions:?}"
        );
        assert_eq!(regions[1]["changed"], 3, "{regions:?}");
        assert_eq!(
            regions[2]["rect"],
            serde_json::json!([4, 4, 1, 1]),
            "diagonal pixels stay separate: {regions:?}"
        );
        assert_eq!(
            regions[3]["rect"],
            serde_json::json!([0, 7, 1, 1]),
            "{regions:?}"
        );
        let masked = changed_pixels(&base, &next, 0, &[[9, 5, 11, 7]]);
        let (regions2, count2, _) = compute_regions(&masked, 12, 8);
        assert_eq!(count2, 3, "masked component excluded: {regions2:?}");
        let (empty, empty_count, empty_trunc) = compute_regions(&vec![false; 96], 12, 8);
        assert!(empty.is_empty() && empty_count == 0 && !empty_trunc);
    }

    fn diff_args(base: Value, next: Value, out: Option<String>) -> DiffArgs {
        DiffArgs {
            base,
            next,
            threshold: 0,
            max_px: None,
            out,
            bbox: true,
            mask: None,
        }
    }

    #[test]
    fn diff_dispatch_reports_regions_and_checked_out_writes() {
        let dir = std::env::temp_dir().join(format!("puppet-diff-regions-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("temp dir");
        let base_p = dir.join("base.png");
        let next_p = dir.join("next.png");
        let solid = solid_img(10, 10, 60, 120, 200);
        write_png(&base_p, &solid);
        let mut altered = solid_img(10, 10, 60, 120, 200);
        for (x, y) in [(2usize, 2usize), (3, 2), (8, 8)] {
            set_px(&mut altered, x, y);
        }
        write_png(&next_p, &altered);
        let sc = structured_of_dispatch(&diff_args(path_arg(&base_p), path_arg(&next_p), None));
        assert_eq!(sc["changed"], 3, "{sc}");
        assert_eq!(sc["region_count"], 2, "{sc}");
        assert_eq!(sc["regions_truncated"], false, "{sc}");
        assert_eq!(
            sc["regions"][0]["rect"],
            serde_json::json!([2, 2, 2, 1]),
            "{sc}"
        );
        assert_eq!(sc["regions"][0]["changed"], 2, "{sc}");
        assert_eq!(
            sc["regions"][1]["rect"],
            serde_json::json!([8, 8, 1, 1]),
            "{sc}"
        );
        let same = structured_of_dispatch(&diff_args(path_arg(&base_p), path_arg(&base_p), None));
        assert_eq!(same["regions"], serde_json::json!([]), "{same}");
        assert_eq!(same["region_count"], 0, "{same}");
        let out_p = dir.join("diff-out.png");
        let out_s = out_p.to_string_lossy().to_string();
        std::fs::write(&out_p, b"sentinel").expect("seed out");
        let refused_outer: Value = serde_json::from_str(&dispatch_diff(&diff_args(
            path_arg(&base_p),
            path_arg(&next_p),
            Some(out_s.clone()),
        )))
        .expect("outer parses");
        let refusal = refused_outer["structuredContent"]["error"]
            .as_str()
            .unwrap_or("")
            .to_string();
        assert!(
            refusal.contains("bad_out") && refusal.contains("refusing to overwrite"),
            "differing-branch checked refusal: {refused_outer}"
        );
        assert_eq!(
            std::fs::read(&out_p).expect("read out"),
            b"sentinel",
            "refusal must not clobber"
        );
        let refused_same: Value = serde_json::from_str(&dispatch_diff(&diff_args(
            path_arg(&base_p),
            path_arg(&base_p),
            Some(out_s.clone()),
        )))
        .expect("outer parses");
        let refusal2 = refused_same["structuredContent"]["error"]
            .as_str()
            .unwrap_or("")
            .to_string();
        assert!(
            refusal2.contains("refusing to overwrite"),
            "identical-branch checked refusal: {refused_same}"
        );
        assert_eq!(std::fs::read(&out_p).expect("read out"), b"sentinel");
        let fresh_p = dir.join("fresh-out.png");
        let fresh_s = fresh_p.to_string_lossy().to_string();
        let wrote = structured_of_dispatch(&diff_args(
            path_arg(&base_p),
            path_arg(&next_p),
            Some(fresh_s.clone()),
        ));
        let on_disk = std::fs::read(&fresh_p).expect("diff out written");
        assert_eq!(wrote["diff_out"]["path"], fresh_s, "{wrote}");
        assert_eq!(wrote["diff_out"]["bytes"], on_disk.len(), "{wrote}");
        assert_eq!(
            wrote["diff_out"]["sha256"],
            crate::cap::sha256_hex(&on_disk),
            "{wrote}"
        );
        let again_outer: Value = serde_json::from_str(&dispatch_diff(&diff_args(
            path_arg(&base_p),
            path_arg(&next_p),
            Some(fresh_s.clone()),
        )))
        .expect("outer parses");
        assert!(
            again_outer["structuredContent"]["error"]
                .as_str()
                .unwrap_or("")
                .contains("refusing to overwrite"),
            "second write must refuse: {again_outer}"
        );
        assert_eq!(
            std::fs::read(&fresh_p).expect("read fresh"),
            on_disk,
            "refusal must not clobber"
        );
        let overwritten_s = dispatch_diff_overwrite(
            &diff_args(path_arg(&base_p), path_arg(&next_p), Some(fresh_s.clone())),
            true,
        );
        let overwritten: Value = serde_json::from_str(&overwritten_s).expect("outer parses");
        assert_eq!(
            overwritten.get("isError"),
            Some(&Value::from(false)),
            "overwrite opt-in must succeed: {overwritten}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
