//! Regression: the stored viewport is a browser-level preference, so
//! a popup opened after `viewport_set 800x600` must report
//! `innerWidth == 800` when evaluated through `eval_in_target`.
//!
//! Before the fix, `eval_in_target` evaluated popup sessions with no
//! `Emulation.setDeviceMetricsOverride` replay (and the
//! `Target.attachedToTarget` handler spawned none for page targets),
//! so the popup kept its native window size. The active-page control
//! assert below proves the override itself works, which makes the
//! popup assert the discriminating one.
//!
//! Backend is pinned to chromium: obscura ignores
//! `setDeviceMetricsOverride` for `innerWidth`, so on obscura both
//! asserts would fail for an unrelated engine reason. The launch-arg
//! backend wins over `HAND_BROWSER`/`GLADIUS_CDP_URL` in
//! `resolve_backend`; `GLADIUS_CDP_URL` is still removed like the
//! sibling live tests so no attach path can sneak in.

use std::time::{Duration, Instant};

use browser_engine::{call, Browser, LaunchOptions};
use serde_json::{json, Value};

static ONE_BROWSER: std::sync::LazyLock<tokio::sync::Mutex<()>> =
    std::sync::LazyLock::new(|| tokio::sync::Mutex::new(()));

fn is_error(resp: &Value) -> bool {
    resp.get("isError").and_then(|v| v.as_bool()) == Some(true)
}

#[test]
fn viewport_popup_replay_inner_width_matches_stored_viewport() {
    // Mirrors scrolled_element_visual: deep debug-build async chains
    // exceed the default 2MB test-thread stack at opt-level 0, so
    // run the body on an explicit 32MB stack thread.
    let handle = std::thread::Builder::new()
        .stack_size(32 * 1024 * 1024)
        .spawn(|| {
            let rt = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .expect("runtime");
            rt.block_on(viewport_popup_replay_body());
        })
        .expect("spawn test thread");
    if let Err(e) = handle.join() {
        std::panic::resume_unwind(e);
    }
}

async fn viewport_popup_replay_body() {
    let _serial = ONE_BROWSER.lock().await;
    std::env::remove_var("GLADIUS_CDP_URL");
    let browser = Browser::new();
    browser
        .launch_now_with(LaunchOptions {
            backend: Some("chromium".to_string()),
            ..Default::default()
        })
        .await
        .expect("owned chromium launch");

    browser
        .viewport_set(json!({
            "width": 800,
            "height": 600,
            "deviceScaleFactor": 1,
            "mobile": false
        }))
        .await
        .expect("viewport_set 800x600 on the active page");

    // Control: the override demonstrably sizes the active page.
    let (active_w, active_h, _) = browser
        .viewport_readback()
        .await
        .expect("active-page viewport read-back");
    assert_eq!(
        (active_w, active_h),
        (800, 600),
        "control: active page must report the stored viewport"
    );

    let tabs = browser.tabs_list().await.expect("tabs list before popup");
    let opener_id = tabs["tabs"]
        .as_array()
        .expect("tabs array")
        .iter()
        .find(|t| t["active"].as_bool() == Some(true))
        .and_then(|t| t["targetId"].as_str())
        .expect("active opener targetId")
        .to_string();

    let opened = call(
        "evaluate",
        &json!({"expression": "window.open('about:blank', '_blank'); 'opened'"}),
        &browser,
    )
    .await;
    assert!(!is_error(&opened), "window.open failed: {opened}");

    // The popup target appears asynchronously; poll the tab list
    // instead of assuming the open landed before the next call.
    let deadline = Instant::now() + Duration::from_secs(10);
    let popup_id = loop {
        let tabs = browser
            .tabs_list()
            .await
            .expect("tabs list while polling for popup");
        let found = tabs["tabs"]
            .as_array()
            .expect("tabs array")
            .iter()
            .filter_map(|t| t["targetId"].as_str())
            .find(|id| *id != opener_id)
            .map(str::to_string);
        if let Some(id) = found {
            break id;
        }
        assert!(
            Instant::now() < deadline,
            "popup target never appeared in tabs: {tabs}"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    };

    let popup_w = browser
        .eval_in_target(&popup_id, "window.innerWidth")
        .await
        .expect("eval_in_target innerWidth on popup");
    assert_eq!(
        popup_w.as_i64(),
        Some(800),
        "popup must inherit the stored viewport 800x600, got innerWidth {popup_w}"
    );

    let _ = browser.close().await;
}
