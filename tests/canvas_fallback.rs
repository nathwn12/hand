//! Canvas fallback: typed empty reason, perception reply shape and honest
//! refusal, driven through the desktop tool entry point (production wrapper).
//! No live foreground input, no focus change, no network.

use desktop_engine::vision::{self, Word};
use serde_json::{json, Value};

fn invoke(name: &str, args: Value) -> Value {
    let params = json!({ "name": name, "arguments": args });
    let frame = desktop_engine::call_tool(json!(1), "canvas-fallback-test", params)
        .expect("the production wrapper must answer a tool call");
    frame
        .get("result")
        .cloned()
        .unwrap_or_else(|| panic!("no result in frame: {frame}"))
}

fn payload(result: &Value) -> Value {
    result
        .get("structuredContent")
        .cloned()
        .unwrap_or_else(|| panic!("no structuredContent in {result}"))
}

fn text_of(result: &Value) -> String {
    result["content"][0]["text"]
        .as_str()
        .unwrap_or("")
        .to_string()
}

fn open_window() -> Option<vision::CanvasWindow> {
    match vision::CanvasWindow::open() {
        Ok(w) => Some(w),
        Err(e) => {
            println!("SKIP canvas window unavailable: {e}");
            None
        }
    }
}

#[test]
fn empty_reason_is_typed_for_a_window_with_no_native_controls() {
    let Some(win) = open_window() else { return };
    let result = invoke("elements", json!({ "hwnd": win.hwnd }));
    let p = payload(&result);
    assert_ne!(
        p.get("ok").and_then(Value::as_bool),
        Some(false),
        "{}",
        text_of(&result)
    );
    let e = &p["elements"];
    assert_eq!(
        e["empty"].as_bool(),
        Some(true),
        "elements must be typed empty: {p}"
    );
    assert_eq!(e["reason"].as_str(), Some("no_native_controls"), "{p}");
    assert!(
        e["depth"].as_i64().unwrap_or(0) >= 1,
        "depth actually tried: {p}"
    );
    assert!(
        e["count"].as_i64().unwrap_or(-1) >= 0,
        "count actually tried: {p}"
    );
    assert_eq!(p["rect_space"].as_str(), Some("screen"));
    println!(
        "EMPTY_REASON depth={} count={} backend={}",
        e["depth"], e["count"], p["backend"]
    );
}

#[test]
fn ocr_reply_shape_has_boxes_centres_confidence_and_both_rect_spaces() {
    let Some(win) = open_window() else { return };
    let result = invoke("text", json!({ "hwnd": win.hwnd }));
    let p = payload(&result);
    if p.get("ok").and_then(Value::as_bool) == Some(false) {
        let code = p["code"].as_str().unwrap_or("");
        assert!(
            p["error"].as_str().is_some_and(|s| !s.is_empty())
                && p["next_action"].as_str().is_some_and(|s| !s.is_empty()),
            "a refusal must carry one cause and one next_action: {p}"
        );
        if code == "ocr_unavailable" || code == "window_minimized" || code == "capture_failed" {
            println!(
                "SKIP success shape: refusal code={code} cause={} next={}",
                p["error"], p["next_action"]
            );
            return;
        }
        panic!("unexpected refusal {code}: {}", text_of(&result));
    }
    assert_eq!(
        p["content_trust"].as_str(),
        Some("untrusted_app_content"),
        "OCR text is app-drawn content and must be labelled untrusted: {p}"
    );
    let words = p["text"].as_array().expect("text array");
    assert!(!words.is_empty(), "canvas text must be recognised");
    for item in words {
        assert!(item["text"].as_str().is_some_and(|s| !s.is_empty()));
        for key in ["x", "y", "w", "h", "sx", "sy", "sw", "sh"] {
            assert!(item[key].is_number(), "missing {key} on word: {item}");
        }
        assert!(item["centre"]["x"].is_number() && item["centre"]["y"].is_number());
        assert!(item["confidence"]
            .as_f64()
            .is_some_and(|v| (0.0..=1.0).contains(&v)));
        assert_eq!(
            item["confidence_basis"].as_str(),
            Some("heuristic:ink_density_and_glyph_height")
        );
        assert!(item["evidence"].is_object());
        assert!(item["dpi"].as_u64().is_some());
    }
    for key in ["lines", "blocks", "layout"] {
        assert!(
            p[key].as_array().is_some_and(|a| !a.is_empty()),
            "{key} must be populated: {p}"
        );
    }
    for region in p["layout"].as_array().unwrap() {
        assert!(
            region["evidence"].is_object(),
            "no class without evidence: {region}"
        );
        assert!(region["evidence"].get("rule").is_some());
        assert!(region["z_reason"].as_str().is_some());
    }
    assert_eq!(p["dimensions"]["unit"].as_str(), Some("px"));
    assert_eq!(p["precision"]["pixel_grid"].as_str(), Some("client_px"));
    for key in ["capture_ms", "ocr_ms", "perceive_ms"] {
        assert!(
            p["timings"][key].as_u64().is_some(),
            "missing measured {key}"
        );
    }
    println!(
        "TEXT_SHAPE words={} lines={} blocks={} regions={} capture_ms={} ocr_ms={}",
        words.len(),
        p["lines"].as_array().unwrap().len(),
        p["blocks"].as_array().unwrap().len(),
        p["layout"].as_array().unwrap().len(),
        p["timings"]["capture_ms"],
        p["timings"]["ocr_ms"]
    );
}

#[test]
fn unavailable_paths_refuse_with_one_cause_and_one_next_action() {
    let result = invoke("text", json!({ "hwnd": 2_147_483_647_i64 }));
    let p = payload(&result);
    assert_eq!(p["ok"].as_bool(), Some(false), "{}", text_of(&result));
    let cause = p["error"].as_str().expect("one cause");
    let next = p["next_action"].as_str().expect("one next_action");
    assert!(!cause.is_empty() && !cause.contains('\n'));
    assert!(!next.is_empty() && !next.contains('\n'));
    println!("REFUSAL code={} cause={cause} next={next}", p["code"]);

    let Some(win) = open_window() else { return };
    win.minimize();
    let result = invoke("text", json!({ "hwnd": win.hwnd }));
    let p = payload(&result);
    assert_eq!(
        p["ok"].as_bool(),
        Some(false),
        "minimized must refuse: {}",
        text_of(&result)
    );
    assert_eq!(p["code"].as_str(), Some("window_minimized"));
    assert!(p["error"].as_str().is_some_and(|s| !s.is_empty()));
    assert!(p["next_action"].as_str().is_some_and(|s| !s.is_empty()));
    println!(
        "MINIMIZED_REFUSAL cause={} next={}",
        p["error"], p["next_action"]
    );
    win.restore();
}

fn drift_of(a: &Value, b: &Value) -> f64 {
    let mut worst = 0.0f64;
    for (x, y) in a["text"]
        .as_array()
        .unwrap()
        .iter()
        .zip(b["text"].as_array().unwrap())
    {
        for key in ["x", "y", "w", "h", "sx", "sy", "sw", "sh"] {
            let d = (x[key].as_f64().unwrap_or(0.0) - y[key].as_f64().unwrap_or(0.0)).abs();
            worst = worst.max(d);
        }
    }
    worst
}

#[test]
fn perception_targets_bench() {
    let fixture = match vision::render_fixture() {
        Ok(f) => f,
        Err(e) => {
            println!("SKIP bench fixture: {e}");
            return;
        }
    };
    let words = match vision::ocr_png(&fixture.png) {
        Ok(w) => w,
        Err(u) => {
            let (code, cause, _) = u.cause_and_next();
            println!("OCR_AVAILABLE=false");
            println!("BENCH_WARM_OCR_900_MS=NOT_MEASURED ({code}: {cause})");
            println!("BENCH_RECALL_30=NOT_MEASURED");
            println!("BENCH_BUTTON_ERR_PX=NOT_MEASURED");
            println!("BENCH_FALSE_POSITIVES=NOT_MEASURED");
            let synthetic: Vec<Word> = vision::FIXTURE_WORDS
                .iter()
                .enumerate()
                .map(|(i, s)| Word {
                    text: s.to_string(),
                    x: if i % 2 == 0 { 30.0 } else { 470.0 },
                    y: 30.0 + (i / 2) as f32 * 50.0,
                    w: 80.0,
                    h: 20.0,
                })
                .collect();
            let a = serde_json::Value::from(vision::perceive(&vision::PerceptionInput {
                img: &fixture.img,
                source: [100, 100, 900, 900],
                dpi: 96,
                scale: 1.0,
                words: &synthetic,
                capture_ms: 0,
                ocr_ms: 0,
            }));
            let b = serde_json::Value::from(vision::perceive(&vision::PerceptionInput {
                img: &fixture.img,
                source: [100, 100, 900, 900],
                dpi: 96,
                scale: 1.0,
                words: &synthetic,
                capture_ms: 0,
                ocr_ms: 0,
            }));
            println!(
                "BENCH_DRIFT_PX={} (perception layer, unchanged synthetic words)",
                drift_of(&a, &b)
            );
            return;
        }
    };
    println!("OCR_AVAILABLE=true words={}", words.len());
    let mut samples = Vec::new();
    for _ in 0..10 {
        let started = std::time::Instant::now();
        let got = vision::ocr_png(&fixture.png).unwrap_or_default();
        samples.push(started.elapsed().as_millis() as f64);
        assert_eq!(got.len(), words.len());
    }
    samples.sort_by(|a, b| a.partial_cmp(b).unwrap());
    println!("BENCH_WARM_OCR_900_MS={}", samples[samples.len() / 2]);
    let joined = words
        .iter()
        .map(|w| w.text.to_lowercase())
        .collect::<Vec<_>>()
        .join(" ");
    let recall = vision::FIXTURE_WORDS
        .iter()
        .filter(|s| joined.contains(&s.to_lowercase()))
        .count();
    println!("BENCH_RECALL_30={recall}");
    let input = vision::PerceptionInput {
        img: &fixture.img,
        source: [100, 100, 900, 900],
        dpi: 96,
        scale: 1.0,
        words: &words,
        capture_ms: samples[samples.len() / 2] as u128,
        ocr_ms: samples[samples.len() / 2] as u128,
    };
    let a = serde_json::Value::from(vision::perceive(&input));
    let b = serde_json::Value::from(vision::perceive(&input));
    println!("BENCH_DRIFT_PX={}", drift_of(&a, &b));
    let buttons: Vec<&Value> = a["layout"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|r| r["class"].as_str() == Some("button"))
        .collect();
    let truth = fixture.button_rect;
    let mut best = f64::INFINITY;
    for b in &buttons {
        let err = [
            (b["x"].as_f64().unwrap_or(0.0) - truth[0] as f64).abs(),
            (b["y"].as_f64().unwrap_or(0.0) - truth[1] as f64).abs(),
            (b["w"].as_f64().unwrap_or(0.0) - truth[2] as f64).abs(),
            (b["h"].as_f64().unwrap_or(0.0) - truth[3] as f64).abs(),
        ]
        .into_iter()
        .fold(0.0f64, f64::max);
        best = best.min(err);
    }
    println!("BENCH_BUTTON_ERR_PX={best}");
    let false_positives = buttons
        .iter()
        .filter(|b| {
            !b["text"]
                .as_str()
                .unwrap_or("")
                .to_lowercase()
                .contains("save")
        })
        .count();
    println!("BENCH_FALSE_POSITIVES={false_positives}");
}

/// #4 machinery proof without OCR: a posted point click on the locked
/// canvas window is recorded by the window itself at the exact client
/// point, and verify:true reports mechanical pixel fields (#5).
#[test]
fn canvas_click_recording_roundtrip() {
    let Some(win) = open_window() else { return };
    let result = invoke(
        "do",
        json!({"target": {"hwnd": win.hwnd}, "actions": [{"type": "click", "x": 120, "y": 845, "verify": true}]}),
    );
    let r = payload(&result)["results"][0].clone();
    assert_eq!(r["ok"].as_bool(), Some(true), "{}", text_of(&result));
    assert_eq!(r["point"], json!([120, 845]), "{r}");
    assert_eq!(r["coordSpace"].as_str(), Some("client"), "{r}");
    assert_eq!(
        r["delivered"].as_str(),
        Some("posted"),
        "the recording path is the posted click, not a UIA pattern: {r}"
    );
    assert!(r["changed"].is_i64(), "verify must report changed: {r}");
    assert!(r.get("bbox").is_some(), "verify must report bbox: {r}");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
    let mut landed = None;
    while std::time::Instant::now() < deadline {
        landed = win.last_click();
        if landed == Some((120, 845)) {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    assert_eq!(
        landed,
        Some((120, 845)),
        "canvas window must record the posted point"
    );
    assert!(win.click_count() >= 1, "click count must record the post");
    println!(
        "CANVAS_CLICK_OK point=(120,845) count={}",
        win.click_count()
    );
}

/// #4 end to end: OCR word -> centre (client px) -> posted click ->
/// the canvas window records the landing point, and verify reports
/// pixel fields. Skips honestly when no OCR pack is installed.
#[test]
fn ocr_grounded_click_on_save_word_lands_at_centre() {
    let Some(win) = open_window() else { return };
    let result = invoke("text", json!({ "hwnd": win.hwnd }));
    let p = payload(&result);
    if p.get("ok").and_then(Value::as_bool) == Some(false) {
        let code = p["code"].as_str().unwrap_or("");
        if ["ocr_unavailable", "window_minimized", "capture_failed"].contains(&code) {
            println!(
                "SKIP ocr click: refusal code={code} cause={} next={}",
                p["error"], p["next_action"]
            );
            return;
        }
        panic!("unexpected refusal {code}: {}", text_of(&result));
    }
    assert_eq!(
        p["content_trust"].as_str(),
        Some("untrusted_app_content"),
        "OCR text is app-drawn content and must be labelled untrusted: {p}"
    );
    let words = p["text"].as_array().expect("text array");
    let save = words
        .iter()
        .find(|w| {
            w["text"]
                .as_str()
                .is_some_and(|t| t.eq_ignore_ascii_case("Save"))
        })
        .unwrap_or_else(|| panic!("Save word not recognised: {p}"));
    let (cx, cy) = (
        save["centre"]["x"].as_f64().expect("centre x"),
        save["centre"]["y"].as_f64().expect("centre y"),
    );
    let (ix, iy) = (cx.round() as i64, cy.round() as i64);

    let result = invoke(
        "do",
        json!({"target": {"hwnd": win.hwnd}, "actions": [{"type": "click", "x": ix, "y": iy, "verify": true}]}),
    );
    let r = payload(&result)["results"][0].clone();
    assert_eq!(r["ok"].as_bool(), Some(true), "{}", text_of(&result));
    assert_eq!(r["point"], json!([ix, iy]), "{r}");
    assert_eq!(r["coordSpace"].as_str(), Some("client"), "{r}");
    assert_eq!(r["delivered"].as_str(), Some("posted"), "{r}");
    assert!(r["changed"].is_i64(), "verify must report changed: {r}");
    assert!(r.get("bbox").is_some(), "verify must report bbox: {r}");
    assert!(
        matches!(r["effect"].as_str(), Some("changed" | "unchanged")),
        "verify must name the effect: {r}"
    );
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
    let mut landed = None;
    while std::time::Instant::now() < deadline {
        landed = win.last_click();
        if let Some((lx, ly)) = landed {
            if (lx as f64 - cx).abs() <= 1.0 && (ly as f64 - cy).abs() <= 1.0 {
                break;
            }
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    let (lx, ly) = landed.expect("canvas window must record the OCR click");
    assert!(
        (lx as f64 - cx).abs() <= 1.0 && (ly as f64 - cy).abs() <= 1.0,
        "landed ({lx},{ly}) must match OCR centre ({cx},{cy})"
    );
    println!("OCR_CLICK_OK centre=({cx},{cy}) landed=({lx},{ly})");
}

/// K35: an out-of-band per-action timeout_ms typed-refuses before
/// anything is resolved or sent.
#[test]
fn burst_invalid_timeout_ms_refuses_typed_before_any_send() {
    let Some(win) = open_window() else { return };
    let before = win.click_count();
    let result = invoke(
        "do",
        json!({"target": {"hwnd": win.hwnd}, "actions": [{"type": "invoke", "element": "name:Save", "timeout_ms": 10}]}),
    );
    let r = payload(&result)["results"][0].clone();
    assert_eq!(r["code"].as_str(), Some("invalid_args"), "{r}");
    assert!(
        r["error"].as_str().unwrap_or("").contains("timeout_ms"),
        "{r}"
    );
    assert_eq!(
        win.click_count(),
        before,
        "nothing may be sent on a typed refusal"
    );
}

/// K35: an out-of-band elements timeout_ms typed-refuses.
#[test]
fn elements_invalid_timeout_ms_refuses_typed() {
    let Some(win) = open_window() else { return };
    let result = invoke("elements", json!({ "hwnd": win.hwnd, "timeout_ms": 10 }));
    let p = payload(&result);
    assert_eq!(p["ok"].as_bool(), Some(false), "{p}");
    assert!(
        p["error"].as_str().unwrap_or("").contains("timeout_ms"),
        "{p}"
    );
}
