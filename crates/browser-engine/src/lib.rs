#![recursion_limit = "256"]

pub fn verbose_logs() -> bool {
    static ON: std::sync::LazyLock<bool> = std::sync::LazyLock::new(|| {
        ["HAND_DEBUG", "HAND_VERBOSE"]
            .iter()
            .any(|k| std::env::var(k).is_ok_and(|v| v == "1" || v == "true"))
    });
    *ON
}

#[macro_export]
macro_rules! debug_eprintln {
    ($($arg:tt)*) => {
        if $crate::verbose_logs() { eprintln!($($arg)*); }
    };
}

#[macro_export]
macro_rules! err_eprintln {
    ($code:literal, $($arg:tt)*) => {
        eprintln!("[hand] {}: {}", $code, format!($($arg)*));
    };
}

mod assert;
mod audit;
mod browser;
mod capture;
mod clipboard;
pub mod contexts;
mod download;
mod fetch;
mod layout;
mod metrics;
mod net;
mod tools;
mod trace;
mod visual;

pub use browser::{
    backend_info, cdp_max_payload, host_display, obscura_posture_default, resolve_backend,
    resolve_launch_viewport, resolve_obscura_posture, system_ram_bytes, BackendChoice, Browser,
    EngineOwnership, LaunchOptions, LaunchViewport, ObscuraPosture,
};
pub use contexts::ContextRegistry;
pub use tools::{call, list};

pub fn chromium_path() -> Result<std::path::PathBuf, String> {
    browser::find_chromium()
}

pub fn typed_error(prose: &str, structured: serde_json::Value) -> serde_json::Value {
    tools::typed_envelope(prose, structured)
}

pub const UPSTREAM_PIN: &str = "59c6d77";
pub const UPSTREAM_VERSION: &str = "0.8.0";

fn provenance_from(info: &serde_json::Value) -> serde_json::Value {
    serde_json::json!({
        "engine": "gladius",
        "sourcePin": UPSTREAM_PIN,
        "version": UPSTREAM_VERSION,
        "available": true,
        "backend": info.get("backend").cloned().unwrap_or(serde_json::Value::Null),
        "toolCount": list().get("tools").and_then(|t| t.as_array()).map(|a| a.len()).unwrap_or(0),
    })
}

pub fn provenance() -> serde_json::Value {
    provenance_from(&backend_info())
}

pub fn engine_info() -> serde_json::Value {
    let backend = backend_info();
    let mut info = provenance_from(&backend);
    if let Some(obj) = info.as_object_mut() {
        // Carry every backend_info field through (caps, cdpUrl, and the
        // K34 effective values: payload ceiling, posture defaults,
        // derived viewport, system signals) — status must not drop
        // adapted values on the floor between the two shapes.
        if let Some(bobj) = backend.as_object() {
            for (k, v) in bobj {
                if k != "backend" {
                    obj.insert(k.clone(), v.clone());
                }
            }
        }
    }
    info
}
