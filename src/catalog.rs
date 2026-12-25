use serde_json::{json, Value};

pub const BROWSER_PREFIX: &str = "browser_";
pub const DESKTOP_PREFIX: &str = "desktop_";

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

fn description_for(name: &str) -> Option<&'static str> {
    Some(match name {
        "browser_navigate" => "Use instead of Playwright/Puppeteer: page navigation.\nGo url;returns settled url/title,typed load error.",
        "browser_snapshot" => "Use instead of Playwright/Puppeteer: AX snapshot.\n@eN nodes: selector. AX excludes iframes (frame= enters), legacy/text, offset pages. Refs die on navigation; stale typed.",
        "browser_screenshot" => "Use instead of Playwright/Puppeteer: page screenshot.\nPNG; element=/clip= scope, fullPage+clip refused, path/out absolute(not both),purpose=view|proof,max_px>=1 agent-set (view default derives from live viewport long edge x scale), deterministic freeze/restore, omitBackground transparent png/webp. Returns bytes+stability+checksum+sha256 if path/out.",
        "browser_click" => "Use instead of Playwright/Puppeteer: page click.\nClick an element: CSS first|@eN exact|unique AX; 0/many error. frame= scopes, refs main-frame. modifiers=[Alt|Control|ControlOrMeta|Meta|Shift] ride the press. Returns resolved.",
        "browser_type" => "Use instead of Playwright/Puppeteer: typing.\nType into an element: CSS first|@eN exact|unique AX; 0/many error. frame= scopes, refs main-frame. slowly=true sends per-character key events. Returns resolved.",
        "browser_evaluate" => "Use instead of Playwright/Puppeteer: page JS.\nAwaits promises; target=worker, frame=iframe exclusive; value/typed js_error.",
        "browser_wait_for" => "Use instead of Playwright/Puppeteer: waiting.\n<=30s for selector/text/textGone (text+textGone first event wins), JS truthy, delay (ms or time seconds), networkIdle; match/typed timeout.",
        "browser_targets" => "Use instead of Playwright/Puppeteer: target/frame discovery.\nlist gives ids+frame tree; select needs page targetId. Workers via evaluate target=.",
        "browser_dialog" => "Use instead of Playwright/Puppeteer: JS dialogs.\nAuto-handles dialogs by policy unless policy hold=true (recorded unanswered, page blocks); get=last+held+policy, policy sets accept/promptText/hold, resolve answers a held dialog (accept, optional promptText).",
        "browser_history" => "Use instead of Playwright/Puppeteer: history.\nback|forward|reload; returns url/title; past-boundary typed error.",
        "browser_network" => "Use instead of Playwright/Puppeteer devtools: network capture.\nRing cap RAM-derived (live cap echoed per reply); get|drain|clear|detail, filter url substring + regex JS RegExp, limit default=all filtered; entries carry 1-based index, detail index= (+part) returns headers/body.",
        "browser_console" => "Use instead of Playwright/Puppeteer: console capture.\nRing cap RAM-derived (live cap echoed per reply); get|drain|clear, limit caps results (default all filtered), level=error|warning|info|debug keeps at-or-above severity.",
        "browser_storage" => "Use instead of Playwright/Puppeteer: cookies/storage.\nget|set|clear|save|load; scope cookies|localStorage|sessionStorage|all; load checks origin unless force. allSites widens; redact masks values.",
        "browser_tabs" => "Use instead of Playwright/Puppeteer: tabs.\nlist|open|close|select pages.",
        "browser_viewport" => "Use instead of Playwright/Puppeteer: viewport sizing.\nSets CSS-px viewport, reads metrics back; reset=default.",
        "browser_select" => "Use instead of Playwright/Puppeteer: <select> options.\nBy value or text; CSS first|@eN exact|unique AX; 0/many error. frame= scopes, refs main-frame; returns resolved.",
        "browser_hover" => "Use instead of Playwright/Puppeteer: hover.\nCSS first|@eN exact|unique AX; 0/many error. frame= scopes, refs main-frame; returns resolved.",
        "browser_key" => "Use instead of Playwright/Puppeteer: keyboard input.\nNamed key on focused element; '+' combos, base last; Ctrl/Meta/Alt base sends no text.",
        "browser_upload" => "Use instead of Playwright/Puppeteer: file uploads.\ninput[type=file]; CSS first|@eN exact|unique AX; paths[] must exist. frame= scopes, refs main-frame; returns resolved. No element answers a pending file chooser (paths land on its input; an explicit empty paths[] cancels).",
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
Ordered actions[] on one locked window. Element mutations need expect_fp on owner's desktop;hidden (private) desktop:missing expect_fp permitted(fresh resolve);supplied mismatching fp refuses stale_ref. path:/auto_id:/ref:/key:/role:<Role>[;<selector|bare>] (case-insens.,pre-ambiguity) refuse if chosen fp repeats in fresh walk(name:+index disambiguates). set_value and type on element write only through ValuePattern or RangeValuePattern SetValue with AutoSetFocus disabled;require IsEnabled=true and IsReadOnly=false confirmed(unreadable refuses),read back+verified,never echo written/read values(lengths only),refuse typed(background_unavailable,stale_ref,focus_moved,write_may_land_late) naming pattern state. file_copy/file_move use IFileOperation (CopyItem/MoveItem then PerformOperations): from=one fully-qualified source file,to=one fully-qualified target FILE in existing parent folder,never a folder;target must not exist or destination_exists;allow_undo:true on copy/move only opts into FOF_ALLOWUNDO. file_rename stays in source directory,target file must not exist;no allow_undo(allow_undo:true refuses typed). No delete verb exists. paste sets clipboard(allow_clipboard+text) then Ctrl+V,else Ctrl+V current clipboard;hover posts WM_MOUSEMOVE(x/y|element);click count>=2 second click=WM_LBUTTONDBLCLK;element click button!=left|count>1 posts,never Invoke,receipt click_path=pattern|posted. allow_foreground/cursor/keyboard-state/global clipboard opt in (all default off),else verbs refused typed(point_not_target); attached modifier delivery requires allow_keyboard_state:true. Per-action results.",
        "desktop_cursor" => "Use instead of PowerShell/Cursor.Position: cursor discovery.\n{x,y,screens}; read-only.",
        "desktop_elements" => "UIA elements JSON; target/hwnd. key={fp}#{ordinal}. query=name/auto_id substring,role=exact type(case-insens.) pre-200-entry page:empty=all,none=no_matching_elements,past=page_past_end. max_depth=8;offset+next_offset pages. key:/ref:/path:/auto_id:/role:<Role>[;<selector|bare>] desktop_do selectors;refuse if chosen fp repeats in fresh walk. snapshot_id pins read tree(30 s expiry,max 4);caller asserts no change. This process's do retires ids,rechecks identity;ids unique/process. No change detection:stale id returns stale data. Cross-window/depth,stale-generation/expired id misses silently,walks fresh;detail:true walks fresh. Reply:generation/tree_hash/snapshot_id/next_offset;names id,or 0 if probe failed.",
        "desktop_assert_layout" => "Use instead of PowerShell/UIA: desktop geometry assertions.\nLocked window(target/title/hwnd);targets[] name:|auto_id:|path:|ref:|key: with optional expect_fp(supplied mismatch typed stale_ref). Checks exists/enabled/inWindow/box{tolerance}/overlaps/offscreen over UIA rects;verdict pass+per-check detail,read-only.",
        "desktop_record" => "Use instead of ffmpeg/PowerShell: desktop recording.\nOne targeted window to MJPEG AVI, no focus/pointer/clipboard; target+absolute .avi out required; path+bytes+frames.",
        "desktop_text" => "Use instead of guessing pixels on canvas: local OCR. UIA probe first; native controls refused(use desktop_elements). Refuses minimized,missing OCR pack,failed capture;one cause+next_action. Returns words+boxes/confidence,layout+evidence,client+screen rects/dpi,z(null when unobservable),grid,ms. snapshot_id pins UIA probe(30 s expiry,max 4);caller asserts no change. This process's do retires ids,rechecks identity;ids unique/process. No change detection:stale id returns stale data. Cross-window/depth,stale-generation/expired id misses silently,walks fresh;omit id to walk fresh. Reply names id,or 0 if probe failed.",
        "browser_observe" => "Use instead of Playwright/Puppeteer: AX observe (pseudo-eye). Compact lines e<N> role \"name\" with value=/disabled flags; header carries page url/title/gen/visited/shown and channel=cdp-ax. mode=ax (default; legacy|text are the snapshot modes)|find|targets|layout|network|console|fetch|audit|metrics|assert|assert_layout|hit, or checks= without mode for assert_layout verdicts. mode=find returns only AX lines matching exactly one of text= (substring) or regex= (/pat/flags or bare subset pattern), capped by maxResults. mode=network takes filter= (substring), regex= (JS RegExp), static=false (exclude script/stylesheet/image/font/media/manifest entries), limit= and action=detail with index=/part= (entries carry 1-based index); mode=console takes level=error|warning|info|debug. mode=hit takes x=/y= (viewport CSS px; frame= makes them frame-relative) and returns the elementFromPoint hit + stack (tag/id/class/role/label/text/rect/visible/pointerEvents); outside is a typed refusal. format=lines (default)|json keeps the legacy prose. Refs bind backendDOMNodeId + snapshot gen and die on navigation (typed stale); act accepts bare eN or @eN, or fresh role=/name=/label=/text= selectors. Steering law: a Chromium-family desktop window's page content is read here, never through the UIA tree, whose web nodes are mostly unnamed generics. Shots are evidence in browser_shot, never eyes here. browser_observe has no url argument for navigation: navigate with browser_act action:\"goto\" first; url is accepted only with mode=fetch (plain HTTP text fetch, no browser).",
        "browser_act" => "Use instead of Playwright/Puppeteer: page actions. action=goto|click|type|eval|hover|select|key|upload|drag|drop|wheel|form|download|cdp|clipboard|storage|dialog|navigate|emulate_media|run; steps[] alone also runs a batch. Drop: target=/element= plus data={mime:text} and/or paths[] files, delivered as CDP dragEnter/dragOver/drop. Upload with no element answers a pending file chooser (an explicit empty paths[] cancels). Click modifiers=[Alt|Control|ControlOrMeta|Meta|Shift] ride the press; type slowly=true sends per-character key events. emulate_media takes colorScheme|reducedMotion|forcedColors|contrast|media (omitted unchanged, null clears; reply carries readback+matched). Legacy sub-actions ride subAction (dialog get|policy|resolve with policy hold= to hold dialogs unanswered for resolve, navigate back|forward|reload, storage get|set|clear|save|load, clipboard read|write). Target grammar unchanged: CSS first|@eN or bare eN exact|unique AX role=/name=/label=/text=; every reply reports what it resolved, and zero or many matches is a typed error, never first-match. Click also accepts point={x,y} in viewport CSS pixels as pixel-fallback grounding when no element resolves (mutually exclusive with target; frame=<id> makes point frame-relative CSS px mapped through frame-owner offsets; refuses outside; reply echoes point/effect/navigated). Hover likewise accepts point= (+frame=) with no press. Batches: steps[] 1..64, continueOnError stops on failure, timeoutMs per step, result_mode=full|summary (summary drops result, keeps hash+verdict), out absolute spills full JSON. Form: fields[] type|textbox|select|combobox(by visible text)|check|checkbox|radio|slider(numeric value)|click, failures recorded and the batch continues, optional submit; pass only if all succeed. Downloads: absolute dir, timeoutMs bound, maxBytes cap, no partial on cancel, returns path+bytes+SHA-256. Clipboard write replaces the page clipboard and needs allow_clipboard:true or a typed refusal; storage load checks origin unless force. CDP: raw protocol method+params, errors typed.",
        "browser_wait" => "Use instead of Playwright/Puppeteer: waiting. At most 30s for selector/text/textGone (text+textGone resolves on the first event), a JS expression polling truthy, an ms delay (or time in seconds), or networkIdle with an idleMs quiet window; match or typed timeout. Empty arguments are refused.",
        "browser_shot" => "Evidence capture only. Never use returned pixels to locate a click target; observe by ref, act by ref. mode=screenshot (default)|baseline|trace. Screenshot: PNG; element=/clip= scope (clip={x,y,width,height} in viewport CSS px — unlike desktop region [x1,y1,x2,y2] screen corners), fullPage+clip refused together, path/out absolute and not both, purpose=view|proof, max_px>=1 agent-set (view default derives from live viewport long edge x scale), deterministic freeze/restore, omitBackground=true transparent png/webp (refused with jpeg), returns bytes+stability+checksum+sha256 when path/out. Baseline: action required (save|compare|list|delete), element= or clip={x,y,width,height} for save/compare only, refused with fullPage and with frame= for clips, deterministic under GLADIUS_VISUAL_DIR. Trace: har|screenshots|video evidence bundle to an absolute dir; start refuses existing files; redact[] is literal-only.",
        "browser_session" => "Browser lifecycle. action=launch|attach|detach|close|tab|context|viewport; sub-actions ride subAction: action \"tab\" takes subAction list|new|select|close (open a tab with action:\"tab\", subAction:\"new\", never action:\"new_tab\"); action \"context\" takes subAction create|list|show|select|open|close|destroy|destroy_all|eval|cookies|clock|locale|permissions|reset|export_state|import_state. launch starts the owned engine (backend=obscura|chromium|attach, else HAND_BROWSER/env precedence, else provisioned Obscura over Chromium): launch accepts allowPrivateNetwork/allowFileAccess booleans (default on for owned Obscura behind the proven loopback bind; HAND_OBSCURA_ALLOW_*=0 re-locks) and viewport{w,h,deviceScaleFactor,mobile} applied pre-paint (default derives from the measured host work-area/DPI); the reply echoes every effective value + source. attach joins a running Chromium-family browser by CDP endpoint (endpoint http(s):// or ws(s)://, else GLADIUS_CDP_URL) and needs confirm:true, because a debugging port is full browser control; stock Chromium refuses remote debugging on the default profile dir, so the external browser needs its own --user-data-dir. detach/close shut an owned tree down and merely disconnect from an attached one, leaving the external process alive. Named isolated contexts have separate storage partitions; legacy tools use legacy page. Cookies need name+value+url|domain.",
        "desktop_observe" => "Use instead of PowerShell/UIA: desktop observe (pseudo-eye). Compact lines e<N> role \"name\" with disabled/offscreen/focused/selected/expanded/invokable flags and value=/text= when present; header win gen/hash/backend/visited/shown. mode=tree (default)|windows|cursor|ocr|assert_layout, or checks=/targets= without mode for geometry verdicts. format=lines (default)|json returns the structured entries {ref,role,name,auto_id,rect,offscreen,invokable,path,fp,key}. key={fp}#{ordinal} is the durable cross-snapshot form. query=name/auto_id substring, role=exact type (case-insensitive) over the pre-200-entry page: empty=all, none=no_matching_elements, past=page_past_end. max_depth=8; offset+next_offset pages; snapshot_id pins the read tree (30 s expiry, max 4). since_hash/since_generation with delta answers one unchanged line when the tree hash is unchanged. ref:/path:/auto_id:/key:/role:<Role> are the desktop_act selectors; a chosen fp repeating in a fresh walk refuses (name:+index disambiguates). Steering law: for a Chromium-family window, page content is read through browser_observe over CDP, never by name-guessing this UIA tree, whose web nodes are mostly unnamed generics. OCR mode is the canvas fallback only: windows exposing native controls are refused toward mode=tree, and a missing OCR pack is a typed refusal.",
        "desktop_act" => r#"Invoke-first action ladder, in order: UIA pattern Invoke/Selection/Toggle/ExpandCollapse/Scroll/Value -> posted window message -> coordinate-click upgrade via ElementFromPoint + pattern under the locked target -> SetForegroundWindow (allow_foreground only) -> SendInput (allow_cursor only). There is no activation rung: no step focuses or activates the window implicitly. Rungs are consent gates, never miss-retry escalation. Every click echoes point and coordSpace. Use instead of PowerShell/UIA: desktop action batch.
Ordered actions[] on one locked window. Element mutations need expect_fp on owner's desktop;hidden (private) desktop:missing expect_fp permitted(fresh resolve);supplied mismatching fp refuses stale_ref. path:/auto_id:/ref:/key:/role:<Role>[;<selector|bare>] (case-insens.,pre-ambiguity) refuse if chosen fp repeats in fresh walk(name:+index disambiguates). set_value and type on element write only through ValuePattern or RangeValuePattern SetValue with AutoSetFocus disabled;require IsEnabled=true and IsReadOnly=false confirmed(unreadable refuses),read back+verified,never echo written/read values(lengths only),refuse typed(background_unavailable,stale_ref,focus_moved,write_may_land_late) naming pattern state. file_copy/file_move use IFileOperation (CopyItem/MoveItem then PerformOperations): from=one fully-qualified source file,to=one fully-qualified target FILE in existing parent folder,never a folder;target must not exist or destination_exists;allow_undo:true on copy/move only opts into FOF_ALLOWUNDO. file_rename stays in source directory,target file must not exist;no allow_undo(allow_undo:true refuses typed). No delete verb exists. paste sets clipboard(allow_clipboard+text) then Ctrl+V,else Ctrl+V current clipboard;hover posts WM_MOUSEMOVE(x/y|element);click count>=2 second click=WM_LBUTTONDBLCLK;element click button!=left|count>1 posts,never Invoke,receipt click_path=pattern|posted. allow_foreground/cursor/keyboard-state/global clipboard opt in (all default off),else verbs refused typed(point_not_target); attached modifier delivery requires allow_keyboard_state:true. Each actions[] item is an object {"type":"<action type>","text":"..."} (for example {"type":"type","text":"hello"}), never a bare string. Per-action results."#,
        "desktop_wait" => "Desktop waiting, promoted from the burst wait_for verb. kind=window_appear|window_disappear|pixel|stable|element; element waits take selector plus state=appear|disappear|enabled|disabled|exists, timeout_ms, poll_ms, and expect_fp reported as fp_matched (a mismatch is a report, never an error). A wait_for timeout is never an error; satisfied_by names the control that satisfied the wait. ms alone is a plain wait. target/title/hwnd lock the window exactly as a desktop_act burst does.",
        "desktop_shot" => "Evidence capture only. Never use returned pixels to locate a click target; observe by ref, act by ref. mode=screenshot (default)|diff|record. Screenshot scope is desktop|monitor|window|region without focus (window|target); omitted max_px is native px with no downscale; a region must lie wholly inside the frame: region is [x1,y1,x2,y2] screen-px corners inside the frame rect (dwm_rect from desktop_observe mode=windows), NOT x/y/w/h (that is browser clip). target/window accept a plain window-title string (most reliable form). Diff compares base+next and returns pixel/ratio counts as proof evidence. Record writes one targeted window to a playable MJPEG AVI (target plus absolute .avi out required), no focus, pointer, or clipboard movement.",
        "desktop_session" => "Desktop lifecycle. action=focus|launch. focus is the one foreground-taking verb: it routes to the window focus act and needs allow_foreground:true or a typed refusal; nothing here takes focus implicitly. launch starts a program through the burst background launch: background (exe:<path> or a program name) plus background_args[] on the owner desktop, or desktop=\"hidden\" for a private desktop where the owner's cursor, foreground and focus are never touched. A hidden launch drives and tears down in the same call; the window does not persist — start the exe yourself for a persistent window. actions[] optionally runs after launch (one 1 ms wait by default).",
        "hand_status" => "Hand status: server version and platform, browser backend with caps and whether the pinned Chromium headless shell is provisioned, desktop backend provenance, env-presence booleans (names only, never values) for GLADIUS_CHROMIUM, GLADIUS_CHROMIUM_CACHE, GLADIUS_OBSCURA_EXE, GLADIUS_OBSCURA_CACHE, GLADIUS_CDP_URL and GLADIUS_BACKEND_CAPS, the published tool count (11) and the deprecated alias count (46). Read-only; launches nothing and touches no window. For usage routing, see skills/list (routing, hand-driving); start with browser_observe/desktop_observe.",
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
    ("browser_wait", &[&["minProperties"]]),
    ("desktop_wait", &[&["properties", "kind", "description"]]),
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
            "catalog does not match the 11-tool v2 surface: {} tools, missing {:?}, extra {:?}",
            got.len(),
            missing,
            extra
        ));
    }
    for (old, info) in &crate::surface::ALIASES {
        if names.iter().any(|name| name == old) {
            return Err(format!(
                "deprecated alias {old} must not be published as a tool"
            ));
        }
        if !names.iter().any(|name| name == info.new_name) {
            return Err(format!(
                "alias {old} points at unpublished tool {}",
                info.new_name
            ));
        }
    }
    let legacy: Vec<String> = BROWSER_TOOLS
        .iter()
        .map(|name| format!("{BROWSER_PREFIX}{name}"))
        .chain(
            DESKTOP_TOOLS
                .iter()
                .map(|name| format!("{DESKTOP_PREFIX}{name}")),
        )
        .collect();
    for name in &legacy {
        if crate::surface::alias_for(name).is_none() {
            return Err(format!("legacy tool {name} has no deprecated alias"));
        }
    }
    Ok(())
}
