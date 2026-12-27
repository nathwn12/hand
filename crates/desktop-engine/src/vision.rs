use serde_json::{json, Map, Value};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

pub static OCR_ENGINE_COUNT: AtomicU64 = AtomicU64::new(0);

#[derive(Clone, Debug, PartialEq)]
pub struct Word {
    pub text: String,
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

#[derive(Debug)]
pub enum OcrUnavailable {
    NoLanguage,
    Failed(String),
}

impl OcrUnavailable {
    pub fn cause_and_next(&self) -> (&'static str, String, &'static str) {
        match self {
            OcrUnavailable::NoLanguage => (
                "ocr_unavailable",
                "No Windows OCR language pack is installed for this user profile, so no text can be recognised.".to_string(),
                "Install a Windows OCR language pack in Settings, then retry desktop_text.",
            ),
            OcrUnavailable::Failed(e) => (
                "ocr_unavailable",
                format!("The local OCR engine could not read this frame: {e}."),
                "Retry desktop_text; if it persists, use desktop_elements for a window with native controls.",
            ),
        }
    }
}

// One WinRT op on one frame is sub-second measured; 30s is the hard ceiling.
const BLOCK_READY_DEADLINE: Duration = Duration::from_secs(30);

fn block_ready<F: std::future::Future>(future: F) -> Result<F::Output, OcrUnavailable> {
    use std::task::{Context, Poll, Waker};
    let waker = Waker::noop();
    let mut cx = Context::from_waker(waker);
    let mut fut = std::pin::pin!(future);
    let deadline = Instant::now() + BLOCK_READY_DEADLINE;
    loop {
        match fut.as_mut().poll(&mut cx) {
            Poll::Ready(v) => return Ok(v),
            Poll::Pending => {
                if crate::cancel::cancelled() {
                    return Err(OcrUnavailable::Failed(
                        "cancelled while waiting for the OCR engine".to_string(),
                    ));
                }
                if Instant::now() >= deadline {
                    return Err(OcrUnavailable::Failed(format!(
                        "OCR engine future did not complete within {:?}",
                        BLOCK_READY_DEADLINE
                    )));
                }
                std::thread::sleep(Duration::from_millis(1));
            }
        }
    }
}

fn r<T: std::fmt::Debug>(v: windows::core::Result<T>) -> Result<T, OcrUnavailable> {
    v.map_err(|e| OcrUnavailable::Failed(format!("{e:?}")))
}

/// OCR directly from a BGRA8 frame buffer (no PNG encode/decode).
pub fn ocr_bgra(bgra: &[u8], w: i32, h: i32) -> Result<Vec<Word>, OcrUnavailable> {
    use std::future::IntoFuture;
    use windows::Graphics::Imaging::{BitmapPixelFormat, SoftwareBitmap};
    use windows::Media::Ocr::OcrEngine;
    use windows::Storage::Streams::{DataWriter, InMemoryRandomAccessStream};
    use windows::Win32::System::Com::{CoInitializeEx, COINIT_MULTITHREADED};

    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
    }
    let langs = r(OcrEngine::AvailableRecognizerLanguages())?;
    if r(langs.Size())? == 0 {
        return Err(OcrUnavailable::NoLanguage);
    }
    OCR_ENGINE_COUNT.fetch_add(1, Ordering::Relaxed);
    let engine = r(OcrEngine::TryCreateFromUserProfileLanguages())?;
    let stream = r(InMemoryRandomAccessStream::new())?;
    let writer = r(DataWriter::CreateDataWriter(&stream))?;
    r(writer.WriteBytes(bgra))?;
    let buffer = r(writer.DetachBuffer())?;
    let bitmap = r(SoftwareBitmap::CreateCopyFromBuffer(
        &buffer,
        BitmapPixelFormat::Bgra8,
        w,
        h,
    ))?;
    let result = r(block_ready(
        r(engine.RecognizeAsync(&bitmap))?.into_future(),
    )?)?;
    let lines = r(result.Lines())?;
    let mut out = Vec::new();
    for i in 0..r(lines.Size())? {
        let line = r(lines.GetAt(i))?;
        let wrds = r(line.Words())?;
        for j in 0..r(wrds.Size())? {
            let word = r(wrds.GetAt(j))?;
            let rect = r(word.BoundingRect())?;
            if rect.Width <= 0.0 || rect.Height <= 0.0 {
                continue;
            }
            out.push(Word {
                text: r(word.Text())?.to_string_lossy(),
                x: rect.X,
                y: rect.Y,
                w: rect.Width,
                h: rect.Height,
            });
        }
    }
    Ok(out)
}
pub fn ocr_png(png: &[u8]) -> Result<Vec<Word>, OcrUnavailable> {
    use std::future::IntoFuture;
    use windows::Graphics::Imaging::BitmapDecoder;
    use windows::Media::Ocr::OcrEngine;
    use windows::Storage::Streams::{DataWriter, InMemoryRandomAccessStream};
    use windows::Win32::System::Com::{CoInitializeEx, COINIT_MULTITHREADED};

    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
    }
    let langs = r(OcrEngine::AvailableRecognizerLanguages())?;
    if r(langs.Size())? == 0 {
        return Err(OcrUnavailable::NoLanguage);
    }
    OCR_ENGINE_COUNT.fetch_add(1, Ordering::Relaxed);
    let engine = r(OcrEngine::TryCreateFromUserProfileLanguages())?;
    let stream = r(InMemoryRandomAccessStream::new())?;
    let writer = r(DataWriter::CreateDataWriter(&stream))?;
    r(writer.WriteBytes(png))?;
    r(block_ready(r(writer.StoreAsync())?.into_future())?)?;
    r(block_ready(r(writer.FlushAsync())?.into_future())?)?;
    r(stream.Seek(0))?;
    let decoder = r(block_ready(
        r(BitmapDecoder::CreateAsync(&stream))?.into_future(),
    )?)?;
    let bitmap = r(block_ready(
        r(decoder.GetSoftwareBitmapAsync())?.into_future(),
    )?)?;
    let result = r(block_ready(
        r(engine.RecognizeAsync(&bitmap))?.into_future(),
    )?)?;
    let lines = r(result.Lines())?;
    let mut out = Vec::new();
    for i in 0..r(lines.Size())? {
        let line = r(lines.GetAt(i))?;
        let wrds = r(line.Words())?;
        for j in 0..r(wrds.Size())? {
            let word = r(wrds.GetAt(j))?;
            let rect = r(word.BoundingRect())?;
            if rect.Width <= 0.0 || rect.Height <= 0.0 {
                continue;
            }
            out.push(Word {
                text: r(word.Text())?.to_string_lossy(),
                x: rect.X,
                y: rect.Y,
                w: rect.Width,
                h: rect.Height,
            });
        }
    }
    Ok(out)
}

fn rnd(v: f64) -> f64 {
    (v * 10.0).round() / 10.0
}

fn px(v: f64) -> Value {
    Value::from(rnd(v))
}

fn lum(img: &crate::cap::Img, x: i32, y: i32) -> u8 {
    if x < 0 || y < 0 || x >= img.w || y >= img.h {
        return 255;
    }
    let i = ((y as usize) * (img.w as usize) + (x as usize)) * 3;
    let rv = img.px[i] as u32;
    let g = img.px[i + 1] as u32;
    let b = img.px[i + 2] as u32;
    ((rv * 299 + g * 587 + b * 114) / 1000) as u8
}

/// C124: ink threshold derived from the image luminance
/// distribution (sampled mean + 0.5*sigma, banded), so dark-mode
/// and light-mode canvases split ink at their own midpoint.
pub fn derived_ink_threshold(img: &crate::cap::Img) -> u8 {
    let n = img.w as usize * img.h as usize;
    if n == 0 || img.px.len() < n * 3 {
        return 160;
    }
    let stride = (n / 16_384).max(1);
    let mut sum = 0f64;
    let mut cnt = 0f64;
    let mut i = 0usize;
    while i < n {
        sum += lum(
            img,
            (i % img.w.max(1) as usize) as i32,
            (i / img.w.max(1) as usize) as i32,
        ) as f64;
        cnt += 1.0;
        i += stride;
    }
    if cnt == 0.0 {
        return 160;
    }
    let mean = sum / cnt;
    let mut var = 0f64;
    let mut i = 0usize;
    while i < n {
        let v = lum(
            img,
            (i % img.w.max(1) as usize) as i32,
            (i / img.w.max(1) as usize) as i32,
        ) as f64;
        var += (v - mean) * (v - mean);
        i += stride;
    }
    let sigma = (var / cnt).sqrt();
    (mean + 0.5 * sigma).round().clamp(100.0, 210.0) as u8
}

fn ink_ratio(img: &crate::cap::Img, w: &Word, thr: u8) -> f64 {
    let (x0, y0) = (w.x.floor() as i32, w.y.floor() as i32);
    let (x1, y1) = ((w.x + w.w).ceil() as i32, (w.y + w.h).ceil() as i32);
    let mut dark = 0u64;
    let mut total = 0u64;
    for y in y0..y1 {
        for x in x0..x1 {
            if x >= 0 && y >= 0 && x < img.w && y < img.h {
                total += 1;
                if lum(img, x, y) < thr {
                    dark += 1;
                }
            }
        }
    }
    if total == 0 {
        0.0
    } else {
        dark as f64 / total as f64
    }
}

fn confidence(img: &crate::cap::Img, w: &Word, med_h: f64, thr: u8) -> (f64, f64) {
    let ink = ink_ratio(img, w, thr);
    let glyph = w.h as f64 / med_h.max(1.0);
    let width = ((w.w / w.h.max(1.0)).clamp(0.2, 2.0)) as f64;
    let v = (0.30 + 0.45 * ink + 0.15 * glyph.min(1.0) + 0.10 * width / 2.0).clamp(0.0, 1.0);
    (rnd(v), rnd(ink))
}

#[derive(Clone, Debug)]
pub struct LineGroup {
    pub indices: Vec<usize>,
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

pub fn group_lines(words: &[Word]) -> Vec<LineGroup> {
    let mut lines: Vec<LineGroup> = Vec::new();
    let mut sorted: Vec<(usize, &Word)> = words.iter().enumerate().collect();
    sorted.sort_by(|a, b| {
        a.1.y
            .partial_cmp(&b.1.y)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| {
                a.1.x
                    .partial_cmp(&b.1.x)
                    .unwrap_or(std::cmp::Ordering::Equal)
            })
    });
    for (idx, w) in sorted {
        if let Some(line) = lines.last_mut() {
            let overlap = (line.y + line.h - w.y as f64).min(w.y as f64 + w.h as f64 - line.y);
            if overlap > 0.5 * w.h.min(line.h as f32) as f64 {
                line.indices.push(idx);
                line.x = line.x.min(w.x as f64);
                line.y = line.y.min(w.y as f64);
                line.w = (line.x + line.w).max(w.x as f64 + w.w as f64) - line.x;
                line.h = (line.y + line.h).max(w.y as f64 + w.h as f64) - line.y;
                continue;
            }
        }
        lines.push(LineGroup {
            indices: vec![idx],
            x: w.x as f64,
            y: w.y as f64,
            w: w.w as f64,
            h: w.h as f64,
        });
    }
    lines
}

/// OCR→click grounding result: one hit, ambiguous hits with candidates, or no match.
#[derive(Clone, Debug)]
pub struct TextHit {
    pub text: String,
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
    pub cx: f64,
    pub cy: f64,
    pub exact: bool,
    pub line: usize,
}

#[derive(Debug)]
pub enum TextMatch {
    One(TextHit),
    Ambiguous(Vec<TextHit>),
    NotFound,
}

fn norm_text(s: &str) -> String {
    s.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

pub fn text_hit_json(h: &TextHit) -> Map<String, Value> {
    let mut m = Map::new();
    m.insert("text".to_string(), Value::from(h.text.clone()));
    m.insert("x".to_string(), px(h.x));
    m.insert("y".to_string(), px(h.y));
    m.insert("w".to_string(), px(h.w));
    m.insert("h".to_string(), px(h.h));
    m.insert("centre".to_string(), json!({"x": px(h.cx), "y": px(h.cy)}));
    m.insert("exact".to_string(), Value::from(h.exact));
    m.insert("line".to_string(), Value::from(h.line as i64));
    m
}

/// Find the word/line centre matching `needle` (case-insensitive substring,
/// exact-first). More than one hit is refused with candidates rather than
/// clicking an arbitrary match.
pub fn match_text(words: &[Word], needle: &str) -> TextMatch {
    let needle = norm_text(needle);
    if needle.is_empty() {
        return TextMatch::NotFound;
    }
    let mut spans: Vec<(String, [f64; 4], usize)> = Vec::new();
    for (li, line) in group_lines(words).iter().enumerate() {
        if line.indices.len() == 1 {
            let w = &words[line.indices[0]];
            spans.push((
                norm_text(&w.text),
                [w.x as f64, w.y as f64, w.w as f64, w.h as f64],
                li,
            ));
        } else {
            for &idx in &line.indices {
                let w = &words[idx];
                spans.push((
                    norm_text(&w.text),
                    [w.x as f64, w.y as f64, w.w as f64, w.h as f64],
                    li,
                ));
            }
            let line_text = line
                .indices
                .iter()
                .map(|&i| words[i].text.as_str())
                .collect::<Vec<_>>()
                .join(" ");
            spans.push((norm_text(&line_text), [line.x, line.y, line.w, line.h], li));
        }
    }
    let collect = |exact: bool| -> Vec<TextHit> {
        let mut hits: Vec<TextHit> = Vec::new();
        for (text, [x, y, w, h], line) in &spans {
            let hit = if exact {
                text == &needle
            } else {
                text.contains(&needle)
            };
            if !hit {
                continue;
            }
            let cx = x + w / 2.0;
            let cy = y + h / 2.0;
            let duplicate = hits.iter().any(|prev: &TextHit| {
                prev.text.eq_ignore_ascii_case(text)
                    && (prev.cx - cx).abs() < 0.5
                    && (prev.cy - cy).abs() < 0.5
            });
            if duplicate {
                continue;
            }
            hits.push(TextHit {
                text: text.clone(),
                x: *x,
                y: *y,
                w: *w,
                h: *h,
                cx,
                cy,
                exact,
                line: *line,
            });
        }
        hits
    };
    let exact = collect(true);
    let hits = if exact.is_empty() {
        collect(false)
    } else {
        exact
    };
    match hits.len() {
        1 => TextMatch::One(hits.into_iter().next().expect("one hit")),
        0 => TextMatch::NotFound,
        _ => TextMatch::Ambiguous(hits),
    }
}

fn median(mut v: Vec<f64>) -> f64 {
    if v.is_empty() {
        return 0.0;
    }
    v.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    v[v.len() / 2]
}

#[derive(Clone, Debug)]
pub struct FillEvidence {
    pub luma: u8,
    pub contrast: f64,
    pub rect: [f64; 4],
}

fn fill_behind(img: &crate::cap::Img, line: &LineGroup) -> Option<FillEvidence> {
    let pad = 6i32;
    let x0 = (line.x - pad as f64).floor() as i32;
    let y0 = (line.y - pad as f64).floor() as i32;
    let x1 = (line.x + line.w + pad as f64).ceil() as i32;
    let y1 = (line.y + line.h + pad as f64).ceil() as i32;
    if x0 < 1 || y0 < 1 || x1 >= img.w - 1 || y1 >= img.h - 1 {
        return None;
    }
    let samples = [
        ((x0 + x1) / 2, y0 + 1),
        ((x0 + x1) / 2, y1 - 1),
        (x0 + 1, (y0 + y1) / 2),
        (x1 - 1, (y0 + y1) / 2),
    ];
    let vals: Vec<u8> = samples.iter().map(|(x, y)| lum(img, *x, *y)).collect();
    let low = vals.iter().copied().min().unwrap_or(0) as f64;
    let spread = vals.iter().copied().max().unwrap_or(0) as f64 - low;
    let background = lum(img, 2, 2) as f64;
    let ink = lum(
        img,
        (line.x + line.w / 2.0) as i32,
        (line.y + line.h / 2.0) as i32,
    ) as f64;
    if (low - background).abs() < 15.0 || spread > 40.0 || low < ink + 60.0 {
        return None;
    }
    let mut rect = [
        f64::INFINITY,
        f64::INFINITY,
        f64::NEG_INFINITY,
        f64::NEG_INFINITY,
    ];
    let (sx0, sy0) = ((x0 - 40).max(0), (y0 - 40).max(0));
    let (sx1, sy1) = ((x1 + 40).min(img.w - 1), (y1 + 40).min(img.h - 1));
    for y in sy0..=sy1 {
        for x in sx0..=sx1 {
            if (lum(img, x, y) as f64 - low).abs() <= 20.0 {
                rect[0] = rect[0].min(x as f64);
                rect[1] = rect[1].min(y as f64);
                rect[2] = rect[2].max(x as f64 + 1.0);
                rect[3] = rect[3].max(y as f64 + 1.0);
            }
        }
    }
    if !rect[0].is_finite() || rect[2] - rect[0] < line.w || rect[3] - rect[1] < line.h {
        return None;
    }
    Some(FillEvidence {
        luma: low as u8,
        contrast: rnd(low - ink),
        rect,
    })
}

fn field_box(img: &crate::cap::Img, line: &LineGroup) -> Option<f64> {
    let y = (line.y + line.h / 2.0) as i32;
    let x0 = (line.x - 10.0) as i32;
    let x1 = (line.x + line.w + 10.0) as i32;
    if x0 < 0 || x1 >= img.w || y < 0 || y >= img.h {
        return None;
    }
    let left = lum(img, x0, y) as f64;
    let right = lum(img, x1 - 1, y) as f64;
    let (sum, n) = (x0 + 4..x1 - 4)
        .map(|x| lum(img, x, y) as f64)
        .fold((0.0, 0u64), |(s, c), v| (s + v, c + 1));
    let avg = if n == 0 { 0.0 } else { sum / n as f64 };
    if (avg - left).min(avg - right) >= 40.0 {
        Some(rnd(avg - left.min(right)))
    } else {
        None
    }
}

fn rect_item(m: &mut Map<String, Value>, r: [f64; 4], source: [i32; 4], scale: f64, dpi: u32) {
    let (x, y, w, h) = (r[0], r[1], r[2], r[3]);
    m.insert("x".to_string(), px(x));
    m.insert("y".to_string(), px(y));
    m.insert("w".to_string(), px(w));
    m.insert("h".to_string(), px(h));
    m.insert("sx".to_string(), px(source[0] as f64 + x / scale));
    m.insert("sy".to_string(), px(source[1] as f64 + y / scale));
    m.insert("sw".to_string(), px(w / scale));
    m.insert("sh".to_string(), px(h / scale));
    m.insert("dpi".to_string(), Value::from(dpi));
    m.insert("rect_space".to_string(), Value::from("client"));
    m.insert("screen_rect_space".to_string(), Value::from("screen"));
    if scale != 1.0 {
        m.insert("scaled".to_string(), Value::from(true));
        m.insert("scale_factor".to_string(), px(scale));
    }
}

fn image_region(
    img: &crate::cap::Img,
    lines: &[LineGroup],
    dpi: u32,
) -> Option<([f64; 4], f64, usize)> {
    let cell = if dpi >= 72 {
        ((16.0 * dpi as f64 / 96.0).round() as i32).clamp(8, 64)
    } else {
        16
    };
    let cell = cell.max(1);
    let mut rect = [
        f64::INFINITY,
        f64::INFINITY,
        f64::NEG_INFINITY,
        f64::NEG_INFINITY,
    ];
    let mut cells = 0usize;
    let mut max_var = 0.0f64;
    for cy in (0..img.h).step_by(cell as usize) {
        for cx in (0..img.w).step_by(cell as usize) {
            let x1 = (cx + cell).min(img.w);
            let y1 = (cy + cell).min(img.h);
            let covered = lines.iter().any(|l| {
                l.x < x1 as f64 && l.y < y1 as f64 && l.x + l.w > cx as f64 && l.y + l.h > cy as f64
            });
            if covered {
                continue;
            }
            let mut sum = 0u64;
            let mut sq = 0u64;
            let mut n = 0u64;
            for y in cy..y1 {
                for x in cx..x1 {
                    let v = lum(img, x, y) as u64;
                    sum += v;
                    sq += v * v;
                    n += 1;
                }
            }
            if n == 0 {
                continue;
            }
            let mean = sum as f64 / n as f64;
            let var = sq as f64 / n as f64 - mean * mean;
            if var > 900.0 {
                cells += 1;
                max_var = max_var.max(var);
                rect[0] = rect[0].min(cx as f64);
                rect[1] = rect[1].min(cy as f64);
                rect[2] = rect[2].max(x1 as f64);
                rect[3] = rect[3].max(y1 as f64);
            }
        }
    }
    if cells >= 4 && rect[0].is_finite() {
        Some((rect, rnd(max_var), cells))
    } else {
        None
    }
}

#[allow(clippy::too_many_arguments)]
fn rect_item8(
    m: &mut Map<String, Value>,
    x: f64,
    y: f64,
    w: f64,
    h: f64,
    source: [i32; 4],
    scale: f64,
    dpi: u32,
) {
    rect_item(m, [x, y, w, h], source, scale, dpi);
}

pub struct PerceptionInput<'a> {
    pub img: &'a crate::cap::Img,
    pub source: [i32; 4],
    pub dpi: u32,
    pub scale: f64,
    pub words: &'a [Word],
    pub capture_ms: u128,
    pub ocr_ms: u128,
}

pub fn perceive(input: &PerceptionInput<'_>) -> Map<String, Value> {
    let started = Instant::now();
    let mut o = Map::new();
    o.insert("ok".to_string(), Value::from(true));
    let lines = group_lines(input.words);
    let heights: Vec<f64> = lines.iter().map(|l| l.h).collect();
    let med_h = median(heights);
    let ink_thr = derived_ink_threshold(input.img);

    let mut text = Vec::new();
    let mut line_items = Vec::new();
    let mut layout = Vec::new();
    let mut blocks: Vec<Map<String, Value>> = Vec::new();

    for (li, line) in lines.iter().enumerate() {
        let mut words_for_line = Vec::new();
        let mut conf_sum = 0.0;
        let mut ink_sum = 0.0;
        for &idx in &line.indices {
            let (c, k) = confidence(input.img, &input.words[idx], med_h, ink_thr);
            conf_sum += c;
            ink_sum += k;
        }
        let n = line.indices.len().max(1) as f64;
        let conf = rnd(conf_sum / n);
        let ink = rnd(ink_sum / n);
        for &idx in &line.indices {
            let w = &input.words[idx];
            let (c, k) = confidence(input.img, w, med_h, ink_thr);
            let mut t = Map::new();
            t.insert("text".to_string(), Value::from(w.text.clone()));
            rect_item8(
                &mut t,
                w.x as f64,
                w.y as f64,
                w.w as f64,
                w.h as f64,
                input.source,
                input.scale,
                input.dpi,
            );
            t.insert("centre".to_string(), json!({"x": px(w.x as f64 + w.w as f64 / 2.0), "y": px(w.y as f64 + w.h as f64 / 2.0)}));
            t.insert("confidence".to_string(), px(c));
            t.insert(
                "confidence_basis".to_string(),
                Value::from("heuristic:ink_density_and_glyph_height"),
            );
            t.insert("evidence".to_string(), json!({"ink_ratio": px(k), "glyph_h_px": px(w.h as f64), "word_w_px": px(w.w as f64)}));
            t.insert("line".to_string(), Value::from(li as i64));
            t.insert("z".to_string(), Value::Null);
            t.insert(
                "z_reason".to_string(),
                Value::from("paint_order_not_observable_from_flat_frame"),
            );
            words_for_line.push(t);
        }
        let line_text = line
            .indices
            .iter()
            .map(|&i| input.words[i].text.as_str())
            .collect::<Vec<_>>()
            .join(" ");
        let mut li_obj = Map::new();
        li_obj.insert("text".to_string(), Value::from(line_text.clone()));
        rect_item8(
            &mut li_obj,
            line.x,
            line.y,
            line.w,
            line.h,
            input.source,
            input.scale,
            input.dpi,
        );
        li_obj.insert(
            "words".to_string(),
            Value::from(
                line.indices
                    .iter()
                    .map(|&i| Value::from(i as i64))
                    .collect::<Vec<_>>(),
            ),
        );
        li_obj.insert("confidence".to_string(), px(conf));
        li_obj.insert(
            "confidence_basis".to_string(),
            Value::from("heuristic:mean_word_ink"),
        );
        li_obj.insert(
            "evidence".to_string(),
            json!({"ink_ratio": px(ink), "glyph_h_px": px(line.h), "median_glyph_h_px": px(med_h)}),
        );
        li_obj.insert("z".to_string(), Value::Null);
        li_obj.insert(
            "z_reason".to_string(),
            Value::from("paint_order_not_observable_from_flat_frame"),
        );

        let mut class = "body_line";
        let mut evidence = json!({"rule": "glyph_height_at_median", "glyph_h_px": px(line.h), "median_glyph_h_px": px(med_h)});
        if med_h > 0.0 && line.h >= med_h * 1.35 && line_text.split_whitespace().count() <= 8 {
            class = "heading";
            evidence = json!({"rule": "glyph_height_ge_1.35x_median", "glyph_h_px": px(line.h), "median_glyph_h_px": px(med_h), "word_count": line_text.split_whitespace().count()});
        }
        let mut z = Value::Null;
        let mut z_reason = "paint_order_not_observable_from_flat_frame";
        if let Some(fill) = fill_behind(input.img, line) {
            class = "button";
            evidence = json!({"rule": "text_inside_filled_rounded_rect", "fill_luma": fill.luma, "ink_contrast": fill.contrast, "fill_rect_client": json!(fill.rect.map(px)), "line_text": line_text.clone()});
            z = Value::from(1);
            z_reason = "ink_above_filled_button_background";
        } else if let Some(contrast) = field_box(input.img, line) {
            class = "field";
            evidence =
                json!({"rule": "bounded_box_with_caret_or_empty_field", "contrast": contrast});
        }
        li_obj.insert("class".to_string(), Value::from(class));
        li_obj.insert("evidence".to_string(), evidence.clone());
        let mut region = Map::new();
        region.insert("class".to_string(), Value::from(class));
        region.insert("text".to_string(), Value::from(line_text.clone()));
        region.insert("line".to_string(), Value::from(li as i64));
        if class == "button" {
            let fr = fill_behind(input.img, line)
                .map(|f| f.rect)
                .unwrap_or([line.x, line.y, line.w, line.h]);
            rect_item8(
                &mut region,
                fr[0],
                fr[1],
                fr[2] - fr[0],
                fr[3] - fr[1],
                input.source,
                input.scale,
                input.dpi,
            );
        } else {
            rect_item8(
                &mut region,
                line.x,
                line.y,
                line.w,
                line.h,
                input.source,
                input.scale,
                input.dpi,
            );
        }
        region.insert("evidence".to_string(), evidence);
        region.insert("z".to_string(), z.clone());
        region.insert("z_reason".to_string(), Value::from(z_reason));
        layout.push(region);
        line_items.push(li_obj);
        text.extend(words_for_line);
    }

    for region in layout.clone() {
        if region.get("class").and_then(Value::as_str) != Some("button") {
            continue;
        }
        let mut bg = Map::new();
        bg.insert("class".to_string(), Value::from("button_background"));
        bg.insert("text".to_string(), Value::Null);
        if let Some(r) = region
            .get("evidence")
            .and_then(|e| e.get("fill_rect_client"))
            .and_then(Value::as_array)
        {
            let f: Vec<f64> = r.iter().map(|v| v.as_f64().unwrap_or(0.0)).collect();
            if f.len() == 4 {
                rect_item8(
                    &mut bg,
                    f[0],
                    f[1],
                    f[2],
                    f[3],
                    input.source,
                    input.scale,
                    input.dpi,
                );
            }
        }
        bg.insert(
            "evidence".to_string(),
            region.get("evidence").cloned().unwrap_or(Value::Null),
        );
        bg.insert("z".to_string(), Value::from(0));
        bg.insert(
            "z_reason".to_string(),
            Value::from("filled_background_below_ink"),
        );
        bg.insert(
            "line".to_string(),
            region.get("line").cloned().unwrap_or(Value::Null),
        );
        layout.push(bg);
    }
    if let Some((rect, var, cells)) = image_region(input.img, &lines, input.dpi) {
        let mut region = Map::new();
        region.insert("class".to_string(), Value::from("image"));
        region.insert("text".to_string(), Value::Null);
        rect_item8(
            &mut region,
            rect[0],
            rect[1],
            rect[2] - rect[0],
            rect[3] - rect[1],
            input.source,
            input.scale,
            input.dpi,
        );
        region.insert(
            "evidence".to_string(),
            json!({"rule": "high_luma_variance_without_text", "max_variance": var, "cells": cells, "cell_px": 16, "note": "adjacent cells merged into one bounding region"}),
        );
        region.insert("z".to_string(), Value::Null);
        region.insert(
            "z_reason".to_string(),
            Value::from("paint_order_not_observable_from_flat_frame"),
        );
        layout.push(region);
    }

    if lines.len() >= 3 {
        let first_x = lines[0].x;
        let xs_close = lines.iter().all(|l| (l.x - first_x).abs() <= 2.0);
        let pitches: Vec<f64> = lines.windows(2).map(|p| p[1].y - p[0].y).collect();
        let med_pitch = median(pitches.clone());
        let uniform = med_pitch > 0.0
            && pitches.iter().all(|p| (p - med_pitch).abs() <= 2.0)
            && med_h > 0.0
            && med_pitch <= med_h * 3.0;
        if xs_close && uniform {
            for (li, line) in lines.iter().enumerate() {
                if let Some(region) = layout.get_mut(li) {
                    if region.get("class").and_then(Value::as_str) == Some("body_line") {
                        region.insert("class".to_string(), Value::from("list_row"));
                        region.insert("evidence".to_string(), json!({"rule": "rows_with_uniform_pitch", "pitch_px": px(med_pitch), "count": lines.len(), "x_px": px(line.x)}));
                    }
                }
                if let Some(item) = line_items.get_mut(li) {
                    if item.get("class").and_then(Value::as_str) == Some("body_line") {
                        item.insert("class".to_string(), Value::from("list_row"));
                        item.insert("evidence".to_string(), json!({"rule": "rows_with_uniform_pitch", "pitch_px": px(med_pitch), "count": lines.len()}));
                    }
                }
            }
        }
    }

    let mut block_idx = 0usize;
    let mut prev_bottom = f64::NEG_INFINITY;
    for (li, line) in lines.iter().enumerate() {
        if prev_bottom.is_finite() && line.y - prev_bottom > med_h * 2.0 {
            block_idx += 1;
        }
        if block_idx >= blocks.len() {
            let mut b = Map::new();
            b.insert("index".to_string(), Value::from(block_idx as i64));
            b.insert("lines".to_string(), Value::from(Vec::<i64>::new()));
            b.insert("text".to_string(), Value::from(String::new()));
            rect_item8(
                &mut b,
                line.x,
                line.y,
                line.w,
                line.h,
                input.source,
                input.scale,
                input.dpi,
            );
            blocks.push(b);
        }
        let b = &mut blocks[block_idx];
        b.get_mut("lines")
            .and_then(Value::as_array_mut)
            .unwrap()
            .push(Value::from(li as i64));
        let joined = format!(
            "{} {}",
            b.get("text").and_then(Value::as_str).unwrap_or(""),
            line_items[li]
                .get("text")
                .and_then(Value::as_str)
                .unwrap_or("")
        );
        b.insert("text".to_string(), Value::from(joined.trim().to_string()));
        let bx = b
            .get("x")
            .and_then(Value::as_f64)
            .unwrap_or(line.x)
            .min(line.x);
        let by = b
            .get("y")
            .and_then(Value::as_f64)
            .unwrap_or(line.y)
            .min(line.y);
        let br = b.get("x").and_then(Value::as_f64).unwrap_or(line.x)
            + b.get("w").and_then(Value::as_f64).unwrap_or(line.w);
        let bb = b.get("y").and_then(Value::as_f64).unwrap_or(line.y)
            + b.get("h").and_then(Value::as_f64).unwrap_or(line.h);
        rect_item8(
            b,
            bx,
            by,
            br - bx,
            bb - by,
            input.source,
            input.scale,
            input.dpi,
        );
        if let Some(obj) = line_items.get_mut(li) {
            obj.insert("block".to_string(), Value::from(block_idx as i64));
        }
        prev_bottom = line.y + line.h;
    }

    let layout_len = layout.len();
    o.insert("text".to_string(), Value::from(text));
    o.insert("lines".to_string(), Value::from(line_items));
    o.insert("blocks".to_string(), Value::from(blocks));
    o.insert("layout".to_string(), Value::from(layout));
    o.insert(
        "dimensions".to_string(),
        json!({
            "unit": "px",
            "client": json!([input.img.w, input.img.h]),
            "screen": json!([input.source[2], input.source[3]]),
            "dpi": input.dpi,
            "z_order": "paint_order",
            "note": "x/y/w/h are client pixels; sx/sy/sw/sh are the same rect in screen pixels"
        }),
    );
    o.insert(
        "precision".to_string(),
        json!({
            "pixel_grid": "client_px",
            "source": json!(input.source),
            "image": json!([input.img.w, input.img.h]),
            "dpi": input.dpi,
            "scale": px(input.scale),
            "scaled": input.scale != 1.0,
            "clamped": false,
            "mapping": "screen = source.xy + round(client / scale)"
        }),
    );
    o.insert(
        "timings".to_string(),
        json!({
            "capture_ms": input.capture_ms,
            "ocr_ms": input.ocr_ms,
            "perceive_ms": started.elapsed().as_millis(),
            "words": input.words.len(),
            "lines": lines.len(),
            "blocks": block_idx + 1,
            "regions": layout_len
        }),
    );
    o
}

pub const FIXTURE_WORDS: [&str; 30] = [
    "window",
    "canvas",
    "button",
    "field",
    "layout",
    "pixel",
    "screen",
    "center",
    "confidence",
    "region",
    "heading",
    "body",
    "image",
    "list",
    "row",
    "click",
    "target",
    "focus",
    "capture",
    "vision",
    "text",
    "glyph",
    "ink",
    "edge",
    "frame",
    "rect",
    "space",
    "scale",
    "dpi",
    "zorder",
];

pub struct Fixture {
    pub img: crate::cap::Img,
    pub strings: Vec<String>,
    pub button_rect: [i32; 4],
    pub plain_text: String,
    pub png: Vec<u8>,
}

pub fn render_fixture() -> Result<Fixture, String> {
    use windows_sys::Win32::Foundation::RECT;
    use windows_sys::Win32::Graphics::Gdi::{
        CreateCompatibleBitmap, CreateCompatibleDC, CreateFontW, CreateSolidBrush, DeleteDC,
        DeleteObject, FillRect, GetDC, GetDIBits, ReleaseDC, RoundRect, SelectObject, SetBkMode,
        SetTextColor, BITMAPINFO, BITMAPINFOHEADER, DIB_RGB_COLORS, TRANSPARENT,
    };
    const W: i32 = 900;
    const H: i32 = 900;
    let words = FIXTURE_WORDS;
    unsafe {
        let sdc = GetDC(std::ptr::null_mut());
        if sdc.is_null() {
            return Err("GetDC(NULL) failed".to_string());
        }
        let memdc = CreateCompatibleDC(sdc);
        if memdc.is_null() {
            ReleaseDC(std::ptr::null_mut(), sdc);
            return Err("CreateCompatibleDC failed".to_string());
        }
        let bmp = CreateCompatibleBitmap(sdc, W, H);
        if bmp.is_null() {
            DeleteDC(memdc);
            ReleaseDC(std::ptr::null_mut(), sdc);
            return Err("CreateCompatibleBitmap failed".to_string());
        }
        let old_bmp = SelectObject(memdc, bmp);
        let white = CreateSolidBrush(0x00FF_FFFF);
        let full = RECT {
            left: 0,
            top: 0,
            right: W,
            bottom: H,
        };
        FillRect(memdc, &full, white);
        let gray = CreateSolidBrush(0x00E8_E8E8);
        RoundRect(memdc, 40, 820, 220, 872, 16, 16);
        let inner = RECT {
            left: 48,
            top: 828,
            right: 212,
            bottom: 864,
        };
        FillRect(memdc, &inner, gray);
        SetBkMode(memdc, TRANSPARENT as i32);
        SetTextColor(memdc, 0x0000_0000);
        let font = CreateFontW(-24, 0, 0, 0, 400, 0, 0, 0, 1, 0, 0, 0, 0, std::ptr::null());
        let old_font = SelectObject(memdc, font);
        for (i, word) in words.iter().enumerate() {
            let row = i / 2;
            let col = i % 2;
            let x = if col == 0 { 30 } else { 470 };
            let y = 30 + row as i32 * 50;
            let wide: Vec<u16> = word.encode_utf16().collect();
            windows_sys::Win32::Graphics::Gdi::TextOutW(
                memdc,
                x,
                y,
                wide.as_ptr(),
                wide.len() as i32,
            );
        }
        let save: Vec<u16> = "Save".encode_utf16().collect();
        windows_sys::Win32::Graphics::Gdi::TextOutW(
            memdc,
            96,
            832,
            save.as_ptr(),
            save.len() as i32,
        );
        let plain = "plain text no button";
        let pw: Vec<u16> = plain.encode_utf16().collect();
        windows_sys::Win32::Graphics::Gdi::TextOutW(memdc, 480, 760, pw.as_ptr(), pw.len() as i32);

        let mut bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: W,
                biHeight: -H,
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
        let mut buf = vec![0u8; (W as usize) * (H as usize) * 4];
        let lines = GetDIBits(
            memdc,
            bmp,
            0,
            H as u32,
            buf.as_mut_ptr() as *mut _,
            &mut bmi,
            DIB_RGB_COLORS,
        );
        let img = if lines != H {
            Err(format!("GetDIBits returned {lines}/{H} lines"))
        } else {
            let n = (W as usize) * (H as usize);
            let mut px = vec![0u8; n * 3];
            for i in 0..n {
                px[3 * i] = buf[4 * i + 2];
                px[3 * i + 1] = buf[4 * i + 1];
                px[3 * i + 2] = buf[4 * i];
            }
            Ok(crate::cap::Img { w: W, h: H, px })
        };
        SelectObject(memdc, old_font);
        DeleteObject(font);
        SelectObject(memdc, old_bmp);
        DeleteObject(gray);
        DeleteObject(white);
        DeleteObject(bmp);
        DeleteDC(memdc);
        ReleaseDC(std::ptr::null_mut(), sdc);
        let img = img?;
        let png = crate::cap::encode_png(&img)?;
        Ok(Fixture {
            img,
            strings: words.iter().map(|w| w.to_string()).collect(),
            button_rect: [40, 820, 180, 52],
            plain_text: plain.to_string(),
            png,
        })
    }
}

static CLASS_ATOM: std::sync::OnceLock<u16> = std::sync::OnceLock::new();

static CANVAS_CLICKS: std::sync::OnceLock<
    std::sync::Mutex<std::collections::HashMap<i64, (i32, i32)>>,
> = std::sync::OnceLock::new();
static CANVAS_CLICK_COUNTS: std::sync::OnceLock<
    std::sync::Mutex<std::collections::HashMap<i64, u64>>,
> = std::sync::OnceLock::new();

fn canvas_clicks() -> &'static std::sync::Mutex<std::collections::HashMap<i64, (i32, i32)>> {
    CANVAS_CLICKS.get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()))
}

fn canvas_click_counts() -> &'static std::sync::Mutex<std::collections::HashMap<i64, u64>> {
    CANVAS_CLICK_COUNTS.get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()))
}

fn canvas_record_click(hwnd: i64, x: i32, y: i32) {
    if let Ok(mut m) = canvas_clicks().lock() {
        m.insert(hwnd, (x, y));
    }
    if let Ok(mut m) = canvas_click_counts().lock() {
        *m.entry(hwnd).or_insert(0) += 1;
    }
}

fn canvas_last_click_for(hwnd: i64) -> Option<(i32, i32)> {
    canvas_clicks().lock().ok()?.get(&hwnd).copied()
}

fn canvas_click_count_for(hwnd: i64) -> u64 {
    canvas_click_counts()
        .lock()
        .ok()
        .and_then(|m| m.get(&hwnd).copied())
        .unwrap_or(0)
}

fn canvas_clear_clicks(hwnd: i64) {
    if let Ok(mut m) = canvas_clicks().lock() {
        m.remove(&hwnd);
    }
    if let Ok(mut m) = canvas_click_counts().lock() {
        m.remove(&hwnd);
    }
}

unsafe extern "system" fn canvas_proc(
    hwnd: windows_sys::Win32::Foundation::HWND,
    msg: u32,
    wp: windows_sys::Win32::Foundation::WPARAM,
    lp: windows_sys::Win32::Foundation::LPARAM,
) -> windows_sys::Win32::Foundation::LRESULT {
    use windows_sys::Win32::Graphics::Gdi::{
        BeginPaint, CreateSolidBrush, DeleteObject, EndPaint, FillRect, InvalidateRect, PAINTSTRUCT,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        DefWindowProcW, DestroyWindow, PostQuitMessage, WM_CLOSE, WM_LBUTTONDOWN, WM_PAINT,
    };
    if msg == WM_CLOSE {
        DestroyWindow(hwnd);
        PostQuitMessage(0);
        return 0;
    }
    if msg == WM_LBUTTONDOWN {
        let x = (lp as u16 as i16) as i32;
        let y = ((lp >> 16) as u16 as i16) as i32;
        canvas_record_click(hwnd as isize as i64, x, y);
        InvalidateRect(hwnd, std::ptr::null(), 1);
        return 0;
    }
    if msg == WM_PAINT {
        let mut ps: PAINTSTRUCT = std::mem::zeroed();
        let hdc = BeginPaint(hwnd, &mut ps);
        paint_canvas(hdc);
        if let Some((cx, cy)) = canvas_last_click_for(hwnd as isize as i64) {
            let brush = CreateSolidBrush(0x0000_00FF);
            FillRect(
                hdc,
                &windows_sys::Win32::Foundation::RECT {
                    left: cx - 4,
                    top: cy - 4,
                    right: cx + 4,
                    bottom: cy + 4,
                },
                brush,
            );
            DeleteObject(brush);
        }
        EndPaint(hwnd, &ps);
        return 0;
    }
    DefWindowProcW(hwnd, msg, wp, lp)
}

fn paint_canvas(hdc: windows_sys::Win32::Graphics::Gdi::HDC) {
    use windows_sys::Win32::Foundation::RECT;
    use windows_sys::Win32::Graphics::Gdi::{
        CreateFontW, CreateSolidBrush, DeleteObject, FillRect, RoundRect, SelectObject, SetBkMode,
        SetTextColor, TextOutW, TRANSPARENT,
    };
    unsafe {
        let full = RECT {
            left: 0,
            top: 0,
            right: 900,
            bottom: 900,
        };
        let white = CreateSolidBrush(0x00FF_FFFF);
        FillRect(hdc, &full, white);
        let gray = CreateSolidBrush(0x00E8_E8E8);
        RoundRect(hdc, 40, 820, 220, 872, 16, 16);
        let inner = RECT {
            left: 48,
            top: 828,
            right: 212,
            bottom: 864,
        };
        FillRect(hdc, &inner, gray);
        SetBkMode(hdc, TRANSPARENT as i32);
        SetTextColor(hdc, 0x0000_0000);
        let font = CreateFontW(-24, 0, 0, 0, 400, 0, 0, 0, 1, 0, 0, 0, 0, std::ptr::null());
        let old = SelectObject(hdc, font);
        for (i, word) in FIXTURE_WORDS.iter().enumerate() {
            let x = if i % 2 == 0 { 30 } else { 470 };
            let y = 30 + (i / 2) as i32 * 50;
            let wide: Vec<u16> = word.encode_utf16().collect();
            TextOutW(hdc, x, y, wide.as_ptr(), wide.len() as i32);
        }
        for (text, x, y) in [("Save", 96i32, 832i32), ("plain text no button", 480, 760)] {
            let wide: Vec<u16> = text.encode_utf16().collect();
            TextOutW(hdc, x, y, wide.as_ptr(), wide.len() as i32);
        }
        SelectObject(hdc, old);
        DeleteObject(font);
        DeleteObject(gray);
        DeleteObject(white);
    }
}

static CANVAS_OPEN_SERIAL: std::sync::OnceLock<std::sync::Mutex<()>> = std::sync::OnceLock::new();

pub struct CanvasWindow {
    pub hwnd: i64,
    thread: Option<std::thread::JoinHandle<()>>,
    _serial: std::sync::MutexGuard<'static, ()>,
}

impl CanvasWindow {
    pub fn open() -> Result<Self, String> {
        let serial = CANVAS_OPEN_SERIAL
            .get_or_init(|| std::sync::Mutex::new(()))
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
        use windows_sys::Win32::UI::WindowsAndMessaging::{
            CreateWindowExW, DispatchMessageW, GetMessageW, RegisterClassW, SetWindowPos,
            ShowWindow, TranslateMessage, HWND_TOPMOST, MSG, SWP_NOACTIVATE, SWP_NOMOVE,
            SWP_NOSIZE, SW_SHOWNOACTIVATE, WNDCLASSW, WS_POPUP, WS_VISIBLE,
        };
        let (tx, rx) = std::sync::mpsc::channel::<Result<i64, String>>();
        let thread = std::thread::spawn(move || unsafe {
            let atom = *CLASS_ATOM.get_or_init(|| {
                let class_name: Vec<u16> = "HandCanvasFixture\0".encode_utf16().collect();
                let mut wc: WNDCLASSW = std::mem::zeroed();
                wc.lpfnWndProc = Some(canvas_proc);
                wc.hInstance = GetModuleHandleW(std::ptr::null());
                wc.lpszClassName = class_name.as_ptr();
                RegisterClassW(&wc)
            });
            if atom == 0 {
                let _ = tx.send(Err("RegisterClassW failed".to_string()));
                return;
            }
            let title: Vec<u16> = "hand canvas fixture\0".encode_utf16().collect();
            let hwnd = CreateWindowExW(
                0,
                atom as usize as *const u16,
                title.as_ptr(),
                WS_POPUP | WS_VISIBLE,
                100,
                100,
                900,
                900,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                GetModuleHandleW(std::ptr::null()),
                std::ptr::null(),
            );
            if hwnd.is_null() {
                let _ = tx.send(Err("CreateWindowExW failed".to_string()));
                return;
            }
            ShowWindow(hwnd, SW_SHOWNOACTIVATE);
            SetWindowPos(
                hwnd,
                HWND_TOPMOST,
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
            );
            let hdc = windows_sys::Win32::Graphics::Gdi::GetDC(hwnd);
            if !hdc.is_null() {
                paint_canvas(hdc);
                windows_sys::Win32::Graphics::Gdi::ReleaseDC(hwnd, hdc);
            }
            let _ = tx.send(Ok(hwnd as i64));
            let mut msg: MSG = std::mem::zeroed();
            while GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) > 0 {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        });
        let hwnd = rx
            .recv()
            .map_err(|e| format!("fixture window thread died: {e}"))??;
        canvas_clear_clicks(hwnd);
        Ok(Self {
            hwnd,
            thread: Some(thread),
            _serial: serial,
        })
    }

    pub fn minimize(&self) {
        unsafe {
            windows_sys::Win32::UI::WindowsAndMessaging::ShowWindow(
                self.hwnd as windows_sys::Win32::Foundation::HWND,
                windows_sys::Win32::UI::WindowsAndMessaging::SW_MINIMIZE,
            );
        }
    }

    /// Last posted LBUTTONDOWN client point recorded for this window (#4).
    pub fn last_click(&self) -> Option<(i32, i32)> {
        canvas_last_click_for(self.hwnd)
    }

    /// Posted LBUTTONDOWN count recorded for this window (#4).
    pub fn click_count(&self) -> u64 {
        canvas_click_count_for(self.hwnd)
    }

    pub fn restore(&self) {
        unsafe {
            windows_sys::Win32::UI::WindowsAndMessaging::ShowWindow(
                self.hwnd as windows_sys::Win32::Foundation::HWND,
                windows_sys::Win32::UI::WindowsAndMessaging::SW_RESTORE,
            );
        }
    }
}

impl Drop for CanvasWindow {
    fn drop(&mut self) {
        unsafe {
            windows_sys::Win32::UI::WindowsAndMessaging::PostMessageW(
                self.hwnd as windows_sys::Win32::Foundation::HWND,
                windows_sys::Win32::UI::WindowsAndMessaging::WM_CLOSE,
                0,
                0,
            );
        }
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn w(text: &str, x: f32, y: f32, word_w: f32, h: f32) -> Word {
        Word {
            text: text.to_string(),
            x,
            y,
            w: word_w,
            h,
        }
    }

    #[test]
    fn match_text_prefers_exact_case_insensitive_and_refuses_ambiguity() {
        let words = vec![
            w("OK", 10.0, 20.0, 20.0, 12.0),
            w("Cancel", 60.0, 60.0, 40.0, 12.0),
            w("OK", 10.0, 100.0, 20.0, 12.0),
        ];
        match match_text(&words, "ok") {
            TextMatch::Ambiguous(hits) => assert_eq!(hits.len(), 2),
            other => panic!("expected ambiguity, got {other:?}"),
        }
        match match_text(&words, "can") {
            TextMatch::One(hit) => {
                assert!(!hit.exact);
                assert_eq!((hit.cx, hit.cy), (80.0, 66.0));
            }
            other => panic!("expected one substring hit, got {other:?}"),
        }
        match match_text(&words, "missing") {
            TextMatch::NotFound => {}
            other => panic!("expected no match, got {other:?}"),
        }
        let unique = vec![
            w("Save", 5.0, 7.0, 30.0, 10.0),
            w("Cancel", 50.0, 7.0, 40.0, 10.0),
        ];
        match match_text(&unique, "SAVE") {
            TextMatch::One(hit) => {
                assert!(hit.exact);
                assert_eq!((hit.cx, hit.cy), (20.0, 12.0));
            }
            other => panic!("expected one exact hit, got {other:?}"),
        }
    }

    #[test]
    fn ocr_refusal_carries_one_cause_and_one_next_action() {
        let f = match render_fixture() {
            Ok(v) => v,
            Err(e) => {
                println!("SKIP fixture unavailable: {e}");
                return;
            }
        };
        match ocr_png(&f.png) {
            Ok(w) => println!(
                "OCR_AVAILABLE words={} (refusal path not exercised)",
                w.len()
            ),
            Err(u) => {
                let (code, cause, next) = u.cause_and_next();
                println!("OCR_REFUSAL code={code} cause={cause} next={next}");
                assert_eq!(code, "ocr_unavailable");
                assert!(cause.ends_with('.') && !cause.contains('\n'));
                assert!(next.starts_with("Install ") || next.starts_with("Retry "));
            }
        }
    }

    #[test]
    fn lines_group_by_baseline_not_by_input_order() {
        let words = vec![
            w("b", 40.0, 10.0, 8.0, 12.0),
            w("a", 10.0, 10.0, 8.0, 12.0),
            w("c", 10.0, 40.0, 8.0, 12.0),
        ];
        let lines = group_lines(&words);
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0].indices, vec![1, 0]);
        assert_eq!(lines[1].indices, vec![2]);
    }

    #[test]
    fn z_is_null_with_a_reason_when_paint_order_is_not_observable() {
        let img = crate::cap::Img {
            w: 100,
            h: 100,
            px: vec![255; 100 * 100 * 3],
        };
        let words = vec![w("plain", 10.0, 10.0, 30.0, 12.0)];
        let o = perceive(&PerceptionInput {
            img: &img,
            source: [5, 7, 100, 100],
            dpi: 96,
            scale: 1.0,
            words: &words,
            capture_ms: 1,
            ocr_ms: 2,
        });
        let item = &o["text"][0];
        assert!(item["z"].is_null());
        assert_eq!(
            item["z_reason"].as_str(),
            Some("paint_order_not_observable_from_flat_frame")
        );
        assert_eq!(item["x"].as_f64(), Some(10.0));
        assert_eq!(item["sx"].as_f64(), Some(15.0));
        assert_eq!(item["dpi"].as_u64(), Some(96));
    }

    #[test]
    fn scaled_coordinates_are_marked() {
        let img = crate::cap::Img {
            w: 50,
            h: 50,
            px: vec![255; 50 * 50 * 3],
        };
        let words = vec![w("x", 10.0, 10.0, 8.0, 12.0)];
        let o = perceive(&PerceptionInput {
            img: &img,
            source: [0, 0, 100, 100],
            dpi: 192,
            scale: 2.0,
            words: &words,
            capture_ms: 0,
            ocr_ms: 0,
        });
        assert_eq!(o["precision"]["scaled"].as_bool(), Some(true));
        assert_eq!(o["text"][0]["scaled"].as_bool(), Some(true));
        assert_eq!(o["text"][0]["sx"].as_f64(), Some(5.0));
    }

    #[test]
    fn fixture_button_gets_evidence_and_a_background_z_layer() {
        let f = match render_fixture() {
            Ok(v) => v,
            Err(e) => {
                println!("SKIP fixture: {e}");
                return;
            }
        };
        let words = vec![
            w("Save", 96.0, 832.0, 60.0, 22.0),
            w("plain", 480.0, 760.0, 120.0, 20.0),
        ];
        let o = perceive(&PerceptionInput {
            img: &f.img,
            source: [0, 0, 900, 900],
            dpi: 96,
            scale: 1.0,
            words: &words,
            capture_ms: 0,
            ocr_ms: 0,
        });
        let regions = o["layout"].as_array().unwrap();
        let btn = regions
            .iter()
            .find(|r| r["class"] == "button")
            .expect("a filled button");
        assert_eq!(
            btn["evidence"]["rule"].as_str(),
            Some("text_inside_filled_rounded_rect")
        );
        assert_eq!(btn["z"].as_i64(), Some(1));
        let bg = regions
            .iter()
            .find(|r| r["class"] == "button_background")
            .expect("z=0 background");
        assert_eq!(bg["z"].as_i64(), Some(0));
        assert!(regions
            .iter()
            .all(|r| r["text"].as_str() != Some("plain") || r["class"] != "button"));
    }

    #[test]
    fn image_class_requires_variance_and_no_overlapping_text() {
        let mut img = crate::cap::Img {
            w: 64,
            h: 64,
            px: vec![255; 64 * 64 * 3],
        };
        for y in 16..48 {
            for x in 16..48 {
                let v = if (x + y) % 2 == 0 { 0u8 } else { 255u8 };
                let i = (y * 64 + x) * 3;
                img.px[i] = v;
                img.px[i + 1] = v;
                img.px[i + 2] = v;
            }
        }
        let o = perceive(&PerceptionInput {
            img: &img,
            source: [0, 0, 64, 64],
            dpi: 96,
            scale: 1.0,
            words: &[],
            capture_ms: 0,
            ocr_ms: 0,
        });
        let img_region = o["layout"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["class"] == "image")
            .expect("an image region");
        assert_eq!(
            img_region["evidence"]["rule"].as_str(),
            Some("high_luma_variance_without_text")
        );
        assert!(
            img_region["evidence"]["max_variance"]
                .as_f64()
                .unwrap_or(0.0)
                > 900.0
        );
    }

    #[test]
    fn repeated_perception_is_byte_identical() {
        let img = crate::cap::Img {
            w: 80,
            h: 80,
            px: vec![255; 80 * 80 * 3],
        };
        let words = vec![
            w("stable", 10.0, 10.0, 30.0, 12.0),
            w("rects", 10.0, 40.0, 30.0, 12.0),
        ];
        let a = perceive(&PerceptionInput {
            img: &img,
            source: [1, 2, 80, 80],
            dpi: 96,
            scale: 1.0,
            words: &words,
            capture_ms: 0,
            ocr_ms: 0,
        });
        let b = perceive(&PerceptionInput {
            img: &img,
            source: [1, 2, 80, 80],
            dpi: 96,
            scale: 1.0,
            words: &words,
            capture_ms: 0,
            ocr_ms: 0,
        });
        for key in [
            "text",
            "lines",
            "blocks",
            "layout",
            "dimensions",
            "precision",
        ] {
            assert_eq!(
                a[key], b[key],
                "{key} must be identical across unchanged frames"
            );
        }
    }
}
