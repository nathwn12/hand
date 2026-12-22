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
