//! The interaction slice: pointer completeness (right/middle/double click,
//! wheel, drag), element/clip screenshot with format passthrough, and
//! out-of-process frame scoping for snapshot and click.
//!
//! Every test drives the real executable over stdio against a two-origin
//! loopback fixture (`fixtures/interaction/*.html`, served from 127.0.0.1 and
//! `localhost`), so a page is never a data: URL and an iframe is genuinely
//! cross-site. Each behaviour is asserted from the PAGE's own observation of
//! the event (`isTrusted`, `scrollY`, DOM order), never from the tool's claim.

mod common;

use common::{is_error, navigate_with_retry, structured, text_of, Session};
use serde_json::{json, Value};
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::Duration;

const POINTER: &str = include_str!("../fixtures/interaction/pointer.html");
const PARENT: &str = include_str!("../fixtures/interaction/oopif-parent.html");
const CHILD: &str = include_str!("../fixtures/interaction/oopif-child.html");

/// One browser at a time inside this binary. Every test launches a real
/// `chrome-headless-shell`; a dozen launching at once on this machine can fail
/// a navigation with ERR_SOCKET_NOT_CONNECTED before any selector runs (measured:
/// 9 concurrent launches flaky, 4 never). Serialising the browsers keeps the
/// assertions about interaction, not about the machine.
static ONE_BROWSER: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn serial() -> std::sync::MutexGuard<'static, ()> {
    ONE_BROWSER.lock().unwrap_or_else(|e| e.into_inner())
}

/// Two loopback listeners on different hosts: `127.0.0.1` and `localhost` are
/// different sites, so the iframe below is a real cross-site frame and the
/// engine gives it its own renderer.
struct Fixture {
    a: String,
    b: String,
    stop: Arc<AtomicBool>,
    handles: Vec<JoinHandle<()>>,
}

impl Fixture {
    fn start() -> Self {
        let socket_a = TcpListener::bind("127.0.0.1:0").expect("bind 127.0.0.1");
        let socket_b = TcpListener::bind("localhost:0").expect("bind localhost");
        socket_a.set_nonblocking(true).expect("nonblocking a");
        socket_b.set_nonblocking(true).expect("nonblocking b");
        let port_a = socket_a.local_addr().expect("addr a").port();
        let port_b = socket_b.local_addr().expect("addr b").port();
        let a = format!("http://127.0.0.1:{port_a}");
        let b = format!("http://localhost:{port_b}");
        let stop = Arc::new(AtomicBool::new(false));
        let mut handles = Vec::new();
        for (listener, other) in [(socket_a, b.clone()), (socket_b, a.clone())] {
            let flag = stop.clone();
            handles.push(std::thread::spawn(move || {
                while !flag.load(Ordering::SeqCst) {
                    match listener.accept() {
                        Ok((stream, _)) => {
                            let other = other.clone();
                            std::thread::spawn(move || {
                                let _ = serve(stream, &other);
                            });
                        }
                        Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                            std::thread::sleep(Duration::from_millis(5));
                        }
                        Err(_) => break,
                    }
                }
            }));
        }
        Fixture {
            a,
            b,
            stop,
            handles,
        }
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        for h in self.handles.drain(..) {
            let _ = h.join();
        }
    }
}

fn serve(mut stream: TcpStream, other_origin: &str) -> std::io::Result<()> {
    // The listener is nonblocking, and accepted sockets inherit that mode on
    // Windows. Reading before Chrome's request arrives would return WouldBlock
    // and drop the stream, which Chrome sees as ERR_CONNECTION_ABORTED.
    stream.set_nonblocking(false)?;
    stream.set_read_timeout(Some(Duration::from_secs(5)))?;
    let mut buf = [0u8; 4096];
    let n = stream.read(&mut buf)?;
    let request = String::from_utf8_lossy(&buf[..n]);
    let path = request
        .lines()
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .unwrap_or("/");
    let body = match path {
        "/pointer.html" => POINTER.to_string(),
        "/oopif-parent.html" => PARENT.replace("__CROSS_ORIGIN__", other_origin),
        "/oopif-child.html" => CHILD.to_string(),
        _ => {
            let head = "HTTP/1.1 404 Not Found\r\nContent-Type: text/plain\r\nContent-Length: 14\r\nConnection: close\r\n\r\n";
            stream.write_all(head.as_bytes())?;
            stream.write_all(b"404 not found\n")?;
            return Ok(());
        }
    };
    let head = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n",
        body.len()
    );
    stream.write_all(head.as_bytes())?;
    stream.write_all(body.as_bytes())?;
    Ok(())
}

fn evaluate(s: &mut Session, expression: &str, frame: Option<&str>) -> Value {
    let mut args = json!({ "expression": expression });
    if let Some(f) = frame {
        args["frame"] = json!(f);
    }
    let resp = s.call("browser_evaluate", args);
    assert!(!is_error(&resp), "evaluate failed: {}", text_of(&resp));
    structured(&resp)["value"].clone()
}

fn oopif_frame(s: &mut Session) -> String {
    let targets = s.call("browser_targets", json!({"action": "list"}));
    assert!(!is_error(&targets), "{}", text_of(&targets));
    structured(&targets)["frames"]
        .as_array()
        .expect("frames")
        .iter()
        .find(|f| f.get("oopif").and_then(|v| v.as_bool()) == Some(true))
        .and_then(|f| f.get("frameId").and_then(|v| v.as_str()))
        .map(str::to_string)
        .unwrap_or_else(|| panic!("no OOPIF frame in the fixture page: {}", text_of(&targets)))
}

/// Right click reaches the page as a trusted contextmenu, and the menu the page
/// opens is what `snapshot` then reports as `menu`/`menuitem` nodes.
#[test]
fn right_click_opens_the_pages_menu_and_snapshot_reports_it() {
    let _serial = serial();
    let fx = Fixture::start();
    let mut s = Session::spawn();
    navigate_with_retry(&mut s, &format!("{}/pointer.html", fx.a));

    let hidden = evaluate(&mut s, "document.getElementById('menu').hidden", None);
    assert_eq!(hidden, json!(true), "the menu starts hidden");

    let clicked = s.call(
        "browser_click",
        json!({"element": "#rc", "button": "right"}),
    );
    assert!(!is_error(&clicked), "{}", text_of(&clicked));

    assert_eq!(
        evaluate(&mut s, "document.getElementById('menu').hidden", None),
        json!(false),
        "a right click must raise the page's contextmenu handler"
    );
    let snap = s.call("browser_snapshot", json!({}));
    let snap_text = text_of(&snap);
    assert!(
        snap_text
            .lines()
            .any(|line| line.split_whitespace().nth(1) == Some("menu")),
        "snapshot must report the opened menu node: {snap_text}"
    );
    assert!(
        snap_text.contains("menuitem"),
        "snapshot must report the menu items: {snap_text}"
    );
}

/// A left click with clickCount 2 is a real double click: the engine's own
/// `dblclick` fires, which no single click can produce.
#[test]
fn click_count_two_raises_dblclick() {
    let _serial = serial();
    let fx = Fixture::start();
    let mut s = Session::spawn();
    navigate_with_retry(&mut s, &format!("{}/pointer.html", fx.a));

    let single = s.call("browser_click", json!({"element": "#dbl"}));
    assert!(!is_error(&single), "{}", text_of(&single));
    assert_eq!(
        evaluate(
            &mut s,
            "document.getElementById('dbl-out').textContent",
            None
        ),
        json!("dbl: 0"),
        "one click must not be a double click"
    );

    let double = s.call("browser_click", json!({"element": "#dbl", "clickCount": 2}));
    assert!(!is_error(&double), "{}", text_of(&double));
    assert_eq!(
        evaluate(
            &mut s,
            "document.getElementById('dbl-out').textContent",
            None
        ),
        json!("dbl: 1"),
        "clickCount 2 must raise exactly one dblclick"
    );
}

/// Pixel fallback grounding (#3): with no element target, a click at
/// viewport CSS coordinates (as a screenshot-grounded caller supplies)
/// lands on the element under that point. The page's own listener proves
/// the event was trusted input, and the reply echoes the point it used.
/// Ambiguous or invalid point forms refuse typed instead of guessing.
#[test]
fn point_click_lands_by_viewport_coordinates() {
    let _serial = serial();
    let fx = Fixture::start();
    let mut s = Session::spawn();
    navigate_with_retry(&mut s, &format!("{}/pointer.html", fx.a));

    evaluate(
        &mut s,
        "window.__tc = null; document.getElementById('dbl').addEventListener('click', (e) => { window.__tc = e.isTrusted; }); 'armed'",
        None,
    );
    let centre = evaluate(
        &mut s,
        "(() => { const r = document.getElementById('dbl').getBoundingClientRect(); return { x: r.x + r.width / 2, y: r.y + r.height / 2, w: innerWidth, h: innerHeight }; })()",
        None,
    );
    let (x, y) = (
        centre["x"].as_f64().expect("centre x"),
        centre["y"].as_f64().expect("centre y"),
    );

    let hit = s.call(
        "browser_act",
        json!({"action": "click", "point": {"x": x, "y": y}, "clickCount": 2}),
    );
    assert!(!is_error(&hit), "{}", text_of(&hit));
    let sc = structured(&hit);
    assert_eq!(sc["point"]["x"].as_f64(), Some(x), "echoed point: {sc}");
    assert_eq!(sc["point"]["y"].as_f64(), Some(y), "echoed point: {sc}");
    assert_eq!(sc["point"]["space"].as_str(), Some("viewport_css"), "{sc}");
    assert_eq!(sc["effect"].as_str(), Some("unverified"), "{sc}");
    assert_eq!(
        evaluate(
            &mut s,
            "document.getElementById('dbl-out').textContent",
            None
        ),
        json!("dbl: 1"),
        "the point click must land on #dbl"
    );
    assert_eq!(
        evaluate(&mut s, "window.__tc", None),
        json!(true),
        "a point click is trusted engine input, not a synthetic event"
    );

    // Both a point and an element target is ambiguous: refuse, never guess.
    let both = s.call(
        "browser_act",
        json!({"action": "click", "point": {"x": x, "y": y}, "element": "#dbl"}),
    );
    assert!(
        is_error(&both),
        "point+element must refuse: {}",
        text_of(&both)
    );
    assert!(
        text_of(&both).contains("point"),
        "refusal names the point: {}",
        text_of(&both)
    );

    // Negative and out-of-viewport points refuse before any input is sent.
    let neg = s.call(
        "browser_act",
        json!({"action": "click", "point": {"x": -1, "y": y}}),
    );
    assert!(
        is_error(&neg),
        "negative point must refuse: {}",
        text_of(&neg)
    );
    let far = s.call(
        "browser_act",
        json!({"action": "click", "point": {"x": centre["w"].as_f64().unwrap_or(0.0) + 5000.0, "y": y}}),
    );
    assert!(
        is_error(&far),
        "out-of-viewport point must refuse: {}",
        text_of(&far)
    );
    assert!(
        text_of(&far).contains("point"),
        "refusal names the point: {}",
        text_of(&far)
    );

    // Iteration-2: point+frame is frame-relative now. An unknown frame id
    // refuses as a typed frame lookup, never as a main-frame click.
    let framed = s.call(
        "browser_act",
        json!({"action": "click", "point": {"x": x, "y": y}, "frame": "no-such-frame"}),
    );
    assert!(
        is_error(&framed),
        "point with an unknown frame must refuse: {}",
        text_of(&framed)
    );
    assert_eq!(
        structured(&framed)["code"],
        json!("invalid_target"),
        "unknown frame must answer invalid_target: {}",
        text_of(&framed)
    );
    assert!(
        text_of(&framed).contains("no-such-frame"),
        "refusal names the frame: {}",
        text_of(&framed)
    );
}

/// The wheel scrolls the document through the engine's own input pipeline, and
/// the reply's read-back matches the page's own `scrollY`.
#[test]
fn wheel_scrolls_the_document_and_reports_it() {
    let _serial = serial();
    let fx = Fixture::start();
    let mut s = Session::spawn();
    navigate_with_retry(&mut s, &format!("{}/pointer.html", fx.a));

    let down = s.call("browser_wheel", json!({"deltaY": 400}));
    assert!(!is_error(&down), "{}", text_of(&down));
    let reported = structured(&down)["scroll"]["y"].as_f64().unwrap_or(-1.0);
    let live = evaluate(&mut s, "window.scrollY", None)
        .as_f64()
        .unwrap_or(-1.0);
    assert!(
        live >= 300.0,
        "a 400 px wheel must scroll the page (scrollY={live})"
    );
    assert_eq!(reported, live, "the reply must report the measured offset");
    assert_eq!(structured(&down)["moved"], json!(true));

    navigate_with_retry(&mut s, &format!("{}/oopif-child.html", fx.a));
    let still = s.call("browser_wheel", json!({"deltaY": 400}));
    assert!(!is_error(&still), "{}", text_of(&still));
    assert_eq!(structured(&still)["moved"], json!(false));
}

/// The drag is a trusted pointer sequence (the page's own listener records
/// `isTrusted: true`), and it reorders the DOM by real hit-testing, not by a
/// synthetic DragEvent or a `.value`/array write.
#[test]
fn drag_reorders_with_trusted_pointer_events() {
    let _serial = serial();
    let fx = Fixture::start();
    let mut s = Session::spawn();
    navigate_with_retry(&mut s, &format!("{}/pointer.html", fx.a));

    let before = evaluate(
        &mut s,
        "[...document.querySelectorAll('#list > li')].map(l => l.id).join(',')",
        None,
    );
    assert_eq!(before, json!("item1,item2,item3"));

    let drag = s.call(
        "browser_drag",
        json!({"from": "#item1", "to": "#item3", "steps": 8}),
    );
    assert!(!is_error(&drag), "{}", text_of(&drag));
    let structured_drag = structured(&drag);
    assert!(
        structured_drag["events"].as_u64().unwrap_or(0) >= 3,
        "a drag must dispatch press, moves and release: {structured_drag}"
    );

    let after = evaluate(
        &mut s,
        "[...document.querySelectorAll('#list > li')].map(l => l.id).join(',')",
        None,
    );
    assert_ne!(after, before, "the drag must reorder the list");
    assert_eq!(after, json!("item2,item3,item1"));

    let ledger = evaluate(&mut s, "window.__ev", None);
    assert_eq!(
        ledger["trustedDown"],
        json!(1),
        "the press must be trusted: {ledger}"
    );
    assert_eq!(
        ledger["trustedUp"],
        json!(1),
        "the release must be trusted: {ledger}"
    );
    assert_eq!(ledger["up"], json!(1));
    assert!(
        ledger["move"].as_u64().unwrap_or(0) >= 2,
        "the path needs move events: {ledger}"
    );
    assert_eq!(
        evaluate(
            &mut s,
            "document.getElementById('drag-out').textContent",
            None
        ),
        json!("Item 2,Item 3,Item 1"),
        "the page's own drop handler must have run"
    );
}

/// An element capture is the element's own box (its IHDR width equals the box
/// `browser_layout` reports), two deterministic captures are byte-identical,
/// and a ref that was never minted is a typed refusal.
#[test]
fn element_screenshot_is_the_box_and_is_deterministic() {
    let _serial = serial();
    let fx = Fixture::start();
    let mut s = Session::spawn();
    navigate_with_retry(&mut s, &format!("{}/pointer.html", fx.a));

    let layout = s.call("browser_layout", json!({"selector": "#shot"}));
    assert!(!is_error(&layout), "{}", text_of(&layout));
    let box_w = structured(&layout)["elements"][0]["documentBox"]["w"]
        .as_f64()
        .expect("layout box width");

    let first = s.call(
        "browser_screenshot",
        json!({"element": "#shot", "deterministic": true}),
    );
    assert!(!is_error(&first), "{}", text_of(&first));
    let one = structured(&first).clone();
    let second = s.call(
        "browser_screenshot",
        json!({"element": "#shot", "deterministic": true}),
    );
    let two = structured(&second).clone();

    assert_eq!(one["element"], json!("#shot"));
    let width = one["size"]["width"].as_f64().expect("IHDR width");
    assert!(
        (width - box_w).abs() <= 1.0,
        "PNG IHDR width {width} must equal the layout box width {box_w}"
    );
    assert_eq!(
        one["checksum"], two["checksum"],
        "deterministic bytes must match"
    );
    assert_eq!(one["bytes"], two["bytes"]);

    let jpeg = s.call(
        "browser_screenshot",
        json!({"format": "jpeg", "quality": 70}),
    );
    assert!(!is_error(&jpeg), "{}", text_of(&jpeg));
    assert_eq!(structured(&jpeg)["mimeType"], json!("image/jpeg"));

    let png_quality = s.call(
        "browser_screenshot",
        json!({"format": "png", "quality": 70}),
    );
    assert!(is_error(&png_quality), "png + quality must be refused");

    let wrong = s.call(
        "browser_screenshot",
        json!({"element": "@e9999", "deterministic": true}),
    );
    assert!(is_error(&wrong), "an unknown ref must fail");
    assert_eq!(structured(&wrong)["code"], json!("stale_ref"));
}

/// A JS error thrown inside an OOPIF's own realm is a JS failure, not a frame
/// lookup failure. Only a same-process frame eval carries invalid_target.
#[test]
fn oopif_eval_js_error_is_not_a_frame_lookup_error() {
    let _serial = serial();
    let fx = Fixture::start();
    let mut s = Session::spawn();
    navigate_with_retry(&mut s, &format!("{}/oopif-parent.html", fx.a));
    let fid = oopif_frame(&mut s);

    let threw = s.call(
        "browser_evaluate",
        json!({"frame": fid, "expression": "throw new Error('oopif-js-error')"}),
    );
    assert!(
        is_error(&threw),
        "a throwing expression must be an error: {}",
        text_of(&threw)
    );
    let sc = structured(&threw);
    assert_eq!(
        sc["code"],
        json!("js_error"),
        "an OOPIF JS error must keep its site-known type: {sc}"
    );
    assert_eq!(sc["reason"], json!("thrown"), "{sc}");
    assert!(
        !text_of(&threw).contains("typed:"),
        "the typed marker must not leak into prose: {}",
        text_of(&threw)
    );
}

/// A cross-origin frame with its own renderer is addressable: `snapshot` with
/// its frame id returns ITS nodes, a click lands inside it, and a frame id no
/// session owns stays a typed error instead of a main-frame action.
#[test]
fn oopif_frame_snapshot_and_click_with_typed_unmapped_frame() {
    let _serial = serial();
    let fx = Fixture::start();
    let mut s = Session::spawn();
    navigate_with_retry(&mut s, &format!("{}/oopif-parent.html", fx.a));
    let fid = oopif_frame(&mut s);

    let main = text_of(&s.call("browser_snapshot", json!({})));
    assert!(
        !main.contains("Child action"),
        "iframe content is not part of the page's own AX tree: {main}"
    );

    let inside = s.call("browser_snapshot", json!({"frame": fid}));
    assert!(!is_error(&inside), "{}", text_of(&inside));
    let node = structured(&inside)["nodes"]
        .as_array()
        .expect("nodes")
        .iter()
        .find(|n| n["role"] == json!("button"))
        .cloned()
        .expect("the child frame's button");
    assert_eq!(node["name"], json!("Child action"));
    assert_eq!(
        structured(&inside)["url"],
        json!(format!("{}/oopif-child.html", fx.b))
    );

    let clicked = s.call(
        "browser_click",
        json!({"element": "#child-btn", "frame": fid}),
    );
    assert!(!is_error(&clicked), "{}", text_of(&clicked));
    assert_eq!(
        evaluate(
            &mut s,
            "document.getElementById('child-out').textContent",
            Some(&fid)
        ),
        json!("clicked"),
        "the click must land inside the out-of-process frame"
    );

    let child_ref = node["ref"].as_str().expect("ref").to_string();
    let by_ref = s.call(
        "browser_click",
        json!({"element": format!("@{child_ref}"), "frame": fid}),
    );
    assert!(!is_error(&by_ref), "{}", text_of(&by_ref));
    let cross = s.call("browser_click", json!({"element": "@e1", "frame": fid}));
    assert!(
        is_error(&cross),
        "a main-frame ref must not be clicked in a frame"
    );

    for (tool, args) in [
        ("browser_snapshot", json!({"frame": "NOSUCHFRAMEID"})),
        (
            "browser_click",
            json!({"element": "#child-btn", "frame": "NOSUCHFRAMEID"}),
        ),
        (
            "browser_evaluate",
            json!({"expression": "1", "frame": "NOSUCHFRAMEID"}),
        ),
    ] {
        let resp = s.call(tool, args);
        assert!(is_error(&resp), "{tool} with an unknown frame must fail");
        let code = structured(&resp)["code"].as_str().unwrap_or("").to_string();
        assert!(
            code == "invalid_target",
            "{tool} must answer a typed invalid_target, got {code}: {}",
            text_of(&resp)
        );
    }
}

/// Iteration-2: a point click with frame=<OOPIF> is frame-relative CSS px:
/// the engine bounds-checks inside the frame, maps through the frame-owner
/// offset, and the trusted click lands inside the cross-origin frame. The
/// reply echoes the frame-local framePoint. Hover by bare point (with
/// frame=) moves the pointer without pressing, proven by the child's own
/// mouseover listener.
#[test]
fn frame_point_click_and_hover_land_inside_oopif() {
    let _serial = serial();
    let fx = Fixture::start();
    let mut s = Session::spawn();
    navigate_with_retry(&mut s, &format!("{}/oopif-parent.html", fx.a));
    let fid = oopif_frame(&mut s);

    let centre = evaluate(
        &mut s,
        "(() => { const r = document.getElementById('child-btn').getBoundingClientRect(); return { x: r.x + r.width / 2, y: r.y + r.height / 2, w: innerWidth, h: innerHeight }; })()",
        Some(&fid),
    );
    let (x, y) = (
        centre["x"].as_f64().expect("centre x"),
        centre["y"].as_f64().expect("centre y"),
    );

    evaluate(
        &mut s,
        "window.__hovered = false; document.getElementById('child-btn').addEventListener('mouseover', () => { window.__hovered = true; }); 'armed'",
        Some(&fid),
    );
    let hovered = s.call(
        "browser_act",
        json!({"action": "hover", "point": {"x": x, "y": y}, "frame": fid}),
    );
    assert!(!is_error(&hovered), "{}", text_of(&hovered));
    let hsc = structured(&hovered);
    assert_eq!(hsc["frame"], json!(fid), "{hsc}");
    assert_eq!(hsc["framePoint"]["space"], json!("frame_css"), "{hsc}");
    assert_eq!(hsc["framePoint"]["x"].as_f64(), Some(x), "{hsc}");
    assert_eq!(hsc["framePoint"]["y"].as_f64(), Some(y), "{hsc}");
    assert_eq!(
        evaluate(&mut s, "window.__hovered", Some(&fid)),
        json!(true),
        "frame hover-by-point must reach the child"
    );
    assert_eq!(
        evaluate(
            &mut s,
            "document.getElementById('child-out').textContent",
            Some(&fid)
        ),
        json!("idle"),
        "hover must not press"
    );

    let clicked = s.call(
        "browser_act",
        json!({"action": "click", "point": {"x": x, "y": y}, "frame": fid}),
    );
    assert!(!is_error(&clicked), "{}", text_of(&clicked));
    let sc = structured(&clicked);
    assert_eq!(sc["frame"], json!(fid), "{sc}");
    assert_eq!(sc["framePoint"]["space"], json!("frame_css"), "{sc}");
    assert_eq!(sc["framePoint"]["x"].as_f64(), Some(x), "{sc}");
    assert_eq!(sc["framePoint"]["y"].as_f64(), Some(y), "{sc}");
    assert_eq!(
        evaluate(
            &mut s,
            "document.getElementById('child-out').textContent",
            Some(&fid)
        ),
        json!("clicked"),
        "the frame-relative point click must land inside the OOPIF"
    );

    // Outside the frame's own viewport refuses before any input is sent.
    let far = s.call(
        "browser_act",
        json!({"action": "click", "point": {"x": centre["w"].as_f64().unwrap_or(0.0) + 5000.0, "y": y}, "frame": fid}),
    );
    assert!(
        is_error(&far),
        "out-of-frame point must refuse: {}",
        text_of(&far)
    );
    assert!(
        text_of(&far).contains("point"),
        "refusal names the point: {}",
        text_of(&far)
    );
}

/// Iteration-2: mode=hit answers "what sits at this point" without sending
/// input: elementFromPoint plus the click-receivable stack, in the main
/// frame and frame-relative inside an OOPIF. Outside and missing coords
/// refuse typed.
#[test]
fn hit_probe_names_what_sits_at_main_and_frame_points() {
    let _serial = serial();
    let fx = Fixture::start();
    let mut s = Session::spawn();
    navigate_with_retry(&mut s, &format!("{}/pointer.html", fx.a));

    let centre = evaluate(
        &mut s,
        "(() => { const r = document.getElementById('dbl').getBoundingClientRect(); return { x: r.x + r.width / 2, y: r.y + r.height / 2, w: innerWidth, h: innerHeight }; })()",
        None,
    );
    let (x, y) = (
        centre["x"].as_f64().expect("centre x"),
        centre["y"].as_f64().expect("centre y"),
    );

    let hit = s.call("browser_observe", json!({"mode": "hit", "x": x, "y": y}));
    assert!(!is_error(&hit), "{}", text_of(&hit));
    let sc = structured(&hit);
    assert_eq!(sc["point"]["space"], json!("viewport_css"), "{sc}");
    assert_eq!(sc["hit"]["id"], json!("dbl"), "{sc}");
    assert_eq!(sc["hit"]["tag"], json!("div"), "{sc}");
    assert_eq!(sc["hit"]["role"], json!("button"), "{sc}");
    assert_eq!(sc["hit"]["visible"], json!(true), "{sc}");
    assert_eq!(sc["stack"][0]["id"], json!("dbl"), "{sc}");

    let outside = s.call(
        "browser_observe",
        json!({"mode": "hit", "x": centre["w"].as_f64().unwrap_or(0.0) + 10.0, "y": y}),
    );
    assert!(
        is_error(&outside),
        "out-of-viewport hit must refuse: {}",
        text_of(&outside)
    );
    assert!(
        text_of(&outside).contains("point"),
        "refusal names the point: {}",
        text_of(&outside)
    );

    let missing = s.call("browser_observe", json!({"mode": "hit", "y": y}));
    assert!(
        is_error(&missing),
        "hit without x must refuse: {}",
        text_of(&missing)
    );

    navigate_with_retry(&mut s, &format!("{}/oopif-parent.html", fx.a));
    let fid = oopif_frame(&mut s);
    let fcentre = evaluate(
        &mut s,
        "(() => { const r = document.getElementById('child-btn').getBoundingClientRect(); return { x: r.x + r.width / 2, y: r.y + r.height / 2 }; })()",
        Some(&fid),
    );
    let fhit = s.call(
        "browser_observe",
        json!({"mode": "hit", "x": fcentre["x"], "y": fcentre["y"], "frame": fid}),
    );
    assert!(!is_error(&fhit), "{}", text_of(&fhit));
    let fsc = structured(&fhit);
    assert_eq!(fsc["hit"]["id"], json!("child-btn"), "{fsc}");
    assert_eq!(fsc["point"]["space"], json!("frame_css"), "{fsc}");
    assert_eq!(fsc["frame"], json!(fid), "{fsc}");
}
