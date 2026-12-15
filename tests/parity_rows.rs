//! Playwright-parity rows (docs/PLAYWRIGHT-PARITY.md items 1-8) driven
//! through the public v2 MCP tools: `browser_find` (including repeat
//! finds), wait `textGone`/`time`, click `modifiers`, type `slowly`,
//! `emulate_media`, screenshot `omitBackground`/`fullPage`, console
//! `level=`, network `regex=`/indexes/detail, and dialog hold/resolve.
//!
//! These run on the default test backend (pinned Chromium headless
//! shell); the same sequence on the Obscura backend is proven by the
//! parity probe script (Batch 1: owned Obscura accepts loopback
//! navigation and file upload by default behind its loopback bind).

mod common;

use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::Duration;

use common::{is_error, structured, text_of, Session};
use serde_json::{json, Value};

/// Loopback HTTP fixture for the network row. Batch 1 unlocked
/// loopback navigation on owned Obscura; the row runs on both backends
/// so the detail-headers and service-worker outcomes are proven there,
/// not skipped (see docs/PLAYWRIGHT-PARITY.md network rows).
struct NetFixture {
    base: String,
    stop: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
}

impl NetFixture {
    fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind fixture");
        listener.set_nonblocking(true).expect("nonblocking");
        let port = listener.local_addr().expect("addr").port();
        let stop = Arc::new(AtomicBool::new(false));
        let flag = stop.clone();
        let handle = std::thread::spawn(move || {
            while !flag.load(Ordering::SeqCst) {
                match listener.accept() {
                    Ok((stream, _)) => {
                        std::thread::spawn(move || {
                            let _ = serve_net(stream);
                        });
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(5));
                    }
                    Err(_) => break,
                }
            }
        });
        NetFixture {
            base: format!("http://127.0.0.1:{port}"),
            stop,
            handle: Some(handle),
        }
    }
}

impl Drop for NetFixture {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

fn serve_net(mut stream: TcpStream) -> std::io::Result<()> {
    stream.set_nonblocking(false)?;
    stream.set_read_timeout(Some(Duration::from_secs(5)))?;
    let mut reader = BufReader::new(stream.try_clone()?);
    let mut request = String::new();
    reader.read_line(&mut request)?;
    let path = request.split_whitespace().nth(1).unwrap_or("/").to_string();
    let (status, ctype, body) = match path.as_str() {
        "/" => (
            "200 OK",
            "text/html; charset=utf-8",
            "<title>NetParity</title><p>net</p><script src=\"/app.js\"></script>".to_string(),
        ),
        "/api/data.json" => (
            "200 OK",
            "application/json; charset=utf-8",
            "{\"value\":\"real\"}".to_string(),
        ),
        "/sw.js" => (
            "200 OK",
            "application/javascript; charset=utf-8",
            "self.addEventListener('install',function(e){e.waitUntil(self.skipWaiting());});\
             self.addEventListener('activate',function(e){e.waitUntil(self.clients.claim());});\
             self.addEventListener('message',function(e){\
             console.log('sw-ping');\
             fetch('/sw-fetch.json').then(function(r){return r.text();})\
             .then(function(t){console.log('sw-fetch:'+t);});});"
                .to_string(),
        ),
        _ => ("200 OK", "text/plain", "plain-body".to_string()),
    };
    let response = format!(
        "HTTP/1.1 {status}\r\nContent-Type: {ctype}\r\nX-Parity: yes\r\n\
         Content-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    stream.write_all(response.as_bytes())?;
    stream.flush()
}

fn launch(s: &mut Session) {
    let r = s.call("browser_session", json!({"action": "launch"}));
    assert!(!is_error(&r), "launch failed: {}", text_of(&r));
}

fn goto(s: &mut Session, html: &str) {
    let url = format!("data:text/html,{html}");
    let r = s.call("browser_act", json!({"action": "goto", "url": url}));
    assert!(!is_error(&r), "goto failed: {}", text_of(&r));
}

fn eval(s: &mut Session, expression: &str) -> Value {
    let r = s.call(
        "browser_act",
        json!({"action": "eval", "expression": expression}),
    );
    assert!(!is_error(&r), "eval {expression:?} failed: {}", text_of(&r));
    structured(&r)["value"].clone()
}

#[test]
fn parity_rows_over_the_public_tools() {
    let mut s = Session::spawn();
    launch(&mut s);

    // --- find + modifiers + slowly share one page -------------------------
    goto(
        &mut s,
        "<title>Parity</title>\
         <button id=b>Submit Order</button><button id=c>Cancel</button>\
         <input id=t>\
         <script>window.__n=0;window.__ctrl=null;window.__shift=null;\
         document.getElementById('t').addEventListener('keydown',function(){window.__n++;});\
         document.getElementById('b').addEventListener('click',function(e){window.__ctrl=e.ctrlKey;window.__shift=e.shiftKey;});\
         </script>",
    );

    let found = s.call("browser_observe", json!({"mode": "find", "text": "Submit"}));
    assert!(!is_error(&found), "find failed: {}", text_of(&found));
    let found_text = text_of(&found);
    assert!(
        found_text.contains("Submit Order"),
        "find text:\n{found_text}"
    );
    // The page URL itself contains the word Cancel; the node must not survive.
    assert!(
        !found_text.contains("\"Cancel\""),
        "find must filter:\n{found_text}"
    );
    assert!(found_text.contains("shown=1"), "find header:\n{found_text}");
    let found_nodes = structured(&found)["nodes"]
        .as_array()
        .expect("find structured nodes");
    assert_eq!(found_nodes.len(), 1, "{found_nodes:?}");
    assert_eq!(found_nodes[0]["name"], "Submit Order");

    let found_rx = s.call(
        "browser_observe",
        json!({"mode": "find", "regex": "/SUB.*IT/i"}),
    );
    assert!(
        !is_error(&found_rx),
        "find regex failed: {}",
        text_of(&found_rx)
    );
    assert!(
        text_of(&found_rx).contains("Submit Order"),
        "{}",
        text_of(&found_rx)
    );

    let both = s.call(
        "browser_observe",
        json!({"mode": "find", "text": "Submit", "regex": "/Submit/"}),
    );
    assert!(is_error(&both), "text+regex must refuse: {both}");

    // Repeat finds on the same generation must keep matching (the engine's
    // unchanged shortcut returns empty nodes; find forces a full render).
    for probe in [
        json!({"mode": "find", "text": "Submit"}),
        json!({"mode": "find", "regex": "/SUB.*IT/i"}),
        json!({"mode": "find", "regex": "/Cancel/"}),
    ] {
        let again = s.call("browser_observe", probe.clone());
        assert!(
            !is_error(&again),
            "repeat find {probe} failed: {}",
            text_of(&again)
        );
        assert!(
            text_of(&again).contains("shown=1"),
            "repeat find {probe} must match once:\n{}",
            text_of(&again)
        );
    }

    let click = s.call(
        "browser_act",
        json!({"action": "click", "element": "#b", "modifiers": ["Control", "Shift"]}),
    );
    assert!(
        !is_error(&click),
        "modified click failed: {}",
        text_of(&click)
    );
    assert_eq!(
        eval(&mut s, "window.__ctrl"),
        json!(true),
        "ctrlKey seen by page"
    );
    assert_eq!(
        eval(&mut s, "window.__shift"),
        json!(true),
        "shiftKey seen by page"
    );

    let bad_mod = s.call(
        "browser_act",
        json!({"action": "click", "element": "#b", "modifiers": ["Hyper"]}),
    );
    assert!(
        is_error(&bad_mod),
        "unknown modifier must refuse: {bad_mod}"
    );
    assert_eq!(structured(&bad_mod)["arg"], "modifiers", "{bad_mod}");

    let typed = s.call(
        "browser_act",
        json!({"action": "type", "element": "#t", "text": "abc", "slowly": true}),
    );
    assert!(!is_error(&typed), "slow type failed: {}", text_of(&typed));
    // Obscura returns JS numbers as f64 (3.0), Chromium as i64 (3).
    assert_eq!(
        eval(&mut s, "window.__n").as_f64(),
        Some(3.0),
        "one keydown per char"
    );
    assert_eq!(
        eval(&mut s, "document.getElementById('t').value"),
        json!("abc")
    );

    // --- console level filter ----------------------------------------------
    eval(
        &mut s,
        "(()=>{console.error('parity-err');console.warn('parity-warn');\
         console.info('parity-info');console.log('parity-log');return 1;})()",
    );
    let cons_err = s.call(
        "browser_observe",
        json!({"mode": "console", "level": "error"}),
    );
    assert!(
        !is_error(&cons_err),
        "console level failed: {}",
        text_of(&cons_err)
    );
    let cons_err_text = text_of(&cons_err);
    assert!(
        cons_err_text.contains("parity-err"),
        "error level:\n{cons_err_text}"
    );
    for absent in ["parity-warn", "parity-info", "parity-log"] {
        assert!(
            !cons_err_text.contains(absent),
            "level=error must drop {absent}:\n{cons_err_text}"
        );
    }
    let cons_warn = s.call(
        "browser_observe",
        json!({"mode": "console", "level": "warning"}),
    );
    let cons_warn_text = text_of(&cons_warn);
    assert!(
        cons_warn_text.contains("parity-warn"),
        "warning level:\n{cons_warn_text}"
    );
    assert!(
        cons_warn_text.contains("parity-err"),
        "warning includes error:\n{cons_warn_text}"
    );
    assert!(
        !cons_warn_text.contains("parity-info"),
        "warning drops info:\n{cons_warn_text}"
    );
    let cons_bad = s.call(
        "browser_observe",
        json!({"mode": "console", "level": "banana"}),
    );
    assert!(
        is_error(&cons_bad),
        "bad console level must refuse: {cons_bad}"
    );
    assert_eq!(structured(&cons_bad)["arg"], "level", "{cons_bad}");

    // --- dialog hold/resolve -------------------------------------------------
    // Obscura never delivers Page.javascriptDialogOpening to the reader
    // (observed: dialog record stays null and confirm() reads false under
    // both policies), so hold/resolve is proven on the Chromium backend
    // and skipped when the test backend is Obscura.
    let status_dlg = s.call("hand_status", json!({}));
    if !text_of(&status_dlg).contains("backend=obscura") {
        let pol = s.call(
            "browser_act",
            json!({"action": "dialog", "subAction": "policy", "accept": true, "hold": true}),
        );
        assert!(!is_error(&pol), "dialog policy failed: {}", text_of(&pol));
        assert_eq!(structured(&pol)["policy"]["hold"], json!(true), "{pol}");
        goto(
            &mut s,
            "<title>Dialog</title><button id=d>Ask</button><script>window.__r=null;</script>",
        );
        // Trigger asynchronously: a click whose handler calls confirm() blocks
        // the CDP mouse dispatch itself (the reply waits for the handler), so
        // the held-dialog flow is driven by a scheduled dialog instead.
        eval(
            &mut s,
            "setTimeout(function(){window.__r=confirm('parity?');},10);1",
        );
        let settle = s.call("browser_wait", json!({"ms": 300}));
        assert!(
            !is_error(&settle),
            "dialog settle wait failed: {}",
            text_of(&settle)
        );
        let held = s.call(
            "browser_act",
            json!({"action": "dialog", "subAction": "get"}),
        );
        assert!(!is_error(&held), "dialog get failed: {}", text_of(&held));
        assert_eq!(structured(&held)["held"], json!(true), "{held}");
        assert_eq!(structured(&held)["dialog"]["type"], "confirm", "{held}");
        let resolved = s.call(
            "browser_act",
            json!({"action": "dialog", "subAction": "resolve", "accept": false}),
        );
        assert!(
            !is_error(&resolved),
            "dialog resolve failed: {}",
            text_of(&resolved)
        );
        assert_eq!(
            structured(&resolved)["accepted"],
            json!(false),
            "{resolved}"
        );
        assert_eq!(
            eval(&mut s, "window.__r"),
            json!(false),
            "confirm must read the dismissed answer after resolve"
        );
        let res_none = s.call(
            "browser_act",
            json!({"action": "dialog", "subAction": "resolve", "accept": true}),
        );
        assert!(
            is_error(&res_none),
            "resolve with nothing held must refuse: {res_none}"
        );
        let pol_off = s.call(
            "browser_act",
            json!({"action": "dialog", "subAction": "policy", "accept": true, "hold": false}),
        );
        assert!(
            !is_error(&pol_off),
            "dialog policy restore failed: {}",
            text_of(&pol_off)
        );
    }

    // --- emulate_media -----------------------------------------------------
    let emu = s.call(
        "browser_act",
        json!({"action": "emulate_media", "colorScheme": "dark", "reducedMotion": "reduce"}),
    );
    assert!(!is_error(&emu), "emulate_media failed: {}", text_of(&emu));
    assert_eq!(structured(&emu)["matched"], json!(true), "{emu}");
    assert_eq!(
        eval(&mut s, "matchMedia('(prefers-color-scheme: dark)').matches"),
        json!(true)
    );
    assert_eq!(
        eval(
            &mut s,
            "matchMedia('(prefers-reduced-motion: reduce)').matches"
        ),
        json!(true)
    );

    // Omitted keys keep their emulated value; null clears one key.
    let emu2 = s.call(
        "browser_act",
        json!({"action": "emulate_media", "colorScheme": null}),
    );
    assert!(!is_error(&emu2), "emulate clear failed: {}", text_of(&emu2));
    assert_eq!(structured(&emu2)["matched"], json!(true), "{emu2}");
    assert_eq!(
        eval(&mut s, "matchMedia('(prefers-color-scheme: dark)').matches"),
        json!(false),
        "cleared colorScheme must read back false"
    );
    assert_eq!(
        eval(
            &mut s,
            "matchMedia('(prefers-reduced-motion: reduce)').matches"
        ),
        json!(true),
        "omitted reducedMotion must stay emulated"
    );

    let emu_bad = s.call(
        "browser_act",
        json!({"action": "emulate_media", "colorScheme": "blue"}),
    );
    assert!(is_error(&emu_bad), "bad colorScheme must refuse: {emu_bad}");
    assert_eq!(structured(&emu_bad)["arg"], "colorScheme", "{emu_bad}");

    // --- wait textGone / time ---------------------------------------------
    goto(
        &mut s,
        "<div id=x>Vanish</div>\
         <script>setTimeout(function(){document.getElementById('x').remove();},400);</script>",
    );
    let waited = s.call("browser_wait", json!({"textGone": "Vanish", "ms": 6000}));
    assert!(
        !is_error(&waited),
        "textGone wait failed: {}",
        text_of(&waited)
    );

    let timed = s.call(
        "browser_wait",
        json!({"textGone": "NeverPresent", "time": 1}),
    );
    assert!(
        !is_error(&timed),
        "time-budget wait failed: {}",
        text_of(&timed)
    );

    goto(&mut s, "<div>Still Here</div>");
    let never = s.call("browser_wait", json!({"textGone": "Still Here", "ms": 700}));
    assert!(is_error(&never), "textGone timeout must be typed: {never}");
    assert_eq!(structured(&never)["code"], "timeout", "{never}");

    // --- network regex + indexes + detail (loopback; runs on both
    // backends post-Batch-1 loopback unlock so the Obscura detail-header
    // outcome is proven, not skipped) -------------------------------------
    let on_obscura = text_of(&s.call("hand_status", json!({}))).contains("backend=obscura");
    let fixture = NetFixture::start();
    let nav = s.call(
        "browser_act",
        json!({"action": "goto", "url": format!("{}/", fixture.base)}),
    );
    assert!(
        !is_error(&nav),
        "network fixture goto failed: {}",
        text_of(&nav)
    );
    eval(
        &mut s,
        "fetch('/api/data.json').then(r=>r.text()).then(()=>fetch('/other.txt').then(r=>r.text()))",
    );
    let listed = s.call(
        "browser_observe",
        json!({"mode": "network", "regex": "/api/data\\.json$"}),
    );
    assert!(
        !is_error(&listed),
        "network regex list failed: {}",
        text_of(&listed)
    );
    let entries = structured(&listed)["entries"]
        .as_array()
        .expect("network entries")
        .clone();
    assert!(
        !entries.is_empty(),
        "regex must match the api entry: {listed}"
    );
    for e in &entries {
        let url = e["url"].as_str().unwrap_or("");
        assert!(
            url.contains("/api/data.json"),
            "regex leaked {url}: {entries:?}"
        );
        assert!(
            e["index"].as_i64().is_some_and(|i| i >= 1),
            "entry must carry a 1-based index: {e}"
        );
    }
    let bad_rx = s.call(
        "browser_observe",
        json!({"mode": "network", "regex": "/[/"}),
    );
    assert!(
        is_error(&bad_rx),
        "invalid regex must refuse typed: {bad_rx}"
    );
    assert_eq!(structured(&bad_rx)["arg"], "regex", "{bad_rx}");

    let idx0 = entries[0]["index"].as_i64().expect("index0");
    let detail = s.call(
        "browser_observe",
        json!({"mode": "network", "action": "detail", "index": idx0}),
    );
    assert!(
        !is_error(&detail),
        "network detail failed: {}",
        text_of(&detail)
    );
    let d = structured(&detail).clone();
    assert_eq!(d["index"], json!(idx0), "{d}");
    if on_obscura {
        // Executed Obscura proof (loopback fetch): response headers
        // and body arrive, but requestHeaders is {} — the engine's
        // requestWillBeSent carries no headers to capture. Pin the
        // empty capture; do not fabricate headers Hand never saw.
        assert_eq!(
            d["requestHeaders"],
            json!({}),
            "obscura request headers: {d}"
        );
    } else {
        assert!(
            d["requestHeaders"]
                .as_object()
                .is_some_and(|o| !o.is_empty()),
            "detail must carry captured request headers: {d}"
        );
    }
    let resp_headers = d["responseHeaders"].to_string();
    assert!(
        resp_headers.to_ascii_lowercase().contains("content-type"),
        "detail must carry response headers: {d}"
    );
    assert!(
        d["responseBody"]
            .as_str()
            .is_some_and(|b| b.contains("real")),
        "detail must carry the response body: {d}"
    );
    let part = s.call(
        "browser_observe",
        json!({"mode": "network", "action": "detail", "index": idx0, "part": "response-body"}),
    );
    assert!(
        !is_error(&part),
        "network detail part failed: {}",
        text_of(&part)
    );
    let p = structured(&part).clone();
    assert!(
        p["responseBody"]
            .as_str()
            .is_some_and(|b| b.contains("real")),
        "{p}"
    );
    assert!(
        p.get("requestHeaders").is_none(),
        "part must narrow the reply: {p}"
    );
    let bad_part = s.call(
        "browser_observe",
        json!({"mode": "network", "action": "detail", "index": idx0, "part": "banana"}),
    );
    assert!(is_error(&bad_part), "bad part must refuse: {bad_part}");
    assert_eq!(structured(&bad_part)["arg"], "part", "{bad_part}");
    let missing = s.call(
        "browser_observe",
        json!({"mode": "network", "action": "detail", "index": 99999}),
    );
    assert!(
        is_error(&missing),
        "out-of-range index must refuse: {missing}"
    );

    // static switch: the fixture page loads /app.js (a Script entry);
    // static=false must exclude it, omitted static must keep it.
    let all_net = s.call("browser_observe", json!({"mode": "network"}));
    assert!(
        !is_error(&all_net),
        "network get failed: {}",
        text_of(&all_net)
    );
    let all_entries = structured(&all_net)["entries"]
        .as_array()
        .expect("network entries")
        .clone();
    assert!(
        all_entries
            .iter()
            .any(|e| e["type"] == "Script"
                && e["url"].as_str().is_some_and(|u| u.contains("/app.js"))),
        "unfiltered list must keep the Script entry: {all_entries:?}"
    );
    let filtered = s.call(
        "browser_observe",
        json!({"mode": "network", "static": false}),
    );
    assert!(
        !is_error(&filtered),
        "network static=false failed: {}",
        text_of(&filtered)
    );
    let filtered_entries = structured(&filtered)["entries"]
        .as_array()
        .expect("network entries")
        .clone();
    for e in &filtered_entries {
        let t = e["type"].as_str().unwrap_or("");
        assert!(
            !matches!(
                t,
                "Script" | "Stylesheet" | "Image" | "Font" | "Media" | "Manifest"
            ),
            "static=false leaked a {t} entry: {e}"
        );
    }
    let bad_static = s.call(
        "browser_observe",
        json!({"mode": "network", "static": "banana"}),
    );
    assert!(
        is_error(&bad_static),
        "bad static must refuse: {bad_static}"
    );
    assert_eq!(structured(&bad_static)["arg"], "static", "{bad_static}");

    // Service-worker capture: the worker logs and fetches on a page
    // message; both must land in the page-session console/network
    // rings (worker sessions are enabled at attachedToTarget).
    // Register, await the active worker, and post in one evaluation: a
    // registration handle stored on window does not reliably survive
    // between evaluations on every backend.
    let reg = eval(
        &mut s,
        "navigator.serviceWorker.register('/sw.js')\
             .then(function(r){return navigator.serviceWorker.ready.then(function(){\
             const a=r.active||r.waiting||r.installing;\
             if(a){a.postMessage('ping');return 'posted';}return 'no-active';});})\
             .catch(function(e){return 'reg-err:'+e.message;})",
    );
    if on_obscura {
        // Executed Obscura proof: serviceWorker.register() resolves
        // undefined (engine stub), so no worker target ever exists for
        // the reader to join. Pin the stub outcome; the console/network
        // SW assertions below are Chromium-proven only.
        let reg_text = reg.as_str().unwrap_or("");
        assert!(
            reg_text.starts_with("reg-err:"),
            "obscura SW stub must surface typed: {reg}"
        );
    } else {
        assert_eq!(reg, json!("posted"), "service worker registration: {reg}");
    }
    if !on_obscura {
        let mut sw_console = String::new();
        for _ in 0..20 {
            let c = s.call("browser_observe", json!({"mode": "console"}));
            assert!(!is_error(&c), "console poll failed: {}", text_of(&c));
            sw_console = text_of(&c);
            if sw_console.contains("sw-ping") && sw_console.contains("sw-fetch:plain-body") {
                break;
            }
            let _ = s.call("browser_wait", json!({"ms": 250}));
        }
        assert!(
            sw_console.contains("sw-ping"),
            "service-worker console.log must reach the console ring:\n{sw_console}"
        );
        assert!(
            sw_console.contains("sw-fetch:plain-body"),
            "service-worker fetch body must reach the console ring:\n{sw_console}"
        );
        let mut sw_net = String::new();
        for _ in 0..20 {
            let n = s.call(
                "browser_observe",
                json!({"mode": "network", "regex": "/sw-fetch\\.json$"}),
            );
            assert!(!is_error(&n), "network poll failed: {}", text_of(&n));
            sw_net = text_of(&n);
            if structured(&n)["entries"]
                .as_array()
                .is_some_and(|a| !a.is_empty())
            {
                break;
            }
            let _ = s.call("browser_wait", json!({"ms": 250}));
        }
        assert!(
            sw_net.contains("/sw-fetch.json"),
            "service-worker fetch must reach the network ring:\n{sw_net}"
        );
    }

    // --- fill_form radio/slider/combobox ----------------------------------
    goto(
        &mut s,
        "<input id=t2><input type=checkbox id=cb>\
         <input type=radio name=g id=r1 value=a><input type=radio name=g id=r2 value=b>\
         <select id=sel><option value=v1>One</option><option value=v2>Two</option></select>\
         <input type=range id=rg min=0 max=10 value=0>\
         <script>window.__rgEv=0;document.getElementById('rg').addEventListener('input',function(){window.__rgEv++;});</script>",
    );
    let form = s.call(
        "browser_act",
        json!({"action": "form", "fields": [
            {"field": "#t2", "action": "type", "value": "hello"},
            {"field": "#cb", "action": "checkbox"},
            {"field": "#r2", "action": "radio"},
            {"field": "#sel", "action": "combobox", "value": "Two"},
            {"field": "#rg", "action": "slider", "value": "7"},
        ]}),
    );
    assert!(!is_error(&form), "form batch failed: {}", text_of(&form));
    let form_sc = structured(&form).clone();
    assert_eq!(form_sc["verdict"], json!("pass"), "{form_sc}");
    for step in form_sc["steps"].as_array().expect("form steps") {
        assert_eq!(step["status"], json!("ok"), "{step}");
    }
    assert_eq!(
        eval(&mut s, "document.getElementById('t2').value"),
        json!("hello")
    );
    assert_eq!(
        eval(&mut s, "document.getElementById('cb').checked"),
        json!(true)
    );
    assert_eq!(
        eval(&mut s, "document.getElementById('r2').checked"),
        json!(true)
    );
    assert_eq!(
        eval(&mut s, "document.getElementById('sel').value"),
        json!("v2")
    );
    assert_eq!(
        eval(&mut s, "document.getElementById('rg').value"),
        json!("7")
    );
    assert!(
        eval(&mut s, "window.__rgEv")
            .as_f64()
            .is_some_and(|n| n >= 1.0),
        "slider must dispatch an input event"
    );
    // Batch failure is reported, not hidden: radio uncheck + slider
    // out-of-range both record error steps and verdict fail.
    let form_bad = s.call(
        "browser_act",
        json!({"action": "form", "fields": [
            {"field": "#r2", "action": "radio", "value": "false"},
            {"field": "#rg", "action": "slider", "value": "99"},
        ]}),
    );
    assert!(
        !is_error(&form_bad),
        "form batch itself failed: {}",
        text_of(&form_bad)
    );
    let bad_sc = structured(&form_bad).clone();
    assert_eq!(bad_sc["verdict"], json!("fail"), "{bad_sc}");
    for step in bad_sc["steps"].as_array().expect("form steps") {
        assert_eq!(step["status"], json!("error"), "{step}");
    }

    // --- drop: MIME data + file onto one element ---------------------------
    let drop_file: PathBuf = std::env::temp_dir().join("hand-parity-drop.txt");
    std::fs::write(&drop_file, "dropfilecontent").expect("write drop fixture");
    goto(
        &mut s,
        "<div id=dz style=\"width:200px;height:120px;border:1px solid\">drop</div><script>\
         window.__drop=null;\
         document.getElementById('dz').addEventListener('dragover',function(e){e.preventDefault();});\
         document.getElementById('dz').addEventListener('drop',function(e){e.preventDefault();\
         window.__drop={types:Array.from(e.dataTransfer.types),\
         text:e.dataTransfer.getData('text/plain'),\
         files:Array.from(e.dataTransfer.files).map(function(f){return f.name+':'+f.size;})};});\
         </script>",
    );
    let dropped = s.call(
        "browser_act",
        json!({"action": "drop", "element": "#dz",
               "data": {"text/plain": "hello-drop"},
               "paths": [drop_file.to_string_lossy()]}),
    );
    // Obscura has no CDP drag interception (probed: -32601 Unknown Input
    // method: setInterceptDrags), so the drop outcome is Chromium-proven
    // only; on Obscura the exact engine refusal is the contract.
    let status_drop = s.call("hand_status", json!({}));
    if text_of(&status_drop).contains("backend=obscura") {
        assert!(is_error(&dropped), "drop must refuse on Obscura: {dropped}");
        assert!(
            text_of(&dropped).contains("setInterceptDrags"),
            "drop refusal must name the missing method: {}",
            text_of(&dropped)
        );
    } else {
        assert!(!is_error(&dropped), "drop failed: {}", text_of(&dropped));
        let drop_sc = structured(&dropped).clone();
        assert_eq!(drop_sc["dropped"], json!(true), "{drop_sc}");
        assert_eq!(drop_sc["files"], json!(1), "{drop_sc}");
        assert_eq!(
            eval(&mut s, "window.__drop && window.__drop.text"),
            json!("hello-drop"),
            "page must read the dropped MIME data"
        );
        assert_eq!(
            eval(&mut s, "window.__drop && window.__drop.files[0]"),
            json!("hand-parity-drop.txt:15"),
            "page must receive the dropped file with name and size"
        );
        let drop_types = eval(&mut s, "window.__drop && window.__drop.types.join(',')");
        assert!(
            drop_types
                .as_str()
                .is_some_and(|t| t.contains("text/plain")),
            "drop types must include text/plain: {drop_types}"
        );
    }
    let drop_empty = s.call("browser_act", json!({"action": "drop", "element": "#dz"}));
    assert!(
        is_error(&drop_empty),
        "drop without data/paths must refuse: {drop_empty}"
    );
    assert_eq!(structured(&drop_empty)["arg"], "data", "{drop_empty}");
    let drop_missing = s.call(
        "browser_act",
        json!({"action": "drop", "element": "#dz",
               "paths": ["C:\\no-such-dir-xyz\\nope.txt"]}),
    );
    assert!(
        is_error(&drop_missing),
        "drop of a missing file must refuse: {drop_missing}"
    );
    assert_eq!(
        structured(&drop_missing)["code"],
        "file_not_found",
        "{drop_missing}"
    );
    let _ = std::fs::remove_file(&drop_file);

    // --- upload chooser flow ---------------------------------------------
    // The answer path is implemented (reader tracks Page.fileChooserOpened,
    // upload with no element answers it), but neither engine available
    // here emits that event: probed on the pinned chrome-headless-shell
    // via a trusted button click, a trusted click on the input itself,
    // and a fresh session with explicit Page.enable — the handler ran
    // every time and no chooser ever became pending. What is provable
    // everywhere: upload with no element and nothing pending refuses
    // typed (never hangs), and the named-input path lands files on
    // every owned backend (Batch 1: Obscura passes --allow-file-access
    // by default behind the loopback bind).
    {
        let up_file: PathBuf = std::env::temp_dir().join("hand-parity-upload.txt");
        std::fs::write(&up_file, "chosen-content").expect("write upload fixture");
        goto(
            &mut s,
            "<button id=upbtn>Upload</button><input type=file id=f><script>\
             window.__clicks=0;\
             document.getElementById('upbtn').addEventListener('click',function(){\
             window.__clicks++;document.getElementById('f').click();});\
             </script>",
        );
        let no_chooser = s.call(
            "browser_act",
            json!({"action": "upload", "paths": [up_file.to_string_lossy()]}),
        );
        assert!(
            is_error(&no_chooser),
            "upload with no pending chooser must refuse: {no_chooser}"
        );
        assert_eq!(
            structured(&no_chooser)["code"],
            json!("invalid_target"),
            "{no_chooser}"
        );
        let open = s.call(
            "browser_act",
            json!({"action": "click", "element": "#upbtn"}),
        );
        assert!(
            !is_error(&open),
            "chooser-open click failed: {}",
            text_of(&open)
        );
        assert_eq!(
            eval(&mut s, "window.__clicks").as_f64(),
            Some(1.0),
            "the click handler ran (the chooser itself is engine-emitted)"
        );
        let named = s.call(
            "browser_act",
            json!({"action": "upload", "element": "#f", "paths": [up_file.to_string_lossy()]}),
        );
        // Batch 1 (knob zero): owned Obscura launches pass
        // --allow-file-access by default, so the named path lands the
        // file on Obscura too (re-lock restores the engine refusal,
        // proven by the Batch-1 live probe, not this row).
        assert!(
            !is_error(&named),
            "named upload failed: {}",
            text_of(&named)
        );
        // Obscura returns JS numbers as f64 (1.0), Chromium as i64 (1).
        assert_eq!(
            eval(&mut s, "document.getElementById('f').files.length").as_f64(),
            Some(1.0),
            "named upload must land the file"
        );
        assert_eq!(
            eval(&mut s, "document.getElementById('f').files[0].name"),
            json!("hand-parity-upload.txt")
        );
        let _ = std::fs::remove_file(&up_file);
    }

    // --- screenshot omitBackground + fullPage -----------------------------
    // No page background: omitBackground must leave unpainted pixels
    // transparent (a painted body background stays opaque either way).
    goto(&mut s, "<div style=\"height:3000px\">tall</div>");
    let shot_path: PathBuf = std::env::temp_dir().join("hand-parity-omit.png");
    let shot = s.call(
        "browser_shot",
        json!({"omitBackground": true, "path": shot_path.to_string_lossy()}),
    );
    assert!(
        !is_error(&shot),
        "omitBackground shot failed: {}",
        text_of(&shot)
    );
    let bytes = std::fs::read(&shot_path).expect("screenshot file written");
    assert!(bytes.len() > 100, "png bytes: {}", bytes.len());
    assert_eq!(&bytes[..8], b"\x89PNG\r\n\x1a\n", "png signature");
    let color_type = bytes[25];
    // Observed: Obscura answers CDP omitBackground with RGBA (color type
    // 6); the pinned chrome-headless-shell ignores the flag and returns
    // RGB (2). Assert alpha only where the engine is Obscura; elsewhere
    // the shot succeeding with the parameter threaded is the contract a
    // Chromium-only run can prove (the Obscura probe proves alpha).
    let status = s.call("hand_status", json!({}));
    if text_of(&status).contains("backend=obscura") {
        assert!(
            color_type == 4 || color_type == 6,
            "omitBackground PNG must carry alpha (color type 4/6), got {color_type}"
        );
    }
    let _ = std::fs::remove_file(&shot_path);

    let jpeg_bad = s.call(
        "browser_shot",
        json!({"omitBackground": true, "format": "jpeg"}),
    );
    assert!(
        is_error(&jpeg_bad),
        "jpeg+omitBackground must refuse: {jpeg_bad}"
    );
    assert_eq!(structured(&jpeg_bad)["arg"], "omitBackground", "{jpeg_bad}");

    let full = s.call("browser_shot", json!({"fullPage": true}));
    assert!(!is_error(&full), "fullPage shot failed: {}", text_of(&full));
    let height = structured(&full)["size"]["height"]
        .as_i64()
        .expect("fullPage size height");
    assert!(
        height > 2000,
        "fullPage must capture the 3000px page, got {height}"
    );

    let close = s.call("browser_session", json!({"action": "close"}));
    assert!(!is_error(&close), "close failed: {}", text_of(&close));
}
