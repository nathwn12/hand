//! Download contract for row B5.
//!
//! Private home for the `browser_download` tool: caller directory, accept
//! list, timeout, size cap and filename, returning path, bytes, SHA-256, MIME,
//! headers and duration, with partial-file cleanup on cancel. The engine
//! arms `Browser.setDownloadBehavior` on the browser-level CDP connection,
//! clicks the page's download link, and waits on the
//! `Browser.downloadWillBegin` / `Browser.downloadProgress` events captured
//! by the reader.

use std::collections::HashSet;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde_json::{json, Value};

use crate::browser::Browser;
use crate::tools::{check_unknown, ok_text, ToolCode, ToolErr, ToolReason};

/// Frozen input/output contract for row B5 (`browser_download`).
pub fn schema() -> Value {
    json!({
        "name": "download",
        "title": "Browser download",
        "description": "Download a file into a caller-supplied absolute directory. Arms browser-level download behavior, follows the page's download link, and reports the delivered path, byte count, SHA-256, MIME type, response headers and duration. timeoutMs bounds the wait; maxBytes aborts an oversized download; a cancel, timeout or cap breach leaves no partial file in the directory.",
        "inputSchema": {"type": "object", "properties": {
            "dir": {"type": "string"},
            "accept": {"type": "array", "items": {"type": "string"}},
            "timeoutMs": {"type": "integer", "minimum": 0},
            "maxBytes": {"type": "integer", "minimum": 0},
            "filename": {"type": "string"}
        }, "required": ["dir"], "additionalProperties": false},
        "outputSchema": {"type": "object", "properties": {
            "path": {"type": "string"},
            "filename": {"type": "string"},
            "bytes": {"type": "integer", "minimum": 0},
            "sha256": {"type": "string"},
            "mimeType": {"type": "string"},
            "headers": {"type": "object"},
            "durationMs": {"type": "integer", "minimum": 0}
        }, "required": ["path", "bytes", "sha256", "mimeType", "headers", "durationMs"],
        "additionalProperties": false},
        "annotations": {"readOnlyHint": false, "destructiveHint": false, "idempotentHint": false, "openWorldHint": true}
    })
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
fn sha256(data: &[u8]) -> String {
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

/// MIME from the response when the CDP event carries one, else the file
/// extension. Parameters such as `charset=utf-8` are stripped.
fn bare_mime(mime: &str) -> &str {
    mime.split(';').next().unwrap_or("").trim()
}

fn mime_for_name(name: &str) -> &'static str {
    match name
        .rsplit('.')
        .next()
        .unwrap_or("")
        .to_ascii_lowercase()
        .as_str()
    {
        "txt" | "text" | "log" | "csv" => "text/plain",
        "html" | "htm" => "text/html",
        "json" => "application/json",
        "pdf" => "application/pdf",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "css" => "text/css",
        "js" | "mjs" => "text/javascript",
        "xml" => "application/xml",
        "zip" => "application/zip",
        _ => "application/octet-stream",
    }
}

fn accepted(mime: &str, accept: &[String]) -> bool {
    if accept.is_empty() {
        return true;
    }
    let mime = bare_mime(mime);
    accept.iter().any(|a| {
        let a = bare_mime(a);
        a == mime || a == "*/*" || a.eq_ignore_ascii_case(mime)
    })
}

/// Fail-closed confinement shared by delivery, fallback and cleanup.
/// Canonicalizes both sides so Windows verbatim prefixes agree; sibling-prefix
/// paths fail `Path::starts_with`. A final-component symlink is refused so
/// unlink/rename never follows a link outside the directory.
fn confined_regular_file(root: &Path, path: &Path) -> Option<PathBuf> {
    let root = root.canonicalize().ok()?;
    let md = std::fs::symlink_metadata(path).ok()?;
    if md.file_type().is_symlink() || !md.is_file() {
        return None;
    }
    let real = path.canonicalize().ok()?;
    (real != root && real.starts_with(&root) && real.is_file()).then(|| path.to_path_buf())
}

/// True only for a single plain file name: no separators, no NUL, no drive,
/// UNC or root prefix, no `.`/`..` and no other multi-component path.
fn plain_file_name(name: &str) -> bool {
    if name.is_empty() || name.contains(['/', '\\', '\0']) {
        return false;
    }
    let bytes = name.as_bytes();
    if bytes.len() >= 2 && bytes[1] == b':' && bytes[0].is_ascii_alphabetic() {
        return false;
    }
    let mut parts = Path::new(name).components();
    matches!(parts.next(), Some(std::path::Component::Normal(_))) && parts.next().is_none()
}

/// Open once and re-verify confinement immediately after the open so the
/// handle used for reading is the one that was checked. Windows std exposes
/// no O_NOFOLLOW/openat, so a residual swap window remains before the open.
fn open_confined_file(dir: &Path, path: &Path) -> std::io::Result<std::fs::File> {
    let file = std::fs::File::open(path)?;
    confined_regular_file(dir, path).ok_or_else(|| {
        std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            "delivered file left download dir",
        )
    })?;
    Ok(file)
}

fn crdownload_key(name: &str) -> String {
    if cfg!(windows) {
        name.to_ascii_lowercase()
    } else {
        name.to_string()
    }
}

/// Per-call `.crdownload` ownership (P2-11): names present at entry are
/// snapshotted before any download starts; only names this call derives
/// (suggested/filePath basename/caller filename/guid, with or without the
/// `.crdownload` suffix) that were absent from the snapshot may be swept.
#[derive(Debug, Default)]
struct CleanupOwnership {
    preexisting_crdownloads: HashSet<String>,
    owned_crdownloads: HashSet<String>,
}

impl CleanupOwnership {
    fn begin(dir: &Path) -> Self {
        Self {
            preexisting_crdownloads: snapshot_crdownload_names(dir),
            owned_crdownloads: HashSet::new(),
        }
    }

    fn observe(&mut self, name: &str) {
        if !plain_file_name(name) {
            return;
        }
        self.owned_crdownloads.insert(crdownload_key(name));
        self.owned_crdownloads
            .insert(crdownload_key(&format!("{name}.crdownload")));
    }

    fn is_new_owned(&self, name: &str) -> bool {
        let key = crdownload_key(name);
        self.owned_crdownloads.contains(&key) && !self.preexisting_crdownloads.contains(&key)
    }
}

fn snapshot_crdownload_names(dir: &Path) -> HashSet<String> {
    let mut names = HashSet::new();
    let Ok(root) = dir.canonicalize() else {
        return names;
    };
    let Ok(rd) = std::fs::read_dir(&root) else {
        return names;
    };
    for entry in rd.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if !name.ends_with(".crdownload") {
            continue;
        }
        if confined_regular_file(&root, &entry.path()).is_some() {
            names.insert(crdownload_key(&name));
        }
    }
    names
}

/// Remove only this call's new owned `.crdownload` partials in the caller
/// directory. Pre-existing and other calls' partials survive; symlinks are
/// skipped, never followed or unlinked.
fn cleanup_crdownloads(dir: &Path, ownership: &CleanupOwnership) {
    let Ok(root) = dir.canonicalize() else {
        return;
    };
    let Ok(rd) = std::fs::read_dir(&root) else {
        return;
    };
    for entry in rd.flatten() {
        let file_name = entry.file_name();
        let name = file_name.to_string_lossy();
        if !name.ends_with(".crdownload") || !ownership.is_new_owned(&name) {
            continue;
        }
        if confined_regular_file(&root, &entry.path()).is_some() {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

/// Cancel/timeout/cap cleanup: remove only plain-named regular files whose
/// canonical path is strictly inside the dir, plus this call's new owned
/// in-dir `.crdownload` regular files. A `.crdownload` name in `names`
/// must also be owned-and-new. Unrelated files and symlinks are never touched.
fn cleanup_partials(dir: &Path, names: &[String], ownership: &CleanupOwnership) {
    let Ok(root) = dir.canonicalize() else {
        return;
    };
    for name in names.iter().filter(|n| plain_file_name(n)) {
        if name.ends_with(".crdownload") && !ownership.is_new_owned(name) {
            continue;
        }
        if let Some(path) = confined_regular_file(&root, &root.join(name)) {
            let _ = std::fs::remove_file(path);
        }
    }
    cleanup_crdownloads(&root, ownership);
}

// Fail-closed: canonicalize both sides so Windows verbatim prefixes agree; sibling-prefix paths fail Path::starts_with.
fn confined_delivered_path(dir: &Path, file_path: &Path) -> Option<PathBuf> {
    confined_regular_file(dir, file_path)
}

/// Fallback delivery candidate: a plain name joined to dir and confined by
/// the same rule as the CDP filePath branch. Absolute, traversal, sibling and
/// symlink-to-outside names are all refused before any read or rename.
fn fallback_candidate(dir: &Path, name: &str) -> Option<PathBuf> {
    if !plain_file_name(name) {
        return None;
    }
    confined_regular_file(dir, &dir.join(name))
}

fn invalid(prose: String, reason: ToolReason, arg: &str) -> ToolErr {
    ToolErr::typed(
        prose,
        json!({"code": ToolCode::InvalidArgs.as_str(), "reason": reason.as_str(),
               "tool": "browser_download", "arg": arg}),
    )
}

fn cancelled(prose: String, code: ToolCode, reason: ToolReason, record: &Value) -> ToolErr {
    ToolErr::typed(
        prose,
        json!({"code": code.as_str(), "reason": reason.as_str(), "tool": "browser_download",
               "state": record.get("state").cloned().unwrap_or(Value::Null),
               "filename": record.get("filename").cloned().unwrap_or(Value::Null),
               "filePath": record.get("filePath").cloned().unwrap_or(Value::Null),
               "receivedBytes": record.get("receivedBytes").cloned().unwrap_or(Value::Null)}),
    )
}

/// Dispatcher entry point for the B5 fill lane.
pub async fn handle(browser: &Browser, args: &Value) -> Result<Value, ToolErr> {
    let started = Instant::now();
    check_unknown(
        "browser_download",
        args,
        &["dir", "accept", "timeoutMs", "maxBytes", "filename"],
    )?;

    let dir_str = args.get("dir").and_then(|v| v.as_str()).ok_or_else(|| {
        invalid(
            "browser_download: missing required arg 'dir'".to_string(),
            ToolReason::MissingArg,
            "dir",
        )
    })?;
    let dir = PathBuf::from(dir_str);
    if !dir.is_absolute() {
        return Err(invalid(
            format!("browser_download: 'dir' must be an absolute path, got '{dir_str}'"),
            ToolReason::BadValue,
            "dir",
        ));
    }
    if let Err(e) = std::fs::create_dir_all(&dir) {
        return Err(ToolErr::typed(
            format!("browser_download: cannot create '{dir_str}': {e}"),
            json!({"code": ToolCode::InvalidArgs.as_str(), "reason": ToolReason::Unreadable.as_str(),
                   "tool": "browser_download", "arg": "dir"}),
        ));
    }
    let mut cleanup = CleanupOwnership::begin(&dir);

    let accept: Vec<String> = args
        .get("accept")
        .and_then(|v| v.as_array())
        .map(|a| {
            a.iter()
                .filter_map(|x| x.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default();
    let timeout_ms = match args.get("timeoutMs") {
        None => 15_000u64,
        Some(v) => v.as_u64().ok_or_else(|| {
            invalid(
                "browser_download: 'timeoutMs' must be an integer >= 0".to_string(),
                ToolReason::BadValue,
                "timeoutMs",
            )
        })?,
    };
    let max_bytes = match args.get("maxBytes") {
        None => None,
        Some(v) => Some(v.as_u64().ok_or_else(|| {
            invalid(
                "browser_download: 'maxBytes' must be an integer >= 0".to_string(),
                ToolReason::BadValue,
                "maxBytes",
            )
        })?),
    };
    let filename = match args.get("filename") {
        None => None,
        Some(v) => {
            let name = v.as_str().ok_or_else(|| {
                invalid(
                    "browser_download: 'filename' must be a string".to_string(),
                    ToolReason::BadValue,
                    "filename",
                )
            })?;
            if !plain_file_name(name) {
                return Err(invalid(
                    format!("browser_download: 'filename' must be a plain file name, got '{name}'"),
                    ToolReason::BadValue,
                    "filename",
                ));
            }
            Some(name.to_string())
        }
    };

    browser.download_reset().await;
    // Windows paths from callers often mix separators (`C:\temp/download`).
    // CDP hands downloadPath to Chrome's native path layer, which rejects a
    // mixed path as a cancelled download, so normalise before sending it.
    let cdp_download_path = if cfg!(windows) {
        dir_str.replace('/', "\\")
    } else {
        dir_str.to_string()
    };
    let params = json!({
        "behavior": "allow",
        "downloadPath": cdp_download_path,
        "eventsEnabled": true
    });
    browser
        .cdp_raw("Browser.setDownloadBehavior", params, None)
        .await
        .map_err(ToolErr::fallback)?;

    // The page owns the URL: click its download link. The optional filename
    // selects among several links; otherwise the first one is used.
    let needle = filename.clone().unwrap_or_default();
    let expr = format!(
        "(() => {{ var links = Array.prototype.slice.call(document.querySelectorAll('a[download]')); \
         if (!links.length) return false; var a = links[0]; \
         for (var i = 0; i < links.length; i++) {{ \
           if (links[i].getAttribute('download') === {needle:?}) {{ a = links[i]; break; }} \
         }} a.click(); return true; }})()"
    );
    let clicked = browser.eval(&expr).await.map_err(ToolErr::fallback)?;
    if clicked.as_bool() != Some(true) {
        return Err(invalid(
            "browser_download: the active page has no a[download] link to follow".to_string(),
            ToolReason::NotFound,
            "dir",
        ));
    }

    let record = browser
        .download_wait(Duration::from_millis(timeout_ms), max_bytes)
        .await
        .map_err(ToolErr::fallback)?;
    // Restore the engine default; the delivered file stays where it landed.
    let _ = browser
        .cdp_raw(
            "Browser.setDownloadBehavior",
            json!({"behavior": "default"}),
            None,
        )
        .await;

    // One shared validator governs CDP's suggested name, the filePath
    // basename and the caller's filename. Unsafe CDP names are never joined
    // to dir, used as a rename target, or handed to cleanup.
    let suggested_raw = record
        .get("filename")
        .and_then(|v| v.as_str())
        .unwrap_or("");
    let suggested = if plain_file_name(suggested_raw) {
        suggested_raw.to_string()
    } else {
        String::new()
    };
    let file_path = record
        .get("filePath")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let file_basename = file_path.rsplit(['/', '\\']).next().unwrap_or("");
    let mut names = Vec::new();
    if !suggested.is_empty() {
        names.push(suggested.clone());
    }
    if plain_file_name(file_basename) {
        names.push(file_basename.to_string());
    }
    if let Some(name) = &filename {
        names.push(name.clone());
    }
    for name in &names {
        cleanup.observe(name);
    }
    cleanup.observe(file_basename);
    if let Some(guid) = record.get("guid").and_then(|v| v.as_str()) {
        cleanup.observe(guid);
    }
    let state = record.get("state").and_then(|v| v.as_str()).unwrap_or("");
    if state != "completed" {
        cleanup_partials(&dir, &names, &cleanup);
        let prose = match state {
            "aborted" => {
                "browser_download: download exceeded maxBytes and was cancelled".to_string()
            }
            "canceled" | "interrupted" => {
                format!("browser_download: download was cancelled ({state})")
            }
            _ => format!("browser_download: no download completed within {timeout_ms}ms"),
        };
        let (code, reason) = match state {
            "aborted" => (ToolCode::Cancelled, ToolReason::BudgetExceeded),
            "canceled" | "interrupted" => (ToolCode::Cancelled, ToolReason::ClientCancelled),
            _ => (ToolCode::Timeout, ToolReason::BudgetExceeded),
        };
        return Err(cancelled(prose, code, reason, &record));
    }

    let mut delivered = None;
    if !file_path.is_empty() {
        let p = PathBuf::from(&file_path);
        if p.is_file() {
            match confined_delivered_path(&dir, &p) {
                Some(confined) => delivered = Some(confined),
                None => {
                    cleanup_partials(&dir, &names, &cleanup);
                    return Err(invalid(
                        format!(
                            "browser_download: CDP reported filePath '{file_path}' outside download dir '{dir_str}'; refusing to read or deliver it"
                        ),
                        ToolReason::Rejected,
                        "dir",
                    ));
                }
            }
        }
    }
    let delivered =
        delivered
            .or_else(|| fallback_candidate(&dir, filename.as_deref().unwrap_or(&suggested)))
            .or_else(|| fallback_candidate(&dir, &suggested))
            .ok_or_else(|| {
                ToolErr::typed(
            format!("browser_download: CDP reported completion but no file landed in '{dir_str}'"),
            json!({"code": ToolCode::FileNotFound.as_str(), "reason": ToolReason::Missing.as_str(),
               "tool": "browser_download"}),
        )
            })?;

    // One handle for the read; confinement is re-verified inside the helper
    // immediately after the open (see open_confined_file).
    let mut handle = open_confined_file(&dir, &delivered).map_err(|e| ToolErr::typed(
        format!("browser_download: cannot read delivered file: {e}"),
        json!({"code": ToolCode::FileNotFound.as_str(), "reason": ToolReason::Unreadable.as_str(),
               "tool": "browser_download"}),
    ))?;
    let mut bytes = Vec::new();
    handle.read_to_end(&mut bytes).map_err(|e| ToolErr::typed(
        format!("browser_download: cannot read delivered file: {e}"),
        json!({"code": ToolCode::FileNotFound.as_str(), "reason": ToolReason::Unreadable.as_str(),
               "tool": "browser_download"}),
    ))?;
    if let Some(max) = max_bytes {
        if bytes.len() as u64 > max {
            cleanup_partials(&dir, &names, &cleanup);
            return Err(cancelled(
                format!(
                    "browser_download: delivered file is {} bytes, over maxBytes {max}",
                    bytes.len()
                ),
                ToolCode::Cancelled,
                ToolReason::BudgetExceeded,
                &record,
            ));
        }
    }

    let response_mime = record
        .get("mimeType")
        .and_then(|v| v.as_str())
        .unwrap_or("");
    let out_name = filename.clone().unwrap_or_else(|| {
        delivered
            .file_name()
            .and_then(|n| n.to_str())
            .filter(|n| plain_file_name(n))
            .unwrap_or(&suggested)
            .to_string()
    });
    if !plain_file_name(&out_name) {
        cleanup_partials(&dir, &names, &cleanup);
        return Err(invalid(
            "browser_download: CDP reported an unsafe file name; refusing to name or deliver it"
                .to_string(),
            ToolReason::Rejected,
            "dir",
        ));
    }
    let mime = if bare_mime(response_mime).is_empty() {
        mime_for_name(&out_name).to_string()
    } else {
        bare_mime(response_mime).to_string()
    };
    if !accepted(&mime, &accept) {
        cleanup_partials(&dir, &names, &cleanup);
        return Err(invalid(
            format!("browser_download: response MIME '{mime}' is not in accept {accept:?}"),
            ToolReason::Rejected,
            "accept",
        ));
    }

    // Honour the caller's filename when it differs from the suggested name.
    let final_path = if delivered.file_name().and_then(|n| n.to_str()) == Some(out_name.as_str()) {
        delivered.clone()
    } else {
        // Re-confine the source immediately before the move. Windows std has
        // no atomic renameat, so this narrows the window but cannot close it.
        if confined_delivered_path(&dir, &delivered).is_none() {
            cleanup_partials(&dir, &names, &cleanup);
            return Err(invalid(
                format!("browser_download: delivered file '{out_name}' left the download dir; refusing to rename it"),
                ToolReason::Rejected,
                "dir",
            ));
        }
        let target = dir.join(&out_name);
        let parent_ok = target
            .parent()
            .and_then(|p| p.canonicalize().ok())
            .zip(dir.canonicalize().ok())
            .map(|(a, b)| a == b)
            .unwrap_or(false);
        let target_is_symlink = std::fs::symlink_metadata(&target)
            .map(|m| m.file_type().is_symlink())
            .unwrap_or(false);
        if !parent_ok || target_is_symlink {
            cleanup_partials(&dir, &names, &cleanup);
            return Err(invalid(
                format!("browser_download: refusing to rename into unsafe target '{out_name}'"),
                ToolReason::Rejected,
                "dir",
            ));
        }
        if let Err(e) = std::fs::rename(&delivered, &target) {
            cleanup_partials(&dir, &names, &cleanup);
            return Err(ToolErr::typed(
                format!("browser_download: cannot name delivered file '{out_name}': {e}"),
                json!({"code": ToolCode::InvalidArgs.as_str(), "reason": ToolReason::SetFailed.as_str(),
                       "tool": "browser_download", "arg": "filename"}),
            ));
        }
        target
    };
    cleanup_crdownloads(&dir, &cleanup);

    let mut headers = json!({
        "content-type": mime.clone(),
        "content-length": bytes.len()
    });
    if let Some(disposition) = record.get("contentDisposition").and_then(|v| v.as_str()) {
        if !disposition.is_empty() {
            headers["content-disposition"] = json!(disposition);
        }
    }
    let body = json!({
        "path": final_path.to_string_lossy(),
        "filename": out_name,
        "bytes": bytes.len(),
        "sha256": sha256(&bytes),
        "mimeType": mime,
        "headers": headers,
        "durationMs": started.elapsed().as_millis() as u64
    });
    Ok(ok_text(body.to_string()))
}

#[cfg(test)]
mod tests {
    use super::{
        cleanup_crdownloads, cleanup_partials, confined_delivered_path, fallback_candidate,
        open_confined_file, plain_file_name, sha256, CleanupOwnership,
    };
    use std::io::Read;

    #[test]
    fn sha256_matches_known_vectors() {
        assert_eq!(
            sha256(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert_eq!(
            sha256(b"hand row B5 download payload\n"),
            "20e1664389c59576710eca014871d3f63479d4afe7087fdd182a736e5515800d"
        );
    }

    #[test]
    fn confined_delivered_path_accepts_only_files_strictly_inside_dir() {
        let root = tempfile::tempdir().expect("temp root");
        let dir = root.path().join("dl");
        let evil = root.path().join("dl-evil");
        std::fs::create_dir_all(&dir).expect("dl");
        std::fs::create_dir_all(&evil).expect("dl-evil");
        let inside = dir.join("file.txt");
        let outside = root.path().join("outside.txt");
        let sibling = evil.join("file.txt");
        for p in [&inside, &outside, &sibling] {
            std::fs::write(p, b"x").expect("seed file");
        }
        assert_eq!(
            confined_delivered_path(&dir, &inside),
            Some(inside.clone()),
            "inside-dir file accepted"
        );
        assert_eq!(
            confined_delivered_path(&dir, &outside),
            None,
            "outside-dir file refused"
        );
        assert_eq!(
            confined_delivered_path(&dir, &dir.join("..").join("outside.txt")),
            None,
            "traversal refused"
        );
        assert_eq!(
            confined_delivered_path(&dir, &sibling),
            None,
            "sibling-prefix (dl-evil) refused"
        );
    }

    #[test]
    fn cleanup_partials_never_deletes_outside_the_dir() {
        let root = tempfile::tempdir().expect("temp root");
        let dir = root.path().join("dl");
        std::fs::create_dir_all(&dir).expect("dl");
        let abs_victim = root.path().join("absolute-victim.txt");
        let traversal_victim = root.path().join("traversal-victim.txt");
        for p in [&abs_victim, &traversal_victim] {
            std::fs::write(p, b"keep").expect("seed victim");
        }
        let abs_name = abs_victim.to_string_lossy().into_owned();
        let traversal_name = format!(
            "../{}",
            traversal_victim.file_name().unwrap().to_string_lossy()
        );

        let ownership = CleanupOwnership::begin(&dir);
        cleanup_partials(&dir, &[abs_name, traversal_name], &ownership);

        assert!(abs_victim.is_file(), "absolute victim must survive cleanup");
        assert!(
            traversal_victim.is_file(),
            "../ victim must survive cleanup"
        );
    }

    #[test]
    fn cleanup_removes_only_this_call_owned_new_partial_inside_dir() {
        let root = tempfile::tempdir().expect("temp root");
        let dir = root.path().join("dl");
        std::fs::create_dir_all(&dir).expect("dl");
        let mut ownership = CleanupOwnership::begin(&dir);
        ownership.observe("report");
        ownership.observe("report.txt");
        let partial = dir.join("report.crdownload");
        let plain_partial = dir.join("report.txt");
        let unrelated = dir.join("keep.txt");
        std::fs::write(&partial, b"x").expect("seed partial");
        std::fs::write(&plain_partial, b"x").expect("seed plain partial");
        std::fs::write(&unrelated, b"x").expect("seed unrelated");

        cleanup_partials(
            &dir,
            &["report.crdownload".to_string(), "report.txt".to_string()],
            &ownership,
        );

        assert!(!partial.exists(), "this-call owned new partial removed");
        assert!(!plain_partial.exists(), "named plain partial removed");
        assert!(unrelated.is_file(), "unrelated in-dir file untouched");
    }

    #[test]
    fn cleanup_preserves_preexisting_same_name_crdownload() {
        let root = tempfile::tempdir().expect("temp root");
        let dir = root.path().join("dl");
        std::fs::create_dir_all(&dir).expect("dl");
        let preexisting = dir.join("report.txt.crdownload");
        std::fs::write(&preexisting, b"x").expect("seed preexisting");
        let mut ownership = CleanupOwnership::begin(&dir);
        ownership.observe("report.txt");

        cleanup_partials(&dir, &["report.txt".to_string()], &ownership);
        cleanup_crdownloads(&dir, &ownership);

        assert!(
            preexisting.is_file(),
            "pre-existing same-name partial must survive"
        );
    }

    #[test]
    fn cleanup_preserves_concurrent_other_name_crdownload() {
        let root = tempfile::tempdir().expect("temp root");
        let dir = root.path().join("dl");
        std::fs::create_dir_all(&dir).expect("dl");
        let mut ownership = CleanupOwnership::begin(&dir);
        ownership.observe("report.txt");
        let own = dir.join("report.txt.crdownload");
        let other = dir.join("other.txt.crdownload");
        std::fs::write(&own, b"x").expect("seed own");
        std::fs::write(&other, b"x").expect("seed other");

        cleanup_partials(&dir, &["report.txt".to_string()], &ownership);

        assert!(!own.exists(), "this-call owned new partial removed");
        assert!(
            other.is_file(),
            "concurrent other-name partial must survive"
        );
    }

    #[test]
    fn cleanup_crdownloads_removes_guid_owned_new_partial_only() {
        let root = tempfile::tempdir().expect("temp root");
        let dir = root.path().join("dl");
        std::fs::create_dir_all(&dir).expect("dl");
        let guid = "11111111-2222-3333-4444-555555555555";
        let mut ownership = CleanupOwnership::begin(&dir);
        ownership.observe(guid);
        let own = dir.join(format!("{guid}.crdownload"));
        let other = dir.join("99999999-8888-7777-6666-555555555555.crdownload");
        std::fs::write(&own, b"x").expect("seed own guid partial");
        std::fs::write(&other, b"x").expect("seed other guid partial");

        cleanup_crdownloads(&dir, &ownership);

        assert!(!own.exists(), "guid-owned new partial removed");
        assert!(other.is_file(), "other-guid partial must survive");
    }

    #[test]
    fn fallback_candidate_rejects_absolute_traversal_sibling_and_symlink() {
        let root = tempfile::tempdir().expect("temp root");
        let dir = root.path().join("dl");
        let sibling = root.path().join("dl-evil");
        std::fs::create_dir_all(&dir).expect("dl");
        std::fs::create_dir_all(&sibling).expect("dl-evil");
        let inside = dir.join("inside.txt");
        let abs_victim = root.path().join("absolute-victim.txt");
        let traversal_victim = root.path().join("traversal-victim.txt");
        let sibling_file = sibling.join("secret.txt");
        for p in [&inside, &abs_victim, &traversal_victim, &sibling_file] {
            std::fs::write(p, b"x").expect("seed file");
        }

        assert_eq!(
            fallback_candidate(&dir, "inside.txt"),
            Some(inside.clone()),
            "plain in-dir file still accepted (no happy-path regression)"
        );
        assert_eq!(
            fallback_candidate(&dir, &abs_victim.to_string_lossy()),
            None,
            "absolute candidate refused"
        );
        assert_eq!(
            fallback_candidate(&dir, "../traversal-victim.txt"),
            None,
            "../ traversal candidate refused"
        );
        assert_eq!(
            fallback_candidate(&dir, "../dl-evil/secret.txt"),
            None,
            "sibling-prefix candidate refused"
        );

        let link = dir.join("link.crdownload");
        #[cfg(windows)]
        let made = std::os::windows::fs::symlink_file(&abs_victim, &link);
        #[cfg(not(windows))]
        let made = std::os::unix::fs::symlink(&abs_victim, &link);
        match made {
            Ok(()) => {
                assert_eq!(
                    fallback_candidate(&dir, "link.crdownload"),
                    None,
                    "symlink-to-outside candidate refused"
                );
                let mut ownership = CleanupOwnership::begin(&dir);
                ownership.observe("link.crdownload");
                cleanup_partials(&dir, &["link.crdownload".to_string()], &ownership);
                assert!(
                    std::fs::symlink_metadata(&link).is_ok(),
                    "cleanup must skip symlinks"
                );
                assert!(abs_victim.is_file(), "symlink target untouched by cleanup");
            }
            Err(e) => {
                eprintln!(
                    "ENV LIMITATION: symlink creation refused ({e}); symlink assertions skipped; deterministic absolute/traversal/sibling assertions still enforced"
                );
            }
        }
    }

    #[test]
    fn plain_file_name_rejects_non_plain_components() {
        for bad in [
            "",
            ".",
            "..",
            "a/b.txt",
            "a\\b.txt",
            "a\0b.txt",
            "C:evil.txt",
            "C:\\evil.txt",
            "\\\\server\\share\\evil.txt",
            "../evil.txt",
        ] {
            assert!(!plain_file_name(bad), "must reject {bad:?}");
        }
        for good in ["report.txt", "my file (1).pdf", ".hidden"] {
            assert!(plain_file_name(good), "must accept {good:?}");
        }
    }

    #[test]
    fn open_confined_file_reads_in_dir_file_and_refuses_symlink() {
        let root = tempfile::tempdir().expect("temp root");
        let dir = root.path().join("dl");
        std::fs::create_dir_all(&dir).expect("dl");
        let inside = dir.join("inside.txt");
        std::fs::write(&inside, b"data").expect("seed in-dir file");

        let mut handle = open_confined_file(&dir, &inside).expect("in-dir file opens");
        let mut buf = Vec::new();
        handle.read_to_end(&mut buf).expect("read pinned handle");
        assert_eq!(buf, b"data", "in-dir bytes readable");

        let outside = root.path().join("secret.txt");
        std::fs::write(&outside, b"secret").expect("seed outside file");
        let link = dir.join("leak.txt");
        #[cfg(windows)]
        let made = std::os::windows::fs::symlink_file(&outside, &link);
        #[cfg(not(windows))]
        let made = std::os::unix::fs::symlink(&outside, &link);
        match made {
            Ok(()) => assert!(
                open_confined_file(&dir, &link).is_err(),
                "symlink-to-outside open refused"
            ),
            Err(e) => eprintln!(
                "ENV LIMITATION: symlink creation refused ({e}); open symlink assertion skipped"
            ),
        }
    }
}
