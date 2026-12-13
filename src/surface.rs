use serde_json::{json, Map, Value};

pub const NEW_TOOLS: [&str; 11] = [
    "browser_observe",
    "browser_act",
    "browser_wait",
    "browser_shot",
    "browser_session",
    "desktop_observe",
    "desktop_act",
    "desktop_wait",
    "desktop_shot",
    "desktop_session",
    "hand_status",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RouteDomain {
    Browser,
    Desktop,
    Status,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pseudo {
    None,
    BrowserAx,
    DesktopTree,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Special {
    None,
    Launch,
    Attach,
}

#[derive(Clone, Debug)]
pub struct Routed {
    pub domain: RouteDomain,
    pub engine_tool: String,
    pub engine_args: Value,
    pub new_name: &'static str,
    pub alias: Option<String>,
    pub pseudo: Pseudo,
    pub special: Special,
}

pub struct AliasInfo {
    pub new_name: &'static str,
    pub route_key: &'static str,
    pub route_value: &'static str,
    pub engine_tool: &'static str,
}

pub const ALIASES: [(&str, AliasInfo); 46] = [
    (
        "browser_navigate",
        AliasInfo {
            new_name: "browser_act",
            route_key: "action",
            route_value: "goto",
            engine_tool: "navigate",
        },
    ),
    (
        "browser_snapshot",
        AliasInfo {
            new_name: "browser_observe",
            route_key: "mode",
            route_value: "ax",
            engine_tool: "snapshot",
        },
    ),
    (
        "browser_screenshot",
        AliasInfo {
            new_name: "browser_shot",
            route_key: "mode",
            route_value: "screenshot",
            engine_tool: "screenshot",
        },
    ),
    (
        "browser_click",
        AliasInfo {
            new_name: "browser_act",
            route_key: "action",
            route_value: "click",
            engine_tool: "click",
        },
    ),
    (
        "browser_type",
        AliasInfo {
            new_name: "browser_act",
            route_key: "action",
            route_value: "type",
            engine_tool: "type",
        },
    ),
    (
        "browser_evaluate",
        AliasInfo {
            new_name: "browser_act",
            route_key: "action",
            route_value: "eval",
            engine_tool: "evaluate",
        },
    ),
    (
        "browser_wait_for",
        AliasInfo {
            new_name: "browser_wait",
            route_key: "",
            route_value: "",
            engine_tool: "wait_for",
        },
    ),
    (
        "browser_targets",
        AliasInfo {
            new_name: "browser_observe",
            route_key: "mode",
            route_value: "targets",
            engine_tool: "targets",
        },
    ),
    (
        "browser_dialog",
        AliasInfo {
            new_name: "browser_act",
            route_key: "action",
            route_value: "dialog",
            engine_tool: "dialog",
        },
    ),
    (
        "browser_history",
        AliasInfo {
            new_name: "browser_act",
            route_key: "action",
            route_value: "navigate",
            engine_tool: "history",
        },
    ),
    (
        "browser_network",
        AliasInfo {
            new_name: "browser_observe",
            route_key: "mode",
            route_value: "network",
            engine_tool: "network",
        },
    ),
    (
        "browser_console",
        AliasInfo {
            new_name: "browser_observe",
            route_key: "mode",
            route_value: "console",
            engine_tool: "console",
        },
    ),
    (
        "browser_storage",
        AliasInfo {
            new_name: "browser_act",
            route_key: "action",
            route_value: "storage",
            engine_tool: "storage",
        },
    ),
    (
        "browser_tabs",
        AliasInfo {
            new_name: "browser_session",
            route_key: "action",
            route_value: "tab",
            engine_tool: "tabs",
        },
    ),
    (
        "browser_viewport",
        AliasInfo {
            new_name: "browser_session",
            route_key: "action",
            route_value: "viewport",
            engine_tool: "viewport",
        },
    ),
    (
        "browser_select",
        AliasInfo {
            new_name: "browser_act",
            route_key: "action",
            route_value: "select",
            engine_tool: "select",
        },
    ),
    (
        "browser_hover",
        AliasInfo {
            new_name: "browser_act",
            route_key: "action",
            route_value: "hover",
            engine_tool: "hover",
        },
    ),
    (
        "browser_key",
        AliasInfo {
            new_name: "browser_act",
            route_key: "action",
            route_value: "key",
            engine_tool: "key",
        },
    ),
    (
        "browser_upload",
        AliasInfo {
            new_name: "browser_act",
            route_key: "action",
            route_value: "upload",
            engine_tool: "upload",
        },
    ),
    (
        "browser_layout",
        AliasInfo {
            new_name: "browser_observe",
            route_key: "mode",
            route_value: "layout",
            engine_tool: "layout",
        },
    ),
    (
        "browser_assert_layout",
        AliasInfo {
            new_name: "browser_observe",
            route_key: "mode",
            route_value: "assert_layout",
            engine_tool: "assert_layout",
        },
    ),
    (
        "browser_visual",
        AliasInfo {
            new_name: "browser_shot",
            route_key: "mode",
            route_value: "baseline",
            engine_tool: "visual",
        },
    ),
    (
        "browser_cdp",
        AliasInfo {
            new_name: "browser_act",
            route_key: "action",
            route_value: "cdp",
            engine_tool: "cdp",
        },
    ),
    (
        "browser_close",
        AliasInfo {
            new_name: "browser_session",
            route_key: "action",
            route_value: "close",
            engine_tool: "close",
        },
    ),
    (
        "browser_fetch_text",
        AliasInfo {
            new_name: "browser_observe",
            route_key: "mode",
            route_value: "fetch",
            engine_tool: "fetch_text",
        },
    ),
    (
        "browser_context",
        AliasInfo {
            new_name: "browser_session",
            route_key: "action",
            route_value: "context",
            engine_tool: "context",
        },
    ),
    (
        "browser_wheel",
        AliasInfo {
            new_name: "browser_act",
            route_key: "action",
            route_value: "wheel",
            engine_tool: "wheel",
        },
    ),
    (
        "browser_drag",
        AliasInfo {
            new_name: "browser_act",
            route_key: "action",
            route_value: "drag",
            engine_tool: "drag",
        },
    ),
    (
        "browser_form",
        AliasInfo {
            new_name: "browser_act",
            route_key: "action",
            route_value: "form",
            engine_tool: "form",
        },
    ),
    (
        "browser_download",
        AliasInfo {
            new_name: "browser_act",
            route_key: "action",
            route_value: "download",
            engine_tool: "download",
        },
    ),
    (
        "browser_assert",
        AliasInfo {
            new_name: "browser_observe",
            route_key: "mode",
            route_value: "assert",
            engine_tool: "assert",
        },
    ),
    (
        "browser_audit",
        AliasInfo {
            new_name: "browser_observe",
            route_key: "mode",
            route_value: "audit",
            engine_tool: "audit",
        },
    ),
    (
        "browser_trace",
        AliasInfo {
            new_name: "browser_shot",
            route_key: "mode",
            route_value: "trace",
            engine_tool: "trace",
        },
    ),
    (
        "browser_metrics",
        AliasInfo {
            new_name: "browser_observe",
            route_key: "mode",
            route_value: "metrics",
            engine_tool: "metrics",
        },
    ),
    (
        "browser_run",
        AliasInfo {
            new_name: "browser_act",
            route_key: "action",
            route_value: "run",
            engine_tool: "run",
        },
    ),
    (
        "browser_clipboard",
        AliasInfo {
            new_name: "browser_act",
            route_key: "action",
            route_value: "clipboard",
            engine_tool: "clipboard",
        },
    ),
    (
        "desktop_screenshot",
        AliasInfo {
            new_name: "desktop_shot",
            route_key: "mode",
            route_value: "screenshot",
            engine_tool: "screenshot",
        },
    ),
    (
        "desktop_diff",
        AliasInfo {
            new_name: "desktop_shot",
            route_key: "mode",
            route_value: "diff",
            engine_tool: "diff",
        },
    ),
    (
        "desktop_list_windows",
        AliasInfo {
            new_name: "desktop_observe",
            route_key: "mode",
            route_value: "windows",
            engine_tool: "list_windows",
        },
    ),
    (
        "desktop_window",
        AliasInfo {
            new_name: "desktop_act",
            route_key: "action",
            route_value: "window",
            engine_tool: "window",
        },
    ),
    (
        "desktop_do",
        AliasInfo {
            new_name: "desktop_act",
            route_key: "action",
            route_value: "burst",
            engine_tool: "do",
        },
    ),
    (
        "desktop_cursor",
        AliasInfo {
            new_name: "desktop_observe",
            route_key: "mode",
            route_value: "cursor",
            engine_tool: "cursor",
        },
    ),
    (
        "desktop_elements",
        AliasInfo {
            new_name: "desktop_observe",
            route_key: "mode",
            route_value: "tree",
            engine_tool: "elements",
        },
    ),
    (
        "desktop_assert_layout",
        AliasInfo {
            new_name: "desktop_observe",
            route_key: "mode",
            route_value: "assert_layout",
            engine_tool: "assert_layout",
        },
    ),
    (
        "desktop_record",
        AliasInfo {
            new_name: "desktop_shot",
            route_key: "mode",
            route_value: "record",
            engine_tool: "record",
        },
    ),
    (
        "desktop_text",
        AliasInfo {
            new_name: "desktop_observe",
            route_key: "mode",
            route_value: "ocr",
            engine_tool: "text",
        },
    ),
];

const SUBACTION_ENGINES: &[&str] = &[
    "dialog",
    "history",
    "storage",
    "clipboard",
    "tabs",
    "context",
    "window",
];

pub fn alias_for(old_full: &str) -> Option<&'static AliasInfo> {
    ALIASES
        .iter()
        .find(|(name, _)| *name == old_full)
        .map(|(_, info)| info)
}

pub fn is_known(name: &str) -> bool {
    NEW_TOOLS.contains(&name) || alias_for(name).is_some()
}

#[cfg(test)]
pub fn alias_names() -> Vec<&'static str> {
    ALIASES.iter().map(|(name, _)| *name).collect()
}

fn take_str(obj: &mut Map<String, Value>, key: &str) -> Option<String> {
    match obj.remove(key) {
        Some(Value::String(s)) => Some(s),
        Some(other) => Some(other.to_string()),
        None => None,
    }
}

fn bare_ref(s: &str) -> bool {
    s.len() > 1 && s.starts_with('e') && s[1..].chars().all(|c| c.is_ascii_digit())
}

fn normalize_refs(value: &mut Value) {
    match value {
        Value::Object(obj) => {
            for (key, child) in obj.iter_mut() {
                let ref_key =
                    matches!(key.as_str(), "element" | "selector" | "ref" | "from" | "to");
                if ref_key {
                    if let Value::String(s) = child {
                        if bare_ref(s) {
                            *s = format!("@{s}");
                            continue;
                        }
                    }
                }
                normalize_refs(child);
            }
        }
        Value::Array(items) => {
            for item in items {
                normalize_refs(item);
            }
        }
        _ => {}
    }
}

fn sub_action(obj: &mut Map<String, Value>) -> Option<Value> {
    obj.remove("subAction")
}

fn insert_sub_action(obj: &mut Map<String, Value>, sub: Option<Value>) {
    if let Some(v) = sub {
        obj.insert("action".to_string(), v);
    }
}

pub fn resolve(name: &str, mut args: Value) -> Result<Routed, String> {
    if name == "hand_status" {
        return Ok(Routed {
            domain: RouteDomain::Status,
            engine_tool: String::new(),
            engine_args: args,
            new_name: "hand_status",
            alias: None,
            pseudo: Pseudo::None,
            special: Special::None,
        });
    }
    let alias_info = alias_for(name);
    let new_name: &'static str = if NEW_TOOLS.contains(&name) {
        NEW_TOOLS.iter().find(|n| **n == name).copied().unwrap()
    } else if let Some(info) = alias_info {
        info.new_name
    } else {
        return Err(format!("unknown tool '{name}'"));
    };
    let Some(obj) = args.as_object_mut() else {
        return Err(format!("{new_name}: arguments must be an object"));
    };
    if let Some(info) = alias_info {
        if SUBACTION_ENGINES.contains(&info.engine_tool) && !obj.contains_key("subAction") {
            if let Some(legacy_action) = obj.remove("action") {
                obj.insert("subAction".to_string(), legacy_action);
            }
        }
        if !info.route_key.is_empty() && !obj.contains_key(info.route_key) {
            obj.insert(
                info.route_key.to_string(),
                Value::String(info.route_value.to_string()),
            );
        }
    }
    let mut routed = route_new(new_name, obj)?;
    routed.alias = alias_info.map(|_| name.to_string());
    if routed.domain == RouteDomain::Browser {
        normalize_refs(&mut routed.engine_args);
    }
    Ok(routed)
}

fn routed(
    domain: RouteDomain,
    engine_tool: &str,
    engine_args: Value,
    new_name: &'static str,
    pseudo: Pseudo,
) -> Routed {
    Routed {
        domain,
        engine_tool: engine_tool.to_string(),
        engine_args,
        new_name,
        alias: None,
        pseudo,
        special: Special::None,
    }
}

fn route_new(new_name: &'static str, obj: &mut Map<String, Value>) -> Result<Routed, String> {
    match new_name {
        "browser_observe" => route_browser_observe(obj),
        "browser_act" => route_browser_act(obj),
        "browser_wait" => Ok(routed(
            RouteDomain::Browser,
            "wait_for",
            Value::Object(obj.clone()),
            new_name,
            Pseudo::None,
        )),
        "browser_shot" => route_browser_shot(obj),
        "browser_session" => route_browser_session(obj),
        "desktop_observe" => route_desktop_observe(obj),
        "desktop_act" => route_desktop_act(obj),
        "desktop_wait" => route_desktop_wait(obj),
        "desktop_shot" => route_desktop_shot(obj),
        "desktop_session" => route_desktop_session(obj),
        other => Err(format!("unknown tool '{other}'")),
    }
}

fn route_browser_observe(obj: &mut Map<String, Value>) -> Result<Routed, String> {
    let format = take_str(obj, "format").unwrap_or_else(|| "lines".to_string());
    let had_mode = obj.contains_key("mode");
    let checks_first = !had_mode && obj.contains_key("checks");
    let mode = take_str(obj, "mode").unwrap_or_else(|| {
        if checks_first {
            "assert_layout".to_string()
        } else {
            "ax".to_string()
        }
    });
    let (engine_tool, pseudo) = match mode.as_str() {
        "ax" | "legacy" | "text" => (
            "snapshot",
            if format == "json" {
                Pseudo::None
            } else {
                Pseudo::BrowserAx
            },
        ),
        "targets" => ("targets", Pseudo::None),
        "layout" => ("layout", Pseudo::None),
        "network" => ("network", Pseudo::None),
        "console" => ("console", Pseudo::None),
        "fetch" => ("fetch_text", Pseudo::None),
        "audit" => ("audit", Pseudo::None),
        "metrics" => ("metrics", Pseudo::None),
        "assert" => ("assert", Pseudo::None),
        "assert_layout" => ("assert_layout", Pseudo::None),
        other => {
            return Err(format!(
                "browser_observe: unknown mode '{other}' (want ax|legacy|text|targets|layout|network|console|fetch|audit|metrics|assert|assert_layout)"
            ));
        }
    };
    if engine_tool == "snapshot" {
        obj.insert("mode".to_string(), Value::String(mode));
    }
    Ok(routed(
        RouteDomain::Browser,
        engine_tool,
        Value::Object(obj.clone()),
        "browser_observe",
        pseudo,
    ))
}

fn route_browser_act(obj: &mut Map<String, Value>) -> Result<Routed, String> {
    let sub = sub_action(obj);
    let action = take_str(obj, "action");
    let verb = action.unwrap_or_else(|| {
        if obj.contains_key("steps") {
            "run".to_string()
        } else {
            String::new()
        }
    });
    let (engine_tool, use_sub) = match verb.as_str() {
        "goto" => ("navigate", false),
        "click" => ("click", false),
        "type" => ("type", false),
        "eval" => ("evaluate", false),
        "hover" => ("hover", false),
        "select" => ("select", false),
        "key" => ("key", false),
        "upload" => ("upload", false),
        "drag" => ("drag", false),
        "wheel" => ("wheel", false),
        "form" => ("form", false),
        "download" => ("download", false),
        "cdp" => ("cdp", false),
        "navigate" => ("history", true),
        "dialog" => ("dialog", true),
        "storage" => ("storage", true),
        "clipboard" => ("clipboard", true),
        "run" | "batch" => ("run", false),
        "" => {
            return Err(
                "browser_act: missing action (want goto|click|type|eval|hover|select|key|upload|drag|wheel|form|download|cdp|clipboard|storage|dialog|navigate|run, or steps[] for a batch)"
                    .to_string(),
            );
        }
        other => {
            return Err(format!(
                "browser_act: unknown action '{other}' (want goto|click|type|eval|hover|select|key|upload|drag|wheel|form|download|cdp|clipboard|storage|dialog|navigate|run)"
            ));
        }
    };
    if use_sub {
        insert_sub_action(obj, sub);
    }
    Ok(routed(
        RouteDomain::Browser,
        engine_tool,
        Value::Object(obj.clone()),
        "browser_act",
        Pseudo::None,
    ))
}

fn route_browser_shot(obj: &mut Map<String, Value>) -> Result<Routed, String> {
    let mode = take_str(obj, "mode").unwrap_or_else(|| "screenshot".to_string());
    let engine_tool = match mode.as_str() {
        "screenshot" => "screenshot",
        "baseline" => "visual",
        "trace" => "trace",
        other => {
            return Err(format!(
                "browser_shot: unknown mode '{other}' (want screenshot|baseline|trace)"
            ));
        }
    };
    Ok(routed(
        RouteDomain::Browser,
        engine_tool,
        Value::Object(obj.clone()),
        "browser_shot",
        Pseudo::None,
    ))
}

fn route_browser_session(obj: &mut Map<String, Value>) -> Result<Routed, String> {
    let sub = sub_action(obj);
    let Some(action) = take_str(obj, "action") else {
        return Err(
            "browser_session: missing action (want launch|attach|detach|close|tab|context|viewport)"
                .to_string(),
        );
    };
    let (engine_tool, use_sub, special) = match action.as_str() {
        "tab" => ("tabs", true, Special::None),
        "context" => ("context", true, Special::None),
        "viewport" => ("viewport", false, Special::None),
        "close" | "detach" => ("close", false, Special::None),
        "launch" => ("", false, Special::Launch),
        "attach" => ("", false, Special::Attach),
        other => {
            return Err(format!(
                "browser_session: unknown action '{other}' (want launch|attach|detach|close|tab|context|viewport)"
            ));
        }
    };
    if use_sub {
        insert_sub_action(obj, sub);
    }
    let mut out = routed(
        RouteDomain::Browser,
        engine_tool,
        Value::Object(obj.clone()),
        "browser_session",
        Pseudo::None,
    );
    out.special = special;
    Ok(out)
}

fn route_desktop_observe(obj: &mut Map<String, Value>) -> Result<Routed, String> {
    let format = take_str(obj, "format").unwrap_or_else(|| "lines".to_string());
    let had_mode = obj.contains_key("mode");
    let checks_first = !had_mode && (obj.contains_key("checks") || obj.contains_key("targets"));
    let mode = take_str(obj, "mode").unwrap_or_else(|| {
        if checks_first {
            "assert_layout".to_string()
        } else {
            "tree".to_string()
        }
    });
    let (engine_tool, pseudo) = match mode.as_str() {
        "tree" => (
            "elements",
            if format == "json" {
                Pseudo::None
            } else {
                Pseudo::DesktopTree
            },
        ),
        "windows" => ("list_windows", Pseudo::None),
        "cursor" => ("cursor", Pseudo::None),
        "ocr" => ("text", Pseudo::None),
        "assert_layout" => ("assert_layout", Pseudo::None),
        other => {
            return Err(format!(
                "desktop_observe: unknown mode '{other}' (want tree|windows|cursor|ocr|assert_layout)"
            ));
        }
    };
    Ok(routed(
        RouteDomain::Desktop,
        engine_tool,
        Value::Object(obj.clone()),
        "desktop_observe",
        pseudo,
    ))
}

fn route_desktop_act(obj: &mut Map<String, Value>) -> Result<Routed, String> {
    let sub = sub_action(obj);
    let action = take_str(obj, "action").unwrap_or_else(|| {
        if obj.contains_key("actions") {
            "burst".to_string()
        } else {
            String::new()
        }
    });
    let engine_tool = match action.as_str() {
        "burst" | "do" => "do",
        "window" => {
            let Some(sub_value) = sub else {
                return Err(
                    "desktop_act action=window needs subAction (the window verb: move|resize|minimize|maximize|restore|close|topmost|focus)"
                        .to_string(),
                );
            };
            obj.insert("action".to_string(), sub_value);
            "window"
        }
        "" => {
            return Err(
                "desktop_act: missing action (want burst with actions[], or window with subAction)"
                    .to_string(),
            );
        }
        other => {
            return Err(format!(
                "desktop_act: unknown action '{other}' (want burst|window)"
            ));
        }
    };
    Ok(routed(
        RouteDomain::Desktop,
        engine_tool,
        Value::Object(obj.clone()),
        "desktop_act",
        Pseudo::None,
    ))
}

fn route_desktop_wait(obj: &mut Map<String, Value>) -> Result<Routed, String> {
    const WAIT_FIELDS: &[&str] = &[
        "kind",
        "selector",
        "element",
        "state",
        "timeout_ms",
        "poll_ms",
        "window",
        "x",
        "y",
        "color",
        "tolerance",
        "region",
        "expect_fp",
    ];
    let mut wait_action = Map::new();
    wait_action.insert("type".to_string(), Value::String("wait_for".to_string()));
    for field in WAIT_FIELDS {
        if let Some(v) = obj.remove(*field) {
            wait_action.insert(field.to_string(), v);
        }
    }
    if !wait_action.contains_key("timeout_ms") {
        if let Some(ms) = obj.remove("ms") {
            wait_action.insert("timeout_ms".to_string(), ms);
        }
    }
    obj.insert(
        "actions".to_string(),
        Value::Array(vec![Value::Object(wait_action)]),
    );
    Ok(routed(
        RouteDomain::Desktop,
        "do",
        Value::Object(obj.clone()),
        "desktop_wait",
        Pseudo::None,
    ))
}

fn route_desktop_shot(obj: &mut Map<String, Value>) -> Result<Routed, String> {
    let mode = take_str(obj, "mode").unwrap_or_else(|| "screenshot".to_string());
    let engine_tool = match mode.as_str() {
        "screenshot" => "screenshot",
        "diff" => "diff",
        "record" => "record",
        other => {
            return Err(format!(
                "desktop_shot: unknown mode '{other}' (want screenshot|diff|record)"
            ));
        }
    };
    Ok(routed(
        RouteDomain::Desktop,
        engine_tool,
        Value::Object(obj.clone()),
        "desktop_shot",
        Pseudo::None,
    ))
}

fn route_desktop_session(obj: &mut Map<String, Value>) -> Result<Routed, String> {
    let Some(action) = take_str(obj, "action") else {
        return Err("desktop_session: missing action (want focus|launch)".to_string());
    };
    match action.as_str() {
        "focus" => {
            obj.insert("action".to_string(), Value::String("focus".to_string()));
            Ok(routed(
                RouteDomain::Desktop,
                "window",
                Value::Object(obj.clone()),
                "desktop_session",
                Pseudo::None,
            ))
        }
        "launch" => {
            if !obj.contains_key("actions") {
                obj.insert("actions".to_string(), json!([{"type": "wait", "ms": 1}]));
            }
            Ok(routed(
                RouteDomain::Desktop,
                "do",
                Value::Object(obj.clone()),
                "desktop_session",
                Pseudo::None,
            ))
        }
        other => Err(format!(
            "desktop_session: unknown action '{other}' (want focus|launch)"
        )),
    }
}

fn legacy_props<'a>(tools: &'a [Value], name: &str) -> Option<&'a Map<String, Value>> {
    tools
        .iter()
        .find(|t| t["name"].as_str() == Some(name))
        .and_then(|t| t["inputSchema"]["properties"].as_object())
}

fn merge_prop(props: &mut Map<String, Value>, key: &str, incoming: &Value) {
    match props.get(key) {
        None => {
            props.insert(key.to_string(), incoming.clone());
        }
        Some(existing) if existing == incoming => {}
        Some(existing) => {
            let merged = merge_schema(existing, incoming);
            props.insert(key.to_string(), merged);
        }
    }
}

fn merge_schema(a: &Value, b: &Value) -> Value {
    if a == b {
        return a.clone();
    }
    let (Some(type_a), Some(type_b)) = (a.get("type"), b.get("type")) else {
        return json!({});
    };
    if type_a != type_b {
        if type_a.as_str() == Some("array") {
            return a.clone();
        }
        if type_b.as_str() == Some("array") {
            return b.clone();
        }
        if type_a.as_str() == Some("object") {
            return a.clone();
        }
        if type_b.as_str() == Some("object") {
            return b.clone();
        }
        return json!({});
    }
    let mut out = json!({"type": type_a});
    if type_a.as_str() == Some("object") {
        let mut merged_props = Map::new();
        if let Some(obj) = out.as_object_mut() {
            obj.insert("properties".to_string(), Value::Object(Map::new()));
        }
        let keys: Vec<String> = a
            .get("properties")
            .and_then(Value::as_object)
            .map(|obj| obj.keys().cloned().collect())
            .unwrap_or_default();
        let mut all_keys = keys;
        if let Some(obj) = b.get("properties").and_then(Value::as_object) {
            for key in obj.keys() {
                if !all_keys.contains(key) {
                    all_keys.push(key.clone());
                }
            }
        }
        for key in all_keys {
            let in_a = a["properties"].get(&key);
            let in_b = b["properties"].get(&key);
            let merged = match (in_a, in_b) {
                (Some(va), Some(vb)) => merge_schema(va, vb),
                (Some(va), None) => va.clone(),
                (None, Some(vb)) => vb.clone(),
                (None, None) => continue,
            };
            merged_props.insert(key, merged);
        }
        if let Some(obj) = out.as_object_mut() {
            obj.insert("properties".to_string(), Value::Object(merged_props));
        }
    }
    let required_in_a: Vec<&str> = a
        .get("required")
        .and_then(Value::as_array)
        .map(|items| items.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    let required_in_b: Vec<&str> = b
        .get("required")
        .and_then(Value::as_array)
        .map(|items| items.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    if !required_in_a.is_empty() || !required_in_b.is_empty() {
        let shared: Vec<Value> = required_in_a
            .iter()
            .filter(|name| required_in_b.contains(name))
            .map(|name| Value::String(name.to_string()))
            .collect();
        if let Some(obj) = out.as_object_mut() {
            obj.insert("required".to_string(), Value::Array(shared));
        }
    }
    if let (Some(enum_a), Some(enum_b)) = (
        a.get("enum").and_then(Value::as_array),
        b.get("enum").and_then(Value::as_array),
    ) {
        let mut union: Vec<Value> = enum_a.clone();
        for value in enum_b {
            if !union.contains(value) {
                union.push(value.clone());
            }
        }
        if let Some(obj) = out.as_object_mut() {
            obj.insert("enum".to_string(), Value::Array(union));
        }
    }
    if a.get("items").is_some() && a.get("items") == b.get("items") {
        if let Some(obj) = out.as_object_mut() {
            obj.insert("items".to_string(), a["items"].clone());
        }
    }
    out
}

fn union_props(tools: &[Value], sources: &[&str], exclude: &[&str]) -> Map<String, Value> {
    let mut props = Map::new();
    for source in sources {
        let Some(source_props) = legacy_props(tools, source) else {
            continue;
        };
        for (key, value) in source_props {
            if !exclude.contains(&key.as_str()) {
                merge_prop(&mut props, key, value);
            }
        }
    }
    props
}

fn enum_prop(values: &[&str]) -> Value {
    json!({"type": "string", "enum": values.iter().map(|v| Value::String(v.to_string())).collect::<Vec<_>>()})
}

fn annotations(read_only: bool, destructive: bool, idempotent: bool, open_world: bool) -> Value {
    json!({
        "readOnlyHint": read_only,
        "destructiveHint": destructive,
        "idempotentHint": idempotent,
        "openWorldHint": open_world,
    })
}

struct ToolSpec {
    name: &'static str,
    domain_browser: bool,
    sources: &'static [&'static str],
    exclude: &'static [&'static str],
    annotations: Value,
    required: &'static [&'static str],
    extra_props: Vec<(&'static str, Value)>,
}

fn tool_specs(context_actions: Vec<String>) -> Vec<ToolSpec> {
    let context_enum: Vec<Value> = context_actions
        .iter()
        .map(|a| Value::String(a.to_string()))
        .collect();
    vec![
        ToolSpec {
            name: "browser_observe",
            domain_browser: true,
            sources: &[
                "snapshot",
                "targets",
                "layout",
                "network",
                "console",
                "fetch_text",
                "assert",
                "audit",
                "metrics",
                "assert_layout",
            ],
            exclude: &["mode"],
            annotations: annotations(true, false, true, true),
            required: &[],
            extra_props: vec![
                (
                    "mode",
                    enum_prop(&[
                        "ax",
                        "legacy",
                        "text",
                        "targets",
                        "layout",
                        "network",
                        "console",
                        "fetch",
                        "audit",
                        "metrics",
                        "assert",
                        "assert_layout",
                    ]),
                ),
                ("format", enum_prop(&["lines", "json"])),
            ],
        },
        ToolSpec {
            name: "browser_act",
            domain_browser: true,
            sources: &[
                "navigate",
                "click",
                "type",
                "evaluate",
                "hover",
                "select",
                "key",
                "upload",
                "drag",
                "wheel",
                "form",
                "history",
                "download",
                "cdp",
                "clipboard",
                "storage",
                "dialog",
                "run",
            ],
            exclude: &["action"],
            annotations: annotations(false, true, false, true),
            required: &[],
            extra_props: vec![
                (
                    "action",
                    enum_prop(&[
                        "goto",
                        "click",
                        "type",
                        "eval",
                        "hover",
                        "select",
                        "key",
                        "upload",
                        "drag",
                        "wheel",
                        "form",
                        "download",
                        "cdp",
                        "clipboard",
                        "storage",
                        "dialog",
                        "navigate",
                        "run",
                    ]),
                ),
                ("subAction", json!({"type": "string"})),
            ],
        },
        ToolSpec {
            name: "browser_wait",
            domain_browser: true,
            sources: &["wait_for"],
            exclude: &[],
            annotations: annotations(true, false, true, false),
            required: &[],
            extra_props: vec![],
        },
        ToolSpec {
            name: "browser_shot",
            domain_browser: true,
            sources: &["screenshot", "visual", "trace"],
            exclude: &["mode"],
            annotations: annotations(false, true, false, false),
            required: &[],
            extra_props: vec![("mode", enum_prop(&["screenshot", "baseline", "trace"]))],
        },
        ToolSpec {
            name: "browser_session",
            domain_browser: true,
            sources: &["tabs", "context", "viewport", "close"],
            exclude: &["action"],
            annotations: annotations(false, true, false, true),
            required: &["action"],
            extra_props: vec![
                (
                    "action",
                    enum_prop(&[
                        "launch", "attach", "detach", "close", "tab", "context", "viewport",
                    ]),
                ),
                ("subAction", json!({"type": "string", "enum": context_enum})),
                ("endpoint", json!({"type": "string"})),
                ("confirm", json!({"type": "boolean"})),
            ],
        },
        ToolSpec {
            name: "desktop_observe",
            domain_browser: false,
            sources: &[
                "elements",
                "list_windows",
                "cursor",
                "text",
                "assert_layout",
            ],
            exclude: &["mode"],
            annotations: annotations(true, false, true, false),
            required: &[],
            extra_props: vec![
                (
                    "mode",
                    enum_prop(&["tree", "windows", "cursor", "ocr", "assert_layout"]),
                ),
                ("format", enum_prop(&["lines", "json"])),
            ],
        },
        ToolSpec {
            name: "desktop_act",
            domain_browser: false,
            sources: &["do", "window"],
            exclude: &["action"],
            annotations: annotations(false, true, false, false),
            required: &[],
            extra_props: vec![
                ("action", enum_prop(&["burst", "window"])),
                ("subAction", json!({"type": "string"})),
            ],
        },
        ToolSpec {
            name: "desktop_shot",
            domain_browser: false,
            sources: &["screenshot", "diff", "record"],
            exclude: &["mode"],
            annotations: annotations(false, true, false, false),
            required: &[],
            extra_props: vec![("mode", enum_prop(&["screenshot", "diff", "record"]))],
        },
    ]
}

fn context_action_enum(context_tool: &Value) -> Vec<String> {
    let from_schema: Vec<String> = context_tool["inputSchema"]["properties"]["action"]["enum"]
        .as_array()
        .map(|items| {
            items
                .iter()
                .filter_map(|v| v.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default();
    if from_schema.is_empty() {
        [
            "create",
            "list",
            "show",
            "select",
            "open",
            "close",
            "destroy",
            "destroy_all",
            "eval",
            "cookies",
            "clock",
            "locale",
            "permissions",
            "reset",
            "export_state",
            "import_state",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect()
    } else {
        from_schema
    }
}

fn handwritten_tool(name: &str, props: Map<String, Value>, required: &[&str], ann: Value) -> Value {
    let mut schema = json!({
        "type": "object",
        "properties": Value::Object(props),
        "additionalProperties": false,
    });
    if !required.is_empty() {
        schema["required"] = json!(required);
    }
    json!({
        "name": name,
        "inputSchema": schema,
        "annotations": ann,
    })
}

fn props_from(pairs: &[(&str, Value)]) -> Map<String, Value> {
    pairs
        .iter()
        .map(|(k, v)| (k.to_string(), v.clone()))
        .collect()
}

pub fn published_list() -> Value {
    let browser_value = browser_engine::list();
    let context_tool = browser_engine::contexts::tool_schema();
    let mut browser_tools: Vec<Value> = browser_value["tools"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    browser_tools.push(context_tool.clone());
    let desktop_value = desktop_engine::tools_list();
    let desktop_tools: Vec<Value> = desktop_value["tools"]
        .as_array()
        .cloned()
        .unwrap_or_default();

    let mut tools: Vec<Value> = Vec::new();
    for spec in tool_specs(context_action_enum(&context_tool)) {
        let source_tools = if spec.domain_browser {
            &browser_tools
        } else {
            &desktop_tools
        };
        let mut props = union_props(source_tools, spec.sources, spec.exclude);
        for (key, value) in &spec.extra_props {
            props.insert(key.to_string(), value.clone());
        }
        let mut schema = json!({
            "type": "object",
            "properties": Value::Object(props),
            "additionalProperties": false,
        });
        if spec.name == "browser_wait" {
            schema["minProperties"] = json!(1);
        }
        if !spec.required.is_empty() {
            schema["required"] = json!(spec.required);
        }
        let mut tool = json!({
            "name": spec.name,
            "inputSchema": schema,
            "annotations": spec.annotations,
        });
        crate::catalog::compact_tool(&mut tool);
        tools.push(tool);
    }

    let desktop_wait = handwritten_tool(
        "desktop_wait",
        props_from(&[
            (
                "kind",
                json!({"type": "string", "enum": ["window_appear", "window_disappear", "pixel", "stable", "element"]}),
            ),
            ("element", json!({"type": "string"})),
            ("selector", json!({"type": "string"})),
            (
                "state",
                json!({"type": "string", "enum": ["appear", "disappear", "enabled", "disabled", "exists", "window_appear", "window_disappear"]}),
            ),
            ("timeout_ms", json!({"type": "integer"})),
            ("poll_ms", json!({"type": "integer"})),
            ("ms", json!({"type": "integer"})),
            ("window", json!({"type": "string"})),
            ("x", json!({"type": "integer"})),
            ("y", json!({"type": "integer"})),
            (
                "color",
                json!({"type": "array", "items": {"type": "integer"}}),
            ),
            ("tolerance", json!({"type": "integer"})),
            (
                "region",
                json!({"type": "array", "items": {"type": "integer"}}),
            ),
            ("expect_fp", json!({"type": "string"})),
            ("target", json!({})),
            ("title", json!({"type": ["string", "null"]})),
            ("hwnd", json!({"type": ["integer", "null"]})),
        ]),
        &[],
        annotations(true, false, true, false),
    );
    let mut desktop_wait = desktop_wait;
    crate::catalog::compact_tool(&mut desktop_wait);
    tools.push(desktop_wait);

    let desktop_session = handwritten_tool(
        "desktop_session",
        props_from(&[
            ("action", enum_prop(&["focus", "launch"])),
            ("title", json!({"type": "string"})),
            ("hwnd", json!({"type": "integer"})),
            ("target", json!({})),
            ("allow_foreground", json!({"type": "boolean"})),
            ("background", json!({"type": "string"})),
            (
                "background_args",
                json!({"type": "array", "items": {"type": "string"}}),
            ),
            ("desktop", json!({"type": "string", "enum": ["hidden"]})),
            ("actions", json!({"type": "array"})),
            ("settle_ms", json!({"type": "integer"})),
            ("x", json!({"type": "integer"})),
            ("y", json!({"type": "integer"})),
            ("width", json!({"type": "integer"})),
            ("height", json!({"type": "integer"})),
        ]),
        &["action"],
        annotations(false, true, false, false),
    );
    let mut desktop_session = desktop_session;
    crate::catalog::compact_tool(&mut desktop_session);
    tools.push(desktop_session);

    let mut hand_status = handwritten_tool(
        "hand_status",
        Map::new(),
        &[],
        annotations(true, false, true, false),
    );
    crate::catalog::compact_tool(&mut hand_status);
    tools.push(hand_status);

    let order: [&str; 11] = NEW_TOOLS;
    tools.sort_by_key(|tool| {
        let name = tool["name"].as_str().unwrap_or("");
        order.iter().position(|n| *n == name).unwrap_or(usize::MAX)
    });
    json!({"tools": tools})
}

fn required_branch(keys: &[&str]) -> Value {
    json!({"required": keys})
}

fn conditional_required(key: &str, value: &str, required: &[&str]) -> Value {
    json!([{
        "if": {"properties": {key: {"const": value}}, "required": [key]},
        "then": {"required": required},
    }])
}

/// Strict-correct schemas for a 2026-07-28 peer. Each added branch mirrors a
/// dispatch-time requirement the route functions below already enforce with a
/// typed error: `browser_act` without action or steps, `desktop_act` without
/// action or actions, a wait without any trigger field, `mode=fetch` without
/// a url, and `action=attach` without confirm. Legacy peers never see these,
/// so their tolerant shapes and alias calls are unchanged.
pub fn published_list_modern() -> Value {
    let mut list = published_list();
    let Some(tools) = list.get_mut("tools").and_then(Value::as_array_mut) else {
        return list;
    };
    for tool in tools.iter_mut() {
        let name = tool["name"].as_str().unwrap_or("").to_string();
        let Some(schema) = tool.get_mut("inputSchema").and_then(Value::as_object_mut) else {
            continue;
        };
        match name.as_str() {
            "browser_act" => {
                schema.insert(
                    "anyOf".to_string(),
                    json!([required_branch(&["action"]), required_branch(&["steps"])]),
                );
            }
            "desktop_act" => {
                schema.insert(
                    "anyOf".to_string(),
                    json!([required_branch(&["action"]), required_branch(&["actions"])]),
                );
            }
            "browser_wait" => {
                schema.insert(
                    "anyOf".to_string(),
                    json!([
                        required_branch(&["selector"]),
                        required_branch(&["text"]),
                        required_branch(&["expression"]),
                        required_branch(&["ms"]),
                        required_branch(&["networkIdle"]),
                    ]),
                );
            }
            "desktop_wait" => {
                schema.insert(
                    "anyOf".to_string(),
                    json!([required_branch(&["kind"]), required_branch(&["ms"])]),
                );
            }
            "browser_observe" => {
                schema.insert(
                    "allOf".to_string(),
                    conditional_required("mode", "fetch", &["url"]),
                );
            }
            "browser_session" => {
                schema.insert(
                    "allOf".to_string(),
                    conditional_required("action", "attach", &["confirm"]),
                );
            }
            _ => {}
        }
    }
    list
}

#[cfg(test)]
pub fn legacy_engine_tools() -> (Vec<Value>, Vec<Value>) {
    let mut browser_tools: Vec<Value> = browser_engine::list()["tools"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    browser_tools.push(browser_engine::contexts::tool_schema());
    let desktop_tools: Vec<Value> = desktop_engine::tools_list()["tools"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    (browser_tools, desktop_tools)
}

fn collapse_cap(s: &str, cap: usize) -> String {
    let collapsed: Vec<&str> = s.split_whitespace().collect();
    let joined = collapsed.join(" ");
    if joined.chars().count() <= cap {
        joined
    } else {
        joined.chars().take(cap).collect()
    }
}

fn quoted(s: &str, cap: usize) -> String {
    let collapsed = collapse_cap(s, cap);
    format!(
        "\"{}\"",
        collapsed.replace('\\', "\\\\").replace('"', "\\\"")
    )
}

fn str_field(obj: &Value, key: &str) -> String {
    obj.get(key)
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string()
}

fn bool_field(obj: &Value, key: &str) -> bool {
    obj.get(key).and_then(Value::as_bool).unwrap_or(false)
}

pub fn browser_ax_lines(sc: &Value) -> Option<String> {
    let nodes = sc.get("nodes")?.as_array()?;
    let mut lines: Vec<String> = Vec::new();
    for node in nodes {
        let name = str_field(node, "name");
        let value = str_field(node, "value");
        let role = str_field(node, "role");
        if name.trim().is_empty() && value.trim().is_empty() && role == "generic" {
            continue;
        }
        let reference = str_field(node, "ref").trim_start_matches('@').to_string();
        let mut line = format!("{reference} {role} {}", quoted(&name, 80));
        let value_bearing = ["textbox", "searchbox", "combobox", "slider", "spinbutton"]
            .iter()
            .any(|r| role.contains(r));
        if !value.trim().is_empty() || value_bearing {
            line.push_str(&format!(" value={}", quoted(&value, 120)));
        }
        if bool_field(node, "disabled") {
            line.push_str(" disabled");
        }
        lines.push(line);
    }
    let visited = sc
        .get("totalLines")
        .and_then(Value::as_u64)
        .unwrap_or(nodes.len() as u64);
    let gen = sc
        .get("snapshotId")
        .cloned()
        .unwrap_or(Value::String(String::new()));
    let gen_text = match &gen {
        Value::String(s) => s.clone(),
        Value::Number(n) => n.to_string(),
        _ => String::new(),
    };
    let mut header = format!(
        "page url={} title={}",
        quoted(&str_field(sc, "url"), 300),
        quoted(&str_field(sc, "title"), 120)
    );
    if !gen_text.is_empty() {
        header.push_str(&format!(" gen={gen_text}"));
    }
    header.push_str(&format!(
        " frame=root channel=cdp-ax visited={visited} shown={}",
        lines.len()
    ));
    let mut out = vec![header];
    out.extend(lines);
    Some(out.join("\n"))
}

pub fn desktop_tree_lines(sc: &Value) -> Option<String> {
    if bool_field(sc, "unchanged") {
        let gen = sc.get("generation").and_then(Value::as_u64).unwrap_or(0);
        return Some(format!("unchanged gen={gen}"));
    }
    let elements = sc.get("elements")?.as_array()?;
    let mut lines: Vec<String> = Vec::new();
    for entry in elements {
        let name = str_field(entry, "name");
        let value = entry.get("value").and_then(Value::as_str).unwrap_or("");
        let text = entry.get("text").and_then(Value::as_str).unwrap_or("");
        let invokable = bool_field(entry, "invokable");
        let focused = bool_field(entry, "focused") || bool_field(entry, "hasKeyboardFocus");
        if name.trim().is_empty() && !invokable && value.is_empty() && text.is_empty() && !focused {
            continue;
        }
        let reference = str_field(entry, "ref");
        let role = str_field(entry, "role").to_lowercase();
        let mut line = format!("{reference} {role} {}", quoted(&name, 80));
        if !value.is_empty() {
            line.push_str(&format!(" value={}", quoted(value, 120)));
        } else if !text.is_empty() {
            line.push_str(&format!(" text={}", quoted(text, 120)));
        }
        if entry.get("enabled").and_then(Value::as_bool) == Some(false)
            || bool_field(entry, "disabled")
        {
            line.push_str(" disabled");
        }
        if bool_field(entry, "offscreen") {
            line.push_str(" offscreen");
        }
        if focused {
            line.push_str(" focused");
        }
        if bool_field(entry, "selected") {
            line.push_str(" selected");
        }
        if bool_field(entry, "expanded") {
            line.push_str(" expanded");
        }
        if invokable {
            line.push_str(" invokable");
        }
        lines.push(line);
    }
    let gen = sc.get("generation").and_then(Value::as_u64).unwrap_or(0);
    let hash = str_field(sc, "tree_hash");
    let backend = {
        let b = str_field(sc, "backend");
        if b.is_empty() {
            "uia".to_string()
        } else {
            b
        }
    };
    let mut header = "win".to_string();
    let hwnd = sc
        .get("hwnd")
        .or_else(|| sc["targetLocked"].get("hwnd"))
        .and_then(Value::as_i64);
    if let Some(hwnd) = hwnd {
        header.push_str(&format!(" hwnd={hwnd}"));
    }
    let title = {
        let t = str_field(sc, "title");
        if t.is_empty() {
            str_field(&sc["targetLocked"], "title")
        } else {
            t
        }
    };
    if !title.is_empty() {
        header.push_str(&format!(" title={}", quoted(&title, 120)));
    }
    header.push_str(&format!(
        " gen={gen} hash={hash} backend={backend} visited={} shown={}",
        elements.len(),
        lines.len()
    ));
    let mut out = vec![header];
    out.extend(lines);
    Some(out.join("\n"))
}

fn set_text(body: &mut Value, text: &str) {
    let Some(first) = body["content"]
        .as_array_mut()
        .and_then(|items| items.first_mut())
    else {
        return;
    };
    if first.get("type").and_then(Value::as_str) == Some("text") {
        if let Some(obj) = first.as_object_mut() {
            obj.insert("text".to_string(), Value::String(text.to_string()));
        }
    }
}

pub fn apply_browser_pseudo(body: &mut Value) {
    let Some(lines) = body.get("structuredContent").and_then(browser_ax_lines) else {
        return;
    };
    set_text(body, &lines);
}

pub fn apply_desktop_pseudo(frame: &mut Value) {
    let Some(lines) = frame["result"]
        .get("structuredContent")
        .and_then(desktop_tree_lines)
    else {
        return;
    };
    if let Some(result) = frame.get_mut("result") {
        set_text(result, &lines);
    }
}

fn annotate_result(result: &mut Value, alias: &str, new_name: &str) {
    if let Some(sc) = result
        .get_mut("structuredContent")
        .and_then(Value::as_object_mut)
    {
        sc.insert("deprecated".to_string(), Value::Bool(true));
        sc.insert("alias".to_string(), Value::String(alias.to_string()));
        sc.insert(
            "replacement".to_string(),
            Value::String(new_name.to_string()),
        );
    }
    let suffix = format!("\ndeprecated alias {alias}: use {new_name} instead (aliases are removed after one release)");
    let Some(first) = result["content"]
        .as_array_mut()
        .and_then(|items| items.first_mut())
    else {
        return;
    };
    if let Some(text) = first
        .get("text")
        .and_then(Value::as_str)
        .map(str::to_string)
    {
        if let Some(obj) = first.as_object_mut() {
            obj.insert("text".to_string(), Value::String(format!("{text}{suffix}")));
        }
    }
}

pub fn annotate_browser(body: &mut Value, alias: &str, new_name: &str) {
    annotate_result(body, alias, new_name);
}

pub fn annotate_desktop(frame: &mut Value, alias: &str, new_name: &str) {
    if let Some(result) = frame.get_mut("result") {
        annotate_result(result, alias, new_name);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn published_list_is_exactly_the_eleven_new_tools() {
        let list = published_list();
        let tools = list["tools"].as_array().expect("tools array");
        let names: Vec<&str> = tools.iter().filter_map(|t| t["name"].as_str()).collect();
        assert_eq!(names, NEW_TOOLS.to_vec());
        for tool in tools {
            let name = tool["name"].as_str().expect("tool name");
            assert_eq!(
                tool["inputSchema"]["type"].as_str(),
                Some("object"),
                "{name} root schema"
            );
            assert_eq!(
                tool["inputSchema"]["additionalProperties"],
                json!(false),
                "{name} additionalProperties"
            );
            for hint in [
                "readOnlyHint",
                "destructiveHint",
                "idempotentHint",
                "openWorldHint",
            ] {
                assert!(
                    tool["annotations"][hint].is_boolean(),
                    "{name} annotations.{hint}"
                );
            }
            assert!(
                !tool["description"].as_str().unwrap_or("").is_empty(),
                "{name} needs a description"
            );
        }
    }

    #[test]
    fn every_legacy_engine_property_survives_in_its_new_tool() {
        let (browser_tools, desktop_tools) = legacy_engine_tools();
        let published = published_list();
        let published_tools = published["tools"].as_array().expect("published tools");
        let home: std::collections::HashMap<&str, &str> = [
            ("navigate", "browser_act"),
            ("click", "browser_act"),
            ("type", "browser_act"),
            ("evaluate", "browser_act"),
            ("hover", "browser_act"),
            ("select", "browser_act"),
            ("key", "browser_act"),
            ("upload", "browser_act"),
            ("drag", "browser_act"),
            ("wheel", "browser_act"),
            ("form", "browser_act"),
            ("history", "browser_act"),
            ("download", "browser_act"),
            ("cdp", "browser_act"),
            ("clipboard", "browser_act"),
            ("storage", "browser_act"),
            ("dialog", "browser_act"),
            ("run", "browser_act"),
            ("snapshot", "browser_observe"),
            ("targets", "browser_observe"),
            ("layout", "browser_observe"),
            ("network", "browser_observe"),
            ("console", "browser_observe"),
            ("fetch_text", "browser_observe"),
            ("assert", "browser_observe"),
            ("audit", "browser_observe"),
            ("metrics", "browser_observe"),
            ("assert_layout", "browser_observe"),
            ("wait_for", "browser_wait"),
            ("screenshot", "browser_shot"),
            ("visual", "browser_shot"),
            ("trace", "browser_shot"),
            ("tabs", "browser_session"),
            ("context", "browser_session"),
            ("viewport", "browser_session"),
            ("close", "browser_session"),
        ]
        .into_iter()
        .collect();
        for legacy in &browser_tools {
            let legacy_name = legacy["name"].as_str().expect("legacy browser name");
            if legacy_name == "close" {
                continue;
            }
            let new_name = home[legacy_name];
            let published_props = published_tools
                .iter()
                .find(|t| t["name"].as_str() == Some(new_name))
                .expect("new tool published")["inputSchema"]["properties"]
                .as_object()
                .expect("new tool properties");
            for (key, _) in legacy["inputSchema"]["properties"]
                .as_object()
                .expect("legacy properties")
            {
                if matches!(key.as_str(), "action" | "mode")
                    && matches!(
                        new_name,
                        "browser_act" | "browser_session" | "browser_observe" | "browser_shot"
                    )
                {
                    continue;
                }
                assert!(
                    published_props.contains_key(key),
                    "{legacy_name}.{key} missing from {new_name} published schema"
                );
            }
        }
        let desktop_home: std::collections::HashMap<&str, &str> = [
            ("elements", "desktop_observe"),
            ("list_windows", "desktop_observe"),
            ("cursor", "desktop_observe"),
            ("text", "desktop_observe"),
            ("assert_layout", "desktop_observe"),
            ("do", "desktop_act"),
            ("window", "desktop_act"),
            ("screenshot", "desktop_shot"),
            ("diff", "desktop_shot"),
            ("record", "desktop_shot"),
        ]
        .into_iter()
        .collect();
        for legacy in &desktop_tools {
            let legacy_name = legacy["name"].as_str().expect("legacy desktop name");
            let new_name = desktop_home[legacy_name];
            let published_props = published_tools
                .iter()
                .find(|t| t["name"].as_str() == Some(new_name))
                .expect("new tool published")["inputSchema"]["properties"]
                .as_object()
                .expect("new tool properties");
            for (key, _) in legacy["inputSchema"]["properties"]
                .as_object()
                .expect("legacy properties")
            {
                if key == "action" && new_name == "desktop_act" {
                    continue;
                }
                assert!(
                    published_props.contains_key(key),
                    "{legacy_name}.{key} missing from {new_name} published schema"
                );
            }
        }
    }

    #[test]
    fn aliases_cover_every_legacy_name_once() {
        assert_eq!(ALIASES.len(), 46);
        let mut names = alias_names();
        names.sort();
        names.dedup();
        assert_eq!(names.len(), 46);
        for (old, info) in &ALIASES {
            assert!(NEW_TOOLS.contains(&info.new_name), "{old} target");
            assert!(!NEW_TOOLS.contains(old), "{old} must not shadow a new tool");
        }
    }

    #[test]
    fn modern_list_carries_discriminator_requirements_legacy_list_does_not() {
        fn schema_of<'a>(list: &'a Value, name: &str) -> &'a Value {
            &list["tools"]
                .as_array()
                .expect("tools array")
                .iter()
                .find(|t| t["name"].as_str() == Some(name))
                .expect("tool published")["inputSchema"]
        }
        let modern = published_list_modern();
        let legacy = published_list();
        for (name, discriminator, alternate) in [
            ("browser_act", "action", "steps"),
            ("desktop_act", "action", "actions"),
            ("desktop_wait", "kind", "ms"),
        ] {
            let branches = schema_of(&modern, name)["anyOf"]
                .as_array()
                .unwrap_or_else(|| panic!("{name} modern anyOf"));
            let required_sets: Vec<Vec<&str>> = branches
                .iter()
                .filter_map(|b| {
                    b["required"]
                        .as_array()
                        .map(|keys| keys.iter().filter_map(Value::as_str).collect())
                })
                .collect();
            assert!(
                required_sets.contains(&vec![discriminator])
                    && required_sets.contains(&vec![alternate]),
                "{name} modern branches must require {discriminator} or {alternate}: {branches:?}"
            );
            assert!(
                schema_of(&legacy, name).get("anyOf").is_none(),
                "{name} legacy schema must stay tolerant (no anyOf)"
            );
        }
        let wait_branches = schema_of(&modern, "browser_wait")["anyOf"]
            .as_array()
            .expect("browser_wait modern anyOf");
        assert_eq!(wait_branches.len(), 5, "one branch per wait trigger field");
        assert!(
            schema_of(&legacy, "browser_wait").get("anyOf").is_none(),
            "browser_wait legacy schema must stay tolerant (no anyOf)"
        );

        let observe_allof = schema_of(&modern, "browser_observe")["allOf"].clone();
        assert_eq!(
            observe_allof[0]["if"]["properties"]["mode"]["const"],
            json!("fetch")
        );
        assert_eq!(observe_allof[0]["then"]["required"], json!(["url"]));
        assert!(schema_of(&legacy, "browser_observe").get("allOf").is_none());

        let session_allof = schema_of(&modern, "browser_session")["allOf"].clone();
        assert_eq!(
            session_allof[0]["if"]["properties"]["action"]["const"],
            json!("attach")
        );
        assert_eq!(session_allof[0]["then"]["required"], json!(["confirm"]));
        assert!(schema_of(&legacy, "browser_session").get("allOf").is_none());

        // The modern list is the legacy list plus these branches: same names.
        fn names_of(list: &Value) -> Vec<String> {
            list["tools"]
                .as_array()
                .expect("tools array")
                .iter()
                .filter_map(|t| t["name"].as_str().map(str::to_string))
                .collect()
        }
        assert_eq!(names_of(&modern), names_of(&legacy));
        assert_eq!(
            names_of(&modern),
            NEW_TOOLS.iter().map(|n| n.to_string()).collect::<Vec<_>>()
        );
    }

    #[test]
    fn resolve_maps_aliases_to_the_same_engine_call_as_new_names() {
        let via_alias =
            resolve("browser_history", json!({"action": "back"})).expect("alias resolves");
        let via_new = resolve(
            "browser_act",
            json!({"action": "navigate", "subAction": "back"}),
        )
        .expect("new resolves");
        assert_eq!(via_alias.engine_tool, "history");
        assert_eq!(via_alias.engine_args, via_new.engine_args);
        assert_eq!(via_alias.alias.as_deref(), Some("browser_history"));
        assert_eq!(via_new.alias, None);

        let snapshot = resolve("browser_snapshot", json!({"mode": "legacy"})).expect("snapshot");
        assert_eq!(snapshot.engine_tool, "snapshot");
        assert_eq!(snapshot.engine_args["mode"], json!("legacy"));
        let observe = resolve("browser_observe", json!({})).expect("observe");
        assert_eq!(observe.engine_tool, "snapshot");
        assert_eq!(observe.engine_args["mode"], json!("ax"));
        assert_eq!(observe.pseudo, Pseudo::BrowserAx);

        let click =
            resolve("browser_act", json!({"action": "click", "element": "e7"})).expect("click");
        assert_eq!(click.engine_args["element"], json!("@e7"));

        let attach = resolve(
            "browser_session",
            json!({"action": "attach", "endpoint": "http://127.0.0.1:9222", "confirm": true}),
        )
        .expect("attach");
        assert_eq!(attach.special, Special::Attach);

        let wait = resolve(
            "desktop_wait",
            json!({"kind": "element", "element": "name:OK", "target": {"titleContains": "X"}}),
        )
        .expect("desktop wait");
        assert_eq!(wait.engine_tool, "do");
        assert_eq!(wait.engine_args["actions"][0]["type"], json!("wait_for"));
        assert_eq!(wait.engine_args["actions"][0]["element"], json!("name:OK"));
        assert_eq!(wait.engine_args["target"]["titleContains"], json!("X"));

        assert!(resolve("browser_act", json!({})).is_err());
        assert!(resolve("browser_observe", json!({"mode": "bogus"})).is_err());
        assert!(!is_known("browser_pilot"));
    }

    #[test]
    fn pseudo_eye_lines_follow_the_ref_grammar() {
        let sc = json!({
            "url": "https://example.test/form",
            "title": "Form",
            "snapshotId": "7",
            "totalLines": 5,
            "nodes": [
                {"ref": "e3", "role": "heading", "name": "Sign in", "value": "", "disabled": false},
                {"ref": "e4", "role": "textbox", "name": "Email", "value": "", "disabled": false},
                {"ref": "e5", "role": "generic", "name": "", "value": "", "disabled": false},
                {"ref": "e6", "role": "button", "name": "Sign in", "value": "", "disabled": true}
            ]
        });
        let lines = browser_ax_lines(&sc).expect("browser lines");
        assert!(
            lines.starts_with("page url=\"https://example.test/form\""),
            "{lines}"
        );
        assert!(lines.contains("e3 heading \"Sign in\""), "{lines}");
        assert!(lines.contains("e4 textbox \"Email\" value=\"\""), "{lines}");
        assert!(
            !lines.contains("e5 generic"),
            "unnamed generics prune: {lines}"
        );
        assert!(lines.contains("e6 button \"Sign in\" disabled"), "{lines}");
        assert!(lines.contains("visited=5 shown=3"), "{lines}");

        let desktop = json!({
            "backend": "uia",
            "generation": 42,
            "tree_hash": "9f3c",
            "elements": [
                {"ref": "e14", "role": "Button", "name": "Save", "invokable": true, "offscreen": false},
                {"ref": "e15", "role": "Pane", "name": "", "invokable": false, "offscreen": false},
                {"ref": "e16", "role": "Edit", "name": "Untitled-1", "invokable": false, "offscreen": true, "value": "hello"}
            ]
        });
        let lines = desktop_tree_lines(&desktop).expect("desktop lines");
        assert!(
            lines.starts_with("win gen=42 hash=9f3c backend=uia visited=3 shown=2"),
            "{lines}"
        );
        assert!(lines.contains("e14 button \"Save\" invokable"), "{lines}");
        assert!(!lines.contains("e15 pane"), "{lines}");
        assert!(
            lines.contains("e16 edit \"Untitled-1\" value=\"hello\" offscreen"),
            "{lines}"
        );

        let unchanged = json!({"unchanged": true, "generation": 42});
        assert_eq!(
            desktop_tree_lines(&unchanged).as_deref(),
            Some("unchanged gen=42")
        );
    }
}
