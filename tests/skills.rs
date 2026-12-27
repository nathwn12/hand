mod common;

use common::Session;
use serde_json::json;
use sha2::{Digest, Sha256};
use std::fs;

#[test]
fn skills_extension_advertised() {
    let mut s = Session::spawn();
    // initialize response already received in Session::spawn; re-issue to inspect caps
    let resp = s.request(
        "initialize",
        json!({"protocolVersion": "2025-11-25", "capabilities": {}, "clientInfo": {"name": "t", "version": "0"}}),
    );
    let caps = resp["result"]["capabilities"].clone();
    assert!(
        caps.get("resources").is_some(),
        "resources capability missing: {resp}"
    );
    assert!(
        caps.get("extensions")
            .and_then(|e| e.get("io.modelcontextprotocol/skills"))
            .is_some(),
        "skills extension missing: {resp}"
    );
}

#[test]
fn prompts_capability_advertised() {
    let mut s = Session::spawn();
    let resp = s.request(
        "initialize",
        json!({"protocolVersion": "2025-11-25", "capabilities": {}, "clientInfo": {"name": "t", "version": "0"}}),
    );
    assert_eq!(
        resp["result"]["capabilities"]["prompts"]["listChanged"],
        json!(false),
        "prompts must be advertised as a static capability: {resp}"
    );
}

#[test]
fn prompts_list_and_get_expose_the_skill_markdown() {
    let mut s = Session::spawn();
    let list = s.request("prompts/list", json!({}));
    assert!(
        list.get("error").is_none(),
        "prompts/list must be implemented: {list}"
    );
    let listed = &list["result"];
    assert_eq!(listed["resultType"], "complete");
    assert_eq!(listed["ttlMs"], 3600000);
    assert_eq!(listed["cacheScope"], "private");
    let prompts = listed["prompts"].as_array().expect("prompts array");
    let prompt = prompts
        .iter()
        .find(|p| p["name"] == "routing")
        .expect("routing prompt");
    assert!(
        prompt["description"]
            .as_str()
            .is_some_and(|d| !d.is_empty()),
        "a prompt needs a description: {prompt}"
    );

    let got = s.request("prompts/get", json!({"name": "routing"}));
    assert!(
        got.get("error").is_none(),
        "prompts/get must answer a listed prompt: {got}"
    );
    let result = &got["result"];
    assert_eq!(result["resultType"], "complete");
    assert_eq!(result["ttlMs"], 0);
    assert_eq!(result["cacheScope"], "private");
    assert_eq!(
        result["description"], prompt["description"],
        "the prompt description matches the list entry"
    );
    let messages = result["messages"].as_array().expect("messages array");
    assert_eq!(messages.len(), 1, "one user message: {result}");
    assert_eq!(messages[0]["role"], json!("user"));
    assert_eq!(messages[0]["content"]["type"], json!("text"));
    let manifest = env!("CARGO_MANIFEST_DIR");
    let bytes = fs::read(format!("{manifest}/skills/routing/SKILL.md")).expect("read skill");
    let raw = std::str::from_utf8(&bytes).expect("utf8 SKILL.md");
    let close = raw
        .find("\n---\n")
        .map(|at| at + "\n---\n".len())
        .expect("routing SKILL.md closes its frontmatter");
    let body = raw[close..].trim_start_matches(['\r', '\n']);
    let text = messages[0]["content"]["text"].as_str().unwrap();
    assert!(
        !text.starts_with("---"),
        "prompt text drops the opening frontmatter fence: {text:?}"
    );
    assert!(
        !text.starts_with('\n') && !text.starts_with("\r\n"),
        "prompt text has no leading blank lines: {text:?}"
    );
    assert!(
        text.starts_with("# "),
        "prompt text starts at the first Markdown heading: {text:?}"
    );
    assert_eq!(
        text.as_bytes(),
        body.as_bytes(),
        "the message text is the embedded SKILL.md body without frontmatter, byte-exact"
    );
}

#[test]
fn prompts_get_unknown_name_returns_a_protocol_error() {
    let mut s = Session::spawn();
    let bad = s.request("prompts/get", json!({"name": "does-not-exist"}));
    assert_eq!(bad["error"]["code"], -32602, "frame: {bad}");
    let empty = s.request("prompts/get", json!({}));
    assert_eq!(empty["error"]["code"], -32602, "frame: {empty}");
}

#[test]
fn skills_list_and_read() {
    let mut s = Session::spawn();
    let resp = s.request("skills/list", json!({}));
    let result = resp.get("result").expect("result");
    assert_eq!(result["resultType"], "complete");
    assert_eq!(result["ttlMs"], 0);
    assert_eq!(result["cacheScope"], "private");
    let skills = result["skills"].as_array().expect("skills array");
    assert_eq!(skills.len(), 2, "routing + hand-driving: {skills:?}");
    assert!(
        skills
            .iter()
            .any(|s| s["frontmatter"]["name"] == "hand-driving"),
        "hand-driving skill listed: {skills:?}"
    );
    let skill = skills
        .iter()
        .find(|s| s["frontmatter"]["name"] == "routing")
        .expect("routing skill");
    assert_eq!(skill["uri"], "skill://routing/SKILL.md");
    assert_eq!(skill["frontmatter"]["name"], "routing");
    let desc = skill["frontmatter"]["description"].as_str().unwrap();
    assert!(!desc.is_empty() && desc.len() <= 1024);

    // digest/size check against on-disk bytes
    let manifest = env!("CARGO_MANIFEST_DIR");
    let bytes = fs::read(format!("{}/skills/routing/SKILL.md", manifest)).expect("read skill");
    let mut h = Sha256::new();
    h.update(&bytes);
    let hash = h.finalize();
    let mut hex = String::with_capacity(64);
    for b in hash.iter() {
        hex.push_str(&format!("{:02x}", b));
    }
    let digest = format!("sha256:{}", hex);

    let resources = skill["resources"].as_array().expect("resources");
    // sorted by uri
    let uris: Vec<&str> = resources.iter().filter_map(|r| r["uri"].as_str()).collect();
    let mut sorted = uris.clone();
    sorted.sort();
    assert_eq!(uris, sorted, "resources not sorted");
    // includes SKILL.md
    let skill_md_res = resources
        .iter()
        .find(|r| r["uri"] == "skill://routing/SKILL.md")
        .expect("SKILL.md resource");
    assert_eq!(skill_md_res["digest"], digest);
    assert_eq!(skill_md_res["size"], bytes.len() as u64);

    // resources/read returns same bytes
    let read_resp = s.request("resources/read", json!({"uri": "skill://routing/SKILL.md"}));
    assert_eq!(read_resp["result"]["resultType"], "complete");
    assert_eq!(read_resp["result"]["ttlMs"], 3600000);
    assert_eq!(read_resp["result"]["cacheScope"], "private");
    let contents = read_resp["result"]["contents"]
        .as_array()
        .expect("contents");
    assert_eq!(contents.len(), 1);
    assert_eq!(contents[0]["uri"], "skill://routing/SKILL.md");
    assert_eq!(contents[0]["mimeType"], "text/markdown");
    assert_eq!(
        contents[0]["text"].as_str().unwrap().as_bytes(),
        bytes.as_slice()
    );
    // The raw scalar is what a strict YAML consumer parses. An unquoted
    // colon-space is the known hazard; a quoted value may carry it legally.
    let raw = contents[0]["text"].as_str().unwrap();
    let value = raw
        .lines()
        .find_map(|line| line.strip_prefix("description:"))
        .expect("raw description line")
        .trim();
    let quoted = (value.starts_with('"') && value.ends_with('"'))
        || (value.starts_with('\'') && value.ends_with('\''));
    assert!(
        quoted || !value.contains(": "),
        "unquoted description carries a colon-space: {value}"
    );

    // skills/get
    let get_resp = s.request("skills/get", json!({"uri": "skill://routing/SKILL.md"}));
    assert_eq!(
        get_resp["result"]["skill"]["uri"],
        "skill://routing/SKILL.md"
    );
    assert_eq!(get_resp["result"]["resultType"], "complete");
    assert_eq!(get_resp["result"]["ttlMs"], 0);
    assert_eq!(get_resp["result"]["cacheScope"], "private");

    // unknown skill uri -> -32602
    let bad = s.request("skills/get", json!({"uri": "skill://nope/SKILL.md"}));
    assert_eq!(bad["error"]["code"], -32602);
}

#[test]
fn skills_get_unknown_returns_error() {
    let mut s = Session::spawn();
    let bad = s.request(
        "skills/get",
        json!({"uri": "skill://does-not-exist/SKILL.md"}),
    );
    assert_eq!(bad["error"]["code"], -32602);
}

/// The provider rejects a function whose *root* parameters schema is not a
/// plain object. Enumerate the live catalog rather than a hard-coded list so a
/// new tool cannot reintroduce the defect.
#[test]
fn every_advertised_tool_schema_has_a_valid_root() {
    let mut s = Session::spawn();
    let tools = s.list_tools();
    assert_eq!(
        tools.len(),
        9,
        "expected the published 9-tool catalog, got {} tools",
        tools.len()
    );
    let forbidden = ["oneOf", "anyOf", "allOf", "enum", "const", "not"];
    for tool in &tools {
        let name = tool["name"].as_str().unwrap_or("<unnamed>");
        let schema = &tool["inputSchema"];
        assert_eq!(
            schema["type"].as_str(),
            Some("object"),
            "{name}: the root inputSchema must be an object"
        );
        for key in forbidden {
            assert!(
                schema.get(key).is_none(),
                "{name}: top-level {key} invalidates every tool schema: {schema}"
            );
        }
    }
}

#[test]
fn resources_list_answers_with_embedded_skill_resources() {
    let mut s = Session::spawn();
    let resp = s.request("resources/list", json!({}));
    assert!(
        resp.get("error").is_none(),
        "resources/list is advertised and must be implemented: {resp}"
    );
    let result = &resp["result"];
    assert_eq!(result["resultType"], "complete");
    assert_eq!(result["ttlMs"], 3600000);
    assert_eq!(result["cacheScope"], "private");
    let resources = result["resources"].as_array().expect("resources array");
    assert!(!resources.is_empty(), "embedded skills must be listed");
    for resource in resources {
        for key in ["uri", "name", "mimeType"] {
            assert!(
                resource[key].as_str().is_some_and(|v| !v.is_empty()),
                "{key} is required on every listed resource: {resource}"
            );
        }
    }
    let manifest = env!("CARGO_MANIFEST_DIR");
    let skill_md = resources
        .iter()
        .find(|r| r["uri"] == "skill://routing/SKILL.md")
        .expect("SKILL.md resource");
    assert_eq!(skill_md["name"], "routing");
    assert_eq!(skill_md["mimeType"], "text/markdown");
    let routing_raw =
        fs::read_to_string(format!("{manifest}/skills/routing/SKILL.md")).expect("read skill");
    let routing_fields =
        validate_frontmatter(&routing_raw).expect("routing frontmatter is strict YAML");
    let routing_description = routing_fields
        .iter()
        .find(|(k, _)| k == "description")
        .map(|(_, v)| v.clone())
        .expect("routing description");
    assert_eq!(skill_md["description"], routing_description.as_str());

    let hand_driving = resources
        .iter()
        .find(|r| r["uri"] == "skill://hand-driving/SKILL.md")
        .expect("hand-driving SKILL.md resource");
    assert_eq!(hand_driving["name"], "hand-driving");
    assert_eq!(hand_driving["mimeType"], "text/markdown");
    let hd_raw =
        fs::read_to_string(format!("{manifest}/skills/hand-driving/SKILL.md")).expect("read skill");
    let hd_fields = validate_frontmatter(&hd_raw).expect("hand-driving frontmatter is strict YAML");
    let hd_description = hd_fields
        .iter()
        .find(|(k, _)| k == "description")
        .map(|(_, v)| v.clone())
        .expect("hand-driving description");
    assert_eq!(hand_driving["description"], hd_description.as_str());

    let unknown = s.request(
        "resources/list",
        json!({"uri": "skill://does-not-exist/SKILL.md"}),
    );
    assert!(
        unknown["result"]["resources"]
            .as_array()
            .is_some_and(Vec::is_empty),
        "an unknown filter returns an empty array, never a protocol error: {unknown}"
    );
}

/// `initialize` negotiates the peer's supported version. A 2026-07-28 peer
/// stays modern for the rest of the connection even without a per-request
/// `_meta` marker; a legacy peer keeps the older, marker-free result shape.
#[test]
fn negotiated_modern_revision_marks_every_result() {
    let mut s = Session::spawn();
    assert_eq!(
        s.request("ping", json!({}))["result"],
        json!({}),
        "legacy ping answers the empty 2025 PingResult"
    );
    assert!(
        s.request("tools/list", json!({}))["result"]
            .get("resultType")
            .is_none(),
        "a legacy peer must not gain the modern marker"
    );

    let init = s.request(
        "initialize",
        json!({"protocolVersion": "2026-07-28", "capabilities": {},
               "clientInfo": {"name": "t", "version": "0"}}),
    );
    assert_eq!(init["result"]["protocolVersion"], "2026-07-28");
    assert_eq!(init["result"]["resultType"], "complete");

    let ping = s.request("ping", json!({}));
    assert_eq!(
        ping["error"]["code"],
        json!(-32601),
        "2026-07-28 removed ping; a modern peer gets Method not found: {ping}"
    );
    for method in [
        "tools/list",
        "server/discover",
        "skills/list",
        "resources/list",
        "prompts/list",
    ] {
        let resp = s.request(method, json!({}));
        assert!(
            resp.get("error").is_none(),
            "{method} failed for a modern peer: {resp}"
        );
        assert_eq!(
            resp["result"]["resultType"], "complete",
            "{method} must carry resultType for a 2026-07-28 peer: {resp}"
        );
    }
    let read = s.request("resources/read", json!({"uri": "skill://routing/SKILL.md"}));
    assert_eq!(read["result"]["resultType"], "complete");
}

/// The deleted root `anyOf` never rejected anything: the provider refused the
/// whole tool list before validation ran. The handler still rejects a targetless
/// call, which is what actually enforces the rule.
#[test]
fn assert_layout_without_ref_or_selector_is_rejected_by_the_handler() {
    let mut s = Session::spawn();
    let resp = s.call("browser_observe", json!({"checks": {"exists": true}}));
    assert!(
        common::is_error(&resp),
        "a targetless assert_layout must be a typed tool error: {resp}"
    );
    let structured = &resp["result"]["structuredContent"];
    assert_eq!(structured["code"], "invalid_args");
    assert_eq!(structured["reason"], "missing_arg");
}

// --- strict SKILL.md frontmatter validation -------------------------------
//
// No YAML crate is a dependency of this crate, so the regression guard carries
// a small strict validator for the flat mapping frontmatter that skills use.
// It accepts a quoted scalar containing ": ", and rejects the unquoted form
// that strict YAML consumers (opencode) refuse.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

const YAML_INDICATORS: &str = "-?:,[]{}#&*!|>'\"%@`";

/// Validate a flat YAML frontmatter block and return its string fields.
fn validate_frontmatter(text: &str) -> Result<Vec<(String, String)>, String> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let mut lines = text
        .split('\n')
        .map(|line| line.strip_suffix('\r').unwrap_or(line));
    let first = lines.next().ok_or_else(|| "empty file".to_string())?;
    if first != "---" {
        return Err("frontmatter must open with a '---' line".to_string());
    }
    let mut fields: Vec<(String, String)> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    let mut closed = false;
    for (index, line) in lines.enumerate() {
        let lineno = index + 2;
        if line == "---" {
            closed = true;
            break;
        }
        let trimmed = line.trim_start_matches([' ', '\t']);
        let indent_len = line.len() - trimmed.len();
        if line[..indent_len].contains('\t') {
            return Err(format!("line {lineno}: tab in indentation"));
        }
        if line.trim().is_empty() {
            continue;
        }
        if indent_len > 0 {
            return Err(format!(
                "line {lineno}: indented frontmatter is not a flat mapping"
            ));
        }
        let (raw_key, raw_value) = line
            .split_once(':')
            .ok_or_else(|| format!("line {lineno}: expected 'key: value' mapping"))?;
        if raw_value.is_empty() || !(raw_value.starts_with(' ') || raw_value.starts_with('\t')) {
            return Err(format!(
                "line {lineno}: mapping ':' must be followed by a space"
            ));
        }
        let key = raw_key.trim();
        if key.is_empty()
            || key
                .chars()
                .any(|c| c.is_whitespace() || c == ':' || YAML_INDICATORS.contains(c))
        {
            return Err(format!("line {lineno}: invalid mapping key {key:?}"));
        }
        if !seen.insert(key.to_string()) {
            return Err(format!("line {lineno}: duplicate key {key:?}"));
        }
        let value = raw_value.trim();
        if value.is_empty() {
            return Err(format!(
                "line {lineno}: key {key:?} needs a non-empty scalar"
            ));
        }
        let parsed = parse_scalar(value).map_err(|e| format!("line {lineno}: key {key:?}: {e}"))?;
        fields.push((key.to_string(), parsed));
    }
    if !closed {
        return Err("frontmatter must close with a '---' line".to_string());
    }
    if fields.is_empty() {
        return Err("frontmatter has no mapping keys".to_string());
    }
    Ok(fields)
}

fn parse_scalar(value: &str) -> Result<String, String> {
    let first = value
        .chars()
        .next()
        .ok_or_else(|| "empty scalar".to_string())?;
    if first == '"' {
        return parse_double_quoted(value);
    }
    if first == '\'' {
        return parse_single_quoted(value);
    }
    if YAML_INDICATORS.contains(first) {
        return Err(format!(
            "plain scalar starts with YAML indicator {first:?}; quote it"
        ));
    }
    if value.contains(": ") {
        return Err("plain scalar contains ': '; quote it or remove the colon".to_string());
    }
    if value.contains(" #") {
        return Err(
            "plain scalar contains ' #'; quote it or remove the comment hazard".to_string(),
        );
    }
    if value.ends_with(':') {
        return Err("plain scalar ends with ':'; quote it".to_string());
    }
    if value.contains('\t') {
        return Err("plain scalar contains a tab".to_string());
    }
    Ok(value.to_string())
}

fn parse_double_quoted(value: &str) -> Result<String, String> {
    let mut out = String::new();
    let mut it = value[1..].char_indices().peekable();
    let mut closed_at = None;
    while let Some((off, c)) = it.next() {
        let pos = 1 + off;
        if c == '\\' {
            let Some((_, esc)) = it.next() else {
                return Err("double-quoted scalar ends with a dangling backslash".to_string());
            };
            match esc {
                '"' => out.push('"'),
                '\\' => out.push('\\'),
                '/' => out.push('/'),
                '0' => out.push('\0'),
                'a' => out.push('\u{07}'),
                'b' => out.push('\u{08}'),
                't' => out.push('\t'),
                'n' => out.push('\n'),
                'v' => out.push('\u{0b}'),
                'f' => out.push('\u{0c}'),
                'r' => out.push('\r'),
                'e' => out.push('\u{1b}'),
                ' ' => out.push(' '),
                'N' => out.push('\u{85}'),
                '_' => out.push('\u{a0}'),
                'L' => out.push('\u{2028}'),
                'P' => out.push('\u{2029}'),
                'x' | 'u' | 'U' => {
                    let need = match esc {
                        'x' => 2,
                        'u' => 4,
                        _ => 8,
                    };
                    let mut hex = String::new();
                    for _ in 0..need {
                        match it.next() {
                            Some((_, h)) if h.is_ascii_hexdigit() => hex.push(h),
                            _ => {
                                return Err(format!(
                                    "invalid \\{esc} escape in double-quoted scalar"
                                ))
                            }
                        }
                    }
                    let code = u32::from_str_radix(&hex, 16)
                        .map_err(|_| "invalid hex escape".to_string())?;
                    let ch = char::from_u32(code)
                        .ok_or_else(|| "escape is not a Unicode scalar".to_string())?;
                    out.push(ch);
                }
                other => return Err(format!("invalid escape \\{other} in double-quoted scalar")),
            }
            continue;
        }
        if c == '"' {
            closed_at = Some(pos + 1);
            break;
        }
        out.push(c);
    }
    let end = closed_at.ok_or_else(|| "unterminated double-quoted scalar".to_string())?;
    let rest = &value[end..];
    if !rest.trim().is_empty() {
        return Err(format!("trailing content after closing quote: {rest:?}"));
    }
    Ok(out)
}

fn parse_single_quoted(value: &str) -> Result<String, String> {
    let mut out = String::new();
    let mut it = value[1..].char_indices().peekable();
    let mut closed_at = None;
    while let Some((off, c)) = it.next() {
        let pos = 1 + off;
        if c == '\'' {
            if matches!(it.peek(), Some((_, '\''))) {
                it.next();
                out.push('\'');
                continue;
            }
            closed_at = Some(pos + 1);
            break;
        }
        out.push(c);
    }
    let end = closed_at.ok_or_else(|| "unterminated single-quoted scalar".to_string())?;
    let rest = &value[end..];
    if !rest.trim().is_empty() {
        return Err(format!("trailing content after closing quote: {rest:?}"));
    }
    Ok(out)
}

fn skill_dirs_with_skill_md(skills_root: &Path) -> Vec<PathBuf> {
    let mut files: Vec<PathBuf> = fs::read_dir(skills_root)
        .unwrap_or_else(|e| panic!("read skills dir {}: {e}", skills_root.display()))
        .filter_map(|entry| entry.ok())
        .map(|entry| entry.path().join("SKILL.md"))
        .filter(|path| path.is_file())
        .collect();
    files.sort();
    files
}

#[test]
fn every_skill_frontmatter_is_strict_yaml() {
    let manifest = Path::new(env!("CARGO_MANIFEST_DIR"));
    let skills_root = manifest.join("skills");
    let files = skill_dirs_with_skill_md(&skills_root);
    assert!(
        !files.is_empty(),
        "no skills/*/SKILL.md found under {}",
        skills_root.display()
    );
    let mut names: Vec<String> = Vec::new();
    for path in &files {
        let dir_name = path
            .parent()
            .and_then(|p| p.file_name())
            .and_then(|n| n.to_str())
            .expect("skill directory name")
            .to_string();
        let bytes = fs::read(path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()));
        let text = std::str::from_utf8(&bytes)
            .unwrap_or_else(|e| panic!("{} is not UTF-8: {e}", path.display()));
        let fields = validate_frontmatter(text)
            .unwrap_or_else(|e| panic!("{}: invalid frontmatter: {e}", path.display()));
        let name = fields
            .iter()
            .find(|(k, _)| k == "name")
            .map(|(_, v)| v.as_str())
            .unwrap_or_else(|| panic!("{}: frontmatter missing name", path.display()));
        assert_eq!(
            name,
            dir_name,
            "{}: frontmatter name must match its directory",
            path.display()
        );
        let description = fields
            .iter()
            .find(|(k, _)| k == "description")
            .map(|(_, v)| v.as_str())
            .unwrap_or_else(|| panic!("{}: frontmatter missing description", path.display()));
        assert!(
            !description.is_empty() && description.len() <= 1024,
            "{}: description must be 1..=1024 bytes",
            path.display()
        );
        names.push(dir_name);
    }
    assert!(
        names.iter().any(|n| n == "hand-driving"),
        "hand-driving skill missing: {names:?}"
    );
    assert!(
        names.iter().any(|n| n == "routing"),
        "routing skill missing: {names:?}"
    );
    // The npm package ships byte-identical copies of the bundled skills.
    let npm_root = manifest.join("npm").join("skills");
    for path in &files {
        let name = path
            .parent()
            .and_then(|p| p.file_name())
            .and_then(|n| n.to_str())
            .expect("skill directory name");
        let mirror = npm_root.join(name).join("SKILL.md");
        let mirrored =
            fs::read(&mirror).unwrap_or_else(|e| panic!("read {}: {e}", mirror.display()));
        let original = fs::read(path).expect("read original skill");
        assert_eq!(
            mirrored,
            original,
            "{} must mirror {} byte for byte",
            mirror.display(),
            path.display()
        );
    }
    for path in &files {
        let text = fs::read_to_string(path).expect("read skill");
        assert!(
            !text.contains("browser_wait{") && !text.contains("desktop_wait{"),
            "{} must not teach removed wait tools",
            path.display()
        );
        assert!(
            text.contains("9 tools") || text.contains("9 browser and desktop tools"),
            "{} must state the 9-tool surface",
            path.display()
        );
    }
    let driving = fs::read_to_string(skills_root.join("hand-driving").join("SKILL.md"))
        .expect("read hand-driving");
    for needle in [
        "mode:\"screen\"",
        "action:\"pin\"",
        "action:\"wait\"",
        "wait_for",
        "action:\"watch\"",
        "action:\"unwatch\"",
        "action:\"instructions\"",
        "action:\"clear_overlay\"",
        "interrupt_on",
        "allow_overlay:true",
        "frame_age_ms",
        "HAND_AFK_MS",
        "owner_present",
        "presence:\"afk\"",
    ] {
        assert!(
            driving.contains(needle),
            "hand-driving must document {needle:?}"
        );
    }
    let routing =
        fs::read_to_string(skills_root.join("routing").join("SKILL.md")).expect("read routing");
    for needle in [
        "action:\"watch\"",
        "action:\"unwatch\"",
        "action:\"clear_overlay\"",
        "interrupt_on",
        "allow_overlay:true",
        "privacyMasks",
        "HAND_AFK_MS",
        "owner_present",
    ] {
        assert!(routing.contains(needle), "routing must document {needle:?}");
    }
}

#[test]
fn strict_frontmatter_validator_rejects_the_old_unquoted_colon_description() {
    let old = "---\nname: hand-driving\ndescription: Drive hand desktop and browser tools without guessing grammar: rect conventions, target forms, observe-act-verify loops, launch semantics, and failure recovery.\n---\n";
    let err = validate_frontmatter(old)
        .expect_err("the old unquoted description with ': ' must be rejected");
    assert!(
        err.contains("': '"),
        "error should name the colon-space hazard: {err}"
    );

    let quoted = "---\nname: hand-driving\ndescription: \"Drive hand desktop and browser tools without guessing grammar: rect conventions, target forms, observe-act-verify loops, launch semantics, and failure recovery.\"\n---\n";
    let fields = validate_frontmatter(quoted).expect("quoted description must pass");
    assert_eq!(
        fields
            .iter()
            .find(|(k, _)| k == "description")
            .map(|(_, v)| v.as_str()),
        Some("Drive hand desktop and browser tools without guessing grammar: rect conventions, target forms, observe-act-verify loops, launch semantics, and failure recovery.")
    );
}

#[test]
fn strict_frontmatter_validator_rejects_malformed_shapes() {
    let cases: [(&str, &str); 10] = [
        ("missing opening fence", "name: x\ndescription: y\n---\n"),
        ("missing closing fence", "---\nname: x\ndescription: y\n"),
        ("tab indentation", "---\n\tname: x\ndescription: y\n---\n"),
        (
            "duplicate key",
            "---\nname: x\nname: y\ndescription: z\n---\n",
        ),
        (
            "unterminated double quote",
            "---\nname: x\ndescription: \"open\n---\n",
        ),
        (
            "unterminated single quote",
            "---\nname: x\ndescription: 'open\n---\n",
        ),
        (
            "trailing junk after quote",
            "---\nname: x\ndescription: \"ok\" junk\n---\n",
        ),
        (
            "plain scalar comment hazard",
            "---\nname: x\ndescription: ok #comment\n---\n",
        ),
        (
            "plain scalar indicator start",
            "---\nname: x\ndescription: - item\n---\n",
        ),
        (
            "invalid escape",
            "---\nname: x\ndescription: \"bad \\q\"\n---\n",
        ),
    ];
    for (label, text) in cases {
        let err = validate_frontmatter(text).expect_err(&format!("{label} must be rejected"));
        assert!(!err.is_empty(), "{label}: error must explain itself");
    }
    let ok = validate_frontmatter("---\nname: demo\ndescription: 'It''s quoted: fine'\n---\n")
        .expect("single-quoted scalar with doubled quote and ': ' must pass");
    assert_eq!(
        ok.iter()
            .find(|(k, _)| k == "description")
            .map(|(_, v)| v.as_str()),
        Some("It's quoted: fine")
    );
}
