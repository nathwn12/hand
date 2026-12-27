//! Entire-screen eyes: one compact read of the virtual desktop with no
//! target, no focus change, and no pointer movement.
//!
//! Captures native pixels of the virtual desktop (or one monitor / region),
//! runs local OCR for semantic text when a language pack exists, and merges
//! the monitor map, window map, cursor position and foreground hwnd. A
//! missing OCR pack degrades to `ocr.unavailable` rather than failing sight.

use serde_json::{json, Map, Value};
use std::time::Instant;
use windows_sys::Win32::Foundation::POINT;
use windows_sys::Win32::UI::WindowsAndMessaging::GetCursorPos;

const MAX_GRAB_EDGE: i64 = 8192;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Args {
    pub display: i64,
    pub region: Option<[i64; 4]>,
    pub ocr: bool,
}

fn typed_err(code: &str, msg: impl Into<String>, next_action: &str) -> String {
    crate::wrapped_text(&crate::py_dumps_compact(&json!({
        "ok": false,
        "code": code,
        "error": msg.into(),
        "next_action": next_action,
    })))
}

/// Validate argument shapes/types. Scope containment is checked in `dispatch`
/// once the live monitor geometry is known.
pub(crate) fn parse_args(args: &Map<String, Value>) -> Result<Args, Vec<crate::VErr>> {
    let mut errs = Vec::new();
    crate::check_no_extra(args, &mut errs, &["display", "region", "ocr"]);
    let display = crate::req_int(args, &mut errs, "display", -1).unwrap_or(-1);
    let ocr = match args.get("ocr") {
        None => true,
        Some(_) => crate::req_bool(args, &mut errs, "ocr").unwrap_or(true),
    };
    let region = match args.get("region") {
        None | Some(Value::Null) => None,
        Some(Value::Array(a)) if a.len() == 4 => {
            let mut r = [0i64; 4];
            for (i, v) in a.iter().enumerate() {
                match crate::coerce_int(v) {
                    Ok(n) => r[i] = n,
                    Err((msg, typ)) => errs.push(crate::VErr {
                        loc: format!("region[{i}]"),
                        msg,
                        typ,
                        iv: crate::render_iv(v),
                        it: crate::input_type_of(v).to_string(),
                    }),
                }
            }
            Some(r)
        }
        Some(v) => {
            errs.push(crate::VErr {
                loc: "region".to_string(),
                msg: "Input should be a valid list of 4 integers".to_string(),
                typ: "list_type".to_string(),
                iv: crate::render_iv(v),
                it: crate::input_type_of(v).to_string(),
            });
            None
        }
    };
    if let Some(r) = region {
        if r[2] <= r[0] || r[3] <= r[1] {
            errs.push(crate::VErr {
                loc: "region".to_string(),
                msg: "region must have right>left and bottom>top".to_string(),
                typ: "value_error".to_string(),
                iv: crate::render_iv(&Value::Array(r.iter().map(|n| Value::from(*n)).collect())),
                it: "list".to_string(),
            });
        }
    }
    if errs.is_empty() {
        Ok(Args {
            display,
            region,
            ocr,
        })
    } else {
        Err(errs)
    }
}

fn window_rows() -> Vec<Value> {
    let raw = crate::winop::do_list_windows_filtered(false, None, None, None, None);
    let outer: Value = match serde_json::from_str(&raw) {
        Ok(v) => v,
        Err(_) => return Vec::new(),
    };
    outer
        .get("structuredContent")
        .and_then(|sc| sc.get("windows"))
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default()
}

fn cursor_pos() -> Value {
    let mut pt = POINT { x: 0, y: 0 };
    let ok = unsafe { GetCursorPos(&mut pt) != 0 };
    if ok {
        json!({"x": pt.x as i64, "y": pt.y as i64})
    } else {
        json!({"x": 0, "y": 0, "unavailable": "GetCursorPos failed"})
    }
}

fn ocr_of(bgra: &[u8], w: i32, h: i32, origin: [i64; 4]) -> Value {
    let started = Instant::now();
    match crate::vision::ocr_bgra(bgra, w, h) {
        Err(e) => {
            let (code, cause, next_action) = e.cause_and_next();
            json!({
                "code": code,
                "unavailable": cause,
                "next_action": next_action,
                "ocr_ms": started.elapsed().as_millis() as u64,
            })
        }
        Ok(words) => {
            let shifted: Vec<crate::vision::Word> = words
                .into_iter()
                .map(|w| crate::vision::Word {
                    text: w.text,
                    x: w.x + origin[0] as f32,
                    y: w.y + origin[1] as f32,
                    w: w.w,
                    h: w.h,
                })
                .collect();
            let groups = crate::vision::group_lines(&shifted);
            let lines: Vec<String> = groups
                .iter()
                .map(|g| {
                    let mut idx = g.indices.clone();
                    idx.sort_by(|a, b| {
                        shifted[*a]
                            .x
                            .partial_cmp(&shifted[*b].x)
                            .unwrap_or(std::cmp::Ordering::Equal)
                    });
                    idx.iter()
                        .map(|&i| shifted[i].text.as_str())
                        .collect::<Vec<_>>()
                        .join(" ")
                })
                .collect();
            let word_rows: Vec<Value> = shifted
                .iter()
                .map(|w| {
                    json!({
                        "text": w.text,
                        "x": w.x.round() as i64,
                        "y": w.y.round() as i64,
                        "w": w.w.round() as i64,
                        "h": w.h.round() as i64,
                    })
                })
                .collect();
            json!({
                "lines": lines,
                "words": word_rows,
                "ocr_ms": started.elapsed().as_millis() as u64,
            })
        }
    }
}

/// Capture one compact screen-eyes frame without touching focus, z-order,
/// the pointer, or the clipboard. Used by both `dispatch` and the background
/// watch ring; every API here is background-safe (ADR-0006 no-steal).
pub fn capture_frame(display: i64, region: Option<Vec<i32>>, ocr: bool) -> Result<Value, String> {
    let region = match region {
        None => None,
        Some(r) if r.len() == 4 => Some([r[0] as i64, r[1] as i64, r[2] as i64, r[3] as i64]),
        Some(_) => {
            return Err(typed_err(
                "bad_region",
                "region needs 4 corners",
                "pass [left,top,right,bottom] in screen pixels",
            ))
        }
    };
    capture_frame_inner(display, region, ocr)
}

fn capture_frame_inner(display: i64, region: Option<[i64; 4]>, ocr: bool) -> Result<Value, String> {
    let mons = crate::display_monitors();
    let (vx, vy, vr, vb) = crate::virtual_rect();
    let displays: Vec<Value> = mons
        .iter()
        .enumerate()
        .map(|(i, r)| json!({"index": i, "rect": r}))
        .collect();
    let scope: [i64; 4] = if display == -1 {
        [vx as i64, vy as i64, vr as i64, vb as i64]
    } else {
        match crate::screen::monitor_rect(&mons, display) {
            Ok(m) => [m[0] as i64, m[1] as i64, m[2] as i64, m[3] as i64],
            Err(e) => {
                return Err(typed_err(
                    "bad_display",
                    e,
                    "pass display=-1 for the virtual desktop or 0..displays.len()-1",
                ))
            }
        }
    };
    let rect = match region {
        None => scope,
        Some(r) => {
            if r[0] < scope[0] || r[1] < scope[1] || r[2] > scope[2] || r[3] > scope[3] {
                return Err(typed_err(
                    "bad_region",
                    format!(
                        "region [{},{},{},{}] lies outside the captured scope [{},{},{},{}]",
                        r[0], r[1], r[2], r[3], scope[0], scope[1], scope[2], scope[3]
                    ),
                    "pass a region wholly inside the virtual desktop or selected display",
                ));
            }
            match crate::validate_region(r[0], r[1], r[2], r[3], MAX_GRAB_EDGE) {
                Ok(_) => r,
                Err(crate::RegionReject::Order) => {
                    return Err(typed_err(
                        "bad_region",
                        "region must have right>left and bottom>top",
                        "pass [left,top,right,bottom] in screen pixels",
                    ))
                }
                Err(crate::RegionReject::Extreme) => {
                    return Err(typed_err(
                        "bad_region",
                        "region coordinates outside i32 range",
                        "pass screen pixel coordinates inside i32 range",
                    ))
                }
                Err(crate::RegionReject::OverCap(w, h)) => {
                    return Err(typed_err(
                        "bad_region",
                        format!("region {w}x{h} exceeds the {MAX_GRAB_EDGE}px capture edge"),
                        "shrink the region",
                    ))
                }
            }
        }
    };
    let windows = window_rows();
    let cursor = cursor_pos();
    let foreground_hwnd =
        unsafe { windows_sys::Win32::UI::WindowsAndMessaging::GetForegroundWindow() as i64 };
    let mut out = Map::new();
    out.insert("ok".to_string(), Value::from(true));
    out.insert("scope".to_string(), Value::from("virtual-desktop"));
    out.insert("displays".to_string(), Value::Array(displays.to_vec()));
    out.insert(
        "virtual_rect".to_string(),
        Value::from(vec![vx as i64, vy as i64, vr as i64, vb as i64]),
    );
    out.insert(
        "capture_rect".to_string(),
        Value::from(vec![rect[0], rect[1], rect[2], rect[3]]),
    );
    out.insert("cursor".to_string(), cursor);
    out.insert("windows".to_string(), Value::Array(windows));
    out.insert("foreground_hwnd".to_string(), Value::from(foreground_hwnd));

    let capture_started = Instant::now();
    if !ocr {
        let probe = crate::cap::bitblt_probe(
            rect[0] as i32,
            rect[1] as i32,
            (rect[2] - rect[0]) as i32,
            (rect[3] - rect[1]) as i32,
        );
        let capture_ms = capture_started.elapsed().as_millis() as u64;
        out.insert("capture_ms".to_string(), Value::from(capture_ms));
        out.insert("ocr_ms".to_string(), Value::from(0));
        if let Err(e) = probe {
            out.insert("ok".to_string(), Value::from(false));
            out.insert("code".to_string(), Value::from("capture_unavailable"));
            out.insert(
                "error".to_string(),
                Value::from(format!("screen capture failed: {e}")),
            );
        }
        return Ok(Value::Object(out));
    }
    let grab = crate::cap::bitblt_bgra(
        rect[0] as i32,
        rect[1] as i32,
        (rect[2] - rect[0]) as i32,
        (rect[3] - rect[1]) as i32,
    );
    let capture_ms = capture_started.elapsed().as_millis() as u64;
    out.insert("capture_ms".to_string(), Value::from(capture_ms));
    match grab {
        Ok(bgra) => {
            if ocr {
                let ocr = ocr_of(
                    &bgra,
                    (rect[2] - rect[0]) as i32,
                    (rect[3] - rect[1]) as i32,
                    rect,
                );
                let ocr_ms = ocr
                    .get("ocr_ms")
                    .and_then(Value::as_u64)
                    .unwrap_or_default();
                out.insert("ocr".to_string(), ocr);
                out.insert("ocr_ms".to_string(), Value::from(ocr_ms));
            } else {
                out.insert("ocr_ms".to_string(), Value::from(0));
            }
        }
        Err(e) => {
            out.insert("ok".to_string(), Value::from(false));
            out.insert("code".to_string(), Value::from("capture_unavailable"));
            out.insert(
                "error".to_string(),
                Value::from(format!("screen capture failed: {e}")),
            );
            out.insert("ocr_ms".to_string(), Value::from(0));
        }
    }
    Ok(Value::Object(out))
}

/// Execute the screen tool and return the MCP envelope.
pub fn dispatch(args: &Map<String, Value>) -> String {
    let a = match parse_args(args) {
        Ok(a) => a,
        Err(errs) => return crate::err_result_text(&crate::verr_text("screen", &errs)),
    };
    let mut frame = match capture_frame_inner(a.display, a.region, a.ocr) {
        Ok(v) => v,
        Err(e) => return e,
    };
    let watch = crate::watch::status_value();
    if watch.get("active").and_then(Value::as_bool) == Some(true) {
        if let Some(m) = frame.as_object_mut() {
            m.insert("watch".to_string(), watch);
        }
    }
    crate::wrapped_text(&crate::py_dumps_compact(&frame))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn defaults_and_known_args() {
        let a = parse_args(&Map::new()).expect("defaults");
        assert_eq!(a.display, -1);
        assert_eq!(a.region, None);
        assert!(a.ocr);
        let mut m = Map::new();
        m.insert("display".to_string(), json!(1));
        m.insert("region".to_string(), json!([0, 0, 100, 200]));
        m.insert("ocr".to_string(), json!(false));
        let a = parse_args(&m).expect("valid args");
        assert_eq!(a.display, 1);
        assert_eq!(a.region, Some([0, 0, 100, 200]));
        assert!(!a.ocr);
    }

    #[test]
    fn unknown_arg_and_bad_types_rejected() {
        let mut m = Map::new();
        m.insert("target".to_string(), json!("notepad"));
        assert!(parse_args(&m).is_err(), "screen has no target selector");
        m.clear();
        m.insert("display".to_string(), json!("all"));
        assert!(parse_args(&m).is_err(), "display must be an integer");
        m.clear();
        m.insert("region".to_string(), json!([0, 0, 10]));
        assert!(parse_args(&m).is_err(), "region needs 4 corners");
        m.clear();
        m.insert("region".to_string(), json!([10, 10, 0, 0]));
        assert!(parse_args(&m).is_err(), "region must be ordered");
        m.clear();
        m.insert("ocr".to_string(), json!("yes"));
        assert!(parse_args(&m).is_ok(), "ocr accepts bool-like strings");
        m.insert("ocr".to_string(), json!("maybe"));
        assert!(parse_args(&m).is_err(), "ocr rejects garbage");
    }

    #[test]
    fn screen_tool_reports_the_desktop_map_without_ocr() {
        let _g = crate::fixture::desktop();
        let frame = crate::serve::hand_call(
            json!(1),
            "1",
            json!({"name": "screen", "arguments": {"ocr": false}}),
        )
        .expect("screen reply");
        let sc = &frame["result"]["structuredContent"];
        assert_eq!(sc["ok"], json!(true), "{sc}");
        assert_eq!(sc["scope"], json!("virtual-desktop"), "{sc}");
        assert!(sc["displays"].as_array().is_some_and(|a| !a.is_empty()));
        assert!(sc["windows"].as_array().is_some_and(|a| !a.is_empty()));
        assert!(sc.get("capture_ms").is_some());
        assert_eq!(sc["ocr_ms"], json!(0));
        assert!(sc.get("ocr").is_none(), "ocr:false skips OCR");
    }

    #[test]
    fn screen_tool_ocr_degrades_gracefully_without_a_language_pack() {
        let _g = crate::fixture::desktop();
        let frame =
            crate::serve::hand_call(json!(1), "1", json!({"name": "screen", "arguments": {}}))
                .expect("screen reply");
        let sc = &frame["result"]["structuredContent"];
        assert_eq!(sc["ok"], json!(true), "{sc}");
        let ocr = sc.get("ocr").expect("ocr object");
        assert!(
            ocr.get("lines").is_some() || ocr.get("unavailable").is_some(),
            "OCR must return text or a typed unavailability: {ocr}"
        );
        assert!(sc.get("ocr_ms").is_some());
    }
}
