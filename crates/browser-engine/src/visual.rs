use std::path::PathBuf;
use std::time::{Duration, Instant};

use base64::Engine as _;
use serde_json::{json, Value};

use crate::browser::{backend_name, Browser};
use crate::capture::{self, Clip, Options};
use crate::tools::{ToolCode, ToolErr, ToolReason};

const DIFF_BUDGET: Duration = Duration::from_secs(20);

const AA_EDGE_CONTRAST: i64 = 32;

/// C44/C45/C48/C49: measured diff-path signals. DECODE_MS_PER_MP is
/// the EMA milliseconds-per-megapixel of the in-page decode+diff;
/// NOISE_EMA is the EMA max-channel-delta cluster floor observed on
/// real compares. Both start unmeasured (legacy constants stand).
static DECODE_MS_PER_MP_EMA: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
static NOISE_EMA_X10: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
static LAST_MP_X100: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

fn ema_note(slot: &std::sync::atomic::AtomicU64, v: u64) {
    use std::sync::atomic::Ordering::Relaxed;
    let prev = slot.load(Relaxed);
    let next = if prev == 0 {
        v
    } else {
        (prev * 7 + v.max(1)) / 8
    };
    slot.store(next, Relaxed);
}

pub fn note_diff_noise(max_channel_delta: i64) {
    if max_channel_delta > 0 {
        ema_note(&NOISE_EMA_X10, (max_channel_delta as u64) * 10);
    }
}

pub fn note_decode_ms(megapixels_x100: u64, elapsed_ms: u64) {
    if megapixels_x100 > 0 {
        LAST_MP_X100.store(megapixels_x100, std::sync::atomic::Ordering::Relaxed);
        ema_note(
            &DECODE_MS_PER_MP_EMA,
            elapsed_ms.saturating_mul(100) / megapixels_x100,
        );
    }
}

/// C44: diff budget from image megapixels x measured decode rate,
/// banded 2s..120s; 20s until a decode has been measured.
pub fn derived_diff_budget_ms(width: i64, height: i64) -> u64 {
    let rate = DECODE_MS_PER_MP_EMA.load(std::sync::atomic::Ordering::Relaxed);
    if rate == 0 {
        return DIFF_BUDGET.as_millis() as u64;
    }
    let mut mp_x100 = (width.max(0) as u64).saturating_mul(height.max(0) as u64) / 10_000;
    if mp_x100 == 0 {
        // Pre-run the pixel size is known only after the in-page
        // decode; budget from the last measured image instead.
        mp_x100 = LAST_MP_X100.load(std::sync::atomic::Ordering::Relaxed);
    }
    let est = mp_x100.saturating_mul(rate) / 100;
    (est + 2000).clamp(2000, 120_000)
}

/// C45: AA edge contrast from measured baseline noise.
pub fn derived_aa_contrast() -> i64 {
    let noise_x10 = NOISE_EMA_X10.load(std::sync::atomic::Ordering::Relaxed);
    if noise_x10 == 0 {
        AA_EDGE_CONTRAST
    } else {
        ((noise_x10 / 10) * 2 + 8).clamp(8, 128) as i64
    }
}

/// C48: default diff threshold from measured baseline noise
/// (single source; tools.rs mirrors through this function).
pub fn derived_threshold_default() -> f64 {
    let noise_x10 = NOISE_EMA_X10.load(std::sync::atomic::Ordering::Relaxed);
    if noise_x10 == 0 {
        0.1
    } else {
        let frac = (noise_x10 as f64 / 10.0) / 255.0;
        (0.05 + frac * 0.45).clamp(0.05, 0.5)
    }
}

/// C49: default min-diff-cluster floor from measured noise
/// clusters (noisier baselines demand larger real-change runs).
pub fn derived_min_diff_cluster() -> i64 {
    let noise_x10 = NOISE_EMA_X10.load(std::sync::atomic::Ordering::Relaxed);
    if noise_x10 == 0 {
        2
    } else {
        let noise = noise_x10 / 10;
        if noise > 64 {
            8
        } else if noise > 24 {
            4
        } else {
            2
        }
    }
}

pub fn visual_dir() -> PathBuf {
    match std::env::var("GLADIUS_VISUAL_DIR") {
        Ok(v) if !v.trim().is_empty() => PathBuf::from(v.trim()),
        _ => match std::env::var("LOCALAPPDATA") {
            Ok(local) if !local.trim().is_empty() => {
                PathBuf::from(local.trim()).join("gladius").join("visual")
            }
            _ => std::env::current_dir()
                .unwrap_or_else(|_| PathBuf::from("."))
                .join(".gladius")
                .join("visual"),
        },
    }
}

/// C46: baseline cap derived from free disk / measured average
/// baseline bytes (banded 50..5000); GLADIUS_VISUAL_CAP overrides;
/// 500 until the store is measurable.
pub fn visual_cap() -> i64 {
    if let Ok(v) = std::env::var("GLADIUS_VISUAL_CAP") {
        if let Ok(n) = v.trim().parse::<i64>() {
            if n > 0 {
                return n;
            }
        }
    }
    derived_visual_cap()
}

pub fn derived_visual_cap() -> i64 {
    let dir = visual_dir();
    let (mut total_bytes, mut count) = (0u64, 0u64);
    if let Ok(rd) = std::fs::read_dir(&dir) {
        for e in rd.flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            if name.ends_with(".png") && !name.ends_with(".diff.png") {
                count += 1;
                total_bytes += e.metadata().map(|m| m.len()).unwrap_or(0);
            }
        }
    }
    if count == 0 {
        return 500;
    }
    let free = free_disk_bytes(&dir).unwrap_or(0);
    if free == 0 {
        return 500;
    }
    let avg = (total_bytes / count).max(1);
    ((free / 10) / avg).clamp(50, 5000) as i64
}

fn free_disk_bytes(dir: &std::path::Path) -> Option<u64> {
    #[repr(C)]
    struct RawString {
        length: u16,
        maximum_length: u16,
        buffer: *mut u16,
    }
    extern "system" {
        fn GetDiskFreeSpaceExW(
            directory_name: *const u16,
            free_bytes_available: *mut u64,
            total_number_of_bytes: *mut u64,
            total_number_of_free_bytes: *mut u64,
        ) -> i32;
    }
    let wide: Vec<u16> = dir
        .as_os_str()
        .to_string_lossy()
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    let _ = RawString {
        length: 0,
        maximum_length: 0,
        buffer: std::ptr::null_mut(),
    };
    let (mut avail, mut total, mut free) = (0u64, 0u64, 0u64);
    let ok = unsafe { GetDiskFreeSpaceExW(wide.as_ptr(), &mut avail, &mut total, &mut free) };
    if ok != 0 && avail > 0 {
        Some(avail)
    } else {
        None
    }
}

fn store_counts(dir: &std::path::Path) -> (i64, i64) {
    let mut pngs = 0;
    let mut diffs = 0;
    if let Ok(rd) = std::fs::read_dir(dir) {
        for e in rd.flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            if name.ends_with(".diff.png") {
                diffs += 1;
            } else if name.ends_with(".png") {
                pngs += 1;
            }
        }
    }
    (pngs, diffs)
}

fn cap_refusal(name: &str) -> Option<ToolErr> {
    let dir = visual_dir();
    let cap = visual_cap();
    let (pngs, _) = store_counts(&dir);
    if pngs < cap || baseline_path(name).is_file() {
        return None;
    }
    Some(ToolErr::typed(
        format!(
            "visual: the store at {} already holds {pngs} baselines and its cap is {cap}; \
             delete one with `visual delete` (or point GLADIUS_VISUAL_DIR somewhere else, or \
             raise GLADIUS_VISUAL_CAP) - a save is refused rather than evicting a baseline \
             silently",
            dir.display()
        ),
        json!({"code": ToolCode::InvalidArgs.as_str(), "reason": ToolReason::BadValue.as_str(), "tool": "visual", "arg": "name"}),
    ))
}

fn age_out_diffs() {
    let dir = visual_dir();
    let cap = visual_cap();
    let mut diffs: Vec<(std::time::SystemTime, std::path::PathBuf)> = Vec::new();
    let Ok(rd) = std::fs::read_dir(&dir) else {
        return;
    };
    for e in rd.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        if !name.ends_with(".diff.png") {
            continue;
        }
        let modified = e
            .metadata()
            .and_then(|m| m.modified())
            .unwrap_or(std::time::UNIX_EPOCH);
        diffs.push((modified, e.path()));
    }
    if (diffs.len() as i64) < cap {
        return;
    }
    diffs.sort_by_key(|a| a.0);
    let excess = diffs.len() as i64 - cap + 1;
    for (_, path) in diffs.into_iter().take(excess.max(0) as usize) {
        debug_eprintln!(
            "[gladius] visual: aging out diff by-product {}",
            path.display()
        );
        let _ = std::fs::remove_file(&path);
    }
}

pub fn sanitise_name(raw: &str) -> Result<String, String> {
    let t = raw.trim();
    if t.is_empty() {
        return Err("visual: 'name' must be a non-empty baseline name".to_string());
    }
    let mut out = String::with_capacity(t.len());
    for c in t.chars() {
        if c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.' {
            out.push(c);
        } else {
            out.push('_');
        }
    }
    if out.chars().all(|c| c == '.') {
        return Err(format!(
            "visual: name '{raw}' sanitises to dots only; refused"
        ));
    }
    // C47: name length follows the reply token budget share.
    let name_budget = (crate::browser::token_char_budget() / 16).clamp(64, 512);
    if out.len() > name_budget {
        out.truncate(name_budget);
    }
    Ok(out)
}

pub fn baseline_path(name: &str) -> PathBuf {
    visual_dir().join(format!("{name}.png"))
}

fn diff_path(name: &str) -> PathBuf {
    visual_dir().join(format!("{name}.diff.png"))
}

pub fn meta_path(name: &str) -> PathBuf {
    visual_dir().join(format!("{name}.meta.json"))
}

pub fn exists(name: &str) -> bool {
    baseline_path(name).is_file() || diff_path(name).is_file()
}

fn write_png(path: &std::path::Path, bytes: &[u8]) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)
                .map_err(|e| format!("visual: cannot create {}: {e}", parent.display()))?;
        }
    }
    std::fs::write(path, bytes).map_err(|e| format!("visual: write {}: {e}", path.display()))
}

fn write_json(path: &std::path::Path, v: &Value) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)
                .map_err(|e| format!("visual: cannot create {}: {e}", parent.display()))?;
        }
    }
    let text = serde_json::to_string_pretty(v)
        .map_err(|e| format!("visual: encode {}: {e}", path.display()))?;
    std::fs::write(path, text).map_err(|e| format!("visual: write {}: {e}", path.display()))
}

#[derive(Clone)]
pub struct EnvMeta {
    pub browser: String,
    pub browser_major: i64,
    pub width: i64,
    pub height: i64,
    pub dsf: f64,
    pub url: String,
    pub checksum: String,
    pub created_at: String,
    pub settled: Option<bool>,
    pub settle_timeouts: Option<Vec<String>>,
    pub full_version: Option<String>,
    pub platform: Option<String>,
    pub user_agent: Option<String>,
    pub color_scheme: Option<String>,
    pub forced_colors: Option<bool>,
    pub contrast: Option<String>,
    pub reduced_motion: Option<String>,
    pub font_count_hash: Option<String>,
    pub scrollbar_width: Option<i64>,
}

impl EnvMeta {
    fn to_json(&self) -> Value {
        let mut m = serde_json::Map::new();
        m.insert("browser".to_string(), json!(self.browser));
        m.insert("browserMajor".to_string(), json!(self.browser_major));
        m.insert(
            "viewport".to_string(),
            json!({"width": self.width, "height": self.height}),
        );
        m.insert("deviceScaleFactor".to_string(), json!(self.dsf));
        m.insert("url".to_string(), json!(self.url));
        m.insert("checksum".to_string(), json!(self.checksum));
        m.insert("createdAt".to_string(), json!(self.created_at));
        if let Some(s) = self.settled {
            m.insert("settled".to_string(), json!(s));
        }
        if let Some(t) = &self.settle_timeouts {
            m.insert("settleTimeouts".to_string(), json!(t));
        }
        for (key, v) in [
            ("browserFullVersion", json!(self.full_version)),
            ("platform", json!(self.platform)),
            ("userAgent", json!(self.user_agent)),
            ("colorScheme", json!(self.color_scheme)),
            ("forcedColors", json!(self.forced_colors)),
            ("contrast", json!(self.contrast)),
            ("reducedMotion", json!(self.reduced_motion)),
            ("fontCountHash", json!(self.font_count_hash)),
            ("scrollbarWidth", json!(self.scrollbar_width)),
        ] {
            if !v.is_null() {
                m.insert(key.to_string(), v);
            }
        }
        Value::Object(m)
    }

    fn from_json(v: &Value) -> Option<EnvMeta> {
        Some(EnvMeta {
            browser: v.get("browser")?.as_str()?.to_string(),
            browser_major: v.get("browserMajor")?.as_i64()?,
            width: v.pointer("/viewport/width")?.as_i64()?,
            height: v.pointer("/viewport/height")?.as_i64()?,
            dsf: v.get("deviceScaleFactor")?.as_f64()?,
            url: v.get("url")?.as_str()?.to_string(),
            checksum: v.get("checksum")?.as_str()?.to_string(),
            created_at: v.get("createdAt")?.as_str()?.to_string(),
            settled: v.get("settled").and_then(|s| s.as_bool()),
            settle_timeouts: v.get("settleTimeouts").and_then(|t| t.as_array()).map(|a| {
                a.iter()
                    .filter_map(|x| x.as_str().map(|s| s.to_string()))
                    .collect()
            }),
            full_version: v
                .get("browserFullVersion")
                .and_then(|s| s.as_str())
                .map(|s| s.to_string()),
            platform: v
                .get("platform")
                .and_then(|s| s.as_str())
                .map(|s| s.to_string()),
            user_agent: v
                .get("userAgent")
                .and_then(|s| s.as_str())
                .map(|s| s.to_string()),
            color_scheme: v
                .get("colorScheme")
                .and_then(|s| s.as_str())
                .map(|s| s.to_string()),
            forced_colors: v.get("forcedColors").and_then(|b| b.as_bool()),
            contrast: v
                .get("contrast")
                .and_then(|s| s.as_str())
                .map(|s| s.to_string()),
            reduced_motion: v
                .get("reducedMotion")
                .and_then(|s| s.as_str())
                .map(|s| s.to_string()),
            font_count_hash: v
                .get("fontCountHash")
                .and_then(|s| s.as_str())
                .map(|s| s.to_string()),
            scrollbar_width: v.get("scrollbarWidth").and_then(|n| n.as_i64()),
        })
    }

    fn differences(&self, current: &EnvMeta) -> (Vec<String>, Vec<String>) {
        fn axis<T: PartialEq + std::fmt::Debug>(
            name: &str,
            base: &Option<T>,
            cur: &Option<T>,
            out: &mut Vec<String>,
            unknown: &mut Vec<String>,
        ) {
            match base {
                None => unknown.push(name.to_string()),
                Some(b) => {
                    if cur.as_ref() != Some(b) {
                        out.push(format!("{name}: {b:?} -> {cur:?}"));
                    }
                }
            }
        }
        let mut out = Vec::new();
        let mut unknown = Vec::new();
        if self.browser_major != current.browser_major {
            out.push(format!(
                "browser major {} ({}) -> {} ({})",
                self.browser_major, self.browser, current.browser_major, current.browser
            ));
        }
        if self.width != current.width || self.height != current.height {
            out.push(format!(
                "viewport {}x{} -> {}x{}",
                self.width, self.height, current.width, current.height
            ));
        }
        if (self.dsf - current.dsf).abs() > f64::EPSILON {
            out.push(format!("deviceScaleFactor {} -> {}", self.dsf, current.dsf));
        }
        axis(
            "browserFullVersion",
            &self.full_version,
            &current.full_version,
            &mut out,
            &mut unknown,
        );
        axis(
            "platform",
            &self.platform,
            &current.platform,
            &mut out,
            &mut unknown,
        );
        axis(
            "userAgent",
            &self.user_agent,
            &current.user_agent,
            &mut out,
            &mut unknown,
        );
        axis(
            "colorScheme",
            &self.color_scheme,
            &current.color_scheme,
            &mut out,
            &mut unknown,
        );
        axis(
            "forcedColors",
            &self.forced_colors,
            &current.forced_colors,
            &mut out,
            &mut unknown,
        );
        axis(
            "contrast",
            &self.contrast,
            &current.contrast,
            &mut out,
            &mut unknown,
        );
        axis(
            "reducedMotion",
            &self.reduced_motion,
            &current.reduced_motion,
            &mut out,
            &mut unknown,
        );
        axis(
            "fontCountHash",
            &self.font_count_hash,
            &current.font_count_hash,
            &mut out,
            &mut unknown,
        );
        axis(
            "scrollbarWidth",
            &self.scrollbar_width,
            &current.scrollbar_width,
            &mut out,
            &mut unknown,
        );
        (out, unknown)
    }
}

pub enum MetaState {
    Recorded(Box<EnvMeta>),
    Missing,
    Malformed(String),
    Unreadable(String),
}

impl MetaState {
    fn reason(&self) -> ToolReason {
        match self {
            MetaState::Recorded(_) => ToolReason::Recorded,
            MetaState::Missing => ToolReason::Missing,
            MetaState::Malformed(_) => ToolReason::Malformed,
            MetaState::Unreadable(_) => ToolReason::Unreadable,
        }
    }

    fn recorded(&self) -> Option<&EnvMeta> {
        match self {
            MetaState::Recorded(m) => Some(m.as_ref()),
            _ => None,
        }
    }

    fn detail(&self) -> String {
        match self {
            MetaState::Recorded(m) => format!("recorded in {} / {}", m.browser, m.created_at),
            MetaState::Missing => "no sidecar".to_string(),
            MetaState::Malformed(why) => format!("malformed sidecar ({why})"),
            MetaState::Unreadable(why) => format!("unreadable sidecar ({why})"),
        }
    }
}

fn read_meta(name: &str) -> MetaState {
    let p = meta_path(name);
    let text = match std::fs::read_to_string(&p) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return MetaState::Missing,
        Err(e) => {
            return MetaState::Unreadable(format!("cannot read {}: {e}", p.display()));
        }
    };
    match serde_json::from_str::<Value>(&text) {
        Ok(v) => match EnvMeta::from_json(&v) {
            Some(m) => MetaState::Recorded(Box::new(m)),
            None => MetaState::Malformed(format!(
                "{} is not a complete environment record",
                p.display()
            )),
        },
        Err(e) => MetaState::Malformed(format!("{} is not valid JSON: {e}", p.display())),
    }
}

async fn engine_identity(browser: &Browser) -> (String, i64, String) {
    let v = match browser.cdp_raw("Browser.getVersion", json!({}), None).await {
        Ok(v) => v,
        Err(e) => {
            capture::warn(&format!("visual: Browser.getVersion failed: {e}"));
            return ("unknown".to_string(), 0, "unknown".to_string());
        }
    };
    let product = v
        .get("product")
        .and_then(|p| p.as_str())
        .unwrap_or("")
        .to_string();
    let version = product.rsplit('/').next().unwrap_or("").to_string();
    let major = version
        .split('.')
        .next()
        .and_then(|m| m.parse::<i64>().ok())
        .unwrap_or(0);
    let browser = if product.is_empty() {
        "unknown".to_string()
    } else {
        product
    };
    let full = if version.is_empty() {
        "unknown".to_string()
    } else {
        version
    };
    (browser, major, full)
}

async fn live_axes(browser: &Browser) -> Value {
    let expr = "(() => { \
        const mq = (q) => { try { return matchMedia(q).matches; } catch (e) { return null; } }; \
        const faces = []; \
        try { for (const f of document.fonts) faces.push(f.family + '|' + f.weight + '|' + f.style); } catch (e) {} \
        faces.sort(); \
        const dark = mq('(prefers-color-scheme: dark)'); \
        const more = mq('(prefers-contrast: more)'); \
        const less = mq('(prefers-contrast: less)'); \
        const reduce = mq('(prefers-reduced-motion: reduce)'); \
        return { \
          platform: navigator.platform || '', \
          userAgent: navigator.userAgent || '', \
          colorScheme: dark === true ? 'dark' : 'light', \
          forcedColors: mq('(forced-colors: active)') === true, \
          contrast: more === true ? 'more' : (less === true ? 'less' : 'no-preference'), \
          reducedMotion: reduce === true ? 'reduce' : 'no-preference', \
          scrollbarWidth: window.innerWidth - document.documentElement.clientWidth, \
          fontKeys: faces.join('\\n') \
        }; })()";
    browser.eval(expr).await.unwrap_or(Value::Null)
}

async fn current_environment(browser: &Browser, cap: &capture::Capture) -> EnvMeta {
    let (product, major, full) = engine_identity(browser).await;
    let axes = live_axes(browser).await;
    let text = |k: &str| axes.get(k).and_then(|v| v.as_str()).map(|s| s.to_string());
    let font_keys = text("fontKeys").unwrap_or_default();
    EnvMeta {
        browser: product,
        browser_major: major,
        width: cap.width,
        height: cap.height,
        dsf: cap.dsf,
        url: cap.url.clone(),
        checksum: cap.checksum.clone(),
        created_at: iso8601_now(),
        settled: Some(cap.settled),
        settle_timeouts: Some(cap.settle_timeouts.clone()),
        full_version: Some(full),
        platform: text("platform"),
        user_agent: text("userAgent"),
        color_scheme: text("colorScheme"),
        forced_colors: axes.get("forcedColors").and_then(|b| b.as_bool()),
        contrast: text("contrast"),
        reduced_motion: text("reducedMotion"),
        font_count_hash: Some(capture::checksum(font_keys.as_bytes())),
        scrollbar_width: axes.get("scrollbarWidth").and_then(|n| n.as_i64()),
    }
}

fn iso8601_now() -> String {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    let (y, m, d) = civil_from_days(secs.div_euclid(86_400));
    let rem = secs.rem_euclid(86_400);
    format!(
        "{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}Z",
        rem / 3600,
        (rem % 3600) / 60,
        rem % 60
    )
}

fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if m <= 2 { y + 1 } else { y }, m, d)
}

pub async fn save(
    browser: &Browser,
    name: &str,
    full_page: bool,
    clip: Option<Clip>,
) -> Result<Value, ToolErr> {
    let safe = sanitise_name(name).map_err(ToolErr::from)?;
    if let Some(refusal) = cap_refusal(&safe) {
        return Err(refusal);
    }
    let cap = capture::capture(
        browser,
        &Options {
            full_page,
            deterministic: true,
            width: None,
            height: None,
            clip,
            ..Default::default()
        },
    )
    .await
    .map_err(ToolErr::from)?;
    let path = baseline_path(&safe);
    write_png(&path, &cap.bytes).map_err(ToolErr::from)?;
    let env = current_environment(browser, &cap).await;
    let meta = meta_path(&safe);
    write_json(&meta, &env.to_json()).map_err(ToolErr::from)?;
    Ok(json!({
        "ok": true, "action": "save", "name": safe,
        "path": path.to_string_lossy(),
        "metaPath": meta.to_string_lossy(),
        "bytes": cap.bytes.len() as i64,
        "checksum": cap.checksum,
        "viewport": {"width": cap.width, "height": cap.height},
        "url": cap.url,
        "settled": cap.settled,
        "settleTimeouts": cap.settle_timeouts,
        "fullPage": full_page,
        "environment": env.to_json(),
    }))
}

pub fn list() -> Result<Value, String> {
    let dir = visual_dir();
    let mut entries: Vec<Value> = Vec::new();
    match std::fs::read_dir(&dir) {
        Ok(rd) => {
            for e in rd.flatten() {
                let p = e.path();
                let fname = match p.file_name().and_then(|n| n.to_str()) {
                    Some(n) => n.to_string(),
                    None => continue,
                };
                if !fname.ends_with(".png") || fname.ends_with(".diff.png") {
                    continue;
                }
                let bytes = e.metadata().map(|m| m.len()).unwrap_or(0);
                let name = fname.trim_end_matches(".png").to_string();
                let settled = match read_meta(&name).recorded().and_then(|m| m.settled) {
                    Some(s) => json!(s),
                    None => Value::Null,
                };
                entries.push(json!({
                    "name": name,
                    "path": p.to_string_lossy(),
                    "bytes": bytes as i64,
                    "meta": meta_path(&name).is_file(),
                    "settled": settled,
                }));
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(format!("visual: cannot read {}: {e}", dir.display())),
    }
    entries.sort_by(|a, b| {
        a.get("name")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .cmp(b.get("name").and_then(|v| v.as_str()).unwrap_or(""))
    });
    let count = entries.len() as i64;
    let (_, diff_count) = store_counts(&dir);
    Ok(
        json!({"ok": true, "action": "list", "dir": dir.to_string_lossy(),
        "baselines": entries, "count": count, "cap": visual_cap(),
        "diffCount": diff_count}),
    )
}

pub fn delete(name: &str) -> Result<Value, String> {
    let safe = sanitise_name(name)?;
    let base = baseline_path(&safe);
    let diff = diff_path(&safe);
    let meta = meta_path(&safe);
    let had_base = base.is_file();
    let had_diff = diff.is_file();
    let had_meta = meta.is_file();
    if !had_base && !had_diff && !had_meta {
        return Err(format!(
            "visual: no baseline named '{}' in {}",
            safe,
            visual_dir().display()
        ));
    }
    let mut deleted: Vec<String> = Vec::new();
    for (path, had) in [(&base, had_base), (&diff, had_diff), (&meta, had_meta)] {
        if had {
            std::fs::remove_file(path)
                .map_err(|e| format!("visual: delete {}: {e}", path.display()))?;
            deleted.push(path.to_string_lossy().to_string());
        }
    }
    Ok(json!({"ok": true, "action": "delete", "name": safe, "deleted": deleted}))
}

pub struct DiffOpts {
    pub threshold: f64,
    pub max_diff_pixels: i64,
    pub max_diff_ratio: f64,
    pub mask_rects: Vec<Value>,
    pub full_page: bool,
    pub clip: Option<Clip>,
    pub update: bool,
    pub antialias: bool,
    pub min_diff_cluster: i64,
    pub require_environment_match: bool,
    pub allow_ignored_aa: bool,
}

impl Default for DiffOpts {
    fn default() -> Self {
        DiffOpts {
            threshold: derived_threshold_default(),
            max_diff_pixels: 0,
            max_diff_ratio: 0.0,
            mask_rects: Vec::new(),
            full_page: false,
            clip: None,
            update: false,
            antialias: true,
            min_diff_cluster: derived_min_diff_cluster(),
            require_environment_match: false,
            allow_ignored_aa: false,
        }
    }
}

pub struct PixelDiff {
    pub width: i64,
    pub height: i64,
    pub diff_pixels: i64,
    pub total_pixels: i64,
    pub max_channel_delta: i64,
    pub bbox: Option<Value>,
    pub diff_png_base64: Option<String>,
    pub size_mismatch: bool,
    pub ignored_pixels: i64,
    pub ignored_clusters: i64,
    pub masked_pixels: i64,
    pub mask_rects_applied: Vec<Value>,
    pub mask_rects_dropped: i64,
    pub scratch_background: bool,
}

fn file_url(path: &std::path::Path) -> String {
    format!(
        "file:///{}",
        path.to_string_lossy()
            .replace('\\', "/")
            .trim_start_matches('/')
    )
}

fn create_target_params() -> Value {
    json!({"url": "about:blank", "background": true})
}

fn background_param_unsupported(err: &str) -> bool {
    let e = err.to_ascii_lowercase();
    e.contains("background")
        || e.contains("invalid parameters")
        || e.contains("failed to deserialize")
}

fn scratch_background_unsupported(detail: &str) -> ToolErr {
    ToolErr::typed(
        format!(
            "visual: scratch_background_unsupported: the engine refused to create the diff \
             target in the background ({detail}); refusing to open a foreground tab"
        ),
        serde_json::json!({"code": ToolCode::ScratchBackgroundUnsupported.as_str(),
                           "reason": ToolReason::BackgroundParamRejected.as_str(), "tool": "visual"}),
    )
}

/// File-access gate for the visual scratch page (K02): owned engines
/// carry `--allow-file-access` by default behind the proven loopback
/// bind, so compare proceeds there; an owned Obscura launched re-locked
/// (`allowFileAccess:false`) refuses naming the re-enable channel; an
/// attached/unknown engine keeps the typed refusal because its posture
/// cannot be proven from outside.
fn file_access_refusal(backend: &str, allow_file: bool) -> Option<ToolErr> {
    match backend {
        "chromium" => None,
        "obscura" if allow_file => None,
        "obscura" => Some(ToolErr::typed(
            "visual: file_access_unsupported: visual compare on backend 'obscura' needs \
             --allow-file-access for the file:// scratch page, but this launch is \
             re-locked (allowFileAccess:false); relaunch with allowFileAccess:true or \
             HAND_OBSCURA_ALLOW_FILE_ACCESS=1 to re-enable"
                .to_string(),
            json!({"code": ToolCode::CapabilityGated.as_str(),
                   "reason": ToolReason::Rejected.as_str(), "tool": "visual",
                   "backend": backend}),
        )),
        _ => Some(ToolErr::typed(
            format!(
                "visual: file_access_unsupported: visual compare on backend '{backend}' needs \
                 --allow-file-access for the file:// scratch page (attach engine unknown/unmeasured); \
                 hand will not enable that flag implicitly"
            ),
            json!({"code": ToolCode::CapabilityGated.as_str(),
                   "reason": ToolReason::Rejected.as_str(), "tool": "visual",
                   "backend": backend}),
        )),
    }
}

fn visual_compare_refusal(backend: &str, allow_file: bool, _update: bool) -> Option<ToolErr> {
    file_access_refusal(backend, allow_file)
}

/// Effective owned-Obscura file posture for the live Browser (agent
/// arg, env, or derived default, in that precedence).
async fn owned_allow_file(browser: &Browser) -> bool {
    browser
        .launch_info()
        .await
        .get("allowFileAccess")
        .and_then(|v| v.as_bool())
        .unwrap_or(false)
}

fn scratch_background_claim(background_accepted: bool) -> bool {
    background_accepted
}

fn test_reject_background() -> bool {
    std::env::var("GLADIUS_TEST_SCRATCH_REJECT_BACKGROUND")
        .map(|v| !v.trim().is_empty() && v.trim() != "0")
        .unwrap_or(false)
}

fn harness_html(a: &str, b: &str, opts: &DiffOpts) -> String {
    let opt = json!({
        "threshold": opts.threshold,
        "maskRects": opts.mask_rects,
        "antialias": opts.antialias,
        "minDiffCluster": opts.min_diff_cluster,
        "edgeContrast": derived_aa_contrast(),
    });
    format!(
        r#"<!doctype html><html><head><meta charset="utf-8"><title>gladius-diff</title></head><body>
<script>
window.__gladiusDiffResult = null;
const A = 'data:image/png;base64,{a}';
const B = 'data:image/png;base64,{b}';
const OPT = {opt};
function load(src) {{
  return new Promise(function (res, rej) {{
    const i = new Image();
    i.onload = function () {{ res(i); }};
    i.onerror = function () {{ rej(new Error('decode_failed')); }};
    i.src = src;
  }});
}}
(async function () {{
  try {{
    const a = await load(A), b = await load(B);
    const aw = a.naturalWidth, ah = a.naturalHeight, bw = b.naturalWidth, bh = b.naturalHeight;
    if (aw !== bw || ah !== bh) {{
      window.__gladiusDiffResult = {{sizeMismatch: true, aw: aw, ah: ah, bw: bw, bh: bh}};
      return;
    }}
    const w = aw, h = ah, n = w * h;
    const c = document.createElement('canvas');
    c.width = w; c.height = h;
    const g = c.getContext('2d', {{willReadFrequently: true}});
    g.drawImage(a, 0, 0);
    const da = g.getImageData(0, 0, w, h).data;
    g.clearRect(0, 0, w, h);
    g.drawImage(b, 0, 0);
    const db = g.getImageData(0, 0, w, h).data;

    const lumA = new Uint8Array(n), lumB = new Uint8Array(n);
    for (let p = 0, i = 0; p < n; p++, i += 4) {{
      lumA[p] = (0.2126 * da[i] + 0.7152 * da[i + 1] + 0.0722 * da[i + 2]) | 0;
      lumB[p] = (0.2126 * db[i] + 0.7152 * db[i + 1] + 0.0722 * db[i + 2]) | 0;
    }}

    const thr = Math.max(0, Math.min(1, OPT.threshold || 0)) * 255;
    const applied = [];
    let dropped = 0;
    const maskedPx = new Uint8Array(n);
    const requested = OPT.maskRects || [];
    for (let k = 0; k < requested.length; k++) {{
      const m = requested[k] || {{}};
      const mx = Number(m.x) || 0, my = Number(m.y) || 0;
      const mw = Number(m.w) || 0, mh = Number(m.h) || 0;
      let x0 = Math.round(mx), y0 = Math.round(my);
      let x1 = Math.round(mx + mw), y1 = Math.round(my + mh);
      if (x0 < 0) x0 = 0;
      if (y0 < 0) y0 = 0;
      if (x1 > w) x1 = w;
      if (y1 > h) y1 = h;
      if (x1 <= x0 || y1 <= y0) {{ dropped++; continue; }}
      applied.push({{x: x0, y: y0, w: x1 - x0, h: y1 - y0}});
      for (let y = y0; y < y1; y++) {{
        const row = y * w;
        for (let x = x0; x < x1; x++) maskedPx[row + x] = 1;
      }}
    }}
    let maskedCount = 0;
    for (let p = 0; p < n; p++) if (maskedPx[p]) maskedCount++;

    const mask = new Uint8Array(n);
    const delta = new Uint8Array(n);
    for (let y = 0; y < h; y++) {{
      for (let x = 0; x < w; x++) {{
        const p = y * w + x, i = p * 4;
        let d = 0;
        for (let ch = 0; ch < 4; ch++) {{
          const dd = Math.abs(da[i + ch] - db[i + ch]);
          if (dd > d) d = dd;
        }}
        delta[p] = d;
        if (d > thr && !maskedPx[p]) mask[p] = 1;
      }}
    }}

    const edgeContrast = OPT.edgeContrast == null ? 32 : OPT.edgeContrast;
    function onEdge(lum, x, y) {{
      let mn = 255, mx = 0;
      for (let yy = y - 1; yy <= y + 1; yy++) {{
        if (yy < 0 || yy >= h) continue;
        for (let xx = x - 1; xx <= x + 1; xx++) {{
          if (xx < 0 || xx >= w) continue;
          const l = lum[yy * w + xx];
          if (l < mn) mn = l;
          if (l > mx) mx = l;
        }}
      }}
      return (mx - mn) >= edgeContrast;
    }}

    const aaOn = OPT.antialias !== false;
    const minCluster = Math.max(0, OPT.minDiffCluster == null ? 2 : OPT.minDiffCluster | 0);
    const counted = new Uint8Array(n);
    const seen = new Uint8Array(n);
    const stack = [];
    const comp = [];
    let diff = 0, ignored = 0, ignoredClusters = 0, maxDelta = 0;
    let x0 = w, y0 = h, x1 = -1, y1 = -1;
    for (let y = 0; y < h; y++) {{
      for (let x = 0; x < w; x++) {{
        const start = y * w + x;
        if (!mask[start] || seen[start]) continue;
        comp.length = 0;
        stack.length = 0;
        stack.push(start);
        seen[start] = 1;
        let allEdge = true;
        while (stack.length) {{
          const q = stack.pop();
          comp.push(q);
          const qx = q % w, qy = (q - qx) / w;
          if (allEdge && !(onEdge(lumA, qx, qy) && onEdge(lumB, qx, qy))) allEdge = false;
          if (qx > 0 && mask[q - 1] && !seen[q - 1]) {{ seen[q - 1] = 1; stack.push(q - 1); }}
          if (qx + 1 < w && mask[q + 1] && !seen[q + 1]) {{ seen[q + 1] = 1; stack.push(q + 1); }}
          if (qy > 0 && mask[q - w] && !seen[q - w]) {{ seen[q - w] = 1; stack.push(q - w); }}
          if (qy + 1 < h && mask[q + w] && !seen[q + w]) {{ seen[q + w] = 1; stack.push(q + w); }}
        }}
        if (aaOn && allEdge && comp.length <= minCluster) {{
          ignored += comp.length;
          ignoredClusters++;
          continue;
        }}
        for (let k = 0; k < comp.length; k++) {{
          const q = comp[k];
          counted[q] = 1;
          const qx = q % w, qy = (q - qx) / w;
          diff++;
          if (qx < x0) x0 = qx;
          if (qy < y0) y0 = qy;
          if (qx > x1) x1 = qx;
          if (qy > y1) y1 = qy;
          if (delta[q] > maxDelta) maxDelta = delta[q];
        }}
      }}
    }}

    let diffPng = null;
    const out = g.createImageData(w, h);
    if (diff > 0) {{
      for (let p = 0; p < n; p++) {{
        const i = p * 4;
        if (counted[p]) {{
          out.data[i] = 255; out.data[i + 1] = 0; out.data[i + 2] = 0; out.data[i + 3] = 255;
        }} else if (mask[p]) {{
          out.data[i] = 255; out.data[i + 1] = 191; out.data[i + 2] = 0; out.data[i + 3] = 200;
        }}
      }}
      g.clearRect(0, 0, w, h);
      g.putImageData(out, 0, 0);
      diffPng = c.toDataURL('image/png');
    }}
    window.__gladiusDiffResult = {{
      sizeMismatch: false, w: w, h: h,
      diffPixels: diff, totalPixels: n,
      ignoredPixels: ignored, ignoredClusters: ignoredClusters,
      maskedPixels: maskedCount, maskRectsApplied: applied, maskRectsDropped: dropped,
      maxChannelDelta: maxDelta,
      bbox: diff > 0 ? {{x: x0, y: y0, w: x1 - x0 + 1, h: y1 - y0 + 1}} : null,
      diffPng: diffPng
    }};
  }} catch (e) {{
    window.__gladiusDiffResult = {{error: String(e && e.message ? e.message : e)}};
  }}
}})();
</script></body></html>"#
    )
}

pub async fn png_diff(
    browser: &Browser,
    baseline: &[u8],
    current: &[u8],
    opts: &DiffOpts,
) -> Result<PixelDiff, ToolErr> {
    if let Some(refusal) = file_access_refusal(&backend_name(), owned_allow_file(browser).await) {
        return Err(refusal);
    }
    let dir =
        tempfile::tempdir().map_err(|e| ToolErr::fallback(format!("visual: scratch dir: {e}")))?;
    let page = dir.path().join("diff.html");
    let a_b64 = base64::engine::general_purpose::STANDARD.encode(baseline);
    let b_b64 = base64::engine::general_purpose::STANDARD.encode(current);
    std::fs::write(&page, harness_html(&a_b64, &b_b64, opts))
        .map_err(|e| ToolErr::fallback(format!("visual: scratch page: {e}")))?;
    if test_reject_background() {
        return Err(scratch_background_unsupported(
            "engine rejected Target.createTarget background:true (injected by GLADIUS_TEST_SCRATCH_REJECT_BACKGROUND)",
        ));
    }
    let created = match browser
        .cdp_raw("Target.createTarget", create_target_params(), None)
        .await
    {
        Ok(v) => v,
        Err(e) if background_param_unsupported(&e) => {
            return Err(scratch_background_unsupported(&e));
        }
        Err(e) => {
            return Err(ToolErr::fallback(format!(
                "visual: scratch target was not created: {e}"
            )))
        }
    };
    let background_accepted = true;
    let tid = created
        .get("targetId")
        .and_then(|v| v.as_str())
        .ok_or("visual: scratch target was not created".to_string())?
        .to_string();
    let attached = browser
        .cdp_raw(
            "Target.attachToTarget",
            json!({"targetId": tid, "flatten": true}),
            None,
        )
        .await;
    let sid = match attached {
        Ok(v) => v
            .get("sessionId")
            .and_then(|s| s.as_str())
            .map(|s| s.to_string()),
        Err(_) => None,
    };
    let mut value: Option<Value> = None;
    let mut last: Option<String> = None;
    crate::capture::maybe_test_delay().await;
    let diff_t0 = Instant::now();
    if let Some(sid) = sid.clone() {
        match browser
            .cdp_raw(
                "Page.navigate",
                json!({"url": file_url(&page)}),
                Some(sid.clone()),
            )
            .await
        {
            Ok(v) => {
                if let Some(e) = v.get("errorText").and_then(|e| e.as_str()) {
                    if !e.is_empty() {
                        last = Some(format!("navigate failed: {e}"));
                    }
                }
            }
            Err(e) => last = Some(format!("navigate failed: {e}")),
        }
        let deadline = Instant::now() + Duration::from_millis(derived_diff_budget_ms(0, 0));
        loop {
            let probe = browser
                .cdp_raw(
                    "Runtime.evaluate",
                    json!({"expression": "window.__gladiusDiffResult", "returnByValue": true}),
                    Some(sid.clone()),
                )
                .await;
            match probe {
                Ok(v) => {
                    if let Some(ex) = v.get("exceptionDetails") {
                        last = Some(format!("js exception: {ex}"));
                    } else if let Some(val) = v.get("result").and_then(|r| r.get("value")) {
                        if !val.is_null() {
                            value = Some(val.clone());
                            break;
                        }
                        last = Some("result is null (page still loading)".to_string());
                    } else {
                        last = Some(format!(
                            "undefined (page url now {})",
                            v.get("result")
                                .and_then(|r| r.get("type"))
                                .and_then(|t| t.as_str())
                                .unwrap_or("?")
                        ));
                    }
                }
                Err(e) => last = Some(format!("probe failed: {e}")),
            }
            if Instant::now() >= deadline {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    } else {
        last = Some("could not attach to the scratch target".to_string());
    }
    if value.is_none() {
        if let Ok(v) = browser
            .cdp_raw(
                "Runtime.evaluate",
                json!({"expression": "[document.location.href, document.readyState, (document.scripts || []).length, document.contentType]", "returnByValue": true}),
                Some(sid.clone().unwrap_or_default()),
            )
            .await
        {
            let page = v
                .get("result")
                .and_then(|r| r.get("value"))
                .cloned()
                .unwrap_or(Value::Null);
            last = Some(format!(
                "{} | page={page}",
                last.unwrap_or_else(|| "no probe".to_string())
            ));
        }
    }
    if let Err(e) = browser
        .cdp_raw("Target.closeTarget", json!({"targetId": tid}), None)
        .await
    {
        err_eprintln!(
            "EWARN",
            "[gladius] warn: visual: could not close the scratch diff target {tid}: {e}"
        );
    }
    let v = value.ok_or_else(|| {
        ToolErr::fallback(format!(
            "visual: scratch diff target never produced a result ({})",
            last.unwrap_or_else(|| "no probe".to_string())
        ))
    })?;
    if let Some(err) = v.get("error").and_then(|e| e.as_str()) {
        return Err(ToolErr::fallback(format!(
            "visual: diff failed inside the engine: {err}"
        )));
    }
    if v.get("sizeMismatch").and_then(|b| b.as_bool()) == Some(true) {
        let bw = v.get("bw").and_then(|n| n.as_i64()).unwrap_or(0);
        let bh = v.get("bh").and_then(|n| n.as_i64()).unwrap_or(0);
        return Ok(PixelDiff {
            width: bw,
            height: bh,
            diff_pixels: bw * bh,
            total_pixels: bw * bh,
            max_channel_delta: 255,
            bbox: None,
            diff_png_base64: None,
            size_mismatch: true,
            ignored_pixels: 0,
            ignored_clusters: 0,
            masked_pixels: 0,
            mask_rects_applied: Vec::new(),
            mask_rects_dropped: 0,
            scratch_background: scratch_background_claim(background_accepted),
        });
    }
    let num = |k: &str| v.get(k).and_then(|n| n.as_i64()).unwrap_or(0);
    // C44/C45: record measured decode rate and baseline noise for
    // the derived budget/threshold/cluster defaults.
    note_diff_noise(num("maxChannelDelta"));
    note_decode_ms(
        (num("w").max(0) as u64).saturating_mul(num("h").max(0) as u64) / 10_000,
        diff_t0.elapsed().as_millis() as u64,
    );
    Ok(PixelDiff {
        width: num("w"),
        height: num("h"),
        diff_pixels: num("diffPixels"),
        total_pixels: num("totalPixels"),
        max_channel_delta: num("maxChannelDelta"),
        bbox: v.get("bbox").cloned().filter(|b| !b.is_null()),
        diff_png_base64: v
            .get("diffPng")
            .and_then(|s| s.as_str())
            .map(|s| s.trim_start_matches("data:image/png;base64,").to_string()),
        size_mismatch: false,
        ignored_pixels: num("ignoredPixels"),
        ignored_clusters: num("ignoredClusters"),
        masked_pixels: num("maskedPixels"),
        mask_rects_applied: v
            .get("maskRectsApplied")
            .and_then(|a| a.as_array())
            .cloned()
            .unwrap_or_default(),
        mask_rects_dropped: num("maskRectsDropped"),
        scratch_background: scratch_background_claim(background_accepted),
    })
}

fn aa_tolerated(ignored_pixels: i64, allow_ignored_aa: bool) -> bool {
    allow_ignored_aa || ignored_pixels == 0
}

fn aa_warning(ignored_pixels: i64, ignored_clusters: i64) -> Option<String> {
    if ignored_pixels <= 0 {
        return None;
    }
    Some(format!(
        "ignored_antialiasing: {ignored_pixels} pixel(s) in {ignored_clusters} cluster(s) were subtracted as anti-aliasing; a 1-2 px edge change can hide there (allowIgnoredAA:false is the default, so they fail the compare; pass allowIgnoredAA:true to re-admit the AA rule)"
    ))
}

pub async fn compare(browser: &Browser, name: &str, opts: &DiffOpts) -> Result<Value, ToolErr> {
    let safe = sanitise_name(name).map_err(ToolErr::fallback)?;
    if let Some(refusal) = visual_compare_refusal(
        &backend_name(),
        owned_allow_file(browser).await,
        opts.update,
    ) {
        return Err(refusal);
    }
    let base = baseline_path(&safe);
    if !base.is_file() {
        return Err(ToolErr::fallback(format!(
            "visual: no baseline named '{}' in {} (save it first)",
            safe,
            visual_dir().display()
        )));
    }
    let baseline = std::fs::read(&base)
        .map_err(|e| ToolErr::fallback(format!("visual: read {}: {e}", base.display())))?;
    let meta_state = read_meta(&safe);
    if opts.require_environment_match && meta_state.recorded().is_none() {
        return Err(ToolErr::typed(
            format!(
                "visual: baseline_environment_unknown: {} (requireEnvironmentMatch:true needs a recorded environment; re-save the baseline with update:true)",
                meta_state.detail()
            ),
            json!({"code": ToolCode::BaselineEnvironmentUnknown.as_str(),
                   "reason": meta_state.reason().as_str(), "tool": "visual", "name": safe,
                   "metaPath": meta_path(&safe).to_string_lossy()}),
        ));
    }
    let baseline_checksum = capture::checksum(&baseline);
    let cap = capture::capture(
        browser,
        &Options {
            full_page: opts.full_page,
            deterministic: true,
            width: None,
            height: None,
            clip: opts.clip,
            ..Default::default()
        },
    )
    .await?;
    let current_env = current_environment(browser, &cap).await;

    if opts.update {
        write_png(&base, &cap.bytes)?;
        write_json(&meta_path(&safe), &current_env.to_json())?;
        return Ok(json!({
            "ok": true, "action": "compare", "name": safe, "updated": true,
            "pixelsIdentical": true, "passWithinTolerance": true, "pass": true,
            "baselinePath": base.to_string_lossy(),
            "metaPath": meta_path(&safe).to_string_lossy(),
            "diffPath": Value::Null,
            "diffPixels": 0, "totalPixels": cap.width * cap.height, "ratio": 0.0,
            "bbox": Value::Null, "maxChannelDelta": 0,
            "threshold": opts.threshold, "maxDiffPixels": opts.max_diff_pixels,
            "maxDiffRatio": opts.max_diff_ratio,
            "antialias": opts.antialias, "minDiffCluster": opts.min_diff_cluster,
            "ignoredPixels": 0, "ignoredClusters": 0,
            "checksum": cap.checksum, "baselineChecksum": cap.checksum,
            "viewport": {"width": cap.width, "height": cap.height}, "url": cap.url,
            "settled": cap.settled, "settleTimeouts": cap.settle_timeouts,
            "sizeMismatch": false,
            "environment": {"match": true, "baseline": current_env.to_json(),
                            "current": current_env.to_json()},
            "warning": Value::Null,
            "scratchBackground": scratch_background_claim(false),
        }));
    }

    let diff = png_diff(browser, &baseline, &cap.bytes, opts).await?;
    let ratio = if diff.total_pixels > 0 {
        diff.diff_pixels as f64 / diff.total_pixels as f64
    } else {
        0.0
    };
    let mut wrote_diff: Option<String> = None;
    if let Some(b64) = &diff.diff_png_base64 {
        if let Ok(bytes) = base64::engine::general_purpose::STANDARD.decode(b64.as_bytes()) {
            age_out_diffs();
            let p = diff_path(&safe);
            if write_png(&p, &bytes).is_ok() {
                wrote_diff = Some(p.to_string_lossy().to_string());
            }
        }
    }

    let (env_known, env_match, mut notes, unknown_axes) = match meta_state.recorded() {
        Some(b) => {
            let (diffs, unknown) = b.differences(&current_env);
            if b.settled == Some(false) && opts.require_environment_match {
                return Err(ToolErr::typed(
                    format!(
                        "visual: baseline_environment_unsettled: the baseline was captured \
                         unsettled (settleTimeouts: {}) and requireEnvironmentMatch:true needs a \
                         settled baseline; re-save it with update:true",
                        b.settle_timeouts
                            .as_ref()
                            .map(|t| t.join(", "))
                            .unwrap_or_else(|| "unknown".to_string())
                    ),
                    json!({"code": ToolCode::BaselineEnvironmentUnsettled.as_str(), "reason": ToolReason::Unsettled.as_str(),
                           "tool": "visual", "name": safe,
                           "settleTimeouts": b.settle_timeouts}),
                ));
            }
            let mut out: Vec<String> = Vec::new();
            if !diffs.is_empty() {
                out.push(format!(
                    "baseline_environment_mismatch: {} (the baseline was recorded in a \
                     different environment; re-save it with update:true after confirming \
                     the change is expected)",
                    diffs.join("; ")
                ));
            }
            if !unknown.is_empty() {
                out.push(format!(
                    "baseline_environment_unknown_axes: the baseline records no {} (a 0.7.x \
                     sidecar), so a match cannot be established for them; re-save it with \
                     update:true",
                    unknown.join(", ")
                ));
            }
            match b.settled {
                Some(false) => out.push(format!(
                    "baseline_unsettled: the baseline was captured before it settled \
                     (settleTimeouts: {}), so it records a moment that may not repeat",
                    b.settle_timeouts
                        .as_ref()
                        .map(|t| t.join(", "))
                        .unwrap_or_else(|| "unknown".to_string())
                )),
                None => out.push(
                    "baseline_settle_unknown: the sidecar records no settle state (0.7.x \
                     baseline), so whether it settled cannot be established; re-save it with \
                     update:true"
                        .to_string(),
                ),
                Some(true) => {}
            }
            (true, diffs.is_empty(), out, unknown)
        }
        None => (
            false,
            false,
            vec![format!(
                "baseline_environment_unknown: {} (the baseline carries no usable environment \
                 record, so a match cannot be established; re-save it with update:true)",
                meta_state.detail()
            )],
            Vec::new(),
        ),
    };
    if let Some(aa) = aa_warning(diff.ignored_pixels, diff.ignored_clusters) {
        notes.push(aa);
    }
    if diff.mask_rects_dropped > 0 {
        notes.push(format!(
            "mask_rect_dropped: {} requested mask rect(s) were degenerate after clipping to \
             the image and were not applied",
            diff.mask_rects_dropped
        ));
    }
    let mask_coverage = if diff.total_pixels > 0 {
        diff.masked_pixels as f64 / diff.total_pixels as f64
    } else {
        0.0
    };
    if mask_coverage > 0.10 {
        notes.push(format!(
            "mask_coverage: {:.1}% of the diff area was masked; a regression inside a mask \
             is invisible",
            mask_coverage * 100.0
        ));
    }
    if !opts.mask_rects.is_empty() && (cap.dsf - 1.0).abs() > 0.001 {
        notes.push(format!(
            "mask_scale_mismatch: deviceScaleFactor {} - mask rects are device pixels of the \
             captured PNG, so they do not line up with CSS pixels",
            cap.dsf
        ));
    }
    let warning = if notes.is_empty() {
        Value::Null
    } else {
        json!(notes.join("; "))
    };
    let pixel_pass = aa_tolerated(diff.ignored_pixels, opts.allow_ignored_aa)
        && !diff.size_mismatch
        && diff.diff_pixels <= opts.max_diff_pixels
        && ratio <= opts.max_diff_ratio;
    let pixels_identical = baseline_checksum == cap.checksum;
    let pass_within_tolerance = pixel_pass && (env_match || !opts.require_environment_match);
    Ok(json!({
        "ok": true, "action": "compare", "name": safe, "updated": false,
        "pixelsIdentical": pixels_identical,
        "passWithinTolerance": pass_within_tolerance,
        "pass": pass_within_tolerance,
        "baselinePath": base.to_string_lossy(),
        "metaPath": meta_path(&safe).to_string_lossy(),
        "diffPath": match &wrote_diff { Some(p) => json!(p), None => Value::Null },
        "diffPixels": diff.diff_pixels,
        "totalPixels": diff.total_pixels,
        "ratio": ratio,
        "bbox": match &diff.bbox { Some(b) => b.clone(), None => Value::Null },
        "maxChannelDelta": diff.max_channel_delta,
        "threshold": opts.threshold,
        "maxDiffPixels": opts.max_diff_pixels,
        "maxDiffRatio": opts.max_diff_ratio,
        "antialias": opts.antialias,
        "minDiffCluster": opts.min_diff_cluster,
        "ignoredPixels": diff.ignored_pixels,
        "ignoredClusters": diff.ignored_clusters,
        "maskedPixels": diff.masked_pixels,
        "maskCoverageRatio": mask_coverage,
        "maskRectsApplied": diff.mask_rects_applied,
        "sizeMismatch": diff.size_mismatch,
        "size": {"width": diff.width, "height": diff.height},
        "baselineChecksum": baseline_checksum,
        "checksum": cap.checksum,
        "viewport": {"width": cap.width, "height": cap.height},
        "url": cap.url,
        "settled": cap.settled,
        "settleTimeouts": cap.settle_timeouts,
        "environment": {
            "match": env_match,
            "known": env_known,
            "unknownAxes": unknown_axes,
            "baseline": match meta_state.recorded() { Some(b) => b.to_json(), None => Value::Null },
            "current": current_env.to_json(),
        },
        "warning": warning,
        "scratchBackground": diff.scratch_background,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn batch3_visual_derivations_fallbacks_and_noise() {
        // Unmeasured: legacy constants stand.
        assert_eq!(derived_aa_contrast(), AA_EDGE_CONTRAST);
        assert_eq!(derived_threshold_default(), 0.1);
        assert_eq!(derived_min_diff_cluster(), 2);
        assert_eq!(derived_diff_budget_ms(800, 600), 20_000);
        // Noise moves all three.
        note_diff_noise(100);
        assert!(derived_aa_contrast() > 32);
        assert!(derived_threshold_default() > 0.1);
        assert_eq!(derived_min_diff_cluster(), 8);
        // Decode rate: 400ms for 0.48MP -> ~833ms/MP; budget for
        // 0.48MP ~= 400ms + 2s floor band.
        note_decode_ms(48, 400);
        let b = derived_diff_budget_ms(800, 600);
        assert!((2000..20_000).contains(&b), "derived budget {b}");
        // Name budget follows the token budget band.
        let nb = (crate::browser::token_char_budget() / 16).clamp(64, 512);
        assert!((64..=512).contains(&nb));
    }

    #[test]
    fn civil_from_days_is_exact() {
        assert_eq!(civil_from_days(0), (1970, 1, 1));
        assert_eq!(civil_from_days(1), (1970, 1, 2));
        assert_eq!(civil_from_days(1_700_000_000 / 86_400), (2023, 11, 14));
        assert_eq!(civil_from_days(59), (1970, 3, 1));
        assert_eq!(civil_from_days(11_016), (2000, 2, 29));
    }

    #[test]
    fn ignored_aa_can_be_made_a_pass_condition() {
        assert!(aa_tolerated(0, false), "zero ignored is a clean pass");
        assert!(!aa_tolerated(2, false), "allowIgnoredAA:false rejects 2 px");
        assert!(aa_tolerated(2, true), "allowIgnoredAA:true admits AA");
        assert!(
            !DiffOpts::default().allow_ignored_aa,
            "strictness is the default, not the opt-in"
        );
        assert!(aa_warning(0, 0).is_none(), "no ignored pixels, no warning");
        let w = aa_warning(2, 1).expect("warning names the subtraction");
        assert!(w.contains("2 pixel(s)") && w.contains("allowIgnoredAA:false"));
    }

    #[test]
    fn create_target_only_ever_asks_for_a_background_tab() {
        assert_eq!(
            create_target_params().get("background"),
            Some(&json!(true)),
            "background:true is the only spelling we send"
        );
        assert!(background_param_unsupported(
            "Invalid parameters: Failed to deserialize params.background - BINDINGS: boolean value expected"
        ));
        assert!(background_param_unsupported(
            "Unknown parameter 'background'"
        ));
        assert!(!background_param_unsupported(
            "Target with given id does not exist"
        ));
    }

    #[test]
    fn harness_receives_the_antialias_rule() {
        let opts = DiffOpts::default();
        assert!(opts.antialias, "AA is ignored by default");
        // C49: the default cluster budget derives from measured noise
        // (2 unmeasured); assert the derived contract, not the legacy
        // literal, so sibling tests feeding the noise EMA cannot
        // contaminate this wiring check.
        let expected_cluster = derived_min_diff_cluster();
        assert_eq!(
            opts.min_diff_cluster, expected_cluster,
            "default cluster budget follows the derived default"
        );
        let html = harness_html("AAA", "BBB", &opts);
        assert!(html.contains("\"antialias\":true"), "flag reaches the page");
        assert!(
            html.contains(&format!("\"minDiffCluster\":{expected_cluster}")),
            "budget reaches the page"
        );
        assert!(
            html.contains("ignoredClusters"),
            "the page reports what it ignored"
        );
        let off = DiffOpts {
            antialias: false,
            ..DiffOpts::default()
        };
        assert!(harness_html("AAA", "BBB", &off).contains("\"antialias\":false"));
    }

    #[test]
    fn compare_gate_refuses_every_path_on_unproven_backend() {
        // K02: owned Obscura unlocked (the default) proceeds on both
        // paths; re-locked Obscura and unknown/attached engines refuse.
        for update in [false, true] {
            assert!(
                visual_compare_refusal("obscura", true, update).is_none(),
                "unlocked owned obscura must proceed (update={update})"
            );
            let refusal = visual_compare_refusal("obscura", false, update)
                .expect("re-locked obscura compare must refuse on both paths");
            let prose = refusal.prose();
            assert!(
                prose.contains("file_access_unsupported"),
                "update path must hit the same gate: {prose}"
            );
            assert!(
                visual_compare_refusal("external-cdp", true, update).is_some(),
                "attached engine posture is unproven (update={update})"
            );
        }
        assert!(visual_compare_refusal("chromium", false, false).is_none());
        assert!(visual_compare_refusal("chromium", false, true).is_none());
    }

    #[test]
    fn scratch_background_claim_requires_an_accepted_background_target() {
        assert!(
            !scratch_background_claim(false),
            "no background target created (e.g. the update path) may not claim it"
        );
        assert!(
            scratch_background_claim(true),
            "an accepted background target may claim it"
        );
    }

    #[test]
    fn file_access_refusal_is_none_only_for_chromium() {
        assert!(
            file_access_refusal("chromium", false).is_none(),
            "owned chromium proceeds"
        );
        assert!(
            file_access_refusal("obscura", true).is_none(),
            "owned obscura unlocked by default proceeds (K02)"
        );
        let relocked = file_access_refusal("obscura", false).expect("re-locked obscura refused");
        let prose = relocked.prose();
        assert!(prose.contains("--allow-file-access"), "{prose}");
        assert!(prose.contains("re-locked"), "{prose}");
        assert!(
            prose.contains("HAND_OBSCURA_ALLOW_FILE_ACCESS=1"),
            "{prose}"
        );
        for backend in ["external-cdp", "unknown-engine"] {
            let refusal = file_access_refusal(backend, true).expect("unknown engine refused");
            let prose = refusal.prose();
            assert!(prose.contains("--allow-file-access"), "{prose}");
            assert!(prose.contains(backend), "{prose}");
            assert!(
                prose.contains("will not enable that flag implicitly"),
                "{prose}"
            );
        }
    }
}
