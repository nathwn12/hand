use std::time::Duration;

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

pub struct FetchedText {
    pub text: String,
    pub truncated: bool,
    pub cap_bytes: usize,
    pub timeout_ms: u64,
}

pub async fn fetch_text(url: &str) -> Result<FetchedText, String> {
    let cap = derive_fetch_cap_bytes();
    let timeout_ms = derive_fetch_timeout_ms(cap);
    let client = reqwest::Client::builder()
        .timeout(Duration::from_millis(timeout_ms))
        .user_agent("gladius/0.1")
        .build()
        .map_err(|e| format!("http client: {e}"))?;
    let mut resp = client
        .get(url)
        .send()
        .await
        .map_err(|e| format!("http get: {e}"))?;
    let status = resp.status();
    if !status.is_success() {
        return Err(format!("http {status}"));
    }
    let hint = resp.content_length().unwrap_or(0).min(cap as u64) as usize;
    let mut buf = Vec::with_capacity(hint.max(1));
    let mut truncated = false;
    while buf.len() < cap {
        match resp.chunk().await.map_err(|e| format!("http body: {e}"))? {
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
    Ok(FetchedText {
        text: html_to_text(&String::from_utf8_lossy(&buf)),
        truncated,
        cap_bytes: cap,
        timeout_ms,
    })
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
}
