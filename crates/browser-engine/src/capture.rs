use base64::Engine as _;
use serde_json::{json, Value};

use crate::browser::Browser;

/// C08/C09 derived settle budgets: the asset race scales with the
/// measured pending count, the RAF race with the eval RTT.
pub(crate) fn derive_settle_budgets(pending: u64, rtt_ms: u64) -> (std::time::Duration, u64, u64) {
    let asset_ms = (pending * 250 + rtt_ms * 8).clamp(250, 10_000);
    let raf_ms = (rtt_ms * 2 + 16).clamp(50, 1_000);
    let cap_ms = (asset_ms * (pending.max(1)) + rtt_ms * 8).clamp(500, 30_000);
    (std::time::Duration::from_millis(cap_ms), asset_ms, raf_ms)
}

/// C11 derived restore-confirm cap/step from the RTT EMA.
pub(crate) fn derive_restore_confirm(rtt_ms: u64) -> (std::time::Duration, std::time::Duration) {
    let cap_ms = (rtt_ms * 12).clamp(250, 10_000);
    let step_ms = crate::browser::derive_poll_ms(rtt_ms, cap_ms);
    (
        std::time::Duration::from_millis(cap_ms),
        std::time::Duration::from_millis(step_ms),
    )
}

const STYLE_ID: &str = "__gladius_deterministic";

fn freeze_js() -> String {
    format!(
        r#"(() => {{
  const STYLE_ID = '{STYLE_ID}';
  const CSS = '{CSS}';
  const state = {{restore: [], skipped: [], shadowRoots: 0, frames: 0,
                 waapiPaused: 0, smilPaused: 0, mediaPaused: 0}};
  const seenAnims = new Set();
  const applyStyle = (root, doc) => {{
    try {{
      let el = root.querySelector ? root.querySelector('#' + STYLE_ID) : null;
      if (!el) {{
        el = doc.createElement('style');
        el.id = STYLE_ID;
        const target = root.nodeType === 9 ? (doc.head || doc.documentElement) : root;
        if (!target) return;
        target.appendChild(el);
      }}
      el.textContent = CSS;
      state.restore.push(() => {{ try {{ el.remove(); }} catch (e) {{}} }});
    }} catch (e) {{}}
  }};
  const pauseAnims = (root) => {{
    let anims = [];
    try {{ anims = root.getAnimations ? root.getAnimations() : []; }} catch (e) {{ return; }}
    for (const a of anims) {{
      if (seenAnims.has(a)) continue;
      seenAnims.add(a);
      try {{
        const was = a.playState;
        const at = a.currentTime;
        a.pause();
        try {{ a.currentTime = 0; }} catch (e) {{}}
        state.waapiPaused++;
        state.restore.push(() => {{
          try {{
            if (at !== null && at !== undefined) a.currentTime = at;
            if (was === 'running') a.play();
          }} catch (e) {{}}
        }});
      }} catch (e) {{}}
    }}
  }};
  const visit = (root, doc) => {{
    applyStyle(root, doc);
    pauseAnims(root);
    let svgs = [], media = [], hosts = [], frameEls = [];
    try {{
      svgs = Array.prototype.slice.call(root.querySelectorAll('svg'));
      media = Array.prototype.slice.call(root.querySelectorAll('video,audio'));
      hosts = Array.prototype.slice.call(root.querySelectorAll('*')).filter((el) => el.shadowRoot);
      frameEls = Array.prototype.slice.call(root.querySelectorAll('iframe'));
    }} catch (e) {{}}
    for (const svg of svgs) {{
      try {{
        svg.pauseAnimations();
        try {{ svg.setCurrentTime(0); }} catch (e) {{}}
        state.smilPaused++;
        state.restore.push(() => {{ try {{ svg.unpauseAnimations(); }} catch (e) {{}} }});
      }} catch (e) {{}}
    }}
    for (const m of media) {{
      try {{
        const wasPaused = m.paused;
        const t = m.currentTime;
        m.pause();
        try {{ m.currentTime = 0; }} catch (e) {{}}
        state.mediaPaused++;
        state.restore.push(() => {{
          try {{
            m.currentTime = t;
            if (!wasPaused) {{
              const p = m.play();
              if (p && p.catch) p.catch(() => {{}});
            }}
          }} catch (e) {{}}
        }});
      }} catch (e) {{}}
    }}
    for (const el of hosts) {{
      state.shadowRoots++;
      visit(el.shadowRoot, el.shadowRoot.ownerDocument || doc);
    }}
    for (const f of frameEls) {{
      let d = null;
      try {{ d = f.contentDocument; }} catch (e) {{ d = null; }}
      if (!d) {{
        if (state.skipped.indexOf('cross-origin-iframe') < 0) state.skipped.push('cross-origin-iframe');
        continue;
      }}
      state.frames++;
      visit(d, d);
    }}
  }};
  visit(document, document);
  window.__gladiusFreeze = state;
  return {{waapiPaused: state.waapiPaused, smilPaused: state.smilPaused,
           mediaPaused: state.mediaPaused, shadowRoots: state.shadowRoots,
           frames: state.frames, skipped: state.skipped}};
}})()"#
    )
}

fn freeze_restore_js() -> String {
    r#"(() => {
  const st = window.__gladiusFreeze;
  let restored = 0;
  if (st && Array.isArray(st.restore)) {
    for (let i = st.restore.length - 1; i >= 0; i--) {
      try { st.restore[i](); restored++; } catch (e) {}
    }
  }
  window.__gladiusFreeze = null;
  return restored;
})()"#
        .to_string()
}

fn style_restore_js() -> String {
    format!(
        "(() => {{ const el = document.getElementById('{STYLE_ID}'); if (el) el.remove(); \
         return document.getElementById('{STYLE_ID}') === null; }})()"
    )
}

const MOTION_JS: &str = r#"(() => {
  const out = [];
  try {
    for (const a of (document.getAnimations ? document.getAnimations() : [])) {
      let state = ''; try { state = a.playState; } catch (e) {}
      if (state !== 'running') continue;
      let name = ''; try { name = a.animationName || ''; } catch (e) {}
      if (!name) { try { name = a.id || ''; } catch (e) {} }
      if (!name) { try { name = a.constructor.name || 'animation'; } catch (e) { name = 'animation'; } }
      out.push('animation:' + name);
    }
  } catch (e) {}
  try {
    for (const v of document.querySelectorAll('video')) {
      if (v.paused || v.ended) continue;
      let id = 'video'; try { id = v.id || v.className || 'video'; } catch (e) {}
      out.push('video:' + id);
    }
  } catch (e) {}
  try { if (document.fonts && document.fonts.status === 'loading') out.push('fonts-loading'); } catch (e) {}
  return out;
})()"#;

const SHOT_FREEZE_JS: &str = r#"(() => {
  const paused = [];
  const restore = [];
  try {
    for (const a of (document.getAnimations ? document.getAnimations() : [])) {
      let state = ''; try { state = a.playState; } catch (e) {}
      if (state !== 'running') continue;
      let name = ''; try { name = a.animationName || ''; } catch (e) {}
      if (!name) { try { name = a.id || ''; } catch (e) {} }
      if (!name) { try { name = a.constructor.name || 'animation'; } catch (e) { name = 'animation'; } }
      let at = null; try { at = a.currentTime; } catch (e) {}
      try { a.pause(); } catch (e) { continue; }
      paused.push('animation:' + name);
      restore.push(() => { try { if (at !== null && at !== undefined) a.currentTime = at; a.play(); } catch (e) {} });
    }
  } catch (e) {}
  try {
    for (const v of document.querySelectorAll('video')) {
      if (v.paused || v.ended) continue;
      let id = 'video'; try { id = v.id || v.className || 'video'; } catch (e) {}
      let at = null; try { at = v.currentTime; } catch (e) {}
      try { v.pause(); } catch (e) { continue; }
      paused.push('video:' + id);
      restore.push(() => { try {
        if (at !== null && at !== undefined) v.currentTime = at;
        const p = v.play(); if (p && p.catch) p.catch(() => {});
      } catch (e) {} });
    }
  } catch (e) {}
  const style = document.createElement('style');
  style.id = '__hand_shot_freeze';
  style.textContent = '*,*::before,*::after{animation-play-state:paused!important;transition:none!important;transition-duration:0s!important;caret-color:transparent!important;scroll-behavior:auto!important;}';
  try { (document.head || document.documentElement).appendChild(style); } catch (e) {}
  restore.push(() => { try { style.remove(); } catch (e) {} });
  // Bounded page-side self-restore. If the Rust future is dropped by a cancel
  // (no normal-path restore can run), the timer restores this freeze anyway.
  // The closure captures `restore` by value so a later freeze overwriting the
  // registry cannot make this timer undo the wrong set of closures.
  const timer = setTimeout(() => {
    for (let i = restore.length - 1; i >= 0; i--) {
      try { restore[i](); } catch (e) {}
    }
    if (window.__handShotFreeze && window.__handShotFreeze.restore === restore) {
      window.__handShotFreeze = null;
    }
  }, 60000);
  window.__handShotFreeze = {restore: restore, timer: timer};
  return paused;
})()"#;

const SHOT_FREEZE_RESTORE_JS: &str = r#"(() => {
  const st = window.__handShotFreeze;
  let restored = 0;
  if (st && st.timer) { try { clearTimeout(st.timer); } catch (e) {} }
  if (st && Array.isArray(st.restore)) {
    for (let i = st.restore.length - 1; i >= 0; i--) {
      try { st.restore[i](); restored++; } catch (e) {}
    }
  }
  window.__handShotFreeze = null;
  return restored;
})()"#;

pub(crate) async fn shot_motion(browser: &Browser) -> Vec<String> {
    match browser.eval(MOTION_JS).await {
        Ok(Value::Array(items)) => items
            .iter()
            .filter_map(|v| v.as_str().map(str::to_string))
            .collect(),
        _ => Vec::new(),
    }
}

pub(crate) async fn apply_shot_freeze(browser: &Browser) -> Vec<String> {
    match browser.eval(SHOT_FREEZE_JS).await {
        Ok(Value::Array(items)) => items
            .iter()
            .filter_map(|v| v.as_str().map(str::to_string))
            .collect(),
        _ => Vec::new(),
    }
}

pub(crate) async fn restore_shot_freeze(browser: &Browser) {
    if let Err(e) = browser.eval(SHOT_FREEZE_RESTORE_JS).await {
        warn(&format!(
            "screenshot: could not undo the motion freeze: {e}"
        ));
    }
}

const CSS: &str = "*,*::before,*::after{animation:none!important;animation-delay:0s!important;animation-duration:0s!important;animation-iteration-count:1!important;transition:none!important;transition-delay:0s!important;transition-duration:0s!important;caret-color:transparent!important;scroll-behavior:auto!important;overflow-anchor:none!important;}html,body{scrollbar-gutter:auto!important;}::-webkit-scrollbar{width:0!important;height:0!important;display:none!important;}";

fn settle_js(asset_ms: u64, raf_ms: u64) -> String {
    SETTLE_JS_TEMPLATE
        .replace("{ASSET_MS}", &asset_ms.to_string())
        .replace("{RAF_MS}", &raf_ms.to_string())
}

const SETTLE_JS_TEMPLATE: &str = r#"(() => {
  const timeouts = [];
  const race = (name, ms, wait) => new Promise((resolve) => {
    let finished = false;
    const end = (late) => {
      if (finished) return;
      finished = true;
      if (late) timeouts.push(name);
      resolve(true);
    };
    const timer = setTimeout(() => end(true), ms);
    try { wait(() => { clearTimeout(timer); end(false); }); } catch (e) { clearTimeout(timer); end(false); }
  });
  return (async () => {
    const facesLoading = () => {
      try {
        return Array.from(document.fonts).filter((f) => f.status === 'loading');
      } catch (e) { return []; }
    };
    await race('fonts', {ASSET_MS}, (ok) => {
      const check = () => {
        let pending = [];
        try { pending = facesLoading(); } catch (e) { ok(); return; }
        if (pending.length === 0) { ok(); return; }
        try {
          Promise.all(pending.map((f) => {
            try { return f.loaded.catch(() => {}); } catch (e) { return null; }
          })).then(check, check);
        } catch (e) { ok(); }
      };
      check();
    });
    const fontsPending = facesLoading().length;
    if (fontsPending > 0 && timeouts.indexOf('fonts') < 0) timeouts.push('fonts');
    const imgs = Array.prototype.slice.call(document.images || []);
    for (const i of imgs) {
      if (i.complete) continue;
      await race('images', {ASSET_MS}, (ok) => {
        i.addEventListener('load', () => ok(), {once: true});
        i.addEventListener('error', () => ok(), {once: true});
      });
    }
    await race('raf', {RAF_MS}, (ok) => requestAnimationFrame(() => ok()));
    await race('raf', {RAF_MS}, (ok) => requestAnimationFrame(() => ok()));
    return {settled: timeouts.length === 0, timeouts: timeouts, fontsPending: fontsPending};
  })();
})()"#;

pub(crate) async fn apply_freeze(browser: &Browser) -> Value {
    match browser.eval(&freeze_js()).await {
        Ok(v) => {
            if v.is_null() {
                warn("deterministic capture: the freeze walk returned no state");
            }
            v
        }
        Err(e) => {
            warn(&format!("deterministic capture: freeze walk failed: {e}"));
            Value::Null
        }
    }
}

pub(crate) async fn restore_freeze(browser: &Browser) {
    if let Err(e) = browser.eval(&freeze_restore_js()).await {
        warn(&format!(
            "deterministic capture: could not undo the freeze walk: {e}"
        ));
    }
}

async fn live_metrics(browser: &Browser) -> Value {
    browser
        .eval("[window.innerWidth, window.innerHeight, window.devicePixelRatio, location.href]")
        .await
        .unwrap_or(Value::Null)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Format {
    #[default]
    Png,
    Jpeg,
    WebP,
}

impl Format {
    pub fn name(self) -> &'static str {
        match self {
            Format::Png => "png",
            Format::Jpeg => "jpeg",
            Format::WebP => "webp",
        }
    }

    pub fn mime(self) -> &'static str {
        match self {
            Format::Png => "image/png",
            Format::Jpeg => "image/jpeg",
            Format::WebP => "image/webp",
        }
    }

    pub fn takes_quality(self) -> bool {
        matches!(self, Format::Jpeg | Format::WebP)
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Clip {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

pub struct Options {
    pub full_page: bool,
    pub deterministic: bool,
    pub width: Option<i64>,
    pub height: Option<i64>,
    pub clip: Option<Clip>,
    pub format: Format,
    pub quality: Option<u8>,
    pub scale: f64,
    pub omit_background: bool,
}

impl Default for Options {
    fn default() -> Self {
        Options {
            full_page: false,
            deterministic: false,
            width: None,
            height: None,
            clip: None,
            format: Format::Png,
            quality: None,
            scale: 1.0,
            omit_background: false,
        }
    }
}

pub struct Capture {
    pub base64: String,
    pub bytes: Vec<u8>,
    pub checksum: String,
    pub width: i64,
    pub height: i64,
    pub png_width: i64,
    pub png_height: i64,
    pub dsf: f64,
    pub url: String,
    pub deterministic: bool,
    pub format: Format,
    pub reduced_motion_emulated: bool,
    pub settled: bool,
    pub settle_timeouts: Vec<String>,
    pub freeze: Value,
    pub fonts_pending: i64,
}

impl Capture {
    pub fn meta(&self) -> Value {
        let mut m = serde_json::Map::new();
        m.insert("mimeType".to_string(), json!(self.format.mime()));
        m.insert("format".to_string(), json!(self.format.name()));
        m.insert("bytes".to_string(), json!(self.bytes.len() as i64));
        if self.png_width > 0 {
            m.insert(
                "size".to_string(),
                json!({"width": self.png_width, "height": self.png_height}),
            );
        }
        if self.deterministic {
            m.insert("deterministic".to_string(), json!(true));
            m.insert(
                "viewport".to_string(),
                json!({"width": self.width, "height": self.height}),
            );
            m.insert("deviceScaleFactor".to_string(), json!(self.dsf));
            m.insert("url".to_string(), json!(self.url));
            m.insert("checksum".to_string(), json!(self.checksum));
            m.insert(
                "reducedMotionEmulated".to_string(),
                json!(self.reduced_motion_emulated),
            );
            m.insert("settled".to_string(), json!(self.settled));
            m.insert("settleTimeouts".to_string(), json!(self.settle_timeouts));
            m.insert("freeze".to_string(), self.freeze.clone());
            m.insert("freezeMode".to_string(), json!("animation-none"));
            m.insert("fontsPending".to_string(), json!(self.fonts_pending));
        }
        Value::Object(m)
    }
}

pub(crate) fn warn(msg: &str) {
    err_eprintln!("EWARN", "[gladius] warn: {msg}");
}

pub(crate) fn test_delay_ms() -> Option<u64> {
    std::env::var("GLADIUS_TEST_CRITICAL_DELAY_MS")
        .ok()
        .and_then(|v| v.trim().parse::<u64>().ok())
        .filter(|ms| *ms > 0)
}

pub(crate) async fn maybe_test_delay() {
    if let Some(ms) = test_delay_ms() {
        tokio::time::sleep(std::time::Duration::from_millis(ms)).await;
    }
}

static MEDIA_EMU: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);

fn media_emu_known() -> Option<bool> {
    use std::sync::atomic::Ordering;
    match MEDIA_EMU.load(Ordering::SeqCst) {
        1 => Some(true),
        2 => Some(false),
        _ => None,
    }
}

fn media_emu_remember(supported: bool) {
    use std::sync::atomic::Ordering;
    MEDIA_EMU.store(if supported { 1 } else { 2 }, Ordering::SeqCst);
}

fn method_missing(err: &str) -> bool {
    err.contains("-32601") || err.contains("wasn't found") || err.contains("was not found")
}

fn clear_media_params() -> Value {
    json!({"media": "", "features": []})
}

fn test_drop_media_clears() -> u32 {
    std::env::var("GLADIUS_TEST_DROP_MEDIA_CLEAR")
        .ok()
        .and_then(|v| v.trim().parse::<u32>().ok())
        .unwrap_or(0)
}

fn take_dropped_clear() -> bool {
    use std::sync::atomic::{AtomicU32, Ordering};
    static REMAINING: AtomicU32 = AtomicU32::new(0);
    if REMAINING.load(Ordering::SeqCst) == 0 {
        let want = test_drop_media_clears();
        if want == 0 {
            return false;
        }
        REMAINING.store(want, Ordering::SeqCst);
    }
    REMAINING
        .try_update(Ordering::SeqCst, Ordering::SeqCst, |n| n.checked_sub(1))
        .is_ok()
}

fn restore_probe_js() -> String {
    format!(
        "[window.innerWidth, window.innerHeight, window.devicePixelRatio, \
          document.getElementById('{STYLE_ID}') === null, \
          matchMedia('(prefers-reduced-motion: reduce)').matches]"
    )
}

async fn confirm_restored(browser: &Browser, expect: (i64, i64, f64, bool)) -> bool {
    let (ew, eh, edpr, e_reduce) = expect;
    let expr = restore_probe_js();
    // C11: cap/step derived from the RTT EMA (was fixed 2s/10ms).
    let (cap, step) = derive_restore_confirm(browser.measured_rtt_ms().await);
    let deadline = std::time::Instant::now() + cap;
    loop {
        if let Ok(v) = browser.eval(&expr).await {
            let a = v.as_array().cloned().unwrap_or_default();
            let num = |i: usize| a.get(i).and_then(|x| x.as_f64());
            let style_gone = a.get(3).and_then(|x| x.as_bool()) == Some(true);
            let reduced_motion_restored = a.get(4).and_then(|x| x.as_bool()) == Some(e_reduce);
            let size_ok = num(0) == Some(ew as f64) && num(1) == Some(eh as f64);
            let dpr_ok = num(2).map(|d| (d - edpr).abs() < 0.001).unwrap_or(false);
            if size_ok && dpr_ok && style_gone && reduced_motion_restored {
                return true;
            }
        }
        if std::time::Instant::now() >= deadline {
            return false;
        }
        tokio::time::sleep(step).await;
    }
}

pub fn checksum(bytes: &[u8]) -> String {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in bytes {
        h ^= u64::from(*b);
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    format!("{h:016x}")
}

fn shot_params(opts: &Options) -> Value {
    let mut p = serde_json::Map::new();
    p.insert("format".to_string(), json!(opts.format.name()));
    if let Some(c) = opts.clip {
        p.insert(
            "clip".to_string(),
            json!({"x": c.x, "y": c.y, "width": c.width, "height": c.height, "scale": opts.scale}),
        );
        p.insert("captureBeyondViewport".to_string(), json!(true));
    } else if opts.full_page {
        p.insert("captureBeyondViewport".to_string(), json!(true));
    }
    p.insert("fromSurface".to_string(), json!(true));
    if opts.omit_background {
        p.insert("omitBackground".to_string(), json!(true));
    }
    if opts.format.takes_quality() {
        if let Some(q) = opts.quality {
            p.insert("quality".to_string(), json!(q));
        }
    }
    Value::Object(p)
}

fn decode(r: &Value, deterministic: bool, format: Format) -> Result<Capture, String> {
    let data = r
        .get("data")
        .and_then(|v| v.as_str())
        .ok_or("screenshot: no data returned".to_string())?;
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(data.as_bytes())
        .map_err(|e| format!("screenshot: capture payload is not valid base64: {e}"))?;
    let sum = checksum(&bytes);
    let (png_width, png_height) = image_size(&bytes, format).unwrap_or((0, 0));
    Ok(Capture {
        base64: data.to_string(),
        bytes,
        checksum: sum,
        width: 0,
        height: 0,
        png_width,
        png_height,
        dsf: 1.0,
        url: String::new(),
        deterministic,
        format,
        reduced_motion_emulated: false,
        settled: true,
        settle_timeouts: Vec::new(),
        freeze: Value::Null,
        fonts_pending: 0,
    })
}

fn png_size(bytes: &[u8]) -> Option<(i64, i64)> {
    const SIG: [u8; 8] = [0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a];
    if bytes.len() < 24 || bytes[..8] != SIG || &bytes[12..16] != b"IHDR" {
        return None;
    }
    let w = u32::from_be_bytes(bytes[16..20].try_into().ok()?) as i64;
    let h = u32::from_be_bytes(bytes[20..24].try_into().ok()?) as i64;
    Some((w, h))
}

fn jpeg_size(bytes: &[u8]) -> Option<(i64, i64)> {
    if bytes.len() < 4 || bytes[0] != 0xFF || bytes[1] != 0xD8 {
        return None;
    }
    let mut i = 2usize;
    while i + 9 < bytes.len() {
        if bytes[i] != 0xFF {
            i += 1;
            continue;
        }
        let marker = bytes[i + 1];
        if marker == 0xD8 || marker == 0x01 || (0xD0..=0xD7).contains(&marker) {
            i += 2;
            continue;
        }
        if marker == 0xDA {
            break;
        }
        let len = u16::from_be_bytes([bytes[i + 2], bytes[i + 3]]) as usize;
        if len < 2 || i + 2 + len > bytes.len() {
            break;
        }
        let sof = (0xC0..=0xCF).contains(&marker) && !matches!(marker, 0xC4 | 0xC8 | 0xCC);
        if sof && len >= 7 {
            let h = u16::from_be_bytes([bytes[i + 5], bytes[i + 6]]) as i64;
            let w = u16::from_be_bytes([bytes[i + 7], bytes[i + 8]]) as i64;
            if w > 0 && h > 0 {
                return Some((w, h));
            }
        }
        i += 2 + len;
    }
    None
}

fn webp_size(bytes: &[u8]) -> Option<(i64, i64)> {
    if bytes.len() < 16 || &bytes[..4] != b"RIFF" || &bytes[8..12] != b"WEBP" {
        return None;
    }
    match &bytes[12..16] {
        b"VP8X" if bytes.len() >= 30 => {
            let w = 1 + bytes[24] as i64 + (bytes[25] as i64) * 256 + (bytes[26] as i64) * 65536;
            let h = 1 + bytes[27] as i64 + (bytes[28] as i64) * 256 + (bytes[29] as i64) * 65536;
            Some((w, h))
        }
        b"VP8 " if bytes.len() >= 30 => {
            let w = u16::from_le_bytes([bytes[26], bytes[27]]) as i64 & 0x3fff;
            let h = u16::from_le_bytes([bytes[28], bytes[29]]) as i64 & 0x3fff;
            Some((w, h))
        }
        b"VP8L" if bytes.len() >= 25 => {
            let bits = bytes[21] as i64
                | ((bytes[22] as i64) * 256)
                | ((bytes[23] as i64) * 65536)
                | ((bytes[24] as i64) * 16_777_216);
            Some(((bits & 0x3fff) + 1, ((bits >> 14) & 0x3fff) + 1))
        }
        _ => None,
    }
}

fn image_size(bytes: &[u8], format: Format) -> Option<(i64, i64)> {
    match format {
        Format::Png => png_size(bytes),
        Format::Jpeg => jpeg_size(bytes),
        Format::WebP => webp_size(bytes),
    }
}

async fn restore_metrics(browser: &Browser, prior: Option<&Value>) {
    match prior {
        Some(p) => {
            if let Err(e) = browser
                .command("Emulation.setDeviceMetricsOverride", p.clone(), true)
                .await
            {
                warn(&format!(
                    "deterministic capture: could not restore the prior viewport override: {e}"
                ));
            }
        }
        None => {
            if let Err(e) = browser
                .command("Emulation.clearDeviceMetricsOverride", json!({}), true)
                .await
            {
                warn(&format!(
                    "deterministic capture: could not clear the metrics override: {e}"
                ));
            }
        }
    }
}

pub async fn capture(browser: &Browser, opts: &Options) -> Result<Capture, String> {
    let _serial = browser
        .capture_lock()
        .await
        .map_err(|e| format!("screenshot: {e}"))?;
    if !opts.deterministic {
        let r = browser
            .command("Page.captureScreenshot", shot_params(opts), true)
            .await?;
        return decode(&r, false, opts.format);
    }

    let prior = browser.viewport_override().await;
    // C06: the fallback viewport is the engine readback; when the
    // readback fails no override is invented (and none is applied
    // unless the caller asked for an explicit size).
    let readback = browser.viewport_readback().await.ok();
    let (vw, vh, vdpr) = readback.unwrap_or((0, 0, 1.0));
    let base_reduce = browser
        .eval("matchMedia('(prefers-reduced-motion: reduce)').matches")
        .await
        .ok()
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let width = opts.width.unwrap_or(vw).max(1);
    let height = opts.height.unwrap_or(vh).max(1);
    // C07: dsf from the launch/viewport readback, not forced 1.
    let det_dsf = if vdpr > 0.0 { vdpr } else { 1.0 };
    let applied_override = readback.is_some() || opts.width.is_some() || opts.height.is_some();
    if applied_override {
        browser
            .command(
                "Emulation.setDeviceMetricsOverride",
                json!({"width": width, "height": height, "deviceScaleFactor": det_dsf, "mobile": false}),
                true,
            )
            .await?;
    } else {
        warn(
            "deterministic capture: viewport readback unavailable; proceeding without an invented override",
        );
    }
    let mut media_emulated = media_emu_known().unwrap_or(true);
    if media_emulated {
        match browser
            .command(
                "Emulation.setEmulatedMedia",
                json!({"features": [{"name": "prefers-reduced-motion", "value": "reduce"}]}),
                true,
            )
            .await
        {
            Ok(_) => media_emu_remember(true),
            Err(e) if method_missing(&e) => {
                media_emu_remember(false);
                media_emulated = false;
                warn(
                    "deterministic capture: this engine has no Emulation.setEmulatedMedia; \
                     prefers-reduced-motion is not emulated - the freeze stylesheet still \
                     stops CSS animation",
                );
            }
            Err(e) => warn(&format!(
                "deterministic capture: setEmulatedMedia failed: {e} (preference left as-is)"
            )),
        }
    }
    let freeze = apply_freeze(browser).await;
    maybe_test_delay().await;
    let mut settle_timeouts: Vec<String> = Vec::new();
    let mut fonts_pending: i64 = 0;
    // C08/C09: pending fonts/images measured first; the settle cap
    // and per-asset races derive from that count and the RTT EMA.
    let pending = browser
        .eval("(() => { let f = 0; try { f = Array.from(document.fonts || []).filter((x) => x.status === 'loading').length; } catch (e) {} let i = 0; try { i = Array.from(document.images || []).filter((x) => !x.complete).length; } catch (e) {} return f + i; })()")
        .await
        .ok()
        .and_then(|v| v.as_u64())
        .unwrap_or(0);
    let (settle_cap, asset_ms, raf_ms) =
        derive_settle_budgets(pending, browser.measured_rtt_ms().await);
    match tokio::time::timeout(settle_cap, browser.eval(&settle_js(asset_ms, raf_ms))).await {
        Ok(Ok(v)) => {
            for t in v
                .get("timeouts")
                .and_then(|a| a.as_array())
                .cloned()
                .unwrap_or_default()
            {
                if let Some(s) = t.as_str() {
                    settle_timeouts.push(s.to_string());
                }
            }
            fonts_pending = v.get("fontsPending").and_then(|n| n.as_i64()).unwrap_or(0);
        }
        Ok(Err(e)) => {
            warn(&format!(
                "deterministic capture: the settle script could not run: {e} (recording settleCap)"
            ));
            settle_timeouts.push("settleCap".to_string());
        }
        Err(_) => {
            warn("deterministic capture: settle exceeded its budget (proceeding with the shot)");
            settle_timeouts.push("settleCap".to_string());
        }
    }
    let live = live_metrics(browser).await;
    let shot = browser
        .command("Page.captureScreenshot", shot_params(opts), true)
        .await;

    restore_freeze(browser).await;
    if let Err(e) = browser.eval(&style_restore_js()).await {
        warn(&format!(
            "deterministic capture: could not remove the freeze stylesheet: {e}"
        ));
    }
    if media_emulated {
        if take_dropped_clear() {
            warn("test hook: dropped the media clear (GLADIUS_TEST_DROP_MEDIA_CLEAR)");
        } else if let Err(e) = browser
            .command("Emulation.setEmulatedMedia", clear_media_params(), true)
            .await
        {
            warn(&format!(
                "deterministic capture: could not clear emulated media: {e}"
            ));
        }
    }
    if applied_override {
        restore_metrics(browser, prior.as_ref()).await;
    }

    let expectation = (vw, vh, vdpr, base_reduce);
    if !confirm_restored(browser, expectation).await {
        warn(
            "deterministic capture: page did not confirm the restored state within the derived confirm budget; \
             re-applying the restore once",
        );
        if let Err(e) = browser.eval(&style_restore_js()).await {
            warn(&format!(
                "deterministic capture: retry could not remove the freeze stylesheet: {e}"
            ));
        }
        if media_emulated {
            if let Err(e) = browser
                .command("Emulation.setEmulatedMedia", clear_media_params(), true)
                .await
            {
                warn(&format!(
                    "deterministic capture: retry could not clear emulated media: {e}"
                ));
            }
        }
        if applied_override {
            restore_metrics(browser, prior.as_ref()).await;
        }
        if !confirm_restored(browser, expectation).await {
            warn(
                "deterministic capture: page still reports the emulated state after a retry \
                 (the next read-back shows the truth)",
            );
        }
    }

    let mut cap = decode(&shot?, true, opts.format)?;
    cap.reduced_motion_emulated = media_emulated;
    cap.settled = settle_timeouts.is_empty();
    cap.settle_timeouts = settle_timeouts;
    cap.freeze = freeze;
    cap.fonts_pending = fonts_pending;
    let arr = live.as_array().cloned().unwrap_or_default();
    let num = |i: usize| arr.get(i).and_then(|v| v.as_f64());
    cap.width = num(0).map(|v| v as i64).unwrap_or(width);
    cap.height = num(1).map(|v| v as i64).unwrap_or(height);
    cap.dsf = num(2).unwrap_or(1.0);
    cap.url = arr
        .get(3)
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    Ok(cap)
}

#[cfg(test)]
mod tests {
    use super::png_size;

    #[test]
    fn png_size_reads_ihdr_big_endian() {
        let mut png = vec![
            0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a, 0, 0, 0, 13, b'I', b'H', b'D', b'R',
        ];
        png.extend_from_slice(&640u32.to_be_bytes());
        png.extend_from_slice(&480u32.to_be_bytes());
        assert_eq!(png_size(&png), Some((640, 480)));
        assert_eq!(png_size(b"not a png"), None);
    }
}
