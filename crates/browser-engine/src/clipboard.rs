//! Page-clipboard read and write through the page's own navigator.clipboard.
//!
//! This is a hand addition to the pinned Gladius engine (like contexts,
//! trace, metrics): the tool table and the CDP call sequence are ours.
//! Read and write go through the page's navigator.clipboard via
//! Runtime.evaluate. In Chromium navigator.clipboard IS the Windows system
//! clipboard, so a write REPLACES the owner's current clipboard text: the old
//! text is not snapshotted and is not restored. No Windows clipboard API is
//! called by hand and no desktop input is synthesised. Because a write is
//! destructive it is opt-in with allow_clipboard:true; a read needs no flag.
//! Permission is granted with Browser.grantPermissions scoped to the page's
//! browser context and real origin, once per (context, origin, tier):
//! reads grant only clipboardReadWrite, writes grant clipboardReadWrite
//! plus clipboardSanitizedWrite and only after the write policy gate.

use std::collections::HashSet;
use std::sync::LazyLock;

use serde_json::{json, Value};
use tokio::sync::Mutex;

use base64::Engine as _;

use crate::browser::Browser;
use crate::tools::{check_unknown, ok_text, optional_string_arg, ToolCode, ToolErr, ToolReason};

/// One mebibyte, in UTF-8 bytes. Applies to a write text and to the text
/// returned by a read (which is cut at a character boundary, never mid-char).
pub(crate) const CLIPBOARD_CAP_BYTES: usize = 1024 * 1024;

/// Byte cap for a clipboard PNG, in raw PNG bytes. Replies and oversize errors state it as `capBytes`/`cap`.
pub(crate) const CLIPBOARD_IMAGE_CAP_BYTES: usize = 8 * 1024 * 1024;

const PNG_MIME: &str = "image/png";
const UNSUPPORTED_CLIPBOARD_TYPE: &str = "unsupported_clipboard_type";

/// Grants already made, keyed by (browser instance id, engine generation,
/// browserContextId or "" for the legacy default context, origin, tier).
/// Instance+generation (Browser::id/generation, bumped per launch in
/// install) stop a fresh engine after close/relaunch hitting a stale
/// legacy entry. Named-context entries are pruned at grant time once
/// their context id leaves the excluded-context registry.
type GrantKey = (u64, u64, String, String, &'static str);
static GRANTED_PERMISSIONS: LazyLock<Mutex<HashSet<GrantKey>>> =
    LazyLock::new(|| Mutex::new(HashSet::new()));

/// The wire code the desktop engine uses for its ungated clipboard_set
/// (desktop-engine/src/gate.rs NO_CLIPBOARD_POLICY). A page-side
/// navigator.clipboard.write is the same destructive act, so it refuses with
/// the same code.
const NO_CLIPBOARD_POLICY: &str = "no_clipboard_policy";

/// Frozen tool contract for browser_clipboard.
pub fn schema() -> Value {
    json!({
        "name": "clipboard",
        "title": "Clipboard",
        "description": "Read or write the system clipboard through the page's own navigator.clipboard (Runtime.evaluate with awaitPromise:true and userGesture:true; CDP Browser.grantPermissions scoped to the page's browser context and real origin (reads grant only clipboardReadWrite; writes, after the allow_clipboard gate, grant clipboardReadWrite+clipboardSanitizedWrite)). In Chromium navigator.clipboard IS the Windows clipboard: action=read returns the system clipboard text through the page API capped at 1 MiB with truncated when it was cut, while action=write REPLACES the owner's current system clipboard text - the previous contents are not snapshotted and are not restored. No Windows clipboard API is called by hand and no desktop input is synthesised. Because a write is destructive it is opt-in: pass allow_clipboard:true (default false); without it action=write is refused with typed no_clipboard_policy before any permission grant or page evaluation, and nothing is written. A write requires non-empty text capped at 1 MiB (a larger value is typed too_large before the page is touched); a rejected clipboard call is typed clipboard_unavailable with the page's own error message. action=write_image writes one image/png ClipboardItem (exactly one of path=<absolute PNG file> or image_base64=<raw or data:image/png;base64,... PNG bytes>, optional mime_type image/png only) and action=read_image writes the clipboard image/png to path=<absolute PNG file>, returning path, bytes, sha256 and width/height - pixels go to that file, never into the reply text; image bytes are capped at 8388608 with typed too_large naming capBytes, a non-PNG or other mime is typed unsupported_clipboard_type, and image writes need allow_clipboard:true like text writes. context=<name> reads or writes a page of that NAMED isolated browser context (page= selects a specific page); without context= the active legacy page is used. about:blank and data: pages have no real origin and are refused.",
        "inputSchema": {"type": "object", "properties": {
            "action": {"type": "string", "enum": ["read", "write", "read_image", "write_image"]},
            "text": {"type": "string", "description": "required and non-empty for write; must be absent for read, read_image and write_image"},
            "path": {"type": "string", "description": "write_image: absolute PNG file to read (exactly one of path/image_base64); read_image: absolute PNG file to write, must not already exist"},
            "image_base64": {"type": "string", "description": "write_image alternative to path: raw base64 PNG bytes, or a data:image/png;base64,... URL"},
            "mime_type": {"type": "string", "description": "image actions only; only image/png (the default) is supported, anything else is unsupported_clipboard_type"},
            "context": {"type": "string", "description": "target a page of this named isolated browser context instead of the legacy page"},
            "page": {"type": "string", "description": "targetId of the context page; required when the context holds more than one page"},
            "allow_clipboard": {"type": "boolean", "default": false,
                "description": "opt in to action=write replacing the owner's Windows system clipboard text; without it the write is refused no_clipboard_policy and nothing is touched; action=read never needs it"}
        }, "required": ["action"], "additionalProperties": false},
        "outputSchema": {"type": "object", "properties": {
            "ok": {"type": "boolean"},
            "action": {"type": "string", "enum": ["read", "write"]},
            "text": {"type": "string"},
            "chars": {"type": "integer", "minimum": 0},
            "truncated": {"type": "boolean"},
            "path": {"type": "string"},
            "bytes": {"type": "integer", "minimum": 0},
            "sha256": {"type": "string"},
            "width": {"type": "integer", "minimum": 0},
            "height": {"type": "integer", "minimum": 0},
            "mimeType": {"type": "string"},
            "capBytes": {"type": "integer", "minimum": 0},
            "url": {"type": "string"},
            "origin": {"type": "string"},
            "systemClipboard": {"type": "boolean",
                "description": "true on every reply: the read/write went through the page's navigator.clipboard, which in Chromium is the Windows system clipboard"}
        }, "required": ["ok", "action", "chars", "url", "origin", "systemClipboard"], "additionalProperties": false},
        "annotations": {"readOnlyHint": false, "destructiveHint": false, "idempotentHint": false, "openWorldHint": false}
    })
}

fn invalid(prose: String, reason: ToolReason, arg: &str) -> ToolErr {
    ToolErr::typed(
        prose,
        json!({"code": ToolCode::InvalidArgs.as_str(), "reason": reason.as_str(),
               "tool": "browser_clipboard", "arg": arg}),
    )
}

/// The CDP permission is scoped to an origin, not a full URL. Real
/// http(s) origins and the file:// origin qualify: about:blank and data:
/// (and any other opaque scheme) have no origin to grant and are refused
/// at the call site.
fn origin_of(url: &str) -> Option<String> {
    let trimmed = url.trim();
    let (scheme, rest) = trimmed.split_once("://")?;
    let scheme_lc = scheme.to_ascii_lowercase();
    if scheme_lc == "file" {
        return Some("file://".to_string());
    }
    if !matches!(scheme_lc.as_str(), "http" | "https") {
        return None;
    }
    let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let authority = &rest[..end];
    let host = authority.rsplit('@').next().unwrap_or(authority);
    if host.is_empty() {
        return None;
    }
    Some(format!("{}://{}", scheme.to_ascii_lowercase(), host))
}

/// Minimum CDP permissions per tier. CDP has no read-only clipboard
/// permission type, so reads grant exactly clipboardReadWrite (the
/// read-capable grant) and never clipboardSanitizedWrite; writes, gated
/// by allow_clipboard:true at the call site, grant both.
fn permission_tier(is_write: bool) -> (&'static str, &'static [&'static str]) {
    if is_write {
        ("write", &["clipboardReadWrite", "clipboardSanitizedWrite"])
    } else {
        ("read", &["clipboardReadWrite"])
    }
}

fn grant_key(
    browser_id: u64,
    generation: u64,
    context_id: Option<&str>,
    origin: &str,
    is_write: bool,
) -> (u64, u64, String, String, &'static str) {
    (
        browser_id,
        generation,
        context_id.unwrap_or("").to_string(),
        origin.to_string(),
        permission_tier(is_write).0,
    )
}

/// Grant clipboard permission once per (context, origin, tier). The mutex
/// is held across the CDP send so two concurrent calls on one key cannot
/// both grant; a second call returns without sending another command.
/// `context_id` is the page's browserContextId (None = legacy default
/// context, granted without the parameter). Stale named-context entries
/// whose id left the excluded-context registry are pruned first.
async fn ensure_permission(
    browser: &Browser,
    origin: &str,
    context_id: Option<&str>,
    is_write: bool,
) -> Result<(), ToolErr> {
    let key = grant_key(
        browser.id(),
        browser.generation(),
        context_id,
        origin,
        is_write,
    );
    let mut granted = GRANTED_PERMISSIONS.lock().await;
    let live_contexts: HashSet<String> = browser.excluded_browser_contexts().into_keys().collect();
    granted.retain(|(bid, gen, ctx, _, _)| {
        (*bid == browser.id() && *gen == browser.generation())
            || (!ctx.is_empty() && live_contexts.contains(ctx))
    });
    if granted.contains(&key) {
        return Ok(());
    }
    let want_write = is_write
        || granted.contains(&grant_key(
            browser.id(),
            browser.generation(),
            context_id,
            origin,
            true,
        ));
    let permissions = permission_tier(want_write).1;
    let mut params = json!({"origin": origin, "permissions": permissions});
    if let Some(id) = context_id {
        params
            .as_object_mut()
            .expect("params object")
            .insert("browserContextId".to_string(), json!(id));
    }
    browser
        .command("Browser.grantPermissions", params, false)
        .await
        .map_err(|e| {
            ToolErr::fallback(format!(
                "browser_clipboard: Browser.grantPermissions for {origin} failed: {e}"
            ))
        })?;
    granted.insert(key);
    Ok(())
}

/// One Runtime.evaluate on the selected realm: the active page session for
/// the legacy page, the context page's own session when context= was used
/// (the same session eval_in_session reads). userGesture is added here
/// because the shared eval helpers do not pass it and writeText needs it.
/// exceptionDetails is always a typed clipboard_unavailable naming the
/// page's own message, never a silent empty string.
async fn evaluate_clipboard(
    browser: &Browser,
    session: Option<&str>,
    expression: &str,
) -> Result<Value, ToolErr> {
    let params = json!({
        "expression": expression,
        "awaitPromise": true,
        "userGesture": true,
        "returnByValue": true
    });
    let reply = match session {
        Some(sid) => {
            browser
                .cdp_raw("Runtime.evaluate", params, Some(sid.to_string()))
                .await
        }
        None => browser.command("Runtime.evaluate", params, true).await,
    }
    .map_err(|e| ToolErr::fallback(format!("browser_clipboard: Runtime.evaluate failed: {e}")))?;
    if let Some(ex) = reply.get("exceptionDetails") {
        let message = ex
            .pointer("/exception/description")
            .and_then(Value::as_str)
            .or_else(|| ex.get("text").and_then(Value::as_str))
            .unwrap_or("unknown clipboard error")
            .to_string();
        return Err(ToolErr::typed(
            format!("browser_clipboard: navigator.clipboard rejected: {message}"),
            json!({"code": ToolCode::ClipboardUnavailable.as_str(),
                   "reason": ToolReason::Rejected.as_str(),
                   "tool": "browser_clipboard", "message": message}),
        ));
    }
    Ok(reply.get("result").cloned().unwrap_or(Value::Null))
}

/// Cap returned read text at 1 MiB without cutting a UTF-8 character.
fn cap_text(text: &str) -> (String, bool) {
    if text.len() <= CLIPBOARD_CAP_BYTES {
        return (text.to_string(), false);
    }
    let mut end = CLIPBOARD_CAP_BYTES;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    (text[..end].to_string(), true)
}

/// PNG dimensions from the IHDR chunk (signature 8 + length 4 + type 4 puts width/height at bytes 16..24).
fn png_dimensions(bytes: &[u8]) -> Option<(i64, i64)> {
    const SIG: [u8; 8] = [0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a];
    if bytes.len() < 24 || bytes[..8] != SIG || &bytes[12..16] != b"IHDR" {
        return None;
    }
    let w = u32::from_be_bytes(bytes[16..20].try_into().ok()?) as i64;
    let h = u32::from_be_bytes(bytes[20..24].try_into().ok()?) as i64;
    if w > 0 && h > 0 {
        Some((w, h))
    } else {
        None
    }
}

fn unsupported_image(arg: &str, detail: String) -> ToolErr {
    ToolErr::typed(
        format!("browser_clipboard: unsupported clipboard image: {detail}"),
        json!({"code": UNSUPPORTED_CLIPBOARD_TYPE, "reason": ToolReason::BadValue.as_str(), "tool": "browser_clipboard", "arg": arg}),
    )
}

/// Longest standard-base64 encoding of a cap-sized payload: 4*ceil(cap/3).
/// Any longer encoding decodes to more than cap bytes, so rejecting it
/// pre-decode can never false-reject a payload at exactly cap.
fn max_encoded_image_len() -> usize {
    CLIPBOARD_IMAGE_CAP_BYTES.div_ceil(3) * 4
}

fn decode_image_base64(raw: &str) -> Result<Vec<u8>, ToolErr> {
    let encoded = match raw.strip_prefix("data:") {
        Some(rest) => {
            let (mime, data) = rest.split_once(";base64,").ok_or_else(|| invalid("browser_clipboard: 'image_base64' data URL must be data:image/png;base64,<data> or raw base64".to_string(), ToolReason::BadValue, "image_base64"))?;
            if !mime.eq_ignore_ascii_case(PNG_MIME) {
                return Err(unsupported_image(
                    "image_base64",
                    format!("data URL mime '{mime}' is not {PNG_MIME}"),
                ));
            }
            data
        }
        None => raw,
    };
    if encoded.len() > max_encoded_image_len() {
        let padding = encoded
            .bytes()
            .rev()
            .take_while(|b| *b == b'=')
            .count()
            .min(2);
        let decoded_est = (encoded.len() / 4 * 3).saturating_sub(padding);
        return Err(image_too_large("image_base64", decoded_est));
    }
    base64::engine::general_purpose::STANDARD
        .decode(encoded)
        .map_err(|e| {
            invalid(
                format!("browser_clipboard: 'image_base64' is not valid base64: {e}"),
                ToolReason::BadValue,
                "image_base64",
            )
        })
}

fn image_too_large(arg: &str, bytes: usize) -> ToolErr {
    ToolErr::typed(
        format!("browser_clipboard: clipboard image is {bytes} bytes, over the {CLIPBOARD_IMAGE_CAP_BYTES} byte cap"),
        json!({"code": ToolCode::TooLarge.as_str(), "reason": ToolReason::BadValue.as_str(), "tool": "browser_clipboard", "arg": arg, "bytes": bytes, "cap": CLIPBOARD_IMAGE_CAP_BYTES, "capBytes": CLIPBOARD_IMAGE_CAP_BYTES}),
    )
}

/// Read a user-named PNG file without loading it whole first: the metadata
/// length refuses an oversize file before any read, and the read itself is
/// capped at cap+1 bytes (Read::take; no capped-file helper exists in this
/// crate), so a racing or lying length still refuses typed too_large.
fn read_image_file_capped(src: &str) -> Result<Vec<u8>, ToolErr> {
    let mut file = std::fs::File::open(src).map_err(|e| {
        ToolErr::typed(
            format!("browser_clipboard: cannot read image file {src}: {e}"),
            json!({"code": ToolCode::FileNotFound.as_str(), "reason": ToolReason::MissingPath.as_str(), "tool": "browser_clipboard", "arg": "path", "path": src}),
        )
    })?;
    let meta_len = file.metadata().map(|m| m.len()).unwrap_or(0);
    if meta_len > CLIPBOARD_IMAGE_CAP_BYTES as u64 {
        return Err(image_too_large("path", meta_len as usize));
    }
    use std::io::Read;
    let mut bytes = Vec::new();
    file.by_ref()
        .take(CLIPBOARD_IMAGE_CAP_BYTES as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| {
            ToolErr::fallback(format!(
                "browser_clipboard: cannot read image file {src}: {e}"
            ))
        })?;
    if bytes.len() > CLIPBOARD_IMAGE_CAP_BYTES {
        return Err(image_too_large("path", bytes.len()));
    }
    Ok(bytes)
}

fn write_image_file(path: &str, bytes: &[u8]) -> Result<(), ToolErr> {
    let dest = std::path::Path::new(path);
    if !dest.is_absolute() {
        return Err(invalid(
            format!("browser_clipboard: refusing relative path (pass an absolute path): {path}"),
            ToolReason::BadValue,
            "path",
        ));
    }
    if let Some(parent) = dest.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent).map_err(|e| {
                ToolErr::fallback(format!(
                    "browser_clipboard: cannot create parent directory for {path}: {e}"
                ))
            })?;
        }
    }
    use std::io::Write;
    match std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(dest)
    {
        Ok(mut f) => f
            .write_all(bytes)
            .map_err(|e| ToolErr::fallback(format!("browser_clipboard: cannot write {path}: {e}"))),
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => Err(invalid(
            format!("browser_clipboard: 'path' already exists; refusing to overwrite {path}"),
            ToolReason::BadValue,
            "path",
        )),
        Err(e) => Err(ToolErr::fallback(format!(
            "browser_clipboard: cannot write {path}: {e}"
        ))),
    }
}

/// SHA-256 round constants.
const SHA_K: [u32; 64] = [
    0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5,
    0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
    0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
    0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
    0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
    0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
    0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
    0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
];

/// SHA-256 over the delivered bytes, lowercase hex. Self-contained so this
/// row adds no dependency and no install step.
pub(crate) fn sha256(data: &[u8]) -> String {
    let mut h: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
        0x5be0cd19,
    ];
    let bit_len = (data.len() as u64).wrapping_mul(8);
    let mut msg = data.to_vec();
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
                .wrapping_add(SHA_K[i])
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
/// Dispatcher entry point, called from tools::call.
pub async fn handle(browser: &Browser, args: &Value) -> Result<Value, ToolErr> {
    check_unknown(
        "clipboard",
        args,
        &[
            "action",
            "text",
            "path",
            "image_base64",
            "mime_type",
            "context",
            "page",
            "allow_clipboard",
        ],
    )?;
    let action = args.get("action").and_then(Value::as_str).ok_or_else(|| {
        invalid(
            "browser_clipboard: missing required arg 'action'".to_string(),
            ToolReason::MissingArg,
            "action",
        )
    })?;
    if !matches!(action, "read" | "write" | "read_image" | "write_image") {
        return Err(invalid(
            format!("browser_clipboard: unknown action '{action}' (want 'read', 'write', 'read_image' or 'write_image')"),
            ToolReason::UnknownAction,
            "action",
        ));
    }
    let context = optional_string_arg("browser_clipboard", args, "context")?;
    let page = optional_string_arg("browser_clipboard", args, "page")?;
    if page.is_some() && context.is_none() {
        return Err(invalid(
            "browser_clipboard: 'page' names a page inside a named context; pass 'context' with it"
                .to_string(),
            ToolReason::MissingArg,
            "context",
        ));
    }

    let is_image = matches!(action, "read_image" | "write_image");
    let path = optional_string_arg("browser_clipboard", args, "path")?;
    let image_base64 = optional_string_arg("browser_clipboard", args, "image_base64")?;
    let mime_type = optional_string_arg("browser_clipboard", args, "mime_type")?;
    if is_image && args.get("text").is_some() {
        return Err(invalid(
            format!("browser_clipboard: 'text' is not accepted by {action}"),
            ToolReason::BadValue,
            "text",
        ));
    }
    if !is_image && (path.is_some() || image_base64.is_some() || mime_type.is_some()) {
        let arg = if path.is_some() {
            "path"
        } else if image_base64.is_some() {
            "image_base64"
        } else {
            "mime_type"
        };
        return Err(invalid(
            format!("browser_clipboard: '{arg}' is not accepted by the text action '{action}'"),
            ToolReason::BadValue,
            arg,
        ));
    }
    if let Some(m) = &mime_type {
        if !m.eq_ignore_ascii_case(PNG_MIME) {
            return Err(unsupported_image(
                "mime_type",
                format!("mime_type '{m}' is not {PNG_MIME}"),
            ));
        }
    }
    if action == "read_image" {
        if image_base64.is_some() {
            return Err(invalid(
                "browser_clipboard: 'image_base64' is not accepted by read_image".to_string(),
                ToolReason::BadValue,
                "image_base64",
            ));
        }
        if path.is_none() {
            return Err(invalid(
                "browser_clipboard: read_image requires 'path' (absolute PNG file to write)"
                    .to_string(),
                ToolReason::MissingArg,
                "path",
            ));
        }
        if !std::path::Path::new(path.as_deref().unwrap_or("")).is_absolute() {
            return Err(invalid(
                format!(
                    "browser_clipboard: refusing relative path (pass an absolute path): {}",
                    path.as_deref().unwrap_or("")
                ),
                ToolReason::BadValue,
                "path",
            ));
        }
    }
    if action == "write_image" && path.is_some() == image_base64.is_some() {
        return Err(invalid(
            "browser_clipboard: write_image requires exactly one of 'path' or 'image_base64'"
                .to_string(),
            if path.is_some() {
                ToolReason::BadValue
            } else {
                ToolReason::MissingArg
            },
            if path.is_some() {
                "image_base64"
            } else {
                "path"
            },
        ));
    }
    let text_arg = args.get("text");
    let text: Option<String> = match text_arg {
        None => None,
        Some(Value::String(s)) if s.is_empty() => {
            return Err(invalid(
                "browser_clipboard: write requires non-empty 'text'".to_string(),
                ToolReason::BadValue,
                "text",
            ));
        }
        Some(Value::String(s)) => Some(s.clone()),
        Some(other) => {
            return Err(invalid(
                format!("browser_clipboard: 'text' must be a string, got {other}"),
                ToolReason::BadValue,
                "text",
            ));
        }
    };
    if action == "read" && text_arg.is_some() {
        return Err(invalid(
            "browser_clipboard: 'text' is not accepted by read".to_string(),
            ToolReason::BadValue,
            "text",
        ));
    }
    if action == "write" && text.is_none() {
        return Err(invalid(
            "browser_clipboard: write requires non-empty 'text'".to_string(),
            ToolReason::MissingArg,
            "text",
        ));
    }
    // Size gate before any page or permission call: an oversized write is
    // refused even on an unlaunched engine.
    if let Some(t) = &text {
        if t.len() > CLIPBOARD_CAP_BYTES {
            return Err(ToolErr::typed(
                format!(
                    "browser_clipboard: write text is {} bytes, over the {} byte (1 MiB) cap",
                    t.len(),
                    CLIPBOARD_CAP_BYTES
                ),
                json!({"code": ToolCode::TooLarge.as_str(), "reason": ToolReason::BadValue.as_str(),
                       "tool": "browser_clipboard", "arg": "text",
                       "bytes": t.len(), "cap": CLIPBOARD_CAP_BYTES}),
            ));
        }
    }

    let mut image_bytes: Option<Vec<u8>> = None;
    let mut image_dims: Option<(i64, i64)> = None;
    if action == "write_image" {
        let (bytes, src_arg) = match (&path, &image_base64) {
            (Some(src), None) => {
                if !std::path::Path::new(src).is_absolute() {
                    return Err(invalid(format!("browser_clipboard: refusing relative path (pass an absolute path): {src}"), ToolReason::BadValue, "path"));
                }
                (read_image_file_capped(src)?, "path")
            }
            (None, Some(src)) => (decode_image_base64(src)?, "image_base64"),
            _ => unreachable!("write_image source shape checked above"),
        };
        if bytes.len() > CLIPBOARD_IMAGE_CAP_BYTES {
            return Err(image_too_large(src_arg, bytes.len()));
        }
        let dims = png_dimensions(&bytes).ok_or_else(|| {
            unsupported_image(
                src_arg,
                format!("bytes from '{src_arg}' are not a PNG image (only image/png is supported)"),
            )
        })?;
        image_bytes = Some(bytes);
        image_dims = Some(dims);
    }
    // Clipboard policy: a navigator.clipboard.write is a Windows system
    // clipboard write, so it is opt-in. Refuse before any context lookup,
    // URL evaluation, permission grant or clipboard evaluation. The size gate
    // above still wins so an oversized unflagged write stays typed too_large.
    if matches!(action, "write" | "write_image")
        && !args
            .get("allow_clipboard")
            .and_then(Value::as_bool)
            .unwrap_or(false)
    {
        return Err(ToolErr::typed(
            format!("browser_clipboard: action={action} requires allow_clipboard:true; without it nothing is written. A write through the page's navigator.clipboard writes the Windows system clipboard and would replace the owner's current system clipboard text (it is not snapshotted and not restored)."),
            json!({"code": NO_CLIPBOARD_POLICY, "reason": ToolReason::Rejected.as_str(),
                   "tool": "browser_clipboard", "arg": "allow_clipboard"}),
        ));
    }

    let page_ctx = match context.as_deref() {
        Some(name) => Some(
            browser
                .context_page(name, page.as_deref())
                .await
                .map_err(ToolErr::from)?,
        ),
        None => None,
    };
    let url = match &page_ctx {
        Some(cp) => cp.url.clone(),
        None => browser
            .eval("location.href")
            .await
            .map_err(ToolErr::from)?
            .as_str()
            .unwrap_or("")
            .to_string(),
    };
    let origin = origin_of(&url).ok_or_else(|| {
        ToolErr::typed(
            format!(
                "browser_clipboard: page '{url}' has no real origin (about:blank and data: URLs are opaque); navigate to an http(s) or file:// page with a real origin first"
            ),
            json!({"code": ToolCode::InvalidTarget.as_str(),
                   "reason": ToolReason::OpaqueOrigin.as_str(),
                   "tool": "browser_clipboard", "url": url}),
        )
    })?;
    let context_id: Option<String> = page_ctx.as_ref().map(|cp| cp.browser_context_id.clone());
    ensure_permission(
        browser,
        &origin,
        context_id.as_deref(),
        matches!(action, "write" | "write_image"),
    )
    .await?;

    let expression = match action {
        "write" => format!(
            "navigator.clipboard.writeText({})",
            json!(text.as_deref().unwrap_or(""))
        ),
        "write_image" => format!("(async() => {{ const b = Uint8Array.from(atob({}), c => c.charCodeAt(0)); await navigator.clipboard.write([new ClipboardItem({{'image/png': new Blob([b], {{type: 'image/png'}})}})]); return true; }})()", json!(base64::engine::general_purpose::STANDARD.encode(image_bytes.as_deref().unwrap_or(&[])))),
        "read_image" => "(async() => { const items = await navigator.clipboard.read(); for (const it of items) { if (it.types && it.types.includes('image/png')) { const blob = await it.getType('image/png'); if (blob.size > __CAP__) { return {mimeType: 'image/png', oversizeBytes: blob.size}; } const buf = new Uint8Array(await blob.arrayBuffer()); let bin = ''; for (let i = 0; i < buf.length; i += 8192) { bin += String.fromCharCode.apply(null, buf.subarray(i, i + 8192)); } return {mimeType: 'image/png', dataBase64: btoa(bin), bytes: buf.length}; } } return {mimeType: '', unsupportedTypes: items.flatMap(i => i.types || [])}; })()".replace("__CAP__", &CLIPBOARD_IMAGE_CAP_BYTES.to_string()),
        _ => "navigator.clipboard.readText()".to_string(),
    };
    let session = page_ctx.as_ref().map(|cp| cp.session.as_str());
    let result = evaluate_clipboard(browser, session, &expression).await?;

    let mut body = json!({
        "ok": true, "action": action, "chars": 0, "truncated": false,
        "url": url, "origin": origin, "systemClipboard": true
    });
    if action == "read" {
        let value = result.get("value").and_then(Value::as_str).ok_or_else(|| {
            ToolErr::typed(
                "browser_clipboard: navigator.clipboard.readText() returned no string".to_string(),
                json!({"code": ToolCode::ClipboardUnavailable.as_str(),
                       "reason": ToolReason::UndefinedResult.as_str(),
                       "tool": "browser_clipboard"}),
            )
        })?;
        let (shown, truncated) = cap_text(value);
        let chars = shown.chars().count();
        let obj = body.as_object_mut().expect("reply object");
        obj.insert("text".to_string(), json!(shown));
        obj.insert("chars".to_string(), json!(chars));
        obj.insert("truncated".to_string(), json!(truncated));
    } else if action == "write_image" {
        let bytes = image_bytes.as_deref().unwrap_or(&[]);
        let (w, h) = image_dims.unwrap_or((0, 0));
        let obj = body.as_object_mut().expect("reply object");
        obj.insert("bytes".to_string(), json!(bytes.len()));
        obj.insert("sha256".to_string(), json!(sha256(bytes)));
        obj.insert("width".to_string(), json!(w));
        obj.insert("height".to_string(), json!(h));
        obj.insert("mimeType".to_string(), json!(PNG_MIME));
        obj.insert("capBytes".to_string(), json!(CLIPBOARD_IMAGE_CAP_BYTES));
    } else if action == "read_image" {
        let value = result.get("value").cloned().unwrap_or(Value::Null);
        if value.get("mimeType").and_then(Value::as_str) != Some(PNG_MIME) {
            let types = value
                .get("unsupportedTypes")
                .cloned()
                .unwrap_or_else(|| json!([]));
            return Err(unsupported_image(
                "path",
                format!("clipboard holds no image/png item (types: {types})"),
            ));
        }
        if let Some(n) = value.get("oversizeBytes").and_then(Value::as_u64) {
            return Err(image_too_large("path", n as usize));
        }
        if let Some(n) = value.get("bytes").and_then(Value::as_u64) {
            if n > CLIPBOARD_IMAGE_CAP_BYTES as u64 {
                return Err(image_too_large("path", n as usize));
            }
        }
        let encoded = value.get("dataBase64").and_then(Value::as_str).ok_or_else(|| ToolErr::typed("browser_clipboard: navigator.clipboard.read() returned no image data".to_string(), json!({"code": ToolCode::ClipboardUnavailable.as_str(), "reason": ToolReason::UndefinedResult.as_str(), "tool": "browser_clipboard"})))?;
        let bytes = base64::engine::general_purpose::STANDARD.decode(encoded).map_err(|e| ToolErr::typed(format!("browser_clipboard: clipboard image data is not valid base64: {e}"), json!({"code": ToolCode::ClipboardUnavailable.as_str(), "reason": ToolReason::Malformed.as_str(), "tool": "browser_clipboard"})))?;
        if bytes.len() > CLIPBOARD_IMAGE_CAP_BYTES {
            return Err(ToolErr::typed(
                format!(
                    "browser_clipboard: read_image is {} bytes, over the {} byte cap",
                    bytes.len(),
                    CLIPBOARD_IMAGE_CAP_BYTES
                ),
                json!({"code": ToolCode::TooLarge.as_str(), "reason": ToolReason::BadValue.as_str(), "tool": "browser_clipboard", "arg": "path", "bytes": bytes.len(), "cap": CLIPBOARD_IMAGE_CAP_BYTES, "capBytes": CLIPBOARD_IMAGE_CAP_BYTES}),
            ));
        }
        let (w, h) = png_dimensions(&bytes).ok_or_else(|| {
            unsupported_image(
                "path",
                "clipboard image/png bytes are not a PNG (bad signature/IHDR)".to_string(),
            )
        })?;
        let dest = path.as_deref().unwrap_or("");
        write_image_file(dest, &bytes)?;
        let digest = sha256(&bytes);
        let obj = body.as_object_mut().expect("reply object");
        obj.insert("path".to_string(), json!(dest));
        obj.insert("bytes".to_string(), json!(bytes.len()));
        obj.insert("sha256".to_string(), json!(digest));
        obj.insert("width".to_string(), json!(w));
        obj.insert("height".to_string(), json!(h));
        obj.insert("mimeType".to_string(), json!(PNG_MIME));
        obj.insert("capBytes".to_string(), json!(CLIPBOARD_IMAGE_CAP_BYTES));
    } else {
        let chars = text.as_deref().unwrap_or("").chars().count();
        body["chars"] = json!(chars);
    }
    Ok(ok_text(body.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tools::call;
    use std::collections::HashSet as TestSet;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    /// The crate's loopback fixture pattern: a bound local listener serving a
    /// real page so navigator.clipboard runs in a secure (trustworthy) origin.
    async fn serve_fixture() -> (String, tokio::task::JoinHandle<()>) {
        let ln = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("loopback bind");
        let port = ln.local_addr().expect("loopback addr").port();
        let srv = tokio::spawn(async move {
            loop {
                let (mut s, _) = match ln.accept().await {
                    Ok(v) => v,
                    _ => break,
                };
                tokio::spawn(async move {
                    let mut buf = vec![0u8; 4096];
                    let mut req = Vec::new();
                    loop {
                        match tokio::time::timeout(
                            std::time::Duration::from_secs(5),
                            s.read(&mut buf),
                        )
                        .await
                        {
                            Ok(Ok(0)) => break,
                            Ok(Ok(n)) => {
                                req.extend_from_slice(&buf[..n]);
                                if req.windows(4).any(|w| w == b"\r\n\r\n") || req.len() > 8192 {
                                    break;
                                }
                            }
                            _ => break,
                        }
                    }
                    let body = "<!doctype html><html><body><p>clipboard fixture</p></body></html>";
                    let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\nContent-Type: text/html\r\n\r\n{}",
                    body.len(), body
                );
                    let _ = s.write_all(resp.as_bytes()).await;
                    let _ = s.shutdown().await;
                });
            }
        });
        (format!("http://127.0.0.1:{port}/fixture"), srv)
    }

    #[test]
    fn clipboard_schema_is_closed_and_opt_in() {
        let s = schema();
        assert_eq!(s["name"], "clipboard");
        assert_eq!(s["inputSchema"]["additionalProperties"], false);
        assert_eq!(s["inputSchema"]["required"], json!(["action"]));
        assert_eq!(
            s["inputSchema"]["properties"]["action"]["enum"],
            json!(["read", "write", "read_image", "write_image"])
        );
        let keys: TestSet<&String> = s["inputSchema"]["properties"]
            .as_object()
            .expect("properties object")
            .keys()
            .collect();
        let want: TestSet<&str> = [
            "action",
            "text",
            "path",
            "image_base64",
            "mime_type",
            "context",
            "page",
            "allow_clipboard",
        ]
        .into_iter()
        .collect();
        assert_eq!(
            keys.iter().map(|k| k.as_str()).collect::<TestSet<&str>>(),
            want
        );
        assert!(
            crate::tools::RUN_TOOLS.contains(&"clipboard"),
            "browser_run must batch clipboard"
        );
    }

    #[tokio::test]
    async fn clipboard_write_without_text_is_invalid_args() {
        let browser = Browser::new();
        let missing = call("clipboard", &json!({"action": "write"}), &browser).await;
        assert_eq!(
            missing["structuredContent"]["code"], "invalid_args",
            "{missing}"
        );
        assert_eq!(
            missing["structuredContent"]["reason"], "missing_arg",
            "{missing}"
        );
        let with_text = call(
            "clipboard",
            &json!({"action": "read", "text": "must not be passed"}),
            &browser,
        )
        .await;
        assert_eq!(
            with_text["structuredContent"]["code"], "invalid_args",
            "{with_text}"
        );
        let unknown = call(
            "clipboard",
            &json!({"action": "write", "text": "x", "bogus": 1}),
            &browser,
        )
        .await;
        assert_eq!(
            unknown["structuredContent"]["code"], "invalid_args",
            "{unknown}"
        );
    }

    #[tokio::test]
    async fn clipboard_write_over_cap_is_too_large_before_touching_page() {
        // An unlaunched engine: any page or permission call would fail here,
        // so a typed too_large proves the cap gate runs first.
        let browser = Browser::new();
        let big = "x".repeat(CLIPBOARD_CAP_BYTES + 1);
        let reply = call(
            "clipboard",
            &json!({"action": "write", "text": big}),
            &browser,
        )
        .await;
        assert_eq!(reply["structuredContent"]["code"], "too_large", "{reply}");
        assert_eq!(
            reply["structuredContent"]["cap"], CLIPBOARD_CAP_BYTES,
            "{reply}"
        );
    }

    #[tokio::test]
    async fn clipboard_about_blank_is_invalid_target() {
        let _guard = crate::metrics::BROWSER_FIXTURE_LOCK.lock().await;
        let browser = Browser::new();
        let reply = call("clipboard", &json!({"action": "read"}), &browser).await;
        let _ = browser.close().await;
        assert_eq!(
            reply["structuredContent"]["code"], "invalid_target",
            "{reply}"
        );
        assert_eq!(
            reply["structuredContent"]["reason"], "opaque_origin",
            "{reply}"
        );
        let prose = reply["content"][0]["text"].as_str().expect("prose");
        assert!(prose.contains("real origin"), "{prose}");
    }

    #[tokio::test]
    async fn clipboard_rejected_promise_is_typed_clipboard_unavailable() {
        let _guard = crate::metrics::BROWSER_FIXTURE_LOCK.lock().await;
        let (url, srv) = serve_fixture().await;
        let browser = crate::metrics::launch_and_navigate(&url).await;
        let stub = browser
            .eval(
                "Object.defineProperty(navigator.clipboard, 'readText', {configurable: true, \
                 value: function(){ return Promise.reject(new Error('denied by the page')); }}); true",
            )
            .await;
        assert!(stub.is_ok(), "could not stub the page clipboard: {stub:?}");
        let reply = call("clipboard", &json!({"action": "read"}), &browser).await;
        srv.abort();
        let _ = browser.close().await;
        assert_eq!(
            reply["structuredContent"]["code"], "clipboard_unavailable",
            "{reply}"
        );
        let prose = reply["content"][0]["text"].as_str().expect("prose");
        assert!(prose.contains("denied by the page"), "{prose}");
    }

    #[tokio::test]
    async fn write_without_allow_clipboard_is_refused_before_the_page() {
        // Cold engine: any page, origin or permission call would fail here, so
        // a typed policy refusal proves the gate runs before the page.
        let cold = Browser::new();
        let refused = call(
            "clipboard",
            &json!({"action": "write", "text": "SHOULD-NOT-LAND"}),
            &cold,
        )
        .await;
        assert_eq!(
            refused["structuredContent"]["code"], "no_clipboard_policy",
            "{refused}"
        );
        let prose = refused["content"][0]["text"].as_str().expect("prose");
        assert!(prose.contains("allow_clipboard"), "{prose}");
        assert!(prose.contains("replace the owner"), "{prose}");
        assert!(prose.contains("system clipboard"), "{prose}");

        // With a real page, seed the clipboard, then prove an unflagged write
        // leaves the page's (Windows) clipboard text untouched.
        let _guard = crate::metrics::BROWSER_FIXTURE_LOCK.lock().await;
        let (url, srv) = serve_fixture().await;
        let browser = crate::metrics::launch_and_navigate(&url).await;
        let seeded = call(
            "clipboard",
            &json!({"action": "write", "text": "SEED", "allow_clipboard": true}),
            &browser,
        )
        .await;
        assert!(seeded.get("isError").is_none(), "seed errored: {seeded}");
        let refused = call(
            "clipboard",
            &json!({"action": "write", "text": "SHOULD-NOT-LAND"}),
            &browser,
        )
        .await;
        assert_eq!(
            refused["structuredContent"]["code"], "no_clipboard_policy",
            "{refused}"
        );
        let after = call("clipboard", &json!({"action": "read"}), &browser).await;
        srv.abort();
        let _ = browser.close().await;
        assert_eq!(
            after["structuredContent"]["text"], "SEED",
            "unflagged write must not touch the clipboard: {after}"
        );
    }

    #[tokio::test]
    async fn write_with_allow_clipboard_round_trips() {
        let _guard = crate::metrics::BROWSER_FIXTURE_LOCK.lock().await;
        let (url, srv) = serve_fixture().await;
        let browser = crate::metrics::launch_and_navigate(&url).await;
        let text = "héllo, page clipboard ✓ 123";
        let written = call(
            "clipboard",
            &json!({"action": "write", "text": text, "allow_clipboard": true}),
            &browser,
        )
        .await;
        assert!(written.get("isError").is_none(), "write errored: {written}");
        assert_eq!(written["structuredContent"]["action"], "write", "{written}");
        assert_eq!(
            written["structuredContent"]["origin"],
            origin_of(&url).unwrap(),
            "{written}"
        );
        assert_eq!(
            written["structuredContent"]["systemClipboard"], true,
            "{written}"
        );
        let read = call("clipboard", &json!({"action": "read"}), &browser).await;
        srv.abort();
        let _ = browser.close().await;
        assert!(read.get("isError").is_none(), "read errored: {read}");
        let sc = &read["structuredContent"];
        assert_eq!(sc["text"], text, "round trip must be exact: {read}");
        assert_eq!(sc["chars"], text.chars().count(), "{read}");
        assert_eq!(sc["truncated"], false, "{read}");
        assert_eq!(sc["url"], url, "{read}");
        assert_eq!(sc["systemClipboard"], true, "{read}");
    }

    #[tokio::test]
    async fn read_needs_no_flag_and_reports_the_system_clipboard() {
        let _guard = crate::metrics::BROWSER_FIXTURE_LOCK.lock().await;
        let (url, srv) = serve_fixture().await;
        let browser = crate::metrics::launch_and_navigate(&url).await;
        let seeded = call(
            "clipboard",
            &json!({"action": "write", "text": "READ-ME", "allow_clipboard": true}),
            &browser,
        )
        .await;
        assert!(seeded.get("isError").is_none(), "seed errored: {seeded}");
        // No allow_clipboard on the read: a read is non-destructive.
        let read = call("clipboard", &json!({"action": "read"}), &browser).await;
        srv.abort();
        let _ = browser.close().await;
        assert!(read.get("isError").is_none(), "read errored: {read}");
        let sc = &read["structuredContent"];
        assert_eq!(sc["text"], "READ-ME", "read must work with no flag: {read}");
        assert_eq!(
            sc["systemClipboard"], true,
            "reply must name the system clipboard: {read}"
        );
    }

    const PNG_2X2_B64: &str = "iVBORw0KGgoAAAANSUhEUgAAAAIAAAACCAIAAAD91JpzAAAAE0lEQVR4nGP4z8DwnwGM/zMwAAAf7gP9NRsAMwAAAABJRU5ErkJggg==";

    fn tiny_png_bytes(w: u32, h: u32) -> Vec<u8> {
        let mut b = vec![0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a];
        b.extend_from_slice(&13u32.to_be_bytes());
        b.extend_from_slice(b"IHDR");
        b.extend_from_slice(&w.to_be_bytes());
        b.extend_from_slice(&h.to_be_bytes());
        b.extend_from_slice(&[8, 2, 0, 0, 0, 0, 0, 0, 0]);
        b
    }

    #[test]
    fn clipboard_image_helpers_parse_png_sha_and_base64() {
        assert_eq!(png_dimensions(&tiny_png_bytes(3, 5)), Some((3, 5)));
        assert_eq!(png_dimensions(b"not a png at all........"), None);
        assert_eq!(png_dimensions(&tiny_png_bytes(0, 5)), None);
        assert_eq!(
            sha256(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert_eq!(decode_image_base64("aGk=").expect("raw"), b"hi");
        assert_eq!(
            decode_image_base64("data:image/png;base64,aGk=").expect("data url"),
            b"hi"
        );
        assert!(decode_image_base64("data:image/jpeg;base64,aGk=").is_err());
        assert!(decode_image_base64("@@not-base64@@").is_err());
    }

    #[test]
    fn clipboard_permission_tiers_are_minimal_and_keys_are_context_scoped() {
        assert_eq!(permission_tier(false).1, &["clipboardReadWrite"]);
        assert!(!permission_tier(false)
            .1
            .contains(&"clipboardSanitizedWrite"));
        assert_eq!(
            permission_tier(true).1,
            &["clipboardReadWrite", "clipboardSanitizedWrite"]
        );
        let origin = "https://example.test";
        let legacy_read = grant_key(7, 3, None, origin, false);
        let legacy_read_new_engine = grant_key(7, 4, None, origin, false);
        let legacy_read_other_instance = grant_key(8, 3, None, origin, false);
        let ctx_a_read = grant_key(7, 3, Some("CTX-A"), origin, false);
        let ctx_b_read = grant_key(7, 3, Some("CTX-B"), origin, false);
        let ctx_a_write = grant_key(7, 3, Some("CTX-A"), origin, true);
        assert_eq!(legacy_read.2, "");
        assert_ne!(legacy_read, legacy_read_new_engine);
        assert_ne!(legacy_read, legacy_read_other_instance);
        assert_ne!(legacy_read, ctx_a_read);
        assert_ne!(ctx_a_read, ctx_b_read);
        assert_ne!(ctx_a_read, ctx_a_write);
        assert_eq!(ctx_a_read.4, "read");
        assert_eq!(ctx_a_write.4, "write");
        assert_eq!(
            max_encoded_image_len(),
            4 * CLIPBOARD_IMAGE_CAP_BYTES.div_ceil(3)
        );
        let over = "A".repeat(max_encoded_image_len() + 1);
        assert!(decode_image_base64(&over).is_err());
    }

    #[test]
    fn clipboard_image_file_read_is_capped_before_loading() {
        let dir = std::env::temp_dir().join(format!("hand-clipboard-cap-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("temp dir");
        let small = dir.join("small.png");
        let want = tiny_png_bytes(4, 6);
        std::fs::write(&small, &want).expect("write small");
        assert_eq!(
            read_image_file_capped(small.to_str().expect("utf8 path")).expect("small read"),
            want
        );
        let big = dir.join("big.png");
        let f = std::fs::File::create(&big).expect("create big");
        f.set_len(CLIPBOARD_IMAGE_CAP_BYTES as u64 + 1)
            .expect("sparse len");
        drop(f);
        assert!(read_image_file_capped(big.to_str().expect("utf8 path")).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn clipboard_write_image_oversize_file_is_too_large_by_metadata() {
        let browser = Browser::new();
        let big =
            std::env::temp_dir().join(format!("hand-clipboard-big-{}.png", std::process::id()));
        let f = std::fs::File::create(&big).expect("create big");
        f.set_len(CLIPBOARD_IMAGE_CAP_BYTES as u64 + 1)
            .expect("sparse len");
        drop(f);
        let reply = call("clipboard", &json!({"action": "write_image", "path": big.to_string_lossy().to_string(), "allow_clipboard": true}), &browser).await;
        let _ = std::fs::remove_file(&big);
        assert_eq!(reply["structuredContent"]["code"], "too_large", "{reply}");
        assert_eq!(
            reply["structuredContent"]["cap"], CLIPBOARD_IMAGE_CAP_BYTES,
            "{reply}"
        );
        assert_eq!(
            reply["structuredContent"]["bytes"],
            CLIPBOARD_IMAGE_CAP_BYTES + 1,
            "{reply}"
        );
    }

    #[tokio::test]
    async fn clipboard_image_parsing_and_refusals_are_typed_before_the_page() {
        let browser = Browser::new();
        let good = base64::engine::general_purpose::STANDARD.encode(tiny_png_bytes(2, 2));
        let refused = call(
            "clipboard",
            &json!({"action": "write_image", "image_base64": good}),
            &browser,
        )
        .await;
        assert_eq!(
            refused["structuredContent"]["code"], "no_clipboard_policy",
            "{refused}"
        );
        let unsupported_mime = call("clipboard", &json!({"action": "write_image", "image_base64": good, "mime_type": "image/jpeg", "allow_clipboard": true}), &browser).await;
        assert_eq!(
            unsupported_mime["structuredContent"]["code"], "unsupported_clipboard_type",
            "{unsupported_mime}"
        );
        let both = call("clipboard", &json!({"action": "write_image", "path": "C:\\x.png", "image_base64": good, "allow_clipboard": true}), &browser).await;
        assert_eq!(both["structuredContent"]["code"], "invalid_args", "{both}");
        let neither = call(
            "clipboard",
            &json!({"action": "write_image", "allow_clipboard": true}),
            &browser,
        )
        .await;
        assert_eq!(
            neither["structuredContent"]["code"], "invalid_args",
            "{neither}"
        );
        assert_eq!(
            neither["structuredContent"]["reason"], "missing_arg",
            "{neither}"
        );
        let not_png = base64::engine::general_purpose::STANDARD.encode(b"definitely not a png");
        let unsupported = call(
            "clipboard",
            &json!({"action": "write_image", "image_base64": not_png, "allow_clipboard": true}),
            &browser,
        )
        .await;
        assert_eq!(
            unsupported["structuredContent"]["code"], "unsupported_clipboard_type",
            "{unsupported}"
        );
        let no_path = call("clipboard", &json!({"action": "read_image"}), &browser).await;
        assert_eq!(
            no_path["structuredContent"]["code"], "invalid_args",
            "{no_path}"
        );
        assert_eq!(
            no_path["structuredContent"]["reason"], "missing_arg",
            "{no_path}"
        );
        assert_eq!(no_path["structuredContent"]["arg"], "path", "{no_path}");
        let text_on_image = call(
            "clipboard",
            &json!({"action": "read_image", "path": "C:\\x.png", "text": "no"}),
            &browser,
        )
        .await;
        assert_eq!(
            text_on_image["structuredContent"]["code"], "invalid_args",
            "{text_on_image}"
        );
        let path_on_text = call(
            "clipboard",
            &json!({"action": "write", "text": "x", "path": "C:\\x.png", "allow_clipboard": true}),
            &browser,
        )
        .await;
        assert_eq!(
            path_on_text["structuredContent"]["code"], "invalid_args",
            "{path_on_text}"
        );
        let missing = call("clipboard", &json!({"action": "write_image", "path": std::env::temp_dir().join("hand-clipboard-missing-xyz.png").to_string_lossy().to_string(), "allow_clipboard": true}), &browser).await;
        assert_eq!(
            missing["structuredContent"]["code"], "file_not_found",
            "{missing}"
        );
    }

    #[tokio::test]
    async fn clipboard_image_over_cap_is_too_large_before_touching_page() {
        let browser = Browser::new();
        let big =
            base64::engine::general_purpose::STANDARD
                .encode(vec![0u8; CLIPBOARD_IMAGE_CAP_BYTES + 1]);
        let reply = call(
            "clipboard",
            &json!({"action": "write_image", "image_base64": big, "allow_clipboard": true}),
            &browser,
        )
        .await;
        assert_eq!(reply["structuredContent"]["code"], "too_large", "{reply}");
        assert_eq!(
            reply["structuredContent"]["cap"], CLIPBOARD_IMAGE_CAP_BYTES,
            "{reply}"
        );
        assert_eq!(
            reply["structuredContent"]["capBytes"], CLIPBOARD_IMAGE_CAP_BYTES,
            "{reply}"
        );
    }

    #[tokio::test]
    async fn clipboard_image_write_then_read_round_trips_through_the_fixture_page() {
        let _guard = crate::metrics::BROWSER_FIXTURE_LOCK.lock().await;
        let (url, srv) = serve_fixture().await;
        let browser = crate::metrics::launch_and_navigate(&url).await;
        let written = call(
            "clipboard",
            &json!({"action": "write_image", "image_base64": PNG_2X2_B64, "allow_clipboard": true}),
            &browser,
        )
        .await;
        assert!(
            written.get("isError").is_none(),
            "write_image errored: {written}"
        );
        let source = base64::engine::general_purpose::STANDARD
            .decode(PNG_2X2_B64)
            .expect("fixture png");
        let wsc = &written["structuredContent"];
        assert_eq!(wsc["action"], "write_image", "{written}");
        assert_eq!(wsc["mimeType"], "image/png", "{written}");
        assert_eq!(wsc["width"], 2, "{written}");
        assert_eq!(wsc["height"], 2, "{written}");
        assert_eq!(wsc["bytes"], source.len(), "{written}");
        assert_eq!(wsc["sha256"], sha256(&source), "{written}");
        assert_eq!(wsc["capBytes"], CLIPBOARD_IMAGE_CAP_BYTES, "{written}");
        assert_eq!(wsc["systemClipboard"], true, "{written}");
        let out_path = std::env::temp_dir().join(format!(
            "hand-clipboard-read-{}-{}.png",
            std::process::id(),
            "roundtrip"
        ));
        let _ = std::fs::remove_file(&out_path);
        let read = call(
            "clipboard",
            &json!({"action": "read_image", "path": out_path.to_string_lossy().to_string()}),
            &browser,
        )
        .await;
        assert!(read.get("isError").is_none(), "read_image errored: {read}");
        let rsc = &read["structuredContent"];
        assert_eq!(rsc["action"], "read_image", "{read}");
        assert_eq!(
            rsc["path"],
            out_path.to_string_lossy().to_string(),
            "{read}"
        );
        assert_eq!(rsc["mimeType"], "image/png", "{read}");
        assert_eq!(rsc["width"], 2, "{read}");
        assert_eq!(rsc["height"], 2, "{read}");
        assert_eq!(rsc["capBytes"], CLIPBOARD_IMAGE_CAP_BYTES, "{read}");
        let on_disk = std::fs::read(&out_path).expect("read_image wrote the file");
        assert_eq!(
            png_dimensions(&on_disk),
            Some((2, 2)),
            "file must be the 2x2 PNG"
        );
        assert_eq!(rsc["bytes"], on_disk.len(), "{read}");
        assert_eq!(
            rsc["sha256"],
            sha256(&on_disk),
            "sha must digest the file bytes: {read}"
        );
        assert!(
            rsc.get("text").is_none(),
            "pixels must not enter the reply text: {read}"
        );
        let again = call(
            "clipboard",
            &json!({"action": "read_image", "path": out_path.to_string_lossy().to_string()}),
            &browser,
        )
        .await;
        srv.abort();
        let _ = browser.close().await;
        assert_eq!(
            again["structuredContent"]["code"], "invalid_args",
            "existing out must refuse: {again}"
        );
        let _ = std::fs::remove_file(&out_path);
    }

    #[test]
    fn clipboard_file_origin_is_grantable_but_opaque_urls_are_not() {
        assert_eq!(
            origin_of(
                "file:///Q:/PROJECTS/PERSONAL/public/hand/test-suite-0.7.0/page.html#section-3"
            ),
            Some("file://".to_string())
        );
        assert_eq!(origin_of("about:blank"), None);
        assert_eq!(origin_of("data:text/html,<p>x</p>"), None);
        assert_eq!(
            origin_of("http://127.0.0.1:8123/fixture"),
            Some("http://127.0.0.1:8123".to_string())
        );
    }

    const PNG_16X16_B64: &str = "iVBORw0KGgoAAAANSUhEUgAAABAAAAAQCAYAAAAf8/9hAAACYUlEQVR4nAXBEYMsOxCA0cKLwcXgYnAwOBgcDDYWNhY2FjYGB4ODwcHgYvBh/sH3zhERIcg/ogSS/JAlUuSXKgmVByYZlydNCl1eDKlMOViibDkRCf8IIRDDDylEcvilhEQNDzRkLDzxUGjhRQ+VEQ5mUFY42cEQiYEQf4gxkuIvOSZKfFBjRuMTiwWPL1qs9HgwojLjyYrGjhci6YeQIjH9klIipwclZWp6oqlg6YWnSksHPSkjncxkrHSxkyOSIyH/EnMi5Qc5Z0p+UnNB8wvLFc8HLSs9n4xszHyxsrPzjUj5JZRELA9SyeTypJRCLS+0VKwceFFaOenFGOViFmeVm10aIjUR6oNYM6k+ybVQ6otaK1oPrCpeT1o1er0Y1Zn1ZtXGrm9E9EHQTNQnSQtZXxStVD1QVUxPXI2mF12doTdTG0vfbO2IWCbYk2iFZC+yVYodVFPUTswMt4tmTrebYY1pb5Z1tn0Q8SfBC9FfJK9kPyiuVD9RN8wv3J3mN90bw99M7yz/sH0g0gqhvYitktpBbkppJ7UZ2i6sOd5uWmv09ma0zmwfVhvs9kWkvwi9EvtB6kruJ6UbtV9od6zfeG+0/qb3zugfZh+s/mX3iciohHEQh5LGSR5GGRd1ODpubDR8vGmj08eHMQZzfFljsscfIvMgTCXOkzSNPC/KdOq80dmw+cZnp80PfQ7G/DLnZM0/9lyILCWsk7iMtC7ycsq6qauh642tjq8PbQ36+jLWZK4/1lrs9R8i+yRsI+6LtJ28b8pu1P1Gd8f2B9+Dtr/0PRn7j7kXa//H3pv/ATypZx9RiYcLAAAAAElFTkSuQmCC";

    #[tokio::test]
    async fn clipboard_file_url_page_round_trips_text_and_16x16_image() {
        let _guard = crate::metrics::BROWSER_FIXTURE_LOCK.lock().await;
        let dir = std::env::temp_dir().join(format!("hand-clipboard-file-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("temp dir");
        let page = dir.join("page.html");
        std::fs::write(
            &page,
            "<!doctype html><html><body><p>file clipboard</p></body></html>",
        )
        .expect("write page");
        let url = format!("file:///{}", page.to_string_lossy().replace('\\', "/"));
        let browser = crate::metrics::launch_and_navigate(&url).await;
        let written = call(
            "clipboard",
            &json!({"action": "write", "text": "FILE-TEXT-06", "allow_clipboard": true}),
            &browser,
        )
        .await;
        assert!(
            written.get("isError").is_none(),
            "file text write errored: {written}"
        );
        assert_eq!(
            written["structuredContent"]["origin"], "file://",
            "{written}"
        );
        let read_text = call("clipboard", &json!({"action": "read"}), &browser).await;
        assert!(
            read_text.get("isError").is_none(),
            "file text read errored: {read_text}"
        );
        assert_eq!(
            read_text["structuredContent"]["text"], "FILE-TEXT-06",
            "{read_text}"
        );
        let written_img = call(
            "clipboard",
            &json!({"action": "write_image", "image_base64": PNG_16X16_B64, "allow_clipboard": true}),
            &browser,
        )
        .await;
        assert!(
            written_img.get("isError").is_none(),
            "file image write errored: {written_img}"
        );
        assert_eq!(
            written_img["structuredContent"]["width"], 16,
            "{written_img}"
        );
        assert_eq!(
            written_img["structuredContent"]["height"], 16,
            "{written_img}"
        );
        let out_path = dir.join("readback.png");
        let read_img = call(
            "clipboard",
            &json!({"action": "read_image", "path": out_path.to_string_lossy().to_string()}),
            &browser,
        )
        .await;
        assert!(
            read_img.get("isError").is_none(),
            "file image read errored: {read_img}"
        );
        assert_eq!(read_img["structuredContent"]["width"], 16, "{read_img}");
        assert_eq!(read_img["structuredContent"]["height"], 16, "{read_img}");
        let bytes = std::fs::read(&out_path).expect("readback file");
        let encoded = base64::engine::general_purpose::STANDARD.encode(&bytes);
        let expr = format!(
            "(async() => {{ const img = new Image(); await new Promise((res, rej) => {{ img.onload = res; img.onerror = rej; img.src = 'data:image/png;base64,' + {}; }}); const c = document.createElement('canvas'); c.width = 16; c.height = 16; const ctx = c.getContext('2d'); ctx.drawImage(img, 0, 0); const d = ctx.getImageData(0, 0, 16, 16).data; let bad = 0; for (let y = 0; y < 16; y++) for (let x = 0; x < 16; x++) {{ const i = (y * 16 + x) * 4; if (d[i] !== x * 16 || d[i+1] !== y * 16 || d[i+2] !== (x + y) * 8 || d[i+3] !== 255) bad++; }} return bad; }})()",
            serde_json::to_string(&encoded).expect("json string")
        );
        let mismatches = browser.eval(&expr).await;
        let _ = browser.close().await;
        assert_eq!(
            mismatches.ok().and_then(|v| v.as_i64()),
            Some(0),
            "16x16 pixels must round-trip exact"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn clipboard_description_claims_the_system_clipboard_and_the_flag() {
        let s = schema();
        let desc = s["description"]
            .as_str()
            .expect("description")
            .to_ascii_lowercase();
        assert!(desc.contains("navigator.clipboard"), "{desc}");
        assert!(desc.contains("windows clipboard"), "{desc}");
        assert!(desc.contains("system clipboard"), "{desc}");
        assert!(desc.contains("replaces the owner"), "{desc}");
        assert!(desc.contains("not snapshotted"), "{desc}");
        assert!(desc.contains("not restored"), "{desc}");
        assert!(desc.contains("no windows clipboard api"), "{desc}");
        assert!(desc.contains("allow_clipboard:true"), "{desc}");
        assert!(desc.contains("no_clipboard_policy"), "{desc}");
        assert!(!desc.contains("never touches"), "{desc}");
        assert!(
            !desc.contains("never calls a system clipboard api"),
            "{desc}"
        );

        let props = &s["inputSchema"]["properties"];
        assert_eq!(props["allow_clipboard"]["type"], "boolean");
        assert_eq!(props["allow_clipboard"]["default"], false);
        let out = &s["outputSchema"]["properties"];
        assert_eq!(out["systemClipboard"]["type"], "boolean");
    }
}
