use serde_json::{json, Value};

pub const BROWSER_PREFIX: &str = "browser_";
pub const DESKTOP_PREFIX: &str = "desktop_";

fn description_for(name: &str) -> Option<&'static str> {
    Some(match name {
        "browser_observe" => "AX observe (pseudo-eye). mode=ax (default)|find|targets|layout|network|console|fetch|audit|metrics|assert|assert_layout|hit, or checks= without mode for assert_layout verdicts. format=lines (default)|json. mode=find: exactly one of text= (substring) or regex= (/pat/flags or bare subset), capped by maxResults. mode=network: filter=, regex=, static=false, limit=, action=detail with index=/part= (1-based index). mode=console: level=error|warning|info|debug. mode=hit: x=/y= viewport CSS px (frame= makes them frame-relative); outside typed refusal. mode=fetch: url= plain HTTP text GET, no browser. Refs e<N> die on navigation; act accepts bare eN or @eN or role=/name=/label=/text=. Steering law: Chromium-family page content is read here over CDP, never through the UIA tree; shots are evidence in browser_shot. browser_observe has no url argument for navigation: navigate with browser_act action:\"goto\" first.",
        "browser_act" => "Page actions. action=goto|click|type|eval|hover|select|key|upload|drag|drop|wheel|form|download|cdp|clipboard|storage|dialog|navigate|emulate_media|run|wait; steps[] alone runs a batch. Target: CSS first|@eN or bare eN exact|unique AX role=/name=/label=/text=; 0/many is a typed error, never first-match. Click accepts point={x,y} viewport CSS px when no element resolves (mutually exclusive with target; frame= frame-relative); hover accepts point= (+frame=). Click modifiers=[Alt|Control|ControlOrMeta|Meta|Shift]; type slowly=true. Drop: target=/element= plus data={mime:text} and/or paths[] via CDP dragEnter/dragOver/drop; upload with no element answers a pending file chooser (empty paths[] cancels). emulate_media: colorScheme|reducedMotion|forcedColors|contrast|media (omitted unchanged, null clears; readback+matched). subAction: dialog get|policy|resolve (policy hold= holds unanswered), navigate back|forward|reload, storage get|set|clear|save|load, clipboard read|write. Batches: steps[] 1..64, continueOnError, timeoutMs/step, result_mode=full|summary, out absolute spills full JSON. Form: fields[] type|textbox|select|combobox(by visible text)|check|checkbox|radio|slider|click, optional submit; pass only if all succeed. Downloads: absolute dir, timeoutMs, maxBytes, no partial on cancel, returns path+bytes+SHA-256. Clipboard write needs allow_clipboard:true; storage load checks origin unless force. CDP: raw method+params, errors typed. verify=true|auto returns a compact before/after AX delta in the same call (or explicit selector|text|expression assertions); until={selector|text|textGone|expression|stable,timeout_ms,poll_ms} waits inside the acting call and reports a verdict, never an error. Delivery and verification stay separate.",
        "browser_shot" => "Evidence capture only. Never use returned pixels to locate a click target; observe by ref, act by ref. mode=screenshot (default)|baseline|trace. Screenshot: PNG; element=/clip= scope (clip={x,y,width,height} viewport CSS px — unlike desktop region [x1,y1,x2,y2] screen corners), fullPage+clip refused, path/out absolute and not both, purpose=view|proof, max_px>=1, deterministic freeze/restore, omitBackground=true transparent png/webp (refused with jpeg), returns bytes+stability+checksum+sha256 when path/out. Baseline: action=save|compare|list|delete, element=/clip= for save/compare only, refused with fullPage and frame= for clips, deterministic under GLADIUS_VISUAL_DIR. Trace: har|screenshots|video to absolute dir; start refuses existing files; redact[] literal-only.",
        "browser_session" => "Browser lifecycle. action=launch|attach|detach|close|tab|context|viewport. action \"tab\" takes subAction list|new|select|close (open a tab with action:\"tab\", subAction:\"new\", never action:\"new_tab\"); action \"context\" takes subAction create|list|show|select|open|close|destroy|destroy_all|eval|cookies|clock|locale|permissions|reset|export_state|import_state. launch: backend=obscura|chromium|attach (else HAND_BROWSER/env precedence, else provisioned Obscura over Chromium), allowPrivateNetwork/allowFileAccess booleans, viewport{w,h,deviceScaleFactor,mobile} pre-paint; reply echoes effective values+source. attach: CDP endpoint http(s):// or ws(s):// (else GLADIUS_CDP_URL) + confirm:true, external browser needs its own --user-data-dir. detach/close shut an owned tree down, merely disconnect from an attached one. Named isolated contexts have separate storage partitions; legacy tools use legacy page. Cookies need name+value+url|domain.",
        "desktop_observe" => "Desktop observe (pseudo-eye). mode=tree (default)|windows|cursor|ocr|assert_layout|screen, or checks=/targets= without mode for geometry verdicts. format=lines (default)|json returns entries {ref,role,name,auto_id,rect,offscreen,invokable,path,fp,key}; key={fp}#{ordinal} is durable cross-snapshot. mode=screen captures the entire screen. query=name/auto_id substring, role=exact type (case-insens.) over pre-200-entry page: empty=all, none=no_matching_elements, past=page_past_end. max_depth=8; offset+next_offset pages; snapshot_id pins read tree (30 s expiry, max 4). since_hash/since_generation with delta returns one unchanged line when hash matches. ref:/path:/auto_id:/key:/role:<Role> are desktop_act selectors; chosen fp repeating in a fresh walk refuses (name:+index disambiguates). Steering law: for a Chromium-family window, page content is read through browser_observe over CDP, never by name-guessing this UIA tree. OCR mode is the canvas fallback only: windows exposing native controls are refused toward mode=tree. desktop_session action:watch keeps a warm live-frame ring so mode=screen reads the latest frame with zero capture latency.",
        "desktop_act" => r#"Invoke-first action ladder: UIA pattern Invoke/Selection/Toggle/ExpandCollapse/Scroll/Value -> posted window message -> coordinate-click upgrade via ElementFromPoint + pattern under locked target -> SetForegroundWindow (allow_foreground only) -> SendInput (allow_cursor only). No activation rung: no step focuses or activates implicitly; rungs are consent gates, never miss-retry escalation; every click echoes point and coordSpace. Ordered actions[] on one locked window; each actions[] item is an object {"type":"<action type>","text":"..."} (for example {"type":"type","text":"hello"}), never a bare string. Element mutations need expect_fp on owner's desktop; hidden (private) desktop: missing expect_fp permitted (fresh resolve), mismatching fp refuses stale_ref. Selectors: path:/auto_id:/ref:/key:/role:<Role>[;<selector|bare>] (case-insens., pre-ambiguity), refuse if chosen fp repeats in fresh walk (name:+index disambiguates). set_value/type on element write only via ValuePattern or RangeValuePattern SetValue with AutoSetFocus disabled, require IsEnabled=true and IsReadOnly=false, read back+verified, never echo written/read values (lengths only), refuse typed(background_unavailable, stale_ref, focus_moved, write_may_land_late). file_copy/file_move use IFileOperation from=fully-qualified source file, to=fully-qualified target FILE in existing parent, never a folder; target must not exist or destination_exists; allow_undo:true on copy/move only. file_rename stays in source directory, target must not exist, no allow_undo. No delete verb exists. paste sets clipboard (allow_clipboard+text) then Ctrl+V, else Ctrl+V current clipboard; hover posts WM_MOUSEMOVE(x/y|element); click count>=2 second click=WM_LBUTTONDBLCLK; element click button!=left|count>1 posts, never Invoke, receipt click_path=pattern|posted. allow_foreground/cursor/keyboard-state/global clipboard opt in (default off), else verbs refused typed(point_not_target); attached modifier delivery requires allow_keyboard_state:true. Per-action results. Inline verify:true adds a separate verification{ok,changed_px,ratio,bbox,capture_ms,effect:"verified"|"unchanged"|"unavailable"} from a pre/post pixel diff of the locked target; delivery is never reported as verified. until:{kind,selector,x,y,text,timeout_ms,poll_ms} waits after the burst (kind pixel|element|window|stable|ocr_text) and reports until{satisfied,by,ms,timed_out}; a timeout is a verdict, never an error. click_text/invoke_text capture the locked target client frame, OCR it locally, resolve the word/line centre matching text (case-insensitive substring, exact-first; ambiguity refuses with candidates; missing OCR pack or no match is a typed refusal with code + next_action), then click that client-area point through the posted-click path (invoke_text tries the UIA pattern first); no cursor is moved. auto_fp:true resolves an element selector without expect_fp from a fresh walk inside the burst and uses its fingerprint automatically; ambiguity still refuses with candidates. interrupt_on (string or array of cursor|foreground|input) stops a burst when that state changes; pace=deliberate|balanced|fast tunes step pacing; allow_overlay opts in to the on-screen overlay. presence=auto|strict|afk (default auto) gates input flags by owner presence; interrupt_on defaults to [\"input\"] so owner input aborts a burst; owner_present:true refuses cursor/focus/clipboard/overlay writers typed owner_present. When a focus pin is active, desktop responses carry focusPin{hwnd,pid,pinned}."#,
        "desktop_shot" => "Evidence capture only. Never use returned pixels to locate a click target; observe by ref, act by ref. mode=screenshot (default)|diff|record. Screenshot: scope desktop|monitor|window|region without focus (window|target), omitted max_px=native px; region is [x1,y1,x2,y2] screen-px corners inside the frame rect (dwm_rect from desktop_observe mode=windows), NOT x/y/w/h (browser clip); target/window accept a plain title string. Diff: base+next pixel/ratio counts. Record: one targeted window to MJPEG AVI (target plus absolute .avi out required), no focus/pointer/clipboard.",
        "desktop_session" => "Desktop lifecycle. action=focus|launch|pin|unpin|status|watch|unwatch|instructions|memory_reset|clear_overlay. focus is the one foreground-taking verb: routes to the window focus act and needs allow_foreground:true or a typed refusal; nothing here takes focus implicitly. pin takes target (or title/hwnd); unpin and status take no target. launch starts a program through the burst background launch: background (exe:<path> or a program name) plus background_args[] on the owner desktop, or desktop=\"hidden\" for a private desktop where owner cursor/foreground/focus are never touched. A hidden launch drives and tears down in the same call; the window does not persist — start the exe yourself for a persistent window. actions[] optionally runs after launch (one 1 ms wait by default). watch starts a continuous live-frame ring (ocr default true, interval_ms) and unwatch stops it; instructions sets persistent custom agent guidance via text (empty/null clears), memory_reset clears custom memory, clear_overlay clears the overlay.",
        "hand_status" => "Hand status: server version and platform, browser backend with caps and pinned Chromium headless shell provisioned flag, desktop backend provenance, env-presence booleans (names only, never values), published tool count (9), deprecated alias count (0), focusPin, watch, presence (state, idle_ms, threshold_ms, last_signal, foreground_hwnd, typing, owner_present, mode), custom instructions and memory status. Read-only; launches nothing and touches no window. For usage routing, see skills/list (routing, hand-driving); start with browser_observe/desktop_observe.",
        _ => return None,
    })
}

fn compact_schema(schema: &mut Value, top: bool) {
    let Value::Object(obj) = schema else {
        if let Value::Array(items) = schema {
            for item in items {
                compact_schema(item, false);
            }
        }
        return;
    };
    let nested_object = !top
        && obj.contains_key("properties")
        && obj.get("type").and_then(Value::as_str) == Some("object");
    obj.retain(|key, _| {
        !matches!(
            key.as_str(),
            "description"
                | "default"
                | "additionalProperties"
                | "minItems"
                | "maxItems"
                | "minimum"
                | "maximum"
                | "exclusiveMinimum"
                | "minLength"
                | "maxLength"
                | "minProperties"
        ) && !(nested_object && key == "type")
            && !(!top && key == "required")
    });
    if let Some(Value::Array(variants)) = obj.get("anyOf") {
        if variants.len() == 2
            && variants.iter().all(|v| {
                v.as_object()
                    .is_some_and(|o| o.len() == 1 && o.contains_key("type"))
            })
        {
            let types: Vec<Value> = variants
                .iter()
                .filter_map(|v| v.get("type").cloned())
                .collect();
            obj.remove("anyOf");
            obj.insert("type".to_string(), Value::Array(types));
        }
    }
    for value in obj.values_mut() {
        compact_schema(value, false);
    }
}

const RESTORED_SCHEMA_PATHS: &[(&str, &[&[&str]])] = &[
    (
        "browser_shot",
        &[
            &["properties", "maskRects", "items", "required"],
            &["properties", "clip", "required"],
        ],
    ),
    (
        "browser_session",
        &[
            &["properties", "cookies", "items", "required"],
            &["properties", "cookies", "items", "anyOf"],
            &["properties", "name", "maxLength"],
        ],
    ),
    (
        "browser_act",
        &[
            &["properties", "fromPoint", "required"],
            &["properties", "toPoint", "required"],
        ],
    ),
    (
        "browser_act",
        &[&["properties", "steps", "items", "required"]],
    ),
    (
        "browser_act",
        &[&["properties", "fields", "items", "required"]],
    ),
    (
        "browser_shot",
        &[
            &["properties", "videoDurationMs", "minimum"],
            &["properties", "videoDurationMs", "maximum"],
        ],
    ),
    (
        "browser_act",
        &[
            &["properties", "clickCount", "minimum"],
            &["properties", "clickCount", "maximum"],
        ],
    ),
    (
        "browser_shot",
        &[
            &["properties", "scale", "minimum"],
            &["properties", "scale", "maximum"],
            &["properties", "quality", "minimum"],
            &["properties", "quality", "maximum"],
            &["properties", "max_px", "minimum"],
            &["properties", "max_px", "maximum"],
        ],
    ),
    (
        "desktop_shot",
        &[
            &["properties", "quality", "minimum"],
            &["properties", "quality", "maximum"],
            &["properties", "max_px", "anyOf", "0", "minimum"],
            &["properties", "max_px", "anyOf", "0", "maximum"],
            &["properties", "region", "description"],
            &["properties", "region", "anyOf", "0", "minItems"],
            &["properties", "region", "anyOf", "0", "maxItems"],
        ],
    ),
    (
        "desktop_act",
        &[
            &[
                "properties",
                "actions",
                "items",
                "oneOf",
                "18",
                "properties",
                "to",
                "description",
            ],
            &[
                "properties",
                "actions",
                "items",
                "oneOf",
                "19",
                "properties",
                "to",
                "description",
            ],
            &[
                "properties",
                "actions",
                "items",
                "oneOf",
                "20",
                "properties",
                "to",
                "description",
            ],
        ],
    ),
    (
        "desktop_shot",
        &[
            &["properties", "duration_ms", "minimum"],
            &["properties", "duration_ms", "maximum"],
            &["properties", "fps", "minimum"],
            &["properties", "fps", "maximum"],
            &["properties", "max_px", "minimum"],
            &["properties", "max_px", "maximum"],
            &["properties", "quality", "minimum"],
            &["properties", "quality", "maximum"],
        ],
    ),
];

fn at_path<'a>(root: &'a Value, path: &[&str]) -> Option<&'a Value> {
    let mut node = root;
    for segment in path {
        node = match node {
            Value::Object(obj) => obj.get(*segment)?,
            Value::Array(items) => items.get(segment.parse::<usize>().ok()?)?,
            _ => return None,
        };
    }
    Some(node)
}

fn restore_path(root: &mut Value, path: &[&str], value: Value) {
    let (last, parents) = path.split_last().expect("a restored path is never empty");
    let mut node = root;
    for segment in parents {
        node = match node {
            Value::Object(obj) => obj.entry(*segment).or_insert_with(|| json!({})),
            Value::Array(items) => items
                .get_mut(segment.parse::<usize>().expect("array index"))
                .expect("array index"),
            _ => return,
        };
    }
    if let Value::Object(obj) = node {
        obj.insert(last.to_string(), value);
    }
}

pub(crate) fn compact_tool(tool: &mut Value) {
    let Some(name) = tool.get("name").and_then(Value::as_str).map(str::to_string) else {
        return;
    };
    let Some(obj) = tool.as_object_mut() else {
        return;
    };
    if let Some(description) = description_for(&name) {
        obj.insert(
            "description".to_string(),
            Value::String(description.to_string()),
        );
    }
    for key in ["outputSchema", "title"] {
        obj.remove(key);
    }
    if let Some(schema) = obj.get_mut("inputSchema") {
        let original = schema.clone();
        compact_schema(schema, true);
        if let Some(schema_obj) = schema.as_object_mut() {
            schema_obj.insert("additionalProperties".to_string(), Value::Bool(false));
        }
        for (tool, paths) in RESTORED_SCHEMA_PATHS {
            if *tool != name {
                continue;
            }
            for path in *paths {
                if let Some(value) = at_path(&original, path) {
                    restore_path(schema, path, value.clone());
                }
            }
        }
    }
}

pub fn combined_list() -> Value {
    crate::surface::published_list()
}

/// Legacy peers keep the tolerant published shapes byte for byte. A modern
/// (2026-07-28) peer additionally gets the strict per-discriminator
/// requirements the engines enforce at dispatch time.
pub fn combined_list_for(modern: bool) -> Value {
    if modern {
        crate::surface::published_list_modern()
    } else {
        combined_list()
    }
}

pub fn catalog_names() -> Vec<String> {
    combined_list()
        .get("tools")
        .and_then(|t| t.as_array())
        .map(|tools| {
            tools
                .iter()
                .filter_map(|t| t.get("name").and_then(|n| n.as_str()).map(str::to_string))
                .collect()
        })
        .unwrap_or_default()
}

pub fn validate() -> Result<(), String> {
    let names = catalog_names();
    let mut expected: Vec<String> = crate::surface::NEW_TOOLS
        .iter()
        .map(|name| name.to_string())
        .collect();
    expected.sort();
    let mut got = names.clone();
    got.sort();
    if got != expected {
        let missing: Vec<&String> = expected.iter().filter(|n| !got.contains(n)).collect();
        let extra: Vec<&String> = got.iter().filter(|n| !expected.contains(n)).collect();
        return Err(format!(
            "catalog does not match the 9-tool surface: {} tools, missing {:?}, extra {:?}",
            got.len(),
            missing,
            extra
        ));
    }
    Ok(())
}
