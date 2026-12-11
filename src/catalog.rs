//! The one `hand` catalog: the browser and desktop tool sets, namespaced by prefix.
//!
//! Names, parameter names and types, top-level and nested `required`, value
//! bounds, annotations and result bodies stay the pinned source's; so does the
//! one-to-one mapping `hand` = `browser_` + Gladius name (or `desktop_` +
//! Puppet name). Published prose is compacted locally, and two metadata keys
//! with no runtime consumer (`outputSchema`, `title`) are not repeated in every
//! model request. `additionalProperties:false` is published at the top level of every `inputSchema`; unknown keys are still refused by name at dispatch.

use serde_json::{json, Value};

pub const BROWSER_PREFIX: &str = "browser_";
pub const DESKTOP_PREFIX: &str = "desktop_";

/// The 25 Gladius tools, in catalog order, followed by hand's own additions:
/// `context` (isolated contexts), the two pointer primitives that had no
/// legacy tool (`wheel`, `drag`), `form` (ordered form batches) and
/// `download` (B5: caller-directory download with SHA-256 evidence),
/// `assert` (B2: bounded DOM, AX, text and URL assertions),
/// `audit` (B7: measured viewport audit) and
/// `trace` (B6: opt-in HAR/screenshot bundle with counted redaction).
pub const BROWSER_TOOLS: [&str; 36] = [
    "navigate",
    "snapshot",
    "screenshot",
    "click",
    "type",
    "evaluate",
    "wait_for",
    "targets",
    "dialog",
    "history",
    "network",
    "console",
    "storage",
    "tabs",
    "viewport",
    "select",
    "hover",
    "key",
    "upload",
    "layout",
    "assert_layout",
    "visual",
    "cdp",
    "close",
    "fetch_text",
    "context",
    "wheel",
    "drag",
    "form",
    "download",
    "assert",
    "audit",
    "trace",
    "metrics",
    "run",
    "clipboard",
];

/// The 7 Puppet tools plus hand's recording, canvas-perception and
/// geometry-assertion tools, in catalog order.
pub const DESKTOP_TOOLS: [&str; 10] = [
    "screenshot",
    "diff",
    "list_windows",
    "window",
    "do",
    "cursor",
    "elements",
    "assert_layout",
    "record",
    "text",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Domain {
    Browser,
    Desktop,
}

/// Split a prefixed name into its domain and the legacy tool name. `None` when
/// no known prefix matches: hand never guesses a domain.
pub fn split(name: &str) -> Option<(Domain, &str)> {
    if let Some(rest) = name.strip_prefix(BROWSER_PREFIX) {
        if !rest.is_empty() {
            return Some((Domain::Browser, rest));
        }
    }
    if let Some(rest) = name.strip_prefix(DESKTOP_PREFIX) {
        if !rest.is_empty() {
            return Some((Domain::Desktop, rest));
        }
    }
    None
}

/// Descriptions carried in `tools/list`. Each first line names the trigger and
/// the tool this replaces; the rest keeps selector, wait and error semantics.
fn description_for(name: &str) -> Option<&'static str> {
    Some(match name {
        "browser_navigate" => "Use instead of Playwright/Puppeteer: page navigation.\nGo url;returns settled url/title,typed load error.",
        "browser_snapshot" => "Use instead of Playwright/Puppeteer: AX snapshot.\n@eN nodes: selector. AX excludes iframes (frame= enters), legacy/text, offset pages. Refs die on navigation; stale typed.",
        "browser_screenshot" => "Use instead of Playwright/Puppeteer: page screenshot.\nPNG; element=/clip= scope, fullPage+clip refused, path/out absolute(not both),purpose=view|proof,max_px 1..8192 clamps(view default 1024), deterministic freeze/restore. Returns bytes+stability+checksum+sha256 if path/out.",
        "browser_click" => "Use instead of Playwright/Puppeteer: page click.\nClick an element: CSS first|@eN exact|unique AX; 0/many error. frame= scopes, refs main-frame. Returns resolved.",
        "browser_type" => "Use instead of Playwright/Puppeteer: typing.\nType into an element: CSS first|@eN exact|unique AX; 0/many error. frame= scopes, refs main-frame. Returns resolved.",
        "browser_evaluate" => "Use instead of Playwright/Puppeteer: page JS.\nAwaits promises; target=worker, frame=iframe exclusive; value/typed js_error.",
        "browser_wait_for" => "Use instead of Playwright/Puppeteer: waiting.\n<=15s for selector/text, JS truthy, delay, networkIdle; match/typed timeout.",
        "browser_targets" => "Use instead of Playwright/Puppeteer: target/frame discovery.\nlist gives ids+frame tree; select needs page targetId. Workers via evaluate target=.",
        "browser_dialog" => "Use instead of Playwright/Puppeteer: JS dialogs.\nAuto-handles dialogs by policy; get=last+policy, policy sets accept/promptText.",
        "browser_history" => "Use instead of Playwright/Puppeteer: history.\nback|forward|reload; returns url/title; past-boundary typed error.",
        "browser_network" => "Use instead of Playwright/Puppeteer devtools: network capture.\nRing cap 500; get|drain|clear, filter url substring, limit default 100.",
        "browser_console" => "Use instead of Playwright/Puppeteer: console capture.\nRing cap 200; get|drain|clear, limit caps results.",
        "browser_storage" => "Use instead of Playwright/Puppeteer: cookies/storage.\nget|set|clear|save|load; scope cookies|localStorage|sessionStorage|all; load checks origin unless force. allSites widens; redact masks values.",
        "browser_tabs" => "Use instead of Playwright/Puppeteer: tabs.\nlist|open|close|select pages.",
        "browser_viewport" => "Use instead of Playwright/Puppeteer: viewport sizing.\nSets CSS-px viewport, reads metrics back; reset=default.",
        "browser_select" => "Use instead of Playwright/Puppeteer: <select> options.\nBy value or text; CSS first|@eN exact|unique AX; 0/many error. frame= scopes, refs main-frame; returns resolved.",
        "browser_hover" => "Use instead of Playwright/Puppeteer: hover.\nCSS first|@eN exact|unique AX; 0/many error. frame= scopes, refs main-frame; returns resolved.",
        "browser_key" => "Use instead of Playwright/Puppeteer: keyboard input.\nNamed key on focused element; '+' combos, base last; Ctrl/Meta/Alt base sends no text.",
        "browser_upload" => "Use instead of Playwright/Puppeteer: file uploads.\ninput[type=file]; CSS first|@eN exact|unique AX; paths[] must exist. frame= scopes, refs main-frame; returns resolved.",
        "browser_layout" => "Use instead of Playwright/Puppeteer devtools: geometry.\nRead-only box(viewport CSS px)/documentBox(page coords)/quad, scroll, visibility, z-order, overlaps; frame= scopes CSS, refs main-frame.",
        "browser_assert_layout" => "Use instead of Playwright/Puppeteer: geometry assertions.\nChecks geometry without pixels on ref/selector; returns boolean verdict.",
        "browser_visual" => "Use instead of Playwright/Puppeteer: visual baselines.\nDeterministic in GLADIUS_VISUAL_DIR; action required. element=/clip={x,y,width,height} save/compare only, exclusive, refused with fullPage; clip+frame refused.",
        "browser_cdp" => "Use instead of hand-rolled CDP scripts: raw protocol call.\nAny CDP method+params; raw result, CDP errors typed.",
        "browser_close" => "Use instead of killing Chrome yourself: teardown.\nShuts down owned tree or detaches from GLADIUS_CDP_URL.",
        "browser_fetch_text" => "Use instead of curl/Invoke-WebRequest: page text.\nPlain HTTP GET, no browser; HTML stripped to text.",
        "browser_context" => "Use instead of Playwright/Puppeteer: isolated contexts.\ncreate|list|select|open|close|destroy|eval|cookies|clock|locale|permissions|reset|export/import_state. Separate storage; legacy tools=legacy page. Cookies need name+value+url|domain.",
        "browser_wheel" => "Use instead of Playwright/Puppeteer: scrolling.\nTrusted mouseWheel at x,y (default centre), deltaX/deltaY; page scroll runs. Returns scroll offsets+moved.",
        "browser_drag" => "Use instead of Playwright/Puppeteer: drag and drop.\nTrusted press/move/release between CSS|@eN|AX|points; hidden endpoints refused. steps interpolates; dataTransfer CDP-only.",
        "browser_form" => "Use instead of Playwright/Puppeteer: form batches.\nfields[] type|select|check|click; failures recorded, batch continues; optional submit. Pass=only if all succeed.",
        "browser_download" => "Use instead of Playwright/Puppeteer: downloads.\nAbsolute dir; timeoutMs bounds wait, maxBytes caps size, no partial on cancel. Returns path+bytes+SHA-256.",
        "browser_assert" => "Use instead of Playwright/Puppeteer expect: assertions.\ndom|ax|text|url|network, bounded polling; empty ring=false. Returns verdict, not timeout. context= named page, refs legacy-only.",
        "browser_audit" => "Use instead of Playwright/Puppeteer: layout/a11y audit.\nOverflow/contrast/focus ring/<24px clickables/width;pass needs measured AND passed(measured=coverage). Restores focus.",
        "browser_trace" => "Use instead of Playwright/Puppeteer tracing: evidence bundle.\nhar|screenshots|video to absolute dir; start refuses existing files. redact[] literal-only; cancel removes own files. Returns manifest.",
        "browser_metrics" => "Use instead of Playwright/Puppeteer performance APIs: metrics.\nTTFB/DCL/load, FCP/LCP, CLS, INP proxy;missing=null+reason,never 0. context= named page.",
        "browser_run" => "Use instead of Playwright/Puppeteer scripts: batch.\nsteps[] 1..64 except run/close; continueOnError stops on failure,timeoutMs/step,result_mode=full|summary(summary drops result;hash+verdict/counts/step),out absolute spills full JSON,returns {path,sha256,bytes}. False assert fails ok; frozen screenshot refused.",
        "browser_clipboard" => "Use instead of PowerShell/Set-Clipboard: page clipboard.\nread <=1MiB; write REPLACES clipboard, needs allow_clipboard:true or typed refusal. about:blank refused.",
        "desktop_screenshot" => "Use instead of PowerShell/UIA: desktop screenshot.\nDesktop|monitor|window|region without focus; scope via window|target. Omitted max_px=native px,no downscale. region wholly inside frame or typed bad_region,never silently clipped;covers:true=exact. element:<ref|key> crops to element's exact screen rect;allow_blank:true overrides blank-frame refusal,still reports measurement. Returns image+invariants.",
        "desktop_diff" => "Use instead of ImageMagick/PowerShell: pixel diff.\nDiff base+next; pixel/ratio counts.",
        "desktop_list_windows" => "Use instead of PowerShell/UIA: listing windows.\nRead-only hwnd/pid/exe/title/class/rects/flags/dpi; dwm_rect mapping truth, elevated=UIPI-blocked; include_app_ids opt-in.",
        "desktop_window" => "Use instead of PowerShell/UIA: window manipulation.\nmove|resize|minimize|restore|close|topmost no-steal, ignore allow_foreground; focus/maximize need it or typed refusal. Ambiguous typed.",
        "desktop_do" => r"Use instead of PowerShell/UIA: desktop action batch.
Ordered actions[] on one locked window. Element mutations need expect_fp on owner's desktop;hidden (private) desktop:missing expect_fp permitted(fresh resolve);supplied mismatching fp refuses stale_ref. path:/auto_id:/ref:/key:/role:<Role>[;<selector|bare>] (case-insens.,pre-ambiguity) refuse if chosen fp repeats in fresh walk(name:+index disambiguates). set_value and type on element write only through ValuePattern or RangeValuePattern SetValue with AutoSetFocus disabled;require IsEnabled=true and IsReadOnly=false confirmed(unreadable refuses),read back+verified,never echo written/read values(lengths only),refuse typed(background_unavailable,stale_ref,focus_moved,write_may_land_late) naming pattern state. file_copy/file_move use IFileOperation (CopyItem/MoveItem then PerformOperations): from=one fully-qualified source file,to=one fully-qualified target FILE in existing parent folder,never a folder;target must not exist or destination_exists;allow_undo:true on copy/move only opts into FOF_ALLOWUNDO. file_rename stays in source directory,target file must not exist;no allow_undo(allow_undo:true refuses typed). No delete verb exists. paste sets clipboard(allow_clipboard+text) then Ctrl+V,else Ctrl+V current clipboard;hover posts WM_MOUSEMOVE(x/y|element);click count>=2 second click=WM_LBUTTONDBLCLK;element click button!=left|count>1 posts,never Invoke,receipt click_path=pattern|posted. allow_foreground/cursor/global clipboard opt in,else verbs refused typed(point_not_target). Per-action results.",
        "desktop_cursor" => "Use instead of PowerShell/Cursor.Position: cursor discovery.\n{x,y,screens}; read-only.",
        "desktop_elements" => "UIA elements JSON; target/hwnd. key={fp}#{ordinal}. query=name/auto_id substring,role=exact type(case-insens.) pre-200-entry page:empty=all,none=no_matching_elements,past=page_past_end. max_depth=8;offset+next_offset pages. key:/ref:/path:/auto_id:/role:<Role>[;<selector|bare>] desktop_do selectors;refuse if chosen fp repeats in fresh walk. snapshot_id pins read tree(30 s expiry,max 4);caller asserts no change. This process's do retires ids,rechecks identity;ids unique/process. No change detection:stale id returns stale data. Cross-window/depth,stale-generation/expired id misses silently,walks fresh;detail:true walks fresh. Reply:generation/tree_hash/snapshot_id/next_offset;names id,or 0 if probe failed.",
        "desktop_assert_layout" => "Use instead of PowerShell/UIA: desktop geometry assertions.\nLocked window(target/title/hwnd);targets[] name:|auto_id:|path:|ref:|key: with optional expect_fp(supplied mismatch typed stale_ref). Checks exists/enabled/inWindow/box{tolerance}/overlaps/offscreen over UIA rects;verdict pass+per-check detail,read-only.",
        "desktop_record" => "Use instead of ffmpeg/PowerShell: desktop recording.\nOne targeted window to MJPEG AVI, no focus/pointer/clipboard; target+absolute .avi out required; path+bytes+frames.",
        "desktop_text" => "Use instead of guessing pixels on canvas: local OCR. UIA probe first; native controls refused(use desktop_elements). Refuses minimized,missing OCR pack,failed capture;one cause+next_action. Returns words+boxes/confidence,layout+evidence,client+screen rects/dpi,z(null when unobservable),grid,ms. snapshot_id pins UIA probe(30 s expiry,max 4);caller asserts no change. This process's do retires ids,rechecks identity;ids unique/process. No change detection:stale id returns stale data. Cross-window/depth,stale-generation/expired id misses silently,walks fresh;omit id to walk fresh. Reply names id,or 0 if probe failed.",
        _ => return None,
    })
}

/// Drop schema keywords that duplicate the property name/type or that the
/// caller never reads, without dropping a property or changing a type.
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

/// Schema facts whose absence would change what a published call means.
/// Each path is copied back from the uncompacted engine schema verbatim.
const RESTORED_SCHEMA_PATHS: &[(&str, &[&[&str]])] = &[
    (
        "browser_visual",
        &[
            &["properties", "maskRects", "items", "required"],
            &["properties", "clip", "required"],
        ],
    ),
    ("browser_wait_for", &[&["minProperties"]]),
    (
        "browser_context",
        &[
            &["properties", "cookies", "items", "required"],
            &["properties", "cookies", "items", "anyOf"],
            &["properties", "name", "maxLength"],
        ],
    ),
    (
        "browser_drag",
        &[
            &["properties", "fromPoint", "required"],
            &["properties", "toPoint", "required"],
        ],
    ),
    (
        "browser_run",
        &[&["properties", "steps", "items", "required"]],
    ),
    (
        "browser_form",
        &[&["properties", "fields", "items", "required"]],
    ),
    (
        "browser_trace",
        &[
            &["properties", "videoDurationMs", "minimum"],
            &["properties", "videoDurationMs", "maximum"],
        ],
    ),
    (
        "browser_click",
        &[
            &["properties", "clickCount", "minimum"],
            &["properties", "clickCount", "maximum"],
        ],
    ),
    (
        "browser_screenshot",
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
        "desktop_screenshot",
        &[
            &["properties", "quality", "minimum"],
            &["properties", "quality", "maximum"],
            &["properties", "max_px", "anyOf", "0", "minimum"],
            &["properties", "max_px", "anyOf", "0", "maximum"],
        ],
    ),
    (
        "desktop_do",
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
        "desktop_record",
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

/// Compact the published entry. Only prose and optional metadata change; the
/// tool name, every parameter and every type stay exactly as pinned.
fn compact(tool: &mut Value) {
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

fn prefixed(prefix: &str, tools: Value) -> Vec<Value> {
    tools
        .get("tools")
        .and_then(|t| t.as_array())
        .map(|list| {
            list.iter()
                .map(|tool| {
                    let mut tool = tool.clone();
                    if let Some(obj) = tool.as_object_mut() {
                        if let Some(legacy) = obj.get("name").and_then(|n| n.as_str()) {
                            obj.insert(
                                "name".to_string(),
                                Value::String(format!("{prefix}{legacy}")),
                            );
                        }
                    }
                    compact(&mut tool);
                    tool
                })
                .collect()
        })
        .unwrap_or_default()
}

/// The combined catalog: `browser_*` then `desktop_*`.
pub fn combined_list() -> Value {
    let mut tools = prefixed(BROWSER_PREFIX, browser_engine::list());
    tools.extend(prefixed(
        BROWSER_PREFIX,
        json!({ "tools": [browser_engine::contexts::tool_schema()] }),
    ));
    tools.extend(prefixed(DESKTOP_PREFIX, desktop_engine::tools_list()));
    json!({ "tools": tools })
}

/// The names this build actually publishes, for startup checks and tests.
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

/// Assert the compatibility floor before serving. A missing or duplicated
/// tool is a build defect, not a runtime condition: hand refuses to publish a
/// catalog it cannot map one-to-one.
pub fn validate() -> Result<(), String> {
    let names = catalog_names();
    let mut expected: Vec<String> = BROWSER_TOOLS
        .iter()
        .map(|n| format!("{BROWSER_PREFIX}{n}"))
        .chain(DESKTOP_TOOLS.iter().map(|n| format!("{DESKTOP_PREFIX}{n}")))
        .collect();
    expected.sort();
    let mut got = names.clone();
    got.sort();
    if got != expected {
        let missing: Vec<&String> = expected.iter().filter(|n| !got.contains(n)).collect();
        let extra: Vec<&String> = got.iter().filter(|n| !expected.contains(n)).collect();
        return Err(format!(
            "catalog does not match the compatibility floor: {} tools, missing {:?}, extra {:?}",
            got.len(),
            missing,
            extra
        ));
    }
    for name in &got {
        let (domain, legacy) = split(name).ok_or_else(|| format!("unprefixed tool {name}"))?;
        let known = match domain {
            Domain::Browser => BROWSER_TOOLS.contains(&legacy),
            Domain::Desktop => DESKTOP_TOOLS.contains(&legacy),
        };
        if !known {
            return Err(format!("unknown tool {name}"));
        }
    }
    Ok(())
}
