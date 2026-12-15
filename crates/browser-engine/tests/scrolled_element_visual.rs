use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread::{sleep, JoinHandle};
use std::time::Duration;

use browser_engine::{call, Browser, LaunchOptions, LaunchViewport};
use serde_json::{json, Value};

const INDEX: &str = r##"<!doctype html><html><head><meta charset="utf-8"><title>Scrolled element fixture</title><style>
html,body{margin:0;padding:0}
#above{width:200px;height:500px;background:rgb(0,170,0)}
#target{width:200px;height:120px;background:rgb(36,86,166)}
#below{width:200px;height:800px;background:rgb(200,200,200)}
</style></head><body>
<div id="above"></div><div id="target"></div><div id="below"><p>Scrolled element fixture</p></div>
</body></html>"##;

static ONE_BROWSER: std::sync::LazyLock<tokio::sync::Mutex<()>> =
    std::sync::LazyLock::new(|| tokio::sync::Mutex::new(()));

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
                        sleep(Duration::from_millis(5));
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
    stream.set_nonblocking(false)?;
    stream.set_read_timeout(Some(Duration::from_secs(5)))?;
    let mut reader = BufReader::new(stream.try_clone()?);
    let mut request = String::new();
    reader.read_line(&mut request)?;
    let path = request.split_whitespace().nth(1).unwrap_or("/");
    let (status, body) = match path {
        "/" => ("200 OK", INDEX.to_string()),
        "/favicon.ico" => ("204 No Content", String::new()),
        _ => ("404 Not Found", "<h1>missing</h1>".to_string()),
    };
    let response = format!(
        concat!(
            "HTTP/1.1 {status}\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {len}\r\n",
            "Cache-Control: no-store\r\nConnection: close\r\n\r\n{body}"
        ),
        status = status,
        body = body,
        len = body.len()
    );
    stream.write_all(response.as_bytes())?;
    stream.flush()
}

fn structured(resp: &Value) -> &Value {
    resp.get("structuredContent")
        .unwrap_or_else(|| panic!("no structuredContent: {resp}"))
}

fn is_error(resp: &Value) -> bool {
    resp.get("isError").and_then(|v| v.as_bool()) == Some(true)
}

fn f(v: &Value, key: &str) -> f64 {
    v.get(key)
        .and_then(|n| n.as_f64())
        .unwrap_or_else(|| panic!("missing numeric {key}: {v}"))
}

fn near(actual: f64, expected: f64, label: &str) {
    assert!(
        (actual - expected).abs() < 0.6,
        "{label}: expected {expected}, got {actual}"
    );
}

#[test]
fn scrolled_element_visual_save_change_compare_update_compare() {
    // Deep debug-build async chains (call -> screenshot -> capture
    // -> CDP send) exceed the default 2MB test-thread stack at
    // opt-level 0; run the body on an explicit 32MB stack thread
    // instead of depending on ambient RUST_MIN_STACK.
    let handle = std::thread::Builder::new()
        .stack_size(32 * 1024 * 1024)
        .spawn(|| {
            let rt = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .expect("runtime");
            rt.block_on(scrolled_element_visual_body());
        })
        .expect("spawn test thread");
    if let Err(e) = handle.join() {
        std::panic::resume_unwind(e);
    }
}

async fn scrolled_element_visual_body() {
    let _serial = ONE_BROWSER.lock().await;
    std::env::remove_var("GLADIUS_CDP_URL");
    let fixture = Fixture::start();
    let dir = tempfile::tempdir().expect("temp visual dir");
    let visual_dir = dir.path().join("visual");
    std::fs::create_dir_all(&visual_dir).expect("visual dir");
    std::env::set_var("GLADIUS_VISUAL_DIR", &visual_dir);
    let browser = Browser::new();
    // Pin a viewport shorter than the 1420px fixture: the derived host
    // viewport (K09) can exceed it and leave nothing to scroll.
    browser
        .launch_now_with(LaunchOptions {
            backend: None,
            allow_private_network: None,
            allow_file_access: None,
            viewport: Some(LaunchViewport {
                width: 800,
                height: 600,
                device_scale_factor: Some(1.0),
                mobile: Some(false),
            }),
            ..Default::default()
        })
        .await
        .expect("explicit-viewport launch");
    let resp = call(
        "navigate",
        &json!({"url": format!("{}/", fixture.base)}),
        &browser,
    )
    .await;
    assert!(!is_error(&resp), "navigate failed: {resp}");

    let resp = call(
        "evaluate",
        &json!({"expression": "window.scrollTo(0, 300); [window.scrollX, window.scrollY, document.getElementById('target').getBoundingClientRect().y]"}),
        &browser,
    )
    .await;
    assert!(!is_error(&resp), "scroll failed: {resp}");
    let probe = structured(&resp)["value"].clone();
    let probe: Vec<f64> = probe
        .as_array()
        .expect("scroll probe array")
        .iter()
        .filter_map(|v| v.as_f64())
        .collect();
    assert_eq!(probe.len(), 3, "scroll probe: {probe:?}");
    near(probe[1], 300.0, "scrollY");
    near(probe[2], 200.0, "target viewport y at scrollY 300");

    let resp = call(
        "visual",
        &json!({"action": "save", "name": "scrolled-target", "element": "#target"}),
        &browser,
    )
    .await;
    assert!(!is_error(&resp), "visual save failed: {resp}");
    let saved = structured(&resp).clone();
    near(f(&saved["clip"], "x"), 0.0, "saved clip x");
    near(
        f(&saved["clip"], "y"),
        500.0,
        "saved clip y is page coordinate",
    );
    near(f(&saved["clip"], "w"), 200.0, "saved clip w");
    near(f(&saved["clip"], "h"), 120.0, "saved clip h");

    let baseline = std::fs::read(visual_dir.join("scrolled-target.png")).expect("baseline png");
    assert_eq!(&baseline[0..8], b"\x89PNG\r\n\x1a\n", "baseline is png");
    let png_w = u32::from_be_bytes(baseline[16..20].try_into().expect("ihdr width"));
    let png_h = u32::from_be_bytes(baseline[20..24].try_into().expect("ihdr height"));
    assert_eq!((png_w, png_h), (200, 120), "baseline png size");

    let resp = call(
        "layout",
        &json!({"selector": "#target", "includeOverlaps": false}),
        &browser,
    )
    .await;
    assert!(!is_error(&resp), "layout failed: {resp}");
    let el = structured(&resp)["elements"][0].clone();
    near(f(&el["rect"], "y"), 200.0, "layout rect y is viewport");
    near(
        f(&el["documentBox"], "y"),
        500.0,
        "layout documentBox y is page",
    );
    near(f(&el["box"], "y"), 200.0, "layout box y is viewport");

    let shot_path = dir.path().join("element.png");
    let resp = call(
        "screenshot",
        &json!({"element": "#target", "path": shot_path.to_string_lossy()}),
        &browser,
    )
    .await;
    assert!(!is_error(&resp), "screenshot failed: {resp}");
    let shot = structured(&resp).clone();
    near(f(&shot["clip"], "y"), 500.0, "screenshot clip y is page");
    assert!(shot_path.exists(), "screenshot png written");

    let resp = call(
        "evaluate",
        &json!({"expression": "document.getElementById('target').style.background = 'rgb(166, 36, 36)'"}),
        &browser,
    )
    .await;
    assert!(!is_error(&resp), "repaint failed: {resp}");

    let resp = call(
        "visual",
        &json!({"action": "compare", "name": "scrolled-target", "element": "#target"}),
        &browser,
    )
    .await;
    assert!(!is_error(&resp), "visual compare failed: {resp}");
    let changed = structured(&resp).clone();
    assert_eq!(
        changed["pixelsIdentical"], false,
        "repaint must differ: {changed}"
    );
    assert_eq!(
        changed["pass"], false,
        "repaint must fail tolerance: {changed}"
    );
    assert_eq!(
        changed["diffPixels"], 24000,
        "every target pixel changed: {changed}"
    );
    assert_eq!(
        changed["totalPixels"], 24000,
        "target pixel count: {changed}"
    );

    let resp = call(
        "visual",
        &json!({"action": "save", "name": "explicit-page", "clip": {"x": 0, "y": 500, "width": 200, "height": 120}}),
        &browser,
    )
    .await;
    assert!(!is_error(&resp), "explicit clip save failed: {resp}");

    let resp = call(
        "visual",
        &json!({"action": "compare", "name": "explicit-page", "element": "#target"}),
        &browser,
    )
    .await;
    assert!(!is_error(&resp), "explicit compare failed: {resp}");
    let explicit = structured(&resp).clone();
    assert_eq!(
        explicit["pixelsIdentical"], true,
        "element capture equals explicit page clip pixels: {explicit}"
    );
    assert_eq!(
        explicit["diffPixels"], 0,
        "element capture equals explicit page clip: {explicit}"
    );

    let resp = call(
        "visual",
        &json!({"action": "compare", "name": "scrolled-target", "element": "#target", "update": true}),
        &browser,
    )
    .await;
    assert!(!is_error(&resp), "visual update failed: {resp}");
    let updated = structured(&resp).clone();
    assert_eq!(
        updated["updated"], true,
        "update rewrites baseline: {updated}"
    );

    let resp = call(
        "visual",
        &json!({"action": "compare", "name": "scrolled-target", "element": "#target"}),
        &browser,
    )
    .await;
    assert!(!is_error(&resp), "visual clean compare failed: {resp}");
    let clean = structured(&resp).clone();
    assert_eq!(
        clean["pixelsIdentical"], true,
        "updated baseline identical: {clean}"
    );
    assert_eq!(clean["pass"], true, "updated baseline passes: {clean}");
    assert_eq!(
        clean["diffPixels"], 0,
        "updated baseline zero diff: {clean}"
    );
}
