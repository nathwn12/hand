use crate::burst::do_burst;
use crate::schemas::{
    TOOL_ASSERT_LAYOUT, TOOL_CURSOR, TOOL_DIFF, TOOL_DO, TOOL_ELEMENTS, TOOL_LIST_WINDOWS,
    TOOL_RECORD, TOOL_SCREENSHOT, TOOL_WINDOW,
};
use crate::screen::{dispatch_screenshot_with_frame_overwrite, ShotArgs};
use crate::shot::{compact_entry, elements_object, CaptureFrame};
use crate::winop::{do_cursor, do_window, WinArgs};
use crate::{
    check_no_extra, coerce_int, coerce_str, display_monitors, err_result_text, missing_arg,
    opt_int, opt_str, py_dumps, req_bool, req_int, req_str, verr_text, wrapped_text, VErr,
    ALL_VERSIONS, LATEST_VERSION, MODERN_VERSION, SUPPORTED_VERSIONS,
};
use serde_json::{Map, Value};
use std::io::{BufRead, Write};
use std::sync::{
    atomic::{AtomicBool, AtomicUsize, Ordering},
    mpsc, Arc, LazyLock, Mutex,
};
use std::time::{Duration, Instant};

pub const TOOL_TEXT: &str = r#"{"name":"text","title":"Text","annotations":{"title":"Text","readOnlyHint":true,"destructiveHint":false,"idempotentHint":true,"openWorldHint":false},"description":"Local OCR and perception for a canvas-drawn window with no native controls.\nProbes the UIA tree first; a window exposing native controls is refused with one cause and one next_action (use desktop_elements). Refuses a minimized window, a failed capture, or a missing OCR language pack the same way.\nReturns text words with box/centre/confidence, lines and blocks, layout classes each with the evidence rule that earned them, client x/y/w/h plus the same rect in screen px and the window dpi, z (null with a reason when paint order is unobservable), the pixel grid and measured capture/OCR/total ms. Confidence is a named pixel heuristic: Windows.Media.Ocr exposes no per-word score. Read-only: no focus, no input, no network. Optional snapshot_id pins a historical UIA probe (30 s expiry, cap 4); omit it, or pass a cross-window, cross-depth, stale-generation or expired id: those ids miss silently and walk fresh. The caller asserts no change since issue: this process's desktop_do retires ids, window identity is revalidated on hits, and ids are unique per process. No detection of external changes, typing, animation, background updates or a do from another process; a stale id returns stale data. The response names the id used, or 0 when the probe failed.","inputSchema":{"type":"object","additionalProperties":false,"properties":{"title":{"anyOf":[{"type":"string"},{"type":"null"}],"default":null},"hwnd":{"anyOf":[{"type":"integer"},{"type":"null"}],"default":null},"max_depth":{"type":"integer","minimum":1,"maximum":32,"default":8},"snapshot_id":{"anyOf":[{"type":"integer"},{"type":"null"}],"default":null},"target":{"anyOf":[{"type":"object","additionalProperties":false,"properties":{"hwnd":{"type":"integer"},"pid":{"type":"integer"},"exe":{"type":"string"},"appId":{"type":"string"},"titleContains":{"type":"string"},"className":{"type":"string"}}},{"type":"string"},{"type":"null"}],"default":null}}}}"#;

fn derived_worker_count() -> usize {
    let cores = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(1)
        .max(1);
    (cores / 2).clamp(1, 16)
}

static WORKER_COUNT: LazyLock<usize> = LazyLock::new(derived_worker_count);
static MAX_IN_FLIGHT: LazyLock<usize> = LazyLock::new(|| (*WORKER_COUNT).saturating_mul(2));

pub(crate) fn worker_count() -> usize {
    *WORKER_COUNT
}

pub(crate) fn max_in_flight() -> usize {
    *MAX_IN_FLIGHT
}

static OP_EMA_MS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

pub(crate) fn note_op_ms(ms: u64) {
    let prev = OP_EMA_MS.load(Ordering::Relaxed);
    let next = if prev == 0 {
        ms
    } else {
        (prev * 7 + ms.max(1)) / 8
    };
    OP_EMA_MS.store(next, Ordering::Relaxed);
}

pub(crate) fn serve_poll_ms() -> u64 {
    let ema = OP_EMA_MS.load(Ordering::Relaxed);
    if ema == 0 {
        20
    } else {
        (ema / 10).clamp(2, 50)
    }
}

/// C77/K31: purpose=view default max_px from the monitor union long
/// edge scaled by system DPI/96, halved for token economy, banded
/// 320..4096; 1024 until monitors are measurable.
pub(crate) fn derived_view_max_px() -> i64 {
    let rects = crate::display_monitors();
    if rects.is_empty() {
        return 1024;
    }
    let minx = rects.iter().map(|r| r[0]).min().unwrap_or(0);
    let miny = rects.iter().map(|r| r[1]).min().unwrap_or(0);
    let maxx = rects.iter().map(|r| r[0] + r[2]).max().unwrap_or(0);
    let maxy = rects.iter().map(|r| r[1] + r[3]).max().unwrap_or(0);
    let long_edge = (maxx - minx).max(maxy - miny) as i64;
    if long_edge <= 0 {
        return 1024;
    }
    #[repr(C)]
    struct Pt {
        x: i32,
        y: i32,
    }
    extern "system" {
        fn GetDpiForSystem() -> u32;
    }
    let _ = Pt { x: 0, y: 0 };
    let dpi = unsafe { GetDpiForSystem() };
    let scale = if dpi >= 72 { dpi as f64 / 96.0 } else { 1.0 };
    ((long_edge as f64 * scale / 2.0) as i64).clamp(320, 4096)
}

static INPUT_LOCK: LazyLock<Mutex<()>> = LazyLock::new(|| Mutex::new(()));

// Mirrors the shutdown-drain band: 8x job EMA, banded 2s..30s.
const LOCK_INPUT_DEADLINE_MS: (u64, u64) = (2_000, 30_000);

fn lock_input_cancellable() -> Option<std::sync::MutexGuard<'static, ()>> {
    let ema = OP_EMA_MS.load(Ordering::Relaxed);
    let budget = if ema == 0 {
        Duration::from_millis(LOCK_INPUT_DEADLINE_MS.0)
    } else {
        Duration::from_millis((ema * 8).clamp(LOCK_INPUT_DEADLINE_MS.0, LOCK_INPUT_DEADLINE_MS.1))
    };
    let deadline = Instant::now() + budget;
    loop {
        match INPUT_LOCK.try_lock() {
            Ok(g) => return Some(g),
            Err(std::sync::TryLockError::Poisoned(e)) => return Some(e.into_inner()),
            Err(std::sync::TryLockError::WouldBlock) => {
                if crate::cancel::cancelled() {
                    return None;
                }
                if Instant::now() >= deadline {
                    return None;
                }
                std::thread::sleep(Duration::from_millis(serve_poll_ms()));
            }
        }
    }
}

fn emit_line<W: Write>(sink: &Mutex<W>, line: String) -> std::io::Result<()> {
    let mut g = sink.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    writeln!(g, "{line}")?;
    g.flush()
}

fn result_line(id: &Value, result: &str) -> String {
    let ids = serde_json::to_string(id).unwrap();
    format!("{{\"jsonrpc\":\"2.0\",\"id\":{ids},\"result\":{result}}}")
}

fn error_line(id: &Value, code: i64, msg: &str) -> String {
    let ids = serde_json::to_string(id).unwrap();
    let ms = serde_json::to_string(msg).unwrap();
    format!("{{\"jsonrpc\":\"2.0\",\"id\":{ids},\"error\":{{\"code\":{code},\"message\":{ms}}}}}")
}

fn error_data_line(id: &Value, code: i64, msg: &str, data: &Value) -> String {
    let ids = serde_json::to_string(id).unwrap();
    let ms = serde_json::to_string(msg).unwrap();
    let ds = serde_json::to_string(data).unwrap();
    format!("{{\"jsonrpc\":\"2.0\",\"id\":{ids},\"error\":{{\"code\":{code},\"message\":{ms},\"data\":{ds}}}}}")
}

fn write_result<W: Write>(out: &Mutex<W>, id: &Value, result: &str) -> std::io::Result<()> {
    emit_line(out, result_line(id, result))
}

fn write_error<W: Write>(out: &Mutex<W>, id: &Value, code: i64, msg: &str) -> std::io::Result<()> {
    emit_line(out, error_line(id, code, msg))
}

fn write_error_with_data<W: Write>(
    out: &Mutex<W>,
    id: &Value,
    code: i64,
    msg: &str,
    data: &Value,
) -> std::io::Result<()> {
    emit_line(out, error_data_line(id, code, msg, data))
}

fn init_result(params: &Value) -> String {
    let v = params
        .get("protocolVersion")
        .and_then(|x| x.as_str())
        .unwrap_or("");
    let echo = if SUPPORTED_VERSIONS.contains(&v) {
        v
    } else {
        LATEST_VERSION
    };
    format!(
        "{{\"protocolVersion\":{},\"capabilities\":{{\"tools\":{{\"listChanged\":false}}}},\"serverInfo\":{{\"name\":\"puppet\",\"version\":{}}},\"instructions\":{}}}",
        serde_json::to_string(echo).unwrap(),
        serde_json::to_string(env!("CARGO_PKG_VERSION")).unwrap(),
        serde_json::to_string(&crate::claims::instructions()).unwrap()
    )
}

fn tools_list_result() -> String {
    format!("{{\"tools\":[{TOOL_SCREENSHOT},{TOOL_DIFF},{TOOL_LIST_WINDOWS},{TOOL_WINDOW},{TOOL_DO},{TOOL_CURSOR},{TOOL_ELEMENTS},{TOOL_ASSERT_LAYOUT},{TOOL_RECORD},{TOOL_TEXT}]}}")
}

fn discover_result() -> String {
    let supported: Vec<Value> = ALL_VERSIONS.iter().map(|v| Value::from(*v)).collect();
    format!(
        "{{\"supportedVersions\":{},\"capabilities\":{{\"tools\":{{\"listChanged\":false}}}},\"serverInfo\":{{\"name\":\"puppet\",\"version\":{}}},\"instructions\":{},\"resultType\":\"complete\"}}",
        serde_json::to_string(&Value::Array(supported)).unwrap(),
        serde_json::to_string(env!("CARGO_PKG_VERSION")).unwrap(),
        serde_json::to_string(&crate::claims::instructions()).unwrap()
    )
}

pub fn meta_version(v: &Value) -> Option<Value> {
    v.get("params")?
        .as_object()?
        .get("_meta")?
        .as_object()?
        .get("io.modelcontextprotocol/protocolVersion")
        .cloned()
}

fn with_result_type(result: &str) -> String {
    let t = result.trim_end();
    match t.strip_suffix('}') {
        Some(body) => format!("{body},\"resultType\":\"complete\"}}"),
        None => result.to_string(),
    }
}

fn call_window(args: &Map<String, Value>) -> String {
    let mut errs = Vec::new();
    check_no_extra(
        args,
        &mut errs,
        &[
            "action",
            "title",
            "hwnd",
            "x",
            "y",
            "width",
            "height",
            "target",
            "allow_foreground",
        ],
    );
    let action = match args.get("action") {
        None => {
            errs.push(missing_arg("window", args, "action"));
            None
        }
        Some(Value::Null) => {
            errs.push(crate::VErr {
                loc: "action".to_string(),
                msg: "Input should be a valid string".to_string(),
                typ: "string_type".to_string(),
                iv: "None".to_string(),
                it: "NoneType".to_string(),
            });
            None
        }
        Some(v) => match coerce_str(v) {
            Ok(s) => Some(s),
            Err((msg, typ)) => {
                errs.push(crate::VErr {
                    loc: "action".to_string(),
                    msg,
                    typ,
                    iv: crate::render_iv(v),
                    it: crate::input_type_of(v).to_string(),
                });
                None
            }
        },
    };
    let title = opt_str(args, &mut errs, "title");
    let hwnd = opt_int(args, &mut errs, "hwnd");
    let x = opt_int(args, &mut errs, "x");
    let y = opt_int(args, &mut errs, "y");
    let width = opt_int(args, &mut errs, "width");
    let height = opt_int(args, &mut errs, "height");
    let target = opt_target(args, &mut errs);
    let allow_foreground = req_bool(args, &mut errs, "allow_foreground");
    if !errs.is_empty() {
        return err_result_text(&verr_text("window", &errs));
    }
    let action = action.unwrap();
    if matches!(
        action.to_ascii_lowercase().as_str(),
        "move" | "resize" | "minimize" | "restore" | "close" | "topmost"
    ) && !crate::presence::allows_input()
    {
        return wrapped_text(&py_dumps(&serde_json::json!({
            "ok": false, "code": "owner_present", "action": action,
            "error": "owner_present: window changes are paused during owner activity",
            "next_action": crate::presence::OWNER_PRESENT_NEXT_ACTION
        })));
    }
    do_window(&WinArgs {
        action,
        title: title.unwrap(),
        hwnd: hwnd.unwrap(),
        x: x.unwrap(),
        y: y.unwrap(),
        width: width.unwrap(),
        height: height.unwrap(),
        target: target.unwrap(),
        allow_foreground: allow_foreground.unwrap(),
    })
}

fn call_elements(args: &Map<String, Value>) -> String {
    let mut errs = Vec::new();
    let fg_before =
        unsafe { windows_sys::Win32::UI::WindowsAndMessaging::GetForegroundWindow() as i64 };
    let mut cur_before = windows_sys::Win32::Foundation::POINT { x: 0, y: 0 };
    let cursor_before =
        unsafe { windows_sys::Win32::UI::WindowsAndMessaging::GetCursorPos(&mut cur_before) != 0 }
            .then_some((cur_before.x as i64, cur_before.y as i64));
    let evidence = crate::no_steal::Evidence::begin(fg_before, cursor_before);
    check_no_extra(
        args,
        &mut errs,
        &[
            "title",
            "hwnd",
            "detail",
            "max_depth",
            "offset",
            "target",
            "query",
            "role",
            "snapshot_id",
            "since_hash",
            "since_generation",
            "delta",
            "fields",
            "projection",
            "terse",
            "timeout_ms",
        ],
    );
    let title = opt_str(args, &mut errs, "title");
    let hwnd = opt_int(args, &mut errs, "hwnd");
    let target = opt_target(args, &mut errs);
    let detail = req_bool(args, &mut errs, "detail");
    let max_depth = req_int(args, &mut errs, "max_depth", 8);
    let offset = req_int(args, &mut errs, "offset", 0);
    let query = opt_str(args, &mut errs, "query");
    let role = opt_str(args, &mut errs, "role");
    let snapshot_id = opt_int(args, &mut errs, "snapshot_id");
    let since_hash = opt_str(args, &mut errs, "since_hash");
    let since_generation = opt_int(args, &mut errs, "since_generation");
    let timeout_ms = opt_int(args, &mut errs, "timeout_ms");
    let delta_flag = req_bool(args, &mut errs, "delta");
    let terse_flag = req_bool(args, &mut errs, "terse");
    let fields_arg: Option<Vec<String>> =
        match args.get("fields").or_else(|| args.get("projection")) {
            None | Some(Value::Null) => None,
            Some(Value::Array(a)) => Some(
                a.iter()
                    .filter_map(|x| x.as_str().map(str::to_string))
                    .collect(),
            ),
            Some(Value::String(s)) => Some(
                s.split(',')
                    .map(|x| x.trim().to_string())
                    .filter(|x| !x.is_empty())
                    .collect(),
            ),
            Some(other) => {
                errs.push(crate::VErr {
                    loc: "fields".to_string(),
                    msg: "Input should be a valid list of strings".to_string(),
                    typ: "list_type".to_string(),
                    iv: crate::render_iv(other),
                    it: crate::input_type_of(other).to_string(),
                });
                None
            }
        };
    if !errs.is_empty() {
        return err_result_text(&verr_text("elements", &errs));
    }
    let (t, h, tg, d, md, off, q, r, sid) = (
        title.unwrap(),
        hwnd.unwrap(),
        target.unwrap(),
        detail.unwrap(),
        max_depth.unwrap(),
        offset.unwrap(),
        query.unwrap(),
        role.unwrap(),
        snapshot_id.unwrap().filter(|v| *v > 0).map(|v| v as u64),
    );
    let since_hash_v = since_hash.unwrap().filter(|s| !s.trim().is_empty());
    let since_gen_v = since_generation
        .unwrap()
        .filter(|x| *x > 0)
        .map(|x| x as u64);
    let delta_v = delta_flag.unwrap_or(false);
    let terse_v = terse_flag.unwrap_or(false);
    if !(1..=32).contains(&md) {
        let mut payload = Map::new();
        payload.insert("ok".to_string(), Value::from(false));
        payload.insert(
            "error".to_string(),
            Value::from(format!("max_depth must be an integer 1..32 (got {md})")),
        );
        return wrapped_text(&py_dumps(&Value::Object(payload)));
    }
    if off < 0 {
        let mut payload = Map::new();
        payload.insert("ok".to_string(), Value::from(false));
        payload.insert(
            "error".to_string(),
            Value::from(format!("offset must be an integer >= 0 (got {off})")),
        );
        return wrapped_text(&py_dumps(&Value::Object(payload)));
    }
    let timeout_ms_v = match timeout_ms.unwrap() {
        None => None,
        Some(v) if (50..=120000).contains(&v) => Some(v as u64),
        Some(v) => {
            let mut payload = Map::new();
            payload.insert("ok".to_string(), Value::from(false));
            payload.insert(
                "error".to_string(),
                Value::from(format!(
                    "timeout_ms must be an integer 50..120000 (got {v})"
                )),
            );
            return wrapped_text(&py_dumps(&Value::Object(payload)));
        }
    };
    // K35: per-call UIA deadline override for this walk.
    let _timeout_guard = crate::deadline::scope_timeout_override(timeout_ms_v);
    let mut locked: Option<crate::target::TargetLock> = None;
    let (hwnd_r, err, cands) = match tg {
        Some(v) => match crate::target::TargetSpec::parse(&v) {
            Err(e) => (None, Some(e.text()), e.candidates.clone()),
            Ok(spec) => match crate::target::lock(&spec) {
                Err(e) => (None, Some(e.text()), e.candidates.clone()),
                Ok(l) => {
                    let h = l.hwnd as windows_sys::Win32::Foundation::HWND;
                    locked = Some(l);
                    (Some(h), None, None)
                }
            },
        },
        None => match crate::cap::lock_legacy(h, t.as_deref()) {
            Ok(l) => {
                let hw = l.hwnd as windows_sys::Win32::Foundation::HWND;
                locked = Some(l);
                (Some(hw), None, None)
            }
            Err(e) => (None, Some(e.text()), e.candidates.clone()),
        },
    };
    if hwnd_r.is_none() {
        let mut payload = Map::new();
        payload.insert("ok".to_string(), Value::from(false));
        payload.insert("error".to_string(), Value::from(err.unwrap()));
        if let Some(c) = cands {
            payload.insert(
                "candidates".to_string(),
                Value::from(c.into_iter().map(Value::Object).collect::<Vec<_>>()),
            );
        }
        return wrapped_text(&py_dumps(&Value::Object(payload)));
    }
    if let Err(e) = crate::screen::revalidate_locked(&locked) {
        let mut payload = Map::new();
        payload.insert("ok".to_string(), Value::from(false));
        payload.insert("code".to_string(), Value::from("target_gone"));
        payload.insert("error".to_string(), Value::from(e));
        return wrapped_text(&py_dumps(&Value::Object(payload)));
    }
    if let Some(sh) = &since_hash_v {
        if d || sid.is_none() {
            if let Some((cached, snap_id)) =
                crate::shot::peek_cached_model_and_snapshot_id(hwnd_r.unwrap(), md)
            {
                let cur_hash = cached
                    .detail
                    .get("tree_hash")
                    .and_then(Value::as_str)
                    .map(str::to_string);
                let cur_gen = cached
                    .detail
                    .get("generation")
                    .and_then(Value::as_u64)
                    .unwrap_or(0);
                let gen_ok = since_gen_v.is_none_or(|g| g == cur_gen);
                if gen_ok && cur_hash.as_deref() == Some(sh.as_str()) {
                    let mut tiny = Map::new();
                    tiny.insert("ok".to_string(), Value::from(true));
                    tiny.insert("unchanged".to_string(), Value::from(true));
                    tiny.insert(
                        "tree_hash".to_string(),
                        Value::from(cur_hash.unwrap_or_default()),
                    );
                    tiny.insert("generation".to_string(), Value::from(cur_gen));
                    tiny.insert("snapshot_id".to_string(), Value::from(snap_id));
                    tiny.insert(
                        "content_trust".to_string(),
                        Value::from("untrusted_app_content"),
                    );
                    return wrapped_text(&py_dumps(&Value::Object(tiny)));
                }
            }
        }
    }
    let (mut model, snapshot_out, _lease) = crate::shot::read_model_with_detail(
        hwnd_r.unwrap(),
        md,
        off as usize,
        q.as_deref(),
        r.as_deref(),
        if d { None } else { sid },
        d,
    );
    crate::shot::attach_element_keys(&mut model.entries);
    let mut entries: Vec<Value> = if d {
        model
            .entries
            .into_iter()
            .map(|mut e| {
                if model.backend == "uia" {
                    if let Some(path) = e.get("path").and_then(|v| v.as_str()) {
                        if let Ok(full) = crate::uia::uia_element_text(hwnd_r.unwrap() as i64, path)
                        {
                            let (text, truncated) = crate::shot::cap_text(&full);
                            e.insert("text".to_string(), Value::from(text));
                            e.insert("text_truncated".to_string(), Value::from(truncated));
                        }
                    }
                }
                Value::Object(e)
            })
            .collect()
    } else {
        model
            .entries
            .iter()
            .map(compact_entry)
            .map(Value::Object)
            .collect()
    };
    if let Some(fields) = &fields_arg {
        if !fields.is_empty() {
            for entry_v in entries.iter_mut() {
                if let Value::Object(m) = entry_v {
                    m.retain(|k, _| fields.iter().any(|f| f == k));
                }
            }
        }
    }
    let mut o = elements_object(
        &model.backend,
        model.truncated,
        entries,
        &model.detail,
        model.next_offset,
    );
    o.insert("snapshot_id".to_string(), Value::from(snapshot_out));
    o.insert(
        "content_trust".to_string(),
        Value::from("untrusted_app_content"),
    );
    let cur_hash = o
        .get("tree_hash")
        .and_then(Value::as_str)
        .map(str::to_string);
    let cur_gen = o.get("generation").and_then(Value::as_u64).unwrap_or(0);
    if let Some(sh) = &since_hash_v {
        let gen_ok = since_gen_v.is_none_or(|g| g == cur_gen);
        if gen_ok && cur_hash.as_deref() == Some(sh.as_str()) {
            let mut tiny = Map::new();
            tiny.insert("ok".to_string(), Value::from(true));
            tiny.insert("unchanged".to_string(), Value::from(true));
            tiny.insert(
                "tree_hash".to_string(),
                Value::from(cur_hash.clone().unwrap_or_default()),
            );
            tiny.insert("generation".to_string(), Value::from(cur_gen));
            tiny.insert("snapshot_id".to_string(), Value::from(snapshot_out));
            tiny.insert(
                "content_trust".to_string(),
                Value::from("untrusted_app_content"),
            );
            return wrapped_text(&py_dumps(&Value::Object(tiny)));
        }
        o.insert("unchanged".to_string(), Value::from(false));
    } else if delta_v {
        o.insert("unchanged".to_string(), Value::from(false));
    }
    if o.get("elements")
        .and_then(Value::as_array)
        .is_some_and(|a| a.is_empty())
        && !model
            .detail
            .get("empty_reason")
            .and_then(Value::as_str)
            .is_some_and(|s| s.starts_with("win32 fallback failed"))
    {
        let probe = crate::uia::uia_walk_probe(hwnd_r.unwrap(), md);
        let reason = if model
            .detail
            .get("no_matching_elements")
            .and_then(Value::as_bool)
            .unwrap_or(false)
        {
            "no_matching_elements"
        } else if model.detail.get("empty_reason").and_then(Value::as_str)
            == Some(crate::shot::ELEMENT_PAGE_PAST_END)
        {
            crate::shot::ELEMENT_PAGE_PAST_END
        } else {
            "no_native_controls"
        };
        let mut e = Map::new();
        e.insert("empty".to_string(), Value::from(true));
        e.insert("reason".to_string(), Value::from(reason));
        e.insert(
            "depth".to_string(),
            probe
                .as_ref()
                .map(|(_, d)| Value::from(*d))
                .unwrap_or(Value::Null),
        );
        e.insert(
            "count".to_string(),
            probe
                .as_ref()
                .map(|(v, _)| Value::from(*v as i64))
                .unwrap_or(Value::Null),
        );
        if probe.is_err() {
            e.insert("count_reason".to_string(), Value::from("uia_probe_failed"));
        }
        o.insert("elements".to_string(), Value::Object(e));
        o.insert("empty_reason".to_string(), Value::from(reason));
    }
    if let Some(l) = &locked {
        o.insert("targetLocked".to_string(), Value::from(l.hwnd));
        if let Some(id) = &l.app_id {
            o.insert("appId".to_string(), Value::from(id.clone()));
        }
        if let Some(h) = &l.host {
            o.insert("hostHwnd".to_string(), Value::from(h.hwnd));
        }
    }
    if !terse_v {
        let cur_after = crate::no_steal::Evidence::cursor_now();
        evidence.finish(
            unsafe { windows_sys::Win32::UI::WindowsAndMessaging::GetForegroundWindow() as i64 },
            cur_after,
            hwnd_r.unwrap() as i64,
            &mut o,
        );
    }
    wrapped_text(&py_dumps(&Value::Object(o)))
}

fn assert_layout_typed(arg: &str, msg: String) -> String {
    let mut payload = Map::new();
    payload.insert("ok".to_string(), Value::from(false));
    payload.insert("code".to_string(), Value::from("invalid_args"));
    payload.insert("reason".to_string(), Value::from("bad_value"));
    payload.insert("tool".to_string(), Value::from("assert_layout"));
    payload.insert("arg".to_string(), Value::from(arg));
    payload.insert("error".to_string(), Value::from(msg));
    wrapped_text(&py_dumps(&Value::Object(payload)))
}

fn call_assert_layout(args: &Map<String, Value>) -> String {
    let mut errs = Vec::new();
    let fg_before =
        unsafe { windows_sys::Win32::UI::WindowsAndMessaging::GetForegroundWindow() as i64 };
    let mut cur_before = windows_sys::Win32::Foundation::POINT { x: 0, y: 0 };
    let cursor_before =
        unsafe { windows_sys::Win32::UI::WindowsAndMessaging::GetCursorPos(&mut cur_before) != 0 }
            .then_some((cur_before.x as i64, cur_before.y as i64));
    let evidence = crate::no_steal::Evidence::begin(fg_before, cursor_before);
    check_no_extra(
        args,
        &mut errs,
        &["title", "hwnd", "target", "max_depth", "targets", "checks"],
    );
    let title = opt_str(args, &mut errs, "title");
    let hwnd = opt_int(args, &mut errs, "hwnd");
    let target = opt_target(args, &mut errs);
    let max_depth = req_int(args, &mut errs, "max_depth", 8);
    if !errs.is_empty() {
        return err_result_text(&verr_text("assert_layout", &errs));
    }
    let (t, h, tg, md) = (
        title.unwrap(),
        hwnd.unwrap(),
        target.unwrap(),
        max_depth.unwrap(),
    );
    if !(1..=32).contains(&md) {
        let mut payload = Map::new();
        payload.insert("ok".to_string(), Value::from(false));
        payload.insert(
            "error".to_string(),
            Value::from(format!("max_depth must be an integer 1..32 (got {md})")),
        );
        return wrapped_text(&py_dumps(&Value::Object(payload)));
    }
    let targets = match args.get("targets") {
        None => {
            return assert_layout_typed(
                "targets",
                "assert_layout: 'targets' is required (name at least one element selector)"
                    .to_string(),
            )
        }
        Some(v) => match crate::uia::parse_layout_targets(v) {
            Ok(ts) => ts,
            Err((arg, msg)) => return assert_layout_typed(&arg, msg),
        },
    };
    let checks = match args.get("checks") {
        None => crate::uia::LayoutChecks::default(),
        Some(v) => match crate::uia::parse_layout_checks(Some(v)) {
            Ok(c) => c,
            Err((arg, msg)) => return assert_layout_typed(&arg, msg),
        },
    };
    let mut locked: Option<crate::target::TargetLock> = None;
    let (hwnd_r, err, cands) = match tg {
        Some(v) => match crate::target::TargetSpec::parse(&v) {
            Err(e) => (None, Some(e.text()), e.candidates.clone()),
            Ok(spec) => match crate::target::lock(&spec) {
                Err(e) => (None, Some(e.text()), e.candidates.clone()),
                Ok(l) => {
                    let h = l.hwnd as windows_sys::Win32::Foundation::HWND;
                    locked = Some(l);
                    (Some(h), None, None)
                }
            },
        },
        None => match crate::cap::lock_legacy(h, t.as_deref()) {
            Ok(l) => {
                let hw = l.hwnd as windows_sys::Win32::Foundation::HWND;
                locked = Some(l);
                (Some(hw), None, None)
            }
            Err(e) => (None, Some(e.text()), e.candidates.clone()),
        },
    };
    if hwnd_r.is_none() {
        let mut payload = Map::new();
        payload.insert("ok".to_string(), Value::from(false));
        payload.insert("error".to_string(), Value::from(err.unwrap()));
        if let Some(c) = cands {
            payload.insert(
                "candidates".to_string(),
                Value::from(c.into_iter().map(Value::Object).collect::<Vec<_>>()),
            );
        }
        return wrapped_text(&py_dumps(&Value::Object(payload)));
    }
    let hwnd_h = hwnd_r.unwrap();
    if let Err(e) = crate::screen::revalidate_locked(&locked) {
        let mut payload = Map::new();
        payload.insert("ok".to_string(), Value::from(false));
        payload.insert("code".to_string(), Value::from("target_gone"));
        payload.insert("error".to_string(), Value::from(e));
        return wrapped_text(&py_dumps(&Value::Object(payload)));
    }
    let revalidate = |payload: &mut Map<String, Value>| {
        if let Some(l) = &locked {
            payload.insert("target_locked".to_string(), Value::from(l.hwnd));
            payload.insert("hwnd".to_string(), Value::from(l.hwnd));
            if let Some(id) = &l.app_id {
                payload.insert("appId".to_string(), Value::from(id.clone()));
            }
            if let Some(hh) = &l.host {
                payload.insert("hostHwnd".to_string(), Value::from(hh.hwnd));
            }
        } else {
            payload.insert("hwnd".to_string(), Value::from(hwnd_h as i64));
        }
    };
    let (mut entries, backend, truncated, depth_capped) = crate::uia::layout_walk(hwnd_h, md);
    crate::shot::attach_element_keys(&mut entries);
    if checks.enabled.is_some() {
        let mut seen: Vec<usize> = Vec::new();
        for t in &targets {
            if let crate::uia::LayoutResolve::Found(i) =
                crate::uia::resolve_layout_entry(&entries, &t.selector, t.index)
            {
                if seen.contains(&i) {
                    continue;
                }
                seen.push(i);
                let enabled = if backend == "uia" {
                    match entries[i].get("path").and_then(Value::as_str) {
                        Some(p) => crate::uia::uia_is_enabled(hwnd_h, p).ok(),
                        None => None,
                    }
                } else {
                    entries[i]
                        .get("hwnd")
                        .and_then(Value::as_i64)
                        .map(|ch| unsafe {
                            windows_sys::Win32::UI::Input::KeyboardAndMouse::IsWindowEnabled(
                                ch as windows_sys::Win32::Foundation::HWND,
                            ) != 0
                        })
                };
                entries[i].insert(
                    "enabled".to_string(),
                    enabled.map(Value::from).unwrap_or(Value::Null),
                );
            }
        }
    }
    let mut rc = windows_sys::Win32::Foundation::RECT::default();
    let window_rect: [i64; 4] =
        if unsafe { windows_sys::Win32::UI::WindowsAndMessaging::GetWindowRect(hwnd_h, &mut rc) }
            != 0
        {
            [
                rc.left as i64,
                rc.top as i64,
                (rc.right - rc.left) as i64,
                (rc.bottom - rc.top) as i64,
            ]
        } else {
            [0, 0, 0, 0]
        };
    let outcome = crate::uia::evaluate_layout(&entries, &targets, &checks, window_rect);
    let mut payload = Map::new();
    match outcome {
        crate::uia::LayoutOutcome::Verdict {
            pass,
            checks: cs,
            targets: ts,
        } => {
            payload.insert("ok".to_string(), Value::from(true));
            payload.insert("pass".to_string(), Value::from(pass));
            payload.insert("checks".to_string(), Value::from(cs.to_vec()));
            payload.insert("targets".to_string(), Value::from(ts.to_vec()));
            payload.insert("backend".to_string(), Value::from(backend));
            payload.insert("truncated".to_string(), Value::from(truncated));
            payload.insert("depth_capped".to_string(), Value::from(depth_capped));
            payload.insert("depth_limit".to_string(), Value::from(md));
        }
        crate::uia::LayoutOutcome::StaleRef {
            selector,
            expected,
            actual,
        } => {
            payload.insert("ok".to_string(), Value::from(false));
            payload.insert("code".to_string(), Value::from("stale_ref"));
            payload.insert(
                "error".to_string(),
                Value::from(format!(
                    "stale_ref: element \"{selector}\" changed since its snapshot (expected fp {expected}, now {actual}). Take a fresh `elements` snapshot and retry with the new ref/fp."
                )),
            );
            payload.insert("target".to_string(), Value::from(selector));
            payload.insert("expected_fp".to_string(), Value::from(expected));
            payload.insert("actual_fp".to_string(), Value::from(actual));
        }
        crate::uia::LayoutOutcome::Ambiguous {
            selector,
            candidates,
        } => {
            payload.insert("ok".to_string(), Value::from(false));
            payload.insert("code".to_string(), Value::from("ambiguous_target"));
            payload.insert(
                "error".to_string(),
                Value::from(format!(
                    "ambiguous_target: {} elements match \"{selector}\" (pass \"index\" to choose). Nothing was asserted.",
                    candidates.len()
                )),
            );
            payload.insert("target".to_string(), Value::from(selector));
            payload.insert(
                "candidates".to_string(),
                Value::from(
                    candidates
                        .into_iter()
                        .map(Value::Object)
                        .collect::<Vec<_>>(),
                ),
            );
        }
        crate::uia::LayoutOutcome::Refused { selector, error } => {
            let code = if error.starts_with("ambiguous ") {
                "ambiguous_target"
            } else {
                "invalid_args"
            };
            payload.insert("ok".to_string(), Value::from(false));
            payload.insert("code".to_string(), Value::from(code));
            payload.insert("error".to_string(), Value::from(error));
            payload.insert("target".to_string(), Value::from(selector));
            if code == "invalid_args" {
                payload.insert("arg".to_string(), Value::from("targets"));
            }
        }
    }
    revalidate(&mut payload);
    let cur_after = crate::no_steal::Evidence::cursor_now();
    evidence.finish(
        unsafe { windows_sys::Win32::UI::WindowsAndMessaging::GetForegroundWindow() as i64 },
        cur_after,
        hwnd_h as i64,
        &mut payload,
    );
    wrapped_text(&py_dumps(&Value::Object(payload)))
}
fn text_refusal(code: &str, error: String, next_action: &str) -> String {
    text_refusal_with_snapshot(code, error, next_action, None)
}

fn text_refusal_with_snapshot(
    code: &str,
    error: String,
    next_action: &str,
    snapshot_id: Option<u64>,
) -> String {
    let mut p = Map::new();
    p.insert("ok".to_string(), Value::from(false));
    p.insert("code".to_string(), Value::from(code));
    p.insert("error".to_string(), Value::from(error));
    p.insert("next_action".to_string(), Value::from(next_action));
    if let Some(id) = snapshot_id {
        p.insert("snapshot_id".to_string(), Value::from(id));
    }
    wrapped_text(&py_dumps(&Value::Object(p)))
}

fn call_text(args: &Map<String, Value>) -> String {
    let mut errs = Vec::new();
    let fg_before =
        unsafe { windows_sys::Win32::UI::WindowsAndMessaging::GetForegroundWindow() as i64 };
    let mut cur_before = windows_sys::Win32::Foundation::POINT { x: 0, y: 0 };
    let cursor_before =
        unsafe { windows_sys::Win32::UI::WindowsAndMessaging::GetCursorPos(&mut cur_before) != 0 }
            .then_some((cur_before.x as i64, cur_before.y as i64));
    let evidence = crate::no_steal::Evidence::begin(fg_before, cursor_before);
    check_no_extra(
        args,
        &mut errs,
        &["title", "hwnd", "max_depth", "target", "snapshot_id"],
    );
    let title = opt_str(args, &mut errs, "title");
    let hwnd = opt_int(args, &mut errs, "hwnd");
    let target = opt_target(args, &mut errs);
    let max_depth = req_int(args, &mut errs, "max_depth", 8);
    let snapshot_id = opt_int(args, &mut errs, "snapshot_id");
    if !errs.is_empty() {
        return err_result_text(&verr_text("text", &errs));
    }
    let (t, h, tg, md, sid) = (
        title.unwrap(),
        hwnd.unwrap(),
        target.unwrap(),
        max_depth.unwrap(),
        snapshot_id.unwrap().filter(|v| *v > 0).map(|v| v as u64),
    );
    if !(1..=32).contains(&md) {
        return text_refusal(
            "invalid_args",
            format!("max_depth must be an integer 1..32 (got {md})"),
            "Retry with max_depth between 1 and 32.",
        );
    }
    let mut locked: Option<crate::target::TargetLock> = None;
    let (hwnd_r, err, cands) = match tg {
        Some(v) => match crate::target::TargetSpec::parse(&v) {
            Err(e) => (None, Some(e.text()), e.candidates.clone()),
            Ok(spec) => match crate::target::lock(&spec) {
                Err(e) => (None, Some(e.text()), e.candidates.clone()),
                Ok(l) => {
                    let hw = l.hwnd as windows_sys::Win32::Foundation::HWND;
                    locked = Some(l);
                    (Some(hw), None, None)
                }
            },
        },
        None => match crate::cap::lock_legacy(h, t.as_deref()) {
            Ok(l) => {
                let hw = l.hwnd as windows_sys::Win32::Foundation::HWND;
                locked = Some(l);
                (Some(hw), None, None)
            }
            Err(e) => (None, Some(e.text()), e.candidates.clone()),
        },
    };
    if hwnd_r.is_none() {
        let mut p = Map::new();
        p.insert("ok".to_string(), Value::from(false));
        p.insert("code".to_string(), Value::from("bad_target"));
        p.insert("error".to_string(), Value::from(err.unwrap()));
        p.insert(
            "next_action".to_string(),
            Value::from("List windows again and pass a fresh target to desktop_text."),
        );
        if let Some(c) = cands {
            p.insert(
                "candidates".to_string(),
                Value::from(c.into_iter().map(Value::Object).collect::<Vec<_>>()),
            );
        }
        return wrapped_text(&py_dumps(&Value::Object(p)));
    }
    if let Err(e) = crate::screen::revalidate_locked(&locked) {
        return text_refusal(
            "target_gone",
            e,
            "List windows again and pass a fresh target to desktop_text.",
        );
    }
    let hwnd = hwnd_r.unwrap();
    if unsafe { windows_sys::Win32::UI::WindowsAndMessaging::IsIconic(hwnd) } != 0 {
        return text_refusal(
            "window_minimized",
            "The target window is minimized, so no frame exists to inspect.".to_string(),
            "Restore it with desktop_window restore, then retry desktop_text.",
        );
    }
    let (model, snapshot_out, _lease) = crate::shot::read_model(hwnd, md, 0, None, None, sid);
    if !model.entries.is_empty() {
        return text_refusal_with_snapshot(
            "native_controls_present",
            format!(
                "This window exposes {} native controls, so OCR is reserved for canvas-drawn windows with no native controls.",
                model.entries.len()
            ),
            "Use desktop_elements to inspect this window's native controls.",
            Some(snapshot_out),
        );
    }

    let mut rc = windows_sys::Win32::Foundation::RECT::default();
    let mut p0 = windows_sys::Win32::Foundation::POINT { x: 0, y: 0 };
    let mut p1 = windows_sys::Win32::Foundation::POINT { x: 0, y: 0 };
    let mapped = unsafe {
        windows_sys::Win32::UI::WindowsAndMessaging::GetClientRect(hwnd, &mut rc) != 0
            && {
                p1.x = rc.right;
                p1.y = rc.bottom;
                true
            }
            && windows_sys::Win32::Graphics::Gdi::ClientToScreen(hwnd, &mut p0) != 0
            && windows_sys::Win32::Graphics::Gdi::ClientToScreen(hwnd, &mut p1) != 0
    };
    if !mapped || p1.x <= p0.x || p1.y <= p0.y {
        return text_refusal_with_snapshot(
            "capture_failed",
            "The target client rectangle could not be resolved, so no frame can be captured."
                .to_string(),
            "Retry desktop_text; if the window moved, list windows and pass a fresh target.",
            Some(snapshot_out),
        );
    }
    let source = [p0.x, p0.y, p1.x - p0.x, p1.y - p0.y];
    let capture_started = Instant::now();
    let img = unsafe { crate::cap::printwindow_grab(hwnd, source[2], source[3], 0x3) }
        .or_else(|_| crate::cap::bitblt_grab(source[0], source[1], source[2], source[3]));
    let img = match img {
        Ok(v) => v,
        Err(e) => {
            return text_refusal_with_snapshot(
                "capture_failed",
                format!("The target frame could not be captured: {e}."),
                "Retry desktop_text; if the window is elevated, check it with desktop_screenshot first.",
                Some(snapshot_out),
            )
        }
    };
    if crate::cap::max_channel_of(&img) < crate::cap::BLANK_THRESHOLD {
        return text_refusal_with_snapshot(
            "blank_frame",
            "The captured frame is blank, so it carries no text to recognise.".to_string(),
            "Retry desktop_text; if it stays blank, use desktop_screenshot to check the capture path.",
            Some(snapshot_out),
        );
    }
    let capture_ms = capture_started.elapsed().as_millis();
    let png = match crate::cap::encode_png(&img) {
        Ok(v) => v,
        Err(e) => {
            return text_refusal_with_snapshot(
                "capture_failed",
                format!("The captured frame could not be encoded for OCR: {e}."),
                "Retry desktop_text; the same frame is available through desktop_screenshot.",
                Some(snapshot_out),
            )
        }
    };
    let ocr_started = Instant::now();
    let words = match crate::vision::ocr_png(&png) {
        Ok(v) => v,
        Err(u) => {
            let (code, cause, next) = u.cause_and_next();
            return text_refusal_with_snapshot(code, cause, next, Some(snapshot_out));
        }
    };
    let ocr_ms = ocr_started.elapsed().as_millis();
    let dpi = unsafe { windows_sys::Win32::UI::HiDpi::GetDpiForWindow(hwnd) } as u32;
    let mut o = crate::vision::perceive(&crate::vision::PerceptionInput {
        img: &img,
        source,
        dpi,
        scale: 1.0,
        words: &words,
        capture_ms,
        ocr_ms,
    });
    o.insert("snapshot_id".to_string(), Value::from(snapshot_out));
    o.insert(
        "content_trust".to_string(),
        Value::from("untrusted_app_content"),
    );
    o.insert(
        "source".to_string(),
        Value::from(source.iter().map(|v| Value::from(*v)).collect::<Vec<_>>()),
    );
    if let Some(l) = &locked {
        o.insert("targetLocked".to_string(), Value::from(l.hwnd));
        if let Some(id) = &l.app_id {
            o.insert("appId".to_string(), Value::from(id.clone()));
        }
    }
    o.insert(
        "total_ms".to_string(),
        Value::from(capture_started.elapsed().as_millis() as u64),
    );
    let cur_after = crate::no_steal::Evidence::cursor_now();
    evidence.finish(
        unsafe { windows_sys::Win32::UI::WindowsAndMessaging::GetForegroundWindow() as i64 },
        cur_after,
        hwnd as i64,
        &mut o,
    );
    wrapped_text(&py_dumps(&Value::Object(o)))
}

fn call_screenshot(args: &Map<String, Value>) -> String {
    let mut errs = Vec::new();
    check_no_extra(
        args,
        &mut errs,
        &[
            "display",
            "region",
            "window",
            "max_px",
            "width",
            "height",
            "fmt",
            "quality",
            "grid",
            "allow_crop_fallback",
            "elements",
            "target",
            "out",
            "privacyMasks",
            "frame",
            "element",
            "allow_blank",
            "overwrite",
            "purpose",
        ],
    );
    let display = req_int(args, &mut errs, "display", -1);
    let region: Option<Option<Vec<Value>>> = match args.get("region") {
        None | Some(Value::Null) => Some(None),
        Some(Value::Array(a)) => Some(Some(a.clone())),
        Some(v) => {
            errs.push(crate::VErr {
                loc: "region".to_string(),
                msg: "Input should be a valid array".to_string(),
                typ: "list_type".to_string(),
                iv: crate::render_iv(v),
                it: crate::input_type_of(v).to_string(),
            });
            None
        }
    };
    let window = opt_str(args, &mut errs, "window");
    let frame_arg = opt_str(args, &mut errs, "frame");
    let element = opt_str(args, &mut errs, "element");
    let allow_blank = req_bool(args, &mut errs, "allow_blank");
    let overwrite = req_bool(args, &mut errs, "overwrite");
    let target = opt_target(args, &mut errs);
    let privacy_masks: Vec<Value> = match args.get("privacyMasks") {
        None | Some(Value::Null) => Vec::new(),
        Some(Value::Array(a)) => a.clone(),
        Some(v) => {
            errs.push(crate::VErr {
                loc: "privacyMasks".to_string(),
                msg: "Input should be a valid array of privacy masks".to_string(),
                typ: "list_type".to_string(),
                iv: crate::render_iv(v),
                it: crate::input_type_of(v).to_string(),
            });
            Vec::new()
        }
    };
    let max_px: Option<Option<i64>> = match args.get("max_px") {
        None => Some(None),
        Some(Value::Null) => Some(None),
        Some(v) => match coerce_int(v) {
            Ok(i) => Some(Some(i)),
            Err((msg, typ)) => {
                errs.push(crate::VErr {
                    loc: "max_px".to_string(),
                    msg,
                    typ,
                    iv: crate::render_iv(v),
                    it: crate::input_type_of(v).to_string(),
                });
                None
            }
        },
    };
    let width = opt_int(args, &mut errs, "width");
    let height = opt_int(args, &mut errs, "height");
    let exact: Option<(i64, i64)> = match (width.flatten(), height.flatten()) {
        (Some(w), Some(h)) => Some((w, h)),
        (None, None) => None,
        (Some(_), None) => {
            errs.push(crate::VErr {
                loc: "height".to_string(),
                msg: "width requires height for an exact-size capture".to_string(),
                typ: "missing_argument".to_string(),
                iv: crate::render_iv(&Value::Null),
                it: "int".to_string(),
            });
            None
        }
        (None, Some(_)) => {
            errs.push(crate::VErr {
                loc: "width".to_string(),
                msg: "height requires width for an exact-size capture".to_string(),
                typ: "missing_argument".to_string(),
                iv: crate::render_iv(&Value::Null),
                it: "int".to_string(),
            });
            None
        }
    };
    let out = opt_str(args, &mut errs, "out");
    let fmt = req_str(args, &mut errs, "fmt", "png");
    let quality_supplied = !matches!(args.get("quality"), None | Some(Value::Null));
    let quality = req_int(args, &mut errs, "quality", 80);
    let grid = req_bool(args, &mut errs, "grid");
    let allow_crop_fallback = req_bool(args, &mut errs, "allow_crop_fallback");
    let elements = req_bool(args, &mut errs, "elements");
    let purpose = opt_str(args, &mut errs, "purpose");
    if let Some(Some(p)) = purpose.as_ref() {
        if p != "view" && p != "proof" {
            errs.push(crate::VErr {
                loc: "purpose".to_string(),
                msg: "Input should be 'view' or 'proof'".to_string(),
                typ: "literal_error".to_string(),
                iv: crate::render_iv(&Value::String(p.clone())),
                it: "str".to_string(),
            });
        }
    }
    if !errs.is_empty() {
        return err_result_text(&verr_text("screenshot", &errs));
    }
    let frame = match frame_arg.flatten() {
        None => CaptureFrame::Window,
        Some(v) => match CaptureFrame::parse(&v) {
            Ok(f) => f,
            Err(e) => return err_result_text(&e),
        },
    };
    let purpose_v = purpose.unwrap().unwrap_or_default();
    let max_px_eff: Option<i64> =
        if purpose_v == "view" && max_px.as_ref().is_some_and(|m| m.is_none()) {
            Some(derived_view_max_px())
        } else {
            max_px.unwrap()
        };
    dispatch_screenshot_with_frame_overwrite(
        &ShotArgs {
            display: display.unwrap(),
            region: region.unwrap(),
            window: window.unwrap(),
            max_px: max_px_eff,
            exact,
            fmt: fmt.unwrap(),
            quality: if quality_supplied {
                Some(quality.unwrap())
            } else {
                None
            },
            grid: grid.unwrap(),
            allow_crop_fallback: allow_crop_fallback.unwrap(),
            elements: elements.unwrap(),
            out: out.unwrap(),
            target: target.unwrap(),
            privacy_masks,
            element: element.unwrap(),
            allow_blank: allow_blank.unwrap(),
        },
        frame,
        overwrite.unwrap_or(false),
    )
}

fn call_diff(args: &Map<String, Value>) -> String {
    let mut errs = Vec::new();
    check_no_extra(
        args,
        &mut errs,
        &["base", "next", "threshold", "max_px", "out", "bbox", "mask"],
    );
    let base = match args.get("base") {
        None => {
            errs.push(missing_arg("diff", args, "base"));
            None
        }
        Some(v) => Some(v.clone()),
    };
    let next = match args.get("next") {
        None => {
            errs.push(missing_arg("diff", args, "next"));
            None
        }
        Some(v) => Some(v.clone()),
    };
    let threshold: Option<i64> = match args.get("threshold") {
        None | Some(Value::Null) => None,
        Some(v) => match coerce_int(v) {
            Ok(i) => Some(i),
            Err((msg, typ)) => {
                errs.push(crate::VErr {
                    loc: "threshold".to_string(),
                    msg,
                    typ,
                    iv: crate::render_iv(v),
                    it: crate::input_type_of(v).to_string(),
                });
                None
            }
        },
    };
    let max_px: Option<Option<i64>> = match args.get("max_px") {
        None => None,
        Some(Value::Null) => Some(None),
        Some(v) => match coerce_int(v) {
            Ok(i) => Some(Some(i)),
            Err((msg, typ)) => {
                errs.push(crate::VErr {
                    loc: "max_px".to_string(),
                    msg,
                    typ,
                    iv: crate::render_iv(v),
                    it: crate::input_type_of(v).to_string(),
                });
                None
            }
        },
    };
    let out = opt_str(args, &mut errs, "out");
    let bbox: Option<bool> = match args.get("bbox") {
        None => Some(true),
        Some(Value::Bool(b)) => Some(*b),
        Some(v) => {
            errs.push(crate::VErr {
                loc: "bbox".to_string(),
                msg: "Input should be a valid boolean".to_string(),
                typ: "bool_type".to_string(),
                iv: crate::render_iv(v),
                it: crate::input_type_of(v).to_string(),
            });
            None
        }
    };
    if !errs.is_empty() {
        return err_result_text(&verr_text("diff", &errs));
    }
    crate::diff::dispatch_diff(&crate::diff::DiffArgs {
        base: base.unwrap(),
        next: next.unwrap(),
        threshold,
        max_px,
        out: out.unwrap(),
        bbox: bbox.unwrap(),
        mask: match args.get("mask") {
            None | Some(Value::Null) => None,
            Some(v) => Some(v.clone()),
        },
    })
}

fn empty_burst_refusal() -> String {
    let mut payload = Map::new();
    payload.insert("ok".to_string(), Value::from(false));
    payload.insert("code".to_string(), Value::from("invalid_args"));
    payload.insert("reason".to_string(), Value::from("bad_value"));
    payload.insert("arg".to_string(), Value::from("actions"));
    payload.insert(
        "error".to_string(),
        Value::from("desktop_do needs at least one action in actions (minItems:1); nothing ran"),
    );
    wrapped_text(&py_dumps(&Value::Object(payload)))
}

fn burst_retargeted(out: &str, dry_run: bool) -> bool {
    if dry_run {
        return false;
    }
    let Some(v) = serde_json::from_str::<Value>(out).ok() else {
        return false;
    };
    let Some(sc) = v.get("structuredContent") else {
        return false;
    };
    if sc
        .get("retargets")
        .and_then(Value::as_i64)
        .is_none_or(|n| n <= 0)
    {
        return false;
    }
    let Some(results) = sc.get("results").and_then(Value::as_array) else {
        return false;
    };
    let Some(last) = results
        .iter()
        .rposition(|r| r.get("type").and_then(Value::as_str) == Some("retarget"))
    else {
        return false;
    };
    let last_ok = results[last].get("ok").and_then(Value::as_bool) == Some(true);
    let last_sid = results[last]
        .get("snapshot_id")
        .and_then(Value::as_i64)
        .is_some_and(|n| n > 0);
    if !last_ok || !last_sid {
        return false;
    }
    !results[last + 1..]
        .iter()
        .any(|r| step_mutates(r.get("type").and_then(Value::as_str)))
}

fn step_mutates(typ: Option<&str>) -> bool {
    !matches!(
        typ,
        Some("retarget" | "wait" | "wait_for" | "clipboard_get" | "clipboard_get_image")
    )
}
fn call_do(args: &Map<String, Value>) -> String {
    let mut errs = Vec::new();
    check_no_extra(
        args,
        &mut errs,
        &[
            "actions",
            "background",
            "background_args",
            "focus_guard",
            "settle_ms",
            "dry_run",
            "desktop",
            "target",
            "allow_foreground",
            "allow_cursor",
            "allow_clipboard",
            "restore_clipboard",
            "cursor_restore",
            "auto_postcondition",
            "max_depth",
            "spawn_missing",
            "allow_keyboard_state",
            "x",
            "y",
            "width",
            "height",
            "verify",
            "until",
            "auto_fp",
            "interrupt_on",
            "pace",
            "allow_overlay",
            "presence",
        ],
    );
    let actions: Option<Vec<Value>> = match args.get("actions") {
        None => {
            errs.push(missing_arg("do", args, "actions"));
            None
        }
        Some(Value::Array(a)) => Some(a.clone()),
        Some(v) => {
            errs.push(crate::VErr {
                loc: "actions".to_string(),
                msg: "Input should be a valid list".to_string(),
                typ: "list_type".to_string(),
                iv: crate::render_iv(v),
                it: crate::input_type_of(v).to_string(),
            });
            None
        }
    };
    let background: Option<Option<String>> = match args.get("background") {
        None | Some(Value::Null) => Some(None),
        Some(Value::String(s)) => Some(Some(s.clone())),
        Some(v) => {
            errs.push(crate::VErr {
                loc: "background".to_string(),
                msg: "Input should be a valid string".to_string(),
                typ: "string_type".to_string(),
                iv: crate::render_iv(v),
                it: crate::input_type_of(v).to_string(),
            });
            None
        }
    };
    let focus_guard = do_bool(args, &mut errs, "focus_guard");
    let settle_ms = req_int(args, &mut errs, "settle_ms", 0);
    let dry_run = do_bool(args, &mut errs, "dry_run");
    let background_args: Option<Option<Vec<String>>> = match args.get("background_args") {
        None | Some(Value::Null) => Some(None),
        Some(Value::Array(a)) => {
            let mut out: Vec<String> = Vec::with_capacity(a.len());
            let mut bad: Option<&Value> = None;
            for v in a {
                match v.as_str() {
                    Some(s) => out.push(s.to_string()),
                    None => {
                        bad = Some(v);
                        break;
                    }
                }
            }
            match bad {
                Some(v) => {
                    errs.push(crate::VErr {
                        loc: "background_args".to_string(),
                        msg: "Input should be a valid string".to_string(),
                        typ: "string_type".to_string(),
                        iv: crate::render_iv(v),
                        it: crate::input_type_of(v).to_string(),
                    });
                    None
                }
                None => Some(Some(out)),
            }
        }
        Some(v) => {
            errs.push(crate::VErr {
                loc: "background_args".to_string(),
                msg: "Input should be a valid list".to_string(),
                typ: "list_type".to_string(),
                iv: crate::render_iv(v),
                it: crate::input_type_of(v).to_string(),
            });
            None
        }
    };
    let desktop: Option<Option<String>> = opt_str(args, &mut errs, "desktop");
    if let Some(Some(d)) = desktop.as_ref() {
        if !d.trim().eq_ignore_ascii_case("hidden") {
            errs.push(crate::VErr {
                loc: "desktop".to_string(),
                msg: "Input should be 'hidden'".to_string(),
                typ: "literal_error".to_string(),
                iv: crate::render_iv(&Value::String(d.clone())),
                it: "str".to_string(),
            });
        }
    }
    let target = opt_target(args, &mut errs);
    let allow_foreground = do_bool(args, &mut errs, "allow_foreground");
    let allow_cursor = do_bool(args, &mut errs, "allow_cursor");
    let allow_clipboard = do_bool(args, &mut errs, "allow_clipboard");
    let restore_clipboard = do_bool(args, &mut errs, "restore_clipboard");
    let cursor_restore = match args.get("cursor_restore") {
        None => Some(true),
        Some(_) => do_bool(args, &mut errs, "cursor_restore"),
    };
    let auto_postcondition = match args.get("auto_postcondition") {
        None => Some(true),
        Some(_) => do_bool(args, &mut errs, "auto_postcondition"),
    };
    let max_depth = req_int(args, &mut errs, "max_depth", 0);
    let spawn_missing = do_bool(args, &mut errs, "spawn_missing");
    let allow_keyboard_state = do_bool(args, &mut errs, "allow_keyboard_state");
    let verify = do_bool(args, &mut errs, "verify");
    let auto_fp = do_bool(args, &mut errs, "auto_fp");
    let interrupt_on = match crate::interrupt::parse_modes(args.get("interrupt_on")) {
        Ok(modes) => modes
            .iter()
            .map(|m| m.as_str().to_string())
            .collect::<Vec<String>>(),
        Err(e) => {
            let v = args.get("interrupt_on").unwrap_or(&Value::Null);
            errs.push(crate::VErr {
                loc: "interrupt_on".to_string(),
                msg: e,
                typ: "value_error".to_string(),
                iv: crate::render_iv(v),
                it: crate::input_type_of(v).to_string(),
            });
            Vec::new()
        }
    };
    let pace = match opt_str(args, &mut errs, "pace").flatten() {
        None => "balanced".to_string(),
        Some(s) => match crate::interrupt::Pace::parse(Some(&s)) {
            Ok(p) => p.as_str().to_string(),
            Err(e) => {
                errs.push(crate::VErr {
                    loc: "pace".to_string(),
                    msg: e,
                    typ: "value_error".to_string(),
                    iv: crate::render_iv(&Value::String(s)),
                    it: "str".to_string(),
                });
                "balanced".to_string()
            }
        },
    };
    let allow_overlay = do_bool(args, &mut errs, "allow_overlay").unwrap_or(false);
    let until: Option<Option<Value>> = match args.get("until") {
        None | Some(Value::Null) => Some(None),
        Some(v @ Value::Object(_)) => Some(Some(v.clone())),
        Some(v) => {
            errs.push(crate::VErr {
                loc: "until".to_string(),
                msg: "Input should be a valid dictionary".to_string(),
                typ: "dict_type".to_string(),
                iv: crate::render_iv(v),
                it: crate::input_type_of(v).to_string(),
            });
            None
        }
    };
    let spawn_x = req_int(args, &mut errs, "x", i64::MIN);
    let spawn_y = req_int(args, &mut errs, "y", i64::MIN);
    let spawn_width = req_int(args, &mut errs, "width", i64::MIN);
    let spawn_height = req_int(args, &mut errs, "height", i64::MIN);
    if spawn_missing == Some(false)
        && ["x", "y", "width", "height"]
            .iter()
            .any(|k| args.contains_key(*k))
    {
        errs.push(crate::VErr {
            loc: "x".to_string(),
            msg: "spawn placement (x/y/width/height) requires a launch (spawn_missing); plain bursts have no window to place".to_string(),
            typ: "value_error".to_string(),
            iv: "present".to_string(),
            it: "int".to_string(),
        });
    }
    if !errs.is_empty() {
        return err_result_text(&verr_text("do", &errs));
    }
    if actions.as_ref().is_some_and(|v| v.is_empty()) {
        return empty_burst_refusal();
    }
    let out = do_burst(&crate::burst::DoArgs {
        actions: &actions.unwrap(),
        background: background.unwrap(),
        background_args: background_args.unwrap(),
        focus_guard: focus_guard.unwrap(),
        settle_ms: settle_ms.unwrap(),
        dry_run: dry_run.unwrap(),
        desktop: desktop.unwrap(),
        target: target.unwrap(),
        allow_foreground: allow_foreground.unwrap(),
        allow_cursor: allow_cursor.unwrap(),
        allow_clipboard: allow_clipboard.unwrap(),
        restore_clipboard: restore_clipboard.unwrap(),
        cursor_restore: cursor_restore.unwrap(),
        auto_postcondition: auto_postcondition.unwrap(),
        max_depth: max_depth.unwrap(),
        allow_keyboard_state: allow_keyboard_state.unwrap_or(false),
        spawn_missing: spawn_missing.unwrap_or(false),
        spawn_x: spawn_x.filter(|v| *v != i64::MIN),
        spawn_y: spawn_y.filter(|v| *v != i64::MIN),
        spawn_width: spawn_width.filter(|v| *v != i64::MIN),
        spawn_height: spawn_height.filter(|v| *v != i64::MIN),
        verify: verify.unwrap_or(false),
        auto_fp: auto_fp.unwrap_or(false),
        interrupt_on,
        pace,
        allow_overlay,
        until: until.unwrap(),
    });
    if !dry_run.unwrap_or(false) && !burst_retargeted(&out, dry_run.unwrap_or(false)) {
        crate::shot::retire_snapshots();
    }
    out
}

fn opt_target(args: &Map<String, Value>, errs: &mut Vec<crate::VErr>) -> Option<Option<Value>> {
    match args.get("target") {
        None | Some(Value::Null) => Some(None),
        Some(v @ Value::Object(_)) | Some(v @ Value::String(_)) => Some(Some(v.clone())),
        Some(v) => {
            errs.push(crate::VErr {
                loc: "target".to_string(),
                msg: "Input should be a valid dictionary or string".to_string(),
                typ: "model_type".to_string(),
                iv: crate::render_iv(v),
                it: crate::input_type_of(v).to_string(),
            });
            None
        }
    }
}

fn do_bool(args: &Map<String, Value>, errs: &mut Vec<crate::VErr>, name: &str) -> Option<bool> {
    let parsing = |v: &Value| crate::VErr {
        loc: name.to_string(),
        msg: "Input should be a valid boolean, unable to interpret input".to_string(),
        typ: "bool_parsing".to_string(),
        iv: crate::render_iv(v),
        it: crate::input_type_of(v).to_string(),
    };
    let btype = |v: &Value| crate::VErr {
        loc: name.to_string(),
        msg: "Input should be a valid boolean".to_string(),
        typ: "bool_type".to_string(),
        iv: crate::render_iv(v),
        it: crate::input_type_of(v).to_string(),
    };
    match args.get(name) {
        None => Some(false),
        Some(Value::Null) => {
            errs.push(btype(&Value::Null));
            None
        }
        Some(Value::Bool(b)) => Some(*b),
        Some(v @ Value::Number(n)) => {
            if let Some(i) = n.as_i64() {
                if i == 0 {
                    Some(false)
                } else if i == 1 {
                    Some(true)
                } else {
                    errs.push(parsing(v));
                    None
                }
            } else if let Some(u) = n.as_u64() {
                if u <= 1 {
                    Some(u == 1)
                } else {
                    errs.push(parsing(v));
                    None
                }
            } else if let Some(f) = n.as_f64() {
                if f == 0.0 {
                    Some(false)
                } else if f == 1.0 {
                    Some(true)
                } else if f.is_finite() && f.fract() == 0.0 {
                    errs.push(parsing(v));
                    None
                } else {
                    errs.push(btype(v));
                    None
                }
            } else {
                errs.push(btype(v));
                None
            }
        }
        Some(v @ Value::String(s)) => match s.trim().to_lowercase().as_str() {
            "true" | "1" | "yes" | "y" | "on" | "t" => Some(true),
            "false" | "0" | "no" | "n" | "off" | "f" => Some(false),
            _ => {
                errs.push(parsing(v));
                None
            }
        },
        Some(v) => {
            errs.push(btype(v));
            None
        }
    }
}

fn call_noargs(tool: &str, args: &Map<String, Value>) -> Option<String> {
    let mut errs = Vec::new();
    check_no_extra(args, &mut errs, &[]);
    if !errs.is_empty() {
        return Some(err_result_text(&verr_text(tool, &errs)));
    }
    None
}

fn call_list_windows(args: &Map<String, Value>) -> String {
    let mut errs = Vec::new();
    check_no_extra(
        args,
        &mut errs,
        &[
            "include_app_ids",
            "exe",
            "titleContains",
            "title_contains",
            "class_contains",
            "classContains",
            "since_hash",
        ],
    );
    let include_app_ids = req_bool(args, &mut errs, "include_app_ids");
    let exe = opt_str(args, &mut errs, "exe");
    let title_contains = opt_str(args, &mut errs, "titleContains");
    let title_contains_alt = opt_str(args, &mut errs, "title_contains");
    let class_contains = opt_str(args, &mut errs, "class_contains");
    let class_contains_alt = opt_str(args, &mut errs, "classContains");
    let since_hash = opt_str(args, &mut errs, "since_hash");
    if !errs.is_empty() {
        return err_result_text(&verr_text("list_windows", &errs));
    }
    let pick = |o: &Option<Option<String>>| {
        o.as_ref()
            .and_then(|x| x.as_deref())
            .filter(|s| !s.trim().is_empty())
            .map(str::to_string)
    };
    let title_v = pick(&title_contains).or_else(|| pick(&title_contains_alt));
    let class_v = pick(&class_contains).or_else(|| pick(&class_contains_alt));
    crate::winop::do_list_windows_filtered(
        include_app_ids.unwrap(),
        pick(&exe).as_deref(),
        title_v.as_deref(),
        class_v.as_deref(),
        pick(&since_hash).as_deref(),
    )
}

fn call_focus(args: &Map<String, Value>) -> String {
    let mut errs = Vec::new();
    check_no_extra(
        args,
        &mut errs,
        &[
            "action",
            "target",
            "title",
            "hwnd",
            "ocr",
            "interval_ms",
            "text",
            "memory_reset",
        ],
    );
    let action = opt_str(args, &mut errs, "action")
        .flatten()
        .unwrap_or_default();
    let target = opt_target(args, &mut errs).flatten();
    let title = opt_str(args, &mut errs, "title").flatten();
    let hwnd = opt_int(args, &mut errs, "hwnd").flatten();
    let ocr = match args.get("ocr") {
        None => true,
        Some(_) => req_bool(args, &mut errs, "ocr").unwrap_or(true),
    };
    let interval_ms = opt_int(args, &mut errs, "interval_ms").flatten();
    let text = opt_str(args, &mut errs, "text").flatten();
    let _ = req_bool(args, &mut errs, "memory_reset");
    if !errs.is_empty() {
        return err_result_text(&verr_text("focus", &errs));
    }
    let typed_focus_err = |code: &str, error: String, next: &str| {
        wrapped_text(&py_dumps(&serde_json::json!({
            "ok": false,
            "code": code,
            "error": error,
            "next_action": next,
        })))
    };
    match action.as_str() {
        "unpin" => wrapped_text(&py_dumps(&crate::focus::unpin())),
        "status" => wrapped_text(&py_dumps(&crate::focus::status_value())),
        "watch" => match crate::watch::start(ocr, interval_ms.map(|n| n.max(0) as u64)) {
            Ok(v) => wrapped_text(&py_dumps(&v)),
            Err(e) => typed_focus_err(
                "watch_unavailable",
                e,
                "desktop_session action:\"unwatch\" then retry",
            ),
        },
        "unwatch" => wrapped_text(&py_dumps(&crate::watch::stop())),
        "instructions" => {
            let mut v = crate::prefs::set_instructions(text.as_deref());
            if let Some(m) = v.as_object_mut() {
                m.insert("ok".to_string(), Value::from(true));
                m.insert("action".to_string(), Value::from("instructions"));
                if let Some(t) = text.as_deref() {
                    m.insert("instructions".to_string(), Value::from(t.trim()));
                }
            }
            wrapped_text(&py_dumps(&v))
        }
        "memory_reset" => {
            let mut v = crate::prefs::reset_memory();
            if let Some(m) = v.as_object_mut() {
                m.insert("ok".to_string(), Value::from(true));
                m.insert("action".to_string(), Value::from("memory_reset"));
            }
            wrapped_text(&py_dumps(&v))
        }
        "pin" => {
            let spec = match target {
                Some(v) => v,
                None => match hwnd {
                    Some(h) => serde_json::json!({"hwnd": h}),
                    None => match title {
                        Some(t) if !t.trim().is_empty() => {
                            serde_json::json!({"titleContains": t})
                        }
                        _ => {
                            return typed_focus_err(
                                "bad_target",
                                "focus pin needs target, title, or hwnd".to_string(),
                                "desktop_session action:\"pin\" with a fresh target",
                            )
                        }
                    },
                },
            };
            match crate::focus::pin(&spec) {
                Ok(v) => wrapped_text(&py_dumps(&v)),
                Err(e) => typed_focus_err(
                    "bad_target",
                    e,
                    "desktop_session action:\"pin\" with a fresh target",
                ),
            }
        }
        other => err_result_text(&format!(
            "unknown focus action '{other}' (want pin|unpin|status|watch|unwatch|instructions|memory_reset)"
        )),
    }
}

fn call_overlay(args: &Map<String, Value>) -> String {
    let mut errs = Vec::new();
    check_no_extra(args, &mut errs, &["action"]);
    let action = opt_str(args, &mut errs, "action")
        .flatten()
        .unwrap_or_default();
    if !errs.is_empty() {
        return err_result_text(&verr_text("overlay", &errs));
    }
    match action.as_str() {
        "clear_overlay" => {
            let cleared = crate::overlay::clear();
            wrapped_text(&py_dumps(&serde_json::json!({
                "ok": true,
                "action": "clear_overlay",
                "cleared": cleared,
            })))
        }
        other => err_result_text(&format!(
            "unknown overlay action '{other}' (want clear_overlay)"
        )),
    }
}

fn tools_call(params: &Value) -> String {
    // Per-call presence mode is thread-local; the guard clears it and any
    // gate receipt even if dispatch panics.
    let _presence_guard = crate::presence::CallModeGuard::new(None);
    let name = params.get("name").and_then(|n| n.as_str()).unwrap_or("");
    let mut args: Map<String, Value> = match params.get("arguments") {
        Some(Value::Object(m)) => m.clone(),
        _ => Map::new(),
    };
    if let Some(v) = args.remove("presence") {
        match v {
            Value::Null => {}
            Value::String(s) if crate::presence::parse_mode(&s).is_some() => {
                crate::presence::set_call_mode(Some(&s));
            }
            other => {
                let errs = [VErr {
                    loc: "presence".to_string(),
                    msg: "Input should be 'auto', 'strict' or 'afk'".to_string(),
                    typ: "literal_error".to_string(),
                    iv: crate::render_iv(&other),
                    it: crate::input_type_of(&other).to_string(),
                }];
                return err_result_text(&verr_text(name, &errs));
            }
        }
    }
    // Central pin injection for target-accepting engine tools. list_windows,
    // cursor, focus (pin management) and screen (entire-screen eyes) stay global.
    if matches!(
        name,
        "screenshot" | "diff" | "record" | "window" | "do" | "elements" | "assert_layout" | "text"
    ) {
        if let Err(typed) = crate::focus::apply(&mut args) {
            return wrapped_text(&typed);
        }
    }
    // Owner-present gate: neutralises stealing opt-ins only; background
    // delivery and read-only calls stay byte-identical.
    if matches!(name, "do" | "window" | "focus" | "overlay" | "screenshot") {
        crate::presence::gate_args(&mut args);
    }
    let reply = match name {
        "focus" => call_focus(&args),
        "overlay" => call_overlay(&args),
        "screen" => match warm_screen_frame(&args) {
            Some(frame) => frame,
            None => crate::screen_eyes::dispatch(&args),
        },
        "screenshot" => call_screenshot(&args),
        "diff" => call_diff(&args),
        "list_windows" => call_list_windows(&args),
        "window" => call_window(&args),
        "do" => call_do(&args),
        "cursor" => match call_noargs("cursor", &args) {
            Some(e) => e,
            None => do_cursor(),
        },
        "elements" => call_elements(&args),
        "assert_layout" => call_assert_layout(&args),
        "text" => call_text(&args),
        "record" => crate::record::dispatch_record(&args),
        _ => err_result_text(&format!("Unknown tool: '{name}'")),
    };
    with_session_meta(reply)
}

/// Serve a full virtual-desktop `screen` request from the warm watch ring
/// with zero fresh capture latency, annotated with `frame_age_ms` and
/// `generation`. Falls back to a fresh capture for scoped or region reads,
/// or when the warm frame cannot satisfy the requested OCR.
fn warm_screen_frame(args: &Map<String, Value>) -> Option<String> {
    let status = crate::watch::status_value();
    if status.get("active").and_then(Value::as_bool) != Some(true) {
        return None;
    }
    let display = args
        .get("display")
        .map(|v| coerce_int(v).ok())
        .unwrap_or(Some(-1))
        .unwrap_or(-1);
    if display != -1 || args.get("region").is_some_and(|v| !v.is_null()) {
        return None;
    }
    let watch_ocr = status.get("ocr").and_then(Value::as_bool).unwrap_or(false);
    if !watch_ocr
        && args.contains_key("ocr")
        && req_bool(args, &mut Vec::new(), "ocr").unwrap_or(true)
    {
        return None;
    }
    let frame = crate::watch::latest_frame()?;
    Some(crate::wrapped_text(&crate::py_dumps(&frame)))
}

/// Attribute desktop responses to the active focus pin, watch session and
/// owner presence without changing a single byte when none is active.
fn with_session_meta(reply: String) -> String {
    let mut meta = Map::new();
    if let Some(pin) = crate::focus::attribution_value() {
        meta.insert("focusPin".to_string(), pin);
    }
    let watch = crate::watch::status_value();
    if watch.get("active").and_then(Value::as_bool) == Some(true) {
        meta.insert("watch".to_string(), watch);
    }
    if crate::presence::effective_mode() != "auto" || crate::presence::owner_present() {
        meta.insert("presence".to_string(), crate::presence::status_value());
    }
    if let Some(gate) = crate::presence::take_call_receipt() {
        meta.insert("presenceGate".to_string(), gate);
    }
    if meta.is_empty() {
        return reply;
    }
    let Ok(mut outer) = serde_json::from_str::<Value>(&reply) else {
        return reply;
    };
    let mut changed = false;
    if let Some(sc) = outer
        .get_mut("structuredContent")
        .and_then(Value::as_object_mut)
    {
        for (k, v) in &meta {
            sc.insert(k.clone(), v.clone());
        }
        changed = true;
    }
    if let Some(blocks) = outer.get_mut("content").and_then(Value::as_array_mut) {
        for block in blocks.iter_mut() {
            if let Some(s) = block
                .get_mut("text")
                .and_then(|v| v.as_str().map(str::to_string))
            {
                if let Ok(Value::Object(mut payload)) = serde_json::from_str::<Value>(&s) {
                    for (k, v) in &meta {
                        payload.insert(k.clone(), v.clone());
                    }
                    if let Ok(replaced) = serde_json::to_string(&Value::Object(payload)) {
                        *block.get_mut("text").expect("text block") = Value::from(replaced);
                        changed = true;
                    }
                }
            }
        }
    }
    if changed {
        serde_json::to_string(&outer).unwrap_or(reply)
    } else {
        reply
    }
}

struct ToolJob {
    id: Value,
    id_key: String,
    params: Value,
    modern: bool,
}

struct AdmissionGuard {
    in_flight: Arc<AtomicUsize>,
}

impl AdmissionGuard {
    fn new(in_flight: &Arc<AtomicUsize>) -> Self {
        Self {
            in_flight: in_flight.clone(),
        }
    }
}

impl Drop for AdmissionGuard {
    fn drop(&mut self) {
        crate::cancel::clear_current();
        self.in_flight.fetch_sub(1, Ordering::SeqCst);
    }
}

enum Action {
    Result(String),
    InvalidParams,
}

enum JobOutcome {
    Emit(String),
    Drop,
}

fn production_execute(job: &ToolJob) -> Action {
    match job.params.get("arguments") {
        None | Some(Value::Null) | Some(Value::Object(_)) => {
            let r = tools_call(&job.params);
            Action::Result(if job.modern { with_result_type(&r) } else { r })
        }
        Some(_) => Action::InvalidParams,
    }
}

fn run_tool_job<W, F>(
    job: ToolJob,
    sink: &Mutex<W>,
    in_flight: Arc<AtomicUsize>,
    client_dead: &AtomicBool,
    execute: F,
) where
    W: Write,
    F: FnOnce(&ToolJob) -> Action,
{
    let id = job.id.clone();
    let id_key = job.id_key.clone();
    let token = crate::cancel::get(&id_key);
    let _admission = AdmissionGuard::new(&in_flight);
    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        run_tool_job_inner(&job, token.clone(), execute)
    }));
    match outcome {
        Ok(JobOutcome::Emit(line)) => {
            let mut g = sink.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
            let cancelled = token.as_ref().is_some_and(|t| t.load(Ordering::SeqCst));
            if !cancelled && writeln!(g, "{line}").and_then(|_| g.flush()).is_err() {
                client_dead.store(true, Ordering::SeqCst);
            }
            crate::cancel::remove(&id_key);
        }
        Ok(JobOutcome::Drop) => {
            crate::cancel::remove(&id_key);
        }
        Err(_) => {
            let mut g = sink.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
            let cancelled = token.as_ref().is_some_and(|t| t.load(Ordering::SeqCst));
            if !cancelled && token.is_some() {
                let line = error_line(&id, -32603, "Internal error");
                if writeln!(g, "{line}").and_then(|_| g.flush()).is_err() {
                    client_dead.store(true, Ordering::SeqCst);
                }
            }
            if token.is_some() {
                crate::cancel::remove(&id_key);
            }
        }
    }
}

fn run_tool_job_inner<F>(job: &ToolJob, token: Option<Arc<AtomicBool>>, execute: F) -> JobOutcome
where
    F: FnOnce(&ToolJob) -> Action,
{
    let Some(token) = token else {
        return JobOutcome::Drop;
    };
    crate::cancel::set_current(token.clone());
    if token.load(Ordering::SeqCst) {
        return JobOutcome::Drop;
    }
    let name = job
        .params
        .get("name")
        .and_then(|n| n.as_str())
        .unwrap_or("");
    let _input = if matches!(name, "do" | "window") {
        match lock_input_cancellable() {
            Some(g) => Some(g),
            None => {
                return JobOutcome::Drop;
            }
        }
    } else {
        None
    };
    if token.load(Ordering::SeqCst) {
        return JobOutcome::Drop;
    }
    let action = execute(job);
    if token.load(Ordering::SeqCst) {
        return JobOutcome::Drop;
    }
    let line = match action {
        Action::Result(r) => result_line(&job.id, &r),
        Action::InvalidParams => error_line(
            &job.id,
            -32602,
            "Invalid params: arguments must be an object",
        ),
    };
    JobOutcome::Emit(line)
}

fn handle_fast<W: Write>(
    v: &Value,
    sink: &Mutex<W>,
    tx: &mpsc::Sender<ToolJob>,
    in_flight: &AtomicUsize,
) -> bool {
    let id = v.get("id").cloned();
    let method_ok = v.get("method").and_then(|m| m.as_str()).is_some();
    let jsonrpc_ok = v.get("jsonrpc").and_then(|j| j.as_str()) == Some("2.0");
    if !method_ok || !jsonrpc_ok {
        return match id {
            None => false,
            Some(id) => write_error(sink, &id, -32600, "Invalid Request").is_err(),
        };
    }
    let m = v.get("method").and_then(|m| m.as_str()).unwrap();
    let Some(id) = id else {
        if m == "notifications/cancelled" {
            if let Some(rid) = v.get("params").and_then(|p| p.get("requestId")) {
                let key = serde_json::to_string(rid).unwrap();
                let _g = sink.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
                crate::cancel::cancel(&key);
            }
        }
        return false;
    };
    if let Some(req) = meta_version(v) {
        let known = req.as_str().is_some_and(|s| ALL_VERSIONS.contains(&s));
        if !known {
            let data = serde_json::json!({
                "supported": ALL_VERSIONS,
                "requested": req,
            });
            return write_error_with_data(sink, &id, -32022, "Unsupported protocol version", &data)
                .is_err();
        }
    }
    let modern = meta_version(v).and_then(|r| r.as_str().map(|s| s.to_string()))
        == Some(MODERN_VERSION.to_string());
    match m {
        "initialize" => {
            let p = v.get("params").cloned().unwrap_or(Value::Null);
            write_result(sink, &id, &init_result(&p)).is_err()
        }
        "server/discover" => write_result(sink, &id, &discover_result()).is_err(),
        "tools/list" => {
            let r = tools_list_result();
            if modern {
                write_result(sink, &id, &with_result_type(&r)).is_err()
            } else {
                write_result(sink, &id, &r).is_err()
            }
        }
        "tools/call" => {
            if in_flight.load(Ordering::SeqCst) >= *MAX_IN_FLIGHT {
                return write_error(sink, &id, -32603, "Server busy").is_err();
            }
            let id_key = serde_json::to_string(&id).unwrap();
            crate::cancel::register(&id_key);
            in_flight.fetch_add(1, Ordering::SeqCst);
            let job = ToolJob {
                id,
                id_key: id_key.clone(),
                params: v.get("params").cloned().unwrap_or(Value::Null),
                modern,
            };
            if tx.send(job).is_err() {
                crate::cancel::remove(&id_key);
                in_flight.fetch_sub(1, Ordering::SeqCst);
            }
            false
        }
        "ping" => write_result(sink, &id, "{}").is_err(),
        _ if m.starts_with("notifications/") => false,
        _ => write_error(sink, &id, -32601, &format!("Method not found: {m}")).is_err(),
    }
}

pub fn run() {
    let stdin = std::io::stdin();
    let sink = Arc::new(Mutex::new(std::io::stdout()));
    let code = pump(std::io::BufReader::new(stdin), sink);
    if code != 0 {
        std::process::exit(code);
    }
}

fn pump<R: BufRead + Send + 'static, W: Write + Send + 'static>(
    reader: R,
    sink: Arc<Mutex<W>>,
) -> i32 {
    let (tx, rx) = mpsc::channel::<ToolJob>();
    let rx = Arc::new(Mutex::new(rx));
    let in_flight = Arc::new(AtomicUsize::new(0));
    let client_dead = Arc::new(AtomicBool::new(false));
    for _ in 0..*WORKER_COUNT {
        let rx = rx.clone();
        let sink = sink.clone();
        let in_flight = in_flight.clone();
        let client_dead = client_dead.clone();
        std::thread::spawn(move || loop {
            let job = {
                rx.lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .recv()
            };
            match job {
                Ok(j) => {
                    let job_t0 = Instant::now();
                    run_tool_job(
                        j,
                        &sink,
                        in_flight.clone(),
                        &client_dead,
                        production_execute,
                    );
                    note_op_ms(job_t0.elapsed().as_millis() as u64);
                }
                Err(_) => break,
            }
        });
    }
    let (line_tx, line_rx) = mpsc::channel::<std::io::Result<String>>();
    std::thread::spawn(move || {
        let reader = reader;
        for line in reader.lines() {
            if line_tx.send(line).is_err() {
                break;
            }
        }
    });
    let sink_ref: &Mutex<W> = &sink;
    loop {
        if client_dead.load(Ordering::SeqCst) {
            return 0;
        }
        let line = match line_rx.recv_timeout(Duration::from_millis(serve_poll_ms())) {
            Ok(line) => line,
            Err(mpsc::RecvTimeoutError::Timeout) => continue,
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        };
        let line = match line {
            Ok(l) => l,
            Err(_) => break,
        };
        let t = line.trim();
        if t.is_empty() {
            continue;
        }
        let v: Value = match serde_json::from_str(t) {
            Ok(v) => v,
            Err(_) => {
                if write_error(sink_ref, &Value::Null, -32700, "Parse error").is_err() {
                    return 1;
                }
                continue;
            }
        };
        if v.is_array() {
            if write_error(sink_ref, &Value::Null, -32600, "Invalid Request").is_err() {
                return 1;
            }
            continue;
        }
        if !v.is_object() {
            if write_error(sink_ref, &Value::Null, -32600, "Invalid Request").is_err() {
                return 1;
            }
            continue;
        }
        if handle_fast(&v, sink_ref, &tx, &in_flight) {
            return 1;
        }
    }
    drop(tx);
    let shutdown_budget = {
        let ema = OP_EMA_MS.load(Ordering::Relaxed);
        if ema == 0 {
            Duration::from_secs(2)
        } else {
            Duration::from_millis((ema * 8).clamp(2000, 30_000))
        }
    };
    let deadline = Instant::now() + shutdown_budget;
    while in_flight.load(Ordering::SeqCst) > 0 && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(serve_poll_ms()));
    }
    0
}

pub fn monitor_count() -> i64 {
    display_monitors().len() as i64
}

fn patch_tool_schemas(v: &mut Value) {
    let Some(tools) = v.get_mut("tools").and_then(Value::as_array_mut) else {
        return;
    };
    for tool in tools.iter_mut() {
        let name = tool
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let props_to_add: Vec<(&str, Value)> = match name.as_str() {
            "list_windows" => vec![
                (
                    "exe",
                    serde_json::json!({"type": ["string", "null"], "default": null}),
                ),
                (
                    "titleContains",
                    serde_json::json!({"type": ["string", "null"], "default": null}),
                ),
                (
                    "class_contains",
                    serde_json::json!({"type": ["string", "null"], "default": null}),
                ),
                (
                    "since_hash",
                    serde_json::json!({"type": ["string", "null"], "default": null}),
                ),
            ],
            "elements" => vec![
                (
                    "since_hash",
                    serde_json::json!({"type": ["string", "null"], "default": null}),
                ),
                (
                    "since_generation",
                    serde_json::json!({"type": ["integer", "null"], "default": null}),
                ),
                (
                    "delta",
                    serde_json::json!({"type": "boolean", "default": false}),
                ),
                (
                    "fields",
                    serde_json::json!({"type": "array", "items": {"type": "string"}}),
                ),
                (
                    "projection",
                    serde_json::json!({"type": "array", "items": {"type": "string"}}),
                ),
                (
                    "terse",
                    serde_json::json!({"type": "boolean", "default": false}),
                ),
                (
                    "timeout_ms",
                    serde_json::json!({"type": ["integer", "null"], "default": null, "minimum": 50, "maximum": 120000}),
                ),
            ],
            "screenshot" => vec![(
                "purpose",
                serde_json::json!({"type": ["string", "null"], "default": null}),
            )],
            "do" => vec![
                (
                    "auto_postcondition",
                    serde_json::json!({"type": "boolean", "default": true}),
                ),
                (
                    "max_depth",
                    serde_json::json!({"type": "integer", "default": 0}),
                ),
            ],
            _ => continue,
        };
        let note = match name.as_str() {
            "list_windows" => " Filters exe/titleContains/class_contains narrow the list; every reply carries windows_hash; since_hash equal to the current hash returns {unchanged:true, windows:[]} tiny.",
            "elements" => " since_hash/since_generation with delta returns a tiny {unchanged:true, tree_hash, generation} reply when the walked tree hash is unchanged; fields/projection project entry keys; terse:true drops the noSteal audit block; timeout_ms (50..120000) overrides the derived UIA deadline for this walk.",
            "screenshot" => " When out is set the reply carries path+sha256 only and no base64 image block; purpose view defaults max_px to 1024 when omitted, purpose proof keeps native pixels.",
            "do" => " auto_postcondition (default true) appends a bounded stable wait after a posted click whose effect is unverified; a settle timeout reports ok:false code effect_unverified with next_action; pass auto_postcondition:false to skip. max_depth sets element resolution depth (0=auto 8, auto-deepens on not-found up to MAX_DEPTH (32)).",
            _ => "",
        };
        if let Some(obj) = tool.as_object_mut() {
            if let Some(schema) = obj.get_mut("inputSchema").and_then(Value::as_object_mut) {
                let props = schema
                    .entry("properties")
                    .or_insert_with(|| serde_json::json!({}));
                if let Value::Object(pmap) = props {
                    for (k, val) in props_to_add {
                        pmap.entry(k.to_string()).or_insert(val);
                    }
                }
            }
            if let Some(Value::String(d)) = obj.get_mut("description") {
                d.push_str(note);
            }
        }
    }
}

pub fn hand_tools_list() -> Value {
    let mut v: Value = serde_json::from_str(&tools_list_result())
        .unwrap_or_else(|_| serde_json::json!({"tools": []}));
    patch_tool_schemas(&mut v);
    v
}

pub fn hand_call(id: Value, id_key: &str, params: Value) -> Option<Value> {
    crate::cancel::ensure(id_key);
    let sink: Mutex<Vec<u8>> = Mutex::new(Vec::new());
    let in_flight = Arc::new(AtomicUsize::new(0));
    let client_dead = AtomicBool::new(false);
    let job = ToolJob {
        id,
        id_key: id_key.to_string(),
        params,
        modern: false,
    };
    run_tool_job(job, &sink, in_flight, &client_dead, production_execute);
    let bytes = sink
        .into_inner()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    if bytes.is_empty() {
        return None;
    }
    serde_json::from_slice::<Value>(&bytes).ok()
}
#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn run_pump(input: &[u8]) -> (i32, String) {
        let sink: Arc<Mutex<Vec<u8>>> = Arc::new(Mutex::new(Vec::new()));
        let code = pump(std::io::Cursor::new(input.to_vec()), sink.clone());
        let s = String::from_utf8(sink.lock().unwrap().clone()).expect("utf8");
        (code, s)
    }

    #[test]
    fn text_tool_is_published_with_a_target_schema() {
        let t: Value = serde_json::from_str(TOOL_TEXT).expect("TOOL_TEXT must be JSON");
        assert_eq!(t["name"].as_str(), Some("text"));
        let list = hand_tools_list();
        assert!(
            list["tools"]
                .as_array()
                .is_some_and(|a| a.iter().any(|x| x["name"] == "text")),
            "text must be published in tools/list"
        );
        let props = t["inputSchema"]["properties"]
            .as_object()
            .expect("properties");
        for key in ["title", "hwnd", "max_depth", "target"] {
            assert!(props.contains_key(key), "text schema needs {key}");
        }
    }

    #[test]
    fn assert_layout_tool_is_published_with_a_targets_schema() {
        let t: Value =
            serde_json::from_str(crate::schemas::TOOL_ASSERT_LAYOUT).expect("schema JSON");
        assert_eq!(t["name"].as_str(), Some("assert_layout"));
        let list = hand_tools_list();
        assert!(
            list["tools"]
                .as_array()
                .is_some_and(|a| a.iter().any(|x| x["name"] == "assert_layout")),
            "assert_layout must be published in tools/list"
        );
        let props = t["inputSchema"]["properties"]
            .as_object()
            .expect("properties");
        for key in ["title", "hwnd", "target", "max_depth", "targets", "checks"] {
            assert!(props.contains_key(key), "assert_layout schema needs {key}");
        }
    }

    #[test]
    fn assert_layout_rejects_unknown_arg_and_missing_targets() {
        let bogus = call_assert_layout(&elements_args(&[
            ("title", Value::from("x")),
            ("targets", serde_json::json!(["name:OK"])),
            ("bogus", Value::from(1)),
        ]));
        assert!(
            bogus.contains("validation error for call[assert_layout]"),
            "unknown arg must be a validation error, got: {bogus}"
        );
        let missing = call_assert_layout(&elements_args(&[("title", Value::from("x"))]));
        let v: Value = serde_json::from_str(&missing).expect("envelope");
        assert_eq!(
            v["isError"],
            Value::from(true),
            "missing targets: {missing}"
        );
        let sc = v.get("structuredContent").expect("typed payload");
        assert_eq!(sc["code"], Value::from("invalid_args"), "{sc}");
        assert_eq!(sc["arg"], Value::from("targets"), "{sc}");
    }

    fn assert_layout_payload(args: &Map<String, Value>) -> (Value, Value) {
        let out = call_assert_layout(args);
        let outer: Value = serde_json::from_str(&out).expect("assert_layout result is JSON");
        let sc = outer
            .get("structuredContent")
            .expect("structuredContent is the verdict object")
            .clone();
        (outer, sc)
    }

    #[test]
    fn assert_layout_live_ok_button_passes_and_stale_fp_refuses() {
        let _g = crate::fixture::desktop();
        let fg_before = crate::fixture::foreground_now();
        let f = crate::fixture::Fixture::private();
        let hwnd = f.hwnd() as i64;
        let els_payload = elements_payload(&elements_args(&[("hwnd", Value::from(hwnd))]));
        let els = els_payload["elements"].as_array().expect("elements");
        let ok_entry = els
            .iter()
            .find(|e| e.get("name").and_then(Value::as_str) == Some("OK"))
            .expect("fixture must expose the OK button")
            .clone();
        let fp = ok_entry["fp"].as_str().expect("fp").to_string();
        let rect = ok_entry["rect"].as_array().expect("rect").clone();
        let (w, h) = (rect[2].as_i64().unwrap(), rect[3].as_i64().unwrap());

        let args = elements_args(&[
            ("hwnd", Value::from(hwnd)),
            (
                "targets",
                serde_json::json!([{"selector": "name:OK", "expect_fp": fp}]),
            ),
            (
                "checks",
                serde_json::json!({
                    "exists": true, "enabled": true, "inWindow": true,
                    "offscreen": false, "box": {"w": w, "h": h, "tolerance": 2}
                }),
            ),
        ]);
        let (outer, sc) = assert_layout_payload(&args);
        assert_eq!(outer["isError"], Value::from(false), "verdict reply: {sc}");
        assert_eq!(sc["ok"], Value::from(true), "{sc}");
        assert_eq!(sc["pass"], Value::from(true), "OK button must pass: {sc}");
        assert_eq!(sc["foregroundUnchanged"], Value::from(true), "{sc}");

        let wrong = elements_args(&[
            ("hwnd", Value::from(hwnd)),
            ("targets", serde_json::json!(["name:OK"])),
            (
                "checks",
                serde_json::json!({"box": {"w": w + 5000, "tolerance": 0}}),
            ),
        ]);
        let (outer, sc) = assert_layout_payload(&wrong);
        assert_eq!(
            outer["isError"],
            Value::from(false),
            "a false verdict still ran: {sc}"
        );
        assert_eq!(
            sc["pass"],
            Value::from(false),
            "wrong box must fail the verdict: {sc}"
        );

        let stale = elements_args(&[
            ("hwnd", Value::from(hwnd)),
            (
                "targets",
                serde_json::json!([{"selector": "name:OK", "expect_fp": "0000000000000000"}]),
            ),
            ("checks", serde_json::json!({"exists": true})),
        ]);
        let (outer, sc) = assert_layout_payload(&stale);
        assert_eq!(
            outer["isError"],
            Value::from(true),
            "stale fp is a tool error: {sc}"
        );
        assert_eq!(sc["code"], Value::from("stale_ref"), "{sc}");
        assert_eq!(sc["actual_fp"], Value::from(fp.as_str()), "{sc}");

        crate::fixture::check_foreground_left_clean(hwnd, fg_before, "assert_layout");
    }
    #[test]
    fn burst_retargeted_reads_payload_retargets_only() {
        let env = |sc: Value| {
            serde_json::json!({"content": [], "isError": false, "structuredContent": sc})
                .to_string()
        };
        let step = |t: &str| serde_json::json!({"type": t, "ok": true});
        let retarget_ok = serde_json::json!({"type": "retarget", "ok": true, "snapshot_id": 7});
        let retarget_failed = serde_json::json!({"type": "retarget", "ok": false});
        assert!(burst_retargeted(
            &env(
                serde_json::json!({"retargets": 1, "results": [step("click"), retarget_ok.clone()]})
            ),
            false
        ));
        assert!(burst_retargeted(
            &env(
                serde_json::json!({"retargets": 1, "results": [retarget_ok.clone(), step("wait")]})
            ),
            false
        ));
        assert!(!burst_retargeted(
            &env(
                serde_json::json!({"retargets": 1, "results": [retarget_ok.clone(), step("click")]})
            ),
            false
        ));
        assert!(!burst_retargeted(
            &env(
                serde_json::json!({"retargets": 2, "results": [retarget_ok.clone(), step("click"), retarget_failed.clone()]})
            ),
            false
        ));
        assert!(!burst_retargeted(
            &env(serde_json::json!({"retargets": 1, "results": [retarget_ok.clone()]})),
            true
        ));
        assert!(!burst_retargeted(
            &env(serde_json::json!({"retargets": 0, "results": [retarget_ok.clone()]})),
            false
        ));
        assert!(!burst_retargeted(
            &env(serde_json::json!({"ok": true})),
            false
        ));
        assert!(!burst_retargeted("not json", false));
        assert!(!burst_retargeted(
            &env(serde_json::json!({"retargets": 1})),
            false
        ));
    }
    #[test]
    fn parse_error_gets_reply() {
        let (code, s) = run_pump(b"not-json\n");
        assert_eq!(code, 0);
        assert!(
            s.contains("-32700"),
            "unparseable frame must get a Parse error reply, got: {s}"
        );
    }

    #[test]
    fn batch_array_rejected() {
        let (code, s) = run_pump(b"[1, 2]\n");
        assert_eq!(code, 0);
        assert!(
            s.contains("-32600"),
            "batch array must be explicitly rejected, got: {s}"
        );
    }

    #[test]
    fn call_do_accepts_verify_until_auto_fp_and_click_text() {
        let params = serde_json::json!({
            "name": "do",
            "arguments": {
                "dry_run": true,
                "verify": true,
                "auto_fp": true,
                "until": {"kind": "window", "selector": "hwnd:99999999", "timeout_ms": 0, "poll_ms": 5},
                "actions": [
                    {"type": "click_text", "text": "OK"}
                ]
            }
        });
        let out = tools_call(&params);
        let env: Value = serde_json::from_str(&out).expect("envelope");
        assert_eq!(env["isError"], Value::from(true), "{out}");
        let sc = &env["structuredContent"];
        assert_eq!(sc["results"][0]["type"], Value::from("click_text"));
        assert_eq!(sc["results"][0]["code"], Value::from("target_required"));
        assert_eq!(sc["until"]["satisfied"], Value::from(false));
        assert_eq!(sc["until"]["timed_out"], Value::from(true));
        assert!(sc["until"]["by"].is_null());
        assert!(sc["until"]["ms"].is_number());
        assert!(sc.get("verification").is_none(), "dry_run captures nothing");
    }

    #[test]
    fn call_do_rejects_bad_verify_and_until_shapes() {
        let bad = |args: Value, field: &str| {
            let out = tools_call(&serde_json::json!({"name": "do", "arguments": args}));
            let env: Value = serde_json::from_str(&out).expect("envelope");
            assert_eq!(env["isError"], Value::from(true), "{out}");
            let text = env["content"][0]["text"].as_str().expect("text block");
            assert!(
                text.contains(&format!("\n{field}\n")),
                "validation error must name {field}: {text}"
            );
        };
        bad(
            serde_json::json!({"actions": [{"type": "wait", "ms": 0}], "verify": "auto"}),
            "verify",
        );
        bad(
            serde_json::json!({"actions": [{"type": "wait", "ms": 0}], "until": "pixel"}),
            "until",
        );
    }

    #[test]
    fn tools_call_attributes_desktop_replies_to_an_active_focus_pin() {
        let _g = crate::fixture::desktop();
        let fixture = crate::fixture::Fixture::private();
        let hwnd = fixture.hwnd() as i64;
        let call = |tool: &str, args: Value| -> String {
            tools_call(&serde_json::json!({"name": tool, "arguments": args}))
        };
        let before = call("list_windows", serde_json::json!({}));
        assert!(!before.contains("focusPin"));
        let pinned = call("focus", serde_json::json!({"action": "pin", "hwnd": hwnd}));
        let env: Value = serde_json::from_str(&pinned).expect("pin envelope");
        assert_eq!(env["structuredContent"]["hwnd"], Value::from(hwnd));
        let after = call("list_windows", serde_json::json!({}));
        let env: Value = serde_json::from_str(&after).expect("envelope");
        let pin = &env["structuredContent"]["focusPin"];
        assert_eq!(pin["hwnd"], Value::from(hwnd));
        assert_eq!(pin["pinned"], Value::from(true));
        assert!(pin["pid"].is_number());
        let text: Value =
            serde_json::from_str(env["content"][0]["text"].as_str().expect("text block"))
                .expect("text payload");
        assert_eq!(text["focusPin"], *pin);
        call("focus", serde_json::json!({"action": "unpin"}));
        let clean = call("list_windows", serde_json::json!({}));
        assert!(!clean.contains("focusPin"));
    }

    #[test]
    fn empty_burst_is_invalid_args_and_runs_nothing() {
        let params = serde_json::json!({"name": "do", "arguments": {"actions": []}});
        let out = tools_call(&params);
        let env: Value = serde_json::from_str(&out).expect("envelope");
        assert_eq!(
            env["isError"],
            Value::from(true),
            "empty burst must error: {out}"
        );
        let sc = env
            .get("structuredContent")
            .expect("typed structured error");
        assert_eq!(sc["code"], Value::from("invalid_args"), "{sc}");
        assert_eq!(sc["reason"], Value::from("bad_value"), "{sc}");
        assert_eq!(sc["arg"], Value::from("actions"), "{sc}");
        assert!(
            sc.get("results").is_none(),
            "no results array may claim success: {sc}"
        );
        let prose = sc["error"].as_str().unwrap_or("");
        assert!(prose.contains("at least one action"), "{prose}");
        assert!(prose.contains("nothing ran"), "{prose}");
    }

    #[test]
    fn non_object_arguments_rejected() {
        let frame = br#"{"jsonrpc":"2.0","id":7,"method":"tools/call","params":{"name":"cursor","arguments":42}}"#;
        let mut framed = frame.to_vec();
        framed.push(b'\n');
        let (code, s) = run_pump(&framed);
        assert_eq!(code, 0);
        assert!(
            s.contains("-32602"),
            "non-object arguments must get Invalid params, got: {s}"
        );
    }

    #[test]
    fn clean_eof_exits_zero() {
        let frame = br#"{"jsonrpc":"2.0","id":1,"method":"ping"}"#;
        let mut framed = frame.to_vec();
        framed.push(b'\n');
        let (code, s) = run_pump(&framed);
        assert_eq!(code, 0);
        assert!(s.contains("\"result\":{}"), "ping must answer, got: {s}");
    }

    struct FailWriter;

    impl Write for FailWriter {
        fn write(&mut self, _buf: &[u8]) -> std::io::Result<usize> {
            Err(std::io::Error::from(std::io::ErrorKind::BrokenPipe))
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Err(std::io::Error::from(std::io::ErrorKind::BrokenPipe))
        }
    }

    #[test]
    fn dead_client_stops_pump_nonzero() {
        let frame = br#"{"jsonrpc":"2.0","id":1,"method":"ping"}"#;
        let mut framed = frame.to_vec();
        framed.push(b'\n');
        let sink: Arc<Mutex<FailWriter>> = Arc::new(Mutex::new(FailWriter));
        let code = pump(std::io::Cursor::new(framed), sink);
        assert_eq!(code, 1, "broken stdout must stop the pump with code 1");
    }

    fn dispatch_test_job(in_flight: &Arc<AtomicUsize>, id: i64, tool: &str) -> ToolJob {
        in_flight.fetch_add(1, Ordering::SeqCst);
        let idv = Value::from(id);
        let id_key = serde_json::to_string(&idv).unwrap();
        crate::cancel::register(&id_key);
        ToolJob {
            id: idv,
            id_key,
            params: serde_json::json!({"name": tool, "arguments": {}}),
            modern: false,
        }
    }

    #[test]
    fn panic_keeps_token_releases_admission() {
        let in_flight = Arc::new(AtomicUsize::new(0));
        let job = dispatch_test_job(&in_flight, 5001, "cursor");
        let id_key = job.id_key.clone();
        let token = crate::cancel::get(&id_key);
        let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            run_tool_job_inner(&job, token, |_| panic!("probe panic"))
        }));
        assert!(r.is_err(), "probe closure must unwind");
        assert!(
            crate::cancel::get(&id_key).is_some(),
            "token must survive the panic for the outer emit decision"
        );
        assert_eq!(in_flight.load(Ordering::SeqCst), 1);
        crate::cancel::remove(&id_key);
        in_flight.fetch_sub(1, Ordering::SeqCst);
    }

    #[test]
    fn panic_emits_internal_error_and_worker_survives() {
        let sink: Arc<Mutex<Vec<u8>>> = Arc::new(Mutex::new(Vec::new()));
        let in_flight = Arc::new(AtomicUsize::new(0));
        let client_dead = AtomicBool::new(false);
        let job = dispatch_test_job(&in_flight, 5002, "cursor");
        let id_key = job.id_key.clone();
        run_tool_job(job, &sink, in_flight.clone(), &client_dead, |_| {
            panic!("probe tool panic")
        });
        let out = String::from_utf8(sink.lock().unwrap().clone()).expect("utf8");
        assert!(
            out.contains("-32603") && out.contains("5002"),
            "panic must emit -32603 Internal error for the id, got: {out}"
        );
        assert_eq!(
            in_flight.load(Ordering::SeqCst),
            0,
            "admission must be released after a contained panic"
        );
        assert!(
            crate::cancel::get(&id_key).is_none(),
            "token must be removed after the panic emit decision"
        );
        let job2 = dispatch_test_job(&in_flight, 5003, "cursor");
        let id_key2 = job2.id_key.clone();
        run_tool_job(job2, &sink, in_flight.clone(), &client_dead, |_| {
            Action::Result("{}".to_string())
        });
        let out2 = String::from_utf8(sink.lock().unwrap().clone()).expect("utf8");
        assert!(
            out2.contains("5003") && out2.contains("\"result\":{}"),
            "worker must process the next job after a panic, got: {out2}"
        );
        assert_eq!(
            in_flight.load(Ordering::SeqCst),
            0,
            "admission must be 0 after each dispatched job"
        );
        assert!(
            crate::cancel::get(&id_key2).is_none(),
            "second token must be removed after normal completion"
        );
    }

    #[test]
    fn panic_after_processed_cancel_sends_no_response() {
        let sink: Arc<Mutex<Vec<u8>>> = Arc::new(Mutex::new(Vec::new()));
        let in_flight = Arc::new(AtomicUsize::new(0));
        let client_dead = AtomicBool::new(false);
        let job = dispatch_test_job(&in_flight, 5004, "cursor");
        let id_key = job.id_key.clone();
        run_tool_job(job, &sink, in_flight.clone(), &client_dead, |j| {
            crate::cancel::cancel(&serde_json::to_string(&j.id).unwrap());
            panic!("panic after a processed cancel")
        });
        let out = String::from_utf8(sink.lock().unwrap().clone()).expect("utf8");
        assert!(
            out.is_empty(),
            "no -32603 may follow a processed cancel, got: {out}"
        );
        assert_eq!(
            in_flight.load(Ordering::SeqCst),
            0,
            "admission must be released on the cancelled-panic path"
        );
        assert!(
            crate::cancel::get(&id_key).is_none(),
            "token must be removed on the cancelled-panic path"
        );
    }

    #[test]
    fn cancelled_waiter_never_executes_through_dispatch() {
        let _held = INPUT_LOCK.lock().unwrap_or_else(|p| p.into_inner());
        let executed = Arc::new(AtomicBool::new(false));
        let in_flight = Arc::new(AtomicUsize::new(0));
        let job = dispatch_test_job(&in_flight, 5005, "do");
        let id_key = job.id_key.clone();
        let sink: Arc<Mutex<Vec<u8>>> = Arc::new(Mutex::new(Vec::new()));
        let ex = executed.clone();
        let s2 = sink.clone();
        let f2 = in_flight.clone();
        let h = std::thread::spawn(move || {
            let client_dead = AtomicBool::new(false);
            run_tool_job(job, &s2, f2, &client_dead, |_| {
                ex.store(true, Ordering::SeqCst);
                Action::Result("{}".to_string())
            });
        });
        std::thread::sleep(Duration::from_millis(300));
        crate::cancel::cancel(&id_key);
        h.join().expect("worker thread survives");
        assert!(
            !executed.load(Ordering::SeqCst),
            "cancelled waiter must never execute the body"
        );
        assert!(
            sink.lock().unwrap().is_empty(),
            "cancelled waiter must emit nothing"
        );
        assert_eq!(
            in_flight.load(Ordering::SeqCst),
            0,
            "admission must be released on the waiter-cancel path"
        );
        assert!(
            crate::cancel::get(&id_key).is_none(),
            "token must be removed on the waiter-cancel path"
        );
    }

    struct GateWriter {
        entered: Arc<AtomicBool>,
        open: Arc<AtomicBool>,
        buf: Vec<u8>,
    }

    impl Write for GateWriter {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.entered.store(true, Ordering::SeqCst);
            while !self.open.load(Ordering::SeqCst) {
                std::thread::sleep(Duration::from_millis(5));
            }
            self.buf.extend_from_slice(buf);
            Ok(buf.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn admission_covers_emit_eof_cannot_overtake_response() {
        let entered = Arc::new(AtomicBool::new(false));
        let open = Arc::new(AtomicBool::new(false));
        let sink: Arc<Mutex<GateWriter>> = Arc::new(Mutex::new(GateWriter {
            entered: entered.clone(),
            open: open.clone(),
            buf: Vec::new(),
        }));
        let in_flight = Arc::new(AtomicUsize::new(0));
        let job = dispatch_test_job(&in_flight, 5006, "cursor");
        let id_key = job.id_key.clone();
        let s2 = sink.clone();
        let f2 = in_flight.clone();
        let h = std::thread::spawn(move || {
            let client_dead = AtomicBool::new(false);
            run_tool_job(job, &s2, f2, &client_dead, |_| {
                Action::Result("{}".to_string())
            });
        });
        let t0 = Instant::now();
        while !entered.load(Ordering::SeqCst) {
            assert!(
                t0.elapsed() < Duration::from_secs(5),
                "worker must reach the emit"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(
            in_flight.load(Ordering::SeqCst),
            1,
            "in_flight must cover the emit; EOF must not overtake the response"
        );
        open.store(true, Ordering::SeqCst);
        h.join().expect("worker finishes after the gate opens");
        assert_eq!(
            in_flight.load(Ordering::SeqCst),
            0,
            "admission must be released after the emit"
        );
        let out = String::from_utf8(sink.lock().unwrap().buf.clone()).expect("utf8");
        assert!(
            out.contains("5006") && out.contains("\"result\":{}"),
            "response must land after the gate opens, got: {out}"
        );
        assert!(
            crate::cancel::get(&id_key).is_none(),
            "token must be removed after the emit"
        );
    }

    #[test]
    fn dispatch_send_failure_releases_token_and_admission() {
        let (tx, rx) = mpsc::channel::<ToolJob>();
        drop(rx);
        let in_flight = AtomicUsize::new(0);
        let sink: Mutex<Vec<u8>> = Mutex::new(Vec::new());
        let v = serde_json::json!({
            "jsonrpc": "2.0",
            "id": 6001,
            "method": "tools/call",
            "params": {"name": "cursor", "arguments": {}},
        });
        let stopped = handle_fast(&v, &sink, &tx, &in_flight);
        assert!(!stopped, "send failure is not an inline write failure");
        assert_eq!(
            in_flight.load(Ordering::SeqCst),
            0,
            "admission must be released on send failure"
        );
        let key = serde_json::to_string(&Value::from(6001)).unwrap();
        assert!(
            crate::cancel::get(&key).is_none(),
            "token must be removed on send failure"
        );
    }

    #[test]
    fn failing_tool_writer_sets_client_dead_with_cleanup() {
        let in_flight = Arc::new(AtomicUsize::new(0));
        let job = dispatch_test_job(&in_flight, 4242, "cursor");
        let id_key = job.id_key.clone();
        let client_dead = AtomicBool::new(false);
        let sink: Mutex<FailWriter> = Mutex::new(FailWriter);
        run_tool_job(
            job,
            &sink,
            in_flight.clone(),
            &client_dead,
            production_execute,
        );
        assert!(
            client_dead.load(Ordering::SeqCst),
            "failed tool write must raise the dead-client flag"
        );
        assert_eq!(
            in_flight.load(Ordering::SeqCst),
            0,
            "admission must be released even when the write fails"
        );
        assert!(
            crate::cancel::get(&id_key).is_none(),
            "token must be removed even when the write fails"
        );
    }

    struct OneFrameThenBlock {
        sent: bool,
    }

    impl std::io::Read for OneFrameThenBlock {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            if !self.sent {
                self.sent = true;
                let mut full = br#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"cursor","arguments":{}}}"#.to_vec();
                full.push(b'\n');
                let n = full.len().min(buf.len());
                buf[..n].copy_from_slice(&full[..n]);
                return Ok(n);
            }
            loop {
                std::thread::park();
            }
        }
    }

    #[test]
    fn pump_blocked_reader_exits_zero_on_dead_client() {
        let reader = std::io::BufReader::new(OneFrameThenBlock { sent: false });
        let sink: Arc<Mutex<FailWriter>> = Arc::new(Mutex::new(FailWriter));
        let t0 = Instant::now();
        let code = pump(reader, sink);
        assert_eq!(code, 0, "dead client must exit 0 while reader still open");
        assert!(
            t0.elapsed() < Duration::from_secs(5),
            "exit must come from client_dead, not a hang"
        );
    }

    #[test]
    fn init_result_carries_usage_instructions() {
        let params = serde_json::json!({"protocolVersion": "2025-11-25"});
        let s = init_result(&params);
        let v: Value = serde_json::from_str(&s).expect("init result must be JSON");
        let ins = v
            .get("instructions")
            .and_then(|x| x.as_str())
            .expect("initialize result must carry instructions");
        for tool in [
            "screenshot",
            "list_windows",
            "window",
            "do",
            "cursor",
            "elements",
        ] {
            assert!(ins.contains(tool), "instructions must name the {tool} tool");
        }
        assert!(
            ins.contains("dry_run"),
            "instructions must document dry_run"
        );
        assert!(
            ins.contains("source.x"),
            "instructions must carry the image-to-screen formula"
        );
        assert!(
            ins.contains("read-only"),
            "instructions must tell read-only calls to come first"
        );
    }

    fn elements_args(pairs: &[(&str, Value)]) -> Map<String, Value> {
        let mut m = Map::new();
        for (k, v) in pairs {
            m.insert((*k).to_string(), v.clone());
        }
        m
    }

    #[test]
    fn screenshot_omitted_max_px_publishes_no_clamp() {
        let _g = crate::fixture::desktop();
        let f = crate::fixture::Fixture::private();
        let mut m = Map::new();
        m.insert(
            "target".to_string(),
            serde_json::json!({"hwnd": f.hwnd_i64()}),
        );
        let s = call_screenshot(&m);
        let outer: Value = serde_json::from_str(&s).expect("screenshot result is JSON");
        assert_eq!(
            outer["structuredContent"]["capture"]["scale_notice"]["max_px"],
            Value::Null,
            "an omitted max_px must mean native pixels, got: {s}"
        );
    }

    #[test]
    fn screenshot_absurd_region_edge_refused() {
        let mut m = Map::new();
        m.insert("display".to_string(), Value::from(0));
        m.insert(
            "region".to_string(),
            Value::from(vec![
                Value::from(0),
                Value::from(0),
                Value::from(9000),
                Value::from(100),
            ]),
        );
        let s = call_screenshot(&m);
        assert!(
            s.contains("8192"),
            "9000px region edge must name the 8192 bound, got: {s}"
        );
    }

    #[test]
    fn screenshot_region_i64_extremes_typed_error() {
        let mut m = Map::new();
        m.insert("display".to_string(), Value::from(0));
        m.insert(
            "region".to_string(),
            Value::from(vec![
                Value::from(i64::MIN),
                Value::from(0),
                Value::from(i64::MAX),
                Value::from(100),
            ]),
        );
        let s = call_screenshot(&m);
        assert!(
            s.contains("bad_region"),
            "MIN/MAX region must be a typed bad_region error, got: {s}"
        );
    }

    #[test]
    fn screenshot_region_grabbed_directly() {
        let mut m = Map::new();
        m.insert("display".to_string(), Value::from(0));
        m.insert(
            "region".to_string(),
            Value::from(vec![
                Value::from(0),
                Value::from(0),
                Value::from(200),
                Value::from(100),
            ]),
        );
        let s = call_screenshot(&m);
        let outer: Value = serde_json::from_str(&s).expect("screenshot result is JSON");
        let sc = outer
            .get("structuredContent")
            .expect("screenshot carries structuredContent");
        let (w, h) = (
            sc.get("image")
                .and_then(|i| i.get("w"))
                .and_then(|v| v.as_i64()),
            sc.get("image")
                .and_then(|i| i.get("h"))
                .and_then(|v| v.as_i64()),
        );
        assert_eq!((w, h), (Some(200), Some(100)));
        let note = sc
            .get("capture")
            .and_then(|c| c.get("note"))
            .and_then(|v| v.as_str())
            .unwrap_or("");
        assert!(
            note.contains("directly"),
            "region grabs must note the direct GDI rect path, got: {note}"
        );
    }

    #[test]
    fn elements_since_hash_delta_reply_is_tiny_and_fields_project() {
        let _g = crate::fixture::desktop();
        let f = crate::fixture::Fixture::private();
        let base = elements_payload(&elements_args(&[("hwnd", Value::from(f.hwnd_i64()))]));
        let hash = base["tree_hash"].as_str().expect("tree_hash").to_string();
        let gen = base["generation"].as_u64().expect("generation");
        let delta = call_elements(&elements_args(&[
            ("hwnd", Value::from(f.hwnd_i64())),
            ("since_hash", Value::from(hash.clone())),
            ("since_generation", Value::from(gen)),
            ("delta", Value::from(true)),
        ]));
        let outer: Value = serde_json::from_str(&delta).expect("delta frame");
        assert_eq!(
            outer["structuredContent"]["unchanged"],
            Value::from(true),
            "{delta}"
        );
        assert!(
            delta.len() <= 1024,
            "delta reply must be tiny, got {} bytes: {delta}",
            delta.len()
        );
        let proj = elements_payload(&elements_args(&[
            ("hwnd", Value::from(f.hwnd_i64())),
            ("fields", serde_json::json!(["ref", "name", "fp"])),
        ]));
        let els = proj["elements"].as_array().expect("elements array");
        assert!(!els.is_empty(), "projection keeps entries");
        for e in els {
            for k in e.as_object().expect("entry").keys() {
                assert!(
                    ["ref", "name", "fp"].contains(&k.as_str()),
                    "unexpected projected key {k}"
                );
            }
        }
    }
    #[test]
    fn elements_rejects_unknown_arg_like_neighbours() {
        let args = elements_args(&[("title", Value::from("x")), ("bogus", Value::from(1))]);
        let s = call_elements(&args);
        assert!(
            s.contains("validation error for call[elements]"),
            "unknown arg must fail validation, got: {s}"
        );
        assert!(
            s.contains("unexpected_keyword_argument"),
            "unknown arg needs the shared extra-key type, got: {s}"
        );
    }

    #[test]
    fn elements_legacy_hwnd_uses_the_target_lock() {
        let _g = crate::fixture::desktop();
        let f = crate::fixture::Fixture::private();
        let hwnd = f.hwnd_i64();
        drop(f);
        let s = call_elements(&elements_args(&[("hwnd", Value::from(hwnd))]));
        assert!(
            s.contains("target_gone"),
            "elements hwnd must route through the target lock, got: {s}"
        );
        assert!(
            !s.contains("bad_window"),
            "the bare-handle legacy path must be gone, got: {s}"
        );
    }

    #[test]
    fn elements_rejects_overflow_hwnd_with_shared_error() {
        let v = serde_json::json!("9223372036854775808");
        let s = call_elements(&elements_args(&[("hwnd", v.clone())]));
        assert!(
            s.contains("validation error for call[elements]"),
            "overflow hwnd must fail validation, got: {s}"
        );
        assert!(
            s.contains("does not fit in i64") && s.contains("int_parsing"),
            "overflow hwnd needs the shared range message, got: {s}"
        );
    }

    #[test]
    fn do_type_action_schema_declares_element_index_and_expect_fp() {
        let t: Value = serde_json::from_str(crate::schemas::TOOL_DO).expect("TOOL_DO JSON");
        let actions = &t["inputSchema"]["properties"]["actions"];
        assert_eq!(
            actions.get("maxItems"),
            Some(&Value::from(256)),
            "the action cap must be declared, not only enforced at runtime"
        );
        let variants = actions["items"]["oneOf"]
            .as_array()
            .expect("do.actions.items.oneOf");
        let ty = variants
            .iter()
            .find(|v| v["properties"]["type"]["const"].as_str() == Some("type"))
            .expect("a type action variant");
        for k in ["element", "index", "expect_fp"] {
            assert!(
                ty["properties"]
                    .as_object()
                    .expect("type properties")
                    .contains_key(k),
                "the type action schema must declare {k}: {ty}"
            );
        }
    }

    #[test]
    fn do_wait_for_action_schema_declares_expect_fp() {
        let t: Value = serde_json::from_str(crate::schemas::TOOL_DO).expect("TOOL_DO JSON");
        let variants = t["inputSchema"]["properties"]["actions"]["items"]["oneOf"]
            .as_array()
            .expect("do.actions.items.oneOf");
        let wf = variants
            .iter()
            .find(|v| v["properties"]["type"]["const"].as_str() == Some("wait_for"))
            .expect("a wait_for action variant");
        let props = wf["properties"].as_object().expect("wait_for properties");
        assert!(
            props.contains_key("expect_fp"),
            "the wait_for schema must declare expect_fp: {wf}"
        );
        assert!(
            props.contains_key("element") && props.contains_key("state"),
            "the wait_for schema must keep element and state: {wf}"
        );
    }

    #[test]
    fn tool_descriptions_declare_the_new_payload_fields() {
        let el: Value = serde_json::from_str(crate::schemas::TOOL_ELEMENTS).expect("elements");
        let d = el["description"].as_str().expect("description");
        assert!(
            d.contains("offscreen"),
            "elements must describe the offscreen flag: {d}"
        );
        let ss: Value = serde_json::from_str(crate::schemas::TOOL_SCREENSHOT).expect("screenshot");
        let d = ss["description"].as_str().expect("description");
        for k in ["moved_during_capture", "elements_window"] {
            assert!(d.contains(k), "screenshot must describe {k}: {d}");
        }
        let lw: Value =
            serde_json::from_str(crate::schemas::TOOL_LIST_WINDOWS).expect("list_windows");
        assert_eq!(
            lw["inputSchema"]["properties"]["include_app_ids"]["default"],
            Value::from(false),
            "include_app_ids must be declared opt-in"
        );
        let d = lw["description"].as_str().expect("description");
        assert!(
            d.contains("include_app_ids") && d.contains("appId"),
            "list_windows must document the flag: {d}"
        );
    }

    #[test]
    fn elements_tool_schema_has_expected_input_schema() {
        let t: Value = serde_json::from_str(crate::schemas::TOOL_ELEMENTS)
            .expect("TOOL_ELEMENTS must be JSON");
        assert_eq!(t.get("name").and_then(|v| v.as_str()), Some("elements"));
        let props = t
            .get("inputSchema")
            .and_then(|s| s.get("properties"))
            .and_then(|p| p.as_object())
            .expect("elements inputSchema.properties");
        for k in ["title", "hwnd", "detail"] {
            assert!(props.contains_key(k), "elements schema needs {k}");
        }
        assert_eq!(
            t.get("inputSchema")
                .and_then(|s| s.get("additionalProperties")),
            Some(&Value::from(false))
        );
        assert_eq!(props["detail"].get("default"), Some(&Value::from(false)));
    }

    fn elements_payload(args: &Map<String, Value>) -> Value {
        let out = call_elements(args);
        let outer: Value = serde_json::from_str(&out).expect("outer frame");
        outer
            .get("structuredContent")
            .cloned()
            .expect("structuredContent is the elements object")
    }

    #[test]
    fn elements_live_offscreen_fixture_lists_edit_and_ok() {
        let _g = crate::fixture::desktop();
        let fg_before = crate::fixture::foreground_now();
        let f = crate::fixture::Fixture::private();
        let hwnd = f.hwnd() as i64;
        let payload = elements_payload(&elements_args(&[("hwnd", Value::from(hwnd))]));
        assert_eq!(
            payload.get("content_trust"),
            Some(&Value::from("untrusted_app_content")),
            "elements must be labelled untrusted app content: {payload}"
        );
        assert_eq!(payload.get("uia_available"), Some(&Value::from(true)));
        let els = payload
            .get("elements")
            .and_then(|v| v.as_array())
            .expect("elements");
        assert!(
            !els.is_empty(),
            "offscreen fixture must list a non-empty element list"
        );
        let has_edit = els
            .iter()
            .any(|e| e.get("role").and_then(|v| v.as_str()) == Some("Edit"));
        let has_ok = els.iter().any(|e| {
            e.get("name").and_then(|v| v.as_str()) == Some("OK")
                && e.get("role").and_then(|v| v.as_str()) == Some("Button")
        });
        assert!(
            has_edit,
            "element list must contain the EDIT control, got: {payload}"
        );
        assert!(
            has_ok,
            "element list must contain the OK button, got: {payload}"
        );
        for e in els {
            let o = e.as_object().expect("entry object");
            assert!(
                o.contains_key("ref"),
                "compact entry must carry ref, got: {o:?}"
            );
            assert!(
                !o["ref"].as_str().unwrap_or("").is_empty(),
                "ref must be populated"
            );
            for k in crate::shot::COMPACT_ELEMENT_KEYS {
                assert!(
                    o.contains_key(k),
                    "compact entry must carry {k}, got: {o:?}"
                );
            }
            assert!(!o.contains_key("win"), "compact default must omit win");
        }
        let backend = payload
            .get("backend")
            .and_then(|v| v.as_str())
            .unwrap_or("");
        assert!(
            backend == "uia" || backend == "win32",
            "backend must be uia or the deterministic win32 fallback, got: {backend} in {payload}"
        );
        crate::fixture::check_foreground_left_clean(hwnd, fg_before, "elements");
        println!("ELEMENTS_COMPACT_FIXTURE_JSON={payload}");
    }

    #[test]
    fn elements_without_filter_arguments_keeps_existing_shape_and_fields() {
        let _g = crate::fixture::desktop();
        let f = crate::fixture::Fixture::private();
        let hwnd = f.hwnd() as i64;
        let plain = elements_args(&[("hwnd", Value::from(hwnd))]);
        let nulls = elements_args(&[
            ("hwnd", Value::from(hwnd)),
            ("query", Value::Null),
            ("role", Value::Null),
        ]);
        let payload = elements_payload(&plain);
        let with_nulls = elements_payload(&nulls);
        for field in [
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
            "next_offset",
        ] {
            assert_eq!(
                payload[field], with_nulls[field],
                "omitting {field}'s new filter arguments must not change its content"
            );
        }
        let top: Vec<&str> = payload
            .as_object()
            .expect("payload object")
            .keys()
            .map(String::as_str)
            .collect();
        assert_eq!(
            top,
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
                "snapshot_id",
                "content_trust",
                "targetLocked",
                "cursorUnchanged",
                "foregroundUnchanged",
                "noSteal",
            ],
            "the top-level shape must not change: {top:?}"
        );
        assert!(
            payload["snapshot_id"].is_u64(),
            "snapshot_id must be an integer when present: {payload:?}"
        );
        let els = payload["elements"].as_array().expect("elements");
        assert!(!els.is_empty(), "the fixture must list controls");
        for e in els {
            let o = e.as_object().expect("entry");
            let fields: Vec<&str> = o.keys().map(String::as_str).collect();
            let expected: Vec<&str> = crate::shot::COMPACT_ELEMENT_KEYS.to_vec();
            assert_eq!(fields, expected, "compact entry fields changed: {fields:?}");
            assert!(!o.contains_key("win"), "compact must omit win");
            assert!(!o.contains_key("hwnd"), "compact must omit hwnd");
            let fp = o["fp"].as_str().expect("fp");
            let key = o["key"].as_str().expect("key");
            assert!(
                key.starts_with(&format!("{fp}#")),
                "key must start with fp: {o:?}"
            );
        }
    }

    #[test]
    fn elements_query_filters_name_and_auto_id_case_insensitively() {
        let _g = crate::fixture::desktop();
        let f = crate::fixture::Fixture::private();
        let hwnd = f.hwnd() as i64;
        let all = elements_payload(&elements_args(&[("hwnd", Value::from(hwnd))]));
        let by_name = elements_payload(&elements_args(&[
            ("hwnd", Value::from(hwnd)),
            ("query", Value::from("oK")),
        ]));
        let names: Vec<&str> = by_name["elements"]
            .as_array()
            .expect("elements")
            .iter()
            .map(|e| e["name"].as_str().unwrap_or(""))
            .collect();
        assert_eq!(
            names,
            vec!["OK"],
            "name query must be a case-insensitive substring: {by_name}"
        );
        let aid = all["elements"]
            .as_array()
            .expect("elements")
            .iter()
            .find_map(|e| e["auto_id"].as_str().filter(|s| !s.is_empty()))
            .expect("fixture must expose an auto_id")
            .to_string();
        let by_aid = elements_payload(&elements_args(&[
            ("hwnd", Value::from(hwnd)),
            ("query", Value::from(aid.to_uppercase())),
        ]));
        assert!(
            by_aid["elements"]
                .as_array()
                .expect("elements")
                .iter()
                .any(|e| e["auto_id"].as_str() == Some(aid.as_str())),
            "auto_id query must match case-insensitively: {by_aid}"
        );
        let none = elements_payload(&elements_args(&[
            ("hwnd", Value::from(hwnd)),
            ("query", Value::from("no-such-control-zz")),
        ]));
        assert_eq!(
            none["elements"]["reason"],
            Value::from("no_matching_elements")
        );
        assert_eq!(none["elements"]["empty"], Value::from(true));
        assert_eq!(none["empty_reason"], Value::from("no_matching_elements"));
    }

    #[test]
    fn elements_role_filters_the_control_type_case_insensitively() {
        let _g = crate::fixture::desktop();
        let f = crate::fixture::Fixture::private();
        let hwnd = f.hwnd() as i64;
        let edits = elements_payload(&elements_args(&[
            ("hwnd", Value::from(hwnd)),
            ("role", Value::from("eDiT")),
        ]));
        let els = edits["elements"].as_array().expect("elements");
        assert!(!els.is_empty(), "the fixture must expose Edit controls");
        assert!(
            els.iter().all(|e| e["role"]
                .as_str()
                .unwrap_or("")
                .eq_ignore_ascii_case("edit")),
            "role filter must return only that control type: {edits}"
        );
        let both = elements_payload(&elements_args(&[
            ("hwnd", Value::from(hwnd)),
            ("query", Value::from("OK")),
            ("role", Value::from("button")),
        ]));
        let els = both["elements"].as_array().expect("elements");
        assert_eq!(els.len(), 1, "query and role compose: {both}");
        assert_eq!(els[0]["name"], Value::from("OK"));
    }

    #[test]
    fn tools_call_frame_filters_and_reports_filter_miss() {
        let _g = crate::fixture::desktop();
        let f = crate::fixture::Fixture::private();
        let hwnd = f.hwnd() as i64;
        let id = Value::from(7701);
        let call = |args: Value| {
            let params = serde_json::json!({"name": "elements", "arguments": args});
            let frame = hand_call(id.clone(), &id.to_string(), params).expect("tools/call reply");
            frame["result"]["structuredContent"]
                .as_object()
                .expect("structuredContent object")
                .clone()
        };
        let hit = call(serde_json::json!({"hwnd": hwnd, "query": "oK", "role": "bUtToN"}));
        let els = hit["elements"].as_array().expect("elements");
        assert_eq!(els.len(), 1, "query and role compose: {hit:?}");
        assert_eq!(els[0]["name"], Value::from("OK"));
        assert!(
            els[0].get("key").and_then(Value::as_str).is_some(),
            "a compact entry must carry key: {els:?}"
        );
        let miss = call(serde_json::json!({"hwnd": hwnd, "query": "no-such-control-zz"}));
        assert_eq!(
            miss["elements"]["reason"],
            Value::from("no_matching_elements")
        );
        assert_eq!(miss["empty_reason"], Value::from("no_matching_elements"));
        let blank = call(serde_json::json!({"hwnd": hwnd, "query": "", "role": ""}));
        let plain = call(serde_json::json!({"hwnd": hwnd}));
        assert_eq!(
            blank["elements"], plain["elements"],
            "empty query/role must mean no filter: {blank:?} vs {plain:?}"
        );
    }
    #[test]
    fn tools_call_frame_resolves_ref_and_key_selectors() {
        let _g = crate::fixture::desktop();
        let f = crate::fixture::Fixture::private();
        let hwnd = f.hwnd() as i64;
        let payload = elements_payload(&elements_args(&[("hwnd", Value::from(hwnd))]));
        let ok = payload["elements"]
            .as_array()
            .expect("elements")
            .iter()
            .find(|e| e["name"].as_str() == Some("OK"))
            .expect("fixture must list OK");
        let fp = ok["fp"].as_str().expect("fp").to_string();
        let selectors = [
            format!("ref:{}", ok["ref"].as_str().expect("ref")),
            format!("key:{}", ok["key"].as_str().expect("key")),
        ];
        for selector in selectors {
            let id = Value::from(7702);
            let params = serde_json::json!({
                "name": "do",
                "arguments": {
                    "dry_run": true,
                    "target": {"hwnd": hwnd},
                    "actions": [{"type": "invoke", "element": selector, "expect_fp": fp}]
                }
            });
            let frame = hand_call(id.clone(), &id.to_string(), params).expect("tools/call reply");
            let result = &frame["result"]["structuredContent"]["results"][0];
            assert_eq!(
                result["resolution"],
                Value::from("found"),
                "{selector} must resolve through tools/call: {frame}"
            );
            assert_eq!(result["ok"], Value::from(true), "{selector}: {frame}");
        }
    }

    #[test]
    fn tools_call_frame_reports_paging_past_the_filtered_end() {
        let _g = crate::fixture::desktop();
        let f = crate::fixture::Fixture::private();
        let hwnd = f.hwnd() as i64;
        let id = Value::from(7703);
        let params = serde_json::json!({
            "name": "elements",
            "arguments": {"hwnd": hwnd, "query": "OK", "offset": 1}
        });
        let frame = hand_call(id.clone(), &id.to_string(), params).expect("tools/call reply");
        let payload = &frame["result"]["structuredContent"];
        assert_eq!(payload["elements"]["empty"], Value::from(true));
        assert_eq!(
            payload["elements"]["reason"],
            Value::from("page_past_end"),
            "an offset past a matched list is not no_native_controls: {frame}"
        );
        assert_eq!(payload["empty_reason"], Value::from("page_past_end"));
    }

    #[test]
    fn elements_keys_are_unique_on_a_live_walk() {
        let _g = crate::fixture::desktop();
        let f = crate::fixture::Fixture::private();
        let hwnd = f.hwnd() as i64;
        let payload = elements_payload(&elements_args(&[
            ("hwnd", Value::from(hwnd)),
            ("detail", Value::from(true)),
        ]));
        let els = payload["elements"].as_array().expect("elements");
        let mut keys = std::collections::HashSet::new();
        for e in els {
            let key = e["key"].as_str().expect("detail entry must carry key");
            assert!(
                keys.insert(key),
                "keys must be unique, duplicate {key}: {payload}"
            );
        }
    }

    #[test]
    fn elements_marks_a_control_without_a_rect_offscreen() {
        let _g = crate::fixture::desktop();
        let f = crate::fixture::Fixture::private();
        let hwnd = f.hwnd() as i64;
        for child in [f.edit(), f.edit_ro(), f.button()] {
            let collapsed = unsafe {
                windows_sys::Win32::UI::WindowsAndMessaging::SetWindowPos(
                    child,
                    std::ptr::null_mut(),
                    0,
                    0,
                    0,
                    0,
                    windows_sys::Win32::UI::WindowsAndMessaging::SWP_NOMOVE
                        | windows_sys::Win32::UI::WindowsAndMessaging::SWP_NOZORDER
                        | windows_sys::Win32::UI::WindowsAndMessaging::SWP_NOACTIVATE,
                )
            };
            assert_ne!(collapsed, 0, "collapse a fixture child");
        }
        let entry = {
            let t0 = std::time::Instant::now();
            loop {
                let p = elements_payload(&elements_args(&[("hwnd", Value::from(hwnd))]));
                let found = p
                    .get("elements")
                    .and_then(|v| v.as_array())
                    .and_then(|els| {
                        els.iter()
                            .find(|e| e.get("offscreen") == Some(&Value::from(true)))
                            .cloned()
                    });
                if let Some(e) = found {
                    break e;
                }
                if t0.elapsed() > std::time::Duration::from_secs(10) {
                    panic!("no zero-area entry appeared in elements: {p}");
                }
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
        };
        assert_eq!(
            entry.get("offscreen"),
            Some(&Value::from(true)),
            "a control with no rect must be flagged offscreen, got: {entry}"
        );
        assert!(
            entry.get("rect").and_then(|r| r.as_array()).is_some(),
            "rect stays present for shape stability: {entry}"
        );
        let w = entry["rect"][2].as_i64().unwrap_or(-1);
        let h = entry["rect"][3].as_i64().unwrap_or(-1);
        assert!(
            w <= 0 || h <= 0,
            "the flagged entry must really have no area, got: {entry}"
        );
        println!("ELEMENTS_OFFSCREEN_FLAG_OK entry={entry}");
    }

    #[test]
    fn elements_live_detail_keeps_win() {
        let _g = crate::fixture::desktop();
        let f = crate::fixture::Fixture::private();
        let hwnd = f.hwnd() as i64;
        let payload = elements_payload(&elements_args(&[
            ("hwnd", Value::from(hwnd)),
            ("detail", Value::from(true)),
        ]));
        let els = payload
            .get("elements")
            .and_then(|v| v.as_array())
            .expect("elements");
        assert!(!els.is_empty());
        let first = els[0].as_object().expect("entry");
        assert_eq!(
            first.get("win").and_then(|v| v.as_i64()),
            Some(hwnd),
            "detail must keep raw win"
        );
        println!("ELEMENTS_DETAIL_FIXTURE_JSON={payload}");
    }
}
