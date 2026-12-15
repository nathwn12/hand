//! Representative browser inspect -> act -> verify over the real
//! MCP endpoint, against a local deterministic fixture and the owned pinned
//! `chrome-headless-shell`.
//!
//! This is a live test by design. It proves the hand process launches the
//! engine it reports, not a mock. A missing browser fails the test with the
//! engine's own "provision it" message rather than skipping silently.

mod common;

use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::Duration;

use common::{is_error, navigate_with_retry, structured, text_of, tool, Session};
use serde_json::json;

const INDEX: &str = r#"<!doctype html>
<html><head><meta charset="utf-8"><title>Hand Fixture</title>
<style>body{font:16px system-ui;margin:24px}button,input,div{font:inherit}</style></head>
<body>
  <h1>Hand fixture</h1>
  <button id="go" type="button">Act</button>
  <input id="name" aria-label="Name" type="text">
  <div id="out">idle</div>
  <a id="next" href="/next">next page</a>
  <script>
    document.querySelector('#go').addEventListener('click', function () {
      document.querySelector('#out').textContent = 'clicked';
    });
  </script>
</body></html>"#;

const NEXT: &str = r#"<!doctype html>
<html><head><meta charset="utf-8"><title>Hand Next</title></head>
<body><h1>Second page</h1><button id="other">Other</button></body></html>"#;

const ASYNC: &str = r#"<!doctype html>
<html><head><meta charset="utf-8"><title>Hand Async</title></head>
<body><button id="ago" type="button">Go async</button>
<script>
  document.querySelector('#ago').addEventListener('click', function () {
    setTimeout(function () { location.href = '/next'; }, 60);
  });
</script></body></html>"#;

const MOTION: &str = r#"<!doctype html>
<html><head><meta charset="utf-8"><title>Hand Motion</title>
<style>
@keyframes spin { to { transform: rotate(360deg); } }
#box { width: 40px; height: 40px; background: #c00; animation: spin 2s linear infinite; }
</style></head><body><div id="box"></div></body></html>"#;

const NOISE: &str = r#"<!doctype html>
<html><head><meta charset="utf-8"><title>Hand Noise</title></head><body>
<canvas id="noise" width="320" height="200"></canvas>
<script>
const c = document.getElementById('noise'), x = c.getContext('2d');
const d = x.createImageData(320, 200);
let s = 12345;
for (let i = 0; i < d.data.length; i += 4) {
  s = (s * 1103515245 + 12345) & 0x7fffffff;
  d.data[i] = s & 255; d.data[i+1] = (s >> 8) & 255; d.data[i+2] = (s >> 16) & 255; d.data[i+3] = 255;
}
x.putImageData(d, 0, 0);
</script></body></html>"#;

struct Fixture {
    base: String,
    stop: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
}

impl Fixture {
    fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind fixture");
        listener
            .set_nonblocking(true)
            .expect("nonblocking listener");
        let port = listener.local_addr().expect("addr").port();
        let stop = Arc::new(AtomicBool::new(false));
        let flag = stop.clone();
        let handle = std::thread::spawn(move || {
            while !flag.load(Ordering::SeqCst) {
                match listener.accept() {
                    Ok((stream, _)) => {
                        std::thread::spawn(move || {
                            let _ = serve(stream);
                        });
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(5));
                    }
                    Err(_) => break,
                }
            }
        });
        Fixture {
            base: format!("http://127.0.0.1:{port}"),
            stop,
            handle: Some(handle),
        }
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

fn serve(mut stream: TcpStream) -> std::io::Result<()> {
    // Accepted sockets inherit the listener's nonblocking mode on Windows.
    // Without this, a read before the request arrives returns WouldBlock and
    // drops the stream, which Chrome sees as ERR_CONNECTION_ABORTED.
    stream.set_nonblocking(false)?;
    stream.set_read_timeout(Some(Duration::from_secs(5)))?;
    let mut reader = BufReader::new(stream.try_clone()?);
    let mut request = String::new();
    reader.read_line(&mut request)?;
    let path = request.split_whitespace().nth(1).unwrap_or("/");
    let (status, body, content_type) = match path {
        "/" => ("200 OK", INDEX, "text/html; charset=utf-8"),
        "/next" => ("200 OK", NEXT, "text/html; charset=utf-8"),
        "/async" => ("200 OK", ASYNC, "text/html; charset=utf-8"),
        "/motion" => ("200 OK", MOTION, "text/html; charset=utf-8"),
        "/noise" => ("200 OK", NOISE, "text/html; charset=utf-8"),
        "/missing" => (
            "404 Not Found",
            "<h1>missing</h1>",
            "text/html; charset=utf-8",
        ),
        "/favicon.ico" => ("204 No Content", "", "text/plain"),
        _ => (
            "404 Not Found",
            "<h1>not found</h1>",
            "text/html; charset=utf-8",
        ),
    };
    let response = format!(
        "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\n\
         Cache-Control: no-store\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    stream.write_all(response.as_bytes())?;
    stream.flush()
}

#[test]
fn browser_inspect_act_verify_and_stale_ref_refusal() {
    let chromium = browser_engine::chromium_path()
        .expect("the pinned chrome-headless-shell must be provisioned for this live test");
    assert!(
        chromium.is_file(),
        "chromium path is not a file: {chromium:?}"
    );
    eprintln!("HAND_BROWSER_BIN={}", chromium.display());

    let fixture = Fixture::start();
    let mut s = Session::spawn();

    let nav = navigate_with_retry(&mut s, &format!("{}/", fixture.base));
    assert!(!is_error(&nav), "navigate failed: {}", text_of(&nav));
    let nav_sc = structured(&nav);
    assert_eq!(
        nav_sc["url"].as_str(),
        Some(format!("{}/", fixture.base).as_str())
    );
    assert_eq!(nav_sc["title"].as_str(), Some("Hand Fixture"));
    // K09/C03: the launch default derives from the measured host
    // work-area/DPI (never a fixed 1440x900 literal); what this test
    // pins on any host is stored == live readback, everywhere.
    let vp_w = nav_sc["viewport"]["width"]
        .as_i64()
        .expect("viewport width");
    let vp_h = nav_sc["viewport"]["height"]
        .as_i64()
        .expect("viewport height");
    assert!(
        vp_w > 0 && vp_h > 0,
        "an owned launch defaults to the derived host viewport: {nav_sc}"
    );
    let dims = s.call(
        "browser_evaluate",
        json!({"expression": "[innerWidth, innerHeight]"}),
    );
    assert_eq!(
        structured(&dims)["value"],
        json!([vp_w, vp_h]),
        "the live page must report the stored default viewport: {dims}"
    );

    let snap = s.call("browser_snapshot", json!({}));
    assert!(!is_error(&snap), "snapshot failed: {}", text_of(&snap));
    let snap_sc = structured(&snap);
    assert_eq!(snap_sc["title"].as_str(), Some("Hand Fixture"));
    assert_eq!(
        snap_sc["viewport"],
        json!({"width": vp_w, "height": vp_h}),
        "snapshot echoes the live viewport: {snap_sc}"
    );
    let nodes = snap_sc["nodes"].as_array().expect("snapshot nodes");
    let button = nodes
        .iter()
        .find(|n| n["role"].as_str() == Some("button") && n["name"].as_str() == Some("Act"))
        .unwrap_or_else(|| panic!("the Act button must be in the AX snapshot: {snap_sc}"));
    let button_ref = button["ref"].as_str().expect("button ref").to_string();
    assert!(
        button_ref.starts_with('e') && button_ref[1..].chars().all(|c| c.is_ascii_digit()),
        "snapshot ref ids are eN (the action tools take @eN): {button_ref}"
    );
    let button_at = format!("@{button_ref}");

    let click = s.call("browser_click", json!({"element": button_at}));
    assert!(!is_error(&click), "click failed: {}", text_of(&click));
    assert_eq!(structured(&click)["ok"].as_bool(), Some(true));

    let out = s.call(
        "browser_evaluate",
        json!({"expression": "document.querySelector('#out').textContent"}),
    );
    assert!(!is_error(&out), "evaluate failed: {}", text_of(&out));
    assert_eq!(
        structured(&out)["value"].as_str(),
        Some("clicked"),
        "the delivered click must have produced the DOM effect"
    );

    // `selector` aliases `element`; both together are refused, never guessed.
    let by_selector = s.call("browser_click", json!({"selector": "#go"}));
    assert!(
        !is_error(&by_selector),
        "click by selector failed: {}",
        text_of(&by_selector)
    );
    assert_eq!(structured(&by_selector)["ok"].as_bool(), Some(true));
    let both = s.call(
        "browser_click",
        json!({"selector": "#go", "element": "#go"}),
    );
    assert!(is_error(&both), "both target keys must be refused: {both}");
    let both_sc = structured(&both);
    assert_eq!(both_sc["code"].as_str(), Some("invalid_args"), "{both_sc}");
    assert_eq!(
        both_sc["reason"].as_str(),
        Some("ambiguous_target"),
        "{both_sc}"
    );

    let typed = s.call(
        "browser_type",
        json!({"element": "#name", "text": "hello hand"}),
    );
    assert!(!is_error(&typed), "type failed: {}", text_of(&typed));
    let value = s.call(
        "browser_evaluate",
        json!({"expression": "document.querySelector('#name').value"}),
    );
    assert_eq!(structured(&value)["value"].as_str(), Some("hello hand"));

    let plain_shot = s.call("browser_screenshot", json!({}));
    assert!(
        !is_error(&plain_shot),
        "plain screenshot failed: {}",
        text_of(&plain_shot)
    );
    assert_eq!(
        structured(&plain_shot)["viewport"],
        json!({"width": vp_w, "height": vp_h}),
        "a plain capture echoes the live viewport: {plain_shot}"
    );

    let shot = s.call("browser_screenshot", json!({"deterministic": true}));
    assert!(!is_error(&shot), "screenshot failed: {}", text_of(&shot));
    let shot_sc = structured(&shot);
    assert_eq!(shot_sc["mimeType"].as_str(), Some("image/png"));
    assert!(
        shot_sc["bytes"].as_u64().unwrap_or(0) > 1000,
        "a PNG of the fixture is not empty: {shot_sc}"
    );
    assert!(
        shot_sc["checksum"].as_str().unwrap_or("").len() >= 8,
        "deterministic capture reports a checksum: {shot_sc}"
    );

    let next = navigate_with_retry(&mut s, &format!("{}/next", fixture.base));
    assert!(
        !is_error(&next),
        "second navigate failed: {}",
        text_of(&next)
    );
    assert_eq!(structured(&next)["title"].as_str(), Some("Hand Next"));

    let stale = s.call("browser_click", json!({"element": button_at}));
    assert!(
        is_error(&stale),
        "a ref from before navigation must not act on the replacement page: {stale}"
    );
    let stale_sc = structured(&stale);
    let code = stale_sc["code"].as_str().unwrap_or("");
    assert!(
        matches!(code, "stale_ref" | "invalid_target" | "target_changed"),
        "stale ref must be a documented typed failure, got code {code:?}: {stale}"
    );
    assert!(
        text_of(&stale).contains("stale"),
        "prose names staleness: {}",
        text_of(&stale)
    );

    let alive = s.call("browser_evaluate", json!({"expression": "document.title"}));
    assert_eq!(structured(&alive)["value"].as_str(), Some("Hand Next"));

    // An undefined result is a void success; an explicit null is not void.
    let void = s.call("browser_evaluate", json!({"expression": "void 0"}));
    assert!(!is_error(&void), "void 0 must be ok: {}", text_of(&void));
    let void_sc = structured(&void);
    assert_eq!(void_sc["value"], json!(null), "{void_sc}");
    assert_eq!(void_sc["void"], json!(true), "{void_sc}");

    let nul = s.call("browser_evaluate", json!({"expression": "null"}));
    assert!(!is_error(&nul), "null must be ok: {}", text_of(&nul));
    let nul_sc = structured(&nul);
    assert_eq!(nul_sc["value"], json!(null), "{nul_sc}");
    assert!(
        nul_sc.get("void").is_none(),
        "explicit null must not set void: {nul_sc}"
    );

    let moving = navigate_with_retry(&mut s, &format!("{}/motion", fixture.base));
    assert!(
        !is_error(&moving),
        "motion fixture failed: {}",
        text_of(&moving)
    );

    let plain = s.call("browser_screenshot", json!({}));
    assert!(
        !is_error(&plain),
        "plain capture failed: {}",
        text_of(&plain)
    );
    let motion = structured(&plain)["motion"]
        .as_array()
        .expect("motion sources on a plain capture")
        .iter()
        .filter_map(|v| v.as_str())
        .any(|m| m.contains("spin"));
    assert!(motion, "a running CSS animation must be named: {plain}");

    let frozen = s.call("browser_screenshot", json!({"freeze": true}));
    assert!(
        !is_error(&frozen),
        "frozen capture failed: {}",
        text_of(&frozen)
    );
    let frozen_sc = structured(&frozen);
    assert_eq!(frozen_sc["motion"], json!([]), "{frozen_sc}");
    let paused_named = frozen_sc["paused"]
        .as_array()
        .expect("paused sources")
        .iter()
        .filter_map(|v| v.as_str())
        .any(|p| p.contains("spin"));
    assert!(
        paused_named,
        "freeze must name the animation it paused: {frozen_sc}"
    );
    assert_eq!(
        frozen_sc["stability"]["verdict"],
        json!("frozen"),
        "{frozen_sc}"
    );

    let unstable = s.call("browser_screenshot", json!({"waitForStable": 200}));
    assert!(
        is_error(&unstable),
        "an unfrozen page must not pass waitForStable: {unstable}"
    );
    assert_eq!(
        structured(&unstable)["reason"],
        json!("unsettled"),
        "{unstable}"
    );

    let forced = s.call(
        "browser_screenshot",
        json!({"waitForStable": 200, "force": true}),
    );
    assert!(
        !is_error(&forced),
        "force accepts the last frame: {}",
        text_of(&forced)
    );
    assert_eq!(
        structured(&forced)["stability"]["verdict"],
        json!("unfrozen")
    );

    let noisy = navigate_with_retry(&mut s, &format!("{}/noise", fixture.base));
    assert!(
        !is_error(&noisy),
        "noise fixture failed: {}",
        text_of(&noisy)
    );
    let png = s.call("browser_screenshot", json!({"element": "#noise"}));
    assert!(!is_error(&png), "png capture failed: {}", text_of(&png));
    let png_sc = structured(&png);
    assert_eq!(
        png_sc["size"],
        json!({"width": 320, "height": 200}),
        "{png_sc}"
    );

    let jpeg = s.call(
        "browser_screenshot",
        json!({
            "element": "#noise", "format": "jpeg", "quality": 80
        }),
    );
    assert!(!is_error(&jpeg), "jpeg capture failed: {}", text_of(&jpeg));
    let jpeg_sc = structured(&jpeg);
    assert_eq!(
        jpeg_sc["size"],
        json!({"width": 320, "height": 200}),
        "{jpeg_sc}"
    );
    let png_bytes = png_sc["bytes"].as_u64().unwrap_or(0);
    let jpeg_bytes = jpeg_sc["bytes"].as_u64().unwrap_or(0);
    assert!(
        jpeg_bytes > 0 && jpeg_bytes < png_bytes,
        "jpeg q80 must beat png on noise: jpeg={jpeg_bytes} png={png_bytes}"
    );
    eprintln!("HAND_JPEG_BYTES={jpeg_bytes} HAND_PNG_BYTES={png_bytes}");

    let scaled = s.call(
        "browser_screenshot",
        json!({
            "element": "#noise", "scale": 0.5
        }),
    );
    assert!(
        !is_error(&scaled),
        "scaled capture failed: {}",
        text_of(&scaled)
    );
    assert_eq!(
        structured(&scaled)["size"],
        json!({"width": 160, "height": 100}),
        "scale 0.5 halves the captured box: {scaled}"
    );

    let batch = s.call(
        "browser_run",
        json!({"steps": [
            {"tool": "navigate", "args": {"url": format!("{}/", fixture.base)}},
            {"tool": "screenshot"},
            {"tool": "evaluate", "args": {"expression": "document.title"}}
        ]}),
    );
    assert!(!is_error(&batch), "batch failed: {}", text_of(&batch));
    let batch_sc = structured(&batch);
    assert_eq!(batch_sc["ok"], json!(true), "{batch_sc}");
    assert_eq!(batch_sc["failed"], json!(0), "{batch_sc}");
    let verdicts = batch_sc["steps"].as_array().expect("batch verdicts");
    assert_eq!(verdicts.len(), 3, "{batch_sc}");
    assert_eq!(verdicts[0]["tool"].as_str(), Some("navigate"));
    assert_eq!(verdicts[1]["tool"].as_str(), Some("screenshot"));
    assert_eq!(verdicts[2]["tool"].as_str(), Some("evaluate"));
    assert!(
        verdicts.iter().all(|v| v["status"] == json!("ok")),
        "{batch_sc}"
    );

    let failing = |cont: bool| {
        json!({
            "continueOnError": cont,
            "steps": [
                {"tool": "evaluate", "args": {"expression": "throw new Error('batch-stop')"}},
                {"tool": "evaluate", "args": {"expression": "1 + 1"}}
            ]
        })
    };
    let stopped = s.call("browser_run", failing(false));
    assert!(
        !is_error(&stopped),
        "batch envelope failed: {}",
        text_of(&stopped)
    );
    let stopped_sc = structured(&stopped);
    assert_eq!(stopped_sc["ok"], json!(false), "{stopped_sc}");
    assert_eq!(stopped_sc["failed"], json!(1), "{stopped_sc}");
    assert_eq!(
        stopped_sc["steps"].as_array().map(Vec::len),
        Some(1),
        "{stopped_sc}"
    );
    assert_eq!(
        stopped_sc["steps"][0]["status"],
        json!("error"),
        "{stopped_sc}"
    );

    let continued = s.call("browser_run", failing(true));
    assert!(
        !is_error(&continued),
        "batch envelope failed: {}",
        text_of(&continued)
    );
    let continued_sc = structured(&continued);
    assert_eq!(continued_sc["failed"], json!(1), "{continued_sc}");
    assert_eq!(
        continued_sc["steps"].as_array().map(Vec::len),
        Some(2),
        "{continued_sc}"
    );
    assert_eq!(
        continued_sc["steps"][1]["status"],
        json!("ok"),
        "{continued_sc}"
    );
}

/// A freeze applied before element resolution must be undone on the error
/// path. A missing target returns typed before capture; the page must be left
/// with no freeze style, no restore registry and a running animation.
#[test]
fn freeze_with_missing_element_restores_motion() {
    let mut s = Session::spawn();
    let fixture = Fixture::start();
    let moved = navigate_with_retry(&mut s, &format!("{}/motion", fixture.base));
    assert!(
        !is_error(&moved),
        "motion fixture failed: {}",
        text_of(&moved)
    );

    let bad = s.call(
        "browser_screenshot",
        json!({"freeze": true, "element": "#does-not-exist"}),
    );
    assert!(
        is_error(&bad),
        "missing element must be a typed error: {}",
        text_of(&bad)
    );
    let sc = structured(&bad);
    assert_eq!(sc["code"], json!("invalid_target"), "{sc}");
    assert_eq!(sc["reason"], json!("not_found"), "{sc}");

    let probe = s.call(
        "browser_evaluate",
        json!({"expression": r#"({
          style: !!document.getElementById('__hand_shot_freeze'),
          registry: (window.__handShotFreeze === null || window.__handShotFreeze === undefined),
          running: (document.getAnimations ? document.getAnimations() : []).filter(a => a.playState === 'running').length
        })"#}),
    );
    assert!(!is_error(&probe), "state probe failed: {}", text_of(&probe));
    let v = structured(&probe)["value"].clone();
    assert_eq!(v["style"], json!(false), "freeze style must be gone: {v}");
    assert_eq!(
        v["registry"],
        json!(true),
        "freeze registry must be cleared: {v}"
    );
    assert!(
        v["running"].as_u64().unwrap_or(0) >= 1,
        "the animation must still be running: {v}"
    );
}

/// A per-step timeout drops the future mid-freeze, so a batch cannot restore.
/// Refuse the combination with a typed error instead of leaking a frozen page.
#[test]
fn run_refuses_a_freezing_screenshot_step() {
    let mut s = Session::spawn();
    let out = s.call(
        "browser_run",
        json!({"steps": [{"tool": "screenshot", "args": {"freeze": true}}]}),
    );
    assert!(
        is_error(&out),
        "freeze in run must be refused: {}",
        text_of(&out)
    );
    let sc = structured(&out);
    assert_eq!(sc["code"], json!("invalid_args"), "{sc}");
    assert_eq!(sc["arg"], json!("freeze"), "{sc}");
}

/// `selector` is a published alias: a client that prunes undeclared keys must
/// see it in the schema. `element` stays canonical and both are named in anyOf.
#[test]
fn element_tools_publish_selector_alias_in_their_schema() {
    let mut s = Session::spawn();
    let tools = s.list_tools();
    let name = "browser_act";
    {
        let schema = &tool(&tools, name)["inputSchema"];
        assert!(
            schema["properties"]["selector"].is_object(),
            "{name} must publish selector: {schema}"
        );
        assert!(
            schema["properties"]["element"].is_object(),
            "{name} must keep element canonical: {schema}"
        );
        let required = schema["required"]
            .as_array()
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        assert!(
            !required.iter().any(|k| k == "element"),
            "{name} must not require element (anyAnd with anyOf would reject selector-only): {schema}"
        );
        assert!(
            schema.get("anyOf").is_none(),
            "{name} must not publish a root combinator: {schema}"
        );
    }
    // Screenshot's element target was always optional; it keeps both property
    // names but has no anyOf and no required target.
    let shot = &tool(&tools, "browser_shot")["inputSchema"];
    assert!(
        shot["properties"]["selector"].is_object(),
        "screenshot selector"
    );
    assert!(
        shot["properties"]["element"].is_object(),
        "screenshot element"
    );
    assert!(
        shot.get("anyOf").is_none(),
        "screenshot has no anyOf: {shot}"
    );
    assert!(
        shot.get("required").is_none(),
        "screenshot has no required target: {shot}"
    );
}

#[test]
fn unknown_arg_reports_the_bogus_key_and_sorted_received_keys() {
    let mut s = Session::spawn();
    let resp = s.call(
        "browser_click",
        json!({"element": "#a", "bogus": 1, "aaa": 2}),
    );
    assert_eq!(resp["result"]["isError"], json!(true));
    let sc = &resp["result"]["structuredContent"];
    assert_eq!(sc["code"].as_str(), Some("invalid_args"));
    assert_eq!(sc["reason"].as_str(), Some("unknown_arg"));
    let received: Vec<&str> = sc["received"]
        .as_array()
        .expect("received keys on invalid_args")
        .iter()
        .filter_map(|v| v.as_str())
        .collect();
    assert_eq!(received, vec!["aaa", "bogus", "element"], "sorted keys");
    assert!(
        text_of(&resp).contains("bogus"),
        "prose names the bogus key"
    );
}

#[test]
fn missing_arg_reports_sorted_received_keys() {
    let mut s = Session::spawn();
    let resp = s.call("browser_click", json!({"frame": "x"}));
    assert_eq!(resp["result"]["isError"], json!(true));
    let sc = &resp["result"]["structuredContent"];
    assert_eq!(sc["reason"].as_str(), Some("missing_arg"));
    let received: Vec<&str> = sc["received"]
        .as_array()
        .expect("received keys on missing_arg")
        .iter()
        .filter_map(|v| v.as_str())
        .collect();
    assert_eq!(received, vec!["frame"]);
}

#[test]
fn click_settles_async_handler_navigation() {
    let fixture = Fixture::start();
    let mut s = Session::spawn();
    let nav = navigate_with_retry(&mut s, &format!("{}/async", fixture.base));
    assert!(!is_error(&nav), "navigate failed: {}", text_of(&nav));
    assert_eq!(structured(&nav)["title"].as_str(), Some("Hand Async"));
    let snap = s.call("browser_snapshot", json!({}));
    assert!(!is_error(&snap), "snapshot failed: {}", text_of(&snap));
    let snap_sc = structured(&snap);
    let nodes = snap_sc["nodes"].as_array().expect("snapshot nodes");
    let button = nodes
        .iter()
        .find(|n| n["role"].as_str() == Some("button") && n["name"].as_str() == Some("Go async"))
        .unwrap_or_else(|| panic!("the async button must be in the AX snapshot: {snap_sc}"));
    let button_at = format!("@{}", button["ref"].as_str().expect("button ref"));
    let click = s.call("browser_click", json!({"element": button_at}));
    assert!(!is_error(&click), "click failed: {}", text_of(&click));
    assert_eq!(structured(&click)["ok"].as_bool(), Some(true));
    let dest = s.call(
        "browser_evaluate",
        json!({"expression": "[location.pathname, document.title]"}),
    );
    assert!(!is_error(&dest), "evaluate failed: {}", text_of(&dest));
    assert_eq!(
        structured(&dest)["value"],
        json!(["/next", "Hand Next"]),
        "a click whose handler navigates async must settle on the new page before returning: {dest}"
    );
}
