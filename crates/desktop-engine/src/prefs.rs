//! Session-scoped agent preferences and memory for 0.12.0.
//! Local-only: no telemetry, no disk persistence, no upload path.

use serde_json::{Map, Value};
use std::sync::{LazyLock, Mutex};

static PREFS: LazyLock<Mutex<Prefs>> = LazyLock::new(|| Mutex::new(Prefs::default()));

#[derive(Default)]
struct Prefs {
    custom_instructions: String,
}

/// Custom instructions currently in force (empty string when unset).
pub fn custom_instructions() -> String {
    PREFS
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .custom_instructions
        .clone()
}

/// Set or clear custom instructions. Empty/whitespace clears.
pub fn set_instructions(text: Option<&str>) -> Value {
    let next = text.unwrap_or("").trim().to_string();
    let mut g = PREFS.lock().unwrap_or_else(|p| p.into_inner());
    g.custom_instructions = next;
    status_locked(&g)
}

/// Reset session memory (custom instructions only; pin and watch are separate seams).
pub fn reset_memory() -> Value {
    set_instructions(None)
}

pub fn status_value() -> Value {
    let g = PREFS.lock().unwrap_or_else(|p| p.into_inner());
    status_locked(&g)
}

fn status_locked(g: &Prefs) -> Value {
    let mut m = Map::new();
    m.insert(
        "customInstructions".to_string(),
        Value::Bool(!g.custom_instructions.is_empty()),
    );
    m.insert(
        "customInstructionsChars".to_string(),
        Value::from(g.custom_instructions.len() as u64),
    );
    Value::Object(m)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn custom_instructions_set_clear_and_reset() {
        let _ = reset_memory();
        assert_eq!(custom_instructions(), "");
        let v = set_instructions(Some("  Use Apple Mail for email.  "));
        assert_eq!(custom_instructions(), "Use Apple Mail for email.");
        assert_eq!(v["customInstructions"], Value::Bool(true));
        let _ = set_instructions(Some("   "));
        assert_eq!(custom_instructions(), "");
        let _ = set_instructions(Some("again"));
        let _ = reset_memory();
        assert_eq!(custom_instructions(), "");
    }
}
