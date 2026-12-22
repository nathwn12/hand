use std::io;
use std::net::IpAddr;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, ReadBuf};
use tokio::net::TcpStream;
use tokio_rustls::client::TlsStream;
use tokio_rustls::TlsConnector;

/// C132 derived fetch cap: a quarter of the reply token budget
/// (itself RAM/payload-derived), banded 16KiB..4MiB.
pub(crate) fn derive_fetch_cap_bytes() -> usize {
    (crate::browser::token_char_budget() / 4).clamp(16 * 1024, 4 * 1024 * 1024)
}

/// C132 timeout from the derived cap at a floor throughput of
/// 64KiB/s, banded 1s..60s; `HAND_FETCH_TIMEOUT_MS` overrides.
pub(crate) fn derive_fetch_timeout_ms(cap_bytes: usize) -> u64 {
    if let Ok(v) = std::env::var("HAND_FETCH_TIMEOUT_MS") {
        if let Ok(n) = v.trim().parse::<u64>() {
            if n > 0 {
                return n;
            }
        }
    }
    ((cap_bytes / 1024) * 1000 / 64).clamp(1_000, 60_000) as u64
}

// Minimal HTTP/1.1 GET client over tokio TCP (+ rustls for https).
// This replaces reqwest, which only the two GET sites in this crate
// used; the behavior they relied on is preserved: redirects (up to 10),
// chunked / content-length / close-delimited bodies, and native-root
// TLS verification for https.

struct ParsedUrl {
    secure: bool,
    host: String,
    port: u16,
    authority: String,
    path: String,
}

fn parse_url(url: &str) -> Result<ParsedUrl, String> {
    let (secure, rest) = if let Some(r) = url.strip_prefix("https://") {
        (true, r)
    } else if let Some(r) = url.strip_prefix("http://") {
        (false, r)
    } else {
        return Err(format!("unsupported url scheme: {url}"));
    };
    let auth_end = rest.find(['/', '?']).unwrap_or(rest.len());
    let mut authority = &rest[..auth_end];
    if let Some(at) = authority.rfind('@') {
        authority = &authority[at + 1..];
    }
    if authority.is_empty() {
        return Err(format!("missing host in url: {url}"));
    }
    let default_port = if secure { 443 } else { 80 };
    let (host, port) = if let Some(stripped) = authority.strip_prefix('[') {
        let end = stripped
            .find(']')
            .ok_or_else(|| format!("bad ipv6 host in url: {url}"))?;
        let port = match stripped[end + 1..].strip_prefix(':') {
            Some(p) => p.parse().map_err(|_| format!("bad port in url: {url}"))?,
            None => default_port,
        };
        (stripped[..end].to_string(), port)
    } else if let Some(colon) = authority.rfind(':') {
        let (h, p) = authority.split_at(colon);
        match p[1..].parse::<u16>() {
            Ok(port) => (h.to_string(), port),
            Err(_) => (authority.to_string(), default_port),
        }
    } else {
        (authority.to_string(), default_port)
    };
    let mut path = if auth_end < rest.len() {
        rest[auth_end..].to_string()
    } else {
        "/".to_string()
    };
    if path.starts_with('?') {
        path = format!("/{path}");
    }
    if let Some(frag) = path.find('#') {
        path.truncate(frag);
    }
    if path.is_empty() {
        path.push('/');
    }
    Ok(ParsedUrl {
        secure,
        host,
        port,
        authority: authority.to_string(),
        path,
    })
}

/// Host part of an absolute http(s) URL, for cookie-domain matching.
pub(crate) fn url_host(url: &str) -> Option<String> {
    let p = parse_url(url).ok()?;
    if p.host.is_empty() {
        None
    } else {
        Some(p.host)
    }
}

fn resolve_redirect(base: &ParsedUrl, loc: &str) -> Result<String, String> {
    let loc = loc.trim();
    if loc.starts_with("http://") || loc.starts_with("https://") {
        return Ok(loc.to_string());
    }
    let scheme = if base.secure { "https" } else { "http" };
    if let Some(rest) = loc.strip_prefix("//") {
        return Ok(format!("{scheme}://{rest}"));
    }
    if loc.starts_with('/') {
        return Ok(format!("{scheme}://{}{loc}", base.authority));
    }
    let cur_path = base.path.split('?').next().unwrap_or("/");
    let dir = match cur_path.rfind('/') {
        Some(i) => &cur_path[..=i],
        None => "/",
    };
    let joined = format!("{dir}{loc}");
    let (joined_path, query) = match joined.find('?') {
        Some(q) => (&joined[..q], &joined[q..]),
        None => (joined.as_str(), ""),
    };
    let mut segs: Vec<&str> = Vec::new();
    for seg in joined_path.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                segs.pop();
            }
            s => segs.push(s),
        }
    }
    Ok(format!(
        "{scheme}://{}/{}{}",
        base.authority,
        segs.join("/"),
        query
    ))
}

enum Stream {
    Plain(TcpStream),
    Tls(Box<TlsStream<TcpStream>>),
}

impl AsyncRead for Stream {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        match &mut *self {
            Stream::Plain(s) => Pin::new(s).poll_read(cx, buf),
            Stream::Tls(s) => Pin::new(&mut **s).poll_read(cx, buf),
        }
    }
}

impl AsyncWrite for Stream {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        match &mut *self {
            Stream::Plain(s) => Pin::new(s).poll_write(cx, buf),
            Stream::Tls(s) => Pin::new(&mut **s).poll_write(cx, buf),
        }
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        match &mut *self {
            Stream::Plain(s) => Pin::new(s).poll_flush(cx),
            Stream::Tls(s) => Pin::new(&mut **s).poll_flush(cx),
        }
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        match &mut *self {
            Stream::Plain(s) => Pin::new(s).poll_shutdown(cx),
            Stream::Tls(s) => Pin::new(&mut **s).poll_shutdown(cx),
        }
    }
}

fn tls_config() -> Result<Arc<rustls::ClientConfig>, String> {
    static CONFIG: std::sync::OnceLock<Arc<rustls::ClientConfig>> = std::sync::OnceLock::new();
    if let Some(c) = CONFIG.get() {
        return Ok(c.clone());
    }
    let mut roots = rustls::RootCertStore::empty();
    let loaded = rustls_native_certs::load_native_certs();
    for cert in loaded.certs {
        let _ = roots.add(cert);
    }
    if roots.is_empty() {
        return Err("no native root certificates loaded".to_string());
    }
    // Ring provider (no post-quantum key exchange; rustls deprecates its
    // constructor for that reason only). `builder_with_provider` needs no
    // process-global install; tungstenite's wss path uses the ring
    // crate feature enabled in Cargo.toml.
    #[allow(deprecated)]
    let provider = rustls::crypto::ring::default_provider();
    let mut config = rustls::ClientConfig::builder_with_provider(Arc::new(provider))
        .with_safe_default_protocol_versions()
        .map_err(|e| format!("tls versions: {e}"))?
        .with_root_certificates(roots)
        .with_no_client_auth();
    config.alpn_protocols.push(b"http/1.1".to_vec());
    let config = Arc::new(config);
    Ok(CONFIG.get_or_init(|| config.clone()).clone())
}

async fn connect(p: &ParsedUrl) -> Result<Stream, String> {
    let tcp = TcpStream::connect((p.host.as_str(), p.port))
        .await
        .map_err(|e| format!("connect {}:{}: {e}", p.host, p.port))?;
    if !p.secure {
        return Ok(Stream::Plain(tcp));
    }
    let server_name = match p.host.parse::<IpAddr>() {
        Ok(ip) => rustls::pki_types::ServerName::IpAddress(ip.into()),
        Err(_) => rustls::pki_types::ServerName::try_from(p.host.clone())
            .map_err(|e| format!("bad server name {}: {e}", p.host))?,
    };
    let connector = TlsConnector::from(tls_config()?);
    let tls = connector
        .connect(server_name, tcp)
        .await
        .map_err(|e| format!("tls {}: {e}", p.host))?;
    Ok(Stream::Tls(Box::new(tls)))
}

struct ResponseHead {
    status: u16,
    reason: String,
    content_length: Option<u64>,
    location: Option<String>,
}

enum ChunkState {
    Size,
    Data,
    Trailers,
    Done,
}

struct HttpReader {
    stream: Stream,
    buf: Vec<u8>,
    eof: bool,
    cl_remaining: Option<u64>,
    chunked: bool,
    chunk_state: ChunkState,
    chunk_remaining: u64,
}

impl HttpReader {
    async fn fill(&mut self) -> Result<usize, String> {
        if self.eof {
            return Ok(0);
        }
        let mut tmp = [0u8; 8192];
        let n = self
            .stream
            .read(&mut tmp)
            .await
            .map_err(|e| e.to_string())?;
        if n == 0 {
            self.eof = true;
        }
        self.buf.extend_from_slice(&tmp[..n]);
        Ok(n)
    }

    async fn read_line(&mut self, max: usize) -> Result<Vec<u8>, String> {
        loop {
            if let Some(i) = self.buf.iter().position(|&b| b == b'\n') {
                return Ok(self.buf.drain(..=i).collect());
            }
            if self.buf.len() > max {
                return Err("line too long".to_string());
            }
            if self.fill().await? == 0 {
                if self.buf.is_empty() {
                    return Err("unexpected eof".to_string());
                }
                return Ok(std::mem::take(&mut self.buf));
            }
        }
    }

    async fn read_head(&mut self) -> Result<ResponseHead, String> {
        let first = self.read_line(8192).await?;
        let first = String::from_utf8_lossy(&first);
        let mut parts = first.splitn(3, ' ');
        let _version = parts.next();
        let status: u16 = parts
            .next()
            .and_then(|s| s.trim().parse().ok())
            .ok_or_else(|| format!("bad status line: {first}"))?;
        let reason = parts.next().unwrap_or("").trim_end().to_string();
        let mut head = ResponseHead {
            status,
            reason,
            content_length: None,
            location: None,
        };
        let mut chunked = false;
        let mut lines = 0;
        loop {
            lines += 1;
            if lines > 100 {
                return Err("too many headers".to_string());
            }
            let line = self.read_line(8192).await?;
            let line = String::from_utf8_lossy(&line);
            let line = line.trim_end();
            if line.is_empty() {
                break;
            }
            if let Some((name, value)) = line.split_once(':') {
                let value = value.trim();
                match name.trim().to_ascii_lowercase().as_str() {
                    "content-length" => head.content_length = value.parse().ok(),
                    "transfer-encoding" => chunked = value.to_ascii_lowercase().contains("chunked"),
                    "location" => head.location = Some(value.to_string()),
                    _ => {}
                }
            }
        }
        self.chunked = chunked;
        self.cl_remaining = head.content_length;
        Ok(head)
    }

    async fn read_up_to(&mut self, want: usize) -> Result<Vec<u8>, String> {
        while self.buf.is_empty() && !self.eof {
            self.fill().await?;
        }
        let n = want.min(self.buf.len());
        Ok(self.buf.drain(..n).collect())
    }

    async fn body_chunk(&mut self) -> Result<Option<Vec<u8>>, String> {
        if self.chunked {
            return self.next_chunked().await;
        }
        if let Some(rem) = self.cl_remaining {
            if rem == 0 {
                return Ok(None);
            }
            let want = rem.min(8192) as usize;
            let data = self.read_up_to(want).await?;
            if data.is_empty() {
                return Err("unexpected eof in body".to_string());
            }
            self.cl_remaining = Some(rem - data.len() as u64);
            return Ok(Some(data));
        }
        let data = self.read_up_to(8192).await?;
        if data.is_empty() {
            Ok(None)
        } else {
            Ok(Some(data))
        }
    }

    async fn next_chunked(&mut self) -> Result<Option<Vec<u8>>, String> {
        loop {
            match self.chunk_state {
                ChunkState::Size => {
                    let line = self.read_line(8192).await?;
                    let line = String::from_utf8_lossy(&line);
                    let size_str = line.trim().split(';').next().unwrap_or("").trim();
                    let size = u64::from_str_radix(size_str, 16)
                        .map_err(|_| format!("bad chunk size: {line}"))?;
                    if size == 0 {
                        self.chunk_state = ChunkState::Trailers;
                    } else {
                        self.chunk_remaining = size;
                        self.chunk_state = ChunkState::Data;
                    }
                }
                ChunkState::Data => {
                    let want = self.chunk_remaining.min(8192) as usize;
                    let data = self.read_up_to(want).await?;
                    if data.is_empty() {
                        return Err("unexpected eof in chunk".to_string());
                    }
                    self.chunk_remaining -= data.len() as u64;
                    if self.chunk_remaining == 0 {
                        let _ = self.read_line(8192).await?;
                        self.chunk_state = ChunkState::Size;
                    }
                    return Ok(Some(data));
                }
                ChunkState::Trailers => {
                    let line = self.read_line(8192).await?;
                    if line == b"\r\n" || line == b"\n" || line.is_empty() {
                        self.chunk_state = ChunkState::Done;
                        return Ok(None);
                    }
                }
                ChunkState::Done => return Ok(None),
            }
        }
    }

    async fn has_more_body(&mut self) -> bool {
        if self.chunked {
            return matches!(self.body_chunk().await, Ok(Some(_)));
        }
        if let Some(rem) = self.cl_remaining {
            return rem > 0;
        }
        matches!(self.body_chunk().await, Ok(Some(_)))
    }
}

struct OpenResponse {
    reader: HttpReader,
    head: ResponseHead,
}

async fn open_get(url: &str, user_agent: Option<&str>) -> Result<OpenResponse, String> {
    let mut current = url.to_string();
    for _ in 0..=10 {
        let parsed = parse_url(&current)?;
        let mut stream = connect(&parsed).await?;
        let mut req = format!(
            "GET {} HTTP/1.1\r\nHost: {}\r\nAccept: */*\r\nAccept-Encoding: identity\r\nConnection: close\r\n",
            parsed.path, parsed.authority
        );
        if let Some(ua) = user_agent {
            req.push_str(&format!("User-Agent: {ua}\r\n"));
        }
        req.push_str("\r\n");
        stream
            .write_all(req.as_bytes())
            .await
            .map_err(|e| format!("send request: {e}"))?;
        let mut reader = HttpReader {
            stream,
            buf: Vec::new(),
            eof: false,
            cl_remaining: None,
            chunked: false,
            chunk_state: ChunkState::Size,
            chunk_remaining: 0,
        };
        let head = reader.read_head().await?;
        if matches!(head.status, 301 | 302 | 303 | 307 | 308) {
            if let Some(loc) = &head.location {
                current = resolve_redirect(&parsed, loc)?;
                continue;
            }
        }
        return Ok(OpenResponse { reader, head });
    }
    Err("too many redirects".to_string())
}

/// GET `url` (following redirects), returning (status, reason, body text).
pub(crate) async fn http_get_text(
    url: &str,
    timeout: Duration,
) -> Result<(u16, String, String), String> {
    let fut = async {
        let mut resp = open_get(url, None).await?;
        let status = resp.head.status;
        let reason = resp.head.reason.clone();
        let mut body = Vec::new();
        while let Some(chunk) = resp.reader.body_chunk().await? {
            body.extend_from_slice(&chunk);
        }
        Ok::<(u16, String, String), String>((
            status,
            reason,
            String::from_utf8_lossy(&body).into_owned(),
        ))
    };
    match tokio::time::timeout(timeout, fut).await {
        Ok(r) => r,
        Err(_) => Err("operation timed out".to_string()),
    }
}

/// Streaming GET (following redirects, at most 10) to a file on disk:
/// hashes SHA-256 on the fly, aborts as soon as more than `max_bytes`
/// arrive, and bounds every wait (whole transfer by `total_timeout`,
/// each body read by `idle_timeout`). Returns (bytes written, hex sha256).
pub(crate) async fn http_get_to_file(
    url: &str,
    dest: &std::path::Path,
    max_bytes: u64,
    total_timeout: Duration,
    idle_timeout: Duration,
) -> Result<(u64, String), String> {
    use sha2::{Digest, Sha256};
    use std::io::Write as _;
    let fut = async {
        let mut resp = open_get(url, Some("gladius/0.1"))
            .await
            .map_err(|e| format!("http get: {e}"))?;
        let status = resp.head.status;
        if !(200..300).contains(&status) {
            let reason = resp.head.reason.trim();
            return Err(if reason.is_empty() {
                format!("http {status}")
            } else {
                format!("http {status} {reason}")
            });
        }
        if let Some(cl) = resp.head.content_length {
            if cl > max_bytes {
                return Err(format!(
                    "content-length {cl} exceeds the {max_bytes}-byte cap"
                ));
            }
        }
        let mut file =
            std::fs::File::create(dest).map_err(|e| format!("create {}: {e}", dest.display()))?;
        let mut hasher = Sha256::new();
        let mut written: u64 = 0;
        loop {
            let chunk = match tokio::time::timeout(idle_timeout, resp.reader.body_chunk()).await {
                Ok(r) => r?,
                Err(_) => {
                    return Err(format!(
                        "idle timeout after {idle_timeout:?} with no body data \
                         ({written} of <= {max_bytes} bytes written)"
                    ));
                }
            };
            let Some(chunk) = chunk else { break };
            written += chunk.len() as u64;
            if written > max_bytes {
                return Err(format!(
                    "download exceeds the {max_bytes}-byte cap at {written} bytes"
                ));
            }
            hasher.update(&chunk);
            file.write_all(&chunk)
                .map_err(|e| format!("write {}: {e}", dest.display()))?;
        }
        file.flush()
            .map_err(|e| format!("write {}: {e}", dest.display()))?;
        let mut hex = String::with_capacity(64);
        for b in hasher.finalize() {
            hex.push_str(&format!("{b:02x}"));
        }
        Ok::<(u64, String), String>((written, hex))
    };
    match tokio::time::timeout(total_timeout, fut).await {
        Ok(r) => r,
        Err(_) => Err(format!("download timed out after {total_timeout:?}")),
    }
}

pub struct FetchedText {
    pub text: String,
    pub truncated: bool,
    pub cap_bytes: usize,
    pub timeout_ms: u64,
}

pub async fn fetch_text(url: &str) -> Result<FetchedText, String> {
    let cap = derive_fetch_cap_bytes();
    let timeout_ms = derive_fetch_timeout_ms(cap);
    let fut = async {
        let mut resp = open_get(url, Some("gladius/0.1"))
            .await
            .map_err(|e| format!("http get: {e}"))?;
        let status = resp.head.status;
        if !(200..300).contains(&status) {
            let reason = resp.head.reason.trim();
            return Err(if reason.is_empty() {
                format!("http {status}")
            } else {
                format!("http {status} {reason}")
            });
        }
        let hint = resp.head.content_length.unwrap_or(0).min(cap as u64) as usize;
        let mut buf = Vec::with_capacity(hint.max(1));
        let mut truncated = false;
        while buf.len() < cap {
            match resp
                .reader
                .body_chunk()
                .await
                .map_err(|e| format!("http body: {e}"))?
            {
                Some(c) => {
                    let room = cap - buf.len();
                    if c.len() <= room {
                        buf.extend_from_slice(&c);
                    } else {
                        buf.extend_from_slice(&c[..room]);
                        truncated = true;
                        break;
                    }
                }
                None => break,
            }
        }
        if !truncated && buf.len() >= cap && resp.reader.has_more_body().await {
            truncated = true;
        }
        Ok::<FetchedText, String>(FetchedText {
            text: html_to_text(&String::from_utf8_lossy(&buf)),
            truncated,
            cap_bytes: cap,
            timeout_ms,
        })
    };
    match tokio::time::timeout(Duration::from_millis(timeout_ms), fut).await {
        Ok(r) => r,
        Err(_) => Err("http get: operation timed out".to_string()),
    }
}

fn html_to_text(html: &str) -> String {
    let mut out = String::with_capacity(html.len().min(32768));
    let mut in_tag = false;
    let mut tag_buf = String::new();
    #[derive(Clone, Copy, PartialEq)]
    enum Comment {
        Start,
        StartDash,
        Data,
        EndDash,
        End,
        EndBang,
        Done,
    }
    let mut comment = Comment::Start;
    let mut in_comment = false;
    let mut skip: Option<&str> = None;
    for (pos, c) in html.char_indices() {
        if let Some(raw_tag) = skip {
            if !in_tag {
                let rest = &html[pos..];
                let end = 2 + raw_tag.len();
                let matches_end = rest.starts_with("</")
                    && rest
                        .get(2..end)
                        .is_some_and(|name| name.eq_ignore_ascii_case(raw_tag))
                    && rest
                        .get(end..)
                        .and_then(|tail| tail.chars().next())
                        .is_some_and(|ch| ch.is_ascii_whitespace() || ch == '/' || ch == '>');
                if !matches_end {
                    continue;
                }
            }
        }
        if in_comment {
            comment = match (comment, c) {
                (Comment::Start, '>') => Comment::Done,
                (Comment::Start, '-') => Comment::StartDash,
                (Comment::Start, _) => Comment::Data,
                (Comment::StartDash, '>') => Comment::Done,
                (Comment::StartDash, '-') => Comment::End,
                (Comment::StartDash, _) => Comment::Data,
                (Comment::Data, '-') => Comment::EndDash,
                (Comment::Data, _) => Comment::Data,
                (Comment::EndDash, '-') => Comment::End,
                (Comment::EndDash, _) => Comment::Data,
                (Comment::End, '>') => Comment::Done,
                (Comment::End, '!') => Comment::EndBang,
                (Comment::End, '-') => Comment::End,
                (Comment::End, _) => Comment::Data,
                (Comment::EndBang, '>') => Comment::Done,
                (Comment::EndBang, '-') => Comment::EndDash,
                (Comment::EndBang, _) => Comment::Data,
                (Comment::Done, _) => Comment::Done,
            };
            if comment == Comment::Done {
                in_comment = false;
            }
            continue;
        }
        if in_tag {
            if c == '>' {
                in_tag = false;
                let t = tag_buf.trim();
                let closing = t.starts_with('/');
                let name = t
                    .trim_start_matches('/')
                    .split(|ch: char| ch.is_whitespace() || ch == '/')
                    .next()
                    .unwrap_or("")
                    .to_lowercase();
                if skip.is_some() {
                    if closing && skip == Some(name.as_str()) {
                        skip = None;
                    }
                } else if !closing && (name == "script" || name == "style") {
                    skip = Some(if name == "script" { "script" } else { "style" });
                } else {
                    out.push(' ');
                }
                tag_buf.clear();
            } else {
                tag_buf.push(c);
                if tag_buf == "!--" {
                    in_tag = false;
                    tag_buf.clear();
                    in_comment = true;
                    comment = Comment::Start;
                }
            }
            continue;
        }
        if c == '<' {
            in_tag = true;
            tag_buf.clear();
            continue;
        }
        if skip.is_some() {
            continue;
        }
        out.push(c);
    }
    let s = out
        .replace("&nbsp;", " ")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&apos;", "'")
        .replace("&amp;", "&");
    let collapsed = s.split_whitespace().collect::<Vec<_>>().join(" ");
    if collapsed.chars().count() > 8000 {
        collapsed.chars().take(8000).collect()
    } else {
        collapsed
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    #[test]
    fn entities_decode_exactly_once() {
        assert_eq!(html_to_text("<p>&amp;lt;tag&amp;gt;</p>"), "&lt;tag&gt;");
        assert_eq!(html_to_text("<p>&lt;tag&gt;</p>"), "<tag>");
        assert_eq!(html_to_text("<p>&amp;amp;</p>"), "&amp;");
        assert_eq!(html_to_text("<p>a&nbsp;b &quot;q&quot;</p>"), "a b \"q\"");
    }

    #[test]
    fn script_and_style_end_only_at_their_matching_closing_tag() {
        assert_eq!(
            html_to_text("<script>const x = '</style>'; secret</script><p>visible</p>"),
            "visible"
        );
        assert_eq!(
            html_to_text("<style>/* </script> secret */</style><p>visible</p>"),
            "visible"
        );
    }

    #[test]
    fn less_than_in_raw_text_does_not_consume_the_closing_tag() {
        assert_eq!(
            html_to_text("<script>if (a < b) x++;</script><p>visible</p>"),
            "visible"
        );
        assert_eq!(
            html_to_text("<style>/* a < b */</STYLE><p>visible</p>"),
            "visible"
        );
        assert_eq!(
            html_to_text("<script>ignore </scripture> secret</ScRiPt ><p>visible</p>"),
            "visible"
        );
    }

    #[test]
    fn html_comments_are_dropped_whole() {
        assert_eq!(html_to_text("<!-- secret --><p>visible</p>"), "visible");
        assert_eq!(
            html_to_text("<!-- secret > still hidden --><p>visible</p>"),
            "visible"
        );
        assert_eq!(
            html_to_text("<!-- <p>hidden</p> --><p>visible</p>"),
            "visible"
        );
        assert_eq!(html_to_text("<div>a<!-- <p>b</p> -->c</div>"), "ac");
    }

    #[test]
    fn unclosed_html_comment_runs_to_end_of_input() {
        assert_eq!(html_to_text("<!-- secret > still hidden"), "");
        assert_eq!(html_to_text("<p>visible</p><!-- secret > still"), "visible");
    }

    #[test]
    fn comment_terminators_match_the_html_tokenizer() {
        assert_eq!(html_to_text("<!-- secret > --!><p>visible</p>"), "visible");
        assert_eq!(html_to_text("<!--><p>visible</p>"), "visible");
        assert_eq!(html_to_text("<!---><p>visible</p>"), "visible");
        assert_eq!(html_to_text("<!----><p>visible</p>"), "visible");
        assert_eq!(html_to_text("<!-- a -- b --><p>visible</p>"), "visible");
    }

    #[test]
    fn a_single_dash_is_not_a_comment_terminator() {
        assert_eq!(html_to_text("<!-- x -><p>visible</p> --> tail"), "tail");
        assert_eq!(html_to_text("<!-- x - --><p>visible</p>"), "visible");
    }

    #[test]
    fn comment_end_bang_takes_exactly_one_bang() {
        assert_eq!(
            html_to_text("<!-- x --!!>hidden --><p>visible</p>"),
            "visible"
        );
        assert_eq!(
            html_to_text("<!-- x --!->hidden --><p>visible</p>"),
            "visible"
        );
    }

    #[test]
    fn comment_markers_in_raw_text_are_not_comments() {
        assert_eq!(
            html_to_text("<script>var a = \"<!--\";</script><p>visible</p>"),
            "visible"
        );
        assert_eq!(
            html_to_text("<style>/* <!-- */</style><p>visible</p>"),
            "visible"
        );
        assert_eq!(
            html_to_text("<script>if (a-->b) c();</script><p>visible</p>"),
            "visible"
        );
    }

    #[test]
    fn tags_inside_comments_are_comment_text() {
        assert_eq!(html_to_text("<!-- <script> --><p>visible</p>"), "visible");
        assert_eq!(html_to_text("<!-- <style> --><p>visible</p>"), "visible");
    }

    #[test]
    fn comment_fix_leaves_data_text_alone() {
        assert_eq!(html_to_text("<p>a > b</p>"), "a > b");
    }

    #[tokio::test]
    async fn fetch_streams_within_byte_budget() {
        let prefix = "<html><body><p>FETCH_HEAD_MARKER_8m</p>";
        let body_len: usize = 8 * 1024 * 1024;
        assert!(body_len > prefix.len(), "body dwarfs the prefix");
        let ln = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("loopback bind");
        let port = ln.local_addr().expect("loopback addr").port();
        let srv = tokio::spawn(async move {
            let (mut s, _) = ln.accept().await.expect("loopback accept");
            let worker = tokio::spawn(async move {
                let mut buf = vec![0u8; 4096];
                let mut req = Vec::new();
                loop {
                    match tokio::time::timeout(std::time::Duration::from_secs(5), s.read(&mut buf))
                        .await
                    {
                        Ok(Ok(0)) => return 0usize,
                        Ok(Ok(n)) => {
                            req.extend_from_slice(&buf[..n]);
                            if req.windows(4).any(|w| w == b"\r\n\r\n") || req.len() > 8192 {
                                break;
                            }
                        }
                        _ => return 0usize,
                    }
                }
                let head = format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {body_len}\r\nConnection: close\r\nContent-Type: text/html\r\n\r\n{prefix}"
            );
                if s.write_all(head.as_bytes()).await.is_err() {
                    return 0usize;
                }
                let mut sent = prefix.len();
                let chunk = vec![b'x'; 65536];
                while sent < body_len {
                    let want = (body_len - sent).min(chunk.len());
                    match s.write_all(&chunk[..want]).await {
                        Ok(()) => sent += want,
                        Err(_) => break,
                    }
                }
                let _ = s.shutdown().await;
                sent
            });
            worker.await.unwrap_or(0)
        });
        let url = format!("http://127.0.0.1:{port}/big");
        let t0 = std::time::Instant::now();
        let fetched = fetch_text(&url).await.expect("bounded fetch ok");
        let dt = t0.elapsed();
        let text = fetched.text.clone();
        assert!(
            text.contains("FETCH_HEAD_MARKER_8m"),
            "head of body is stripped"
        );
        assert!(
            fetched.truncated,
            "C132: truncation is reported, not silent (cap {} bytes)",
            fetched.cap_bytes
        );
        assert!(
            text.len() <= fetched.cap_bytes,
            "final cap still holds: {} bytes <= {}",
            text.len(),
            fetched.cap_bytes
        );
        let sent = srv.await.expect("server task");
        assert!(
            sent < body_len / 2,
            "client stopped early: server wrote {sent}/{body_len} body bytes"
        );
        assert!(
            dt < Duration::from_secs(15),
            "bounded fetch is fast: {dt:?}"
        );
    }

    async fn serve_responses(responses: Vec<&'static str>) -> u16 {
        let ln = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("loopback bind");
        let port = ln.local_addr().expect("loopback addr").port();
        tokio::spawn(async move {
            for resp in responses {
                let (mut s, _) = match ln.accept().await {
                    Ok(x) => x,
                    Err(_) => return,
                };
                let mut buf = vec![0u8; 4096];
                let mut req = Vec::new();
                loop {
                    match tokio::time::timeout(Duration::from_secs(5), s.read(&mut buf)).await {
                        Ok(Ok(0)) | Err(_) => break,
                        Ok(Ok(n)) => {
                            req.extend_from_slice(&buf[..n]);
                            if req.windows(4).any(|w| w == b"\r\n\r\n") {
                                break;
                            }
                        }
                        Ok(Err(_)) => break,
                    }
                }
                let _ = s.write_all(resp.as_bytes()).await;
                let _ = s.shutdown().await;
            }
        });
        port
    }

    #[tokio::test]
    async fn fetch_decodes_chunked_body() {
        let port = serve_responses(vec![
            "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\na\r\n<p>chunked\r\n7\r\n-ok</p>\r\n0\r\n\r\n",
        ])
        .await;
        let url = format!("http://127.0.0.1:{port}/chunked");
        let fetched = fetch_text(&url).await.expect("chunked fetch ok");
        assert!(fetched.text.contains("chunked-ok"), "got: {}", fetched.text);
        assert!(!fetched.truncated, "small body is not truncated");
    }

    #[tokio::test]
    async fn fetch_follows_redirect() {
        let port = serve_responses(vec![
            "HTTP/1.1 302 Found\r\nLocation: /final\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
            "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nConnection: close\r\n\r\n<p>REDIRECT_TARGET_OK</p>",
        ])
        .await;
        let url = format!("http://127.0.0.1:{port}/start");
        let fetched = fetch_text(&url).await.expect("redirect fetch ok");
        assert!(
            fetched.text.contains("REDIRECT_TARGET_OK"),
            "got: {}",
            fetched.text
        );
    }

    #[tokio::test]
    async fn http_get_text_reads_status_and_body() {
        let port = serve_responses(vec![
            "HTTP/1.1 200 OK\r\nContent-Length: 5\r\nConnection: close\r\n\r\nhello",
        ])
        .await;
        let url = format!("http://127.0.0.1:{port}/json/version");
        let (status, _reason, text) = http_get_text(&url, Duration::from_secs(5))
            .await
            .expect("get ok");
        assert_eq!(status, 200);
        assert_eq!(text, "hello");
    }

    #[tokio::test]
    async fn live_https_example() {
        if std::env::var("HAND_TEST_LIVE").is_err() {
            return;
        }
        let (status, _reason, text) =
            http_get_text("https://example.com/", Duration::from_secs(15))
                .await
                .expect("live https ok");
        assert_eq!(status, 200);
        assert!(
            text.contains("Example Domain"),
            "got: {}",
            &text[..text.len().min(200)]
        );
    }
}
