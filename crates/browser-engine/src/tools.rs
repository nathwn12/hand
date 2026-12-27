use serde_json::{json, Value};

use crate::browser::{
    derive_file_cap_bytes, derive_poll_ms, derive_wait_default_ms, token_char_budget, Browser,
};
use crate::fetch::fetch_text;

pub(crate) const RUN_TOOLS: &[&str] = &[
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
    "hit",
    "visual",
    "cdp",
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
    "clipboard",
];

pub fn list() -> Value {
    let mut listed = json!({"tools": [
        {"name": "navigate", "title": "Navigate",
         "description": "Navigate the active page to a URL",
         "inputSchema": {"type": "object", "properties": {"url": {"type": "string", "format": "uri"}, "timeoutMs": {"type": "integer", "minimum": 0}}, "required": ["url"], "additionalProperties": false},
         "outputSchema": {"type": "object",
            "properties": {"url": {"type": "string"}, "title": {"type": "string"}, "warning": {"type": "string"}, "timeoutMs": {"type": "integer"},
               "viewport": {"type": "object", "properties": {"width": {"type": "integer"}, "height": {"type": "integer"}}, "required": ["width", "height"]},
               "observed": {"type": "object", "properties": {
                   "status": {"type": ["integer", "null"]},
                   "redirects": {"type": "array", "items": {"type": "object"}},
                   "timings": {"type": "object", "properties": {
                       "request": {"type": "number"}, "response": {"type": ["number", "null"]},
                       "finish": {"type": ["number", "null"]}}},
                   "note": {"type": "string"}},
                   "required": ["status", "redirects", "timings"], "additionalProperties": false}},
            "required": ["url", "title"], "additionalProperties": false},
         "annotations": {"readOnlyHint": false, "destructiveHint": false, "idempotentHint": true, "openWorldHint": true}},
        {"name": "snapshot", "title": "Snapshot",
         "description": "Snapshot: one line per node with a stable ref (@eN, unique per snapshot), role/name/value, plus page text. Default is the real Accessibility tree of the page itself: open shadow roots are included, iframe content is NOT part of this tree (snapshot the frame with frame= to see inside it), and hidden/ignored subtrees are excluded. mode:\"legacy\" keeps the old DOM heuristic (the only path that stamps an attribute into the page); mode:\"text\" is text-only. frame=<CDP frameId> from targets scopes the snapshot to that iframe: a same-process frame is read on the page session, a mapped out-of-process frame (OOPIF) is read on its own session, and an OOPIF with no mapped session is a typed error rather than the page's tree. AX refs resolve by backend node id, so a shadow ref is actionable exactly like a light-DOM ref. Paging: pass the snapshotId from the offset:0 render with offset>0 (required; paging slices that render and never re-renders). context=<name> reads a page of that NAMED isolated browser context instead of the legacy page (the name from browser_context create/list): the reply names the context and the page targetId it read, and the legacy page, its selection and its refs are untouched. Without page=, a context holding exactly one page is read; a context holding several is a typed invalid_args/ambiguous_target listing every targetId, and an unknown context or page is a typed invalid_target/not_found that never falls back to the legacy page. Refs minted from a context page are read-only labels for that render: the legacy action tools still address the legacy page. mode:\"legacy\" and frame= are refused with context= (frame-scoped refs do not exist for context pages).",
         "inputSchema": {"type": "object", "properties": {"mode": {"type": "string", "enum": ["ax", "legacy", "text"]}, "boxes": {"type": "boolean", "default": false, "description": "measure viewport CSS boxes on the default top-level AX snapshot: box x/y are top-level viewport CSS pixels, not screenshot clip page space; refused with frame, context, page, legacy/text or offset > 0"}, "frame": {"type": "string"}, "offset": {"type": "integer", "minimum": 0, "default": 0}, "snapshotId": {"type": "string", "description": "required when offset > 0: the id returned by the offset:0 render"}, "context": {"type": "string", "description": "read a page of this named isolated browser context instead of the legacy page"}, "page": {"type": "string", "description": "targetId of the context page to read; required when the context holds more than one page"}}, "additionalProperties": false},
         "outputSchema": {"type": "object",
            "properties": {
                "url": {"type": "string"}, "title": {"type": "string"},
                "truncated": {"type": "boolean"},
                "nodes": {"type": "array", "items": {"type": "object",
                    "properties": {"ref": {"type": "string"}, "role": {"type": "string"},
                        "name": {"type": "string"}, "tag": {"type": "string"},
                        "disabled": {"type": "boolean"}, "value": {"type": "string"},
                        "selector": {"type": "string"},
                        "box": {"type": "object", "description": "top-level viewport CSS pixels; x/y are not screenshot clip page space",
                            "properties": {"x": {"type": "number", "description": "viewport CSS x"}, "y": {"type": "number", "description": "viewport CSS y"}, "w": {"type": "number"}, "h": {"type": "number"}},
                            "required": ["x", "y", "w", "h"], "additionalProperties": false}},
                    "required": ["ref", "role", "name", "tag", "disabled", "value"],
                    "additionalProperties": false}},
                "snapshotId": {"type": "string"},
                "offset": {"type": "integer", "minimum": 0},
                "totalLines": {"type": "integer", "minimum": 0},
                "nextOffset": {"type": ["integer", "null"]},
                "context": {"type": "string"}, "target": {"type": "string"},
                "mode": {"type": "string"}, "text": {"type": "string"},
                "content_trust": {"type": "string"},
                "viewport": {"type": "object", "properties": {"width": {"type": "integer"}, "height": {"type": "integer"}}, "required": ["width", "height"]}},
            "required": [], "additionalProperties": false,
            "anyOf": [{"required": ["url", "title", "truncated", "nodes", "snapshotId", "totalLines", "nextOffset"]}, {"required": ["mode", "text"]}]},
         "annotations": {"readOnlyHint": true, "destructiveHint": false, "idempotentHint": false, "openWorldHint": false}},
        {"name": "screenshot", "title": "Screenshot",
         "description": "PNG screenshot of the active page (unavailable with GLADIUS_BACKEND_CAPS=dom-only: no rendering pipeline). Optional path: an ABSOLUTE filesystem path the decoded PNG is also written to (missing parent directories are created; a failed write is a typed error, never a silent success). There is no allowlisted screenshot root: only absolute paths are accepted, and a relative path is rejected. When path is absent the reply shape is unchanged. deterministic:true pins the capture: device metrics fixed (current viewport, or width/height; deviceScaleFactor 1, mobile false) and restored afterwards, prefers-reduced-motion:reduce while the capture runs, cleared back to the engine/host default afterwards (a host that asks for reduced motion reports reduce again, so the guarantee is unchanged-from-baseline; reducedMotionEmulated reports whether the emulation was applied at all, and the freeze stylesheet is what stops CSS animation), a temporary style element freezing animation/transition/caret-color/scrollbars, applied by a walk that reaches the main document, every same-process descendant frame and every OPEN shadow root, and that pauses WAAPI animations, SVG SMIL timelines and media playback (each pinned to its start, because a pause at a wall-clock position is not reproducible); a realm the walk cannot reach is named in freeze.skipped, then `document.fonts.status === 'loaded'` plus every `FontFace` reaching `loaded` or `error` (a face still loading at the budget is counted in `fontsPending` and named in `settleTimeouts`), every img complete and two animation-frame ticks before Page.captureScreenshot({format:png, fromSurface:true, captureBeyondViewport for full page}). The reply then carries viewport, deviceScaleFactor, url, byte length, a cheap content checksum, reducedMotionEmulated, settled, settleTimeouts, fontsPending, freezeMode and freeze. deterministic pins the capture so two captures of the same page in the same engine produce the same PNG bytes; the scope of the freeze is the main document, same-process frames, open shadow roots, CSS animation, WAAPI, SMIL and media (see freeze). Canvas, WebGL, video frames and cross-process iframes are sampled, not frozen. Everything rides CDP: no OS cursor, no OS keyboard, no window, no foreground tab. Scope: element= (a CSS selector or an @eN ref from browser_snapshot) captures exactly that element's border box, and clip={x,y,width,height} captures a page-coordinate region (the same space browser_layout's box reports); both ride Page.captureScreenshot's clip, so the pixel size is the box size at deviceScaleFactor 1, and an element with no layout box (display:none, detached) is a typed not_actionable/hidden refusal rather than an empty image. An unknown ref is a typed stale_ref. fullPage and clip together are refused. format=png (default)|jpeg|webp sets the encoding and the reply's mimeType; quality=0-100 applies to jpeg/webp only and is refused with png instead of being silently ignored. The default capture (no element, no clip, no format) is byte-for-byte the historic PNG.",
         "inputSchema": {"type": "object", "properties": {
             "fullPage": {"type": "boolean"}, "path": {"type": "string"}, "out": {"type": "string"},
             "purpose": {"type": "string", "enum": ["view", "proof"]},
             "max_px": {"type": "integer", "minimum": 1},
             "deterministic": {"type": "boolean"},
             "width": {"type": "integer"}, "height": {"type": "integer"},
             "element": {"type": "string", "description": "CSS selector or @eN ref: capture that element's box"},
             "clip": {"type": "object", "description": "page-coordinate region to capture",
                 "properties": {"x": {"type": "number"}, "y": {"type": "number"},
                     "width": {"type": "number", "exclusiveMinimum": 0},
                     "height": {"type": "number", "exclusiveMinimum": 0}},
                 "required": ["x", "y", "width", "height"], "additionalProperties": false},
             "format": {"type": "string", "enum": ["png", "jpeg", "webp"], "default": "png"},
             "quality": {"type": "integer", "minimum": 0, "maximum": 100},
              "freeze": {"type": "boolean"},
              "waitForStable": {"type": "integer", "minimum": 0},
              "force": {"type": "boolean"},
              "omitBackground": {"type": "boolean", "description": "transparent PNG/WebP background (CDP omitBackground); refused with jpeg"},
              "scale": {"type": "number", "minimum": 0.1, "maximum": 1}},
             "additionalProperties": false},
         "outputSchema": {"type": "object",
            "properties": {"mimeType": {"type": "string"}, "format": {"type": "string"}, "bytes": {"type": "integer", "minimum": 0},
                "path": {"type": "string"}, "deterministic": {"type": "boolean"},
                "element": {"type": "string"}, "clip": {"type": "object"},
                "viewport": {"type": "object"}, "deviceScaleFactor": {"type": "number"},
                "size": {"type": "object", "properties": {"width": {"type": "integer"}, "height": {"type": "integer"}}, "required": ["width", "height"]},
                "url": {"type": "string"}, "checksum": {"type": "string"}, "sha256": {"type": "string"},
                "purpose": {"type": "string"}, "max_px": {"type": "integer", "minimum": 0}, "stability": {"type": "object"},
                "reducedMotionEmulated": {"type": "boolean"},
                "settled": {"type": "boolean"}, "settleTimeouts": {"type": "array"},
                "freeze": {"type": "object"}, "freezeMode": {"type": "string"},
                "fontsPending": {"type": "integer", "minimum": 0},
                 "motion": {"type": "array", "items": {"type": "string"}},
                 "paused": {"type": "array", "items": {"type": "string"}}},
            "required": ["mimeType", "bytes"], "additionalProperties": false},
         "annotations": {"readOnlyHint": false, "destructiveHint": true, "idempotentHint": false, "openWorldHint": false}},
        {"name": "click", "title": "Click",
         "description": "Click an element by CSS selector (first match) or AX ref (@eN from snapshot; exact). AX selector forms are also accepted and are uniqueness-mandatory: role=<role>, role=<role>[name=\"<accessible name>\"], name=\"<accessible name>\", text=\"<text>\" (exact visible text inside one element; when nested elements contain exactly that text the innermost one is the match) and label=\"<label text>\" (form control by its associated <label>). They are resolved fresh at action time on the accessibility tree browser_snapshot renders for the page itself (like a CSS selector, so a re-rendered element keeps answering while a snapshot-bound @eN would go stale; iframe content is not part of that tree - pass frame= to search inside a frame); names and text are whitespace-normalised and compared case-insensitively, and text= reads visible text while name=/label= read the accessible name. Zero matches is invalid_target/not_found naming the selector; more than one is invalid_target/ambiguous listing every candidate as @eN plus role and name - the first match is never taken. Every reply adds resolved {selector, ref, role, name}, where ref is that element's @eN in the current snapshot (null when the snapshot holds none). resolved.name is the name browser_snapshot prints for it (capped at 80 characters, or the fallback name of an unlabeled control), so a name copied out of a snapshot resolves. resolved.name is the name browser_snapshot prints for it (capped at 80 characters, or the fallback name of an unlabeled control). role= takes an ARIA role string such as button, generic, StaticText or Iframe (capital I), never a tag name; quote values with double quotes and escape an inner double quote as \". The click is exactly two CDP events at the element's exact float box centre: mousePressed then mouseReleased - no mouseMoved, no hover, no movement loop, no interpolation (with frame= pointing at a cross-process OOPIF, ONE positioning mouseMoved precedes the press, because the browser routes pointer input to a child renderer only after a move at that position; that is routing, not hover). hoverFirst:true sends ONE mouseMoved at that same point first, for pages whose handlers read hover state; the default is false. frame=<CDP frameId> from targets scopes to that iframe (same-process CSS selectors; a frame-scoped AX selector is resolved inside that frame's own accessibility tree and never against the page; a ref is actionable only in the frame whose own snapshot minted it (main-frame refs stay main-frame); an out-of-process frame with no mapped session is a typed error, never a main-frame click. button=left (default)|right|middle chooses the pointer button; a right click raises the engine's own contextmenu, and the page's menu (a DOM node it shows) is what the next snapshot reports. clickCount (default 1) is passed to the engine: 2 is a DOUBLE click, so the engine raises dblclick on the second press - no synthetic DOM event, no second-guessing. Existing calls are unchanged: no button and no clickCount is exactly the historic press+release pair with left/1). Pixel fallback: instead of a target, pass point={x,y} in viewport CSS pixels (for example coordinates read off a screenshot the caller took) and the click lands on whatever is under that point; point refuses combined with element/selector/target, and outside the viewport (with frame=, bounds-checked against the frame then mapped), before any input is sent; a point reply echoes point {x,y,space:viewport_css}, effect:unverified and navigated instead of resolved, because no element was resolved.",
         "inputSchema": {"type": "object", "properties": {"element": {"type": "string"}, "selector": {"type": "string"}, "target": {"type": "string"}, "timeoutMs": {"type": "integer", "minimum": 0}, "frame": {"type": "string"}, "hoverFirst": {"type": "boolean"}, "button": {"type": "string", "enum": ["left", "right", "middle"], "default": "left"}, "clickCount": {"type": "integer", "minimum": 1, "maximum": 3, "default": 1}, "modifiers": {"type": "array", "items": {"type": "string", "enum": ["Alt", "Control", "ControlOrMeta", "Meta", "Shift"]}, "description": "held keys during the press/release (Alt=1, Control=2, Meta=4, Shift=8; ControlOrMeta sends Control off macOS)"}, "point": {"type": "object", "properties": {"x": {"type": "number", "minimum": 0}, "y": {"type": "number", "minimum": 0}}, "required": ["x", "y"], "additionalProperties": false, "description": "viewport CSS pixel click (pixel-fallback grounding for surfaces with no resolvable element); mutually exclusive with element/selector/target; with frame= the point is frame-local CSS px (bounds-checked in-frame, then mapped)"}}, "additionalProperties": false},
         "outputSchema": {"type": "object",
            "properties": {"ok": {"type": "boolean"}, "dialog": {"type": "object"}, "note": {"type": "string"}, "actionability": {"type": "object"}, "point": {"type": "object"}, "frame": {"type": "string"}, "framePoint": {"type": "object"}, "effect": {"type": "string"}, "navigated": {"type": "boolean"},
                "resolved": {"type": "object",
                    "properties": {"selector": {"type": "string"}, "ref": {"type": ["string", "null"]},
                        "role": {"type": "string"}, "name": {"type": "string"}},
                    "required": ["selector", "ref", "role", "name"], "additionalProperties": false}},
            "required": ["ok"], "additionalProperties": false},
         "annotations": {"readOnlyHint": false, "destructiveHint": true, "idempotentHint": false, "openWorldHint": true}},
        {"name": "type", "title": "Type",
         "description": "Type text into an element by CSS selector (first match) or AX ref (@eN from snapshot; exact). AX selector forms are also accepted and are uniqueness-mandatory: role=<role>, role=<role>[name=\"<accessible name>\"], name=\"<accessible name>\", text=\"<text>\" (exact visible text inside one element; when nested elements contain exactly that text the innermost one is the match) and label=\"<label text>\" (form control by its associated <label>). They are resolved fresh at action time on the accessibility tree browser_snapshot renders for the page itself (like a CSS selector, so a re-rendered element keeps answering while a snapshot-bound @eN would go stale; iframe content is not part of that tree - pass frame= to search inside a frame); names and text are whitespace-normalised and compared case-insensitively, and text= reads visible text while name=/label= read the accessible name. Zero matches is invalid_target/not_found naming the selector; more than one is invalid_target/ambiguous listing every candidate as @eN plus role and name - the first match is never taken. Every reply adds resolved {selector, ref, role, name}, where ref is that element's @eN in the current snapshot (null when the snapshot holds none). resolved.name is the name browser_snapshot prints for it (capped at 80 characters, or the fallback name of an unlabeled control), so a name copied out of a snapshot resolves. resolved.name is the name browser_snapshot prints for it (capped at 80 characters, or the fallback name of an unlabeled control). role= takes an ARIA role string such as button, generic, StaticText or Iframe (capital I), never a tag name; quote values with double quotes and escape an inner double quote as \". frame=<CDP frameId> from targets scopes to that iframe (same-process CSS selectors; a frame-scoped AX selector is resolved inside that frame's own accessibility tree and never against the page; refs are main-frame only - with frame= use a CSS or AX selector; OOPIF without a mapped target is a typed error, never a main-frame type)",
         "inputSchema": {"type": "object", "properties": {
             "element": {"type": "string"}, "selector": {"type": "string"}, "target": {"type": "string"}, "timeoutMs": {"type": "integer", "minimum": 0}, "text": {"type": "string"}, "submit": {"type": "boolean"}, "slowly": {"type": "boolean", "description": "dispatch per-character key events (fires keydown handlers) instead of one insertText"}, "frame": {"type": "string"}},
             "required": ["text"], "additionalProperties": false},
         "outputSchema": {"type": "object",
            "properties": {"ok": {"type": "boolean"}, "valueLength": {"type": "integer", "minimum": 0}, "note": {"type": "string"}, "actionability": {"type": "object"},
                "resolved": {"type": "object",
                    "properties": {"selector": {"type": "string"}, "ref": {"type": ["string", "null"]},
                        "role": {"type": "string"}, "name": {"type": "string"}},
                    "required": ["selector", "ref", "role", "name"], "additionalProperties": false}},
            "required": ["ok"], "additionalProperties": false},
         "annotations": {"readOnlyHint": false, "destructiveHint": true, "idempotentHint": false, "openWorldHint": true}},
        {"name": "evaluate", "title": "Evaluate",
         "description": "Evaluate a JS expression in the page, await promises. Optional realm routing: target=<CDP targetId> evaluates in that target's realm (page, dedicated/shared worker, service worker); frame=<CDP frameId> evaluates in that iframe's realm (isolated world, works cross-origin). Without either, the active page's main frame. target and frame are mutually exclusive.",
         "inputSchema": {"type": "object", "properties": {"expression": {"type": "string"}, "target": {"type": "string"}, "frame": {"type": "string"}}, "required": ["expression"], "additionalProperties": false},
         "outputSchema": {"type": "object",
            "properties": {"value": {}, "void": {"type": "boolean"}, "dialog": {"type": "object"}, "note": {"type": "string"}},
            "required": ["value"], "additionalProperties": false},
         "annotations": {"readOnlyHint": false, "destructiveHint": true, "idempotentHint": false, "openWorldHint": true}},
        {"name": "wait_for", "title": "Wait For",
         "description": "Wait for a selector/text/textGone, a JS expression condition, a delay, or network idle (max 30s; time is the seconds spelling of ms). textGone waits for absence; text+textGone resolves on the first event. networkIdle:true waits for a quiet-network window of idleMs (default 500); a page that never goes idle returns the typed timeout. expression: polls the active page until the JS evaluates truthy (backoff cadence inside ms); expiry is the typed timeout.",
         "inputSchema": {"type": "object", "properties": {
             "selector": {"type": "string"}, "text": {"type": "string"}, "textGone": {"type": "string", "description": "wait until this body text is absent; with text, the first of the two events wins"}, "ms": {"type": "integer", "minimum": 0}, "time": {"type": "number", "minimum": 0, "description": "budget in seconds (Playwright spelling); ms wins when both are given"},
             "networkIdle": {"type": "boolean"}, "idleMs": {"type": "integer"}, "expression": {"type": "string"}},
             "minProperties": 1, "additionalProperties": false},
         "outputSchema": {"type": "object",
            "properties": {"ok": {"type": "boolean"}, "budgetMs": {"type": "integer"}, "waitedMs": {"type": "integer"}}, "required": ["ok"], "additionalProperties": false},
         "annotations": {"readOnlyHint": true, "destructiveHint": false, "idempotentHint": true, "openWorldHint": false}},
        {"name": "targets", "title": "Targets",
         "description": "List every CDP target with its stable id (pages, workers of all kinds) plus the active page's frame tree (main frame + nested iframes, each with its frameId), or make a page target current. action list (default)|select; select needs target=<targetId> (page targets only; worker realms are reached via evaluate target=).",
         "inputSchema": {"type": "object", "properties": {
             "action": {"type": "string", "enum": ["list", "select"]}, "target": {"type": "string"}},
             "additionalProperties": false},
         "outputSchema": {"type": "object",
            "properties": {"targets": {"type": "array"}, "frames": {"type": "array"},
                "tabs": {"type": "array"}, "ok": {"type": "boolean"}},
            "required": [], "additionalProperties": false,
            "anyOf": [{"required": ["targets"]}, {"required": ["tabs"]}]},
         "annotations": {"readOnlyHint": false, "destructiveHint": false, "idempotentHint": true, "openWorldHint": false}},
        {"name": "dialog", "title": "Dialog",
         "description": "JS-dialog policy and record. By default the reader auto-handles every alert/confirm/prompt/beforeunload with the policy (default accept) so a session never deadlocks; the dialog's own text is recorded. Set policy hold=true to record dialogs unanswered instead (the page script blocks), then action resolve answers the held dialog (needs accept bool, optional promptText). action get (default: last dialog + held flag + current policy)|policy (needs accept bool, optional promptText, optional hold)|resolve (needs accept bool).",
         "inputSchema": {"type": "object", "properties": {
             "action": {"type": "string", "enum": ["get", "policy", "resolve"]}, "accept": {"type": "boolean"}, "promptText": {"type": "string"}, "hold": {"type": "boolean", "description": "policy: hold dialogs unanswered for resolve instead of auto-handling"}, "holdTimeoutMs": {"type": "integer", "minimum": 0, "description": "policy: held-dialog expiry in ms (omitted derives from measured nav/RTT signals); expiry auto-answers from policy and marks heldExpired"}},
             "additionalProperties": false},
         "outputSchema": {"type": "object",
            "properties": {"dialog": {}, "held": {"type": "boolean"}, "heldExpired": {"type": "boolean"}, "ok": {"type": "boolean"}, "accepted": {"type": "boolean"}, "policy": {"type": "object",
                "properties": {"accept": {"type": "boolean"}, "promptText": {"type": "string"}, "hold": {"type": "boolean"}, "holdTimeoutMs": {"anyOf": [{"type": "integer"}, {"type": "null"}]}},
                "required": ["accept"], "additionalProperties": false}},
            "required": [], "additionalProperties": false},
         "annotations": {"readOnlyHint": false, "destructiveHint": false, "idempotentHint": true, "openWorldHint": false}},
        {"name": "history", "title": "History",
         "description": "Navigation history on the active page: back|forward step one entry, reload replays the current one. Returns the live url+title after the load settle; a step past the boundary is a typed error, never a silent no-op.",
         "inputSchema": {"type": "object", "properties": {
             "action": {"type": "string", "enum": ["back", "forward", "reload"]}}, "required": ["action"], "additionalProperties": false},
         "outputSchema": {"type": "object",
            "properties": {"ok": {"type": "boolean"}, "url": {"type": "string"}, "title": {"type": "string"}},
            "required": ["ok", "url", "title"], "additionalProperties": false},
         "annotations": {"readOnlyHint": false, "destructiveHint": false, "idempotentHint": false, "openWorldHint": true}},
        {"name": "network", "title": "Network",
         "description": "Observable network: captured requests/responses (method, url, status, resource type, timing) since the Network domain was first enabled, cap 500. action get (default)|drain|clear|detail; filter is a plain substring matched against the url, regex is a JS RegExp (bare pattern or /pat/flags) matched against the url, both combine (AND); static=false excludes static-resource entries (script, stylesheet, image, font, media, manifest), static=true or omitted keeps every entry; limit caps returned (default 100). Every listed entry carries a 1-based index (position in the full ring); action detail with index (and optional part request-headers|request-body|response-headers|response-body) returns that entry's captured headers and live-fetched response body.",
         "inputSchema": {"type": "object", "properties": {
             "action": {"type": "string", "enum": ["get", "drain", "clear", "detail", "route", "mock", "abort", "offline", "restore"]}, "filter": {"type": "string"}, "regex": {"type": "string", "description": "JS RegExp over the url (bare or /pat/flags)"}, "static": {"type": "boolean", "description": "get: false excludes static-resource entries (script/stylesheet/image/font/media/manifest); omitted or true includes all"}, "index": {"type": "integer", "minimum": 1, "description": "detail: 1-based entry index from a get list"}, "part": {"type": "string", "enum": ["request-headers", "request-body", "response-headers", "response-body"], "description": "detail: return only this part"}, "limit": {"type": "integer"},
             "blockedUrls": {"type": "array", "items": {"type": "string"}}},
             "additionalProperties": false},
         "outputSchema": {"type": "object",
            "properties": {"entries": {"type": "array"}, "count": {"type": "integer"},
                "total": {"type": "integer"}, "cap": {"type": "integer"}, "cleared": {"type": "integer"}},
            "required": ["cap"], "additionalProperties": false},
         "annotations": {"readOnlyHint": false, "destructiveHint": false, "idempotentHint": false, "openWorldHint": false}},
        {"name": "cdp", "title": "CDP",
         "description": "Raw CDP escape hatch: send any protocol method with params on the browser-level connection or on one named session. Returns the raw CDP result; a CDP error reply is a tool error (isError), never a protocol error.",
         "inputSchema": {"type": "object", "properties": {
             "method": {"type": "string"}, "params": {"type": "object"}, "session": {"type": "string"}},
             "required": ["method"], "additionalProperties": false},
         "outputSchema": {"type": "object",
            "properties": {"result": {}}, "required": ["result"], "additionalProperties": false},
         "annotations": {"readOnlyHint": false, "destructiveHint": true, "idempotentHint": false, "openWorldHint": true}},
        {"name": "console", "title": "Console",
         "description": "Console capture: buffered console messages + uncaught exceptions, each {type,text,url,line,ts}. Ring buffer, cap 200. action get (default)|drain|clear; limit caps returned (default 100); level=error|warning|info|debug keeps messages at or above that severity (error > warning > info/log > debug/verbose).",
         "inputSchema": {"type": "object", "properties": {
             "action": {"type": "string", "enum": ["get", "drain", "clear"]}, "limit": {"type": "integer"}, "level": {"type": "string", "enum": ["error", "warning", "info", "debug"], "description": "minimum severity to return (inclusive of more severe)"}},
             "additionalProperties": false},
         "outputSchema": {"type": "object",
            "properties": {"messages": {"type": "array"}, "count": {"type": "integer"},
                "total": {"type": "integer"}, "cap": {"type": "integer"}, "cleared": {"type": "integer"}},
            "required": ["cap"], "additionalProperties": false},
         "annotations": {"readOnlyHint": false, "destructiveHint": false, "idempotentHint": false, "openWorldHint": false}},
        {"name": "upload", "title": "Upload",
         "description": "Set files on an <input type=file> by CSS selector (first match) or AX ref (@eN from snapshot; exact). AX selector forms are also accepted and are uniqueness-mandatory: role=<role>, role=<role>[name=\"<accessible name>\"], name=\"<accessible name>\", text=\"<text>\" (exact visible text; the innermost element wins when nested ones contain it) and label=\"<label text>\" (form control by its associated <label>), resolved fresh at action time on the accessibility tree of the page itself (iframe content is not in that tree - pass frame= to search inside a frame) with whitespace-normalised, case-insensitive comparison; zero matches is invalid_target/not_found, more than one is invalid_target/ambiguous with every candidate as @eN plus role and name, and the reply adds resolved {selector, ref, role, name}. resolved.name is the name browser_snapshot prints for it (capped at 80 characters, or the fallback name of an unlabeled control). role= takes an ARIA role string such as button, generic, StaticText or Iframe (capital I), never a tag name; quote values with double quotes and escape an inner double quote as \". paths[] must exist locally. frame=<CDP frameId> from targets scopes to that iframe (same-process CSS selectors; a frame-scoped AX selector is resolved inside that frame's own accessibility tree and never against the page; refs are main-frame only - with frame= use a CSS or AX selector; OOPIF without a mapped target is a typed error, never a main-frame upload). With NO element, upload instead answers a pending file chooser (Page.fileChooserOpened from a trusted click that opened one): paths[] land on the chooser's input, an empty paths[] cancels/dismisses it, and no pending chooser is a typed invalid_target/not_found. frame= needs an element.",
         "inputSchema": {"type": "object", "properties": {
             "element": {"type": "string"}, "selector": {"type": "string"}, "target": {"type": "string"}, "paths": {"type": "array", "items": {"type": "string"}}, "frame": {"type": "string"}, "maxBytes": {"type": "integer", "minimum": 0}},
             "required": ["paths"], "additionalProperties": false},
         "outputSchema": {"type": "object",
            "properties": {"ok": {"type": "boolean"}, "files": {"type": "integer"}, "maxBytes": {"type": "integer"},
                "chooser": {"type": "object"}, "cancelled": {"type": "boolean"},
                "resolved": {"type": "object",
                    "properties": {"selector": {"type": "string"}, "ref": {"type": ["string", "null"]},
                        "role": {"type": "string"}, "name": {"type": "string"}},
                    "required": ["selector", "ref", "role", "name"], "additionalProperties": false}},
            "required": ["ok", "files"], "additionalProperties": false},
         "annotations": {"readOnlyHint": false, "destructiveHint": true, "idempotentHint": true, "openWorldHint": false}},
        {"name": "fetch_text", "title": "Fetch Text",
         "description": "Fast plain-HTTP GET with no browser; HTML stripped to text",
         "inputSchema": {"type": "object", "properties": {"url": {"type": "string"}}, "required": ["url"], "additionalProperties": false},
         "outputSchema": {"type": "object",
            "properties": {"text": {"type": "string"}, "url": {"type": "string"}, "chars": {"type": "integer"}, "truncated": {"type": "boolean"}, "capBytes": {"type": "integer"}, "timeoutMs": {"type": "integer"}},
            "required": ["text", "url", "chars"], "additionalProperties": false},
         "annotations": {"readOnlyHint": true, "destructiveHint": false, "idempotentHint": true, "openWorldHint": true}},
        {"name": "hover", "title": "Hover",
         "description": "Hover over an element by CSS selector (first match) or AX ref (@eN from snapshot; exact). AX selector forms are also accepted and are uniqueness-mandatory: role=<role>, role=<role>[name=\"<accessible name>\"], name=\"<accessible name>\", text=\"<text>\" (exact visible text inside one element; when nested elements contain exactly that text the innermost one is the match) and label=\"<label text>\" (form control by its associated <label>), resolved fresh at action time on the accessibility tree of the page itself (iframe content is not in that tree - pass frame= to search inside a frame) with whitespace-normalised, case-insensitive comparison; zero matches is invalid_target/not_found, more than one is invalid_target/ambiguous with every candidate as @eN plus role and name, and the reply adds resolved {selector, ref, role, name}. resolved.name is the name browser_snapshot prints for it (capped at 80 characters, or the fallback name of an unlabeled control). role= takes an ARIA role string such as button, generic, StaticText or Iframe (capital I), never a tag name; quote values with double quotes and escape an inner double quote as \". frame=<CDP frameId> from targets scopes to that iframe (same-process CSS selectors; a frame-scoped AX selector is resolved inside that frame's own accessibility tree and never against the page; refs are main-frame only - with frame= use a CSS or AX selector; OOPIF without a mapped target is a typed error, never a main-frame hover). Pixel fallback: instead of an element, pass point={x,y} in viewport CSS pixels (with frame=, frame-local CSS px bounds-checked in-frame then mapped); point refuses combined with element/selector/target and outside the viewport",
         "inputSchema": {"type": "object", "properties": {"element": {"type": "string"}, "frame": {"type": "string"}, "point": {"type": "object", "properties": {"x": {"type": "number", "minimum": 0}, "y": {"type": "number", "minimum": 0}}, "required": ["x", "y"], "additionalProperties": false, "description": "viewport CSS pixel hover (pixel-fallback grounding); mutually exclusive with element/selector/target; with frame= the point is frame-local CSS px"}}, "additionalProperties": false},
         "outputSchema": {"type": "object",
            "properties": {"ok": {"type": "boolean"}, "point": {"type": "object"}, "frame": {"type": "string"}, "framePoint": {"type": "object"}, "resolved": {"type": "object",
                "properties": {"selector": {"type": "string"}, "ref": {"type": ["string", "null"]},
                    "role": {"type": "string"}, "name": {"type": "string"}},
                "required": ["selector", "ref", "role", "name"], "additionalProperties": false}},
            "required": ["ok"], "additionalProperties": false},
         "annotations": {"readOnlyHint": false, "destructiveHint": false, "idempotentHint": true, "openWorldHint": true}},
        {"name": "select", "title": "Select",
         "description": "Choose a <select> option by value (preferred) or visible text; element is a CSS selector or AX ref (@eN). AX selector forms are also accepted and are uniqueness-mandatory: role=<role>, role=<role>[name=\"<accessible name>\"], name=\"<accessible name>\", text=\"<text>\" (exact visible text; the innermost element wins when nested ones contain it) and label=\"<label text>\", resolved fresh at action time on the accessibility tree of the page itself (iframe content is not in that tree - pass frame= to search inside a frame) with whitespace-normalised, case-insensitive comparison; zero matches is invalid_target/not_found, more than one is invalid_target/ambiguous with every candidate as @eN plus role and name, and the reply adds resolved {selector, ref, role, name}. resolved.name is the name browser_snapshot prints for it (capped at 80 characters, or the fallback name of an unlabeled control). role= takes an ARIA role string such as button, generic, StaticText or Iframe (capital I), never a tag name; quote values with double quotes and escape an inner double quote as \". frame=<CDP frameId> from targets scopes to that iframe (same-process CSS selectors; a frame-scoped AX selector is resolved inside that frame's own accessibility tree and never against the page; refs are main-frame only - with frame= use a CSS or AX selector; OOPIF without a mapped target is a typed error, never a main-frame select)",
         "inputSchema": {"type": "object", "properties": {
             "element": {"type": "string"}, "selector": {"type": "string"}, "target": {"type": "string"}, "timeoutMs": {"type": "integer", "minimum": 0}, "value": {"type": "string"}, "text": {"type": "string"}, "frame": {"type": "string"}},
             "additionalProperties": false},
         "outputSchema": {"type": "object",
            "properties": {"ok": {"type": "boolean"}, "actionability": {"type": "object"}, "resolved": {"type": "object",
                "properties": {"selector": {"type": "string"}, "ref": {"type": ["string", "null"]},
                    "role": {"type": "string"}, "name": {"type": "string"}},
                "required": ["selector", "ref", "role", "name"], "additionalProperties": false}},
            "required": ["ok"], "additionalProperties": false},
         "annotations": {"readOnlyHint": false, "destructiveHint": false, "idempotentHint": true, "openWorldHint": false}},
        {"name": "key", "title": "Key",
         "description": "Press a named key (Enter, Tab, Escape, Backspace, ArrowDown, ...) on the focused element. Combos with '+' (Ctrl+A, Shift+Tab, Alt+F4, Meta+C; case-insensitive modifiers, last token is the base key) hold modifiers (Alt=1/Ctrl=2/Meta=4/Shift=8); with Ctrl/Meta/Alt held the base dispatches as rawKeyDown with no text (Ctrl+A never inserts text)",
         "inputSchema": {"type": "object", "properties": {"key": {"type": "string", "minLength": 1}}, "required": ["key"], "additionalProperties": false},
         "outputSchema": {"type": "object",
            "properties": {"ok": {"type": "boolean"}, "readback": {"type": "object"}}, "required": ["ok"], "additionalProperties": false},
         "annotations": {"readOnlyHint": false, "destructiveHint": true, "idempotentHint": false, "openWorldHint": true}},
        {"name": "viewport", "title": "Viewport",
         "description": "Set the page viewport in CSS pixels (Emulation.setDeviceMetricsOverride) and return the applied metrics plus a live read-back of window.innerWidth/innerHeight/devicePixelRatio, so an override the engine ignored cannot read as success. reset:true clears the override and restores the engine default (width/height are then ignored). The override is replayed on every new tab.",
         "inputSchema": {"type": "object", "properties": {
             "width": {"type": "integer"}, "height": {"type": "integer"},
             "deviceScaleFactor": {"type": "number"}, "mobile": {"type": "boolean"},
             "colorScheme": {"enum": ["light", "dark", null], "description": "media emulation: omitted leaves the current value, null clears it back to the engine default"},
             "reducedMotion": {"enum": ["reduce", "no-preference", null]},
             "forcedColors": {"enum": ["active", "none", null]},
             "contrast": {"enum": ["more", "no-preference", null]},
             "media": {"enum": ["screen", "print", null]},
             "features": {"type": "object", "additionalProperties": {"type": ["string", "null"]}, "description": "arbitrary media features {name: value}, null clears one"},
             "reset": {"type": "boolean"}},
             "additionalProperties": false},
         "outputSchema": {"type": "object",
            "properties": {"applied": {}, "readback": {"type": "object"},
                "matched": {"type": "boolean"}, "reset": {"type": "boolean"}, "note": {"type": "string"}},
            "required": ["readback"], "additionalProperties": false},
         "annotations": {"readOnlyHint": false, "destructiveHint": false, "idempotentHint": true, "openWorldHint": false}},
        {"name": "tabs", "title": "Tabs",
         "description": "List, open, close, or select browser tabs (pages)",
         "inputSchema": {"type": "object", "properties": {
             "action": {"type": "string", "enum": ["list", "new", "select", "close"]}, "url": {"type": "string"}, "index": {"type": "integer"}, "targetId": {"type": "string"}, "titleContains": {"type": "string"}},
             "required": ["action"], "additionalProperties": false},
         "outputSchema": {"type": "object",
            "properties": {"tabs": {"type": "array"}, "ok": {"type": "boolean"}},
            "required": ["tabs", "ok"], "additionalProperties": false},
         "annotations": {"readOnlyHint": false, "destructiveHint": true, "idempotentHint": false, "openWorldHint": true}},
        {"name": "close", "title": "Close",
         "description": "Shut down the browser (owned process tree) or detach from an attached external engine (GLADIUS_CDP_URL; engine left running)",
         "inputSchema": {"type": "object", "properties": {}, "additionalProperties": false},
         "outputSchema": {"type": "object",
            "properties": {"ok": {"type": "boolean"}}, "required": ["ok"], "additionalProperties": false},
         "annotations": {"readOnlyHint": false, "destructiveHint": true, "idempotentHint": true, "openWorldHint": false}}
    ]});
    {
        let tools = listed["tools"].as_array_mut().expect("tools array");
        let pos = tools
            .iter()
            .position(|t| t.get("name").and_then(|v| v.as_str()) == Some("tabs"))
            .expect("tabs tool")
            + 1;
        tools.insert(pos, json!({"name": "storage", "title": "Storage",
          "description": "Cookies + Web Storage in one call. action get|set|clear|save|load (default get); scope cookies|localStorage|sessionStorage|all (default all). save/load persist a versioned JSON file (replies carry counts/bytes/origin only, never values); load enforces an origin match unless force:true. allSites:true widens cookie get to every site and cookie clear to the whole profile (clear with allSites on an attached engine needs confirm:true). redact:true masks get values. sessionStorage is tab-scoped (clears with the tab) while localStorage persists.",
          "inputSchema": {"type": "object", "properties": {
              "action": {"type": "string"}, "scope": {"type": "string"},
              "cookies": {"type": "array", "items": {"type": "object"}}, "items": {"type": "object"},
              "path": {"type": "string"}, "allSites": {"type": "boolean"},
              "redact": {"type": "boolean"}, "overwrite": {"type": "boolean"},
              "force": {"type": "boolean"}, "confirm": {"type": "boolean"}},
              "additionalProperties": false},
          "outputSchema": {"type": "object",
             "properties": {"ok": {"type": "boolean"}, "action": {"type": "string"},
                 "scope": {"type": "string"}, "url": {"type": "string"}, "origin": {"type": "string"},
                 "cookies": {"type": "array"}, "localStorage": {"type": "object"}, "sessionStorage": {"type": "object"},
                 "counts": {"type": "object"}, "set": {"type": "object"}, "cleared": {"type": "object"},
                 "failed": {"type": "array"}, "applied": {"type": "object"},
                 "path": {"type": "string"}, "bytes": {"type": "integer"},
                 "fileOrigin": {"type": "string"}, "redacted": {"type": "boolean"}, "note": {"type": "string"}},
             "required": ["ok", "action"], "additionalProperties": false},
          "annotations": {"readOnlyHint": false, "destructiveHint": true, "idempotentHint": false, "openWorldHint": false}}));
        let at = tools
            .iter()
            .position(|t| t.get("name").and_then(|v| v.as_str()) == Some("close"))
            .unwrap_or(tools.len());
        tools.insert(at, json!({"name": "assert_layout", "title": "Assert Layout",
          "description": "Prove geometry without pixels: one call, one or many targets (ref @eN and/or CSS selector, string or array), several checks. Checks: exists (default true; false asserts absence), visible (a real box, not display:none/visibility:hidden/collapse, opacity>0), stableFrames (N animation frames, identical bbox), box {x,y,w,h,tolerance} in VIEWPORT CSS px from DOM.getBoxModel, hitTarget (elementFromPoint at the exact centre is the target or a descendant - the same guard click uses), computed (subset of getComputedStyle, string-exact), noOverflow (scrollWidth/Height <= clientWidth/Height + tolerance), inViewport (whole box inside the visual viewport). Returns per-check {target, check, pass, expected, actual, delta} plus an overall pass. deterministic:true measures under the same freeze a deterministic screenshot uses (animation:none, WAAPI/SMIL/media held, frames and open shadow roots walked) and echoes freezeApplied:true - the ONLY way to compare geometry with a deterministic capture, because that capture measures the animation-off state. screenshotOnFail:true adds one deterministic capture's path/bytes/checksum. Values are engine measurements (DOM.getBoxModel + Runtime.evaluate), never guesses. frame=<CDP frameId> from targets scopes every measurement to that iframe's realm (CSS selectors; refs are main-frame only); the main frame is measured when frame is absent. Headless + CDP only: no OS cursor, no OS keyboard, no window, no foreground tab.",
          "inputSchema": {"type": "object", "properties": {
              "ref": {"oneOf": [{"type": "string"}, {"type": "array", "items": {"type": "string"}}]},
              "selector": {"oneOf": [{"type": "string"}, {"type": "array", "items": {"type": "string"}}]},
              "checks": {"type": "object", "properties": {
                  "exists": {"type": "boolean"}, "visible": {"type": "boolean"},
                  "stableFrames": {"type": "integer", "minimum": 1},
                  "box": {"type": "object", "properties": {
                      "x": {"type": "number"}, "y": {"type": "number"},
                      "w": {"type": "number"}, "h": {"type": "number"},
                      "tolerance": {"type": "number"}}, "additionalProperties": false},
                  "hitTarget": {"type": "boolean"},
                  "computed": {"type": "object"},
                  "noOverflow": {"oneOf": [{"type": "boolean"}, {"type": "number"},
                      {"type": "object", "properties": {"tolerance": {"type": "number"}}, "additionalProperties": false}]},
                  "inViewport": {"type": "boolean"}},
                  "additionalProperties": false},
              "screenshotOnFail": {"type": "boolean"},
              "screenshotPath": {"type": "string"},
              "deterministic": {"type": "boolean"}, "frame": {"type": "string"}},
              "additionalProperties": false},
          "outputSchema": {"type": "object",
             "properties": {"pass": {"type": "boolean"}, "checks": {"type": "array"},
                 "targets": {"type": "array"}, "screenshot": {"type": "object"},
                 "freezeApplied": {"type": "boolean"}},
             "required": ["pass", "checks", "targets"], "additionalProperties": false},
          "annotations": {"readOnlyHint": false, "destructiveHint": false, "idempotentHint": false, "openWorldHint": false}}));
        tools.insert(at + 1, json!({"name": "layout", "title": "Layout",
          "description": "The where-is-it-actually primitive: every match of a selector or ref list with its viewport rect, page-coordinate box (DOM.getBoxModel), content quad count, scroll size (scrollWidth/Height vs clientWidth/Height), computed display/visibility/opacity, a z-order hint (paint order, z-index, position, stacking-context flag) and every detected overlapping pair with its intersection rect and area (includeOverlaps default true). frame=<CDP frameId> from targets scopes every measurement to that iframe's realm (CSS selectors; refs are main-frame only); the main frame is measured when frame is absent. Read-only; engine measurements only. Headless + CDP only: no OS input, no window.",
          "inputSchema": {"type": "object", "properties": {
              "ref": {"oneOf": [{"type": "string"}, {"type": "array", "items": {"type": "string"}}]},
              "selector": {"oneOf": [{"type": "string"}, {"type": "array", "items": {"type": "string"}}]},
              "includeOverlaps": {"type": "boolean"}, "frame": {"type": "string"}},
              "additionalProperties": false},
          "outputSchema": {"type": "object",
             "properties": {"elements": {"type": "array"}, "overlaps": {"type": "array"},
                 "viewport": {"type": "object"}, "count": {"type": "integer"},
                 "requested": {"type": "integer"}},
             "required": ["elements", "overlaps", "viewport"], "additionalProperties": false},
          "annotations": {"readOnlyHint": true, "destructiveHint": false, "idempotentHint": true, "openWorldHint": false}}));
        tools.insert(at + 2, json!({"name": "hit", "title": "Hit Test",
          "description": "Point hit-test (read-only): what would receive a trusted click at x/y WITHOUT sending input - document.elementFromPoint plus the elementsFromPoint stack (topmost first, capped by the derived misc take). Each entry: tag, id, class (120 chars), role attribute, aria-label, innerText snippet (80 chars), viewport rect (1dp), visible (a real box, not display:none/visibility:hidden), computed pointer-events. Elements with pointer-events:none are already excluded by elementsFromPoint, so the stack is click-receivable order. x/y are viewport CSS px; frame=<CDP frameId> makes them frame-relative and probes that frame's realm (the reply echoes frame and point.space=frame_css). Outside the viewport or frame is a typed refusal. Shadow-DOM internals are not pierced (document-level hit only). Headless + CDP only: no OS cursor, no input sent.",
          "inputSchema": {"type": "object", "properties": {
              "x": {"type": "number"}, "y": {"type": "number"}, "frame": {"type": "string"}},
              "required": ["x", "y"], "additionalProperties": false},
          "outputSchema": {"type": "object",
             "properties": {"point": {"type": "object"}, "frame": {"type": "string"},
                 "hit": {"type": "object"}, "stack": {"type": "array"}},
             "required": ["point", "hit", "stack"], "additionalProperties": false},
          "annotations": {"readOnlyHint": true, "destructiveHint": false, "idempotentHint": true, "openWorldHint": false}}));
        tools.insert(at + 3, json!({"name": "visual", "title": "Visual Baselines",
          "description": "Deterministic visual-regression baselines under GLADIUS_VISUAL_DIR (default %LOCALAPPDATA%/gladius/visual on Windows, never the caller's cwd), names sanitised to [A-Za-z0-9._-]. The store is capped at 500 baselines and 500 .diff.png by-products (GLADIUS_VISUAL_CAP overrides both): a save at the cap is a typed refusal naming `visual delete` and GLADIUS_VISUAL_CAP, never a silent eviction, while overwriting a stored baseline is always allowed; .diff.png files are the only by-products aged out automatically (oldest first) and `list` reports dir, count, cap and diffCount. action save captures a deterministic PNG named <name> plus <name>.meta.json (browser, viewport, deviceScaleFactor, url, checksum, createdAt). frame=<CDP frameId> from targets scopes a save/compare capture to that iframe's box and reports the clip used; refs are main-frame only and the main frame is captured when frame is absent. element= (a CSS selector, an AX selector form, or an @eN ref) captures exactly that element's border box for save/compare, and clip={x,y,width,height} captures exactly that page-coordinate region (CSS px from the document origin, the same space element boxes report); the reply echoes element and the clip used. element and clip are two framings of one capture and are refused together, each is refused together with fullPage:true, and clip is refused together with frame= (a clip is already in main-frame page coordinates, so it cannot also scope to a frame); an @eN ref together with frame= is refused by name (refs are main-frame only - with frame= use a CSS or AX selector, which resolves inside that frame and maps to the main page clip). A hidden, detached or box-less element is a typed not_actionable/hidden refusal, an unknown ref a typed stale_ref, and a missing element a typed invalid_target/not_found - a region is never silently widened to the full page. element/clip are refused on list/delete, where they would mean nothing. compare captures the same deterministic shot and diffs it against the baseline in a scratch headless target created with background:true (the engine decodes both PNGs onto a canvas - no new runtime dependency), returning two separate verdicts plus the numbers: pixelsIdentical (checksum == baselineChecksum, a fact about the bytes, never a judgement) and passWithinTolerance (the whole predicate: no size mismatch, diffPixels/maxDiffPixels, ratio/maxDiffRatio, ignoredPixels when allowIgnoredAA is off, and environment.match when requireEnvironmentMatch is on). pass is an ALIAS of passWithinTolerance, always equal to it, kept for 0.7.x clients; it means 'the diff is within the requested tolerance', never 'the images are the same'. Also returned: diffPixels, totalPixels, ratio, bbox, maxChannelDelta, baselinePath, diffPath and environment {match, known, unknownAxes, baseline, current}; the environment compares browser major AND full version, viewport, deviceScaleFactor, platform, user agent, colour scheme, forced colours, contrast and reduced-motion preferences, the installed-font fingerprint and the scrollbar width - all read live - and any mismatch adds a baseline_environment_mismatch warning (not a failure unless requireEnvironmentMatch:true), while an axis a 0.7.x sidecar does not record is named in unknownAxes and reported as baseline_environment_unknown_axes, never as a silent match. Anti-aliasing is subtracted by a deterministic rule - a candidate whose 3x3 luminance neighbourhood has >=32 levels of contrast in BOTH images is suppressed when its 4-connected component is no larger than minDiffCluster (default 2) - and that subtraction does NOT pass by default: allowIgnoredAA:true is the explicit opt-in that re-admits it, and the warning always names the count and the flag. The threshold is never raised for tolerance. antialias (default true) and includeAA (default false) are inverses. threshold is a per-channel fraction of the 0-255 range (default 0.1), maxDiffPixels/maxDiffRatio set the pass bar (default 0/0), maskRects skip regions and are metered (maskRectsApplied echoes the clipped rects, maskedPixels counts their union, maskCoverageRatio is that over totalPixels, a rect that clips away is named mask_rect_dropped and coverage over 10% warns mask_coverage); update:true rewrites the baseline and its sidecar; list and delete manage them. compare opens and closes one scratch target on the connected engine, always created with background:true so it never activates (on an external attach that is a real extra tab for a moment); an engine that refuses a background target is refused with a typed scratch_background_unsupported error, never retried in the foreground. Headless + CDP only: no OS input, no window.",
          "inputSchema": {"type": "object", "properties": {
              "action": {"type": "string", "enum": ["save", "compare", "list", "delete"]},
              "name": {"type": "string"}, "fullPage": {"type": "boolean"},
              "element": {"type": "string", "description": "CSS selector, AX selector form, or @eN ref (main frame only): capture that element's border box on save/compare"},
              "clip": {"type": "object", "description": "page-coordinate region to capture on save/compare",
                  "properties": {"x": {"type": "number"}, "y": {"type": "number"},
                      "width": {"type": "number", "exclusiveMinimum": 0},
                      "height": {"type": "number", "exclusiveMinimum": 0}},
                  "required": ["x", "y", "width", "height"], "additionalProperties": false},
               "frame": {"type": "string"},
              "threshold": {"type": "number"}, "maxDiffPixels": {"type": "integer"},
              "maxDiffRatio": {"type": "number"},
              "antialias": {"type": "boolean"},
              "includeAA": {"type": "boolean"},
              "allowIgnoredAA": {"type": "boolean"},
              "minDiffCluster": {"type": "integer", "minimum": 0},
              "requireEnvironmentMatch": {"type": "boolean"},
              "maskRects": {"type": "array", "items": {"type": "object", "properties": {
                  "x": {"type": "number"}, "y": {"type": "number"},
                  "w": {"type": "number"}, "h": {"type": "number"}},
                  "required": ["x", "y", "w", "h"], "additionalProperties": false}},
              "update": {"type": "boolean"}},
              "required": ["action"], "additionalProperties": false},
          "outputSchema": {"type": "object",
             "properties": {"ok": {"type": "boolean"}, "action": {"type": "string"},
                 "name": {"type": "string"},
                 "pixelsIdentical": {"type": "boolean"},
                 "passWithinTolerance": {"type": "boolean"},
                 "pass": {"type": "boolean"}, "updated": {"type": "boolean"},
                 "diffPixels": {"type": "integer"}, "totalPixels": {"type": "integer"},
                 "ratio": {"type": "number"},
                 "bbox": {"type": ["object", "null"]},
                 "maxChannelDelta": {"type": "integer"}, "baselinePath": {"type": "string"},
                 "diffPath": {"type": ["string", "null"]}, "bytes": {"type": "integer"},
                 "path": {"type": "string"}, "metaPath": {"type": "string"},
                 "antialias": {"type": "boolean"}, "minDiffCluster": {"type": "integer"},
                 "ignoredPixels": {"type": "integer"}, "ignoredClusters": {"type": "integer"},
                 "maskedPixels": {"type": "integer"}, "maskCoverageRatio": {"type": "number"},
                 "maskRectsApplied": {"type": "array"},
                 "scratchBackground": {"type": "boolean"},
                 "settled": {"type": "boolean"}, "settleTimeouts": {"type": "array"},
                 "environment": {"type": "object"},
                 "warning": {"type": ["string", "null"]},
                 "checksum": {"type": "string"}, "baselineChecksum": {"type": "string"},
                 "viewport": {"type": "object"}, "url": {"type": "string"},
                 "baselines": {"type": "array"}, "dir": {"type": "string"},
                 "count": {"type": "integer"}, "cap": {"type": "integer"},
                 "diffCount": {"type": "integer"}, "deleted": {"type": "array"},
                 "sizeMismatch": {"type": "boolean"}, "size": {"type": "object"},
                 "threshold": {"type": "number"}, "maxDiffPixels": {"type": "integer"},
                 "maxDiffRatio": {"type": "number"}, "fullPage": {"type": "boolean"},
                  "frame": {"type": "string"}, "clip": {"type": "object"},
                 "element": {"type": "string"}},
             "required": ["ok", "action"], "additionalProperties": false},
          "annotations": {"readOnlyHint": false, "destructiveHint": true, "idempotentHint": false, "openWorldHint": false}}));
        tools.insert(at + 3, json!({"name": "drag", "title": "Drag",
          "description": "Drag from one element (or point) to another with real trusted input: one positioning Input.dispatchMouseEvent mouseMoved at the source, one mousePressed there, `steps` interpolated mouseMoved events with buttons:1, then mouseReleased at the target. The opening move is what routes pointer input to the renderer that owns the source (a cross-process frame receives nothing without it - measured), and the move at the source is also what starts a drag. from/to are a CSS selector (first match), an @eN ref from snapshot, or an AX selector (role=/name=/text=/label=); fromPoint/toPoint {x,y} in viewport CSS px stand in for an element on either side, so a drag between bare coordinates needs no DOM at all. Both endpoints run the same visibility/occlusion preflight click uses: a hidden or occluded endpoint is a typed not_actionable refusal and NOTHING is dispatched. Every event is trusted, so the engine's own HTML5 drag-and-drop machinery and the page's pointer handlers both fire - no synthetic DragEvent, no DataTransfer construction, no .value writes. steps (default 8, 2-64) splits the path into that many move events. Reply: the two points, the events dispatched and the step count. frame=<CDP frameId> resolves from/to inside that iframe (CSS or AX selectors; refs are main-frame only) and the dispatch point is mapped to main-viewport coordinates. Optional dataTransfer is an object of mime type to string data: with it, the drag runs through CDP drag interception (Input.setInterceptDrags / Input.dispatchDragEvent, always restored on success, error and cancel). The page's own dragstart still fires trusted from the real press/move path, but its DataTransfer is empty - CDP has no dragstart dispatch and the supplied items are not attached to a native dragstart. The items reach the page only in the CDP-dispatched dragEnter, dragOver and drop handlers, where both the mime types and the string values are readable. Reply adds dragEvents and echoes dataTransfer. drop:true turns drag into a drop with no press: to/toPoint is the target, data is a mime type -> string map and paths[] are local files delivered as File items (CDP DragData.files path strings; the engine reads each file at dispatch and derives name/size); at least one of data/paths is required, dragEnter/dragOver/drop are dispatched at the target through the same CDP interception, and the reply carries dropped:true, files count and the echoed data.",
          "inputSchema": {"type": "object", "properties": {
              "from": {"type": "string"}, "to": {"type": "string"},
              "fromPoint": {"type": "object", "properties": {"x": {"type": "number"}, "y": {"type": "number"}}, "required": ["x", "y"], "additionalProperties": false},
              "toPoint": {"type": "object", "properties": {"x": {"type": "number"}, "y": {"type": "number"}}, "required": ["x", "y"], "additionalProperties": false},
              "steps": {"type": "integer", "minimum": 2},
              "maxBytes": {"type": "integer", "minimum": 0, "description": "drop mode: per-file byte cap overriding the derived cap"},
               "dataTransfer": {"type": "object", "description": "mime type -> string data"},
               "drop": {"type": "boolean", "description": "drop mode: no press, dispatch dragEnter/dragOver/drop at to with data and/or paths"},
               "data": {"type": "object", "description": "drop mode: mime type -> string data"},
               "paths": {"type": "array", "items": {"type": "string"}, "description": "drop mode: local files delivered as File items"},
              "frame": {"type": "string"}},
              "additionalProperties": false},
          "outputSchema": {"type": "object",
             "properties": {"ok": {"type": "boolean"},
                 "from": {"type": "object"}, "to": {"type": "object"},
                 "events": {"type": "integer", "minimum": 0},
                 "steps": {"type": "integer", "minimum": 0},
                  "dragEvents": {"type": "integer", "minimum": 0},
                  "dropped": {"type": "boolean"}, "files": {"type": "integer", "minimum": 0},
                  "data": {"type": "object"},
                  "dataTransfer": {"type": "object"}},
             "required": ["ok", "from", "to", "events", "steps"], "additionalProperties": false},
          "annotations": {"readOnlyHint": false, "destructiveHint": true, "idempotentHint": false, "openWorldHint": true}}));
        tools.insert(at + 4, json!({"name": "wheel", "title": "Wheel",
          "description": "Scroll with real trusted input: ONE Input.dispatchMouseEvent of type mouseWheel at (x,y) - viewport CSS px, default the viewport centre - carrying deltaX/deltaY in pixels. The page's own scroll machinery runs (smooth scrolling, scroll listeners, nested scroll containers, whatever the page uses), so this is not window.scrollBy and not a synthetic WheelEvent. The reply reads scrollX/scrollY back after a bounded settle and reports them with `moved`, so 'it scrolled' is measured rather than assumed: a delta aimed at an element that cannot scroll reports moved:false and the same offsets, never a false success. Coordinates are main-viewport CSS px; pass them from browser_layout when a specific scroller must receive the wheel.",
          "inputSchema": {"type": "object", "properties": {
              "deltaY": {"type": "number"}, "deltaX": {"type": "number"},
              "x": {"type": "number"}, "y": {"type": "number"}},
              "required": ["deltaY"], "additionalProperties": false},
          "outputSchema": {"type": "object",
             "properties": {"ok": {"type": "boolean"}, "moved": {"type": "boolean"},
                 "scroll": {"type": "object"}, "at": {"type": "object"},
                 "deltaX": {"type": "number"}, "deltaY": {"type": "number"}, "settleCapMs": {"type": "integer"}},
             "required": ["ok", "moved", "scroll", "at"], "additionalProperties": false},
          "annotations": {"readOnlyHint": false, "destructiveHint": false, "idempotentHint": false, "openWorldHint": false}}));
    }
    listed["tools"]
        .as_array_mut()
        .expect("tools")
        .push(crate::download::schema());
    listed["tools"]
        .as_array_mut()
        .expect("tools")
        .push(crate::assert::schema());
    listed["tools"]
        .as_array_mut()
        .expect("tools")
        .push(crate::audit::schema());
    listed["tools"]
        .as_array_mut()
        .expect("tools")
        .push(crate::trace::schema());
    listed["tools"]
        .as_array_mut()
        .expect("tools")
        .push(crate::metrics::schema());
    listed["tools"]
        .as_array_mut()
        .expect("tools")
        .push(crate::clipboard::schema());
    listed["tools"].as_array_mut().expect("tools").push(json!({
        "name": "run", "title": "Run",
        "description": "Ordered browser batch. steps[] runs in order, 1..N steps of {tool, args?} (N derives from the payload/RTT budget and is named in any refusal); tool is one of the browser tools except run and close. continueOnError (default false) stops at the first failing step; true keeps going. timeoutMs bounds each step (omitted: derived from the measured RTT EMA and echoed per step as budgetMs); a step whose own args name a longer budget keeps it. A screenshot step with freeze:true is refused with typed invalid_args (a timeout would drop the future and leave the page frozen); call browser_screenshot directly to freeze. Every step reports {index, tool, status, ms, result?|error?} with the step's own structuredContent as evidence. An assert step whose verdict is false (dom/text/url/network) or the string \"fail\" (ax) is a FAILED step: it gets status:\"assert_failed\", keeps its full result, counts in failed and makes ok false - never a silent success; a hard error or timeout fails the batch too. Aggregate fields are ok, steps, failed, ms and assertions {passed, failed}: assertions counts only steps that carried an assertion verdict (passed or failed); non-assert steps are not counted there. No desktop tool is accepted.",
        "inputSchema": {"type": "object", "properties": {
            "steps": {"type": "array", "minItems": 1, "items": {"type": "object",
                "properties": {"tool": {"type": "string", "enum": json!(RUN_TOOLS)},
                               "args": {"type": "object"}},
                "required": ["tool"], "additionalProperties": false}},
            "continueOnError": {"type": "boolean"},
            "result_mode": {"type": "string", "enum": ["full", "summary"]},
            "out": {"type": "string"},
            "timeoutMs": {"type": "integer", "minimum": 1}},
            "required": ["steps"], "additionalProperties": false},
        "outputSchema": {"type": "object", "properties": {
            "ok": {"type": "boolean"},
            "steps": {"type": "array", "items": {"type": "object", "properties": {
                "index": {"type": "integer"}, "tool": {"type": "string"},
                "status": {"type": "string"}, "ms": {"type": "integer", "minimum": 0}, "budgetMs": {"type": "integer", "minimum": 0},
                "ok": {"type": "boolean"}, "verdict": {}, "counts": {"type": "object"},
                "hash": {"type": "string"},
                "result": {"type": "object"}, "error": {}},
                "required": ["index", "tool", "status", "ms"], "additionalProperties": false}},
            "result_mode": {"type": "string"},
            "out": {"type": "object", "properties": {"path": {"type": "string"}, "sha256": {"type": "string"}, "bytes": {"type": "integer", "minimum": 0}}, "required": ["path", "sha256", "bytes"]},
            "failed": {"type": "integer", "minimum": 0},
            "assertions": {"type": "object", "properties": {
                "passed": {"type": "integer", "minimum": 0},
                "failed": {"type": "integer", "minimum": 0}},
                "required": ["passed", "failed"], "additionalProperties": false},
            "ms": {"type": "integer", "minimum": 0}},
            "required": ["ok", "steps", "failed", "ms"], "additionalProperties": false},
        "annotations": {"readOnlyHint": false, "destructiveHint": true, "idempotentHint": false, "openWorldHint": true}
    }));
    for tool in listed["tools"].as_array_mut().expect("tools") {
        let Some(name) = tool
            .get("name")
            .and_then(|n| n.as_str())
            .map(str::to_string)
        else {
            continue;
        };
        if !matches!(
            name.as_str(),
            "click" | "type" | "select" | "hover" | "upload" | "screenshot"
        ) {
            continue;
        }
        let Some(schema) = tool.get_mut("inputSchema").and_then(|s| s.as_object_mut()) else {
            continue;
        };
        if let Some(props) = schema.get_mut("properties").and_then(|p| p.as_object_mut()) {
            props.insert("selector".to_string(), json!({"type": "string"}));
        }
    }
    listed["tools"].as_array_mut().expect("tools").push(json!({
        "name": "form", "title": "Form",
        "description": "Ordered form batches. fields[] runs in order, each {field, action, value?}: field is a CSS selector (or @eN ref), action is type/textbox (text in value), select (option value in value), combobox (option visible text in value), check/checkbox or radio (click the control; a radio value of false/0/no/off refuses because a radio cannot be unchecked by clicking it), slider (numeric value in value set on an input[type=range] with input+change events), or click. Every step records {field, status: ok|error, error?}; a failing step does NOT stop the batch, so partial failure is reported rather than hidden. Optional submit is a CSS selector clicked after the fields and submitted reports whether that click succeeded. timeoutMs bounds each step. verdict is pass only when every step is ok and a requested submit succeeded, else fail. Every step rides the same trusted CDP path the type/select/click tools use (slider sets the native value and dispatches input+change, like a fill).",
        "inputSchema": {"type": "object", "properties": {
            "fields": {"type": "array", "minItems": 1, "items": {"type": "object", "properties": {
                "field": {"type": "string"},
                "action": {"type": "string", "enum": ["type", "textbox", "select", "combobox", "check", "checkbox", "radio", "slider", "click"]},
                "value": {"type": "string"}},
                "required": ["field", "action"], "additionalProperties": false}},
            "submit": {"type": "string"}, "timeoutMs": {"type": "integer", "minimum": 1}},
            "required": ["fields"], "additionalProperties": false},
        "outputSchema": {"type": "object", "properties": {
            "steps": {"type": "array", "items": {"type": "object", "properties": {
                "field": {"type": "string"}, "status": {"type": "string"},
                "error": {"type": "string"}, "evidence": {"type": "object"}},
                "required": ["field", "status"], "additionalProperties": false}},
            "submitted": {"type": "boolean"}, "verdict": {"type": "string"}},
            "required": ["steps", "submitted", "verdict"], "additionalProperties": false},
        "annotations": {"readOnlyHint": false, "destructiveHint": true, "idempotentHint": false, "openWorldHint": true}
    }));
    listed
}

pub(crate) fn ok_text(s: String) -> Value {
    let v: Value = serde_json::from_str(&s).unwrap_or(Value::Null);
    json!({"content": [{"type": "text", "text": s}], "structuredContent": v})
}

#[derive(Debug)]
pub(crate) struct ToolErr {
    prose: String,
    sc: Value,
}

impl ToolErr {
    pub(crate) fn typed(prose: String, sc: Value) -> Self {
        Self { prose, sc }
    }

    pub(crate) fn fallback(prose: String) -> Self {
        Self {
            prose,
            sc: json!({"code": ToolCode::Error.as_str()}),
        }
    }

    pub(crate) fn wrapping(cause: &str, prose: impl Into<String>) -> Self {
        let mut e = Self::from(cause.to_string());
        e.prose = prose.into();
        e
    }

    pub(crate) fn envelope(self) -> Value {
        json!({"content": [{"type": "text", "text": self.prose}], "isError": true, "structuredContent": self.sc})
    }

    pub(crate) fn with_extra(mut self, key: &str, value: Value) -> Self {
        if let Some(obj) = self.sc.as_object_mut() {
            obj.insert(key.to_string(), value);
        }
        self
    }

    pub(crate) fn with_prose_note(mut self, note: &str) -> Self {
        self.prose.push_str(note);
        self
    }

    #[cfg(test)]
    pub(crate) fn prose(&self) -> &str {
        &self.prose
    }
}

pub(crate) const TYPED_MARKER: &str = "typed:";

pub(crate) fn typed_marker(code: ToolCode, reason: ToolReason, prose: &str) -> String {
    format!(
        "{TYPED_MARKER}{}:{}: {prose}",
        code.as_str(),
        reason.as_str()
    )
}

impl From<String> for ToolErr {
    fn from(prose: String) -> Self {
        if prose.starts_with("stale session: ") {
            return Self::typed(
                prose,
                json!({"code": ToolCode::InvalidTarget.as_str(), "reason": ToolReason::StaleSession.as_str()}),
            );
        }
        if let Some(rest) = prose.strip_prefix(TYPED_MARKER) {
            if let Some((code, rest)) = rest.split_once(':') {
                if let Some((reason, msg)) = rest.split_once(':') {
                    if let (Some(code), Some(reason)) =
                        (ToolCode::from_wire(code), ToolReason::from_wire(reason))
                    {
                        return Self::typed(
                            msg.trim_start().to_string(),
                            json!({"code": code.as_str(), "reason": reason.as_str()}),
                        );
                    }
                }
            }
        }
        Self::fallback(prose)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ToolCode {
    StaleRef,
    NotActionable,
    InvalidTarget,
    OptionNotFound,
    CapabilityGated,
    TargetChanged,
    EngineDead,
    ShadowClosed,
    Cancelled,
    Timeout,
    InvalidArgs,
    JsError,
    FileNotFound,
    CookieRejected,
    OriginMismatch,
    ScratchBackgroundUnsupported,
    BaselineEnvironmentUnknown,
    BaselineEnvironmentUnsettled,
    BlankLoad,
    TooLarge,
    ClipboardUnavailable,
    Error,
}

impl ToolCode {
    pub(crate) const fn as_str(self) -> &'static str {
        match self {
            Self::StaleRef => "stale_ref",
            Self::NotActionable => "not_actionable",
            Self::InvalidTarget => "invalid_target",
            Self::OptionNotFound => "option_not_found",
            Self::CapabilityGated => "capability_gated",
            Self::TargetChanged => "target_changed",
            Self::EngineDead => "engine_dead",
            Self::ShadowClosed => "shadow_closed",
            Self::Cancelled => "cancelled",
            Self::Timeout => "timeout",
            Self::InvalidArgs => "invalid_args",
            Self::JsError => "js_error",
            Self::FileNotFound => "file_not_found",
            Self::CookieRejected => "cookie_rejected",
            Self::OriginMismatch => "origin_mismatch",
            Self::ScratchBackgroundUnsupported => "scratch_background_unsupported",
            Self::BaselineEnvironmentUnknown => "baseline_environment_unknown",
            Self::BaselineEnvironmentUnsettled => "baseline_environment_unsettled",
            Self::BlankLoad => "blank_load",
            Self::TooLarge => "too_large",
            Self::ClipboardUnavailable => "clipboard_unavailable",
            Self::Error => "error",
        }
    }

    pub(crate) fn marker(self) -> String {
        format!("{TYPED_MARKER}{}:", self.as_str())
    }

    pub(crate) const ALL: &'static [ToolCode] = &[
        Self::StaleRef,
        Self::NotActionable,
        Self::InvalidTarget,
        Self::OptionNotFound,
        Self::CapabilityGated,
        Self::TargetChanged,
        Self::EngineDead,
        Self::ShadowClosed,
        Self::Cancelled,
        Self::Timeout,
        Self::InvalidArgs,
        Self::JsError,
        Self::FileNotFound,
        Self::CookieRejected,
        Self::OriginMismatch,
        Self::ScratchBackgroundUnsupported,
        Self::BaselineEnvironmentUnknown,
        Self::BaselineEnvironmentUnsettled,
        Self::BlankLoad,
        Self::TooLarge,
        Self::ClipboardUnavailable,
        Self::Error,
    ];

    pub(crate) fn from_wire(s: &str) -> Option<Self> {
        Self::ALL.iter().copied().find(|c| c.as_str() == s)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ToolReason {
    Unknown,
    Navigated,
    NodeGone,
    Hidden,
    Disabled,
    Readonly,
    Occluded,
    NotEditable,
    NotSelect,
    NotFound,
    NotFile,
    NoMatch,
    DomOnly,
    Raced,
    RespawnFailed,
    Transport,
    Unreachable,
    ClientCancelled,
    BudgetExceeded,
    StepBudgetExceeded,
    CleanupFailed,
    MissingArg,
    AmbiguousTarget,
    BadValue,
    BadIndex,
    UnknownAction,
    UnknownTool,
    NeedOption,
    UnknownArg,
    BudgetMismatch,
    Thrown,
    UndefinedResult,
    StaleSession,
    MissingPath,
    BackgroundParamRejected,
    BadEntry,
    Mismatch,
    NotStored,
    OpaqueOrigin,
    Rejected,
    SetFailed,
    SnapshotExpired,
    Unsettled,
    Recorded,
    Missing,
    Malformed,
    Unreadable,
    Ambiguous,
}

impl ToolReason {
    pub(crate) const fn as_str(self) -> &'static str {
        match self {
            Self::Unknown => "unknown",
            Self::Navigated => "navigated",
            Self::NodeGone => "node_gone",
            Self::Hidden => "hidden",
            Self::Disabled => "disabled",
            Self::Readonly => "readonly",
            Self::Occluded => "occluded",
            Self::NotEditable => "not_editable",
            Self::NotSelect => "not_select",
            Self::NotFound => "not_found",
            Self::NotFile => "not_file",
            Self::NoMatch => "no_match",
            Self::DomOnly => "dom_only",
            Self::Raced => "raced",
            Self::RespawnFailed => "respawn_failed",
            Self::Transport => "transport",
            Self::Unreachable => "unreachable",
            Self::ClientCancelled => "client_cancelled",
            Self::BudgetExceeded => "budget_exceeded",
            Self::StepBudgetExceeded => "step_budget_exceeded",
            Self::CleanupFailed => "cleanup_failed",
            Self::MissingArg => "missing_arg",
            Self::AmbiguousTarget => "ambiguous_target",
            Self::BadValue => "bad_value",
            Self::BadIndex => "bad_index",
            Self::UnknownAction => "unknown_action",
            Self::UnknownTool => "unknown_tool",
            Self::NeedOption => "need_option",
            Self::UnknownArg => "unknown_arg",
            Self::BudgetMismatch => "budget_mismatch",
            Self::Thrown => "thrown",
            Self::UndefinedResult => "undefined_result",
            Self::StaleSession => "stale_session",
            Self::MissingPath => "missing_path",
            Self::BackgroundParamRejected => "background_param_rejected",
            Self::BadEntry => "bad_entry",
            Self::Mismatch => "mismatch",
            Self::NotStored => "not_stored",
            Self::OpaqueOrigin => "opaque_origin",
            Self::Rejected => "rejected",
            Self::SetFailed => "set_failed",
            Self::SnapshotExpired => "snapshot_expired",
            Self::Unsettled => "unsettled",
            Self::Recorded => "recorded",
            Self::Missing => "missing",
            Self::Malformed => "malformed",
            Self::Unreadable => "unreadable",
            Self::Ambiguous => "ambiguous",
        }
    }

    pub(crate) const ALL: &'static [ToolReason] = &[
        Self::Unknown,
        Self::Navigated,
        Self::NodeGone,
        Self::Hidden,
        Self::Disabled,
        Self::Readonly,
        Self::Occluded,
        Self::NotEditable,
        Self::NotSelect,
        Self::NotFound,
        Self::NotFile,
        Self::NoMatch,
        Self::DomOnly,
        Self::Raced,
        Self::RespawnFailed,
        Self::Transport,
        Self::Unreachable,
        Self::ClientCancelled,
        Self::BudgetExceeded,
        Self::StepBudgetExceeded,
        Self::CleanupFailed,
        Self::MissingArg,
        Self::AmbiguousTarget,
        Self::BadValue,
        Self::BadIndex,
        Self::UnknownAction,
        Self::UnknownTool,
        Self::NeedOption,
        Self::UnknownArg,
        Self::BudgetMismatch,
        Self::Thrown,
        Self::UndefinedResult,
        Self::StaleSession,
        Self::MissingPath,
        Self::BackgroundParamRejected,
        Self::BadEntry,
        Self::Mismatch,
        Self::NotStored,
        Self::OpaqueOrigin,
        Self::Rejected,
        Self::SetFailed,
        Self::SnapshotExpired,
        Self::Unsettled,
        Self::Recorded,
        Self::Missing,
        Self::Malformed,
        Self::Unreadable,
        Self::Ambiguous,
    ];

    pub(crate) fn from_wire(s: &str) -> Option<Self> {
        Self::ALL.iter().copied().find(|r| r.as_str() == s)
    }
}

pub(crate) fn check_unknown(tool: &str, args: &Value, allowed: &[&str]) -> Result<(), ToolErr> {
    if let Some(obj) = args.as_object() {
        for k in obj.keys() {
            if !allowed.contains(&k.as_str()) {
                return Err(ToolErr::typed(
                    format!("{tool}: unknown argument '{k}' (not in this tool's schema; rejected, not ignored)"),
                    with_received(
                        json!({"code": ToolCode::InvalidArgs.as_str(), "reason": ToolReason::UnknownArg.as_str(), "tool": tool, "arg": k}),
                        args,
                    ),
                ));
            }
        }
    }
    Ok(())
}

pub(crate) fn invalid(tool: &str, prose: String, reason: ToolReason, arg: &str) -> ToolErr {
    ToolErr::typed(
        prose,
        json!({"code": ToolCode::InvalidArgs.as_str(), "reason": reason.as_str(),
               "tool": tool, "arg": arg}),
    )
}

fn with_received(mut sc: Value, args: &Value) -> Value {
    let mut received: Vec<String> = args
        .as_object()
        .map(|obj| obj.keys().cloned().collect())
        .unwrap_or_default();
    received.sort();
    if let Some(obj) = sc.as_object_mut() {
        obj.insert("received".to_string(), json!(received));
    }
    sc
}

fn alias_target(tool: &str, args: &Value) -> Result<Option<String>, ToolErr> {
    let element = args.get("element").and_then(|v| v.as_str());
    let selector = args.get("selector").and_then(|v| v.as_str());
    let target = args.get("target").and_then(|v| v.as_str());
    let given = [element, selector, target]
        .iter()
        .filter(|v| v.is_some())
        .count();
    if given > 1 {
        return Err(ToolErr::typed(
            format!("{tool}: pass element, selector or target, not more than one"),
            with_received(
                json!({"code": ToolCode::InvalidArgs.as_str(), "reason": ToolReason::AmbiguousTarget.as_str(), "tool": tool}),
                args,
            ),
        ));
    }
    Ok(element.or(selector).or(target).map(str::to_string))
}

fn agent_timeout_ms(args: &Value) -> Option<u64> {
    args.get("timeoutMs")
        .and_then(|v| v.as_i64())
        .filter(|n| *n >= 0)
        .map(|n| n as u64)
}

fn missing_target(tool: &str, args: &Value, prose: &str) -> ToolErr {
    ToolErr::typed(
        prose.to_string(),
        with_received(
            json!({"code": ToolCode::InvalidArgs.as_str(), "reason": ToolReason::MissingArg.as_str(), "tool": tool}),
            args,
        ),
    )
}

pub(crate) fn optional_string_arg(
    tool: &str,
    args: &Value,
    key: &str,
) -> Result<Option<String>, ToolErr> {
    match args.get(key) {
        None => Ok(None),
        Some(Value::String(s)) if s.is_empty() => Err(ToolErr::typed(
            format!("{tool}: '{key}' must be a non-empty string when given"),
            json!({"code": ToolCode::InvalidArgs.as_str(), "reason": ToolReason::BadValue.as_str(), "tool": tool, "arg": key}),
        )),
        Some(Value::String(s)) => Ok(Some(s.clone())),
        Some(other) => Err(ToolErr::typed(
            format!("{tool}: '{key}' must be a string when given, got {other}"),
            json!({"code": ToolCode::InvalidArgs.as_str(), "reason": ToolReason::BadValue.as_str(), "tool": tool, "arg": key}),
        )),
    }
}

fn modifier_mask(tool: &str, modifiers: Option<&Value>) -> Result<u32, ToolErr> {
    let bad = |detail: String| {
        ToolErr::typed(
            format!("{tool}: {detail}"),
            json!({"code": ToolCode::InvalidArgs.as_str(), "reason": ToolReason::BadValue.as_str(), "tool": tool, "arg": "modifiers"}),
        )
    };
    let Some(v) = modifiers else {
        return Ok(0);
    };
    let Some(list) = v.as_array() else {
        return Err(bad(format!(
            "'modifiers' must be an array of modifier names, got {v}"
        )));
    };
    let mut mask: u32 = 0;
    for item in list {
        let Some(name) = item.as_str() else {
            return Err(bad(format!("modifier must be a string name, got {item}")));
        };
        mask |= match name.to_ascii_lowercase().as_str() {
            "alt" => 1,
            "control" | "controlormeta" => 2,
            "meta" => 4,
            "shift" => 8,
            other => {
                return Err(bad(format!(
                    "unknown modifier '{other}' (Alt, Control, ControlOrMeta, Meta, Shift)"
                )))
            }
        };
    }
    Ok(mask)
}

fn parse_point_arg(tool: &str, args: &Value) -> Result<Option<(f64, f64)>, ToolErr> {
    let point_err = |msg: String| {
        ToolErr::typed(
            msg,
            json!({"code": ToolCode::InvalidArgs.as_str(), "reason": ToolReason::BadValue.as_str(), "tool": tool, "arg": "point"}),
        )
    };
    let Some(p) = args.get("point") else {
        return Ok(None);
    };
    let Some(obj) = p.as_object() else {
        return Err(point_err(format!(
            "{tool}: 'point' must be an object {{x, y}} in viewport CSS pixels"
        )));
    };
    for k in obj.keys() {
        if k != "x" && k != "y" {
            return Err(point_err(format!(
                "{tool}: 'point' has unknown key '{k}' (only x and y)"
            )));
        }
    }
    let num = |k: &str| {
        obj.get(k)
            .and_then(Value::as_f64)
            .filter(|n| n.is_finite() && *n >= 0.0)
    };
    match (num("x"), num("y")) {
        (Some(x), Some(y)) => Ok(Some((x, y))),
        _ => Err(point_err(format!(
            "{tool}: 'point' needs finite, non-negative numeric x and y in viewport CSS pixels"
        ))),
    }
}

async fn map_frame_point(
    browser: &Browser,
    tool: &str,
    fid: &str,
    x: f64,
    y: f64,
) -> Result<(f64, f64), ToolErr> {
    let size = frame_realm_eval(browser, tool, fid, "[innerWidth, innerHeight]").await?;
    let fw = size.get(0).and_then(|v| v.as_f64()).unwrap_or(0.0);
    let fh = size.get(1).and_then(|v| v.as_f64()).unwrap_or(0.0);
    if fw <= 0.0 || fh <= 0.0 || x >= fw || y >= fh {
        return Err(ToolErr::typed(
            format!(
                "{tool}: 'point' ({x}, {y}) is outside frame {fid} ({fw} x {fh}); no input sent"
            ),
            json!({"code": ToolCode::InvalidArgs.as_str(), "reason": ToolReason::BadValue.as_str(), "tool": tool, "arg": "point", "frame": fid}),
        ));
    }
    let levels = browser
        .frame_chain_points(fid, x, y)
        .await
        .map_err(|e| frame_lookup_err(tool, fid, e))?;
    Ok(levels
        .last()
        .map(|(_, px, py)| (*px, *py))
        .unwrap_or((x, y)))
}

async fn point_hover(
    browser: &Browser,
    x: f64,
    y: f64,
    frame_fid: Option<&str>,
    lx: f64,
    ly: f64,
) -> Result<Value, ToolErr> {
    browser.take_dialog().await;
    let bounds_v = browser
        .eval("JSON.stringify({w: innerWidth, h: innerHeight})")
        .await
        .map_err(ToolErr::from)?;
    let bounds: Value =
        serde_json::from_str(bounds_v.as_str().unwrap_or("{}")).unwrap_or(json!({}));
    let (Some(bw), Some(bh)) = (bounds["w"].as_f64(), bounds["h"].as_f64()) else {
        return Err(ToolErr::typed(
            "hover: 'point' bounds unreadable (viewport size unknown); no input sent".to_string(),
            json!({"code": ToolCode::InvalidArgs.as_str(), "reason": ToolReason::BadValue.as_str(), "tool": "hover", "arg": "point"}),
        ));
    };
    if x >= bw || y >= bh {
        return Err(ToolErr::typed(
            format!(
                "hover: 'point' ({x}, {y}) is outside the viewport ({bw} x {bh}); no input sent"
            ),
            json!({"code": ToolCode::InvalidArgs.as_str(), "reason": ToolReason::BadValue.as_str(), "tool": "hover", "arg": "point"}),
        ));
    }
    let cross = match frame_fid {
        Some(fid) => browser.oop_session_for_frame(fid).await.is_some(),
        None => false,
    };
    if cross {
        browser
            .mouse_move_cross_process(x, y)
            .await
            .map_err(ToolErr::from)?;
    } else {
        browser.mouse_move(x, y).await.map_err(ToolErr::from)?;
    }
    let mut obj = json!({"ok": true, "point": {"x": x, "y": y, "space": "viewport_css"}});
    if let Some(fid) = frame_fid {
        obj["frame"] = Value::from(fid.to_string());
        obj["framePoint"] = json!({"x": lx, "y": ly, "space": "frame_css"});
    }
    Ok(ok_text(obj.to_string()))
}

#[allow(clippy::too_many_arguments)]
async fn point_click(
    browser: &Browser,
    x: f64,
    y: f64,
    hover_first: bool,
    button: &str,
    click_count: i64,
    modifiers: u32,
    cross_process_frame: bool,
) -> Result<Value, ToolErr> {
    browser.take_dialog().await;
    let bounds_v = browser
        .eval("JSON.stringify({w: innerWidth, h: innerHeight})")
        .await
        .map_err(ToolErr::from)?;
    let bounds: Value =
        serde_json::from_str(bounds_v.as_str().unwrap_or("{}")).unwrap_or(json!({}));
    let (Some(bw), Some(bh)) = (bounds["w"].as_f64(), bounds["h"].as_f64()) else {
        return Err(ToolErr::typed(
            "click: 'point' bounds unreadable (viewport size unknown); no click sent".to_string(),
            json!({"code": ToolCode::InvalidArgs.as_str(), "reason": ToolReason::BadValue.as_str(), "tool": "click", "arg": "point"}),
        ));
    };
    if x >= bw || y >= bh {
        return Err(ToolErr::typed(
            format!(
                "click: 'point' ({x}, {y}) is outside the viewport ({bw} x {bh}); no click sent"
            ),
            json!({"code": ToolCode::InvalidArgs.as_str(), "reason": ToolReason::BadValue.as_str(), "tool": "click", "arg": "point"}),
        ));
    }
    let h0 = browser
        .eval("window.location.href")
        .await
        .ok()
        .and_then(|v| v.as_str().map(|s| s.to_string()))
        .unwrap_or_default();
    let st = click_dispatch(
        browser,
        x,
        y,
        &h0,
        hover_first,
        button,
        click_count,
        cross_process_frame,
        true,
        modifiers,
    )
    .await?;
    click_settle(browser, &st).await;
    let navigated = serde_json::from_str::<Value>(&st)
        .map(|v| {
            let h1 = v["h1"].as_str().unwrap_or("");
            !h1.is_empty() && h1 != v["h0"].as_str().unwrap_or("")
        })
        .unwrap_or(false);
    let extra = json!({
        "point": {"x": x, "y": y, "space": "viewport_css"},
        "effect": "unverified",
        "navigated": navigated,
    });
    let mut v = click_ok(browser).await;
    if let Some(sc) = v
        .get_mut("structuredContent")
        .and_then(Value::as_object_mut)
    {
        for (k, val) in extra.as_object().expect("extra is an object") {
            sc.insert(k.clone(), val.clone());
        }
    }
    let text_now = v
        .pointer("/content/0/text")
        .and_then(Value::as_str)
        .map(|s| s.to_string());
    if let Some(text_now) = text_now {
        if let Ok(mut parsed) = serde_json::from_str::<Value>(&text_now) {
            if let (Some(po), Some(eo)) = (parsed.as_object_mut(), extra.as_object()) {
                for (k, val) in eo {
                    po.insert(k.clone(), val.clone());
                }
                if let Some(slot) = v.pointer_mut("/content/0/text") {
                    *slot = json!(parsed.to_string());
                }
            }
        }
    }
    Ok(v)
}

#[inline(never)]
async fn dispatch_click(browser: &Browser, args: &Value) -> Result<Value, ToolErr> {
    check_unknown(
        "click",
        args,
        &[
            "element",
            "selector",
            "target",
            "timeoutMs",
            "frame",
            "hoverFirst",
            "button",
            "clickCount",
            "modifiers",
            "point",
        ],
    )?;
    let point = parse_point_arg("click", args)?;
    let hover_first = args
        .get("hoverFirst")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let button = match args.get("button").and_then(|v| v.as_str()) {
        None | Some("left") => "left",
        Some("right") => "right",
        Some("middle") => "middle",
        Some(other) => {
            return Err(ToolErr::typed(
                format!("click: unknown 'button' '{other}' (left, right, middle)"),
                json!({"code": ToolCode::InvalidArgs.as_str(), "reason": ToolReason::BadValue.as_str(), "tool": "click", "arg": "button"}),
            ))
        }
    };
    let click_count = match args.get("clickCount") {
        None => 1i64,
        Some(v) => match v.as_i64() {
            Some(n) if (1..=3).contains(&n) => n,
            _ => {
                return Err(ToolErr::typed(
                    "click: 'clickCount' must be 1, 2 (double click) or 3".to_string(),
                    json!({"code": ToolCode::InvalidArgs.as_str(), "reason": ToolReason::BadValue.as_str(), "tool": "click", "arg": "clickCount"}),
                ))
            }
        },
    };
    let modifiers = modifier_mask("click", args.get("modifiers"))?;
    if let Some((x, y)) = point {
        let targeted = ["element", "selector", "target"]
            .iter()
            .any(|k| args.get(*k).is_some_and(|v| !v.is_null()));
        if targeted {
            return Err(ToolErr::typed(
                "click: 'point' cannot be combined with element/selector/target; pass exactly one targeting form"
                    .to_string(),
                json!({"code": ToolCode::InvalidArgs.as_str(), "reason": ToolReason::BadValue.as_str(), "tool": "click", "arg": "point"}),
            ));
        }
        let frame_fid = frame_id_ok("click", args.get("frame").and_then(|v| v.as_str()))?;
        let (dx, dy) = match &frame_fid {
            Some(fid) => map_frame_point(browser, "click", fid, x, y).await?,
            None => (x, y),
        };
        let cross = match &frame_fid {
            Some(fid) => browser.oop_session_for_frame(fid).await.is_some(),
            None => false,
        };
        let mut reply = point_click(
            browser,
            dx,
            dy,
            hover_first,
            button,
            click_count,
            modifiers,
            cross,
        )
        .await?;
        if let Some(fid) = &frame_fid {
            let extra = json!({"frame": fid, "framePoint": {"x": x, "y": y, "space": "frame_css"}});
            if let Some(sc) = reply
                .get_mut("structuredContent")
                .and_then(Value::as_object_mut)
            {
                for (k, val) in extra.as_object().expect("extra is an object") {
                    sc.insert(k.clone(), val.clone());
                }
            }
            if let Some(text_now) = reply
                .pointer("/content/0/text")
                .and_then(Value::as_str)
                .map(|s| s.to_string())
            {
                if let Ok(mut parsed) = serde_json::from_str::<Value>(&text_now) {
                    if let (Some(po), Some(eo)) = (parsed.as_object_mut(), extra.as_object()) {
                        for (k, val) in eo {
                            po.insert(k.clone(), val.clone());
                        }
                        if let Some(slot) = reply.pointer_mut("/content/0/text") {
                            *slot = json!(parsed.to_string());
                        }
                    }
                }
            }
        }
        return Ok(reply);
    }
    let el = match alias_target("click", args) {
        Ok(Some(target)) => target,
        Ok(None) => {
            return Err(missing_target(
                "click",
                args,
                "click: missing required arg 'element'",
            ))
        }
        Err(e) => return Err(e),
    };
    let frame = args
        .get("frame")
        .and_then(|v| v.as_str())
        .map(|s| s.to_string());
    let bound_ms = derive_actionability_bound_ms(browser, agent_timeout_ms(args)).await;
    let act = Box::pin(actionability_wait(browser, &el, frame.as_deref(), bound_ms)).await;
    if act["verdict"] == "timeout" {
        return Err(ToolErr::typed(
            format!("click: target not actionable within {}ms", act["boundMs"]),
            json!({"code": ToolCode::Timeout.as_str(), "reason": ToolReason::BudgetExceeded.as_str(),
                   "tool": "click", "actionability": act}),
        ));
    }
    tool_click(
        browser,
        &el,
        frame.as_deref(),
        hover_first,
        button,
        click_count,
        modifiers,
    )
    .await
    .map(|v| with_actionability(v, &act))
}

async fn tool_type_entry(browser: &Browser, args: &Value) -> Value {
    if let Err(e) = check_unknown(
        "type",
        args,
        &[
            "element",
            "selector",
            "target",
            "timeoutMs",
            "text",
            "submit",
            "slowly",
            "frame",
        ],
    ) {
        return e.envelope();
    }
    const TYPE_MISSING: &str = "type: missing required args 'element'/'text'";
    let el = match alias_target("type", args) {
        Ok(Some(target)) => target,
        Ok(None) => return missing_target("type", args, TYPE_MISSING).envelope(),
        Err(e) => return e.envelope(),
    };
    let text = match args.get("text").and_then(|v| v.as_str()) {
        Some(t) => t.to_string(),
        None => return missing_target("type", args, TYPE_MISSING).envelope(),
    };
    let submit = args
        .get("submit")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let slowly = args
        .get("slowly")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let frame = args
        .get("frame")
        .and_then(|v| v.as_str())
        .map(|s| s.to_string());
    let bound_ms = derive_actionability_bound_ms(browser, agent_timeout_ms(args)).await;
    let act = Box::pin(actionability_wait(browser, &el, frame.as_deref(), bound_ms)).await;
    if act["verdict"] == "timeout" && selector_editing_host(browser, &el, frame.as_deref()).await {
        if let Some(v) = editing_host_type(browser, &el, &text, slowly, frame.as_deref()).await {
            if submit {
                if let Err(e) = submit_enter(browser).await {
                    return ToolErr::fallback(e).envelope();
                }
            }
            return with_actionability(v, &act);
        }
    }
    if act["verdict"] == "timeout" {
        return ToolErr::typed(
            format!("type: target not actionable within {}ms", act["boundMs"]),
            json!({"code": ToolCode::Timeout.as_str(), "reason": ToolReason::BudgetExceeded.as_str(),
                   "tool": "type", "actionability": act}),
        )
        .envelope();
    }
    match tool_type(browser, &el, &text, submit, slowly, frame.as_deref()).await {
        Ok(v) => with_actionability(v, &act),
        Err(e) => e.envelope(),
    }
}

// ---------------------------------------------------------------------------
// Inline verify + until (browser_act 0.11 observe-act-verify in one call)
//
// verify: true | "auto" captures a compact before/after AX delta; explicit
// assertions use verify: [{"selector":"..."}|{"text":"..."}|{"expression":"..."}]
// (or a string with "selector:"/"text:"/"expression:" prefix; a bare string is
// a visible-text assertion) or verify: {"selector":...,"text":...,"expression":...}.
// until: {selector|text|textGone|expression|stable, timeout_ms, poll_ms} runs
// after the action and before verify; a timeout is a reported verdict, not an
// error. Delivery fields of the action reply are never overwritten.
// ---------------------------------------------------------------------------

const INLINE_VERIFY_AX_LINES: usize = 96;
const INLINE_VERIFY_LINE_CHARS: usize = 100;
const INLINE_VERIFY_DELTA_LINES: usize = 24;

#[derive(Clone, Debug, PartialEq, Eq)]
struct VerifyCheck {
    kind: &'static str,
    target: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum VerifySpec {
    Generic,
    Assertions(Vec<VerifyCheck>),
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct UntilSpec {
    kind: &'static str,
    target: String,
    timeout_ms: Option<u64>,
    poll_ms: Option<u64>,
}

fn inline_u64_arg(
    tool: &str,
    obj: &serde_json::Map<String, Value>,
    key: &str,
    alias: &str,
) -> Result<Option<u64>, ToolErr> {
    let Some(v) = obj.get(key).or_else(|| obj.get(alias)) else {
        return Ok(None);
    };
    match v.as_u64() {
        Some(n) => Ok(Some(n)),
        None => Err(invalid(
            tool,
            format!("{tool}: '{key}' must be an integer >= 0"),
            ToolReason::BadValue,
            key,
        )),
    }
}

fn parse_verify_check(tool: &str, v: &Value) -> Result<VerifyCheck, ToolErr> {
    match v {
        Value::String(s) => {
            let (kind, target) = if let Some(t) = s.strip_prefix("selector:") {
                ("selector", t)
            } else if let Some(t) = s.strip_prefix("expression:") {
                ("expression", t)
            } else if let Some(t) = s.strip_prefix("text:") {
                ("text", t)
            } else {
                ("text", s.as_str())
            };
            if target.trim().is_empty() && kind != "expression" {
                return Err(invalid(
                    tool,
                    format!("{tool}: verify '{kind}' assertion must not be empty"),
                    ToolReason::BadValue,
                    "verify",
                ));
            }
            Ok(VerifyCheck {
                kind,
                target: target.to_string(),
            })
        }
        Value::Object(obj) => {
            let keys = ["selector", "text", "expression"]
                .into_iter()
                .filter(|k| obj.contains_key(*k))
                .collect::<Vec<_>>();
            for k in obj.keys() {
                if !["selector", "text", "expression"].contains(&k.as_str()) {
                    return Err(invalid(
                        tool,
                        format!("{tool}: verify check unknown key '{k}' (want selector, text, expression)"),
                        ToolReason::BadValue,
                        "verify",
                    ));
                }
            }
            if keys.len() != 1 {
                return Err(invalid(
                    tool,
                    format!("{tool}: verify check object needs exactly one of selector, text, expression"),
                    ToolReason::BadValue,
                    "verify",
                ));
            }
            let kind = keys[0];
            let Some(target) = obj.get(kind).and_then(Value::as_str) else {
                return Err(invalid(
                    tool,
                    format!("{tool}: verify '{kind}' must be a string"),
                    ToolReason::BadValue,
                    "verify",
                ));
            };
            if target.trim().is_empty() && kind != "expression" {
                return Err(invalid(
                    tool,
                    format!("{tool}: verify '{kind}' assertion must not be empty"),
                    ToolReason::BadValue,
                    "verify",
                ));
            }
            Ok(VerifyCheck {
                kind,
                target: target.to_string(),
            })
        }
        _ => Err(invalid(
            tool,
            format!(
                "{tool}: verify check must be a string or an object with selector/text/expression"
            ),
            ToolReason::BadValue,
            "verify",
        )),
    }
}

fn parse_verify(tool: &str, v: &Value) -> Result<Option<VerifySpec>, ToolErr> {
    match v {
        Value::Bool(false) | Value::Null => Ok(None),
        Value::Bool(true) => Ok(Some(VerifySpec::Generic)),
        Value::String(s) if s == "auto" || s == "true" => Ok(Some(VerifySpec::Generic)),
        Value::Array(items) => {
            if items.is_empty() {
                return Err(invalid(
                    tool,
                    format!("{tool}: verify array must not be empty"),
                    ToolReason::BadValue,
                    "verify",
                ));
            }
            let mut checks = Vec::with_capacity(items.len());
            for item in items {
                checks.push(parse_verify_check(tool, item)?);
            }
            Ok(Some(VerifySpec::Assertions(checks)))
        }
        Value::Object(obj) => {
            if obj.is_empty() {
                return Err(invalid(
                    tool,
                    format!("{tool}: verify object must not be empty"),
                    ToolReason::BadValue,
                    "verify",
                ));
            }
            let mut checks = Vec::new();
            for key in ["selector", "text", "expression"] {
                if let Some(val) = obj.get(key) {
                    checks.push(parse_verify_check(tool, &json!({key: val}))?);
                }
            }
            for key in obj.keys() {
                if !["selector", "text", "expression"].contains(&key.as_str()) {
                    return Err(invalid(
                        tool,
                        format!("{tool}: verify unknown key '{key}' (want selector, text, expression)"),
                        ToolReason::BadValue,
                        "verify",
                    ));
                }
            }
            Ok(Some(VerifySpec::Assertions(checks)))
        }
        _ => Err(invalid(
            tool,
            format!("{tool}: verify must be true, an array of checks, or an object with selector/text/expression"),
            ToolReason::BadValue,
            "verify",
        )),
    }
}

fn parse_until(tool: &str, v: &Value) -> Result<Option<UntilSpec>, ToolErr> {
    let Value::Object(obj) = v else {
        return Err(invalid(
            tool,
            format!("{tool}: until must be an object with one condition (selector|text|textGone|expression|stable)"),
            ToolReason::BadValue,
            "until",
        ));
    };
    let mut kind: Option<&'static str> = None;
    let mut target = String::new();
    for (key, val) in obj {
        match key.as_str() {
            "selector" | "text" | "textGone" | "expression" | "stable" => {
                if kind.is_some() {
                    return Err(invalid(
                        tool,
                        format!("{tool}: until accepts one condition per call (selector|text|textGone|expression|stable)"),
                        ToolReason::BadValue,
                        "until",
                    ));
                }
                kind = Some(match key.as_str() {
                    "selector" => "selector",
                    "text" => "text",
                    "textGone" => "textGone",
                    "expression" => "expression",
                    _ => "stable",
                });
                if kind == Some("stable") {
                    if val.as_bool() != Some(true) {
                        return Err(invalid(
                            tool,
                            format!("{tool}: until.stable must be true"),
                            ToolReason::BadValue,
                            "until",
                        ));
                    }
                    target = "true".to_string();
                } else {
                    let Some(s) = val.as_str() else {
                        return Err(invalid(
                            tool,
                            format!("{tool}: until.{key} must be a string"),
                            ToolReason::BadValue,
                            "until",
                        ));
                    };
                    if s.is_empty() {
                        return Err(invalid(
                            tool,
                            format!("{tool}: until.{key} must not be empty"),
                            ToolReason::BadValue,
                            "until",
                        ));
                    }
                    target = s.to_string();
                }
            }
            "timeout_ms" | "timeoutMs" | "poll_ms" | "pollMs" => {}
            other => {
                return Err(invalid(
                    tool,
                    format!("{tool}: until unknown key '{other}'"),
                    ToolReason::BadValue,
                    "until",
                ));
            }
        }
    }
    let Some(kind) = kind else {
        return Err(invalid(
            tool,
            format!("{tool}: until needs one condition (selector|text|textGone|expression|stable)"),
            ToolReason::MissingArg,
            "until",
        ));
    };
    Ok(Some(UntilSpec {
        kind,
        target,
        timeout_ms: inline_u64_arg(tool, obj, "timeout_ms", "timeoutMs")?,
        poll_ms: inline_u64_arg(tool, obj, "poll_ms", "pollMs")?,
    }))
}

struct InlineAxState {
    lines: Vec<String>,
    hash: u64,
    count: usize,
    text: String,
}

async fn compact_ax_state(browser: &Browser) -> Option<InlineAxState> {
    let tree = browser.ax_tree(None).await.ok()?;
    let nodes = tree.get("nodes")?.as_array()?;
    let mut rows: Vec<(i64, String, String, String, bool)> = Vec::with_capacity(nodes.len());
    for (i, n) in nodes.iter().enumerate() {
        if n.get("ignored").and_then(Value::as_bool) == Some(true) {
            continue;
        }
        let role = n
            .get("role")
            .and_then(|r| r.get("value"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_lowercase();
        if role.is_empty() {
            continue;
        }
        let name = n
            .get("name")
            .and_then(|x| x.get("value"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
        let name: String = name.chars().take(INLINE_VERIFY_LINE_CHARS).collect();
        let value = match n.get("value").and_then(|x| x.get("value")) {
            Some(Value::String(s)) => s.clone(),
            Some(other) if !other.is_null() => other.to_string().trim_matches('"').to_string(),
            _ => String::new(),
        };
        let value: String = value
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .chars()
            .take(60)
            .collect();
        let disabled = n.get("disabled").and_then(Value::as_bool).unwrap_or(false);
        let backend = n
            .get("backendDOMNodeId")
            .and_then(Value::as_i64)
            .unwrap_or(i as i64);
        rows.push((backend, role, name, value, disabled));
    }
    let hash = ax_tree_hash(
        rows.iter()
            .map(|(b, r, n, v, d)| (*b, r.as_str(), n.as_str(), v.as_str(), *d)),
    );
    let count = rows.len();
    let lines: Vec<String> = rows
        .into_iter()
        .take(INLINE_VERIFY_AX_LINES)
        .map(|(_, role, name, value, disabled)| {
            let mut s = format!("{role} {name}");
            if !value.is_empty() {
                s.push_str(&format!(" = {value}"));
            }
            if disabled {
                s.push_str(" [disabled]");
            }
            s
        })
        .collect();
    let text = browser
        .eval("(((document.body && document.body.innerText) || (document.documentElement && document.documentElement.innerText) || '') + '').replace(/\\s+/g,' ').slice(0, 1024)")
        .await
        .ok()
        .and_then(|v| v.as_str().map(str::to_string))
        .unwrap_or_default();
    Some(InlineAxState {
        lines,
        hash,
        count,
        text,
    })
}

fn inline_ax_delta(pre: &InlineAxState, post: &InlineAxState) -> Value {
    let pre_set: std::collections::HashSet<&str> = pre.lines.iter().map(String::as_str).collect();
    let post_set: std::collections::HashSet<&str> = post.lines.iter().map(String::as_str).collect();
    let added: Vec<&str> = post
        .lines
        .iter()
        .map(String::as_str)
        .filter(|l| !pre_set.contains(l))
        .collect();
    let removed: Vec<&str> = pre
        .lines
        .iter()
        .map(String::as_str)
        .filter(|l| !post_set.contains(l))
        .collect();
    let mut lines: Vec<String> = Vec::new();
    for l in added.iter().take(INLINE_VERIFY_DELTA_LINES) {
        lines.push(format!("+ {l}"));
    }
    for l in removed
        .iter()
        .take(INLINE_VERIFY_DELTA_LINES.saturating_sub(lines.len()))
    {
        lines.push(format!("- {l}"));
    }
    json!({
        "changed": pre.hash != post.hash || pre.text != post.text,
        "textChanged": pre.text != post.text,
        "added": added.len(),
        "removed": removed.len(),
        "lines": lines,
        "beforeLines": pre.count,
        "afterLines": post.count,
        "beforeHash": format!("{:016x}", pre.hash),
        "afterHash": format!("{:016x}", post.hash),
    })
}

fn verify_js(check: &VerifyCheck) -> String {
    let lit = serde_json::to_string(&check.target).unwrap_or_else(|_| "\"\"".to_string());
    match check.kind {
        "selector" => format!(
            "(() => {{ const el = document.querySelector({lit}); if (!el) return false; const cs = getComputedStyle(el); if (cs.display === 'none' || cs.visibility === 'hidden' || cs.visibility === 'collapse') return false; const r = el.getBoundingClientRect(); return r.width > 0 && r.height > 0; }})()"
        ),
        "text" => format!("((document.body && document.body.innerText) || '').includes({lit})"),
        _ => check.target.clone(),
    }
}

async fn eval_verify_check(browser: &Browser, check: &VerifyCheck) -> (bool, String) {
    match browser.eval(&verify_js(check)).await {
        Ok(v) if crate::browser::is_truthy(&v) => (true, "matched".to_string()),
        Ok(_) => (
            false,
            match check.kind {
                "selector" => "not visible".to_string(),
                "text" => "absent".to_string(),
                _ => "falsy".to_string(),
            },
        ),
        Err(e) => (
            false,
            format!("eval_error: {}", e.chars().take(120).collect::<String>()),
        ),
    }
}

async fn wait_until(browser: &Browser, spec: &UntilSpec) -> Result<Value, ToolErr> {
    let started = std::time::Instant::now();
    let rtt = browser.measured_rtt_ms().await;
    let settle = browser.measured_nav_settle_ms().await;
    let budget_ms = spec
        .timeout_ms
        .unwrap_or_else(|| derive_wait_default_ms(rtt, settle));
    let poll_ms = spec
        .poll_ms
        .unwrap_or_else(|| derive_poll_ms(rtt, budget_ms));
    let deadline = started + std::time::Duration::from_millis(budget_ms);
    let satisfied = match spec.kind {
        "stable" => {
            let mut prev: Option<u64> = None;
            loop {
                let cur = compact_ax_state(browser).await.map(|s| s.hash);
                if let (Some(p), Some(c)) = (prev, cur) {
                    if p == c {
                        break true;
                    }
                }
                prev = cur;
                let remaining = deadline.saturating_duration_since(std::time::Instant::now());
                if remaining.is_zero() {
                    break false;
                }
                tokio::time::sleep(remaining.min(std::time::Duration::from_millis(poll_ms))).await;
            }
        }
        "expression" if spec.poll_ms.is_some() => loop {
            let remaining = deadline.saturating_duration_since(std::time::Instant::now());
            if remaining.is_zero() {
                break false;
            }
            match tokio::time::timeout(remaining, browser.eval(&spec.target)).await {
                Ok(Ok(v)) if crate::browser::is_truthy(&v) => break true,
                Ok(Err(e)) => {
                    if let Some(se) = stale_session_err(&e) {
                        return Err(se);
                    }
                }
                _ => {}
            }
            let remaining = deadline.saturating_duration_since(std::time::Instant::now());
            if remaining.is_zero() {
                break false;
            }
            tokio::time::sleep(remaining.min(std::time::Duration::from_millis(poll_ms))).await;
        },
        other => {
            let sel = (other == "selector").then_some(spec.target.as_str());
            let text = (other == "text").then_some(spec.target.as_str());
            let text_gone = (other == "textGone").then_some(spec.target.as_str());
            let expr = (other == "expression").then_some(spec.target.as_str());
            match tool_wait_for(
                browser,
                sel,
                text,
                text_gone,
                Some(budget_ms as i64),
                None,
                false,
                None,
                expr,
                Some(poll_ms),
            )
            .await
            {
                Ok(_) => true,
                Err(e)
                    if e.sc.get("code").and_then(Value::as_str)
                        == Some(ToolCode::Timeout.as_str()) =>
                {
                    false
                }
                Err(e) => return Err(e),
            }
        }
    };
    Ok(json!({
        "satisfied": satisfied,
        "by": spec.kind,
        "ms": started.elapsed().as_millis() as u64,
        "timed_out": !satisfied,
    }))
}

fn with_inline_verdict(
    mut reply: Value,
    until: Option<Value>,
    verification: Option<Value>,
) -> Value {
    if let Some(obj) = reply
        .get_mut("structuredContent")
        .and_then(Value::as_object_mut)
    {
        if let Some(u) = until {
            obj.insert("until".to_string(), u);
        }
        if let Some(v) = verification {
            obj.insert("verification".to_string(), v);
        }
    }
    reply
}

pub async fn call(name: &str, args: &Value, browser: &Browser) -> Value {
    if args.get("verify").is_none() && args.get("until").is_none() {
        return call_inner(name, args, browser).await;
    }
    let verify = match args.get("verify") {
        Some(v) => match parse_verify(name, v) {
            Ok(s) => s,
            Err(e) => return e.envelope(),
        },
        None => None,
    };
    let until = match args.get("until") {
        Some(v) => match parse_until(name, v) {
            Ok(s) => s,
            Err(e) => return e.envelope(),
        },
        None => None,
    };
    let mut clean = args.clone();
    if let Some(obj) = clean.as_object_mut() {
        obj.remove("verify");
        obj.remove("until");
    }
    let started = now_ms();
    let pre = if verify.is_some() {
        compact_ax_state(browser).await
    } else {
        None
    };
    let reply = call_inner(name, &clean, browser).await;
    if reply.get("isError").and_then(Value::as_bool) == Some(true) {
        return reply;
    }
    let until_v = match until {
        Some(spec) => match wait_until(browser, &spec).await {
            Ok(v) => Some(v),
            Err(e) => return e.envelope(),
        },
        None => None,
    };
    let verify_v = if let Some(spec) = verify {
        let post = compact_ax_state(browser).await;
        let delta = match (&pre, &post) {
            (Some(a), Some(b)) => inline_ax_delta(a, b),
            _ => json!({"changed": false, "added": 0, "removed": 0, "lines": []}),
        };
        let checks: Vec<Value> = match spec {
            VerifySpec::Generic => Vec::new(),
            VerifySpec::Assertions(items) => {
                let mut out = Vec::with_capacity(items.len());
                for check in items {
                    let (matched, detail) = eval_verify_check(browser, &check).await;
                    out.push(json!({
                        "kind": check.kind,
                        "target": check.target,
                        "matched": matched,
                        "detail": detail,
                    }));
                }
                out
            }
        };
        let ok = checks.iter().all(|c| c["matched"].as_bool() == Some(true));
        Some(json!({
            "ok": ok,
            "checks": checks,
            "delta": delta,
            "ms": now_ms().saturating_sub(started),
        }))
    } else {
        None
    };
    with_inline_verdict(reply, until_v, verify_v)
}

async fn call_inner(name: &str, args: &Value, browser: &Browser) -> Value {
    let r: Result<Value, ToolErr> = match name {
        "navigate" => {
            if let Err(e) = check_unknown("navigate", args, &["url", "timeoutMs"]) {
                return e.envelope();
            }
            let url = match args.get("url").and_then(|v| v.as_str()) {
                Some(u) => u.to_string(),
                None => return ToolErr::typed(
                    "navigate: missing required arg 'url'".to_string(),
                    json!({"code": ToolCode::InvalidArgs.as_str(), "reason": ToolReason::MissingArg.as_str(), "tool": "navigate"}),
                )
                .envelope(),
            };
            tool_navigate(browser, &url, args.get("timeoutMs").and_then(|v| v.as_u64())).await
        }
        "snapshot" => {
            if let Err(e) = check_unknown(
                "snapshot",
                args,
                &[
                    "mode",
                    "boxes",
                    "frame",
                    "offset",
                    "snapshotId",
                    "context",
                    "page",
                    "force",
                ],
            ) {
                return e.envelope();
            }
            let offset = match args.get("offset") {
                None => 0usize,
                Some(v) => match v.as_u64() {
                    Some(n) => n as usize,
                    None => {
                        return ToolErr::typed(
                            "snapshot: 'offset' must be an integer >= 0".to_string(),
                            json!({"code": ToolCode::InvalidArgs.as_str(), "reason": ToolReason::BadValue.as_str(), "tool": "snapshot", "arg": "offset"}),
                        )
                        .envelope()
                    }
                },
            };
            let context = match optional_string_arg("snapshot", args, "context") {
                Ok(v) => v,
                Err(e) => return e.envelope(),
            };
            let page = match optional_string_arg("snapshot", args, "page") {
                Ok(v) => v,
                Err(e) => return e.envelope(),
            };
            let boxes = match args.get("boxes") {
                None => false,
                Some(Value::Bool(v)) => *v,
                Some(_) => {
                    return ToolErr::typed(
                        "snapshot: 'boxes' must be a boolean".to_string(),
                        json!({"code": ToolCode::InvalidArgs.as_str(), "reason": ToolReason::BadValue.as_str(), "tool": "snapshot", "arg": "boxes"}),
                    )
                    .envelope()
                }
            };
            let force = match args.get("force") {
                None => false,
                Some(Value::Bool(v)) => *v,
                Some(_) => {
                    return ToolErr::typed(
                        "snapshot: 'force' must be a boolean".to_string(),
                        json!({"code": ToolCode::InvalidArgs.as_str(), "reason": ToolReason::BadValue.as_str(), "tool": "snapshot", "arg": "force"}),
                    )
                    .envelope()
                }
            };
            tool_snapshot(
                browser,
                args.get("mode").and_then(|v| v.as_str()),
                boxes,
                force,
                args.get("frame").and_then(|v| v.as_str()),
                offset,
                args.get("snapshotId").and_then(|v| v.as_str()),
                context.as_deref(),
                page.as_deref(),
            )
            .await
        }
        "screenshot" => {
            if let Err(e) = check_unknown(
                "screenshot",
                args,
                &[
                    "fullPage",
                    "path",
                    "out",
                    "purpose",
                    "max_px",
                    "deterministic",
                    "width",
                    "height",
                    "element",
                    "selector",
                    "clip",
                    "format",
                    "quality",
                    "freeze",
                    "waitForStable",
                    "force",
                    "omitBackground",
                    "scale",
                ],
            ) {
                return e.envelope();
            }
            let freeze = args.get("freeze").and_then(|v| v.as_bool()).unwrap_or(false);
            let wait_for_stable = args.get("waitForStable").and_then(|v| v.as_u64());
            let force = args.get("force").and_then(|v| v.as_bool()).unwrap_or(false);
            let scale = match args.get("scale") {
                None => 1.0,
                Some(v) => match v.as_f64() {
                    Some(s) if (0.1..=1.0).contains(&s) => s,
                    _ => {
                        return ToolErr::typed(
                            "screenshot: 'scale' must be a number 0.1-1".to_string(),
                            json!({"code": ToolCode::InvalidArgs.as_str(), "reason": ToolReason::BadValue.as_str(), "tool": "screenshot", "arg": "scale"}),
                        )
                        .envelope()
                    }
                },
            };
            let full = args
                .get("fullPage")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            let path_arg = args.get("path").and_then(|v| v.as_str());
            let out_arg = args.get("out").and_then(|v| v.as_str());
            if path_arg.is_some() && out_arg.is_some() {
                return ToolErr::typed(
                    "screenshot: pass 'path' or 'out', not both".to_string(),
                    json!({"code": ToolCode::InvalidArgs.as_str(), "reason": ToolReason::BadValue.as_str(), "tool": "screenshot", "arg": "out"}),
                )
                .envelope();
            }
            let path = path_arg.or(out_arg);
            let purpose = match args.get("purpose") {
                None => None,
                Some(v) => match v.as_str() {
                    Some(p @ ("view" | "proof")) => Some(p),
                    _ => {
                        return ToolErr::typed(
                            "screenshot: 'purpose' must be 'view' or 'proof'".to_string(),
                            json!({"code": ToolCode::InvalidArgs.as_str(), "reason": ToolReason::BadValue.as_str(), "tool": "screenshot", "arg": "purpose"}),
                        )
                        .envelope()
                    }
                },
            };
            let max_px_arg = match args.get("max_px") {
                None => None,
                Some(v) => match v.as_i64() {
                    Some(n) if n >= 1 => Some(n),
                    _ => {
                        return ToolErr::typed(
                            "screenshot: 'max_px' must be a positive integer".to_string(),
                            json!({"code": ToolCode::InvalidArgs.as_str(), "reason": ToolReason::BadValue.as_str(), "tool": "screenshot", "arg": "max_px"}),
                        )
                        .envelope()
                    }
                },
            };
            let max_px = screenshot_effective_max_px(browser, purpose, max_px_arg).await;
            let deterministic = args
                .get("deterministic")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            let width = args.get("width").and_then(|v| v.as_i64());
            let height = args.get("height").and_then(|v| v.as_i64());
            let element = match alias_target("screenshot", args) {
                Ok(target) => target,
                Err(e) => return e.envelope(),
            };
            let format = match args.get("format").and_then(|v| v.as_str()) {
                None | Some("png") => crate::capture::Format::Png,
                Some("jpeg") => crate::capture::Format::Jpeg,
                Some("webp") => crate::capture::Format::WebP,
                Some(other) => {
                    return ToolErr::typed(
                        format!("screenshot: unknown 'format' '{other}' (png, jpeg, webp)"),
                        json!({"code": ToolCode::InvalidArgs.as_str(), "reason": ToolReason::BadValue.as_str(), "tool": "screenshot", "arg": "format"}),
                    )
                    .envelope()
                }
            };
            let quality = match args.get("quality") {
                None => None,
                Some(v) => match v.as_u64() {
                    Some(q) if q <= 100 => Some(q as u8),
                    _ => {
                        return ToolErr::typed(
                            "screenshot: 'quality' must be an integer 0-100".to_string(),
                            json!({"code": ToolCode::InvalidArgs.as_str(), "reason": ToolReason::BadValue.as_str(), "tool": "screenshot", "arg": "quality"}),
                        )
                        .envelope()
                    }
                },
            };
            let omit_background = args
                .get("omitBackground")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            if omit_background && format == crate::capture::Format::Jpeg {
                return ToolErr::typed(
                    "screenshot: 'omitBackground' needs a format with an alpha channel (png/webp), not jpeg".to_string(),
                    json!({"code": ToolCode::InvalidArgs.as_str(), "reason": ToolReason::BadValue.as_str(), "tool": "screenshot", "arg": "omitBackground"}),
                )
                .envelope();
            }
            if quality.is_some() && !format.takes_quality() {
                return ToolErr::typed(
                    "screenshot: 'quality' applies to format jpeg/webp only (png is lossless)".to_string(),
                    json!({"code": ToolCode::InvalidArgs.as_str(), "reason": ToolReason::BadValue.as_str(), "tool": "screenshot", "arg": "quality"}),
                )
                .envelope();
            }
            if !deterministic && (width.is_some() || height.is_some()) {
                return ToolErr::typed(
                        "screenshot: 'width'/'height' require deterministic:true (a plain capture uses the live viewport)".to_string(),
                        json!({"code": ToolCode::InvalidArgs.as_str(), "reason": ToolReason::BadValue.as_str(), "tool": "screenshot", "arg": "width"}),
                    )
                    .envelope();
            }
            if full && (element.is_some() || args.get("clip").is_some()) {
                return ToolErr::typed(
                    "screenshot: 'fullPage' cannot be combined with 'element'/'clip' (capture one or the other)".to_string(),
                    json!({"code": ToolCode::InvalidArgs.as_str(), "reason": ToolReason::BadValue.as_str(), "tool": "screenshot", "arg": "fullPage"}),
                )
                .envelope();
            }
            if element.is_some() && args.get("clip").is_some() {
                return ToolErr::typed(
                    "screenshot: 'element' and 'clip' are two framings of one capture; pass one".to_string(),
                    json!({"code": ToolCode::InvalidArgs.as_str(), "reason": ToolReason::BadValue.as_str(), "tool": "screenshot", "arg": "clip"}),
                )
                .envelope();
            }
            let clip = match args.get("clip") {
                None => None,
                Some(v) => {
                    let pick = |k: &str| v.get(k).and_then(|x| x.as_f64());
                    match (pick("x"), pick("y"), pick("width"), pick("height")) {
                        (Some(x), Some(y), Some(w), Some(h)) if w > 0.0 && h > 0.0 => {
                            Some(crate::capture::Clip {
                                x,
                                y,
                                width: w,
                                height: h,
                            })
                        }
                        _ => {
                            return ToolErr::typed(
                                "screenshot: 'clip' needs finite x, y and positive width/height".to_string(),
                                json!({"code": ToolCode::InvalidArgs.as_str(), "reason": ToolReason::BadValue.as_str(), "tool": "screenshot", "arg": "clip"}),
                            )
                            .envelope()
                        }
                    }
                }
            };
            tool_screenshot(
                browser,
                full,
                path,
                deterministic,
                width,
                height,
                element.as_deref(),
                clip,
                format,
                quality,
                freeze,
                wait_for_stable,
                force,
                scale,
                max_px,
                purpose,
                omit_background,
            )
            .await
        }
        "assert_layout" => {
            Box::pin(tool_assert_layout(browser, args)).await
        }
        "layout" => Box::pin(tool_layout(browser, args)).await,
        "hit" => Box::pin(tool_hit(browser, args)).await,
        "visual" => Box::pin(tool_visual(browser, args)).await,
        "click" => dispatch_click(browser, args).await,

        "wheel" => {
            if let Err(e) = check_unknown("wheel", args, &["deltaY", "deltaX", "x", "y"]) {
                return e.envelope();
            }
            let delta_y = match args.get("deltaY").and_then(|v| v.as_f64()) {
                Some(d) => d,
                None => {
                    return ToolErr::typed(
                        "wheel: missing required numeric arg 'deltaY'".to_string(),
                        json!({"code": ToolCode::InvalidArgs.as_str(), "reason": ToolReason::MissingArg.as_str(), "tool": "wheel"}),
                    )
                    .envelope()
                }
            };
            let delta_x = args
                .get("deltaX")
                .and_then(|v| v.as_f64())
                .unwrap_or(0.0);
            if !delta_x.is_finite() || !delta_y.is_finite() {
                return ToolErr::typed(
                    "wheel: 'deltaX'/'deltaY' must be finite numbers".to_string(),
                    json!({"code": ToolCode::InvalidArgs.as_str(), "reason": ToolReason::BadValue.as_str(), "tool": "wheel", "arg": "deltaY"}),
                )
                .envelope();
            }
            let point = match (args.get("x"), args.get("y")) {
                (None, None) => None,
                (Some(x), Some(y)) => match (x.as_f64(), y.as_f64()) {
                    (Some(x), Some(y)) => Some((x, y)),
                    _ => {
                        return ToolErr::typed(
                            "wheel: 'x'/'y' must be numbers when given".to_string(),
                            json!({"code": ToolCode::InvalidArgs.as_str(), "reason": ToolReason::BadValue.as_str(), "tool": "wheel", "arg": "x"}),
                        )
                        .envelope()
                    }
                },
                _ => {
                    return ToolErr::typed(
                        "wheel: pass both 'x' and 'y', or neither (the viewport centre)"
                            .to_string(),
                        json!({"code": ToolCode::InvalidArgs.as_str(), "reason": ToolReason::BadValue.as_str(), "tool": "wheel", "arg": "y"}),
                    )
                    .envelope()
                }
            };
            tool_wheel(browser, delta_x, delta_y, point).await
        }
        "drag" => {
            if let Err(e) = check_unknown(
                "drag",
                args,
                &[
                    "from",
                    "to",
                    "fromPoint",
                    "toPoint",
                    "steps",
                    "frame",
                    "dataTransfer",
                    "drop",
                    "data",
                    "paths",
                    "maxBytes",
                ],
            ) {
                return e.envelope();
            }
            let steps = match args.get("steps") {
                None => {
                    let rtt = browser.measured_rtt_ms().await;
                    (400 / (rtt + 8)).clamp(2, 64) as usize
                }
                Some(v) => match v.as_u64() {
                    Some(n) if n >= 2 => n as usize,
                    _ => {
                        return ToolErr::typed(
                            "drag: 'steps' must be an integer >= 2".to_string(),
                            json!({"code": ToolCode::InvalidArgs.as_str(), "reason": ToolReason::BadValue.as_str(), "tool": "drag", "arg": "steps"}),
                        )
                        .envelope()
                    }
                },
            };
            let point = |key: &str| -> Result<Option<(f64, f64)>, ToolErr> {
                match args.get(key) {
                    None => Ok(None),
                    Some(v) => match (
                        v.get("x").and_then(|x| x.as_f64()),
                        v.get("y").and_then(|y| y.as_f64()),
                    ) {
                        (Some(x), Some(y)) => Ok(Some((x, y))),
                        _ => Err(ToolErr::typed(
                            format!("drag: '{key}' needs numeric x and y"),
                            json!({"code": ToolCode::InvalidArgs.as_str(), "reason": ToolReason::BadValue.as_str(), "tool": "drag", "arg": key}),
                        )),
                    },
                }
            };
            let from_point = match point("fromPoint") {
                Ok(p) => p,
                Err(e) => return e.envelope(),
            };
            let to_point = match point("toPoint") {
                Ok(p) => p,
                Err(e) => return e.envelope(),
            };
            let from = args.get("from").and_then(|v| v.as_str());
            let to = args.get("to").and_then(|v| v.as_str());
            let frame = args.get("frame").and_then(|v| v.as_str());
            let data_transfer = match args.get("dataTransfer") {
                None => None,
                Some(v @ Value::Object(_)) => Some(v.clone()),
                Some(_) => {
                    return ToolErr::typed(
                        "drag: 'dataTransfer' must be an object of mime type -> string".to_string(),
                        json!({"code": ToolCode::InvalidArgs.as_str(), "reason": ToolReason::BadValue.as_str(), "tool": "drag", "arg": "dataTransfer"}),
                    )
                    .envelope()
                }
            };
            let endpoint = |name: &str, el: Option<&str>, pt: Option<(f64, f64)>| {
                match (el, pt) {
                    (Some(_), Some(_)) => Err(ToolErr::typed(
                        format!("drag: '{name}' and '{name}Point' are two addresses for one endpoint; pass one"),
                        json!({"code": ToolCode::InvalidArgs.as_str(), "reason": ToolReason::BadValue.as_str(), "tool": "drag", "arg": name}),
                    )),
                    (None, None) => Err(ToolErr::typed(
                        format!("drag: missing '{name}' (an element) or '{name}Point' (x/y)"),
                        json!({"code": ToolCode::InvalidArgs.as_str(), "reason": ToolReason::MissingArg.as_str(), "tool": "drag", "arg": name}),
                    )),
                    _ => Ok(()),
                }
            };
            if args.get("drop").and_then(|v| v.as_bool()) == Some(true) {
                if let Err(e) = endpoint("to", to, to_point) {
                    return e.envelope();
                }
                if from.is_some() || from_point.is_some() {
                    return ToolErr::typed(
                        "drag: drop mode takes only the target ('to'/'toPoint'); 'from'/'fromPoint' name a source, not a dropzone".to_string(),
                        json!({"code": ToolCode::InvalidArgs.as_str(), "reason": ToolReason::BadValue.as_str(), "tool": "drag", "arg": "from"}),
                    )
                    .envelope();
                }
                let data = match args.get("data").or_else(|| args.get("dataTransfer")) {
                    None => None,
                    Some(v @ Value::Object(_)) => Some(v.clone()),
                    Some(_) => {
                        return ToolErr::typed(
                            "drag: 'data' must be an object of mime type -> string".to_string(),
                            json!({"code": ToolCode::InvalidArgs.as_str(), "reason": ToolReason::BadValue.as_str(), "tool": "drag", "arg": "data"}),
                        )
                        .envelope()
                    }
                };
                let paths: Vec<String> = match args.get("paths") {
                    None => Vec::new(),
                    Some(Value::Array(items)) => {
                        let mut out = Vec::with_capacity(items.len());
                        for x in items {
                            match x.as_str() {
                                Some(s) => out.push(s.to_string()),
                                None => {
                                    return ToolErr::typed(
                                        "drag: 'paths' must be an array of strings".to_string(),
                                        json!({"code": ToolCode::InvalidArgs.as_str(), "reason": ToolReason::BadValue.as_str(), "tool": "drag", "arg": "paths"}),
                                    )
                                    .envelope()
                                }
                            }
                        }
                        out
                    }
                    Some(_) => {
                        return ToolErr::typed(
                            "drag: 'paths' must be an array of strings".to_string(),
                            json!({"code": ToolCode::InvalidArgs.as_str(), "reason": ToolReason::BadValue.as_str(), "tool": "drag", "arg": "paths"}),
                        )
                        .envelope()
                    }
                };
                let has_data = data
                    .as_ref()
                    .and_then(|d| d.as_object())
                    .is_some_and(|o| !o.is_empty());
                if !has_data && paths.is_empty() {
                    return ToolErr::typed(
                        "drag: drop mode needs 'data' (mime type -> string) and/or 'paths' (files)".to_string(),
                        json!({"code": ToolCode::InvalidArgs.as_str(), "reason": ToolReason::MissingArg.as_str(), "tool": "drag", "arg": "data"}),
                    )
                    .envelope();
                }
                return match tool_drop(browser, to, to_point, frame, data.as_ref(), &paths, args.get("maxBytes").and_then(|v| v.as_u64())).await {
                    Ok(v) => v,
                    Err(e) => e.envelope(),
                };
            }
            if let Err(e) = endpoint("from", from, from_point) {
                return e.envelope();
            }
            if let Err(e) = endpoint("to", to, to_point) {
                return e.envelope();
            }
            tool_drag(
                browser,
                from,
                to,
                from_point,
                to_point,
                steps,
                frame,
                data_transfer.as_ref(),
            )
            .await
        }
        "form" => Box::pin(tool_form(browser, args)).await,
        "run" => Box::pin(tool_run(browser, args)).await,
        "type" => Ok(Box::pin(tool_type_entry(browser, args)).await),
        "evaluate" => {
            if let Err(e) = check_unknown("evaluate", args, &["expression", "target", "frame"]) {
                return e.envelope();
            }
            let expr = match args.get("expression").and_then(|v| v.as_str()) {
                Some(e) => e.to_string(),
                None => return ToolErr::typed(
                    "evaluate: missing required arg 'expression'".to_string(),
                    json!({"code": ToolCode::InvalidArgs.as_str(), "reason": ToolReason::MissingArg.as_str(), "tool": "evaluate"}),
                )
                .envelope(),
            };
            let target = args
                .get("target")
                .and_then(|v| v.as_str())
                .map(|s| s.to_string());
            let frame = args
                .get("frame")
                .and_then(|v| v.as_str())
                .map(|s| s.to_string());
            tool_evaluate(browser, &expr, target.as_deref(), frame.as_deref()).await
        }
        "wait_for" => {
            if let Err(e) = check_unknown(
                "wait_for",
                args,
                &[
                    "selector",
                    "text",
                    "textGone",
                    "ms",
                    "time",
                    "networkIdle",
                    "idleMs",
                    "expression",
                ],
            ) {
                return e.envelope();
            }
            let sel = args
                .get("selector")
                .and_then(|v| v.as_str())
                .map(|s| s.to_string());
            let text = args
                .get("text")
                .and_then(|v| v.as_str())
                .map(|s| s.to_string());
            let text_gone = args
                .get("textGone")
                .and_then(|v| v.as_str())
                .map(|s| s.to_string());
            let ms = args.get("ms").and_then(|v| v.as_i64());
            let time_secs = args.get("time").and_then(|v| v.as_f64());
            let net_idle = args
                .get("networkIdle")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            let idle_ms = args.get("idleMs").and_then(|v| v.as_i64());
            let expr = args
                .get("expression")
                .and_then(|v| v.as_str())
                .map(|s| s.to_string());
            tool_wait_for(
                browser,
                sel.as_deref(),
                text.as_deref(),
                text_gone.as_deref(),
                ms,
                time_secs,
                net_idle,
                idle_ms,
                expr.as_deref(),
                None,
            )
            .await
        }
        "console" => {
            if let Err(e) = check_unknown("console", args, &["action", "limit", "level"]) {
                return e.envelope();
            }
            let action = args
                .get("action")
                .and_then(|v| v.as_str())
                .unwrap_or("get")
                .to_string();
            let limit = args.get("limit").and_then(|v| v.as_i64());
            let level = match args.get("level") {
                None | Some(Value::Null) => None,
                Some(v) => match v.as_str() {
                    Some(s @ ("error" | "warning" | "info" | "debug")) => Some(s.to_string()),
                    _ => {
                        return ToolErr::typed(
                            format!("console: 'level' must be one of error|warning|info|debug, got {v}"),
                            json!({"code": ToolCode::InvalidArgs.as_str(), "reason": ToolReason::BadValue.as_str(), "tool": "console", "arg": "level"}),
                        )
                        .envelope()
                    }
                },
            };
            tool_console(browser, &action, limit, level.as_deref()).await
        }
        "upload" => {
            if let Err(e) = check_unknown("upload", args, &["element", "selector", "target", "paths", "frame", "maxBytes"]) {
                return e.envelope();
            }
            let el = match alias_target("upload", args) {
                Ok(Some(target)) => target,
                Ok(None) => String::new(),
                Err(e) => return e.envelope(),
            };
            let frame_arg = args.get("frame").and_then(|v| v.as_str());
            if el.is_empty() && frame_arg.is_some() {
                return ToolErr::typed(
                    "upload: 'frame' scopes a named element; with no element there is no frame to scope (answer the pending chooser instead)".to_string(),
                    json!({"code": ToolCode::InvalidArgs.as_str(), "reason": ToolReason::BadValue.as_str(), "tool": "upload", "arg": "frame"}),
                )
                .envelope();
            }
            let paths: Option<Vec<String>> =
                args.get("paths").and_then(|v| v.as_array()).and_then(|a| {
                    let mut out = Vec::with_capacity(a.len());
                    for x in a {
                        out.push(x.as_str()?.to_string());
                    }
                    Some(out)
                });
            let paths = match paths {
                Some(p) => p,
                None => {
                    return ToolErr::typed(
                        "upload: missing required arg 'paths' (array of strings)".to_string(),
                        json!({"code": ToolCode::InvalidArgs.as_str(), "reason": ToolReason::MissingArg.as_str(), "tool": "upload"}),
                    )
                    .envelope();
                }
            };
            tool_upload(
                browser,
                &el,
                &paths,
                args.get("frame").and_then(|v| v.as_str()),
                args.get("maxBytes").and_then(|v| v.as_u64()),
            )
            .await
        }
        "fetch_text" => {
            if let Err(e) = check_unknown("fetch_text", args, &["url"]) {
                return e.envelope();
            }
            let url = match args.get("url").and_then(|v| v.as_str()) {
                Some(u) => u.to_string(),
                None => return ToolErr::typed(
                    "fetch_text: missing required arg 'url'".to_string(),
                    json!({"code": ToolCode::InvalidArgs.as_str(), "reason": ToolReason::MissingArg.as_str(), "tool": "fetch_text"}),
                )
                .envelope(),
            };
            match fetch_text(&url).await {
                Ok(fetched) => {
                    let chars = fetched.text.chars().count() as i64;
                    Ok(json!({"content": [{"type": "text", "text": fetched.text.clone()}],
                              "structuredContent": {"text": fetched.text, "url": url, "chars": chars,
                                  "truncated": fetched.truncated, "capBytes": fetched.cap_bytes,
                                  "timeoutMs": fetched.timeout_ms}}))
                }
                Err(e) => Err(ToolErr::fallback(e)),
            }
        }
        "hover" => {
            if let Err(e) = check_unknown("hover", args, &["element", "selector", "target", "frame", "point"]) {
                return e.envelope();
            }
            let point = match parse_point_arg("hover", args) {
                Ok(p) => p,
                Err(e) => return e.envelope(),
            };
            if let Some((x, y)) = point {
                let targeted = ["element", "selector", "target"]
                    .iter()
                    .any(|k| args.get(*k).is_some_and(|v| !v.is_null()));
                if targeted {
                    return ToolErr::typed(
                        "hover: 'point' cannot be combined with element/selector/target; pass exactly one targeting form".to_string(),
                        json!({"code": ToolCode::InvalidArgs.as_str(), "reason": ToolReason::BadValue.as_str(), "tool": "hover", "arg": "point"}),
                    )
                    .envelope();
                }
                let frame_fid = match frame_id_ok(
                    "hover",
                    args.get("frame").and_then(|v| v.as_str()),
                ) {
                    Ok(f) => f,
                    Err(e) => return e.envelope(),
                };
                let (dx, dy) = match &frame_fid {
                    Some(fid) => match map_frame_point(browser, "hover", fid, x, y).await {
                        Ok(p) => p,
                        Err(e) => return e.envelope(),
                    },
                    None => (x, y),
                };
                return match point_hover(browser, dx, dy, frame_fid.as_deref(), x, y).await {
                    Ok(v) => v,
                    Err(e) => e.envelope(),
                };
            }
            let el = match alias_target("hover", args) {
                Ok(Some(target)) => target,
                Ok(None) => {
                    return missing_target("hover", args, "hover: missing required arg 'element'")
                        .envelope()
                }
                Err(e) => return e.envelope(),
            };
            tool_hover(browser, &el, args.get("frame").and_then(|v| v.as_str())).await
        }
        "select" => {
            if let Err(e) = check_unknown("select", args, &["element", "selector", "target", "timeoutMs", "value", "text", "frame"]) {
                return e.envelope();
            }
            let el = match alias_target("select", args) {
                Ok(Some(target)) => target,
                Ok(None) => {
                    return missing_target("select", args, "select: missing required arg 'element'")
                        .envelope()
                }
                Err(e) => return e.envelope(),
            };
            let value = args
                .get("value")
                .and_then(|v| v.as_str())
                .map(|s| s.to_string());
            let text = args
                .get("text")
                .and_then(|v| v.as_str())
                .map(|s| s.to_string());
            let frame = args.get("frame").and_then(|v| v.as_str());
            let bound_ms = derive_actionability_bound_ms(browser, agent_timeout_ms(args)).await; let act = Box::pin(actionability_wait(browser, &el, frame, bound_ms)).await;
            if act["verdict"] == "timeout" {
                return ToolErr::typed(
                    format!("select: target not actionable within {}ms", act["boundMs"]),
                    json!({"code": ToolCode::Timeout.as_str(), "reason": ToolReason::BudgetExceeded.as_str(),
                           "tool": "select", "actionability": act}),
                )
                .envelope();
            }
            tool_select(browser, &el, value.as_deref(), text.as_deref(), frame)
                .await
                .map(|v| with_actionability(v, &act))
        }
        "key" => {
            if let Err(e) = check_unknown("key", args, &["key"]) {
                return e.envelope();
            }
            let key = match args.get("key").and_then(|v| v.as_str()) {
                Some(k) => k.to_string(),
                None => {
                    return ToolErr::typed(
                        "key: missing required arg 'key'".to_string(),
                        json!({"code": ToolCode::InvalidArgs.as_str(), "reason": ToolReason::MissingArg.as_str(), "tool": "key"}),
                    )
                    .envelope()
                }
            };
            tool_key(browser, &key).await
        }
        "viewport" => tool_viewport(browser, args).await,
        "tabs" => {
            if let Err(e) = check_unknown(
                "tabs",
                args,
                &["action", "url", "index", "targetId", "titleContains"],
            ) {
                return e.envelope();
            }
            let action =
                match args.get("action").and_then(|v| v.as_str()) {
                    Some(a) => a.to_string(),
                    None => return ToolErr::typed(
                        "tabs: missing required arg 'action'".to_string(),
                        json!({"code": ToolCode::InvalidArgs.as_str(), "reason": ToolReason::MissingArg.as_str(), "tool": "tabs"}),
                    )
                    .envelope(),
                };
            let url = args
                .get("url")
                .and_then(|v| v.as_str())
                .map(|s| s.to_string());
            let index = args.get("index").and_then(|v| v.as_i64());
            let target_id = args
                .get("targetId")
                .and_then(|v| v.as_str())
                .map(|s| s.to_string());
            let title_contains = args
                .get("titleContains")
                .and_then(|v| v.as_str())
                .map(|s| s.to_string());
            tool_tabs(
                browser,
                &action,
                url.as_deref(),
                index,
                target_id.as_deref(),
                title_contains.as_deref(),
            )
            .await
        }
        "storage" => {
            if let Err(e) = check_unknown(
                "storage",
                args,
                &[
                    "action",
                    "scope",
                    "cookies",
                    "items",
                    "path",
                    "allSites",
                    "redact",
                    "overwrite",
                    "force",
                    "confirm",
                ],
            ) {
                return e.envelope();
            }
            tool_storage(browser, args).await
        }
        "close" => {
            if let Err(e) = check_unknown("close", args, &[]) {
                return e.envelope();
            }
            match browser.close().await {
                Ok(()) => Ok(ok_text(json!({"ok": true}).to_string())),
                Err(e) => Err(ToolErr::fallback(e)),
            }
        }
        "targets" => {
            if let Err(e) = check_unknown("targets", args, &["action", "target"]) {
                return e.envelope();
            }
            let action = args
                .get("action")
                .and_then(|v| v.as_str())
                .unwrap_or("list")
                .to_string();
            let target = args
                .get("target")
                .and_then(|v| v.as_str())
                .map(|s| s.to_string());
            tool_targets(browser, &action, target.as_deref()).await
        }
        "dialog" => {
            if let Err(e) = check_unknown(
                "dialog",
                args,
                &["action", "accept", "promptText", "hold", "holdTimeoutMs"],
            ) {
                return e.envelope();
            }
            let action = args
                .get("action")
                .and_then(|v| v.as_str())
                .unwrap_or("get")
                .to_string();
            let hold = match args.get("hold") {
                None | Some(Value::Null) => None,
                Some(Value::Bool(v)) => Some(*v),
                Some(v) => {
                    return ToolErr::typed(
                        format!("dialog: 'hold' must be a boolean, got {v}"),
                        json!({"code": ToolCode::InvalidArgs.as_str(), "reason": ToolReason::BadValue.as_str(), "tool": "dialog", "arg": "hold"}),
                    )
                    .envelope()
                }
            };
            tool_dialog(
                browser,
                &action,
                args.get("accept").and_then(|v| v.as_bool()),
                args.get("promptText").and_then(|v| v.as_str()),
                hold,
                args.get("holdTimeoutMs").and_then(|v| v.as_u64()),
            )
            .await
        }
        "history" => {
            if let Err(e) = check_unknown("history", args, &["action"]) {
                return e.envelope();
            }
            let action =
                match args.get("action").and_then(|v| v.as_str()) {
                    Some(a) => a.to_string(),
                    None => return ToolErr::typed(
                        "history: missing required arg 'action'".to_string(),
                        json!({"code": ToolCode::InvalidArgs.as_str(), "reason": ToolReason::MissingArg.as_str(), "tool": "history"}),
                    )
                    .envelope(),
                };
            tool_history(browser, &action).await
        }
        "network" => {
            let action = args
                .get("action")
                .and_then(|v| v.as_str())
                .unwrap_or("get");
            if matches!(action, "route" | "mock" | "abort" | "offline" | "restore") {
                crate::net::handle(browser, args).await
            } else {
                if let Err(e) = check_unknown(
                    "network",
                    args,
                    &["action", "filter", "limit", "regex", "index", "part", "static"],
                ) {
                    return e.envelope();
                }
                let filter = args
                    .get("filter")
                    .and_then(|v| v.as_str())
                    .map(|s| s.to_string());
                let regex = args
                    .get("regex")
                    .and_then(|v| v.as_str())
                    .map(|s| s.to_string());
                let include_static = match args.get("static") {
                    None => None,
                    Some(Value::Bool(b)) => Some(*b),
                    Some(_) => {
                        return ToolErr::typed(
                            "network: 'static' must be a boolean".to_string(),
                            json!({"code": ToolCode::InvalidArgs.as_str(), "reason": ToolReason::BadValue.as_str(), "tool": "network", "arg": "static"}),
                        )
                        .envelope();
                    }
                };
                let limit = args.get("limit").and_then(|v| v.as_i64());
                let index = args.get("index").and_then(|v| v.as_i64());
                let part = args
                    .get("part")
                    .and_then(|v| v.as_str())
                    .map(|s| s.to_string());
                tool_network(
                    browser,
                    action,
                    filter.as_deref(),
                    regex.as_deref(),
                    include_static,
                    limit,
                    index,
                    part.as_deref(),
                )
                .await
            }
        }
        "cdp" => {
            if let Err(e) = check_unknown("cdp", args, &["method", "params", "session"]) {
                return e.envelope();
            }
            let method = match args.get("method").and_then(|v| v.as_str()) {
                Some(m) => m.to_string(),
                None => {
                    return ToolErr::typed(
                        "cdp: missing required arg 'method'".to_string(),
                        json!({"code": ToolCode::InvalidArgs.as_str(), "reason": ToolReason::MissingArg.as_str(), "tool": "cdp"}),
                    )
                    .envelope()
                }
            };
            let params = args.get("params").cloned().unwrap_or(json!({}));
            if !params.is_object() {
                return ToolErr::typed(
                    "cdp: 'params' must be an object".to_string(),
                    json!({"code": ToolCode::InvalidArgs.as_str(), "reason": ToolReason::BadValue.as_str(), "tool": "cdp"}),
                )
                .envelope();
            }
            let session = args
                .get("session")
                .and_then(|v| v.as_str())
                .map(|s| s.to_string());
            tool_cdp(browser, &method, params, session).await
        }
        "assert" => crate::assert::handle(browser, args).await,
        "audit" => crate::audit::handle(browser, args).await,
        "trace" => crate::trace::handle(browser, args).await,
        "metrics" => crate::metrics::handle(browser, args).await,
        "clipboard" => crate::clipboard::handle(browser, args).await,
        "download" => crate::download::handle(browser, args).await,
        other => {
            return ToolErr::typed(
                format!("unknown tool: {other}"),
                json!({"code": ToolCode::InvalidArgs.as_str(), "reason": ToolReason::UnknownTool.as_str(), "name": other}),
            )
            .envelope()
        }
    };
    match r {
        Ok(v) => v,
        Err(e) => e.envelope(),
    }
}

fn attach_navigation_detail(err: &mut ToolErr, mut detail: Value, error_text: Option<&str>) {
    if let Some(nav) = detail.as_object_mut() {
        if let Some(t) = error_text {
            nav.insert("errorText".to_string(), json!(t));
        }
    }
    if let Some(obj) = err.sc.as_object_mut() {
        obj.insert("navigation".to_string(), detail);
    }
}

async fn blank_load_err(
    browser: &Browser,
    url: &str,
    detail: &str,
    error_text: Option<&str>,
) -> ToolErr {
    let mut err = ToolErr::typed(
        format!("navigate: {detail}"),
        json!({"code": ToolCode::BlankLoad.as_str(),
               "reason": ToolReason::Navigated.as_str(), "url": url}),
    );
    attach_navigation_detail(&mut err, browser.nav_diagnostics(url).await, error_text);
    err
}

async fn derive_submit_cap_ms(browser: &Browser) -> u64 {
    let rtt = browser.measured_rtt_ms().await;
    let settle = browser.measured_nav_settle_ms().await;
    (rtt * 16).max(settle).clamp(500, 30_000)
}

async fn derive_load_cap_ms(browser: &Browser, agent_ms: Option<u64>) -> u64 {
    if let Some(ms) = agent_ms {
        return ms;
    }
    let settle = browser.measured_nav_settle_ms().await;
    let rtt = browser.measured_rtt_ms().await;
    (settle * 2).max(rtt * 16).max(2_000)
}

async fn tool_navigate(
    browser: &Browser,
    url: &str,
    agent_timeout_ms: Option<u64>,
) -> Result<Value, ToolErr> {
    let lower = url.trim().to_ascii_lowercase();
    let requested_page = lower.starts_with("http://") || lower.starts_with("https://");
    browser.command("Page.enable", json!({}), true).await?;
    let _ = browser.ensure_network().await;
    let load_cap_ms = derive_load_cap_ms(browser, agent_timeout_ms).await;
    let pre_cap = std::time::Duration::from_millis((browser.measured_rtt_ms().await * 4).max(250));
    browser.wait_for_network_service(pre_cap).await;
    browser.wait_for_load(pre_cap).await;
    browser.begin_nav_observe().await;
    let nav = browser
        .command("Page.navigate", json!({"url": url}), true)
        .await?;
    if let Some(err) = nav.get("errorText").and_then(|v| v.as_str()) {
        if !err.is_empty() {
            if requested_page {
                return Err(blank_load_err(
                    browser,
                    url,
                    &format!("net error loading {url}: {err}"),
                    Some(err),
                )
                .await);
            }
            let mut err_reply = ToolErr::fallback(format!("navigate: {err}"));
            attach_navigation_detail(
                &mut err_reply,
                browser.nav_diagnostics(url).await,
                Some(err),
            );
            return Err(err_reply);
        }
    }
    browser
        .wait_for_load(std::time::Duration::from_millis(load_cap_ms))
        .await;
    let observed = browser.nav_observed().await;
    let title = browser
        .eval("document.title")
        .await?
        .as_str()
        .unwrap_or("")
        .to_string();
    let cur = browser
        .eval("window.location.href")
        .await?
        .as_str()
        .unwrap_or(url)
        .to_string();
    if requested_page && cur == "about:blank" {
        return Err(blank_load_err(
            browser,
            url,
            &format!("requested {url} but the document stayed on about:blank"),
            None,
        )
        .await);
    }
    let titled = !title.is_empty();
    let on_blank = cur.is_empty() || cur == "about:blank";
    let mut reply =
        json!({"url": cur, "title": title, "observed": observed, "timeoutMs": load_cap_ms});
    if let Ok((w, h, _)) = browser.viewport_readback().await {
        reply["viewport"] = json!({"width": w, "height": h});
    }
    if titled || on_blank {
        return Ok(ok_text(reply.to_string()));
    }
    let body_len = browser
        .eval("(((document.body && document.body.innerText) || '') + '').length")
        .await
        .ok()
        .and_then(|v| v.as_f64())
        .unwrap_or(-1.0);
    if body_len == 0.0 {
        if requested_page {
            return Err(blank_load_err(
                browser,
                url,
                &format!("requested {url} but the document is empty"),
                None,
            )
            .await);
        }
        reply["warning"] = json!("possible blank-load race: committed URL with empty document (empty title and empty body text); re-navigate to confirm");
    }
    Ok(ok_text(reply.to_string()))
}

fn parse_ref(s: &str) -> Option<String> {
    let t = s.trim();
    let rest = t.strip_prefix('@')?;
    let id = rest.trim();
    let num = id.strip_prefix('e')?;
    if !num.is_empty() && num.chars().all(|c| c.is_ascii_digit()) {
        Some(id.to_string())
    } else {
        None
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum AxKind {
    Role,
    RoleName,
    Name,
    Text,
    Label,
}

struct AxSel {
    kind: AxKind,
    role: String,
    want: String,
}

const AX_FORMS: &str = "role=<role>, role=<role>[name=\"<accessible name>\"], \
                        name=\"<accessible name>\", text=\"<text>\" or label=\"<label text>\"; \
                        values are double-quoted and an inner double quote is escaped as \\\"";

fn ax_norm(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn ax_eq(a: &str, b: &str) -> bool {
    ax_norm(a).to_lowercase() == ax_norm(b).to_lowercase()
}

fn derived_ax_caps() -> (usize, usize, usize) {
    let budget = crate::browser::token_char_budget();
    let name = crate::browser::budget_slice(budget, 1600, 20).min(240);
    (name, (name * 3 / 4).max(10), (name / 4).max(5))
}

fn derived_text_slice() -> usize {
    let budget = crate::browser::token_char_budget();
    crate::browser::budget_slice(budget, 11, 1000).min(budget)
}

fn derived_eval_chunk() -> usize {
    crate::browser::budget_slice(crate::browser::token_char_budget(), 1024, 10).min(512)
}

fn derived_misc_take() -> usize {
    crate::browser::budget_slice(crate::browser::token_char_budget(), 4096, 8).min(48)
}

fn ax_cap(s: &str) -> String {
    ax_norm(s).chars().take(derived_ax_caps().0).collect()
}

fn snapshot_name(ax_name: &str, tag: &str, sens: bool, info: Option<&Value>) -> String {
    let printed = ax_cap(ax_name);
    let Some(info) = info else {
        return printed;
    };
    if !printed.is_empty() || !matches!(tag, "input" | "textarea" | "select") {
        return printed;
    }
    let s = |k: &str| {
        info.get(k)
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string()
    };
    let (full_val, ph, eid, enm, sel_text, ty) = (
        s("fullVal"),
        s("ph"),
        s("eid"),
        s("enm"),
        s("selText"),
        s("ty"),
    );
    let mut fb = String::new();
    if tag == "select" {
        if !sel_text.is_empty() {
            fb = sel_text;
        } else if !eid.is_empty() {
            fb = eid;
        } else if !enm.is_empty() {
            fb = enm;
        }
    } else if !ph.is_empty() {
        fb = ph;
    } else if !sens && !full_val.is_empty() {
        fb = full_val;
    } else if !eid.is_empty() {
        fb = eid;
    } else if !enm.is_empty() {
        fb = enm;
    } else if tag == "input" && !ty.is_empty() {
        fb = ty;
    }
    ax_cap(&fb)
}

fn ax_unquote(s: &str) -> Option<String> {
    let inner = s.strip_prefix('"')?.strip_suffix('"')?;
    let mut out = String::with_capacity(inner.len());
    let mut it = inner.chars();
    while let Some(c) = it.next() {
        match c {
            '"' => return None,
            '\\' => match it.next()? {
                '"' => out.push('"'),
                '\\' => out.push('\\'),
                other => {
                    out.push('\\');
                    out.push(other);
                }
            },
            c => out.push(c),
        }
    }
    Some(out)
}

fn ax_sel_parse(tool: &str, raw: &str) -> Result<Option<AxSel>, ToolErr> {
    let t = raw.trim();
    let bad = |why: &str| -> ToolErr {
        ToolErr::typed(
            format!("{tool}: malformed selector {raw:?} ({why}); want {AX_FORMS}"),
            json!({"code": ToolCode::InvalidArgs.as_str(), "reason": ToolReason::BadValue.as_str(),
                   "tool": tool, "arg": "element", "element": raw, "forms": AX_FORMS}),
        )
    };
    let mut found: Option<(&str, AxKind)> = None;
    for (kw, kind) in [
        ("role=", AxKind::Role),
        ("name=", AxKind::Name),
        ("text=", AxKind::Text),
        ("label=", AxKind::Label),
    ] {
        if t.get(..kw.len())
            .is_some_and(|p| p.eq_ignore_ascii_case(kw))
        {
            found = Some((&t[kw.len()..], kind));
            break;
        }
    }
    let Some((rest, kind)) = found else {
        let near = ["role", "name", "text", "label"].iter().any(|kw| {
            t.get(..kw.len())
                .is_some_and(|p| p.eq_ignore_ascii_case(kw))
                && t[kw.len()..].trim_start().starts_with('=')
        });
        if near {
            return Err(bad(
                "no space is allowed before '=' and the keyword is written exactly as shown",
            ));
        }
        return Ok(None);
    };
    let (role, want, kind) = match kind {
        AxKind::Role | AxKind::RoleName => {
            let (role_txt, suffix) = match rest.find('[') {
                Some(i) => (&rest[..i], Some(&rest[i..])),
                None => (rest, None),
            };
            let role_txt = role_txt.trim().to_lowercase();
            if role_txt.is_empty()
                || role_txt
                    .chars()
                    .any(|c| c.is_whitespace() || matches!(c, '[' | ']' | '"'))
            {
                return Err(bad("the role must be a bare ARIA role token"));
            }
            match suffix {
                None => (role_txt, String::new(), AxKind::Role),
                Some(s) => {
                    let inner = s
                        .strip_prefix('[')
                        .and_then(|x| x.strip_suffix(']'))
                        .ok_or_else(|| bad("the name filter must close with ]"))?;
                    let (key, val) = inner
                        .split_once('=')
                        .ok_or_else(|| bad("the name filter must be [name=\"...\"]"))?;
                    if !key.trim().eq_ignore_ascii_case("name") {
                        return Err(bad("the only filter is [name=\"...\"]"));
                    }
                    let val = ax_unquote(val.trim())
                        .ok_or_else(|| bad("the filtered name must be double-quoted"))?;
                    if ax_norm(&val).is_empty() {
                        return Err(bad("the filtered name is empty"));
                    }
                    (role_txt, ax_norm(&val), AxKind::RoleName)
                }
            }
        }
        AxKind::Name | AxKind::Text | AxKind::Label => {
            let val = ax_unquote(rest.trim()).ok_or_else(|| {
                bad("the value must be a double-quoted string: single quotes and bare values are not accepted, and an inner double quote is written \\\" (escaped with a backslash)")
            })?;
            if ax_norm(&val).is_empty() {
                return Err(bad("the value is empty"));
            }
            (String::new(), ax_norm(&val), kind)
        }
    };
    Ok(Some(AxSel { kind, role, want }))
}

struct AxNode {
    parent: String,
    role: String,
    name: String,
    backend: Option<i64>,
    ignored: bool,
    from_label: bool,
}

struct AxHit {
    backend: i64,
    role: String,
    name: String,
    at: Option<String>,
    session: Option<String>,
}

impl AxHit {
    fn ctx(&self, tool: &str, element: &str) -> Value {
        json!({"tool": tool, "element": element, "ref": self.at, "role": self.role, "name": self.name})
    }

    fn resolved(&self, element: &str) -> Value {
        json!({"selector": element, "ref": self.at, "role": self.role, "name": self.name})
    }
}

fn ax_name_from_label(node: &Value) -> bool {
    let Some(sources) = node.pointer("/name/sources").and_then(|s| s.as_array()) else {
        return false;
    };
    sources.iter().any(|s| {
        s.get("superseded").and_then(|v| v.as_bool()) != Some(true)
            && matches!(
                s.get("nativeSource").and_then(|v| v.as_str()),
                Some("labelfor") | Some("labelwrapped")
            )
    })
}

async fn frame_ax_tree(
    browser: &Browser,
    tool: &str,
    fid: Option<&str>,
) -> Result<(Value, Option<String>), ToolErr> {
    match browser.ax_tree(fid).await {
        Ok(t) => Ok((t, None)),
        Err(e) => {
            let l = e.to_lowercase();
            if l.contains("no frame with id")
                || l.contains("no such frame")
                || l.contains("cannot find")
            {
                return Err(frame_lookup_err(tool, fid.unwrap_or(""), e));
            }
            let Some(f) = fid else {
                return Err(ToolErr::from(e));
            };
            if let Some((target, sid)) = browser.oop_session_for_frame(f).await {
                return match browser.ax_tree_in_session(&sid, None).await {
                    Ok(t) => Ok((t, Some(sid))),
                    Err(e2) => Err(ToolErr::typed(
                        format!("{tool}: frame '{f}' is out-of-process (target {target}) and has no AX tree readable from this session ({e2}); nothing was resolved and the page was not searched instead"),
                        json!({"code": ToolCode::InvalidTarget.as_str(), "reason": ToolReason::Unreachable.as_str(), "tool": tool, "frame": f, "target": target}),
                    )),
                };
            }
            Err(ToolErr::typed(
                format!("{tool}: frame '{f}' has no AX tree readable from this session ({e}); nothing was resolved and the page was not searched instead - the frame is detached or out of process with no mapped session, and retrying this call cannot help; re-read targets for a live frameId, or address an element on the page"),
                json!({"code": ToolCode::InvalidTarget.as_str(), "reason": ToolReason::Unreachable.as_str(), "tool": tool, "frame": f}),
            ))
        }
    }
}

async fn ax_resolve(
    browser: &Browser,
    tool: &str,
    sel: &AxSel,
    raw: &str,
    fid: Option<&str>,
) -> Result<AxHit, ToolErr> {
    let (tree, session) = frame_ax_tree(browser, tool, fid).await?;
    let empty = Vec::new();
    let raw_nodes = tree
        .get("nodes")
        .and_then(|n| n.as_array())
        .unwrap_or(&empty);
    let mut nodes: Vec<AxNode> = Vec::with_capacity(raw_nodes.len());
    let mut index: std::collections::HashMap<String, usize> =
        std::collections::HashMap::with_capacity(raw_nodes.len());
    for n in raw_nodes.iter() {
        let role = n
            .pointer("/role/value")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_lowercase();
        let name = ax_norm(
            n.pointer("/name/value")
                .and_then(|v| v.as_str())
                .unwrap_or(""),
        );
        if let Some(id) = n.get("nodeId").and_then(|v| v.as_str()) {
            index.insert(id.to_string(), nodes.len());
        }
        nodes.push(AxNode {
            parent: n
                .get("parentId")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string(),
            ignored: n.get("ignored").and_then(|v| v.as_bool()) == Some(true),
            from_label: ax_name_from_label(n),
            backend: n.get("backendDOMNodeId").and_then(|v| v.as_i64()),
            role,
            name,
        });
    }
    let mut text_of: Vec<String> = vec![String::new(); nodes.len()];
    for n in nodes.iter() {
        if n.role != "statictext" || n.name.is_empty() || n.ignored {
            continue;
        }
        let mut cur = n.parent.as_str();
        for _ in 0..64 {
            let Some(&p) = index.get(cur) else { break };
            text_of[p].push_str(&n.name);
            cur = nodes[p].parent.as_str();
        }
    }
    let mut hits: Vec<usize> = Vec::new();
    for (i, n) in nodes.iter().enumerate() {
        if n.ignored || n.backend.is_none() || n.role == "statictext" || n.role == "inlinetextbox" {
            continue;
        }
        let matched = match sel.kind {
            AxKind::Role => n.role == sel.role,
            AxKind::RoleName => {
                n.role == sel.role
                    && (ax_eq(&n.name, &sel.want) || ax_eq(&ax_cap(&n.name), &sel.want))
            }
            AxKind::Name => ax_eq(&n.name, &sel.want) || ax_eq(&ax_cap(&n.name), &sel.want),
            AxKind::Label => {
                n.from_label && (ax_eq(&n.name, &sel.want) || ax_eq(&ax_cap(&n.name), &sel.want))
            }
            AxKind::Text => ax_eq(&text_of[i], &sel.want),
        };
        if matched {
            hits.push(i);
        }
    }
    if sel.kind == AxKind::Text && hits.len() > 1 {
        let set: std::collections::HashSet<usize> = hits.iter().copied().collect();
        let mut outer: std::collections::HashSet<usize> = std::collections::HashSet::new();
        for &h in hits.iter() {
            let mut cur = nodes[h].parent.as_str();
            for _ in 0..64 {
                let Some(&p) = index.get(cur) else { break };
                if set.contains(&p) {
                    outer.insert(p);
                }
                cur = nodes[p].parent.as_str();
            }
        }
        hits.retain(|h| !outer.contains(h));
    }
    let mut synthesized: std::collections::HashMap<usize, String> =
        std::collections::HashMap::new();
    if hits.is_empty() && matches!(sel.kind, AxKind::Name | AxKind::RoleName) {
        for (i, printed) in ax_synthesized_name_hits(browser, &nodes, sel).await {
            hits.push(i);
            synthesized.insert(i, printed);
        }
    }
    let scope = match fid {
        Some(f) => format!(
            "the AX tree of frame '{f}' (that frame only; the page and its other frames are not searched)"
        ),
        None => "the page's own AX tree (content of iframes is not part of it - pass frame= to search inside a frame)".to_string(),
    };
    if hits.is_empty() {
        let about_role = match sel.kind {
            AxKind::Role | AxKind::RoleName => {
                "; the value is an ARIA role string (e.g. button, generic, StaticText, Iframe with a capital I), not a tag name or an element selector".to_string()
            }
            _ => String::new(),
        };
        return Err(ToolErr::typed(
            format!("{tool}: no element matches selector {raw} (searched {scope}){about_role}"),
            json!({"code": ToolCode::InvalidTarget.as_str(), "reason": ToolReason::NotFound.as_str(),
                   "tool": tool, "element": raw, "frame": fid}),
        ));
    }
    let mut seen: std::collections::HashSet<i64> = std::collections::HashSet::new();
    let mut cands: Vec<AxHit> = Vec::with_capacity(hits.len());
    for i in hits.iter().copied() {
        let backend = nodes[i].backend.unwrap_or_default();
        if !seen.insert(backend) {
            continue;
        }
        let at = browser
            .ref_for_backend(backend)
            .await
            .map(|id| format!("@{id}"));
        cands.push(AxHit {
            backend,
            role: nodes[i].role.clone(),
            name: synthesized
                .get(&i)
                .cloned()
                .unwrap_or_else(|| ax_cap(&nodes[i].name)),
            at,
            session: session.clone(),
        });
    }
    if cands.len() > 1 {
        let listed: Vec<String> = cands
            .iter()
            .map(|c| match &c.at {
                Some(at) => format!("{at} {} \"{}\"", c.role, c.name),
                None => format!("(no ref) {} \"{}\"", c.role, c.name),
            })
            .collect();
        let missing = cands.iter().any(|c| c.at.is_none());
        let hint = if missing {
            match fid {
                Some(f) => format!("; snapshot with frame={f} to mint @eN for these candidates"),
                None => "; snapshot to mint @eN for these candidates".to_string(),
            }
        } else {
            String::new()
        };
        return Err(ToolErr::typed(
            format!(
                "{tool}: selector {raw} is ambiguous ({} elements match; act on one @eN instead): {}{hint}",
                cands.len(),
                listed.join(", ")
            ),
            json!({"code": ToolCode::InvalidTarget.as_str(), "reason": ToolReason::Ambiguous.as_str(),
                   "tool": tool, "element": raw, "frame": fid,
                   "candidates": cands.iter().map(|c| json!({"ref": c.at, "role": c.role, "name": c.name})).collect::<Vec<_>>()}),
        ));
    }
    Ok(cands.remove(0))
}

async fn ax_synthesized_name_hits(
    browser: &Browser,
    nodes: &[AxNode],
    sel: &AxSel,
) -> Vec<(usize, String)> {
    const CONTROL_ROLES: &[&str] = &[
        "textbox",
        "searchbox",
        "combobox",
        "listbox",
        "checkbox",
        "radio",
        "spinbutton",
        "slider",
        "button",
    ];
    let mut cands: Vec<usize> = Vec::new();
    for (i, n) in nodes.iter().enumerate() {
        if n.ignored
            || n.backend.is_none()
            || !n.name.is_empty()
            || !CONTROL_ROLES.contains(&n.role.as_str())
            || (sel.kind == AxKind::RoleName && n.role != sel.role)
        {
            continue;
        }
        cands.push(i);
        if cands.len() >= 200 {
            break;
        }
    }
    if cands.is_empty() {
        return Vec::new();
    }
    let mut oids: Vec<String> = Vec::with_capacity(cands.len());
    let mut keep: Vec<usize> = Vec::with_capacity(cands.len());
    for i in cands {
        let backend = nodes[i].backend.unwrap_or_default();
        match browser
            .command("DOM.resolveNode", json!({"backendNodeId": backend}), true)
            .await
        {
            Ok(v) => {
                if let Some(oid) = v
                    .get("object")
                    .and_then(|o| o.get("objectId"))
                    .and_then(|x| x.as_str())
                {
                    oids.push(oid.to_string());
                    keep.push(i);
                }
            }
            Err(_) => continue,
        }
    }
    let infos = enrich_objects(browser, &oids).await;
    keep.into_iter()
        .zip(infos)
        .filter(|(_, info)| info.is_object())
        .filter_map(|(i, info)| {
            let tag = info.get("tag").and_then(|v| v.as_str()).unwrap_or("");
            let sens = info.get("sens").and_then(|v| v.as_bool()).unwrap_or(false);
            let printed = snapshot_name(&nodes[i].name, tag, sens, Some(&info));
            (!printed.is_empty() && ax_eq(&printed, &sel.want)).then_some((i, printed))
        })
        .collect()
}

async fn ax_object(
    browser: &Browser,
    tool: &str,
    element: &str,
    hit: &AxHit,
) -> Result<String, ToolErr> {
    let gone = || {
        ToolErr::typed(
            format!("{tool}: element for selector {element} is gone (its AX node no longer resolves; re-snapshot and pick an @eN, or retry the selector)"),
            json!({"code": ToolCode::InvalidTarget.as_str(), "reason": ToolReason::NotFound.as_str(),
                   "tool": tool, "element": element, "role": hit.role, "name": hit.name}),
        )
    };
    match match hit.session.as_deref() {
        Some(sid) => browser.resolve_node_in_session(sid, hit.backend).await,
        None => {
            browser
                .command(
                    "DOM.resolveNode",
                    json!({"backendNodeId": hit.backend}),
                    true,
                )
                .await
        }
    } {
        Ok(v) => v
            .get("object")
            .and_then(|o| o.get("objectId"))
            .and_then(|x| x.as_str())
            .map(|s| s.to_string())
            .ok_or_else(gone),
        Err(e) => {
            let l = e.to_lowercase();
            if l.contains("could not find node")
                || l.contains("no node with given id")
                || l.contains("does not belong to the document")
            {
                Err(gone())
            } else {
                Err(ToolErr::fallback(e))
            }
        }
    }
}

fn ax_status_err(tool: &str, element: &str, hit: &AxHit, status: Option<&str>) -> Option<ToolErr> {
    let ctx = hit.ctx(tool, element);
    let typed = |code: ToolCode, reason: ToolReason, what: &str| {
        let mut sc = ctx.clone();
        if let Some(o) = sc.as_object_mut() {
            o.insert("code".to_string(), json!(code.as_str()));
            o.insert("reason".to_string(), json!(reason.as_str()));
        }
        Some(ToolErr::typed(
            format!("{tool}: element is {what}: {element}"),
            sc,
        ))
    };
    match status? {
        "GLADIUS_NOTFOUND" => Some(ToolErr::typed(
            format!(
                "{tool}: element for selector {element} is gone (the AX node no longer resolves)"
            ),
            json!({"code": ToolCode::InvalidTarget.as_str(), "reason": ToolReason::NotFound.as_str(),
                   "tool": tool, "element": element, "role": hit.role, "name": hit.name}),
        )),
        "GLADIUS_DISABLED" => typed(ToolCode::NotActionable, ToolReason::Disabled, "disabled"),
        "GLADIUS_READONLY" => typed(ToolCode::NotActionable, ToolReason::Readonly, "read-only"),
        "GLADIUS_HIDDEN" => typed(ToolCode::NotActionable, ToolReason::Hidden, "hidden"),
        "GLADIUS_OCCLUDED" => typed(ToolCode::NotActionable, ToolReason::Occluded, "occluded"),
        "GLADIUS_NOTSELECT" => typed(
            ToolCode::InvalidTarget,
            ToolReason::NotSelect,
            "not a <select>",
        ),
        "GLADIUS_NOTFILE" => typed(
            ToolCode::InvalidTarget,
            ToolReason::NotFile,
            "not a file input",
        ),
        s if s.starts_with("GLADIUS_NOTEDIT:") => Some(type_not_editable(
            "type",
            &s["GLADIUS_NOTEDIT:".len()..],
            &ctx,
        )),
        _ => None,
    }
}

fn with_resolved(reply: Value, element: &str, hit: &AxHit) -> Value {
    let mut sc = reply
        .get("structuredContent")
        .cloned()
        .unwrap_or(Value::Null);
    if let Some(o) = sc.as_object_mut() {
        o.insert("resolved".to_string(), hit.resolved(element));
    }
    let text = sc.to_string();
    json!({"content": [{"type": "text", "text": text}], "structuredContent": sc})
}

pub(crate) async fn guard_ref(
    browser: &Browser,
    tool: &str,
    _element: &str,
    id: &str,
) -> Result<String, ToolErr> {
    if browser.ref_label(id).await.is_none() {
        return Err(ToolErr::typed(
            format!("stale ref: {tool}: unknown ref @{id} (no such ref; take a fresh snapshot)"),
            json!({"code": ToolCode::StaleRef.as_str(), "reason": ToolReason::Unknown.as_str(), "tool": tool, "ref": format!("@{id}")}),
        ));
    }
    let snap = browser.snap_url().await;
    if !snap.is_empty() {
        let cur = browser
            .eval("window.location.href")
            .await
            .ok()
            .and_then(|v| v.as_str().map(|s| s.to_string()))
            .unwrap_or_default();
        if !cur.is_empty() && cur != snap {
            return Err(ToolErr::typed(
                format!("stale ref: {tool}: ref @{id} is stale (page navigated from {snap} to {cur}; take a fresh snapshot)"),
                json!({"code": ToolCode::StaleRef.as_str(), "reason": ToolReason::Navigated.as_str(), "tool": tool, "ref": format!("@{id}")}),
            ));
        }
    }
    Ok(format!("@{id}"))
}

pub(crate) fn stale_gone(tool: &str, element: &str, id: &str) -> ToolErr {
    let _ = element;
    ToolErr::typed(
        format!("stale ref: {tool}: ref @{id} is stale (node gone; take a fresh snapshot)"),
        json!({"code": ToolCode::StaleRef.as_str(), "reason": ToolReason::NodeGone.as_str(), "tool": tool, "ref": format!("@{id}")}),
    )
}

pub(crate) async fn resolve_ref_object(
    browser: &Browser,
    tool: &str,
    id: &str,
) -> Result<Option<String>, ToolErr> {
    let Some(backend) = browser.ref_backend(id).await else {
        return Ok(None);
    };
    let session = browser.ref_session(id).await;
    let resolved = match session.as_deref() {
        Some(sid) => browser.resolve_node_in_session(sid, backend).await,
        None => {
            browser
                .command("DOM.resolveNode", json!({"backendNodeId": backend}), true)
                .await
        }
    };
    match resolved {
        Ok(v) => match v
            .get("object")
            .and_then(|o| o.get("objectId"))
            .and_then(|x| x.as_str())
        {
            Some(oid) => Ok(Some(oid.to_string())),
            None => Err(stale_gone(tool, "", id)),
        },
        Err(e) => {
            let l = e.to_lowercase();
            if l.contains("could not find node")
                || l.contains("no node with given id")
                || l.contains("does not belong to the document")
            {
                Err(stale_gone(tool, "", id))
            } else {
                Err(ToolErr::fallback(e))
            }
        }
    }
}

pub(crate) async fn call_on_object(
    browser: &Browser,
    object_id: &str,
    func: &str,
    args: Vec<Value>,
) -> Result<Value, ToolErr> {
    call_on_object_in(browser, None, object_id, func, args).await
}

pub(crate) async fn call_on_object_in(
    browser: &Browser,
    session: Option<&str>,
    object_id: &str,
    func: &str,
    args: Vec<Value>,
) -> Result<Value, ToolErr> {
    let r = browser
        .call_function_on_in_session(
            session,
            json!({"objectId": object_id, "functionDeclaration": func,
                   "returnByValue": true, "awaitPromise": true, "arguments": args}),
        )
        .await
        .map_err(ToolErr::fallback)?;
    if let Some(ex) = r.get("exceptionDetails") {
        return Err(ToolErr::typed(
            format!("js exception: {ex}"),
            json!({"code": ToolCode::JsError.as_str(), "reason": ToolReason::Thrown.as_str()}),
        ));
    }
    match r.get("result").and_then(|x| x.get("value")) {
        Some(v) => Ok(v.clone()),
        None => Err(ToolErr::typed(
            "callFunctionOn: expression returned no value".to_string(),
            json!({"code": ToolCode::JsError.as_str(), "reason": ToolReason::UndefinedResult.as_str()}),
        )),
    }
}

const VALUE_LEN_FN: &str = r#"function() {
  const el = this;
  let n = null;
  try { if (typeof el.value === "string") n = el.value.length; else if (el.isContentEditable) n = (el.textContent || "").length; } catch (e) {}
  return n;
}"#;

fn type_reply(typed: &str, value_length: Option<u64>) -> Value {
    let typed_len = typed.encode_utf16().count() as u64;
    let mut out = json!({"ok": true});
    if let Some(n) = value_length {
        out["valueLength"] = json!(n);
        if n != typed_len {
            out["note"] = json!(format!(
                "typed {typed_len} UTF-16 characters but the field now holds {n} (maxlength, pattern, or an input handler transformed it)"
            ));
        }
    }
    ok_text(out.to_string())
}

fn ref_in_frame(tool: &str, element: &str, frame: &str) -> ToolErr {
    ToolErr::typed(
        format!("{tool}: ref '{element}' was minted by a snapshot of a different frame than '{frame}'; a ref is actionable only in the frame whose own snapshot minted it - take a snapshot with frame='{frame}' for its refs, or use a CSS or AX selector"),
        json!({"code": ToolCode::InvalidArgs.as_str(), "reason": ToolReason::BadValue.as_str(), "tool": tool, "arg": "frame", "frame": frame, "element": element}),
    )
}

fn frame_id_ok(tool: &str, frame: Option<&str>) -> Result<Option<String>, ToolErr> {
    match frame {
        None => Ok(None),
        Some(f) if f.trim().is_empty() => Err(ToolErr::typed(
            format!("{tool}: 'frame' must be a non-empty CDP frameId (from targets)"),
            json!({"code": ToolCode::InvalidArgs.as_str(), "reason": ToolReason::BadValue.as_str(), "tool": tool, "arg": "frame"}),
        )),
        Some(f) => Ok(Some(f.to_string())),
    }
}

fn frame_lookup_err(tool: &str, fid: &str, e: String) -> ToolErr {
    let l = e.to_lowercase();
    if l.contains("no frame with id") || l.contains("no such frame") || l.contains("cannot find") {
        ToolErr::typed(
            format!("{tool}: no frame with id '{fid}'"),
            json!({"code": ToolCode::InvalidTarget.as_str(), "reason": ToolReason::NotFound.as_str(), "tool": tool, "frame": fid}),
        )
    } else {
        ToolErr::fallback(e)
    }
}

pub(crate) async fn frame_realm_eval(
    browser: &Browser,
    tool: &str,
    fid: &str,
    expr: &str,
) -> Result<Value, ToolErr> {
    if let Some((_, sid)) = browser.oop_session_for_frame(fid).await {
        return browser
            .eval_in_session(&sid, expr)
            .await
            .map_err(ToolErr::from);
    }
    browser
        .eval_in_frame(fid, expr)
        .await
        .map_err(|e| frame_lookup_err(tool, fid, e))
}

async fn frame_owner_hit_ok(
    browser: &Browser,
    tool: &str,
    element: &str,
    fid: &str,
    lx: f64,
    ly: f64,
) -> Result<(f64, f64), ToolErr> {
    fn occluded(tool: &str, element: &str, fid: &str) -> ToolErr {
        ToolErr::typed(
            format!(
                "{tool}: element is occluded by another element (no {tool} dispatched): {element}"
            ),
            json!({"code": ToolCode::NotActionable.as_str(), "reason": ToolReason::Occluded.as_str(), "tool": tool, "element": element, "frame": fid}),
        )
    }
    const ATTR: &str = "data-gladius-frame-owner";
    let attr_lit =
        serde_json::to_string(ATTR).unwrap_or_else(|_| "\"data-gladius-frame-owner\"".to_string());
    let levels = browser
        .frame_chain_points(fid, lx, ly)
        .await
        .map_err(|e| frame_lookup_err(tool, fid, e))?;
    if levels.is_empty() {
        return Ok((lx, ly));
    }
    let nodes = browser
        .frame_owner_nodes(fid)
        .await
        .map_err(|e| frame_lookup_err(tool, fid, e))?;
    if nodes.len() != levels.len() {
        return Err(ToolErr::fallback(format!(
            "{tool}: frame owner chain mismatch for frame '{fid}'"
        )));
    }
    let mut verdict: Result<(), ToolErr> = Ok(());
    for nid in &nodes {
        if let Err(e) = browser
            .command(
                "DOM.setAttributeValue",
                json!({"nodeId": nid, "name": ATTR, "value": "1"}),
                true,
            )
            .await
        {
            verdict = Err(ToolErr::from(e));
            break;
        }
    }
    if verdict.is_ok() {
        for (realm, x, y) in &levels {
            let expr = format!("((x, y, attr) => {{ const h = document.elementFromPoint(x, y); if (!h) return 'NONE'; let n = h; while (n) {{ try {{ if (n.hasAttribute && n.hasAttribute(attr)) return 'OWNER'; }} catch (e) {{}} n = n.parentElement; }} return (h.tagName || 'NONE'); }})({x}, {y}, {attr_lit})");
            let v: Result<Value, ToolErr> = match realm {
                None => browser.eval(&expr).await.map_err(ToolErr::from),
                Some(p) => frame_realm_eval(browser, tool, p, &expr).await,
            };
            match v {
                Ok(v) if v.as_str() == Some("OWNER") => {}
                Ok(_) => {
                    verdict = Err(occluded(tool, element, fid));
                    break;
                }
                Err(e) => {
                    verdict = Err(e);
                    break;
                }
            }
        }
    }
    for realm in levels.iter().map(|(r, _, _)| r) {
        let cleanup = format!("((attr) => {{ try {{ document.querySelectorAll('[' + attr + ']').forEach((n) => n.removeAttribute(attr)); }} catch (e) {{}} return 'ok'; }})({attr_lit})");
        match realm {
            None => {
                let _ = browser.eval(&cleanup).await;
            }
            Some(p) => {
                let _ = frame_realm_eval(browser, tool, p, &cleanup).await;
            }
        }
    }
    let (mx, my) = levels.last().map(|(_, x, y)| (*x, *y)).unwrap_or((lx, ly));
    verdict.map(|()| (mx, my))
}

fn node_json(it: &Value) -> Value {
    let mut node = json!({
        "ref": it.get("ref").and_then(|x| x.as_str()).unwrap_or(""),
        "role": it.get("role").and_then(|x| x.as_str()).unwrap_or(""),
        "name": it.get("name").and_then(|x| x.as_str()).unwrap_or(""),
        "tag": it.get("tag").and_then(|x| x.as_str()).unwrap_or(""),
        "disabled": it.get("disabled").and_then(|x| x.as_bool()).unwrap_or(false),
        "value": it.get("value").and_then(|x| x.as_str()).unwrap_or(""),
    });
    if let Some(selector) = it.get("selector").and_then(|x| x.as_str()) {
        if !selector.is_empty() {
            node["selector"] = json!(selector);
        }
    }
    if let Some(box_value) = it.get("box").filter(|b| b.is_object()) {
        node["box"] = box_value.clone();
    }
    node
}

#[allow(clippy::too_many_arguments)]
async fn emit_paged_snapshot(
    browser: &Browser,
    mode: &str,
    frame: Option<&str>,
    offset: usize,
    snapshot_id: Option<&str>,
    start: usize,
    url: String,
    title: String,
    items: Vec<Value>,
    text: String,
    scope: &SnapScope,
    viewport: Option<Value>,
) -> Result<Value, ToolErr> {
    if offset > 0 && snapshot_id.is_none() {
        return Err(ToolErr::typed(
            format!(
                "snapshot: offset {offset} requires snapshotId (the id the offset:0 render returned; paging slices that render and never re-renders)"
            ),
            json!({"code": ToolCode::InvalidArgs.as_str(), "reason": ToolReason::MissingArg.as_str(), "tool": "snapshot",
                   "arg": "snapshotId", "offset": offset}),
        ));
    }
    let _paging_guard = if offset > 0 {
        Some(browser.lock_snapshot().await)
    } else {
        None
    };
    let cache = if offset == 0 {
        let mut lines: Vec<String> = Vec::with_capacity(items.len() + 3);
        lines.push(format!("AX snapshot: {title} <{url}>"));
        for it in items.iter() {
            let r = it.get("ref").and_then(|x| x.as_str()).unwrap_or("?");
            let role = it.get("role").and_then(|x| x.as_str()).unwrap_or("");
            let name = it.get("name").and_then(|x| x.as_str()).unwrap_or("");
            let tag = it.get("tag").and_then(|x| x.as_str()).unwrap_or("");
            let val = it.get("value").and_then(|x| x.as_str()).unwrap_or("");
            let dis = it
                .get("disabled")
                .and_then(|x| x.as_bool())
                .unwrap_or(false);
            let mut ln = format!("- {role} \"{name}\" [@{r}] ({tag})");
            if !val.is_empty() {
                ln.push_str(&format!(" value=\"{val}\""));
            }
            if dis {
                ln.push_str(" [disabled]");
            }
            lines.push(ln);
        }
        let mut lo: Option<u64> = None;
        let mut hi: Option<u64> = None;
        for it in items.iter() {
            if let Some(n) = it
                .get("ref")
                .and_then(|x| x.as_str())
                .and_then(|s| s.trim_start_matches('e').parse::<u64>().ok())
            {
                lo = Some(lo.map_or(n, |v: u64| v.min(n)));
                hi = Some(hi.map_or(n, |v: u64| v.max(n)));
            }
        }
        let (ref_lo, ref_hi) = match (lo, hi) {
            (Some(a), Some(b)) => (format!("e{a}"), format!("e{b}")),
            _ => (
                format!("e{}", start + 1),
                format!("e{}", start + items.len()),
            ),
        };
        let c = crate::browser::SnapshotCache {
            id: browser.next_snapshot_id(),
            mode: mode.to_string(),
            frame: frame.unwrap_or("").to_string(),
            scope: scope.label.clone(),
            lines,
            text,
            url,
            title,
            nodes: items.iter().map(node_json).collect(),
            start,
            ref_lo,
            ref_hi,
            viewport,
        };
        browser.store_snapshot(c.clone()).await;
        c
    } else {
        let c = browser.cached_snapshot().await.ok_or_else(|| {
            ToolErr::typed(
                "snapshot: no cached render to page; call snapshot without offset first"
                    .to_string(),
                json!({"code": ToolCode::InvalidArgs.as_str(), "reason": ToolReason::SnapshotExpired.as_str(), "tool": "snapshot", "offset": offset}),
            )
        })?;
        if let Some(want) = snapshot_id {
            if want != c.id {
                return Err(ToolErr::typed(
                    format!(
                        "snapshot: snapshotId '{want}' does not match the cached render '{}'; re-snapshot from offset 0",
                        c.id
                    ),
                    json!({"code": ToolCode::InvalidArgs.as_str(), "reason": ToolReason::SnapshotExpired.as_str(), "tool": "snapshot", "snapshotId": want}),
                ));
            }
        }
        if c.mode != mode || c.frame != frame.unwrap_or("") {
            return Err(ToolErr::typed(
                "snapshot: offset paging must use the same mode/frame as the cached render; re-snapshot from offset 0".to_string(),
                json!({"code": ToolCode::InvalidArgs.as_str(), "reason": ToolReason::SnapshotExpired.as_str(), "tool": "snapshot", "offset": offset}),
            ));
        }
        if c.scope != scope.label {
            return Err(ToolErr::typed(
                format!(
                    "snapshot: the cached render belongs to {} and this call reads {}; re-snapshot from offset 0",
                    if c.scope.is_empty() {
                        "the legacy page".to_string()
                    } else {
                        c.scope.clone()
                    },
                    if scope.label.is_empty() {
                        "the legacy page".to_string()
                    } else {
                        scope.label.clone()
                    }
                ),
                json!({"code": ToolCode::InvalidArgs.as_str(), "reason": ToolReason::SnapshotExpired.as_str(), "tool": "snapshot", "offset": offset}),
            ));
        }
        c
    };
    reply_from_cache(&cache, mode, frame, offset, snapshot_id, scope)
}

fn reply_from_cache(
    cache: &crate::browser::SnapshotCache,
    mode: &str,
    frame: Option<&str>,
    offset: usize,
    snapshot_id: Option<&str>,
    scope: &SnapScope,
) -> Result<Value, ToolErr> {
    if offset > 0 {
        if let Some(want) = snapshot_id {
            if want != cache.id {
                return Err(ToolErr::typed(
                    format!(
                        "snapshot: snapshotId '{want}' does not match the cached render '{}'; re-snapshot from offset 0",
                        cache.id
                    ),
                    json!({"code": ToolCode::InvalidArgs.as_str(), "reason": ToolReason::SnapshotExpired.as_str(), "tool": "snapshot", "snapshotId": want}),
                ));
            }
        }
        if cache.mode != mode || cache.frame != frame.unwrap_or("") {
            return Err(ToolErr::typed(
                "snapshot: offset paging must use the same mode/frame as the cached render; re-snapshot from offset 0".to_string(),
                json!({"code": ToolCode::InvalidArgs.as_str(), "reason": ToolReason::SnapshotExpired.as_str(), "tool": "snapshot", "offset": offset}),
            ));
        }
        if cache.scope != scope.label {
            return Err(ToolErr::typed(
                format!(
                    "snapshot: the cached render belongs to {} and this call reads {}; re-snapshot from offset 0",
                    if cache.scope.is_empty() {
                        "the legacy page".to_string()
                    } else {
                        cache.scope.clone()
                    },
                    if scope.label.is_empty() {
                        "the legacy page".to_string()
                    } else {
                        scope.label.clone()
                    }
                ),
                json!({"code": ToolCode::InvalidArgs.as_str(), "reason": ToolReason::SnapshotExpired.as_str(), "tool": "snapshot", "offset": offset}),
            ));
        }
    }
    let cap = 8000usize;
    let total_lines = cache.lines.len();
    let total_nodes = cache.nodes.len();
    if offset >= total_lines {
        return Err(ToolErr::typed(
            format!("snapshot: offset {offset} is past the end (totalLines {total_lines})"),
            json!({"code": ToolCode::InvalidArgs.as_str(), "reason": ToolReason::BadValue.as_str(), "tool": "snapshot", "arg": "offset", "offset": offset, "totalLines": total_lines}),
        ));
    }
    let mut end = offset;
    let mut last_fit: Option<(String, usize, bool)> = None;
    while end < total_lines {
        end += 1;
        let last = end >= total_lines;
        let mut footer = if total_nodes == 0 {
            format!("\n[snapshot: {total_nodes} nodes, refs none]")
        } else if cache.ref_lo.is_empty() {
            format!(
                "\n[snapshot: {total_nodes} nodes, refs @e{}..@e{}]",
                cache.start + 1,
                cache.start + total_nodes
            )
        } else {
            format!(
                "\n[snapshot: {total_nodes} nodes, refs @{}..@{}]",
                cache.ref_lo, cache.ref_hi
            )
        };
        if last {
            footer.push_str(&format!(
                "\n[page: lines {offset}..{end} of {total_lines}; complete]"
            ));
        } else {
            footer.push_str(&format!(
                "\n[page: lines {offset}..{end} of {total_lines}; next offset {end}]"
            ));
            let rest_chars: usize = cache
                .lines
                .iter()
                .skip(end)
                .map(|l| l.chars().count() + 1)
                .sum::<usize>()
                + cache.text.chars().count();
            footer.push_str(&format!(
                "\n[truncated: showing {end} of {total_lines} lines, {rest_chars} chars omitted]"
            ));
        }
        let body = cache.lines[offset..end].join("\n");
        let mut tail = if last && !cache.text.is_empty() {
            format!("\n{}", cache.text)
        } else {
            String::new()
        };
        let mut tail_cut = false;
        let mut full = format!("{body}{tail}{footer}");
        if full.chars().count() > cap && !tail.is_empty() {
            tail_cut = true;
            let room = cap
                .saturating_sub(body.chars().count())
                .saturating_sub(footer.chars().count());
            tail = tail.chars().take(room).collect();
            full = format!("{body}{tail}{footer}");
        }
        if full.chars().count() <= cap {
            let done = last;
            last_fit = Some((full, end, tail_cut));
            if done {
                break;
            }
        } else {
            break;
        }
    }
    let Some((full, end, tail_cut)) = last_fit else {
        let line_chars = cache.lines[offset].chars().count();
        return Err(ToolErr::typed(
            format!(
                "snapshot: line {offset} is {line_chars} chars and alone exceeds the {cap}-char page cap; cannot page this render (re-snapshot with mode:\"text\" for the page text)"
            ),
            json!({"code": ToolCode::InvalidArgs.as_str(), "reason": ToolReason::BadValue.as_str(), "tool": "snapshot",
                   "arg": "offset", "offset": offset, "lineChars": line_chars,
                   "totalLines": total_lines, "cap": cap}),
        ));
    };
    let next = if end < total_lines { Some(end) } else { None };
    let truncated = next.is_some() || tail_cut;
    let node_lo = offset.saturating_sub(1).min(total_nodes);
    let node_hi = end.saturating_sub(1).min(total_nodes);
    let nodes: Vec<Value> = if node_hi > node_lo {
        cache.nodes[node_lo..node_hi].to_vec()
    } else {
        Vec::new()
    };
    let mut structured = json!({
        "url": cache.url, "title": cache.title, "truncated": truncated,
        "nodes": nodes, "snapshotId": cache.id,
        "offset": offset, "totalLines": total_lines,
        "nextOffset": match next { Some(n) => json!(n), None => Value::Null },
    });
    if let Some(obj) = structured.as_object_mut() {
        if let (Some(ctx), Some(tgt)) = (&scope.context, &scope.target) {
            obj.insert("context".to_string(), json!(ctx));
            obj.insert("target".to_string(), json!(tgt));
        }
        if let Some(vp) = &cache.viewport {
            obj.insert("viewport".to_string(), vp.clone());
        }
    }
    Ok(ok_snapshot(full, structured))
}

fn ok_snapshot(text: String, mut structured: Value) -> Value {
    if let Some(o) = structured.as_object_mut() {
        o.insert("content_trust".to_string(), json!("untrusted_page_content"));
    }
    json!({"content": [{"type": "text", "text": text},
                       {"type": "text", "text": structured.to_string()}],
           "structuredContent": structured})
}

fn echo_viewport(mut envelope: Value, viewport: &Value) -> Value {
    if let Some(sc) = envelope
        .get_mut("structuredContent")
        .and_then(|v| v.as_object_mut())
    {
        if !sc.contains_key("viewport") {
            sc.insert("viewport".to_string(), viewport.clone());
        }
    }
    envelope
}

#[derive(Clone, Default)]
struct SnapScope {
    label: String,
    context: Option<String>,
    target: Option<String>,
}

#[allow(clippy::too_many_arguments)]
async fn tool_snapshot(
    browser: &Browser,
    mode: Option<&str>,
    boxes: bool,
    force: bool,
    frame: Option<&str>,
    offset: usize,
    snapshot_id: Option<&str>,
    context: Option<&str>,
    page: Option<&str>,
) -> Result<Value, ToolErr> {
    if page.is_some() && context.is_none() {
        return Err(ToolErr::typed(
            "snapshot: 'page' names a page inside a named context; pass 'context' with it"
                .to_string(),
            json!({"code": ToolCode::InvalidArgs.as_str(), "reason": ToolReason::MissingArg.as_str(), "tool": "snapshot", "arg": "context"}),
        ));
    }
    if context.is_some() && frame.is_some() {
        return Err(ToolErr::typed(
            "snapshot: 'frame' scopes the legacy page's tree and 'context' reads a context page; \
             pass one (frame-scoped refs do not exist for context pages)"
                .to_string(),
            json!({"code": ToolCode::InvalidArgs.as_str(), "reason": ToolReason::BadValue.as_str(), "tool": "snapshot", "arg": "frame"}),
        ));
    }
    if boxes {
        if matches!(mode, Some("legacy") | Some("text")) {
            return Err(ToolErr::typed(
                "snapshot: 'boxes' is only measured on the default AX snapshot; mode 'legacy' and mode 'text' do not report viewport boxes".to_string(),
                json!({"code": ToolCode::InvalidArgs.as_str(), "reason": ToolReason::BadValue.as_str(), "tool": "snapshot", "arg": "mode"}),
            ));
        }
        if frame.is_some() {
            return Err(ToolErr::typed(
                "snapshot: 'boxes' is not measured for a frame-scoped snapshot; frame coordinates are not top-level viewport pixels".to_string(),
                json!({"code": ToolCode::InvalidArgs.as_str(), "reason": ToolReason::BadValue.as_str(), "tool": "snapshot", "arg": "frame"}),
            ));
        }
        if page.is_some() {
            return Err(ToolErr::typed(
                "snapshot: 'boxes' is not measured for a named context page".to_string(),
                json!({"code": ToolCode::InvalidArgs.as_str(), "reason": ToolReason::BadValue.as_str(), "tool": "snapshot", "arg": "page"}),
            ));
        }
        if context.is_some() {
            return Err(ToolErr::typed(
                "snapshot: 'boxes' is not measured for a named context page".to_string(),
                json!({"code": ToolCode::InvalidArgs.as_str(), "reason": ToolReason::BadValue.as_str(), "tool": "snapshot", "arg": "context"}),
            ));
        }
        if offset > 0 {
            return Err(ToolErr::typed(
                "snapshot: 'boxes' with offset > 0 would re-measure a paged render; page the boxed snapshotId without 'boxes' instead".to_string(),
                json!({"code": ToolCode::InvalidArgs.as_str(), "reason": ToolReason::BadValue.as_str(), "tool": "snapshot", "arg": "offset"}),
            ));
        }
    }
    let page_ctx = match context {
        Some(name) => Some(
            browser
                .context_page(name, page)
                .await
                .map_err(ToolErr::from)?,
        ),
        None => None,
    };
    let scope = match &page_ctx {
        Some(cp) => SnapScope {
            label: format!("context:{}#{}", cp.context, cp.target),
            context: Some(cp.context.clone()),
            target: Some(cp.target.clone()),
        },
        None => SnapScope::default(),
    };
    let result = match mode {
        Some("text") => {
            if offset > 0 {
                return Err(ToolErr::typed(
                    "snapshot: mode 'text' is not line-paged (use the default AX mode for refs and offset paging)".to_string(),
                    json!({"code": ToolCode::InvalidArgs.as_str(), "reason": ToolReason::BadValue.as_str(), "tool": "snapshot", "arg": "offset"}),
                ));
            }
            tool_snapshot_text_frame(browser, frame, page_ctx.as_ref()).await
        }
        Some("legacy") if page_ctx.is_some() => Err(ToolErr::typed(
            "snapshot: mode 'legacy' reads the legacy DOM and stamps refs into it, so it does not \
             read a context page; use the default AX mode (or mode \"text\") with context="
                .to_string(),
            json!({"code": ToolCode::InvalidArgs.as_str(), "reason": ToolReason::BadValue.as_str(), "tool": "snapshot", "arg": "mode"}),
        )),
        Some("legacy") if offset > 0 => {
            emit_paged_snapshot(
                browser,
                "legacy",
                frame,
                offset,
                snapshot_id,
                0,
                String::new(),
                String::new(),
                Vec::new(),
                String::new(),
                &scope,
                None,
            )
            .await
        }
        Some("ax") | None if offset > 0 => {
            emit_paged_snapshot(
                browser,
                "ax",
                frame,
                offset,
                snapshot_id,
                0,
                String::new(),
                String::new(),
                Vec::new(),
                String::new(),
                &scope,
                None,
            )
            .await
        }
        Some("legacy") => tool_snapshot_legacy(browser, frame, offset, snapshot_id).await,
        Some("ax") | None => {
            tool_snapshot_ax(
                browser,
                boxes,
                force,
                frame,
                offset,
                snapshot_id,
                page_ctx.as_ref(),
            )
            .await
        }
        Some(other) => Err(ToolErr::typed(
            format!("snapshot: unknown mode '{other}' (want 'ax'|'legacy'|'text')"),
            json!({"code": ToolCode::InvalidArgs.as_str(), "reason": ToolReason::BadValue.as_str(), "tool": "snapshot", "arg": "mode", "want": other}),
        )),
    };
    let result = result?;
    if page_ctx.is_some() {
        return Ok(result);
    }
    if result
        .get("structuredContent")
        .and_then(|v| v.get("viewport"))
        .is_some()
    {
        return Ok(result);
    }
    if let Ok((w, h, _)) = browser.viewport_readback().await {
        Ok(echo_viewport(result, &json!({"width": w, "height": h})))
    } else {
        Ok(result)
    }
}

async fn tool_snapshot_legacy(
    browser: &Browser,
    frame: Option<&str>,
    offset: usize,
    snapshot_id: Option<&str>,
) -> Result<Value, ToolErr> {
    let _snap_guard = browser.lock_snapshot().await;
    let start = browser.ref_start();
    let raw_js = r#"(() => {
  const base = __REF_BASE__;
  const SENS_AUTOCOMPLETE = new Set(["current-password", "new-password", "cc-number", "cc-exp", "cc-csc", "one-time-code"]);
  const isSensitive = (el) => {
    if ((el.tagName || "").toUpperCase() !== "INPUT") return false;
    const ty = String((el.getAttribute && el.getAttribute("type")) || el.type || "text").toLowerCase();
    if (ty === "password") return true;
    const ac = String((el.getAttribute && el.getAttribute("autocomplete")) || el.autocomplete || "");
    return ac.toLowerCase().split(/\s+/).filter(Boolean).some((tok) => SENS_AUTOCOMPLETE.has(tok));
  };
  const cssPath = (el) => {
    try {
      if (el.id) {
        const esc = (window.CSS && CSS.escape) ? CSS.escape(el.id) : String(el.id).replace(/[^a-zA-Z0-9_-]/g, "\\$&");
        try { if (document.querySelectorAll('#' + esc).length === 1) return '#' + esc; } catch (e) {}
      }
      const parts = [];
      let cur = el;
      while (cur && cur.nodeType === 1) {
        let seg = (cur.tagName || "").toLowerCase();
        let parent = cur.parentElement || null;
        if (!parent) { try { const rn = cur.getRootNode && cur.getRootNode(); parent = (rn && rn.host) || null; } catch (e) {} }
        try {
          if (parent && parent.children) {
            const sibs = Array.prototype.filter.call(parent.children, (n) => n.tagName === cur.tagName);
            if (sibs.length > 1) seg += ":nth-of-type(" + (Array.prototype.indexOf.call(sibs, cur) + 1) + ")";
          }
        } catch (e) {}
        parts.unshift(seg);
        if (cur.tagName === "HTML") break;
        cur = parent;
      }
      return parts.join(" > ");
    } catch (e) { return ""; }
  };
  const cands = Array.from(document.querySelectorAll("a,button,input,select,textarea,[role],[tabindex],[onclick],[onmouseover]"));
  const seen = new Set(); const items = []; let n = 0;
  for (const el of cands) {
    if (!el || seen.has(el)) continue; seen.add(el);
    if (el.tagName === "OPTION") continue;
    let role = (el.getAttribute && el.getAttribute("role")) || "";
    if (!role) {
      const t = (el.tagName || "").toUpperCase();
      if (t === "BUTTON") role = "button";
      else if (t === "A") role = "link";
      else if (t === "SELECT") role = "combobox";
      else if (t === "TEXTAREA") role = "textbox";
      else if (t === "INPUT") {
        const ty = (el.type || "text").toLowerCase();
        if (ty === "checkbox" || ty === "radio") role = "checkbox";
        else if (ty === "submit" || ty === "button" || ty === "image") role = "button";
        else role = "textbox";
      } else role = t.toLowerCase() || "generic";
    }
    let name = (el.getAttribute && (el.getAttribute("aria-label") || "")) || "";
    if (!name) {
      const t = (el.tagName || "").toUpperCase();
      if (t === "INPUT" || t === "TEXTAREA") { const rawForName = (t === "INPUT" && isSensitive(el)) ? "" : (el.value || ""); name = el.placeholder || rawForName || el.id || el.name || el.type || ""; }
      else if (t === "SELECT") { try { const o = el.options[el.selectedIndex]; name = (o && o.text) || el.id || el.name || ""; } catch (e) { name = el.id || ""; } }
      else name = el.innerText || el.textContent || el.id || "";
    }
    name = (name + "").replace(/\s+/g, " ").trim().slice(0, __NAME_CAP__);
    let value = "";
    try {
      const t = (el.tagName || "").toUpperCase();
      if (t === "INPUT" || t === "TEXTAREA" || t === "SELECT") { if (t === "INPUT" && isSensitive(el)) value = "Ã”Ã‡Ã³Ã”Ã‡Ã³Ã”Ã‡Ã³Ã”Ã‡Ã³"; else value = String(el.value).slice(0, __VALUE_CAP__); }
    } catch (e) {}
    n++;
    const ref = "e" + (base + n);
    try { el.dataset.gladiusRef = ref; } catch (e) {}
    items.push({ref: ref, role: role, name: name, value: value, selector: cssPath(el),
                tag: (el.tagName || "").toLowerCase(), disabled: !!el.disabled});
  }
  return {url: location.href, title: document.title, items: items, text: ((((document.body && document.body.innerText) || (document.documentElement && document.documentElement.innerText) || '')) + '').slice(0, __TEXT_CAP__), vw: window.innerWidth, vh: window.innerHeight};
})()"#;
    let (ax_name_cap, ax_value_cap, _ax_type_cap) = derived_ax_caps();
    let expr = raw_js
        .replace("__REF_BASE__", &start.to_string())
        .replace("__NAME_CAP__", &ax_name_cap.to_string())
        .replace("__VALUE_CAP__", &ax_value_cap.to_string())
        .replace("__TEXT_CAP__", &derived_text_slice().to_string());
    let v = match frame {
        Some(fid) => browser.eval_in_frame(fid, &expr).await?,
        None => browser.eval(&expr).await?,
    };
    let empty = Vec::new();
    let items = v.get("items").and_then(|i| i.as_array()).unwrap_or(&empty);
    let url = v
        .get("url")
        .and_then(|u| u.as_str())
        .unwrap_or("")
        .to_string();
    let title = v
        .get("title")
        .and_then(|t| t.as_str())
        .unwrap_or("")
        .to_string();
    let mut table = std::collections::HashMap::new();
    for it in items.iter() {
        if let (Some(r), role, name) = (
            it.get("ref").and_then(|x| x.as_str()),
            it.get("role").and_then(|x| x.as_str()).unwrap_or(""),
            it.get("name").and_then(|x| x.as_str()).unwrap_or(""),
        ) {
            table.insert(
                r.to_string(),
                crate::browser::RefEntry {
                    label: format!("{role} {name}"),
                    backend: None,
                    frame: None,
                    session: None,
                },
            );
        }
    }
    browser.store_refs(url.clone(), table).await;
    let total = items.len();
    browser.ref_advance(total);
    let raw = v
        .get("text")
        .and_then(|x| x.as_str())
        .unwrap_or("")
        .to_string();
    let viewport = if frame.is_none() {
        match (
            v.get("vw").and_then(|x| x.as_f64()),
            v.get("vh").and_then(|x| x.as_f64()),
        ) {
            (Some(w), Some(h)) => Some(json!({"width": w as i64, "height": h as i64})),
            _ => None,
        }
    } else {
        None
    };
    let mut text = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    if !text.is_empty() {
        text = format!("text: {text}");
    }
    let items_owned: Vec<Value> = items.to_vec();
    emit_paged_snapshot(
        browser,
        "legacy",
        frame,
        offset,
        snapshot_id,
        start,
        url,
        title,
        items_owned,
        text,
        &SnapScope::default(),
        viewport,
    )
    .await
}

const BOX_FN: &str = "function(){const els=[this,...arguments];return els.map(el=>{const r=el.getBoundingClientRect();return [r.x,r.y,r.width,r.height];});}";

const ENRICH_FN: &str = r#"function(...rest) {
  const SENS = new Set(["current-password", "new-password", "cc-number", "cc-exp", "cc-csc", "one-time-code"]);
  const els = [this, ...rest];
  return els.map((el) => {
    if (!el || !el.tagName) return null;
    const tag = ((el.tagName || "").toLowerCase());
    let rawVal = "";
    try { if ("value" in el) rawVal = String(el.value); } catch (e) {}
    const ty = String((el.getAttribute && el.getAttribute("type")) || el.type || "").toLowerCase();
    const ac = String((el.getAttribute && el.getAttribute("autocomplete")) || el.autocomplete || "");
    const sens = (tag === "input") && (ty === "password" || ac.toLowerCase().split(/\s+/).filter(Boolean).some((t) => SENS.has(t)));
    let ph = ""; try { ph = el.placeholder || ""; } catch (e) {}
    let eid = ""; try { eid = el.id || ""; } catch (e) {}
    let enm = ""; try { enm = el.name || ""; } catch (e) {}
    let selText = "";
    try { if (tag === "select" && el.options && el.selectedIndex >= 0) { const o = el.options[el.selectedIndex]; selText = (o && (o.text || o.textContent)) || ""; } } catch (e) {}
    const cssPath = (el) => {
    try {
      if (el.id) {
        const esc = (window.CSS && CSS.escape) ? CSS.escape(el.id) : String(el.id).replace(/[^a-zA-Z0-9_-]/g, "\\$&");
        try { if (document.querySelectorAll('#' + esc).length === 1) return '#' + esc; } catch (e) {}
      }
      const parts = [];
      let cur = el;
      while (cur && cur.nodeType === 1) {
        let seg = (cur.tagName || "").toLowerCase();
        let parent = cur.parentElement || null;
        if (!parent) { try { const rn = cur.getRootNode && cur.getRootNode(); parent = (rn && rn.host) || null; } catch (e) {} }
        try {
          if (parent && parent.children) {
            const sibs = Array.prototype.filter.call(parent.children, (n) => n.tagName === cur.tagName);
            if (sibs.length > 1) seg += ":nth-of-type(" + (Array.prototype.indexOf.call(sibs, cur) + 1) + ")";
          }
        } catch (e) {}
        parts.unshift(seg);
        if (cur.tagName === "HTML") break;
        cur = parent;
      }
      return parts.join(" > ");
    } catch (e) { return ""; }
  };
    return {tag: tag, disabled: !!el.disabled, value: rawVal.slice(0, __VALUE_CAP__), fullVal: rawVal, sens: sens, ph: String(ph || ""), eid: String(eid || ""), enm: String(enm || ""), selText: String(selText || ""), ty: String(ty || "").slice(0, __TYPE_CAP__), selector: cssPath(el)};
  });
}"#;

fn enrich_fn() -> String {
    let (_, value_cap, type_cap) = derived_ax_caps();
    ENRICH_FN
        .replace("__VALUE_CAP__", &value_cap.to_string())
        .replace("__TYPE_CAP__", &type_cap.to_string())
}

async fn enrich_objects(browser: &Browser, ids: &[String]) -> Vec<Value> {
    enrich_objects_in(browser, None, ids).await
}

async fn enrich_objects_in(browser: &Browser, session: Option<&str>, ids: &[String]) -> Vec<Value> {
    let mut vals: Vec<Value> = vec![Value::Null; ids.len()];
    let chunk_cap = derived_eval_chunk();
    let mut pending: Vec<(usize, usize)> = (0..ids.len())
        .step_by(chunk_cap)
        .map(|s| (s, (ids.len() - s).min(chunk_cap)))
        .collect();
    pending.reverse();
    while let Some((start, len)) = pending.pop() {
        let chunk = &ids[start..start + len];
        let Some((receiver, rest)) = chunk.split_first() else {
            continue;
        };
        let args: Vec<Value> = rest.iter().map(|id| json!({"objectId": id})).collect();
        let got = browser
            .call_function_on_in_session(
                session,
                json!({"objectId": receiver, "functionDeclaration": enrich_fn(),
                       "returnByValue": true, "arguments": args}),
            )
            .await
            .ok()
            .and_then(|v| v.get("result").and_then(|x| x.get("value")).cloned());
        match got {
            Some(Value::Array(a)) if a.len() == len => {
                for (i, v) in a.into_iter().enumerate() {
                    vals[start + i] = v;
                }
            }
            _ if len == 1 => {}
            _ => {
                let mid = len / 2;
                pending.push((start + mid, len - mid));
                pending.push((start, mid));
            }
        }
    }
    vals
}

async fn viewport_boxes_in(
    browser: &Browser,
    session: Option<&str>,
    ids: &[String],
    measure_js: &str,
) -> Vec<Option<(f64, f64, f64, f64)>> {
    let mut vals: Vec<Option<(f64, f64, f64, f64)>> = vec![None; ids.len()];
    let chunk_cap = derived_eval_chunk();
    let mut pending: Vec<(usize, usize)> = (0..ids.len())
        .step_by(chunk_cap)
        .map(|s| (s, (ids.len() - s).min(chunk_cap)))
        .collect();
    pending.reverse();
    while let Some((start, len)) = pending.pop() {
        let chunk = &ids[start..start + len];
        let Some((receiver, rest)) = chunk.split_first() else {
            continue;
        };
        let args: Vec<Value> = rest.iter().map(|id| json!({"objectId": id})).collect();
        let got = browser
            .call_function_on_in_session(
                session,
                json!({"objectId": receiver, "functionDeclaration": measure_js,
                       "returnByValue": true, "arguments": args}),
            )
            .await
            .ok()
            .and_then(|v| v.get("result").and_then(|x| x.get("value")).cloned());
        match got {
            Some(Value::Array(a)) if a.len() == len => {
                for (i, v) in a.into_iter().enumerate() {
                    vals[start + i] = box_of(&v);
                }
            }
            _ if len == 1 => {}
            _ => {
                let mid = len / 2;
                pending.push((start + mid, len - mid));
                pending.push((start, mid));
            }
        }
    }
    vals
}

fn box_of(v: &Value) -> Option<(f64, f64, f64, f64)> {
    let a = v.as_array()?;
    let x = a.first()?.as_f64()?;
    let y = a.get(1)?.as_f64()?;
    let w = a.get(2)?.as_f64()?;
    let h = a.get(3)?.as_f64()?;
    if !(x.is_finite() && y.is_finite() && w.is_finite() && h.is_finite()) || w <= 0.0 || h <= 0.0 {
        return None;
    }
    Some((x, y, w, h))
}

fn unreadable_value(role: &str, ax_value: &str) -> String {
    if ax_value.is_empty() {
        return String::new();
    }
    match role {
        "textbox" | "searchbox" => "Ã”Ã‡Ã³Ã”Ã‡Ã³Ã”Ã‡Ã³Ã”Ã‡Ã³".to_string(),
        _ => ax_value.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::{list, unreadable_value};

    fn assert_step(verdict: serde_json::Value) -> super::RunStep {
        let evidence = json!({"kind": "text", "expected": {"contains": "X"},
                              "observed": "actual", "verdict": verdict,
                              "evidence": {}, "elapsedMs": 1});
        super::RunStep {
            tool: "assert".to_string(),
            ms: 0,
            budget_ms: 0,
            reply: super::ok_text(evidence.to_string()),
            timed_out: false,
        }
    }

    #[test]
    fn run_schema_publishes_the_step_budget_maximum() {
        let listed = list();
        let tools = listed["tools"].as_array().expect("tools array");
        let run = tools.iter().find(|t| t["name"] == "run").expect("run tool");
        assert!(
            run["inputSchema"]["properties"]["timeoutMs"]
                .get("maximum")
                .is_none(),
            "K28: run timeoutMs is unclamped; the outer budget bounds it: {run}"
        );
        assert!(
            run["inputSchema"]["properties"]["steps"]
                .get("maxItems")
                .is_none(),
            "K28/C21: admitted steps derive from budget, not a schema literal: {run}"
        );
    }

    #[test]
    fn parity_schemas_publish_the_new_arguments() {
        let listed = list();
        let tools = listed["tools"].as_array().expect("tools array");
        let by_name = |n: &str| {
            tools
                .iter()
                .find(|t| t["name"] == n)
                .unwrap_or_else(|| panic!("{n} tool"))
        };
        let click = by_name("click");
        assert_eq!(
            click["inputSchema"]["properties"]["modifiers"]["items"]["enum"],
            json!(["Alt", "Control", "ControlOrMeta", "Meta", "Shift"]),
            "{click}"
        );
        let ty = by_name("type");
        assert_eq!(
            ty["inputSchema"]["properties"]["slowly"]["type"], "boolean",
            "{ty}"
        );
        let wait = by_name("wait_for");
        assert_eq!(
            wait["inputSchema"]["properties"]["textGone"]["type"], "string",
            "{wait}"
        );
        assert!(
            wait["inputSchema"]["properties"]["ms"]
                .get("maximum")
                .is_none(),
            "K15: wait ms is unclamped; the outer budget bounds it: {wait}"
        );
        assert!(
            wait["inputSchema"]["properties"]["time"]
                .get("maximum")
                .is_none(),
            "K15: wait time is unclamped: {wait}"
        );
        let shot = by_name("screenshot");
        assert_eq!(
            shot["inputSchema"]["properties"]["omitBackground"]["type"], "boolean",
            "{shot}"
        );
        let vp = by_name("viewport");
        for key in [
            "colorScheme",
            "reducedMotion",
            "forcedColors",
            "contrast",
            "media",
        ] {
            assert!(
                vp["inputSchema"]["properties"].get(key).is_some(),
                "viewport must publish {key}: {vp}"
            );
        }
    }

    #[test]
    fn modifier_mask_maps_playwright_names_and_refuses_unknown() {
        assert_eq!(super::modifier_mask("click", None).expect("absent"), 0);
        let mask = super::modifier_mask("click", Some(&json!(["Alt", "Control", "Meta", "Shift"])))
            .expect("known names");
        assert_eq!(mask, 1 | 2 | 4 | 8);
        assert_eq!(
            super::modifier_mask("click", Some(&json!(["ControlOrMeta"]))).expect("or-meta"),
            2
        );
        let err = super::modifier_mask("click", Some(&json!(["Hyper"])))
            .expect_err("unknown modifier refuses");
        assert_eq!(err.sc["code"], "invalid_args", "{err:?}");
        assert_eq!(err.sc["arg"], "modifiers", "{err:?}");
        assert!(
            super::modifier_mask("click", Some(&json!("Control"))).is_err(),
            "a bare string is not a modifiers array"
        );
    }

    #[tokio::test]
    async fn run_budget_boundary_and_no_dispatch_on_rejection() {
        let browser = crate::Browser::new();
        let steps = json!({"steps": [{"tool": "evaluate", "args": {}}]});

        let mut at_bound = steps.clone();
        at_bound["timeoutMs"] = json!(120_000);
        let accepted = super::call("run", &at_bound, &browser).await;
        assert_eq!(
            accepted["structuredContent"]["steps"][0]["error"]["tool"], "evaluate",
            "the step was dispatched: {accepted}"
        );

        let mut over_bound = steps;
        over_bound["timeoutMs"] = json!(120_001);
        let accepted_over = super::call("run", &over_bound, &browser).await;
        let out = &accepted_over["structuredContent"];
        assert_eq!(
            out["steps"][0]["error"]["tool"], "evaluate",
            "over-historical-bound step must dispatch: {accepted_over}"
        );
        assert_eq!(
            out["steps"][0]["budgetMs"], 120_001,
            "effective budget echoed: {accepted_over}"
        );
    }

    #[test]
    fn step_budget_never_clips_a_tools_own_contract() {
        assert_eq!(
            super::effective_step_budget_ms(30_000, "download", &json!({"timeoutMs": 300_000})),
            300_000
        );
        assert_eq!(
            super::effective_step_budget_ms(
                120_000,
                "screenshot",
                &json!({"waitForStable": 9_000})
            ),
            120_000
        );
        assert_eq!(
            super::effective_step_budget_ms(30_000, "navigate", &json!({})),
            30_000
        );
    }

    #[test]
    fn run_timeout_step_has_its_own_reason_without_duplicated_ms() {
        let timed_out = super::RunStep {
            tool: "navigate".to_string(),
            ms: 1234,
            budget_ms: 0,
            reply: serde_json::Value::Null,
            timed_out: true,
        };
        let reply = super::run_account(&[timed_out], 1, 1234);
        assert_eq!(reply["steps"][0]["ms"], 1234, "{reply}");
        assert_eq!(
            reply["steps"][0]["error"]["reason"], "step_budget_exceeded",
            "{reply}"
        );
        assert!(
            reply["steps"][0]["error"].get("waitedMs").is_none(),
            "ms already carries the elapsed time: {reply}"
        );
    }

    #[test]
    fn run_assert_false_verdict_is_a_failed_batch() {
        let ran = super::collect_steps(&[assert_step(json!(false))], false);
        let reply = super::run_account(&ran, 1, 0);
        assert_eq!(reply["ok"], false, "{reply}");
        assert_eq!(reply["failed"], 1, "{reply}");
        assert_eq!(reply["steps"][0]["status"], "assert_failed", "{reply}");
        assert_eq!(
            reply["steps"][0]["result"]["verdict"], false,
            "full result kept: {reply}"
        );
        assert_eq!(
            reply["assertions"],
            json!({"passed": 0, "failed": 1}),
            "{reply}"
        );
    }

    #[test]
    fn run_assert_true_verdict_keeps_ok_true() {
        let ran = super::collect_steps(&[assert_step(json!(true))], false);
        let reply = super::run_account(&ran, 1, 0);
        assert_eq!(reply["ok"], true, "{reply}");
        assert_eq!(reply["failed"], 0, "{reply}");
        assert_eq!(reply["steps"][0]["status"], "ok", "{reply}");
        assert_eq!(
            reply["assertions"],
            json!({"passed": 1, "failed": 0}),
            "{reply}"
        );
    }

    #[test]
    fn run_ax_fail_string_counts_as_failed() {
        let ran = super::collect_steps(&[assert_step(json!("fail"))], false);
        let reply = super::run_account(&ran, 1, 0);
        assert_eq!(reply["ok"], false, "{reply}");
        assert_eq!(reply["failed"], 1, "{reply}");
        assert_eq!(reply["steps"][0]["status"], "assert_failed", "{reply}");
        assert_eq!(
            reply["assertions"],
            json!({"passed": 0, "failed": 1}),
            "{reply}"
        );
        let passed = super::run_account(
            &super::collect_steps(&[assert_step(json!("pass"))], false),
            1,
            0,
        );
        assert_eq!(
            passed["assertions"],
            json!({"passed": 1, "failed": 0}),
            "{passed}"
        );
    }

    #[test]
    fn run_assert_failure_with_continue_on_error_runs_later_steps() {
        let fail = assert_step(json!(false));
        let navigate = super::RunStep {
            tool: "navigate".to_string(),
            ms: 0,
            budget_ms: 0,
            reply: super::ok_text(json!({"url": "http://x/", "title": "X"}).to_string()),
            timed_out: false,
        };
        let pass = assert_step(json!(true));
        let canned = [fail, navigate, pass];

        let ran = super::collect_steps(&canned, true);
        assert_eq!(ran.len(), 3, "continueOnError runs every step");
        let reply = super::run_account(&ran, canned.len(), 0);
        assert_eq!(reply["ok"], false, "{reply}");
        assert_eq!(reply["failed"], 1, "{reply}");
        assert_eq!(
            reply["steps"].as_array().map(|a| a.len()),
            Some(3),
            "{reply}"
        );
        assert_eq!(reply["steps"][0]["status"], "assert_failed", "{reply}");
        assert_eq!(reply["steps"][1]["status"], "ok", "{reply}");
        assert_eq!(reply["steps"][2]["status"], "ok", "{reply}");
        assert_eq!(
            reply["assertions"],
            json!({"passed": 1, "failed": 1}),
            "{reply}"
        );

        let stopped = super::collect_steps(&canned, false);
        assert_eq!(stopped.len(), 1, "default stops at the failed assertion");
        let stopped_reply = super::run_account(&stopped, canned.len(), 0);
        assert_eq!(stopped_reply["ok"], false, "{stopped_reply}");
        assert_eq!(stopped_reply["failed"], 1, "{stopped_reply}");
        assert_eq!(
            stopped_reply["assertions"],
            json!({"passed": 0, "failed": 1}),
            "{stopped_reply}"
        );
    }

    #[test]
    fn selector_alias_tools_do_not_require_element() {
        let tools = list();
        let by_name = |name: &str| {
            tools["tools"]
                .as_array()
                .expect("tools")
                .iter()
                .find(|t| t["name"] == name)
                .unwrap_or_else(|| panic!("missing tool {name}"))["inputSchema"]
                .clone()
        };
        for (name, other_required) in [
            ("click", vec![]),
            ("type", vec!["text"]),
            ("select", vec![]),
            ("hover", vec![]),
            ("upload", vec!["paths"]),
        ] {
            let schema = by_name(name);
            let required: Vec<&str> = schema["required"]
                .as_array()
                .map(|a| a.iter().filter_map(|v| v.as_str()).collect())
                .unwrap_or_default();
            assert!(
                !required.contains(&"element"),
                "{name} must not require element: {schema}"
            );
            for key in other_required {
                assert!(
                    required.contains(&key),
                    "{name} must still require {key}: {schema}"
                );
            }
            assert!(
                schema.get("anyOf").is_none(),
                "{name} must not publish a root combinator: {schema}"
            );
        }
        let shot = by_name("screenshot");
        assert!(
            shot.get("anyOf").is_none(),
            "screenshot must have no anyOf: {shot}"
        );
        assert!(
            shot.get("required").is_none(),
            "screenshot must have no required target: {shot}"
        );
        assert!(
            shot["properties"]["selector"].is_object(),
            "screenshot keeps selector"
        );
    }

    #[test]
    fn visual_schema_publishes_element_and_clip_region_inputs() {
        let tools = list();
        let visual = tools["tools"]
            .as_array()
            .expect("tools")
            .iter()
            .find(|t| t["name"] == "visual")
            .expect("visual tool");
        let props = &visual["inputSchema"]["properties"];
        assert_eq!(props["element"]["type"], "string", "{visual}");
        assert_eq!(props["clip"]["type"], "object", "{visual}");
        assert_eq!(
            props["clip"]["required"],
            json!(["x", "y", "width", "height"]),
            "{visual}"
        );
        assert_eq!(
            props["clip"]["properties"]["width"]["exclusiveMinimum"], 0,
            "{visual}"
        );
        assert_eq!(
            props["clip"]["properties"]["height"]["exclusiveMinimum"], 0,
            "{visual}"
        );
        let out = &visual["outputSchema"]["properties"];
        assert_eq!(out["element"]["type"], "string", "{visual}");
        assert_eq!(out["clip"]["type"], "object", "{visual}");
        let desc = visual["description"].as_str().expect("description");
        assert!(
            desc.contains("element="),
            "description names element=: {desc}"
        );
        assert!(
            desc.contains("clip={x,y,width,height}"),
            "description names clip=: {desc}"
        );
        assert!(
            desc.contains("never silently widened"),
            "description forbids widening: {desc}"
        );
    }

    #[test]
    fn visual_region_combinations_are_refused_not_widened() {
        use super::visual_region_validate as v;
        assert!(v("save", Some("#demo-canvas"), false, false, None).is_ok());
        assert!(v("compare", Some("@e3"), false, false, None).is_ok());
        assert!(v("save", None, true, false, None).is_ok());
        assert!(v("save", None, false, true, None).is_ok());
        assert!(v("save", None, false, false, Some("F1")).is_ok());
        assert!(v("compare", Some("#demo-canvas"), false, false, Some("F1")).is_ok());
        type Case = (
            &'static str,
            Option<&'static str>,
            bool,
            bool,
            Option<&'static str>,
            &'static str,
        );
        let cases: Vec<Case> = vec![
            ("save", Some("#demo-canvas"), true, false, None, "clip"),
            ("save", Some("#demo-canvas"), false, true, None, "fullPage"),
            ("compare", None, true, true, None, "fullPage"),
            ("compare", None, true, false, Some("F1"), "frame"),
            ("save", None, false, true, Some("F1"), "frame"),
            ("compare", Some("@e3"), false, false, Some("F1"), "frame"),
            ("list", Some("#demo-canvas"), false, false, None, "element"),
            ("delete", None, true, false, None, "clip"),
            ("save", Some("  "), false, false, None, "element"),
        ];
        for (action, element, clip, full, fid, arg) in cases {
            let err = v(action, element, clip, full, fid).unwrap_err();
            assert_eq!(
                err.sc["code"], "invalid_args",
                "{action} {element:?} clip={clip} full={full} fid={fid:?}: {}",
                err.sc
            );
            assert_eq!(
                err.sc["arg"], arg,
                "{action} {element:?} clip={clip} full={full} fid={fid:?}: {}",
                err.sc
            );
            assert_eq!(err.sc["tool"], "visual", "{}", err.sc);
        }
    }

    #[test]
    fn visual_clip_arg_parses_page_region_and_refuses_bad_shapes() {
        use super::visual_clip_arg;
        let clip =
            visual_clip_arg(&json!({"clip": {"x": 10, "y": 20.5, "width": 300, "height": 150}}))
                .expect("valid clip")
                .expect("clip present");
        assert_eq!(
            (clip.x, clip.y, clip.width, clip.height),
            (10.0, 20.5, 300.0, 150.0)
        );
        assert!(visual_clip_arg(&json!({})).expect("absent").is_none());
        for bad in [
            json!({"clip": {"x": 10, "y": 20, "width": 300}}),
            json!({"clip": {"x": 10, "y": 20, "width": 0, "height": 150}}),
            json!({"clip": {"x": "10", "y": 20, "width": 300, "height": 150}}),
        ] {
            let err = visual_clip_arg(&bad).unwrap_err();
            assert_eq!(err.sc["code"], "invalid_args", "{bad}: {}", err.sc);
            assert_eq!(err.sc["arg"], "clip", "{bad}: {}", err.sc);
        }
    }

    #[test]
    fn visual_leaf_rect_maps_probe_markers_to_typed_refusals() {
        use super::visual_leaf_rect;
        let (x, y, w, h) = visual_leaf_rect(
            &json!({"x": 1, "y": 2, "w": 300, "h": 150}),
            "#demo-canvas",
            Some("F1"),
        )
        .expect("measurable box");
        assert_eq!((x, y, w, h), (1.0, 2.0, 300.0, 150.0));
        let hidden =
            visual_leaf_rect(&json!("GLADIUS_HIDDEN"), "#demo-canvas", Some("F1")).unwrap_err();
        assert_eq!(hidden.sc["code"], "not_actionable", "{}", hidden.sc);
        assert_eq!(hidden.sc["frame"], "F1", "{}", hidden.sc);
        let gone = visual_leaf_rect(&json!("GLADIUS_NOTFOUND"), "#demo-canvas", None).unwrap_err();
        assert_eq!(gone.sc["code"], "invalid_target", "{}", gone.sc);
        let empty = visual_leaf_rect(
            &json!({"x": 1, "y": 2, "w": 0, "h": 150}),
            "#demo-canvas",
            None,
        )
        .unwrap_err();
        assert_eq!(empty.sc["code"], "not_actionable", "{}", empty.sc);
    }

    #[tokio::test]
    async fn visual_tool_refuses_element_with_full_page_before_capture() {
        let browser = crate::Browser::new();
        let err = super::tool_visual(
            &browser,
            &json!({"action": "save", "name": "demo", "element": "#demo-canvas", "fullPage": true}),
        )
        .await
        .unwrap_err();
        assert_eq!(err.sc["code"], "invalid_args", "{}", err.sc);
        assert_eq!(err.sc["arg"], "fullPage", "{}", err.sc);
    }

    #[test]
    fn unreadable_fallback_never_emits_a_credential() {
        assert_eq!(
            unreadable_value("textbox", "PW_SECRET_123"),
            "Ã”Ã‡Ã³Ã”Ã‡Ã³Ã”Ã‡Ã³Ã”Ã‡Ã³"
        );
        assert_eq!(
            unreadable_value("searchbox", "PW_SECRET_123"),
            "Ã”Ã‡Ã³Ã”Ã‡Ã³Ã”Ã‡Ã³Ã”Ã‡Ã³"
        );
        assert_eq!(unreadable_value("textbox", ""), "", "empty stays empty");
        assert_eq!(unreadable_value("button", "OK"), "OK");
        assert_eq!(
            unreadable_value("combobox", "chosen option"),
            "chosen option"
        );
    }

    #[tokio::test]
    async fn snapshot_boxes_returns_a_viewport_box_for_a_known_element_and_omits_a_detached_node() {
        let _guard = crate::metrics::BROWSER_FIXTURE_LOCK.lock().await;
        let browser = crate::metrics::launch_and_navigate(
            "data:text/html,<!doctype html><body style=\"margin:0\">\
             <div role=img aria-label=boxed style=\"position:absolute;left:40px;top:25px;width:60px;height:30px\"></div>\
             <img role=img aria-label=flat style=\"position:absolute;left:0;top:0;width:0;height:0\">",
        )
        .await;
        let env = super::call("snapshot", &json!({"boxes": true}), &browser).await;
        let _ = browser.close().await;
        let sc = env
            .get("structuredContent")
            .cloned()
            .expect("structuredContent");
        let nodes = sc["nodes"].as_array().expect("nodes array");
        let find = |name: &str| nodes.iter().find(|n| n["name"] == name).cloned();
        let boxed = find("boxed").unwrap_or_else(|| panic!("no boxed node: {sc}"));
        assert_eq!(boxed["box"]["x"], 40.0, "{boxed}");
        assert_eq!(boxed["box"]["y"], 25.0, "{boxed}");
        assert_eq!(boxed["box"]["w"], 60.0, "{boxed}");
        assert_eq!(boxed["box"]["h"], 30.0, "{boxed}");
        let flat = find("flat").unwrap_or_else(|| panic!("no flat node: {sc}"));
        assert!(
            flat.get("box").is_none(),
            "a node with no layout box carries no box: {flat}"
        );
        let no_zero = nodes.iter().all(|n| match n.get("box") {
            None => true,
            Some(b) => b["w"].as_f64().unwrap_or(0.0) > 0.0 && b["h"].as_f64().unwrap_or(0.0) > 0.0,
        });
        assert!(no_zero, "no zero-size box is fabricated: {sc}");
    }

    #[tokio::test]
    async fn snapshot_boxes_track_viewport_scroll_and_page_by_snapshot_id() {
        let _guard = crate::metrics::BROWSER_FIXTURE_LOCK.lock().await;
        let browser = crate::metrics::launch_and_navigate(
            "data:text/html,<!doctype html><body style=\"margin:0\">\
             <div role=img aria-label=boxed style=\"position:absolute;left:10px;top:300px;width:20px;height:20px\"></div>\
             <div style=\"height:3000px\"></div>",
        )
        .await;
        let boxed_y = |env: &serde_json::Value| -> Option<f64> {
            env["structuredContent"]["nodes"]
                .as_array()?
                .iter()
                .find(|n| n["name"] == "boxed")?["box"]["y"]
                .as_f64()
        };
        let before = super::call("snapshot", &json!({"boxes": true}), &browser).await;
        assert!(before.get("isError").is_none(), "{before}");
        let y_before = boxed_y(&before).expect("boxed y before scroll");
        let id = before["structuredContent"]["snapshotId"]
            .as_str()
            .expect("snapshotId")
            .to_string();
        let paged = super::call(
            "snapshot",
            &json!({"snapshotId": id, "offset": 1}),
            &browser,
        )
        .await;
        assert!(paged.get("isError").is_none(), "{paged}");
        let scrolled = browser
            .eval("window.scrollTo(0, 120); window.scrollY")
            .await;
        assert_eq!(scrolled.ok().and_then(|v| v.as_f64()), Some(120.0));
        let after = super::call("snapshot", &json!({"boxes": true}), &browser).await;
        let _ = browser.close().await;
        assert!(after.get("isError").is_none(), "{after}");
        let y_after = boxed_y(&after).expect("boxed y after scroll");
        assert_eq!(
            y_before - y_after,
            120.0,
            "viewport y must move by the scroll delta: {before} -> {after}"
        );
    }

    #[tokio::test]
    async fn snapshot_nodes_carry_selector_paths_with_boxes_parity_and_paging() {
        let _guard = crate::metrics::BROWSER_FIXTURE_LOCK.lock().await;
        let mut buttons = String::new();
        for i in 0..260 {
            buttons.push_str(&format!("<button id=\"btn-{i}\">{i}</button>"));
        }
        let dir = std::env::temp_dir().join(format!("hand-snapshot-sel-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("temp dir");
        let page = dir.join("page.html");
        std::fs::write(
            &page,
            format!(
                "<!doctype html><body style=\"margin:0\"><button id=\"btn-alert\" class=\"stable-btn\">Show alert</button><label>Text <input id=\"text-input\" type=\"text\" value=\"initial\"></label>{buttons}</body>"
            ),
        )
        .expect("write page");
        let url = format!("file:///{}", page.to_string_lossy().replace('\\', "/"));
        let browser = crate::metrics::launch_and_navigate(&url).await;
        let plain = super::call("snapshot", &json!({}), &browser).await;
        assert!(plain.get("isError").is_none(), "{plain}");
        let find_named = |env: &serde_json::Value, name: &str| {
            env["structuredContent"]["nodes"]
                .as_array()
                .expect("nodes")
                .iter()
                .find(|n| n["name"] == name)
                .cloned()
        };
        let alert_plain = find_named(&plain, "Show alert").expect("alert node");
        let sel_plain = alert_plain["selector"].as_str().expect("selector path");
        assert!(
            !sel_plain.is_empty(),
            "selector path present: {alert_plain}"
        );
        assert_eq!(sel_plain, "#btn-alert", "{alert_plain}");
        let boxed = super::call("snapshot", &json!({"boxes": true}), &browser).await;
        assert!(boxed.get("isError").is_none(), "{boxed}");
        let alert_boxed = find_named(&boxed, "Show alert").expect("alert node boxed");
        assert_eq!(
            alert_boxed["selector"], sel_plain,
            "boxes parity: {alert_boxed}"
        );
        assert!(
            alert_boxed.get("box").is_some(),
            "box present: {alert_boxed}"
        );
        let legacy = super::call("snapshot", &json!({"mode": "legacy"}), &browser).await;
        assert!(legacy.get("isError").is_none(), "{legacy}");
        let alert_legacy = find_named(&legacy, "Show alert").expect("alert legacy node");
        assert_eq!(
            alert_legacy["selector"], sel_plain,
            "legacy parity: {alert_legacy}"
        );
        let first = super::call("snapshot", &json!({}), &browser).await;
        let next = first["structuredContent"]["nextOffset"]
            .as_u64()
            .expect("nextOffset paging");
        let sid = first["structuredContent"]["snapshotId"]
            .as_str()
            .expect("snapshotId")
            .to_string();
        let second = super::call(
            "snapshot",
            &json!({"snapshotId": sid, "offset": next}),
            &browser,
        )
        .await;
        assert!(second.get("isError").is_none(), "{second}");
        let second_nodes = second["structuredContent"]["nodes"]
            .as_array()
            .expect("paged nodes");
        assert!(!second_nodes.is_empty(), "second page has nodes");
        assert!(
            second_nodes.iter().all(|n| {
                n["role"].as_str() == Some("generic")
                    || n["selector"].as_str().is_some_and(|s| !s.is_empty())
            }),
            "paged nodes keep selector paths: {second_nodes:?}"
        );
        let typed = super::call(
            "type",
            &json!({"element": "#text-input", "text": "stable-07"}),
            &browser,
        )
        .await;
        let _ = browser.close().await;
        let _ = std::fs::remove_dir_all(&dir);
        assert!(
            typed.get("isError").is_none(),
            "selector type after nav: {typed}"
        );
    }

    #[tokio::test]
    async fn snapshot_selector_path_resolves_after_navigation() {
        let _guard = crate::metrics::BROWSER_FIXTURE_LOCK.lock().await;
        let browser = crate::metrics::launch_and_navigate(
            "data:text/html,<!doctype html><body style=\"margin:0\"><button id=\"btn-alert\">Show alert</button><p id=\"out\"></p><script>document.getElementById('btn-alert').addEventListener('click',()=>{document.getElementById('out').textContent='clicked';});</script></body>",
        )
        .await;
        let snap = super::call("snapshot", &json!({}), &browser).await;
        let node = snap["structuredContent"]["nodes"]
            .as_array()
            .expect("nodes")
            .iter()
            .find(|n| n["name"] == "Show alert")
            .cloned()
            .expect("alert node");
        let sel = node["selector"].as_str().expect("selector").to_string();
        let clicked = super::call("click", &json!({"element": sel}), &browser).await;
        let out = browser
            .eval("document.getElementById('out').textContent")
            .await;
        let _ = browser.close().await;
        assert!(
            clicked.get("isError").is_none(),
            "click by snapshot selector: {clicked}"
        );
        assert_eq!(
            out.ok().and_then(|v| v.as_str().map(str::to_string)),
            Some("clicked".to_string())
        );
    }

    #[test]
    fn view_max_px_derives_from_viewport_long_edge_and_dpr() {
        assert_eq!(super::view_max_px_for(390, 844, 1.0), Some(844));
        assert_eq!(super::view_max_px_for(800, 600, 1.0), Some(800));
        assert_eq!(super::view_max_px_for(2560, 1440, 2.0), Some(5120));
        assert_eq!(super::view_max_px_for(1920, 1080, 1.5), Some(2880));
        assert_eq!(super::view_max_px_for(0, 0, 1.0), None);
        assert_eq!(super::view_max_px_for(1024, 768, 0.0), None);
    }

    #[tokio::test]
    async fn screenshot_out_suppresses_base64_and_view_purpose_clamps_long_edge() {
        let _guard = crate::metrics::BROWSER_FIXTURE_LOCK.lock().await;
        let browser = crate::metrics::launch_and_navigate(
            "data:text/html,<!doctype html><body style=\"margin:0;background:%23369\"><div style=\"width:2000px;height:1200px;background:%23964\"></div></body>",
        )
        .await;
        let dir = std::env::temp_dir().join(format!("hand-shot-e2-{}", std::process::id()));
        let view_path = dir.join("view.png");
        let view = super::call(
            "screenshot",
            &json!({"purpose": "view", "clip": {"x": 0, "y": 0, "width": 2000, "height": 1200}, "path": view_path.to_string_lossy().to_string()}),
            &browser,
        )
        .await;
        assert!(
            view.get("isError").is_none(),
            "view screenshot errored: {view}"
        );
        let content = view["content"].as_array().expect("content");
        assert!(
            content.iter().all(|b| b.get("data").is_none()),
            "path set suppresses base64 image block: {view}"
        );
        let sc = &view["structuredContent"];
        assert_eq!(
            sc["path"],
            view_path.to_string_lossy().to_string(),
            "{view}"
        );
        let on_disk = std::fs::read(&view_path).expect("view file");
        assert_eq!(
            sc["sha256"],
            crate::clipboard::sha256(&on_disk),
            "sha256 of file bytes: {view}"
        );
        let (vw, vh, vdpr) = browser.viewport_readback().await.expect("readback");
        let bound = super::view_max_px_for(vw, vh, vdpr);
        let expected_w = bound.map(|b| b.min(2000)).unwrap_or(2000);
        let expected_h = (1200.0 * expected_w as f64 / 2000.0) as i64;
        assert_eq!(
            sc["size"]["width"], expected_w,
            "view long edge follows derived bound {bound:?} (viewport {vw}x{vh}@{vdpr}): {view}"
        );
        assert_eq!(sc["size"]["height"], expected_h, "{view}");
        if let Some(b) = bound {
            assert_eq!(
                sc["max_px"],
                json!(b),
                "effective derived bound echoed in meta: {view}"
            );
        }
        let proof_path = dir.join("proof.png");
        let proof = super::call(
            "screenshot",
            &json!({"purpose": "proof", "clip": {"x": 0, "y": 0, "width": 2000, "height": 1200}, "out": proof_path.to_string_lossy().to_string()}),
            &browser,
        )
        .await;
        let _ = browser.close().await;
        assert!(
            proof.get("isError").is_none(),
            "proof screenshot errored: {proof}"
        );
        assert_eq!(
            proof["structuredContent"]["size"]["width"], 2000,
            "proof keeps full res: {proof}"
        );
        assert!(
            proof["content"]
                .as_array()
                .expect("content")
                .iter()
                .all(|b| b.get("data").is_none()),
            "out alias also suppresses base64: {proof}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn run_summary_mode_spills_full_results_to_out_with_sha() {
        let browser = crate::browser::Browser::new();
        let dir = std::env::temp_dir().join(format!("hand-run-e2-{}", std::process::id()));
        let out_path = dir.join("steps.json");
        let reply = super::call(
            "run",
            &json!({"steps": [{"tool": "evaluate", "args": {}}], "result_mode": "summary", "out": out_path.to_string_lossy().to_string()}),
            &browser,
        )
        .await;
        assert!(reply.get("isError").is_none(), "run errored: {reply}");
        let sc = &reply["structuredContent"];
        let step = &sc["steps"][0];
        assert_eq!(step["ok"], false, "evaluate on cold engine fails: {reply}");
        assert!(step["ms"].as_i64().is_some(), "{step}");
        assert!(
            step.get("result").is_none() && step.get("error").is_none(),
            "summary drops full result: {step}"
        );
        assert!(
            step["hash"].as_str().is_some_and(|h| h.len() == 64),
            "summary hash: {step}"
        );
        assert_eq!(sc["result_mode"], "summary", "{reply}");
        let on_disk = std::fs::read(&out_path).expect("spill file");
        assert_eq!(
            sc["out"]["sha256"],
            crate::clipboard::sha256(&on_disk),
            "spill sha: {reply}"
        );
        assert_eq!(
            sc["out"]["path"],
            out_path.to_string_lossy().to_string(),
            "{reply}"
        );
        let spilled: serde_json::Value = serde_json::from_slice(&on_disk).expect("spill json");
        assert!(
            spilled["steps"][0].get("error").is_some(),
            "spill keeps full error: {spilled}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn snapshot_boxes_rejects_malformed_and_unsupported_scopes() {
        let browser = crate::browser::Browser::new();
        let cases = [
            (json!({"boxes": "yes"}), "boxes"),
            (json!({"boxes": null}), "boxes"),
            (json!({"boxes": true, "mode": "legacy"}), "mode"),
            (json!({"boxes": true, "mode": "text"}), "mode"),
            (json!({"boxes": true, "frame": "f"}), "frame"),
            (json!({"boxes": true, "context": "c"}), "context"),
            (json!({"boxes": true, "context": "c", "page": "p"}), "page"),
            (
                json!({"boxes": true, "offset": 1, "snapshotId": "s"}),
                "offset",
            ),
        ];
        for (args, want) in cases {
            let env = super::call("snapshot", &args, &browser).await;
            assert_eq!(
                env["structuredContent"]["code"], "invalid_args",
                "{args}: {env}"
            );
            assert_eq!(
                env["structuredContent"]["reason"], "bad_value",
                "{args}: {env}"
            );
            assert_eq!(env["structuredContent"]["arg"], want, "{args}: {env}");
        }
    }

    #[tokio::test]
    async fn network_interception_actions_reach_the_net_module() {
        use serde_json::json;

        use crate::browser::Browser;

        let browser = Browser::new();
        let restored = super::call("network", &json!({"action": "restore"}), &browser).await;
        assert_eq!(
            restored["structuredContent"]["ok"].as_bool(),
            Some(true),
            "{restored}"
        );
        assert_eq!(
            restored["structuredContent"]["action"], "restore",
            "{restored}"
        );
        assert_eq!(restored["structuredContent"]["removed"], 0, "{restored}");
        assert!(restored.get("isError").is_none(), "{restored}");

        for (action, args) in [
            ("route", json!({"action": "route", "pattern": "*/x.json"})),
            (
                "mock",
                json!({"action": "mock", "url": "*/x.json", "body": {"value": "mocked"}}),
            ),
            ("abort", json!({"action": "abort", "url": "*/x.json"})),
            ("offline", json!({"action": "offline"})),
        ] {
            let env = super::call("network", &args, &browser).await;
            assert_eq!(
                env["structuredContent"]["tool"], "network",
                "{action}: {env}"
            );
            assert_eq!(env["isError"], true, "{action}: {env}");
            let text = env["content"][0]["text"].as_str().unwrap_or("");
            assert!(text.contains("no live engine"), "{action}: {text}");
            assert!(!text.contains("not implemented"), "{action}: {text}");
        }

        let unknown = super::call("network", &json!({"action": "bogus"}), &browser).await;
        assert_eq!(unknown["structuredContent"]["reason"], "unknown_action");
    }

    #[test]
    fn form_submit_click_survives_debug_stack() {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .thread_stack_size(4 * 1024 * 1024)
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async {
            let browser = crate::metrics::launch_and_navigate(
                "data:text/html,<input id=name><button id=form-submit type=submit>Send</button>",
            )
            .await;
            let worker = tokio::spawn(async move {
                let args = json!({
                    "fields": [{"field": "#name", "action": "type", "value": "Ada"}],
                    "submit": "#name"
                });
                let env = super::call("form", &args, &browser).await;
                let _ = browser.close().await;
                env
            });
            let env = worker.await.expect("form worker must not die");
            assert!(env.get("isError").is_none(), "form errored: {env}");
            assert_eq!(env["structuredContent"]["submitted"], true, "{env}");
            assert_eq!(env["structuredContent"]["verdict"], "pass", "{env}");
        });
    }

    #[test]
    fn ax_tree_hash_tracks_backend_role_name_value_disabled_in_order() {
        let rows: Vec<(i64, &str, &str, &str, bool)> = vec![
            (11, "button", "Save", "", false),
            (12, "textbox", "Name", "Ada", false),
        ];
        let base = super::ax_tree_hash(rows.iter().copied());
        assert_eq!(base, super::ax_tree_hash(rows.iter().copied()));
        let mut changed_value = rows.clone();
        changed_value[1].3 = "Grace";
        assert_ne!(base, super::ax_tree_hash(changed_value.iter().copied()));
        let mut changed_disabled = rows.clone();
        changed_disabled[0].4 = true;
        assert_ne!(base, super::ax_tree_hash(changed_disabled.iter().copied()));
        let mut reordered = rows.clone();
        reordered.reverse();
        assert_ne!(base, super::ax_tree_hash(reordered.iter().copied()));
        let mut changed_backend = rows.clone();
        changed_backend[0].0 = 99;
        assert_ne!(base, super::ax_tree_hash(changed_backend.iter().copied()));
        assert_ne!(
            super::ax_tree_hash([].iter().copied()),
            super::ax_tree_hash(rows.iter().copied())
        );
    }

    #[tokio::test]
    async fn backend_refs_for_keeps_stable_refs_scoped_by_frame_and_session() {
        let browser = crate::browser::Browser::new();
        let mut table: std::collections::HashMap<String, crate::browser::RefEntry> =
            std::collections::HashMap::new();
        let mut put = |id: &str, backend: i64, frame: Option<&str>, session: Option<&str>| {
            table.insert(
                id.to_string(),
                crate::browser::RefEntry {
                    label: format!("button {backend}"),
                    backend: Some(backend),
                    frame: frame.map(str::to_string),
                    session: session.map(str::to_string),
                },
            );
        };
        put("e9", 42, None, None);
        put("e3", 42, None, None);
        put("e5", 42, Some("f1"), None);
        put("e7", 43, None, Some("s1"));
        browser.store_refs("about:blank".to_string(), table).await;
        let main = browser.backend_refs_for(None, None).await;
        assert_eq!(main.get(&42).map(String::as_str), Some("e3"));
        assert!(!main.contains_key(&43));
        let framed = browser.backend_refs_for(Some("f1"), None).await;
        assert_eq!(framed.get(&42).map(String::as_str), Some("e5"));
        let sessioned = browser.backend_refs_for(None, Some("s1")).await;
        assert_eq!(sessioned.get(&43).map(String::as_str), Some("e7"));
    }

    #[tokio::test]
    async fn snapshot_second_identical_plain_snapshot_is_unchanged_and_refs_still_resolve() {
        let _guard = crate::metrics::BROWSER_FIXTURE_LOCK.lock().await;
        let browser = crate::metrics::launch_and_navigate(
            "data:text/html,<!doctype html><body style=\"margin:0\">\
             <button id=\"btn\" onclick=\"document.body.dataset.clicked='yes'\">Push</button></body>",
        )
        .await;
        let first = super::call("snapshot", &json!({}), &browser).await;
        assert!(first.get("isError").is_none(), "{first}");
        assert_eq!(
            first["structuredContent"]["content_trust"],
            json!("untrusted_page_content"),
            "{first}"
        );
        let nodes = first["structuredContent"]["nodes"]
            .as_array()
            .expect("nodes")
            .clone();
        let push = nodes
            .iter()
            .find(|n| n["name"] == "Push")
            .expect("push node")
            .clone();
        let at_ref = push["ref"].as_str().expect("push ref").to_string();
        let sid = first["structuredContent"]["snapshotId"]
            .as_str()
            .expect("snapshotId")
            .to_string();
        let second = super::call("snapshot", &json!({}), &browser).await;
        assert!(second.get("isError").is_none(), "{second}");
        let sc2 = &second["structuredContent"];
        assert_eq!(sc2["unchanged"], true, "{second}");
        assert_eq!(sc2["snapshotId"], sid, "{second}");
        assert_eq!(sc2["nodes"].as_array().expect("nodes").len(), 0, "{second}");
        let text_line = second["content"][0]["text"].as_str().expect("text");
        assert!(text_line.starts_with("unchanged gen="), "{second}");
        let paged = super::call(
            "snapshot",
            &json!({"snapshotId": sid, "offset": 1}),
            &browser,
        )
        .await;
        assert!(paged.get("isError").is_none(), "{paged}");
        assert!(
            !paged["structuredContent"]["nodes"]
                .as_array()
                .expect("nodes")
                .is_empty(),
            "{paged}"
        );
        let click = super::call("click", &json!({"element": format!("@{at_ref}")}), &browser).await;
        assert!(
            click.get("isError").is_none(),
            "retained ref resolves: {click}"
        );
        let boxed = super::call("snapshot", &json!({"boxes": true}), &browser).await;
        assert!(boxed.get("isError").is_none(), "{boxed}");
        assert_eq!(
            boxed["structuredContent"]["unchanged"],
            serde_json::Value::Null,
            "{boxed}"
        );
        let boxed_nodes = boxed["structuredContent"]["nodes"]
            .as_array()
            .expect("nodes")
            .clone();
        assert!(!boxed_nodes.is_empty(), "{boxed}");
        let boxed_push = boxed_nodes
            .iter()
            .find(|n| n["name"] == "Push")
            .expect("push node boxed");
        assert_eq!(
            boxed_push["ref"].as_str().expect("push ref boxed"),
            at_ref,
            "stable ref across snapshots: {boxed_push}"
        );
        let _ = browser.close().await;
    }
}

fn ax_tree_hash<'a>(rows: impl Iterator<Item = (i64, &'a str, &'a str, &'a str, bool)>) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    let mut mix = |bytes: &[u8]| {
        for &b in bytes {
            h ^= u64::from(b);
            h = h.wrapping_mul(0x100_0000_01b3);
        }
    };
    for (backend, role, name, value, disabled) in rows {
        mix(&backend.to_le_bytes());
        mix(&[0xff]);
        mix(role.as_bytes());
        mix(&[0xfe]);
        mix(name.as_bytes());
        mix(&[0xfe]);
        mix(value.as_bytes());
        mix(&[u8::from(disabled), 0xff]);
    }
    h
}

async fn tool_snapshot_ax(
    browser: &Browser,
    boxes: bool,
    force: bool,
    frame: Option<&str>,
    offset: usize,
    snapshot_id: Option<&str>,
    page: Option<&crate::browser::ContextPage>,
) -> Result<Value, ToolErr> {
    let _snap_guard = browser.lock_snapshot().await;
    let start = browser.ref_start();
    let (tree, frame_session) = match page {
        Some(cp) => (
            browser
                .ax_tree_in_session(&cp.session, None)
                .await
                .map_err(ToolErr::from)?,
            Some(cp.session.clone()),
        ),
        None => frame_ax_tree(browser, "snapshot", frame).await?,
    };
    let empty_nodes = Vec::new();
    let ax_nodes = tree
        .get("nodes")
        .and_then(|n| n.as_array())
        .unwrap_or(&empty_nodes);
    struct Cand {
        backend: i64,
        role: String,
        name: String,
        ax_value: String,
        ax_disabled: bool,
    }
    let mut cands: Vec<Cand> = Vec::new();
    for n in ax_nodes.iter() {
        if n.get("ignored").and_then(|v| v.as_bool()) == Some(true) {
            continue;
        }
        let backend = match n.get("backendDOMNodeId").and_then(|v| v.as_i64()) {
            Some(b) => b,
            None => continue,
        };
        let role_raw = n
            .get("role")
            .and_then(|r| r.get("value"))
            .and_then(|v| v.as_str())
            .unwrap_or("");
        if role_raw.is_empty() {
            continue;
        }
        let role = role_raw.to_lowercase();
        if role == "statictext" || role == "inlinetextbox" {
            continue;
        }
        let raw_name = n
            .get("name")
            .and_then(|x| x.get("value"))
            .and_then(|v| v.as_str())
            .unwrap_or("");
        let name: String = raw_name
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .chars()
            .take(derived_ax_caps().0)
            .collect();
        let ax_value_raw = match n.get("value").and_then(|x| x.get("value")) {
            Some(Value::String(s)) => s.clone(),
            Some(other) if !other.is_null() => {
                let s = other.to_string();
                s.trim_matches('"').to_string()
            }
            _ => String::new(),
        };
        let ax_value: String = ax_value_raw.chars().take(derived_ax_caps().1).collect();
        let mut disabled = n.get("disabled").and_then(|v| v.as_bool()).unwrap_or(false);
        if let Some(props) = n.get("properties").and_then(|v| v.as_array()) {
            for p in props {
                if p.get("name").and_then(|v| v.as_str()) != Some("disabled") {
                    continue;
                }
                if let Some(v) = p.get("value").and_then(|v| v.get("value")) {
                    if v.as_bool() == Some(true) || v.as_i64().is_some_and(|i| i != 0) {
                        disabled = true;
                    }
                }
            }
        }
        cands.push(Cand {
            backend,
            role,
            name,
            ax_value,
            ax_disabled: disabled,
        });
    }
    let scope_label = match page {
        Some(cp) => format!("context:{}#{}", cp.context, cp.target),
        None => String::new(),
    };
    let hash_key = format!(
        "{}|{}|{}",
        frame.unwrap_or(""),
        frame_session.as_deref().unwrap_or(""),
        scope_label
    );
    let tree_hash = ax_tree_hash(cands.iter().map(|c| {
        (
            c.backend,
            c.role.as_str(),
            c.name.as_str(),
            c.ax_value.as_str(),
            c.ax_disabled,
        )
    }));
    let generation = browser.generation();
    let prev_hit = match browser.ax_hash_state().await {
        Some(p) => p.key == hash_key && p.hash == tree_hash && p.generation == generation,
        None => false,
    };
    let reuse_cache =
        if page.is_none() && !boxes && offset == 0 && snapshot_id.is_none() && prev_hit {
            match browser.cached_snapshot().await {
                Some(cache)
                    if cache.mode == "ax"
                        && cache.frame == frame.unwrap_or("")
                        && cache.scope == scope_label =>
                {
                    let known = browser
                        .backend_refs_for(frame, frame_session.as_deref())
                        .await;
                    if cands.iter().all(|c| known.contains_key(&c.backend)) {
                        Some(cache)
                    } else {
                        None
                    }
                }
                _ => None,
            }
        } else {
            None
        };
    if let Some(cache) = reuse_cache {
        if force {
            // force=true is used by browser_observe mode=find to avoid the
            // empty-nodes unchanged shortcut. The AX tree hash and generation
            // match the render that produced this cache, so its full nodes and
            // lines are still exact; reuse them instead of repeating the
            // DOM.resolveNode and enrichment fan-out on every find call.
            return reply_from_cache(&cache, "ax", frame, 0, None, &SnapScope::default());
        }
        let mut structured = json!({
            "unchanged": true,
            "generation": generation,
            "url": cache.url.clone(),
            "title": cache.title.clone(),
            "truncated": false,
            "nodes": [],
            "snapshotId": cache.id.clone(),
            "offset": 0,
            "totalLines": cache.lines.len(),
            "nextOffset": Value::Null,
            "nodeCount": cache.nodes.len(),
            "hash": format!("{tree_hash:016x}"),
        });
        if let (Some(vp), Some(obj)) = (&cache.viewport, structured.as_object_mut()) {
            obj.insert("viewport".to_string(), vp.clone());
        }
        return Ok(ok_snapshot(
            format!("unchanged gen={generation}"),
            structured,
        ));
    }
    let needs_enrich = |role: &str| {
        matches!(
            role,
            "textbox"
                | "searchbox"
                | "combobox"
                | "listbox"
                | "checkbox"
                | "radio"
                | "spinbutton"
                | "slider"
                | "button"
                | "link"
                | "switch"
                | "tab"
                | "menuitem"
                | "menuitemcheckbox"
                | "menuitemradio"
                | "option"
                | "treeitem"
        )
    };
    let mut reuse = browser
        .backend_refs_for(frame, frame_session.as_deref())
        .await;
    let mut minted_new: usize = 0;
    let mut items: Vec<Value> = Vec::new();
    let mut enriched_flags: Vec<bool> = Vec::new();
    let mut resolve_idx: Vec<usize> = Vec::new();
    for cand in cands.iter() {
        let ref_id = match reuse.get(&cand.backend) {
            Some(r) => r.clone(),
            None => {
                minted_new += 1;
                let r = format!("e{}", start + minted_new);
                reuse.insert(cand.backend, r.clone());
                r
            }
        };
        let idx = items.len();
        let enrich = needs_enrich(&cand.role);
        items.push(json!({
            "ref": ref_id, "role": cand.role,
            "name": cand.name, "value": cand.ax_value, "tag": "", "selector": "",
            "disabled": cand.ax_disabled, "backend": cand.backend,
        }));
        enriched_flags.push(enrich);
        if enrich || boxes {
            resolve_idx.push(idx);
        }
    }
    // Reuse DOM.resolveNode objectIds within one generation/navigation epoch:
    // backendNodeIds are unique per document, so a cached objectId is the same
    // live node until navigation or engine reinstall. Failed resolves are never
    // cached and drop the node exactly as before.
    let cache_key = format!(
        "{}|{}|{}|{}",
        generation,
        browser.nav_epoch().await,
        hash_key,
        browser.snap_url().await
    );
    let cached_oids = if page.is_none() {
        browser.resolve_objects_for(&cache_key).await
    } else {
        std::collections::HashMap::new()
    };
    let mut oid_by_idx: std::collections::HashMap<usize, String> = std::collections::HashMap::new();
    let mut miss_idx: Vec<usize> = Vec::new();
    for &idx in &resolve_idx {
        let backend = items[idx]
            .get("backend")
            .and_then(|v| v.as_i64())
            .unwrap_or_default();
        if let Some(oid) = cached_oids.get(&backend) {
            oid_by_idx.insert(idx, oid.clone());
        } else {
            miss_idx.push(idx);
        }
    }
    if page.is_none() && !miss_idx.is_empty() {
        browser.command("DOM.enable", json!({}), true).await?;
    }
    if !miss_idx.is_empty() {
        let resolves: Vec<_> = miss_idx
            .iter()
            .map(|&idx| {
                let backend = items[idx]
                    .get("backend")
                    .and_then(|v| v.as_i64())
                    .unwrap_or_default();
                let sid = frame_session.clone();
                async move {
                    match sid.as_deref() {
                        Some(s) => browser.resolve_node_in_session(s, backend).await,
                        None => {
                            browser
                                .command("DOM.resolveNode", json!({"backendNodeId": backend}), true)
                                .await
                        }
                    }
                }
            })
            .collect();
        let resolved = futures_util::future::join_all(resolves).await;
        let mut fresh: Vec<(i64, String)> = Vec::new();
        for (&idx, got) in miss_idx.iter().zip(resolved) {
            if let Some(oid) = got.ok().and_then(|v| {
                v.get("object")
                    .and_then(|o| o.get("objectId"))
                    .and_then(|x| x.as_str())
                    .map(|s| s.to_string())
            }) {
                let backend = items[idx]
                    .get("backend")
                    .and_then(|v| v.as_i64())
                    .unwrap_or_default();
                fresh.push((backend, oid.clone()));
                oid_by_idx.insert(idx, oid);
            }
        }
        if page.is_none() && !fresh.is_empty() {
            browser.resolve_objects_merge(&cache_key, fresh).await;
        }
    }
    let mut remap: std::collections::HashMap<usize, usize> = std::collections::HashMap::new();
    let mut kept_items: Vec<Value> = Vec::new();
    let mut kept_flags: Vec<bool> = Vec::new();
    for (idx, it) in items.into_iter().enumerate() {
        if !enriched_flags[idx] || oid_by_idx.contains_key(&idx) {
            remap.insert(idx, kept_items.len());
            kept_items.push(it);
            kept_flags.push(enriched_flags[idx]);
        }
    }
    items = kept_items;
    enriched_flags = kept_flags;
    let oid_by_idx: std::collections::HashMap<usize, String> = oid_by_idx
        .into_iter()
        .filter_map(|(old, oid)| remap.get(&old).map(|&n| (n, oid)))
        .collect();
    let mut enrich_idx: Vec<usize> = Vec::new();
    let mut enrich_ids: Vec<String> = Vec::new();
    for (idx, &enrich) in enriched_flags.iter().enumerate() {
        if enrich {
            if let Some(oid) = oid_by_idx.get(&idx) {
                enrich_idx.push(idx);
                enrich_ids.push(oid.clone());
            }
        }
    }
    let enrich_vals: Vec<Value> =
        enrich_objects_in(browser, frame_session.as_deref(), &enrich_ids).await;
    let mut enrich_by_idx: std::collections::HashMap<usize, Value> =
        std::collections::HashMap::new();
    for (idx, v) in enrich_idx.into_iter().zip(enrich_vals) {
        enrich_by_idx.insert(idx, v);
    }
    for (idx, it) in items.iter_mut().enumerate() {
        let ax_value = it
            .get("value")
            .and_then(|x| x.as_str())
            .unwrap_or("")
            .to_string();
        let ax_disabled = it
            .get("disabled")
            .and_then(|x| x.as_bool())
            .unwrap_or(false);
        match enrich_by_idx.get(&idx) {
            Some(Value::Null) | None => {
                it["tag"] = json!("");
                let role = it.get("role").and_then(|x| x.as_str()).unwrap_or("");
                it["value"] = json!(unreadable_value(role, &ax_value));
                it["disabled"] = json!(ax_disabled);
            }
            Some(info) => {
                let tag = info
                    .get("tag")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                let live_dis = info
                    .get("disabled")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
                let live_val = info
                    .get("value")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                let sens = info.get("sens").and_then(|v| v.as_bool()).unwrap_or(false);
                let value = if sens {
                    "Ã”Ã‡Ã³Ã”Ã‡Ã³Ã”Ã‡Ã³Ã”Ã‡Ã³".to_string()
                } else if tag == "input" || tag == "textarea" || tag == "select" {
                    live_val.clone()
                } else {
                    ax_value
                };
                let ax_name = it
                    .get("name")
                    .and_then(|x| x.as_str())
                    .unwrap_or("")
                    .to_string();
                let printed = snapshot_name(&ax_name, &tag, sens, Some(info));
                if printed != ax_name {
                    it["name"] = json!(printed);
                }
                it["tag"] = json!(tag);
                it["value"] = json!(value);
                it["disabled"] = json!(ax_disabled || live_dis);
                let sel = info.get("selector").and_then(|v| v.as_str()).unwrap_or("");
                if !sel.is_empty() {
                    it["selector"] = json!(sel);
                }
            }
        }
    }
    if boxes {
        let mut box_idx: Vec<usize> = Vec::new();
        let mut box_ids: Vec<String> = Vec::new();
        for (idx, _) in items.iter().enumerate() {
            if let Some(oid) = oid_by_idx.get(&idx) {
                box_idx.push(idx);
                box_ids.push(oid.clone());
            }
        }
        let measured = viewport_boxes_in(browser, frame_session.as_deref(), &box_ids, BOX_FN).await;
        for (idx, got) in box_idx.into_iter().zip(measured) {
            if let Some((x, y, w, h)) = got {
                items[idx]["box"] = json!({"x": x, "y": y, "w": w, "h": h});
            }
        }
    }
    let (url, title, text, mut viewport): (String, String, String, Option<Value>) = match (
        page, frame,
    ) {
        (Some(cp), _) => {
            let folded = browser
                    .eval_in_session(
                        &cp.session,
                        &format!("[window.location.href, document.title, ((((document.body && document.body.innerText) || (document.documentElement && document.documentElement.innerText) || '')) + '').slice(0, {})]", derived_text_slice()),
                    )
                    .await
                    .ok();
            let u = folded
                .as_ref()
                .and_then(|v| v.get(0))
                .and_then(|v| v.as_str())
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .unwrap_or_else(|| cp.url.clone());
            let t = folded
                .as_ref()
                .and_then(|v| v.get(1))
                .and_then(|v| v.as_str())
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .unwrap_or_else(|| cp.title.clone());
            let tx = folded
                .as_ref()
                .and_then(|v| v.get(2))
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ");
            (u, t, tx, None)
        }
        (None, Some(fid)) => {
            let folded = frame_realm_eval(
                    browser,
                    "snapshot",
                    fid,
                    &format!("[window.location.href, document.title, ((((document.body && document.body.innerText) || (document.documentElement && document.documentElement.innerText) || '')) + '').slice(0, {})]", derived_text_slice()),
                )
                .await
                .ok();
            let u = folded
                .as_ref()
                .and_then(|v| v.get(0))
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let t = folded
                .as_ref()
                .and_then(|v| v.get(1))
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let tx = folded
                .as_ref()
                .and_then(|v| v.get(2))
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ");
            (u, t, tx, None)
        }
        (None, None) => {
            let folded = browser
                    .eval(&format!("[window.location.href, document.title, ((((document.body && document.body.innerText) || (document.documentElement && document.documentElement.innerText) || '')) + '').slice(0, {}), window.innerWidth, window.innerHeight]", derived_text_slice()))
                    .await
                    .ok();
            let u = folded
                .as_ref()
                .and_then(|v| v.get(0))
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let t = folded
                .as_ref()
                .and_then(|v| v.get(1))
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let tx = folded
                .as_ref()
                .and_then(|v| v.get(2))
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ");
            let vp = match (
                folded
                    .as_ref()
                    .and_then(|v| v.get(3))
                    .and_then(|x| x.as_f64()),
                folded
                    .as_ref()
                    .and_then(|v| v.get(4))
                    .and_then(|x| x.as_f64()),
            ) {
                (Some(w), Some(h)) => Some(json!({"width": w as i64, "height": h as i64})),
                _ => None,
            };
            (u, t, tx, vp)
        }
    };
    let mut table = std::collections::HashMap::new();
    for it in items.iter() {
        if let (Some(r), role, name) = (
            it.get("ref").and_then(|x| x.as_str()),
            it.get("role").and_then(|x| x.as_str()).unwrap_or(""),
            it.get("name").and_then(|x| x.as_str()).unwrap_or(""),
        ) {
            table.insert(
                r.to_string(),
                crate::browser::RefEntry {
                    label: format!("{role} {name}"),
                    backend: it.get("backend").and_then(|b| b.as_i64()),
                    frame: frame.map(str::to_string),
                    session: frame_session.clone(),
                },
            );
        }
    }
    let scope = match page {
        Some(cp) => SnapScope {
            label: scope_label.clone(),
            context: Some(cp.context.clone()),
            target: Some(cp.target.clone()),
        },
        None => SnapScope::default(),
    };
    if page.is_none() {
        let snap_url = match frame {
            Some(_) => {
                let folded = browser
                    .eval("[window.location.href, window.innerWidth, window.innerHeight]")
                    .await
                    .ok();
                if viewport.is_none() {
                    viewport = match (
                        folded
                            .as_ref()
                            .and_then(|v| v.get(1))
                            .and_then(|x| x.as_f64()),
                        folded
                            .as_ref()
                            .and_then(|v| v.get(2))
                            .and_then(|x| x.as_f64()),
                    ) {
                        (Some(w), Some(h)) => Some(json!({"width": w as i64, "height": h as i64})),
                        _ => None,
                    };
                }
                folded
                    .and_then(|v| v.get(0).cloned())
                    .and_then(|v| v.as_str().map(str::to_string))
                    .unwrap_or_default()
            }
            None => url.clone(),
        };
        browser.store_refs(snap_url, table).await;
    }
    browser.ref_advance(minted_new);
    browser
        .store_ax_hash_state(crate::browser::AxHashState {
            key: hash_key,
            hash: tree_hash,
            generation,
        })
        .await;
    let mut text = text;
    if !text.is_empty() {
        text = format!("text: {text}");
    }
    emit_paged_snapshot(
        browser,
        "ax",
        frame,
        offset,
        snapshot_id,
        start,
        url,
        title,
        items,
        text,
        &scope,
        viewport,
    )
    .await
}

async fn tool_snapshot_text_frame(
    browser: &Browser,
    frame: Option<&str>,
    page: Option<&crate::browser::ContextPage>,
) -> Result<Value, ToolErr> {
    let text_js = format!("[((((document.body && document.body.innerText) || (document.documentElement && document.documentElement.innerText) || '')) + '').slice(0, {}), window.innerWidth, window.innerHeight]", derived_text_slice());
    let v = match (page, frame) {
        (Some(cp), _) => browser.eval_in_session(&cp.session, &text_js).await?,
        (None, Some(fid)) => browser.eval_in_frame(fid, &text_js).await?,
        (None, None) => browser.eval(&text_js).await?,
    };
    let raw = v.get(0).and_then(|x| x.as_str()).unwrap_or("").to_string();
    let viewport = if page.is_none() && frame.is_none() {
        match (
            v.get(1).and_then(|x| x.as_f64()),
            v.get(2).and_then(|x| x.as_f64()),
        ) {
            (Some(w), Some(h)) => Some(json!({"width": w as i64, "height": h as i64})),
            _ => None,
        }
    } else {
        None
    };
    let collapsed = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    let lines = raw.lines().count().max(1);
    let suffix = format!("\n[text-only snapshot: {lines} lines, no element refs]");
    let budget = 8000usize.saturating_sub(suffix.len());
    let capped: String = if collapsed.chars().count() > budget {
        collapsed.chars().take(budget).collect()
    } else {
        collapsed
    };
    let prose = format!("{capped}{suffix}");
    let mut structured =
        json!({"mode": "text", "text": prose, "content_trust": "untrusted_page_content"});
    if let (Some(cp), Some(obj)) = (page, structured.as_object_mut()) {
        obj.insert("context".to_string(), json!(cp.context));
        obj.insert("target".to_string(), json!(cp.target));
    }
    if let (Some(vp), Some(obj)) = (&viewport, structured.as_object_mut()) {
        obj.insert("viewport".to_string(), vp.clone());
    }
    Ok(json!({"content": [{"type": "text", "text": prose.clone()}],
              "structuredContent": structured}))
}

fn write_screenshot_file(path: &str, png: &[u8]) -> Result<(), ToolErr> {
    let dest = std::path::Path::new(path);
    if !dest.is_absolute() {
        return Err(ToolErr::typed(
            format!("screenshot: refusing relative path (pass an absolute path): {path}"),
            json!({"code": ToolCode::InvalidArgs.as_str(), "reason": ToolReason::BadValue.as_str(), "tool": "screenshot", "arg": "path"}),
        ));
    }
    if let Some(parent) = dest.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent).map_err(|e| {
                ToolErr::fallback(format!("screenshot: cannot create parent directory: {e}"))
            })?;
        }
    }
    std::fs::write(dest, png)
        .map_err(|e| ToolErr::fallback(format!("screenshot: save failed: {e}")))?;
    Ok(())
}

async fn page_scroll(browser: &Browser, tool: &str) -> Result<(f64, f64), ToolErr> {
    let v = browser
        .eval("[window.scrollX, window.scrollY]")
        .await
        .map_err(ToolErr::from)?;
    let coord = |i: usize, axis: &str| -> Result<f64, ToolErr> {
        v.get(i).and_then(|x| x.as_f64()).ok_or_else(|| {
            ToolErr::typed(
                format!("{tool}: scroll offset read returned no numeric {axis} offset: {v}"),
                json!({"code": ToolCode::NotActionable.as_str(),
                       "reason": ToolReason::UndefinedResult.as_str(), "tool": tool}),
            )
        })
    };
    Ok((coord(0, "x")?, coord(1, "y")?))
}

async fn screenshot_element_box(
    browser: &Browser,
    tool: &str,
    element: &str,
) -> Result<crate::capture::Clip, ToolErr> {
    let node_id: i64 = if let Some(id) = parse_ref(element) {
        let _at = guard_ref(browser, tool, element, &id).await?;
        let backend = browser.ref_backend(&id).await.ok_or_else(|| {
            ToolErr::typed(
                format!("{tool}: ref @{id} has no backend node id (take a fresh snapshot)"),
                json!({"code": ToolCode::StaleRef.as_str(), "reason": ToolReason::Unknown.as_str(), "tool": tool, "ref": format!("@{id}")}),
            )
        })?;
        push_backend_node(browser, tool, element, backend).await?
    } else if let Some(sel) = ax_sel_parse(tool, element)? {
        let hit = ax_resolve(browser, tool, &sel, element, None).await?;
        push_backend_node(browser, tool, element, hit.backend).await?
    } else {
        browser.command("DOM.enable", json!({}), true).await?;
        let doc = browser
            .command("DOM.getDocument", json!({"depth": 0, "pierce": true}), true)
            .await?;
        let root = doc
            .get("root")
            .and_then(|r| r.get("nodeId"))
            .and_then(|n| n.as_i64())
            .unwrap_or(0);
        let found = browser
            .command(
                "DOM.querySelector",
                json!({"nodeId": root, "selector": element}),
                true,
            )
            .await?;
        let nid = found.get("nodeId").and_then(|n| n.as_i64()).unwrap_or(0);
        if nid == 0 {
            return Err(ToolErr::typed(
                format!("{tool}: element not found: {element}"),
                json!({"code": ToolCode::InvalidTarget.as_str(), "reason": ToolReason::NotFound.as_str(), "tool": tool, "element": element}),
            ));
        }
        nid
    };
    let bm = match browser
        .command("DOM.getBoxModel", json!({"nodeId": node_id}), true)
        .await
    {
        Ok(v) => v,
        Err(e)
            if e.contains("Could not compute box model")
                || e.contains("no layout object")
                || e.contains("No node") =>
        {
            return Err(ToolErr::typed(
                format!("{tool}: element has no layout box (not rendered, so nothing to capture): {element}"),
                json!({"code": ToolCode::NotActionable.as_str(), "reason": ToolReason::Hidden.as_str(), "tool": tool, "element": element}),
            ))
        }
        Err(e) => return Err(ToolErr::fallback(e)),
    };
    let quad = bm
        .get("model")
        .and_then(|m| m.get("border"))
        .and_then(|q| q.as_array())
        .cloned()
        .unwrap_or_default();
    let nums: Vec<f64> = quad.iter().filter_map(|v| v.as_f64()).collect();
    if nums.len() < 8 {
        return Err(ToolErr::typed(
            format!("{tool}: element has no measurable border box: {element}"),
            json!({"code": ToolCode::NotActionable.as_str(), "reason": ToolReason::Hidden.as_str(), "tool": tool, "element": element}),
        ));
    }
    let xs: Vec<f64> = nums.iter().step_by(2).copied().collect();
    let ys: Vec<f64> = nums.iter().skip(1).step_by(2).copied().collect();
    let min = |v: &[f64]| v.iter().copied().fold(f64::INFINITY, f64::min);
    let max = |v: &[f64]| v.iter().copied().fold(f64::NEG_INFINITY, f64::max);
    let (x, y) = (min(&xs), min(&ys));
    let (w, h) = (max(&xs) - x, max(&ys) - y);
    if w <= 0.0 || h <= 0.0 {
        return Err(ToolErr::typed(
            format!("{tool}: element box is empty ({w}x{h} CSS px): {element}"),
            json!({"code": ToolCode::NotActionable.as_str(), "reason": ToolReason::Hidden.as_str(), "tool": tool, "element": element}),
        ));
    }
    let (sx, sy) = page_scroll(browser, tool).await?;
    Ok(crate::capture::Clip {
        x: x + sx,
        y: y + sy,
        width: w,
        height: h,
    })
}

async fn push_backend_node(
    browser: &Browser,
    tool: &str,
    element: &str,
    backend: i64,
) -> Result<i64, ToolErr> {
    browser.command("DOM.enable", json!({}), true).await?;
    let pushed = browser
        .command(
            "DOM.pushNodesByBackendIdsToFrontend",
            json!({"backendNodeIds": [backend]}),
            true,
        )
        .await
        .map_err(ToolErr::fallback)?;
    let nid = pushed
        .get("nodeIds")
        .and_then(|v| v.as_array())
        .and_then(|a| a.first())
        .and_then(|v| v.as_i64())
        .unwrap_or(0);
    if nid == 0 {
        return Err(ToolErr::typed(
            format!(
                "{tool}: node no longer resolves (stale element; take a fresh snapshot): {element}"
            ),
            json!({"code": ToolCode::StaleRef.as_str(), "reason": ToolReason::NodeGone.as_str(), "tool": tool, "element": element}),
        ));
    }
    Ok(nid)
}

const CAPTURE_STABILITY_ATTEMPTS: u64 = 3;

async fn capture_until_stable(
    browser: &Browser,
    opts: &crate::capture::Options,
    ms: u64,
    force: bool,
) -> Result<(crate::capture::Capture, Value), ToolErr> {
    let deadline = std::time::Instant::now() + std::time::Duration::from_millis(ms);
    let mut last: Option<crate::capture::Capture> = None;
    loop {
        let frame = crate::capture::capture(browser, opts)
            .await
            .map_err(ToolErr::from)?;
        if last
            .as_ref()
            .is_some_and(|prev| prev.checksum == frame.checksum)
        {
            let verdict = json!({"verdict":"frozen","code":"frozen","mode":"stable-poll",
                                 "checksum":frame.checksum.clone()});
            return Ok((frame, verdict));
        }
        last = Some(frame);
        let remain = deadline.saturating_duration_since(std::time::Instant::now());
        if remain.is_zero() {
            let verdict = json!({"verdict":"unfrozen","code":"unfrozen","mode":"stable-poll"});
            if !force {
                return Err(ToolErr::typed(
                    format!("screenshot: page did not settle within {ms}ms"),
                    json!({"code": ToolCode::Timeout.as_str(), "reason": ToolReason::Unsettled.as_str(),
                           "tool": "screenshot", "stability": verdict}),
                ));
            }
            return Ok((last.expect("a frame was captured"), verdict));
        }
        // Pace re-captures by measured RTT instead of full-tilt spam.
        let poll = derive_poll_ms(browser.measured_rtt_ms().await, remain.as_millis() as u64);
        tokio::time::sleep(std::time::Duration::from_millis(
            poll.min(remain.as_millis() as u64),
        ))
        .await;
    }
}

fn derive_stability_attempts(first_capture_ms: u64) -> u64 {
    (3_000 / first_capture_ms.max(1)).clamp(CAPTURE_STABILITY_ATTEMPTS, 16)
}

async fn capture_stable(
    browser: &Browser,
    opts: &crate::capture::Options,
) -> Result<(crate::capture::Capture, Value), ToolErr> {
    let cap_t0 = std::time::Instant::now();
    let first = Box::pin(crate::capture::capture(browser, opts))
        .await
        .map_err(ToolErr::from)?;
    let max_attempts = derive_stability_attempts(cap_t0.elapsed().as_millis() as u64);
    if opts.deterministic {
        return Ok((
            first,
            json!({"verdict":"frozen","code":"frozen","frames":1,"attempts":0,
                   "mode":"deterministic"}),
        ));
    }
    let mut held = first;
    let mut attempts = 0u64;
    loop {
        attempts += 1;
        let next = Box::pin(crate::capture::capture(browser, opts))
            .await
            .map_err(ToolErr::from)?;
        if next.checksum == held.checksum {
            let verdict = json!({"verdict":"frozen","code":"frozen","frames":2,"attempts":attempts,
                                 "checksum":held.checksum.clone()});
            return Ok((held, verdict));
        }
        if attempts >= max_attempts {
            let verdict = json!({"verdict":"unfrozen","code":"unfrozen","frames":2,"attempts":attempts,"attemptsBudget":max_attempts,
                                 "checksums":[held.checksum.clone(), next.checksum.clone()]});
            return Ok((next, verdict));
        }
        held = next;
    }
}

async fn screenshot_effective_max_px(
    browser: &Browser,
    purpose: Option<&str>,
    max_px_arg: Option<i64>,
) -> Option<i64> {
    match max_px_arg {
        Some(n) => Some(n),
        None if purpose == Some("view") => match browser.viewport_readback().await {
            Ok((w, h, dpr)) => view_max_px_for(w, h, dpr),
            Err(_) => match browser.viewport_override().await {
                Some(vp) => {
                    let w = vp.get("width").and_then(Value::as_i64).unwrap_or(0);
                    let h = vp.get("height").and_then(Value::as_i64).unwrap_or(0);
                    let d = vp
                        .get("deviceScaleFactor")
                        .and_then(Value::as_f64)
                        .unwrap_or(1.0);
                    view_max_px_for(w, h, d)
                }
                None => None,
            },
        },
        None => None,
    }
}

fn view_max_px_for(width: i64, height: i64, dpr: f64) -> Option<i64> {
    let long = width.max(height);
    if long <= 0 {
        return None;
    }
    let scaled = (long as f64 * dpr.max(0.0)).ceil();
    if scaled >= 1.0 && scaled < i64::MAX as f64 {
        Some(scaled as i64)
    } else {
        None
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "screenshot options mirror the published tool inputSchema one for one"
)]
pub(crate) async fn tool_screenshot(
    browser: &Browser,
    full_page: bool,
    path: Option<&str>,
    deterministic: bool,
    width: Option<i64>,
    height: Option<i64>,
    element: Option<&str>,
    clip: Option<crate::capture::Clip>,
    format: crate::capture::Format,
    quality: Option<u8>,
    freeze: bool,
    wait_for_stable: Option<u64>,
    force: bool,
    scale: f64,
    max_px: Option<i64>,
    purpose: Option<&str>,
    omit_background: bool,
) -> Result<Value, ToolErr> {
    match browser.effective_caps() {
        Ok(crate::browser::BackendCaps::DomOnly) => {
            return Err(ToolErr::typed(
                "screenshot: unavailable with GLADIUS_BACKEND_CAPS=dom-only backend (no rendering pipeline; refusing instead of returning a fake image)".to_string(),
                json!({"code": ToolCode::CapabilityGated.as_str(), "reason": ToolReason::DomOnly.as_str(), "tool": "screenshot"}),
            ));
        }
        Ok(crate::browser::BackendCaps::Render) => {}
        Err(e) => return Err(ToolErr::fallback(format!("screenshot: {e}"))),
    }
    let clip = match element {
        Some(el) => Some(screenshot_element_box(browser, "screenshot", el).await?),
        None => clip,
    };
    let freeze_active = freeze && !deterministic;
    let (motion, paused) = if freeze_active {
        let acted_on = crate::capture::apply_shot_freeze(browser).await;
        (crate::capture::shot_motion(browser).await, acted_on)
    } else if deterministic {
        (Vec::new(), Vec::new())
    } else {
        (crate::capture::shot_motion(browser).await, Vec::new())
    };
    let target_before = if deterministic {
        None
    } else {
        Some(browser.active_target_id().await)
    };
    let mut scale = scale;
    let mut effective_clip = clip;
    if let Some(bound) = max_px {
        let source: Option<(f64, f64)> = match clip {
            Some(c) => Some((c.width, c.height)),
            None if full_page => {
                let m = browser
                    .eval("[document.documentElement.scrollWidth, document.documentElement.scrollHeight]")
                    .await
                    .ok();
                let dims = m.as_ref().and_then(|v| v.as_array()).and_then(|a| {
                    match (
                        a.first().and_then(|x| x.as_f64()),
                        a.get(1).and_then(|x| x.as_f64()),
                    ) {
                        (Some(w), Some(h)) if w > 0.0 && h > 0.0 => Some((w, h)),
                        _ => None,
                    }
                });
                match dims {
                    Some(d) => Some(d),
                    None => browser
                        .viewport_readback()
                        .await
                        .ok()
                        .map(|(w, h, _)| (w as f64, h as f64)),
                }
            }
            None => {
                if deterministic {
                    let vw = width.unwrap_or(0) as f64;
                    let vh = height.unwrap_or(0) as f64;
                    if vw > 0.0 && vh > 0.0 {
                        Some((vw, vh))
                    } else {
                        browser
                            .viewport_readback()
                            .await
                            .ok()
                            .map(|(w, h, _)| (w as f64, h as f64))
                    }
                } else {
                    browser
                        .viewport_readback()
                        .await
                        .ok()
                        .map(|(w, h, _)| (w as f64, h as f64))
                }
            }
        };
        if let Some((sw, sh)) = source {
            let long = sw.max(sh);
            let bound_f = bound as f64;
            if long > bound_f && long > 0.0 {
                scale *= bound_f / long;
                if effective_clip.is_none() {
                    effective_clip = Some(crate::capture::Clip {
                        x: 0.0,
                        y: 0.0,
                        width: sw,
                        height: sh,
                    });
                }
            }
        }
    }
    let opts = crate::capture::Options {
        full_page,
        deterministic,
        width,
        height,
        clip: effective_clip,
        format,
        quality,
        scale,
        omit_background,
    };
    let captured = match wait_for_stable {
        None => Box::pin(capture_stable(browser, &opts)).await,
        Some(ms) => Box::pin(capture_until_stable(browser, &opts, ms, force)).await,
    };
    if freeze_active {
        crate::capture::restore_shot_freeze(browser).await;
    }
    let (cap, stability) = captured?;
    if let Some(before) = target_before {
        let after = browser.active_target_id().await;
        if after != before {
            return Err(ToolErr::typed(
                format!(
                    "screenshot: the active target changed during the capture ({} -> {}); retry against one page",
                    before.as_deref().unwrap_or("none"),
                    after.as_deref().unwrap_or("none")
                ),
                json!({"code": ToolCode::TargetChanged.as_str(), "reason": ToolReason::Raced.as_str(), "tool": "screenshot",
                       "before": before, "after": after}),
            ));
        }
    }
    if let Some(p) = path {
        write_screenshot_file(p, &cap.bytes)?;
    }
    let mut meta = match cap.meta() {
        Value::Object(m) => m,
        _ => serde_json::Map::new(),
    };
    meta.insert("stability".to_string(), stability);
    meta.insert("motion".to_string(), json!(motion));
    meta.insert("paused".to_string(), json!(paused));
    if !meta.contains_key("viewport") {
        if let Ok((w, h, _)) = browser.viewport_readback().await {
            meta.insert("viewport".to_string(), json!({"width": w, "height": h}));
        }
    }
    if let Some(p) = path {
        meta.insert("path".to_string(), json!(p));
        meta.insert(
            "sha256".to_string(),
            json!(crate::clipboard::sha256(&cap.bytes)),
        );
    }
    if let Some(pu) = purpose {
        meta.insert("purpose".to_string(), json!(pu));
    }
    if let Some(b) = max_px {
        meta.insert("max_px".to_string(), json!(b));
    }
    if let Some(el) = element {
        meta.insert("element".to_string(), json!(el));
    }
    if let Some(c) = clip {
        meta.insert(
            "clip".to_string(),
            json!({"x": c.x, "y": c.y, "width": c.width, "height": c.height}),
        );
    }
    let meta = Value::Object(meta);
    if path.is_some() {
        return Ok(
            json!({"content": [{"type": "text", "text": meta.to_string()}],
                         "structuredContent": meta}),
        );
    }
    Ok(
        json!({"content": [{"type": "image", "data": cap.base64, "mimeType": cap.format.mime()},
                          {"type": "text", "text": meta.to_string()}],
              "structuredContent": meta}),
    )
}

async fn layout_specs(
    browser: &Browser,
    tool: &str,
    args: &Value,
) -> Result<Vec<crate::layout::Spec>, ToolErr> {
    let mut out: Vec<crate::layout::Spec> = Vec::new();
    for key in ["ref", "selector"] {
        let Some(v) = args.get(key) else { continue };
        if v.is_null() {
            continue;
        }
        let items: Vec<String> = match v {
            Value::String(s) => vec![s.clone()],
            Value::Array(a) => {
                let mut acc = Vec::with_capacity(a.len());
                for x in a {
                    match x.as_str() {
                        Some(s) => acc.push(s.to_string()),
                        None => {
                            return Err(ToolErr::typed(
                                format!("{tool}: '{key}' array must contain strings"),
                                json!({"code": ToolCode::InvalidArgs.as_str(), "reason": ToolReason::BadValue.as_str(), "tool": tool, "arg": key}),
                            ))
                        }
                    }
                }
                acc
            }
            _ => {
                return Err(ToolErr::typed(
                    format!("{tool}: '{key}' must be a string or an array of strings"),
                    json!({"code": ToolCode::InvalidArgs.as_str(), "reason": ToolReason::BadValue.as_str(), "tool": tool, "arg": key}),
                ))
            }
        };
        for s in items {
            if key == "ref" {
                let Some(id) = parse_ref(&s) else {
                    return Err(ToolErr::typed(
                        format!("{tool}: ref '{s}' must look like @eN (from snapshot)"),
                        json!({"code": ToolCode::InvalidArgs.as_str(), "reason": ToolReason::BadValue.as_str(), "tool": tool, "arg": "ref"}),
                    ));
                };
                guard_ref(browser, tool, &s, &id).await?;
                out.push(crate::layout::Spec::Ref(id));
            } else {
                out.push(crate::layout::Spec::Selector(s));
            }
        }
    }
    if out.is_empty() {
        return Err(ToolErr::typed(
            format!("{tool}: need 'ref' (@eN) or 'selector'"),
            json!({"code": ToolCode::InvalidArgs.as_str(), "reason": ToolReason::MissingArg.as_str(), "tool": tool}),
        ));
    }
    Ok(out)
}

fn not_found_baseline(name: &str) -> ToolErr {
    ToolErr::typed(
        format!(
            "visual: no baseline named '{name}' in {} (save it first)",
            crate::visual::visual_dir().display()
        ),
        json!({"code": ToolCode::InvalidTarget.as_str(), "reason": ToolReason::NotFound.as_str(), "tool": "visual", "name": name}),
    )
}

async fn tool_assert_layout(browser: &Browser, args: &Value) -> Result<Value, ToolErr> {
    check_unknown(
        "assert_layout",
        args,
        &[
            "ref",
            "selector",
            "checks",
            "screenshotOnFail",
            "screenshotPath",
            "deterministic",
            "frame",
        ],
    )?;
    let fid = frame_id_ok("assert_layout", args.get("frame").and_then(|v| v.as_str()))?;
    let specs = layout_specs(browser, "assert_layout", args).await?;
    let on_fail = args
        .get("screenshotOnFail")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let deterministic = args
        .get("deterministic")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let shot_path = args.get("screenshotPath").and_then(|v| v.as_str());
    if shot_path.is_some() && !on_fail {
        return Err(ToolErr::typed(
            "assert_layout: 'screenshotPath' requires screenshotOnFail:true".to_string(),
            json!({"code": ToolCode::InvalidArgs.as_str(), "reason": ToolReason::NeedOption.as_str(), "tool": "assert_layout", "arg": "screenshotPath"}),
        ));
    }
    crate::layout::assert_layout(
        browser,
        &specs,
        args.get("checks"),
        on_fail,
        shot_path,
        deterministic,
        fid.as_deref(),
    )
    .await
    .map(|v| ok_text(v.to_string()))
}

async fn tool_layout(browser: &Browser, args: &Value) -> Result<Value, ToolErr> {
    check_unknown(
        "layout",
        args,
        &["ref", "selector", "includeOverlaps", "frame"],
    )?;
    let fid = frame_id_ok("layout", args.get("frame").and_then(|v| v.as_str()))?;
    let specs = layout_specs(browser, "layout", args).await?;
    let overlaps = args
        .get("includeOverlaps")
        .and_then(|v| v.as_bool())
        .unwrap_or(true);
    crate::layout::layout(browser, &specs, overlaps, fid.as_deref())
        .await
        .map(|v| ok_text(v.to_string()))
}

const HIT_PROBE_JS: &str = "(() => { const X = __X__, Y = __Y__, CAP = __CAP__; \
    const r1 = n => Math.round(n * 10) / 10; \
    const desc = el => { if (!el) return null; \
      const r = el.getBoundingClientRect(); const cs = getComputedStyle(el); \
      const cls = typeof el.className === 'string' ? el.className : ''; \
      return { tag: el.tagName.toLowerCase(), id: el.id || '', \
        class: cls.slice(0, 120), role: el.getAttribute('role') || '', \
        label: el.getAttribute('aria-label') || '', \
        text: (el.innerText || el.textContent || '').trim().replace(/\\s+/g, ' ').slice(0, 80), \
        rect: {x: r1(r.x), y: r1(r.y), width: r1(r.width), height: r1(r.height)}, \
        visible: r.width > 0 && r.height > 0 && cs.display !== 'none' && cs.visibility !== 'hidden', \
        pointerEvents: cs.pointerEvents }; }; \
    if (X < 0 || Y < 0 || X >= innerWidth || Y >= innerHeight) \
      return JSON.stringify({outside: true, width: innerWidth, height: innerHeight}); \
    const stack = document.elementsFromPoint(X, Y).slice(0, CAP).map(desc); \
    return JSON.stringify({outside: false, hit: stack.length ? stack[0] : null, stack}); })()";

async fn tool_hit(browser: &Browser, args: &Value) -> Result<Value, ToolErr> {
    check_unknown("hit", args, &["x", "y", "frame"])?;
    let fid = frame_id_ok("hit", args.get("frame").and_then(|v| v.as_str()))?;
    let pick = |k: &str| {
        args.get(k)
            .and_then(|v| v.as_f64())
            .filter(|n| n.is_finite())
    };
    let (Some(x), Some(y)) = (pick("x"), pick("y")) else {
        return Err(ToolErr::typed(
            "hit: missing required numeric args 'x' and 'y' (viewport CSS px; frame-relative when 'frame' is given)".to_string(),
            json!({"code": ToolCode::InvalidArgs.as_str(), "reason": ToolReason::MissingArg.as_str(), "tool": "hit"}),
        ));
    };
    let expr = HIT_PROBE_JS
        .replace("__X__", &x.to_string())
        .replace("__Y__", &y.to_string())
        .replace("__CAP__", &derived_misc_take().to_string());
    let raw = match &fid {
        Some(f) => frame_realm_eval(browser, "hit", f, &expr).await?,
        None => browser.eval(&expr).await.map_err(ToolErr::from)?,
    };
    let probe: Value = serde_json::from_str(raw.as_str().unwrap_or("{}")).unwrap_or(json!({}));
    if probe
        .get("outside")
        .and_then(|v| v.as_bool())
        .unwrap_or(true)
    {
        let w = probe.get("width").and_then(|v| v.as_f64()).unwrap_or(0.0);
        let h = probe.get("height").and_then(|v| v.as_f64()).unwrap_or(0.0);
        let (msg, ctx) = match &fid {
            Some(f) => (
                format!("hit: 'point' ({x}, {y}) is outside frame {f} ({w} x {h})"),
                json!({"code": ToolCode::InvalidArgs.as_str(), "reason": ToolReason::BadValue.as_str(), "tool": "hit", "arg": "point", "frame": f}),
            ),
            None => (
                format!("hit: 'point' ({x}, {y}) is outside the viewport ({w} x {h})"),
                json!({"code": ToolCode::InvalidArgs.as_str(), "reason": ToolReason::BadValue.as_str(), "tool": "hit", "arg": "point"}),
            ),
        };
        return Err(ToolErr::typed(msg, ctx));
    }
    let mut obj = json!({
        "point": {"x": x, "y": y, "space": if fid.is_some() { "frame_css" } else { "viewport_css" }},
        "hit": probe.get("hit").cloned().unwrap_or(Value::Null),
        "stack": probe.get("stack").cloned().unwrap_or(json!([])),
    });
    if let Some(f) = &fid {
        obj["frame"] = Value::from(f.clone());
    }
    Ok(ok_text(obj.to_string()))
}

fn visual_clip_json(clip: &crate::capture::Clip) -> Value {
    json!({"x": clip.x, "y": clip.y, "w": clip.width, "h": clip.height})
}

fn visual_clip_arg(args: &Value) -> Result<Option<crate::capture::Clip>, ToolErr> {
    match args.get("clip") {
        None => Ok(None),
        Some(v) => {
            let pick = |k: &str| v.get(k).and_then(|x| x.as_f64());
            match (pick("x"), pick("y"), pick("width"), pick("height")) {
                (Some(x), Some(y), Some(w), Some(h))
                    if x.is_finite()
                        && y.is_finite()
                        && w.is_finite()
                        && h.is_finite()
                        && w > 0.0
                        && h > 0.0 =>
                {
                    Ok(Some(crate::capture::Clip {
                        x,
                        y,
                        width: w,
                        height: h,
                    }))
                }
                _ => Err(ToolErr::typed(
                    "visual: 'clip' needs finite x, y and positive width/height".to_string(),
                    json!({"code": ToolCode::InvalidArgs.as_str(), "reason": ToolReason::BadValue.as_str(), "tool": "visual", "arg": "clip"}),
                )),
            }
        }
    }
}

fn visual_region_validate(
    action: &str,
    element: Option<&str>,
    clip_present: bool,
    full: bool,
    fid: Option<&str>,
) -> Result<(), ToolErr> {
    let bad = |msg: String, arg: &str| {
        Err(ToolErr::typed(
            msg,
            json!({"code": ToolCode::InvalidArgs.as_str(), "reason": ToolReason::BadValue.as_str(), "tool": "visual", "arg": arg}),
        ))
    };
    if let Some(el) = element {
        if el.trim().is_empty() {
            return bad(
                "visual: 'element' must be a non-empty selector or @eN ref".to_string(),
                "element",
            );
        }
    }
    if matches!(action, "list" | "delete") && (element.is_some() || clip_present) {
        let arg = if element.is_some() { "element" } else { "clip" };
        return bad(
            format!("visual: '{arg}' applies only to save/compare (list/delete capture nothing)"),
            arg,
        );
    }
    if element.is_some() && clip_present {
        return bad(
            "visual: 'element' and 'clip' are two framings of one capture; pass one".to_string(),
            "clip",
        );
    }
    if full && element.is_some() {
        return bad("visual: 'fullPage' cannot be combined with 'element' (capture the element or the full page)".to_string(), "fullPage");
    }
    if full && clip_present {
        return bad("visual: 'fullPage' cannot be combined with 'clip' (capture the clip region or the full page)".to_string(), "fullPage");
    }
    if clip_present && fid.is_some() {
        return bad("visual: 'clip' is in main-frame page coordinates and cannot be combined with 'frame' (drop 'frame', or drop 'clip' to capture the frame's box)".to_string(), "frame");
    }
    if full && fid.is_some() {
        return Err(ToolErr::typed(
            "visual: 'fullPage' and 'frame' are mutually exclusive".to_string(),
            json!({"code": ToolCode::InvalidArgs.as_str(), "reason": ToolReason::NeedOption.as_str(), "tool": "visual", "arg": "frame"}),
        ));
    }
    if let (Some(el), Some(f)) = (element, fid) {
        if parse_ref(el).is_some() {
            return Err(ref_in_frame("visual", el, f));
        }
    }
    Ok(())
}

fn visual_leaf_rect(
    v: &Value,
    element: &str,
    fid: Option<&str>,
) -> Result<(f64, f64, f64, f64), ToolErr> {
    let mut ctx = json!({"tool": "visual", "element": element});
    if let Some(f) = fid {
        ctx["frame"] = json!(f);
    }
    let typed = |code: ToolCode, reason: ToolReason, msg: String| {
        let mut sc = ctx.clone();
        if let Some(o) = sc.as_object_mut() {
            o.insert("code".to_string(), json!(code.as_str()));
            o.insert("reason".to_string(), json!(reason.as_str()));
        }
        ToolErr::typed(msg, sc)
    };
    match v.as_str() {
        Some("GLADIUS_NOTFOUND") => Err(typed(
            ToolCode::InvalidTarget,
            ToolReason::NotFound,
            format!("visual: element not found: {element}"),
        )),
        Some("GLADIUS_HIDDEN") => Err(typed(
            ToolCode::NotActionable,
            ToolReason::Hidden,
            format!("visual: element has no layout box (not rendered, so nothing to capture): {element}"),
        )),
        Some("GLADIUS_SYNTAX") => Err(typed(
            ToolCode::InvalidArgs,
            ToolReason::BadValue,
            format!("visual: 'element' is not a valid CSS selector: {element}"),
        )),
        Some(other) => Err(ToolErr::fallback(format!("visual: unexpected element probe result for {element}: {other}"))),
        None => {
            let g = |k: &str| v.get(k).and_then(|x| x.as_f64());
            match (g("x"), g("y"), g("w"), g("h")) {
                (Some(x), Some(y), Some(w), Some(h))
                    if x.is_finite() && y.is_finite() && w.is_finite() && h.is_finite() && w > 0.0 && h > 0.0 =>
                {
                    Ok((x, y, w, h))
                }
                _ => Err(typed(
                    ToolCode::NotActionable,
                    ToolReason::Hidden,
                    format!("visual: element has no measurable border box: {element}"),
                )),
            }
        }
    }
}

const VISUAL_RECT_FN: &str = r#"function() { const el = this; if (!el || !el.isConnected) return 'GLADIUS_NOTFOUND'; const cs = getComputedStyle(el); if (cs.display === 'none' || cs.visibility === 'hidden' || cs.visibility === 'collapse') return 'GLADIUS_HIDDEN'; const r = el.getBoundingClientRect(); if (!r || r.width <= 0 || r.height <= 0) return 'GLADIUS_HIDDEN'; return {x: r.left, y: r.top, w: r.width, h: r.height}; }"#;

async fn visual_map_leaf_clip(
    browser: &Browser,
    fid: &str,
    x: f64,
    y: f64,
    w: f64,
    h: f64,
) -> Result<(crate::capture::Clip, Value), ToolErr> {
    let levels = browser
        .frame_chain_points(fid, x, y)
        .await
        .map_err(ToolErr::from)?;
    let (mx, my) = levels
        .last()
        .map(|(_, px, py)| (*px, *py))
        .unwrap_or((x, y));
    let (sx, sy) = page_scroll(browser, "visual").await?;
    let clip = crate::capture::Clip {
        x: mx + sx,
        y: my + sy,
        width: w,
        height: h,
    };
    Ok((clip, visual_clip_json(&clip)))
}

async fn visual_frame_element_clip(
    browser: &Browser,
    fid: &str,
    element: &str,
) -> Result<(crate::capture::Clip, Value), ToolErr> {
    let (x, y, w, h) = if let Some(sel) = ax_sel_parse("visual", element)? {
        let hit = ax_resolve(browser, "visual", &sel, element, Some(fid)).await?;
        let oid = ax_object(browser, "visual", element, &hit).await?;
        let v = call_on_object_in(
            browser,
            hit.session.as_deref(),
            &oid,
            VISUAL_RECT_FN,
            vec![],
        )
        .await?;
        if let Some(s) = v.as_str() {
            if let Some(e) = ax_status_err("visual", element, &hit, Some(s)) {
                return Err(e);
            }
        }
        visual_leaf_rect(&v, element, Some(fid))?
    } else {
        let sel = serde_json::to_string(element).map_err(|e| ToolErr::fallback(e.to_string()))?;
        let expr = format!("(() => {{ let el; try {{ el = document.querySelector({sel}); }} catch (e) {{ return 'GLADIUS_SYNTAX'; }} if (!el) return 'GLADIUS_NOTFOUND'; const cs = getComputedStyle(el); if (cs.display === 'none' || cs.visibility === 'hidden' || cs.visibility === 'collapse') return 'GLADIUS_HIDDEN'; const r = el.getBoundingClientRect(); if (!r || r.width <= 0 || r.height <= 0) return 'GLADIUS_HIDDEN'; return {{x: r.left, y: r.top, w: r.width, h: r.height}}; }})()");
        let v = frame_realm_eval(browser, "visual", fid, &expr).await?;
        visual_leaf_rect(&v, element, Some(fid))?
    };
    visual_map_leaf_clip(browser, fid, x, y, w, h).await
}

async fn visual_resolve_clip(
    browser: &Browser,
    element: Option<&str>,
    explicit: Option<crate::capture::Clip>,
    fid: Option<&str>,
) -> Result<(Option<crate::capture::Clip>, Value), ToolErr> {
    match (element, explicit) {
        (Some(el), _) => match fid {
            Some(f) => {
                let (c, j) = visual_frame_element_clip(browser, f, el).await?;
                Ok((Some(c), j))
            }
            None => {
                let c = screenshot_element_box(browser, "visual", el).await?;
                Ok((Some(c), visual_clip_json(&c)))
            }
        },
        (None, Some(c)) => Ok((Some(c), visual_clip_json(&c))),
        (None, None) => match fid {
            Some(f) => {
                let (c, j) = visual_frame_clip(browser, f).await?;
                Ok((Some(c), j))
            }
            None => Ok((None, Value::Null)),
        },
    }
}

async fn visual_frame_clip(
    browser: &Browser,
    fid: &str,
) -> Result<(crate::capture::Clip, Value), ToolErr> {
    let b = frame_realm_eval(
        browser,
        "visual",
        fid,
        "(() => { const r = document.documentElement.getBoundingClientRect(); \
         return {x:r.left,y:r.top,w:r.width,h:r.height}; })()",
    )
    .await?;
    let g = |k: &str| b.get(k).and_then(|v| v.as_f64()).unwrap_or(0.0);
    let (x, y, w, h) = (g("x"), g("y"), g("w"), g("h"));
    visual_map_leaf_clip(browser, fid, x, y, w, h).await
}

fn stamp_frame(v: &mut Value, fid: Option<&str>, clip: Value, element: Option<&str>) {
    if let Some(obj) = v.as_object_mut() {
        if let Some(f) = fid {
            obj.insert("frame".to_string(), json!(f));
        }
        if let Some(el) = element {
            obj.insert("element".to_string(), json!(el));
        }
        if !clip.is_null() {
            obj.insert("clip".to_string(), clip);
        }
    }
}

async fn tool_visual(browser: &Browser, args: &Value) -> Result<Value, ToolErr> {
    check_unknown(
        "visual",
        args,
        &[
            "action",
            "name",
            "fullPage",
            "threshold",
            "maxDiffPixels",
            "maxDiffRatio",
            "maskRects",
            "update",
            "antialias",
            "includeAA",
            "allowIgnoredAA",
            "minDiffCluster",
            "requireEnvironmentMatch",
            "frame",
            "element",
            "clip",
        ],
    )?;
    let fid = frame_id_ok("visual", args.get("frame").and_then(|v| v.as_str()))?;
    let action = args.get("action").and_then(|v| v.as_str()).unwrap_or("");
    let element: Option<String> = match args.get("element") {
        None => None,
        Some(v) => {
            match v.as_str() {
                Some(s) => Some(s.to_string()),
                None => return Err(ToolErr::typed(
                    "visual: 'element' must be a string CSS selector, AX selector form, or @eN ref"
                        .to_string(),
                    json!({"code": ToolCode::InvalidArgs.as_str(), "reason": ToolReason::BadValue.as_str(), "tool": "visual", "arg": "element"}),
                )),
            }
        }
    };
    let full = args
        .get("fullPage")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    visual_region_validate(
        action,
        element.as_deref(),
        args.get("clip").is_some(),
        full,
        fid.as_deref(),
    )?;
    let explicit_clip = if matches!(action, "save" | "compare") {
        visual_clip_arg(args)?
    } else {
        None
    };
    if matches!(action, "save" | "compare") {
        match browser.effective_caps() {
            Ok(crate::browser::BackendCaps::DomOnly) => {
                return Err(ToolErr::typed(
                    format!("visual: action '{action}' is unavailable with GLADIUS_BACKEND_CAPS=dom-only (no rendering pipeline; refusing instead of comparing nothing)"),
                    json!({"code": ToolCode::CapabilityGated.as_str(), "reason": ToolReason::DomOnly.as_str(), "tool": "visual"}),
                ));
            }
            Ok(crate::browser::BackendCaps::Render) => {}
            Err(e) => return Err(ToolErr::fallback(format!("visual: {e}"))),
        }
    }
    let name = match action {
        "list" => None,
        _ => match args.get("name").and_then(|v| v.as_str()) {
            Some(n) => Some(n.to_string()),
            None => {
                return Err(ToolErr::typed(
                    format!("visual: action '{action}' needs 'name'"),
                    json!({"code": ToolCode::InvalidArgs.as_str(), "reason": ToolReason::MissingArg.as_str(), "tool": "visual", "arg": "name"}),
                ))
            }
        },
    };
    let safe = match &name {
        Some(n) => Some(crate::visual::sanitise_name(n).map_err(|e| {
            ToolErr::typed(
                e,
                json!({"code": ToolCode::InvalidArgs.as_str(), "reason": ToolReason::BadValue.as_str(), "tool": "visual", "arg": "name"}),
            )
        })?),
        None => None,
    };
    let safe = safe.as_deref().unwrap_or_default();
    match action {
        "save" => {
            let (clip, clip_json) =
                visual_resolve_clip(browser, element.as_deref(), explicit_clip, fid.as_deref())
                    .await?;
            let mut v = crate::visual::save(browser, safe, full, clip).await?;
            stamp_frame(&mut v, fid.as_deref(), clip_json, element.as_deref());
            Ok(ok_text(v.to_string()))
        }
        "list" => crate::visual::list()
            .map(|v| ok_text(v.to_string()))
            .map_err(ToolErr::from),
        "delete" => {
            if !crate::visual::exists(safe) {
                return Err(not_found_baseline(safe));
            }
            crate::visual::delete(safe)
                .map(|v| ok_text(v.to_string()))
                .map_err(ToolErr::from)
        }
        "compare" => {
            if !crate::visual::exists(safe) {
                return Err(not_found_baseline(safe));
            }
            let (clip, clip_json) =
                visual_resolve_clip(browser, element.as_deref(), explicit_clip, fid.as_deref())
                    .await?;
            let antialias_arg = args.get("antialias").and_then(|v| v.as_bool());
            let include_aa = args.get("includeAA").and_then(|v| v.as_bool());
            if let (Some(a), Some(i)) = (antialias_arg, include_aa) {
                if a == i {
                    return Err(ToolErr::typed(
                        "visual: 'antialias' and 'includeAA' are inverses; send one, or send both with opposite values (antialias = !includeAA)".to_string(),
                        json!({"code": ToolCode::InvalidArgs.as_str(), "reason": ToolReason::BadValue.as_str(), "tool": "visual", "arg": "antialias"}),
                    ));
                }
            }
            let antialias = match (antialias_arg, include_aa) {
                (Some(a), _) => a,
                (None, Some(i)) => !i,
                (None, None) => true,
            };
            let min_cluster = args
                .get("minDiffCluster")
                .and_then(|v| v.as_i64())
                .unwrap_or(2);
            if !(0..=1000).contains(&min_cluster) {
                return Err(ToolErr::typed(
                    "visual: 'minDiffCluster' must be an integer in 0..=1000 (0 counts every pixel)".to_string(),
                    json!({"code": ToolCode::InvalidArgs.as_str(), "reason": ToolReason::BadValue.as_str(), "tool": "visual", "arg": "minDiffCluster"}),
                ));
            }
            let opt = crate::visual::DiffOpts {
                threshold: args
                    .get("threshold")
                    .and_then(|v| v.as_f64())
                    .unwrap_or_else(crate::visual::derived_threshold_default),
                max_diff_pixels: args
                    .get("maxDiffPixels")
                    .and_then(|v| v.as_i64())
                    .unwrap_or(0),
                max_diff_ratio: args
                    .get("maxDiffRatio")
                    .and_then(|v| v.as_f64())
                    .unwrap_or(0.0),
                mask_rects: args
                    .get("maskRects")
                    .and_then(|v| v.as_array())
                    .cloned()
                    .unwrap_or_default(),
                full_page: full,
                clip,
                update: args
                    .get("update")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false),
                antialias,
                min_diff_cluster: min_cluster,
                require_environment_match: args
                    .get("requireEnvironmentMatch")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false),
                allow_ignored_aa: args
                    .get("allowIgnoredAA")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false),
            };
            if !(0.0..=1.0).contains(&opt.threshold) {
                return Err(ToolErr::typed(
                    "visual: 'threshold' must be a fraction in 0..=1 (per-channel share of the 0-255 range)".to_string(),
                    json!({"code": ToolCode::InvalidArgs.as_str(), "reason": ToolReason::BadValue.as_str(), "tool": "visual", "arg": "threshold"}),
                ));
            }
            let mut v = crate::visual::compare(browser, safe, &opt).await?;
            stamp_frame(&mut v, fid.as_deref(), clip_json, element.as_deref());
            Ok(ok_text(v.to_string()))
        }
        other => Err(ToolErr::typed(
            format!("visual: unknown action '{other}' (want save|compare|list|delete)"),
            json!({"code": ToolCode::InvalidArgs.as_str(), "reason": ToolReason::UnknownAction.as_str(), "tool": "visual", "arg": "action"}),
        )),
    }
}

pub(crate) async fn closed_shadow_hit(browser: &Browser, selector: &str) -> bool {
    let doc = match browser
        .command(
            "DOM.getDocument",
            json!({"depth": -1, "pierce": true}),
            true,
        )
        .await
    {
        Ok(d) => d,
        Err(_) => return false,
    };
    let mut roots: Vec<i64> = Vec::new();
    collect_closed_roots(doc.get("root"), &mut roots);
    for node_id in roots {
        let r = match browser
            .command(
                "DOM.querySelector",
                json!({"nodeId": node_id, "selector": selector}),
                true,
            )
            .await
        {
            Ok(r) => r,
            Err(_) => continue,
        };
        if r.get("nodeId").and_then(|v| v.as_i64()).unwrap_or(0) > 0 {
            return true;
        }
    }
    false
}

fn collect_closed_roots(node: Option<&Value>, out: &mut Vec<i64>) {
    let Some(n) = node else {
        return;
    };
    if let Some(roots) = n.get("shadowRoots").and_then(|v| v.as_array()) {
        for r in roots {
            if r.get("shadowRootType").and_then(|t| t.as_str()) == Some("closed") {
                if let Some(id) = r.get("nodeId").and_then(|v| v.as_i64()) {
                    out.push(id);
                }
            }
            collect_closed_roots(Some(r), out);
        }
    }
    if let Some(kids) = n.get("children").and_then(|v| v.as_array()) {
        for k in kids {
            collect_closed_roots(Some(k), out);
        }
    }
}

pub(crate) fn shadow_closed(tool: &str, selector: &str) -> ToolErr {
    ToolErr::typed(
        format!(
            "{tool}: '{selector}' is inside a closed shadow root; the AX @eN ref from \
             `snapshot` is the only path that can reach it (no selector syntax can pierce \
             a closed root)"
        ),
        json!({"code": ToolCode::ShadowClosed.as_str(), "reason": ToolReason::Unreachable.as_str(), "tool": tool, "element": selector}),
    )
}

async fn derive_actionability_bound_ms(browser: &Browser, agent_ms: Option<u64>) -> u64 {
    if let Some(ms) = agent_ms {
        return ms;
    }
    let rtt = browser.measured_rtt_ms().await;
    (rtt * 8).max(derive_poll_ms(rtt, u64::MAX) * 4).max(250)
}

fn actionability_probe_js(sel: &str) -> String {
    format!(
        "(() => {{ let el; try {{ el = document.querySelector({sel}); }} catch (e) {{ return JSON.stringify({{found:false, syntax:true}}); }} if (!el) return JSON.stringify({{found:false}}); const cs = getComputedStyle(el); const r = el.getBoundingClientRect(); return JSON.stringify({{found:true, visible: cs.display !== 'none' && cs.visibility !== 'hidden' && cs.visibility !== 'collapse' && Number(cs.opacity) > 0 && r.width > 0 && r.height > 0, enabled: !el.disabled && el.getAttribute('aria-disabled') !== 'true', rect: {{x: r.left, y: r.top, w: r.width, h: r.height}}}}); }})()"
    )
}

async fn actionability_wait(
    browser: &Browser,
    element: &str,
    frame: Option<&str>,
    bound_ms: u64,
) -> Value {
    let ax = ["role=", "name=", "text=", "label="]
        .iter()
        .any(|p| element.starts_with(p));
    if frame.is_some() || ax || parse_ref(element).is_some() {
        return json!({"verdict":"settled","mode":"skipped","waitedMs":0,"polls":0,
                      "boundMs":bound_ms,"visible":true,"enabled":true,
                      "stable":true,"note":"resolved by its own path at action time"});
    }
    let sel = serde_json::to_string(element).unwrap_or_else(|_| "null".to_string());
    if sel == "null" {
        return json!({"verdict":"settled","mode":"skipped","waitedMs":0,"polls":0,
                      "boundMs":bound_ms,"visible":true,"enabled":true,
                      "stable":true,"note":"element not probeable"});
    }
    let expr = actionability_probe_js(&sel);
    let started = std::time::Instant::now();
    let mut last: Option<Value> = None;
    let mut polls = 0u64;
    loop {
        polls += 1;
        let state = browser
            .eval(&expr)
            .await
            .ok()
            .and_then(|v| {
                v.as_str()
                    .and_then(|s| serde_json::from_str::<Value>(s).ok())
            })
            .unwrap_or_else(|| json!({"found":false}));
        let found = state["found"].as_bool().unwrap_or(false);
        let visible = state["visible"].as_bool().unwrap_or(false);
        let enabled = state["enabled"].as_bool().unwrap_or(false);
        let rect = state.get("rect").cloned().unwrap_or(Value::Null);
        let ready = found && visible && enabled && rect.is_object();
        let stable = ready && last.as_ref() == Some(&rect);
        let waited = started.elapsed().as_millis() as u64;
        if state["syntax"].as_bool().unwrap_or(false) {
            return json!({"verdict":"refused","mode":"syntax","waitedMs":waited,"polls":polls,
                          "boundMs":bound_ms,"note":"the selector does not parse; the action's own resolver refuses it typed"});
        }
        if stable {
            return json!({"verdict":"settled","mode":"probed","waitedMs":waited,"polls":polls,
                          "boundMs":bound_ms,"visible":visible,"enabled":enabled,
                          "stable":true,"rect":rect});
        }
        last = if ready { Some(rect.clone()) } else { None };
        if waited >= bound_ms {
            return json!({"verdict":"timeout","mode":"probed","waitedMs":waited,"polls":polls,
                          "boundMs":bound_ms,"visible":visible,"enabled":enabled,
                          "stable":false,"lastRect":rect});
        }
        tokio::time::sleep(std::time::Duration::from_millis(
            crate::browser::derive_poll_ms(browser.measured_rtt_ms().await, bound_ms),
        ))
        .await;
    }
}

fn with_actionability(mut reply: Value, a: &Value) -> Value {
    if let Some(obj) = reply
        .get_mut("structuredContent")
        .and_then(|v| v.as_object_mut())
    {
        obj.insert("actionability".to_string(), a.clone());
    }
    reply
}

fn click_preflight_ref(id: &str) -> (String, String) {
    let rid = serde_json::to_string(id).unwrap_or_else(|_| "\"\"".to_string());
    let expr = format!(
        "((ref) => {{ const el = document.querySelector('[data-gladius-ref=\"' + ref + '\"]'); if (!el) return 'GLADIUS_NOTFOUND'; const cs = getComputedStyle(el); if (cs.display === 'none' || cs.visibility === 'hidden' || cs.visibility === 'collapse') return 'GLADIUS_HIDDEN'; if (el.disabled) return 'GLADIUS_DISABLED'; const tag = (el.tagName || '').toUpperCase(); if (tag === 'OPTION') {{ const h0 = location.href; try {{ el.scrollIntoView({{block: 'center'}}); }} catch (e) {{}} try {{ el.click(); }} catch (e) {{ return 'GLADIUS_HIDDEN'; }} try {{ return 'GLADIUS_FALLBACK:' + JSON.stringify({{h0: h0, h1: location.href, rs: document.readyState}}); }} catch (e) {{ return 'GLADIUS_FALLBACK'; }} }} try {{ el.scrollIntoView({{block: 'center'}}); }} catch (e) {{}} const r = el.getBoundingClientRect(); if (!r || r.width === 0 || r.height === 0) return 'GLADIUS_HIDDEN'; const cx = r.left + r.width / 2, cy = r.top + r.height / 2; let hit = null; try {{ hit = document.elementFromPoint(cx, cy); }} catch (e) {{ return 'GLADIUS_OCCLUDED'; }} if (!hit || (hit !== el && !el.contains(hit))) return 'GLADIUS_OCCLUDED'; const tn = String(el.tagName || '').toUpperCase(); const tt = String(el.type || '').toLowerCase(); let nav = !!(el.closest && el.closest('a[href],area[href]')) || (tn === 'INPUT' && (tt === 'submit' || tt === 'image')) || (el.hasAttribute && el.hasAttribute('formaction')) || (tn === 'BUTTON' && !!el.form && (tt === '' || tt === 'submit')); for (let n = el; n && n.nodeType === 1; n = n.parentElement) {{ if (n.onclick) {{ nav = true; break; }} }} return 'GLADIUS_POINT:' + JSON.stringify({{x: cx, y: cy, h0: location.href, nav: nav}}); }})({rid})"
    );
    (expr, rid)
}

fn click_preflight_sel(sel: &str) -> String {
    format!(
        "(() => {{ const el = document.querySelector({sel}); if (!el) return 'GLADIUS_NOTFOUND'; const cs = getComputedStyle(el); if (cs.display === 'none' || cs.visibility === 'hidden' || cs.visibility === 'collapse') return 'GLADIUS_HIDDEN'; if (el.disabled) return 'GLADIUS_DISABLED'; const tag = (el.tagName || '').toUpperCase(); if (tag === 'OPTION') {{ const h0 = location.href; try {{ el.scrollIntoView({{block: 'center'}}); }} catch (e) {{}} try {{ el.click(); }} catch (e) {{ return 'GLADIUS_HIDDEN'; }} try {{ return 'GLADIUS_FALLBACK:' + JSON.stringify({{h0: h0, h1: location.href, rs: document.readyState}}); }} catch (e) {{ return 'GLADIUS_FALLBACK'; }} }} try {{ el.scrollIntoView({{block: 'center'}}); }} catch (e) {{}} const r = el.getBoundingClientRect(); if (!r || r.width === 0 || r.height === 0) return 'GLADIUS_HIDDEN'; const cx = r.left + r.width / 2, cy = r.top + r.height / 2; let hit = null; try {{ hit = document.elementFromPoint(cx, cy); }} catch (e) {{ return 'GLADIUS_OCCLUDED'; }} if (!hit || (hit !== el && !el.contains(hit))) return 'GLADIUS_OCCLUDED'; const tn = String(el.tagName || '').toUpperCase(); const tt = String(el.type || '').toLowerCase(); let nav = !!(el.closest && el.closest('a[href],area[href]')) || (tn === 'INPUT' && (tt === 'submit' || tt === 'image')) || (el.hasAttribute && el.hasAttribute('formaction')) || (tn === 'BUTTON' && !!el.form && (tt === '' || tt === 'submit')); for (let n = el; n && n.nodeType === 1; n = n.parentElement) {{ if (n.onclick) {{ nav = true; break; }} }} return 'GLADIUS_POINT:' + JSON.stringify({{x: cx, y: cy, h0: location.href, nav: nav}}); }})()"
    )
}

fn click_preflight_fn() -> &'static str {
    r#"function() { const el = this; if (!el || !el.isConnected) return 'GLADIUS_NOTFOUND'; const cs = getComputedStyle(el); if (cs.display === 'none' || cs.visibility === 'hidden' || cs.visibility === 'collapse') return 'GLADIUS_HIDDEN'; if (el.disabled) return 'GLADIUS_DISABLED'; const tag = (el.tagName || '').toUpperCase(); if (tag === 'OPTION') { const h0 = location.href; try { el.scrollIntoView({block: 'center'}); } catch (e) {} try { el.click(); } catch (e) { return 'GLADIUS_HIDDEN'; } try { return 'GLADIUS_FALLBACK:' + JSON.stringify({h0: h0, h1: location.href, rs: document.readyState}); } catch (e) { return 'GLADIUS_FALLBACK'; } } try { el.scrollIntoView({block: 'center'}); } catch (e) {} const r = el.getBoundingClientRect(); if (!r || r.width === 0 || r.height === 0) return 'GLADIUS_HIDDEN'; const cx = r.left + r.width / 2, cy = r.top + r.height / 2; let hit = null; try { const root = el.getRootNode ? el.getRootNode() : document; hit = (root.elementFromPoint || document.elementFromPoint).call(root, cx, cy); } catch (e) { return 'GLADIUS_OCCLUDED'; } if (!hit || (hit !== el && !el.contains(hit))) return 'GLADIUS_OCCLUDED'; const tn = String(el.tagName || '').toUpperCase(); const tt = String(el.type || '').toLowerCase(); let nav = !!(el.closest && el.closest('a[href],area[href]')) || (tn === 'INPUT' && (tt === 'submit' || tt === 'image')) || (el.hasAttribute && el.hasAttribute('formaction')) || (tn === 'BUTTON' && !!el.form && (tt === '' || tt === 'submit')); for (let n = el; n && n.nodeType === 1; n = n.parentElement) { if (n.onclick) { nav = true; break; } } return 'GLADIUS_POINT:' + JSON.stringify({x: cx, y: cy, h0: location.href, nav: nav}); }"#
}

fn type_preflight_fn() -> &'static str {
    r#"function() { const el = this; if (!el || !el.isConnected) return 'GLADIUS_NOTFOUND'; if (el.disabled) return 'GLADIUS_DISABLED'; if (el.readOnly) return 'GLADIUS_READONLY'; const cs = getComputedStyle(el); if (cs.display === 'none' || cs.visibility === 'hidden' || cs.visibility === 'collapse') return 'GLADIUS_HIDDEN'; const r = el.getBoundingClientRect(); if (!r || (r.width === 0 && r.height === 0)) return 'GLADIUS_HIDDEN'; const tag = (el.tagName || '').toUpperCase(); let kind = ''; if (tag === 'INPUT') { const ty = String(el.type || 'text').toLowerCase(); if (['text','search','url','tel','password','email','number'].includes(ty)) kind = 'TEXT'; else kind = 'NOTEDIT:' + ty; } else if (tag === 'TEXTAREA') kind = 'TEXT'; else if (el.isContentEditable) kind = 'CE'; else kind = 'NOTEDIT:tag:' + tag; if (kind.startsWith('NOTEDIT:')) return 'GLADIUS_NOTEDIT:' + kind.slice(8); try { el.focus(); } catch (e) { return 'GLADIUS_HIDDEN'; } try { if (kind === 'TEXT') { if (typeof el.select === 'function') el.select(); else if (typeof el.setSelectionRange === 'function') el.setSelectionRange(0, el.value.length); } else { const range = document.createRange(); range.selectNodeContents(el); const sel = getSelection(); sel.removeAllRanges(); sel.addRange(range); } } catch (e) { return 'GLADIUS_HIDDEN'; } return 'GLADIUS_READY'; }"#
}

fn hover_preflight_fn() -> &'static str {
    r#"function() { const el = this; if (!el || !el.isConnected) return 'GLADIUS_NOTFOUND'; const cs = getComputedStyle(el); if (cs.display === 'none' || cs.visibility === 'hidden' || cs.visibility === 'collapse') return 'GLADIUS_HIDDEN'; try { el.scrollIntoView({block: 'center', inline: 'center'}); } catch (e) {} const r = el.getBoundingClientRect(); if (!r || r.width === 0 || r.height === 0) return 'GLADIUS_HIDDEN'; const cx = r.left + r.width / 2, cy = r.top + r.height / 2; let hit = null; try { const root = el.getRootNode ? el.getRootNode() : document; hit = (root.elementFromPoint || document.elementFromPoint).call(root, cx, cy); } catch (e) { return 'GLADIUS_OCCLUDED'; } if (!hit || (hit !== el && !el.contains(hit))) return 'GLADIUS_OCCLUDED'; return JSON.stringify({x: cx, y: cy}); }"#
}

fn select_preflight_fn(val_lit: &str, txt_lit: &str) -> String {
    let js = r#"function() { const el = this; if (!el || !el.isConnected) return 'GLADIUS_NOTFOUND'; if (!el || el.tagName !== 'SELECT') return 'GLADIUS_NOTSELECT'; const wantValue = __VAL__; const wantText = __TXT__; const opts = Array.from(el.options); let opt = null; if (wantValue !== null) { opt = opts.find(o => o.value === wantValue); } else { opt = opts.find(o => o.text === wantText || o.textContent === wantText); } if (!opt) return 'GLADIUS_NOOPT'; el.value = opt.value; el.selectedIndex = opts.indexOf(opt); el.dispatchEvent(new Event('input', {bubbles: true})); el.dispatchEvent(new Event('change', {bubbles: true})); return 'GLADIUS_OK'; }"#;
    js.replace("__VAL__", val_lit).replace("__TXT__", txt_lit)
}

#[expect(
    clippy::too_many_arguments,
    reason = "click dispatch fields are the validated wire arguments; a params struct would hide that contract"
)]
async fn click_dispatch(
    browser: &Browser,
    x: f64,
    y: f64,
    h0: &str,
    hover_first: bool,
    button: &str,
    click_count: i64,
    cross_process_frame: bool,
    nav: bool,
    modifiers: u32,
) -> Result<String, ToolErr> {
    let sent = if cross_process_frame {
        browser
            .mouse_click_cross_process(x, y, button, click_count, modifiers)
            .await
    } else {
        browser
            .mouse_click_button(x, y, button, click_count, hover_first, modifiers)
            .await
    };
    sent.map_err(ToolErr::from)?;
    let live = browser.eval("[location.href, document.readyState]").await?;
    let h1 = live.get(0).and_then(|v| v.as_str()).unwrap_or(h0);
    let rs = live.get(1).and_then(|v| v.as_str()).unwrap_or("complete");
    let st = serde_json::json!({"h0": h0, "h1": h1, "rs": rs, "nav": nav}).to_string();
    Ok(st)
}

pub(crate) async fn tool_click(
    browser: &Browser,
    element: &str,
    frame: Option<&str>,
    hover_first: bool,
    button: &str,
    click_count: i64,
    modifiers: u32,
) -> Result<Value, ToolErr> {
    browser.take_dialog().await;
    let fid = frame_id_ok("click", frame)?;

    if let Some(sel) = ax_sel_parse("click", element)? {
        let hit = ax_resolve(browser, "click", &sel, element, fid.as_deref()).await?;
        return ax_click(
            browser,
            element,
            &hit,
            fid.as_deref(),
            hover_first,
            button,
            click_count,
            modifiers,
        )
        .await;
    }
    if let Some(f) = fid.as_deref() {
        if let Some(id) = parse_ref(element) {
            if browser.ref_frame(&id).await.as_deref() == Some(f) {
                return ref_click_frame(
                    browser,
                    element,
                    &id,
                    f,
                    hover_first,
                    button,
                    click_count,
                    modifiers,
                )
                .await;
            }
            return Err(ref_in_frame("click", element, f));
        }
        return tool_click_frame(
            browser,
            element,
            f,
            hover_first,
            button,
            click_count,
            modifiers,
        )
        .await;
    }
    if let Some(id) = parse_ref(element) {
        let at_id = guard_ref(browser, "click", element, &id).await?;
        let oid = resolve_ref_object(browser, "click", &id).await?;
        let v = match oid.as_deref() {
            Some(object_id) => {
                call_on_object(browser, object_id, click_preflight_fn(), vec![]).await?
            }
            None => {
                let (expr, _) = click_preflight_ref(&id);
                browser.eval(&expr).await?
            }
        };
        return match v.as_str() {
            Some(s) if s.starts_with("GLADIUS_FALLBACK:") => {
                click_settle(browser, &s["GLADIUS_FALLBACK:".len()..]).await;
                Ok(click_ok(browser).await)
            }
            Some("GLADIUS_FALLBACK") => {
                click_settle(browser, "").await;
                Ok(click_ok(browser).await)
            }
            Some(s) if s.starts_with("GLADIUS_POINT:") => {
                let pt: Value = serde_json::from_str(&s["GLADIUS_POINT:".len()..])
                    .map_err(|_| "click: no layout point".to_string())?;
                let x = pt.get("x").and_then(|n| n.as_f64()).unwrap_or(0.0);
                let y = pt.get("y").and_then(|n| n.as_f64()).unwrap_or(0.0);
                let h0 = pt
                    .get("h0")
                    .and_then(|n| n.as_str())
                    .unwrap_or("")
                    .to_string();
                let nav = pt.get("nav").and_then(|n| n.as_bool()).unwrap_or(true);
                let nav = nav
                    || match oid.as_deref() {
                        Some(object_id) => browser.has_click_listener(None, object_id).await,
                        None => false,
                    };
                let st = click_dispatch(
                    browser,
                    x,
                    y,
                    &h0,
                    hover_first,
                    button,
                    click_count,
                    false,
                    nav,
                    modifiers,
                )
                .await?;
                click_settle(browser, &st).await;
                Ok(click_ok(browser).await)
            }
            Some("GLADIUS_NOTFOUND") => Err(stale_gone("click", element, &id)),
            Some("GLADIUS_DISABLED") => Err(ToolErr::typed(
                format!("click: {at_id} is disabled"),
                json!({"code": ToolCode::NotActionable.as_str(), "reason": ToolReason::Disabled.as_str(), "tool": "click", "ref": at_id}),
            )),
            Some("GLADIUS_OCCLUDED") => Err(ToolErr::typed(
                format!("click: {at_id} is occluded by another element (no click dispatched)"),
                json!({"code": ToolCode::NotActionable.as_str(), "reason": ToolReason::Occluded.as_str(), "tool": "click", "ref": at_id}),
            )),
            _ => Err(ToolErr::typed(
                format!("click: {at_id} not visible or not clickable"),
                json!({"code": ToolCode::NotActionable.as_str(), "reason": ToolReason::Hidden.as_str(), "tool": "click", "ref": at_id}),
            )),
        };
    }
    let sel = serde_json::to_string(element).map_err(|e| e.to_string())?;
    {
        let deadline = std::time::Instant::now()
            + std::time::Duration::from_millis(derive_submit_cap_ms(browser).await);
        loop {
            let remaining = deadline.saturating_duration_since(std::time::Instant::now());
            let probe = format!("(!!document.querySelector({sel}))");
            if let Ok(Ok(Value::Bool(true))) =
                tokio::time::timeout(remaining, browser.eval(&probe)).await
            {
                break;
            }
            if std::time::Instant::now() >= deadline {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(derive_poll_ms(
                browser.measured_rtt_ms().await,
                remaining.as_millis() as u64,
            )))
            .await;
        }
    }
    let expr = click_preflight_sel(&sel);
    let v = browser.eval(&expr).await?;
    match v.as_str() {
        Some(s) if s.starts_with("GLADIUS_FALLBACK:") => {
            click_settle(browser, &s["GLADIUS_FALLBACK:".len()..]).await;
            Ok(click_ok(browser).await)
        }
        Some("GLADIUS_FALLBACK") => {
            click_settle(browser, "").await;
            Ok(click_ok(browser).await)
        }
        Some(s) if s.starts_with("GLADIUS_POINT:") => {
            let pt: Value = serde_json::from_str(&s["GLADIUS_POINT:".len()..])
                .map_err(|_| "click: no layout point".to_string())?;
            let x = pt.get("x").and_then(|n| n.as_f64()).unwrap_or(0.0);
            let y = pt.get("y").and_then(|n| n.as_f64()).unwrap_or(0.0);
            let h0 = pt
                .get("h0")
                .and_then(|n| n.as_str())
                .unwrap_or("")
                .to_string();
            let nav = pt.get("nav").and_then(|n| n.as_bool()).unwrap_or(true);
            let st = click_dispatch(
                browser,
                x,
                y,
                &h0,
                hover_first,
                button,
                click_count,
                false,
                nav,
                modifiers,
            )
            .await?;
            click_settle(browser, &st).await;
            Ok(click_ok(browser).await)
        }
        Some("GLADIUS_NOTFOUND") => {
            if closed_shadow_hit(browser, element).await {
                return Err(shadow_closed("click", element));
            }
            Err(ToolErr::typed(
                format!("click: element not found: {element}"),
                json!({"code": ToolCode::InvalidTarget.as_str(), "reason": ToolReason::NotFound.as_str(), "tool": "click", "element": element}),
            ))
        }
        Some("GLADIUS_DISABLED") => Err(ToolErr::typed(
            format!("click: element is disabled: {element}"),
            json!({"code": ToolCode::NotActionable.as_str(), "reason": ToolReason::Disabled.as_str(), "tool": "click", "element": element}),
        )),
        Some("GLADIUS_OCCLUDED") => Err(ToolErr::typed(
            format!(
                "click: element is occluded by another element (no click dispatched): {element}"
            ),
            json!({"code": ToolCode::NotActionable.as_str(), "reason": ToolReason::Occluded.as_str(), "tool": "click", "element": element}),
        )),
        _ => Err(ToolErr::typed(
            format!("click: element not visible or not clickable: {element}"),
            json!({"code": ToolCode::NotActionable.as_str(), "reason": ToolReason::Hidden.as_str(), "tool": "click", "element": element}),
        )),
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "click dispatch fields are the validated wire arguments plus the AX hit; a params struct would hide that contract"
)]
async fn ax_click(
    browser: &Browser,
    element: &str,
    hit: &AxHit,
    fid: Option<&str>,
    hover_first: bool,
    button: &str,
    click_count: i64,
    modifiers: u32,
) -> Result<Value, ToolErr> {
    let oid = ax_object(browser, "click", element, hit).await?;
    let v = call_on_object_in(
        browser,
        hit.session.as_deref(),
        &oid,
        click_preflight_fn(),
        vec![],
    )
    .await?;
    let (x, y, h0, nav) = match v.as_str() {
        Some(s) if s.starts_with("GLADIUS_FALLBACK:") => {
            click_settle(browser, &s["GLADIUS_FALLBACK:".len()..]).await;
            return Ok(with_resolved(click_ok(browser).await, element, hit));
        }
        Some("GLADIUS_FALLBACK") => {
            click_settle(browser, "").await;
            return Ok(with_resolved(click_ok(browser).await, element, hit));
        }
        Some(s) if s.starts_with("GLADIUS_POINT:") => {
            let pt: Value = serde_json::from_str(&s["GLADIUS_POINT:".len()..])
                .map_err(|_| "click: no layout point".to_string())?;
            let x = pt.get("x").and_then(|n| n.as_f64()).unwrap_or(0.0);
            let y = pt.get("y").and_then(|n| n.as_f64()).unwrap_or(0.0);
            let h0 = pt
                .get("h0")
                .and_then(|n| n.as_str())
                .unwrap_or("")
                .to_string();
            let nav = pt.get("nav").and_then(|n| n.as_bool()).unwrap_or(true);
            let nav = nav || browser.has_click_listener(hit.session.as_deref(), &oid).await;
            (x, y, h0, nav)
        }
        other => {
            return Err(ax_status_err("click", element, hit, other).unwrap_or_else(|| {
                ToolErr::typed(
                    format!("click: element not visible or not clickable: {element}"),
                    json!({"code": ToolCode::NotActionable.as_str(), "reason": ToolReason::Hidden.as_str(),
                           "tool": "click", "element": element, "ref": hit.at, "role": hit.role, "name": hit.name}),
                )
            }))
        }
    };
    let (x, y, h0, nav) = match fid {
        Some(f) => {
            let (mx, my) = frame_owner_hit_ok(browser, "click", element, f, x, y).await?;
            let h0 = browser
                .eval("window.location.href")
                .await
                .ok()
                .and_then(|v| v.as_str().map(|s| s.to_string()))
                .unwrap_or_default();
            (mx, my, h0, nav)
        }
        None => (x, y, h0, nav),
    };
    let st = click_dispatch(
        browser,
        x,
        y,
        &h0,
        hover_first,
        button,
        click_count,
        hit.session.is_some(),
        nav,
        modifiers,
    )
    .await?;
    click_settle(browser, &st).await;
    Ok(with_resolved(click_ok(browser).await, element, hit))
}

async fn ax_hover(
    browser: &Browser,
    element: &str,
    hit: &AxHit,
    fid: Option<&str>,
) -> Result<Value, ToolErr> {
    let oid = ax_object(browser, "hover", element, hit).await?;
    let v = call_on_object_in(
        browser,
        hit.session.as_deref(),
        &oid,
        hover_preflight_fn(),
        vec![],
    )
    .await?;
    let point = v
        .as_str()
        .filter(|s| s.starts_with('{'))
        .and_then(|s| serde_json::from_str::<Value>(s).ok())
        .filter(|p| p.get("x").is_some() && p.get("y").is_some());
    let Some(point) = point else {
        return Err(ax_status_err("hover", element, hit, v.as_str()).unwrap_or_else(|| {
            ToolErr::typed(
                format!("hover: element not visible or not hoverable: {element}"),
                json!({"code": ToolCode::NotActionable.as_str(), "reason": ToolReason::Hidden.as_str(),
                       "tool": "hover", "element": element, "ref": hit.at, "role": hit.role, "name": hit.name}),
            )
        }));
    };
    let lx = point.get("x").and_then(|n| n.as_f64()).unwrap_or(0.0);
    let ly = point.get("y").and_then(|n| n.as_f64()).unwrap_or(0.0);
    let (mx, my) = match fid {
        Some(f) => frame_owner_hit_ok(browser, "hover", element, f, lx, ly).await?,
        None => (lx, ly),
    };
    browser.mouse_move(mx, my).await?;
    Ok(with_resolved(
        ok_text(json!({"ok": true}).to_string()),
        element,
        hit,
    ))
}

async fn insert_type_text(browser: &Browser, text: &str, slowly: bool) -> Result<(), String> {
    if !slowly {
        return browser.insert_text(text).await;
    }
    for c in text.chars() {
        let mapped = if c == '\n' || c == '\r' {
            key_map("Enter")
        } else {
            key_map(&c.to_string())
        };
        let Some((k, code, vk, text_frag)) = mapped else {
            browser.insert_text(&c.to_string()).await?;
            continue;
        };
        let mut down = serde_json::Map::new();
        down.insert("type".to_string(), json!("keyDown"));
        down.insert("key".to_string(), json!(k));
        if !code.is_empty() {
            down.insert("code".to_string(), json!(code));
        }
        if vk != 0 {
            down.insert("windowsVirtualKeyCode".to_string(), json!(vk));
            down.insert("nativeVirtualKeyCode".to_string(), json!(vk));
        }
        if let Some(t) = text_frag {
            down.insert("text".to_string(), json!(t));
        }
        browser
            .command("Input.dispatchKeyEvent", Value::Object(down), true)
            .await?;
        let mut up = serde_json::Map::new();
        up.insert("type".to_string(), json!("keyUp"));
        up.insert("key".to_string(), json!(k));
        if !code.is_empty() {
            up.insert("code".to_string(), json!(code));
        }
        if vk != 0 {
            up.insert("windowsVirtualKeyCode".to_string(), json!(vk));
            up.insert("nativeVirtualKeyCode".to_string(), json!(vk));
        }
        browser
            .command("Input.dispatchKeyEvent", Value::Object(up), true)
            .await?;
    }
    Ok(())
}

async fn ax_type(
    browser: &Browser,
    element: &str,
    hit: &AxHit,
    text: &str,
    submit: bool,
    slowly: bool,
) -> Result<Value, ToolErr> {
    let oid = ax_object(browser, "type", element, hit).await?;
    let v = call_on_object_in(
        browser,
        hit.session.as_deref(),
        &oid,
        type_preflight_fn(),
        vec![],
    )
    .await?;
    if v.as_str() != Some("GLADIUS_READY") {
        return Err(ax_status_err("type", element, hit, v.as_str()).unwrap_or_else(|| {
            ToolErr::typed(
                format!("type: element not found: {element}"),
                json!({"code": ToolCode::InvalidTarget.as_str(), "reason": ToolReason::NotFound.as_str(),
                       "tool": "type", "element": element, "ref": hit.at, "role": hit.role, "name": hit.name}),
            )
        }));
    }
    insert_type_text(browser, text, slowly).await.map_err(|e| {
        type_not_editable(
            "type",
            &format!("insertText failed: {e}"),
            &hit.ctx("type", element),
        )
    })?;
    let value_length = call_on_object(browser, &oid, VALUE_LEN_FN, vec![])
        .await
        .ok()
        .and_then(|v| v.as_u64());
    if submit {
        submit_enter(browser).await?;
    }
    Ok(with_resolved(type_reply(text, value_length), element, hit))
}

async fn ax_upload(
    browser: &Browser,
    element: &str,
    hit: &AxHit,
    paths: &[String],
) -> Result<Value, ToolErr> {
    let oid = ax_object(browser, "upload", element, hit).await?;
    let probe = r#"function() { const el = this; if (!el || !el.isConnected) return 'GLADIUS_NOTFOUND'; if (el.disabled) return 'GLADIUS_DISABLED'; if (el.tagName !== 'INPUT' || (el.type || '').toLowerCase() !== 'file') return 'GLADIUS_NOTFILE'; return 'GLADIUS_OK'; }"#;
    let v = call_on_object_in(browser, hit.session.as_deref(), &oid, probe, vec![]).await?;
    if v.as_str() != Some("GLADIUS_OK") {
        return Err(ax_status_err("upload", element, hit, v.as_str()).unwrap_or_else(|| {
            ToolErr::typed(
                format!("upload: element not found: {element}"),
                json!({"code": ToolCode::InvalidTarget.as_str(), "reason": ToolReason::NotFound.as_str(),
                       "tool": "upload", "element": element, "ref": hit.at, "role": hit.role, "name": hit.name}),
            )
        }));
    }
    browser
        .command(
            "DOM.setFileInputFiles",
            json!({"backendNodeId": hit.backend, "files": paths}),
            true,
        )
        .await
        .map_err(|e| format!("upload: {e}"))?;
    Ok(with_resolved(
        ok_text(json!({"ok": true, "files": paths.len()}).to_string()),
        element,
        hit,
    ))
}

async fn ax_select(
    browser: &Browser,
    element: &str,
    hit: &AxHit,
    value: Option<&str>,
    text: Option<&str>,
) -> Result<Value, ToolErr> {
    let val_lit = match value {
        Some(s) => serde_json::to_string(s).map_err(|e| e.to_string())?,
        None => "null".to_string(),
    };
    let txt_lit = match text {
        Some(s) => serde_json::to_string(s).map_err(|e| e.to_string())?,
        None => "null".to_string(),
    };
    let oid = ax_object(browser, "select", element, hit).await?;
    let v = call_on_object_in(
        browser,
        hit.session.as_deref(),
        &oid,
        &select_preflight_fn(&val_lit, &txt_lit),
        vec![],
    )
    .await?;
    match v.as_str() {
        Some("GLADIUS_OK") => Ok(with_resolved(
            ok_text(json!({"ok": true}).to_string()),
            element,
            hit,
        )),
        Some("GLADIUS_NOOPT") => {
            let want = value.or(text).unwrap_or("");
            Err(ToolErr::typed(
                format!("select: option not found: {want}"),
                json!({"code": ToolCode::OptionNotFound.as_str(), "reason": ToolReason::NoMatch.as_str(),
                       "tool": "select", "want": want, "element": element}),
            ))
        }
        other => Err(ax_status_err("select", element, hit, other).unwrap_or_else(|| {
            ToolErr::typed(
                format!("select: element not found: {element}"),
                json!({"code": ToolCode::InvalidTarget.as_str(), "reason": ToolReason::NotFound.as_str(),
                       "tool": "select", "element": element, "ref": hit.at, "role": hit.role, "name": hit.name}),
            )
        })),
    }
}

async fn tool_click_frame(
    browser: &Browser,
    element: &str,
    fid: &str,
    hover_first: bool,
    button: &str,
    click_count: i64,
    modifiers: u32,
) -> Result<Value, ToolErr> {
    let sel = serde_json::to_string(element).map_err(|e| e.to_string())?;
    {
        let deadline = std::time::Instant::now()
            + std::time::Duration::from_millis(derive_submit_cap_ms(browser).await);
        loop {
            let remaining = deadline.saturating_duration_since(std::time::Instant::now());
            let probe = format!("(!!document.querySelector({sel}))");
            if let Ok(Ok(Value::Bool(true))) =
                tokio::time::timeout(remaining, frame_realm_eval(browser, "click", fid, &probe))
                    .await
            {
                break;
            }
            if std::time::Instant::now() >= deadline {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(derive_poll_ms(
                browser.measured_rtt_ms().await,
                remaining.as_millis() as u64,
            )))
            .await;
        }
    }
    let expr = click_preflight_sel(&sel);
    let v = frame_realm_eval(browser, "click", fid, &expr).await?;
    match v.as_str() {
        Some(s) if s.starts_with("GLADIUS_FALLBACK:") => {
            click_settle(browser, "").await;
            Ok(click_ok(browser).await)
        }
        Some("GLADIUS_FALLBACK") => {
            click_settle(browser, "").await;
            Ok(click_ok(browser).await)
        }
        Some(s) if s.starts_with("GLADIUS_POINT:") => {
            let pt: Value = serde_json::from_str(&s["GLADIUS_POINT:".len()..])
                .map_err(|_| "click: no layout point".to_string())?;
            let lx = pt.get("x").and_then(|n| n.as_f64()).unwrap_or(0.0);
            let ly = pt.get("y").and_then(|n| n.as_f64()).unwrap_or(0.0);
            let nav = pt.get("nav").and_then(|n| n.as_bool()).unwrap_or(true);
            let h0 = browser
                .eval("window.location.href")
                .await
                .ok()
                .and_then(|v| v.as_str().map(|s| s.to_string()))
                .unwrap_or_default();
            let (mx, my) = frame_owner_hit_ok(browser, "click", element, fid, lx, ly).await?;
            let cross = browser.oop_session_for_frame(fid).await.is_some();
            let st = click_dispatch(
                browser,
                mx,
                my,
                &h0,
                hover_first,
                button,
                click_count,
                cross,
                nav,
                modifiers,
            )
            .await?;
            click_settle(browser, &st).await;
            Ok(click_ok(browser).await)
        }
        Some("GLADIUS_NOTFOUND") => Err(ToolErr::typed(
            format!("click: element not found: {element}"),
            json!({"code": ToolCode::InvalidTarget.as_str(), "reason": ToolReason::NotFound.as_str(), "tool": "click", "element": element, "frame": fid}),
        )),
        Some("GLADIUS_DISABLED") => Err(ToolErr::typed(
            format!("click: element is disabled: {element}"),
            json!({"code": ToolCode::NotActionable.as_str(), "reason": ToolReason::Disabled.as_str(), "tool": "click", "element": element, "frame": fid}),
        )),
        Some("GLADIUS_OCCLUDED") => Err(ToolErr::typed(
            format!(
                "click: element is occluded by another element (no click dispatched): {element}"
            ),
            json!({"code": ToolCode::NotActionable.as_str(), "reason": ToolReason::Occluded.as_str(), "tool": "click", "element": element, "frame": fid}),
        )),
        _ => Err(ToolErr::typed(
            format!("click: element not visible or not clickable: {element}"),
            json!({"code": ToolCode::NotActionable.as_str(), "reason": ToolReason::Hidden.as_str(), "tool": "click", "element": element, "frame": fid}),
        )),
    }
}

fn drag_preflight_fn() -> &'static str {
    r#"function() { const el = this; if (!el || !el.isConnected) return 'GLADIUS_NOTFOUND'; const cs = getComputedStyle(el); if (cs.display === 'none' || cs.visibility === 'hidden' || cs.visibility === 'collapse') return 'GLADIUS_HIDDEN'; if (el.disabled) return 'GLADIUS_DISABLED'; const r = el.getBoundingClientRect(); if (!r || r.width === 0 || r.height === 0) return 'GLADIUS_HIDDEN'; const cx = r.left + r.width / 2, cy = r.top + r.height / 2; if (cx < 0 || cy < 0 || cx > window.innerWidth || cy > window.innerHeight) return 'GLADIUS_OFFSCREEN'; let hit = null; try { const root = el.getRootNode ? el.getRootNode() : document; hit = (root.elementFromPoint || document.elementFromPoint).call(root, cx, cy); } catch (e) { return 'GLADIUS_OCCLUDED'; } if (!hit || (hit !== el && !el.contains(hit))) return 'GLADIUS_OCCLUDED'; return 'GLADIUS_POINT:' + JSON.stringify({x: cx, y: cy}); }"#
}

fn drag_preflight_sel(sel: &str) -> String {
    format!(
        "(() => {{ const el = document.querySelector({sel}); if (!el) return 'GLADIUS_NOTFOUND'; const cs = getComputedStyle(el); if (cs.display === 'none' || cs.visibility === 'hidden' || cs.visibility === 'collapse') return 'GLADIUS_HIDDEN'; if (el.disabled) return 'GLADIUS_DISABLED'; const r = el.getBoundingClientRect(); if (!r || r.width === 0 || r.height === 0) return 'GLADIUS_HIDDEN'; const cx = r.left + r.width / 2, cy = r.top + r.height / 2; if (cx < 0 || cy < 0 || cx > window.innerWidth || cy > window.innerHeight) return 'GLADIUS_OFFSCREEN'; let hit = null; try {{ hit = document.elementFromPoint(cx, cy); }} catch (e) {{ return 'GLADIUS_OCCLUDED'; }} if (!hit || (hit !== el && !el.contains(hit))) return 'GLADIUS_OCCLUDED'; return 'GLADIUS_POINT:' + JSON.stringify({{x: cx, y: cy}}); }})()"
    )
}

fn preflight_point(v: &Value, tool: &str, element: &str) -> Result<(f64, f64), ToolErr> {
    match v.as_str() {
        Some(s) if s.starts_with("GLADIUS_POINT:") => {
            let pt: Value = serde_json::from_str(&s["GLADIUS_POINT:".len()..])
                .map_err(|_| ToolErr::fallback(format!("{tool}: no layout point")))?;
            Ok((
                pt.get("x").and_then(|n| n.as_f64()).unwrap_or(0.0),
                pt.get("y").and_then(|n| n.as_f64()).unwrap_or(0.0),
            ))
        }
        Some(s) if s.starts_with("GLADIUS_FALLBACK") => Err(ToolErr::typed(
            format!("{tool}: element has no pointer box (a native <option> cannot be dragged): {element}"),
            json!({"code": ToolCode::NotActionable.as_str(), "reason": ToolReason::Hidden.as_str(), "tool": tool, "element": element}),
        )),
        Some("GLADIUS_NOTFOUND") => Err(ToolErr::typed(
            format!("{tool}: element not found: {element}"),
            json!({"code": ToolCode::InvalidTarget.as_str(), "reason": ToolReason::NotFound.as_str(), "tool": tool, "element": element}),
        )),
        Some("GLADIUS_DISABLED") => Err(ToolErr::typed(
            format!("{tool}: element is disabled: {element}"),
            json!({"code": ToolCode::NotActionable.as_str(), "reason": ToolReason::Disabled.as_str(), "tool": tool, "element": element}),
        )),
        Some("GLADIUS_OCCLUDED") => Err(ToolErr::typed(
            format!("{tool}: element is occluded by another element (no {tool} dispatched): {element}"),
            json!({"code": ToolCode::NotActionable.as_str(), "reason": ToolReason::Occluded.as_str(), "tool": tool, "element": element}),
        )),
        Some("GLADIUS_OFFSCREEN") => Err(ToolErr::typed(
            format!("{tool}: element is not inside the viewport; scroll it into view first (browser_wheel, or evaluate scrollIntoView) - a drag never scrolls, because scrolling one endpoint moves the other: {element}"),
            json!({"code": ToolCode::NotActionable.as_str(), "reason": ToolReason::Hidden.as_str(), "tool": tool, "element": element, "offscreen": true}),
        )),
        _ => Err(ToolErr::typed(
            format!("{tool}: element not visible or not actionable: {element}"),
            json!({"code": ToolCode::NotActionable.as_str(), "reason": ToolReason::Hidden.as_str(), "tool": tool, "element": element}),
        )),
    }
}

async fn drag_point(
    browser: &Browser,
    tool: &str,
    element: &str,
    fid: Option<&str>,
) -> Result<(f64, f64), ToolErr> {
    if let Some(sel) = ax_sel_parse(tool, element)? {
        let hit = ax_resolve(browser, tool, &sel, element, fid).await?;
        let oid = ax_object(browser, tool, element, &hit).await?;
        let v = call_on_object_in(
            browser,
            hit.session.as_deref(),
            &oid,
            drag_preflight_fn(),
            vec![],
        )
        .await?;
        let (lx, ly) = preflight_point(&v, tool, element)?;
        return match fid {
            Some(f) => frame_owner_hit_ok(browser, tool, element, f, lx, ly).await,
            None => Ok((lx, ly)),
        };
    }
    if let Some(f) = fid {
        if parse_ref(element).is_some() {
            return Err(ref_in_frame(tool, element, f));
        }
        let sel = serde_json::to_string(element).map_err(|e| ToolErr::fallback(e.to_string()))?;
        let v = frame_realm_eval(browser, tool, f, &drag_preflight_sel(&sel)).await?;
        let (lx, ly) = preflight_point(&v, tool, element)?;
        return frame_owner_hit_ok(browser, tool, element, f, lx, ly).await;
    }
    if let Some(id) = parse_ref(element) {
        let _at = guard_ref(browser, tool, element, &id).await?;
        let session = browser.ref_session(&id).await;
        let v = match resolve_ref_object(browser, tool, &id).await? {
            Some(oid) => {
                call_on_object_in(
                    browser,
                    session.as_deref(),
                    &oid,
                    drag_preflight_fn(),
                    vec![],
                )
                .await?
            }
            None => {
                let (expr, _) = click_preflight_ref(&id);
                browser.eval(&expr).await?
            }
        };
        return preflight_point(&v, tool, element);
    }
    let sel = serde_json::to_string(element).map_err(|e| ToolErr::fallback(e.to_string()))?;
    let v = browser.eval(&drag_preflight_sel(&sel)).await?;
    preflight_point(&v, tool, element)
}

async fn point_in_viewport(
    browser: &Browser,
    tool: &str,
    arg: &str,
    x: f64,
    y: f64,
) -> Result<(), ToolErr> {
    let (w, h, _) = browser.viewport_readback().await.map_err(ToolErr::from)?;
    if x >= 0.0 && y >= 0.0 && x <= w as f64 && y <= h as f64 {
        return Ok(());
    }
    Err(ToolErr::typed(
        format!("{tool}: '{arg}' ({x}, {y}) is outside the {w}x{h} viewport; a pointer event there lands on nothing"),
        json!({"code": ToolCode::InvalidArgs.as_str(), "reason": ToolReason::BadValue.as_str(),
               "tool": tool, "arg": arg, "viewport": {"width": w, "height": h}}),
    ))
}

async fn scroll_offsets(browser: &Browser) -> Option<(f64, f64)> {
    let v = browser
        .eval("[window.scrollX, window.scrollY]")
        .await
        .ok()?;
    Some((
        v.get(0).and_then(|x| x.as_f64()).unwrap_or(0.0),
        v.get(1).and_then(|x| x.as_f64()).unwrap_or(0.0),
    ))
}

async fn tool_wheel(
    browser: &Browser,
    dx: f64,
    dy: f64,
    point: Option<(f64, f64)>,
) -> Result<Value, ToolErr> {
    let (x, y) = match point {
        Some(p) => p,
        None => {
            let (w, h, _) = browser.viewport_readback().await.map_err(ToolErr::from)?;
            (w as f64 / 2.0, h as f64 / 2.0)
        }
    };
    if point.is_some() {
        point_in_viewport(browser, "wheel", "x/y", x, y).await?;
    }
    let before = scroll_offsets(browser).await.unwrap_or((0.0, 0.0));
    browser
        .mouse_wheel(x, y, dx, dy)
        .await
        .map_err(ToolErr::from)?;
    let rtt = browser.measured_rtt_ms().await;
    let settle_cap_ms = (rtt * 24).clamp(300, 10_000);
    let deadline = std::time::Instant::now() + std::time::Duration::from_millis(settle_cap_ms);
    let mut last = before;
    let mut stable = 0u32;
    let mut moved_seen = false;
    loop {
        let remain0 = deadline.saturating_duration_since(std::time::Instant::now());
        let poll0 = derive_poll_ms(rtt, remain0.as_millis() as u64);
        tokio::time::sleep(remain0.min(std::time::Duration::from_millis(poll0))).await;
        let cur = scroll_offsets(browser).await.unwrap_or(last);
        if cur != before {
            moved_seen = true;
        }
        if cur == last {
            stable += 1;
            if stable >= 2 && moved_seen {
                break;
            }
        } else {
            stable = 0;
        }
        last = cur;
        if std::time::Instant::now() >= deadline {
            break;
        }
    }
    let after = last;
    Ok(ok_text(
        json!({
            "ok": true,
            "moved": after != before,
            "scroll": {"x": after.0, "y": after.1},
            "at": {"x": x, "y": y},
            "deltaX": dx,
            "deltaY": dy,
            "settleCapMs": settle_cap_ms,
        })
        .to_string(),
    ))
}

static EVIDENCE_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

fn write_evidence(dir: &std::path::Path, name: &str, bytes: &[u8]) -> Value {
    let path = dir.join(name);
    match std::fs::write(&path, bytes) {
        Ok(()) => json!({"path": path.to_string_lossy(), "bytes": bytes.len()}),
        Err(e) => json!({"path": Value::Null, "bytes": 0, "error": e.to_string()}),
    }
}

async fn step_evidence(browser: &Browser, field: &str) -> Value {
    let dir = std::env::temp_dir().join("hand-evidence");
    let _ = std::fs::create_dir_all(&dir);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let seq = EVIDENCE_SEQ.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    let safe: String = field
        .chars()
        .take(derived_misc_take())
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
        .collect();
    let stamp = format!("{nanos}-{seq}-{safe}");
    let shot = crate::capture::capture(browser, &crate::capture::Options::default())
        .await
        .map(|c| c.bytes)
        .unwrap_or_default();
    let console = browser
        .console_get(100, None)
        .await
        .to_string()
        .into_bytes();
    let network = browser
        .network_get(None, 100)
        .await
        .to_string()
        .into_bytes();
    json!({
        "screenshot": write_evidence(&dir, &format!("{stamp}-shot.png"), &shot),
        "console": write_evidence(&dir, &format!("{stamp}-console.log"), &console),
        "network": write_evidence(&dir, &format!("{stamp}-network.log"), &network),
    })
}

#[derive(Clone)]
struct RunStep {
    tool: String,
    ms: i64,
    budget_ms: i64,
    reply: Value,
    timed_out: bool,
}

fn derive_max_run_steps() -> usize {
    (token_char_budget() / 512).clamp(64, 2048)
}

/// K28/C22 default per-step budget from the measured RTT EMA.
fn derive_run_step_default_ms(rtt_ms: u64) -> u64 {
    (rtt_ms * 24).max(5_000)
}

#[derive(Debug, PartialEq, Eq)]
enum StepAssertion {
    NotAssertion,
    Passed,
    Failed,
}

fn assertion_outcome(tool: &str, evidence: &Value) -> StepAssertion {
    if tool != "assert" {
        return StepAssertion::NotAssertion;
    }
    match evidence.get("verdict") {
        Some(Value::Bool(true)) => StepAssertion::Passed,
        Some(Value::Bool(false)) => StepAssertion::Failed,
        Some(Value::String(s)) if s == "pass" => StepAssertion::Passed,
        Some(Value::String(s)) if s == "fail" => StepAssertion::Failed,
        _ => StepAssertion::NotAssertion,
    }
}

fn step_failed(reply: &Value, timed_out: bool, tool: &str) -> bool {
    if timed_out {
        return true;
    }
    if reply
        .get("isError")
        .and_then(|v| v.as_bool())
        .unwrap_or(false)
    {
        return true;
    }
    match reply.get("structuredContent") {
        Some(evidence) => assertion_outcome(tool, evidence) == StepAssertion::Failed,
        None => false,
    }
}

fn run_account(ran: &[RunStep], requested: usize, total_ms: i64) -> Value {
    let mut results = Vec::with_capacity(ran.len());
    let mut failed = 0usize;
    let mut passed = 0usize;
    let mut assertion_failed = 0usize;
    for (i, s) in ran.iter().enumerate() {
        let entry = if s.timed_out {
            failed += 1;
            json!({"index": i + 1, "tool": s.tool, "status": "error", "ms": s.ms, "budgetMs": s.budget_ms,
                   "error": {"code": ToolCode::Timeout.as_str(),
                             "reason": ToolReason::StepBudgetExceeded.as_str(),
                             "tool": s.tool}})
        } else {
            let is_error = s
                .reply
                .get("isError")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            let evidence = s
                .reply
                .get("structuredContent")
                .cloned()
                .unwrap_or(Value::Null);
            if is_error {
                failed += 1;
                json!({"index": i + 1, "tool": s.tool, "status": "error", "ms": s.ms, "budgetMs": s.budget_ms, "error": evidence})
            } else {
                match assertion_outcome(&s.tool, &evidence) {
                    StepAssertion::Failed => {
                        failed += 1;
                        assertion_failed += 1;
                        json!({"index": i + 1, "tool": s.tool, "status": "assert_failed", "ms": s.ms, "budgetMs": s.budget_ms, "result": evidence})
                    }
                    StepAssertion::Passed => {
                        passed += 1;
                        json!({"index": i + 1, "tool": s.tool, "status": "ok", "ms": s.ms, "budgetMs": s.budget_ms, "result": evidence})
                    }
                    StepAssertion::NotAssertion => {
                        json!({"index": i + 1, "tool": s.tool, "status": "ok", "ms": s.ms, "budgetMs": s.budget_ms, "result": evidence})
                    }
                }
            }
        };
        results.push(entry);
    }
    let ok = failed == 0 && results.len() == requested;
    json!({"ok": ok, "steps": results, "failed": failed,
           "assertions": {"passed": passed, "failed": assertion_failed},
           "ms": total_ms})
}

#[cfg(test)]
fn collect_steps(canned: &[RunStep], continue_on_error: bool) -> Vec<RunStep> {
    let mut ran = Vec::with_capacity(canned.len());
    for s in canned {
        let stop = step_failed(&s.reply, s.timed_out, &s.tool) && !continue_on_error;
        ran.push(s.clone());
        if stop {
            break;
        }
    }
    ran
}

const STEP_BUDGET_KEYS: &[&str] = &["timeoutMs", "waitForStable", "ms"];

fn effective_step_budget_ms(requested: u64, _tool: &str, args: &Value) -> u64 {
    let own = STEP_BUDGET_KEYS
        .iter()
        .filter_map(|key| args.get(*key).and_then(Value::as_u64))
        .max()
        .unwrap_or(0);
    requested.max(own)
}

async fn tool_run(browser: &Browser, args: &Value) -> Result<Value, ToolErr> {
    check_unknown(
        "run",
        args,
        &[
            "steps",
            "continueOnError",
            "timeoutMs",
            "result_mode",
            "out",
        ],
    )?;
    let result_mode = match args.get("result_mode") {
        None => "full",
        Some(v) => match v.as_str() {
            Some(m @ ("full" | "summary")) => m,
            _ => {
                return Err(ToolErr::typed(
                    "run: 'result_mode' must be 'full' or 'summary'".to_string(),
                    json!({"code": ToolCode::InvalidArgs.as_str(), "reason": ToolReason::BadValue.as_str(), "tool": "run", "arg": "result_mode"}),
                ))
            }
        },
    };
    let out_path: Option<String> = match args.get("out") {
        None => None,
        Some(v) => match v.as_str() {
            Some(s) => Some(s.to_string()),
            None => {
                return Err(ToolErr::typed(
                    "run: 'out' must be a string path".to_string(),
                    json!({"code": ToolCode::InvalidArgs.as_str(), "reason": ToolReason::BadValue.as_str(), "tool": "run", "arg": "out"}),
                ))
            }
        },
    };
    let max_steps = derive_max_run_steps();
    let steps = match args.get("steps").and_then(|v| v.as_array()) {
        Some(a) if !a.is_empty() && a.len() <= max_steps => a,
        _ => {
            return Err(ToolErr::typed(
                format!("run: 'steps' must hold 1 to {max_steps} steps (the admitted maximum derives from the measured payload/RTT budget)"),
                json!({"code": ToolCode::InvalidArgs.as_str(), "reason": ToolReason::BadValue.as_str(), "tool": "run", "arg": "steps", "maxSteps": max_steps}),
            ))
        }
    };
    let continue_on_error = args
        .get("continueOnError")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let timeout_ms = match args.get("timeoutMs") {
        None => {
            let mut rtt = browser.measured_rtt_ms().await;
            if rtt == 0 {
                let t0 = std::time::Instant::now();
                let _ = browser.eval("1").await;
                rtt = t0.elapsed().as_millis() as u64;
            }
            derive_run_step_default_ms(rtt)
        }
        Some(v) => match v.as_u64() {
            Some(n) if n >= 1 => n,
            _ => {
                return Err(ToolErr::typed(
                    "run: 'timeoutMs' must be a positive integer (the outer tool budget bounds a stalled step)".to_string(),
                    json!({"code": ToolCode::InvalidArgs.as_str(), "reason": ToolReason::BadValue.as_str(), "tool": "run", "arg": "timeoutMs"}),
                ))
            }
        },
    };
    let started = std::time::Instant::now();
    let mut ran = Vec::with_capacity(steps.len());
    for (i, step) in steps.iter().enumerate() {
        let tool = step.get("tool").and_then(|v| v.as_str()).unwrap_or("");
        if !RUN_TOOLS.contains(&tool) {
            return Err(ToolErr::typed(
                format!(
                    "run: step {} names a tool this batch cannot dispatch: '{tool}'",
                    i + 1
                ),
                json!({"code": ToolCode::InvalidArgs.as_str(), "reason": ToolReason::UnknownTool.as_str(), "tool": "run", "step": i + 1, "arg": "tool"}),
            ));
        }
        let step_args = match step.get("args") {
            None => json!({}),
            Some(v) if v.is_object() => v.clone(),
            Some(_) => {
                return Err(ToolErr::typed(
                    format!("run: step {} 'args' must be an object", i + 1),
                    json!({"code": ToolCode::InvalidArgs.as_str(), "reason": ToolReason::BadValue.as_str(), "tool": "run", "step": i + 1, "arg": "args"}),
                ))
            }
        };
        if tool == "screenshot"
            && step_args
                .get("freeze")
                .and_then(|v| v.as_bool())
                .unwrap_or(false)
        {
            return Err(ToolErr::typed(
                "run: 'freeze' is refused in a screenshot step (a timeout would leave the page frozen); call browser_screenshot directly"
                    .to_string(),
                json!({"code": ToolCode::InvalidArgs.as_str(), "reason": ToolReason::BadValue.as_str(), "tool": "run", "step": i + 1, "arg": "freeze"}),
            ));
        }
        let begun = std::time::Instant::now();
        let step_budget_ms = effective_step_budget_ms(timeout_ms, tool, &step_args);
        let reply = tokio::time::timeout(
            std::time::Duration::from_millis(step_budget_ms),
            Box::pin(call(tool, &step_args, browser)),
        )
        .await;
        let ms = begun.elapsed().as_millis() as i64;
        let (reply_value, timed_out) = match reply {
            Ok(env) => (env, false),
            Err(_) => (Value::Null, true),
        };
        let stop = step_failed(&reply_value, timed_out, tool) && !continue_on_error;
        ran.push(RunStep {
            tool: tool.to_string(),
            ms,
            budget_ms: step_budget_ms as i64,
            reply: reply_value,
            timed_out,
        });
        if stop {
            break;
        }
    }
    let full_account = run_account(&ran, steps.len(), started.elapsed().as_millis() as i64);
    let mut reply = full_account.clone();
    if result_mode == "summary" {
        let summary_steps: Vec<Value> = full_account
            .get("steps")
            .and_then(|v| v.as_array())
            .map(|arr| {
                arr.iter()
                    .map(|entry| {
                        let payload = entry.get("result").or_else(|| entry.get("error"));
                        let status = entry.get("status").and_then(|v| v.as_str()).unwrap_or("");
                        let verdict = payload
                            .and_then(|p| p.get("verdict"))
                            .cloned()
                            .unwrap_or_else(|| match status {
                                "ok" => json!("ok"),
                                "assert_failed" => json!("fail"),
                                _ => json!("error"),
                            });
                        let keys = payload
                            .and_then(|p| p.as_object())
                            .map(|o| o.len())
                            .unwrap_or(0);
                        json!({
                            "index": entry.get("index").cloned().unwrap_or(Value::Null),
                            "tool": entry.get("tool").cloned().unwrap_or(Value::Null),
                            "status": entry.get("status").cloned().unwrap_or(Value::Null),
                            "ok": status == "ok",
                            "ms": entry.get("ms").cloned().unwrap_or(json!(0)),
                            "verdict": verdict,
                            "counts": {"keys": keys},
                            "hash": crate::clipboard::sha256(entry.to_string().as_bytes()),
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();
        reply["steps"] = json!(summary_steps);
        reply["result_mode"] = json!("summary");
    }
    if let Some(out) = &out_path {
        let dest = std::path::Path::new(out);
        if !dest.is_absolute() {
            return Err(ToolErr::typed(
                format!("run: refusing relative 'out' path (pass an absolute path): {out}"),
                json!({"code": ToolCode::InvalidArgs.as_str(), "reason": ToolReason::BadValue.as_str(), "tool": "run", "arg": "out"}),
            ));
        }
        if let Some(parent) = dest.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent).map_err(|e| {
                    ToolErr::fallback(format!("run: cannot create 'out' parent directory: {e}"))
                })?;
            }
        }
        let bytes = full_account.to_string().into_bytes();
        std::fs::write(dest, &bytes)
            .map_err(|e| ToolErr::fallback(format!("run: writing 'out' failed: {e}")))?;
        reply["out"] =
            json!({"path": out, "sha256": crate::clipboard::sha256(&bytes), "bytes": bytes.len()});
        if result_mode != "summary" {
            reply["result_mode"] = json!(result_mode);
        }
    }
    Ok(ok_text(reply.to_string()))
}

async fn form_slider(browser: &Browser, field: &str, value: &str) -> Result<(), String> {
    let want: f64 = value
        .trim()
        .parse()
        .map_err(|_| format!("slider: value {value:?} is not a number"))?;
    if !want.is_finite() {
        return Err(format!("slider: value {value:?} is not a number"));
    }
    let sel_str = match parse_ref(field) {
        Some(id) => format!("[data-gladius-ref=\"{id}\"]"),
        None => field.to_string(),
    };
    let sel = serde_json::to_string(&sel_str).map_err(|e| e.to_string())?;
    let expr = format!(
        "(() => {{ const el = document.querySelector({sel}); if (!el) return 'GLADIUS_NOTFOUND'; if (el.disabled) return 'GLADIUS_DISABLED'; if (el.tagName !== 'INPUT' || (el.type || '').toLowerCase() !== 'range') return 'GLADIUS_NOTSLIDER'; const min = el.min === '' ? 0 : Number(el.min); const max = el.max === '' ? 100 : Number(el.max); const want = {want}; if (want < min || want > max) return 'GLADIUS_RANGE:' + min + ':' + max; el.value = String(want); el.dispatchEvent(new Event('input', {{bubbles: true}})); el.dispatchEvent(new Event('change', {{bubbles: true}})); return 'GLADIUS_OK'; }})()"
    );
    match browser.eval(&expr).await?.as_str() {
        Some("GLADIUS_OK") => Ok(()),
        Some("GLADIUS_NOTFOUND") => Err(format!("slider: element not found: {field}")),
        Some("GLADIUS_DISABLED") => Err(format!("slider: element is disabled: {field}")),
        Some("GLADIUS_NOTSLIDER") => Err(format!(
            "slider: element is not an input[type=range]: {field}"
        )),
        Some(s) if s.starts_with("GLADIUS_RANGE:") => Err(format!(
            "slider: value {want} is outside the range {}",
            s["GLADIUS_RANGE:".len()..].replace(':', "..")
        )),
        other => Err(format!("slider: unexpected result {other:?} for {field}")),
    }
}

async fn tool_form(browser: &Browser, args: &Value) -> Result<Value, ToolErr> {
    check_unknown("form", args, &["fields", "submit", "timeoutMs"])?;
    let fields = match args.get("fields").and_then(|v| v.as_array()) {
        Some(a) if !a.is_empty() => a,
        _ => {
            return Err(ToolErr::typed(
                "form: 'fields' must be a non-empty array".to_string(),
                json!({"code": ToolCode::InvalidArgs.as_str(), "reason": ToolReason::MissingArg.as_str(), "tool": "form", "arg": "fields"}),
            ))
        }
    };
    let timeout = args
        .get("timeoutMs")
        .and_then(|v| v.as_u64())
        .map(std::time::Duration::from_millis);

    let mut steps: Vec<Value> = Vec::new();
    let mut all_ok = true;
    for f in fields {
        let label = f
            .get("field")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let action = f
            .get("action")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let value = f
            .get("value")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let early_error: Option<String> = if action == "radio"
            && matches!(
                value.trim().to_ascii_lowercase().as_str(),
                "false" | "0" | "no" | "off"
            ) {
            Some(
                "radio: value false asks to uncheck, which clicking cannot do \
                 (check the group's other radio instead)"
                    .to_string(),
            )
        } else {
            None
        };
        if let Some(err) = early_error {
            let evidence = Box::pin(step_evidence(browser, &label)).await;
            steps.push(json!({"field": label, "status": "error", "error": err,
                              "evidence": evidence}));
            all_ok = false;
            continue;
        }
        if action == "slider" {
            let label_c = label.clone();
            let value_c = value.clone();
            let fut = Box::pin(async move { form_slider(browser, &label_c, &value_c).await });
            let outcome = match timeout {
                Some(d) => match tokio::time::timeout(d, fut).await {
                    Ok(r) => r,
                    Err(_) => Err(format!("timeout after {}ms", d.as_millis())),
                },
                None => fut.await,
            };
            match outcome {
                Ok(()) => steps.push(json!({"field": label, "status": "ok"})),
                Err(err) => {
                    let evidence = Box::pin(step_evidence(browser, &label)).await;
                    steps.push(json!({"field": label, "status": "error", "error": err,
                                      "evidence": evidence}));
                    all_ok = false;
                }
            }
            continue;
        }
        let (tool_name, call_args) = match action.as_str() {
            "type" | "textbox" => ("type", json!({"element": label, "text": value})),
            "select" => ("select", json!({"element": label, "value": value})),
            "combobox" => ("select", json!({"element": label, "text": value})),
            "check" | "checkbox" | "click" | "radio" => ("click", json!({"element": label})),
            other => {
                let evidence = Box::pin(step_evidence(browser, &label)).await;
                steps.push(json!({"field": label, "status": "error",
                                  "error": format!("unknown action '{other}'"),
                                  "evidence": evidence}));
                all_ok = false;
                continue;
            }
        };
        let fut = Box::pin(call(tool_name, &call_args, browser));
        let resp = match timeout {
            Some(d) => match tokio::time::timeout(d, fut).await {
                Ok(r) => r,
                Err(_) => {
                    let evidence = Box::pin(step_evidence(browser, &label)).await;
                    steps.push(json!({"field": label, "status": "error",
                                      "error": format!("timeout after {}ms", d.as_millis()),
                                      "evidence": evidence}));
                    all_ok = false;
                    continue;
                }
            },
            None => fut.await,
        };
        if resp.get("isError").and_then(|v| v.as_bool()) == Some(true) {
            let err = resp
                .get("content")
                .and_then(|c| c.as_array())
                .and_then(|a| a.first())
                .and_then(|b| b.get("text"))
                .and_then(|t| t.as_str())
                .unwrap_or("action failed")
                .to_string();
            let evidence = Box::pin(step_evidence(browser, &label)).await;
            steps.push(json!({"field": label, "status": "error", "error": err,
                              "evidence": evidence}));
            all_ok = false;
        } else {
            steps.push(json!({"field": label, "status": "ok"}));
        }
    }

    let mut submitted = false;
    if let Some(sel) = args.get("submit").and_then(|v| v.as_str()) {
        let resp = Box::pin(dispatch_click(browser, &json!({"element": sel})))
            .await
            .unwrap_or_else(|e| e.envelope());
        submitted = resp.get("isError").and_then(|v| v.as_bool()) != Some(true);
    }
    let verdict = if all_ok && (args.get("submit").is_none() || submitted) {
        "pass"
    } else {
        "fail"
    };
    Ok(ok_text(
        json!({"steps": steps, "submitted": submitted, "verdict": verdict}).to_string(),
    ))
}

#[expect(
    clippy::too_many_arguments,
    reason = "drag fields are the validated wire arguments; a params struct would hide that contract"
)]
async fn tool_drag(
    browser: &Browser,
    from: Option<&str>,
    to: Option<&str>,
    from_point: Option<(f64, f64)>,
    to_point: Option<(f64, f64)>,
    steps: usize,
    frame: Option<&str>,
    data_transfer: Option<&Value>,
) -> Result<Value, ToolErr> {
    let fid = frame_id_ok("drag", frame)?;
    let from_pt = match from_point {
        Some(p) => {
            point_in_viewport(browser, "drag", "fromPoint", p.0, p.1).await?;
            p
        }
        None => drag_point(browser, "drag", from.unwrap_or(""), fid.as_deref()).await?,
    };
    let to_pt = match to_point {
        Some(p) => {
            point_in_viewport(browser, "drag", "toPoint", p.0, p.1).await?;
            p
        }
        None => drag_point(browser, "drag", to.unwrap_or(""), fid.as_deref()).await?,
    };
    let (events, drag_events, echo) = match data_transfer {
        Some(dt) => {
            let obj = dt.as_object().ok_or_else(|| {
                ToolErr::typed(
                    "drag: 'dataTransfer' must be an object of mime type -> string".to_string(),
                    json!({"code": ToolCode::InvalidArgs.as_str(), "reason": ToolReason::BadValue.as_str(), "tool": "drag", "arg": "dataTransfer"}),
                )
            })?;
            let mut items = Vec::new();
            for (k, v) in obj {
                let s = match v {
                    Value::String(s) => s.clone(),
                    Value::Number(n) => n.to_string(),
                    _ => {
                        return Err(ToolErr::typed(
                            format!("drag: dataTransfer['{k}'] must be a string"),
                            json!({"code": ToolCode::InvalidArgs.as_str(), "reason": ToolReason::BadValue.as_str(), "tool": "drag", "arg": "dataTransfer"}),
                        ))
                    }
                };
                items.push(json!({"mimeType": k, "data": s, "title": "", "baseURL": ""}));
            }
            let drag_data = json!({"items": items, "files": [], "dragOperationsMask": 1});
            let guard = browser
                .set_drag_intercept(true)
                .await
                .map_err(ToolErr::from)?;
            let dispatched = browser
                .mouse_drag_with_data(from_pt, to_pt, steps, drag_data)
                .await;
            let restore = guard.disable().await;
            let (e, d) = dispatched.map_err(ToolErr::from)?;
            restore.map_err(ToolErr::from)?;
            (e, d, dt.clone())
        }
        None => (
            browser
                .mouse_drag(from_pt, to_pt, steps)
                .await
                .map_err(ToolErr::from)?,
            0,
            Value::Null,
        ),
    };
    tokio::time::sleep(std::time::Duration::from_millis(80)).await;
    let mut out = json!({
        "ok": true,
        "from": {"x": from_pt.0, "y": from_pt.1},
        "to": {"x": to_pt.0, "y": to_pt.1},
        "events": events,
        "steps": steps,
        "dragEvents": drag_events,
    });
    if !echo.is_null() {
        out["dataTransfer"] = echo;
    }
    Ok(ok_text(out.to_string()))
}

async fn tool_drop(
    browser: &Browser,
    to: Option<&str>,
    to_point: Option<(f64, f64)>,
    frame: Option<&str>,
    data: Option<&Value>,
    paths: &[String],
    agent_max_bytes: Option<u64>,
) -> Result<Value, ToolErr> {
    let fid = frame_id_ok("drag", frame)?;
    let to_pt = match to_point {
        Some(p) => {
            point_in_viewport(browser, "drag", "toPoint", p.0, p.1).await?;
            p
        }
        None => drag_point(browser, "drag", to.unwrap_or(""), fid.as_deref()).await?,
    };
    let mut items = Vec::new();
    if let Some(dt) = data {
        let obj = dt.as_object().ok_or_else(|| {
            ToolErr::typed(
                "drag: 'data' must be an object of mime type -> string".to_string(),
                json!({"code": ToolCode::InvalidArgs.as_str(), "reason": ToolReason::BadValue.as_str(), "tool": "drag", "arg": "data"}),
            )
        })?;
        for (k, v) in obj {
            let s = match v {
                Value::String(s) => s.clone(),
                Value::Number(n) => n.to_string(),
                _ => {
                    return Err(ToolErr::typed(
                        format!("drag: data['{k}'] must be a string"),
                        json!({"code": ToolCode::InvalidArgs.as_str(), "reason": ToolReason::BadValue.as_str(), "tool": "drag", "arg": "data"}),
                    ))
                }
            };
            items.push(json!({"mimeType": k, "data": s, "title": "", "baseURL": ""}));
        }
    }
    let drop_cap = derive_file_cap_bytes(agent_max_bytes);
    let mut files = Vec::with_capacity(paths.len());
    for p in paths {
        let path = std::path::Path::new(p);
        if !path.is_file() {
            return Err(ToolErr::typed(
                format!("drop: file not found: {p}"),
                json!({"code": ToolCode::FileNotFound.as_str(), "reason": ToolReason::MissingPath.as_str(), "tool": "drag", "path": p}),
            ));
        }
        let meta = std::fs::metadata(path)
            .map_err(|e| ToolErr::fallback(format!("drop: reading '{p}' metadata failed: {e}")))?;
        if meta.len() > drop_cap {
            return Err(ToolErr::typed(
                format!(
                    "drop: file too large: {p} ({} bytes over the {drop_cap} byte cap)",
                    meta.len()
                ),
                json!({"code": ToolCode::TooLarge.as_str(), "reason": ToolReason::BadValue.as_str(), "tool": "drag", "path": p, "capBytes": drop_cap}),
            ));
        }
        files.push(json!(p));
    }
    let file_count = files.len();
    let drag_data = json!({"items": items, "files": files, "dragOperationsMask": 1});
    let guard = browser
        .set_drag_intercept(true)
        .await
        .map_err(ToolErr::from)?;
    let dispatched = browser.dispatch_drop(to_pt, drag_data).await;
    let restore = guard.disable().await;
    let drag_events = dispatched.map_err(ToolErr::from)?;
    restore.map_err(ToolErr::from)?;
    {
        let rtt = browser.measured_rtt_ms().await;
        let settle_ms = (rtt * 8).max(50);
        let deadline = std::time::Instant::now() + std::time::Duration::from_millis(settle_ms);
        while std::time::Instant::now() < deadline {
            let _ = browser.eval("document.readyState").await;
            let remain = deadline.saturating_duration_since(std::time::Instant::now());
            let poll = derive_poll_ms(rtt, remain.as_millis() as u64);
            tokio::time::sleep(remain.min(std::time::Duration::from_millis(poll))).await;
        }
    }
    let mut out = json!({
        "ok": true,
        "dropped": true,
        "from": {"x": to_pt.0, "y": to_pt.1},
        "to": {"x": to_pt.0, "y": to_pt.1},
        "events": drag_events,
        "steps": 0,
        "dragEvents": drag_events,
        "files": file_count,
    });
    if let Some(dt) = data {
        out["data"] = dt.clone();
    }
    Ok(ok_text(out.to_string()))
}

#[expect(
    clippy::too_many_arguments,
    reason = "frame click dispatch fields are the validated wire arguments; a params struct would hide that contract"
)]
async fn ref_click_frame(
    browser: &Browser,
    element: &str,
    id: &str,
    fid: &str,
    hover_first: bool,
    button: &str,
    click_count: i64,
    modifiers: u32,
) -> Result<Value, ToolErr> {
    let at_id = guard_ref(browser, "click", element, id).await?;
    let session = browser.ref_session(id).await;
    let oid = resolve_ref_object(browser, "click", id).await?;
    let v = match oid.as_deref() {
        Some(object_id) => {
            call_on_object_in(
                browser,
                session.as_deref(),
                object_id,
                click_preflight_fn(),
                vec![],
            )
            .await?
        }
        None => {
            let (expr, _) = click_preflight_ref(id);
            frame_realm_eval(browser, "click", fid, &expr).await?
        }
    };
    let (lx, ly, nav) = match v.as_str() {
        Some("GLADIUS_FALLBACK") | Some("GLADIUS_FALLBACK:") => {
            click_settle(browser, "").await;
            return Ok(click_ok(browser).await);
        }
        Some(s) if s.starts_with("GLADIUS_FALLBACK:") => {
            click_settle(browser, "").await;
            return Ok(click_ok(browser).await);
        }
        Some(s) if s.starts_with("GLADIUS_POINT:") => {
            let pt: Value = serde_json::from_str(&s["GLADIUS_POINT:".len()..])
                .map_err(|_| ToolErr::fallback("click: no layout point".to_string()))?;
            let nav = pt.get("nav").and_then(|n| n.as_bool()).unwrap_or(true);
            let nav = nav
                || match oid.as_deref() {
                    Some(object_id) => {
                        browser
                            .has_click_listener(session.as_deref(), object_id)
                            .await
                    }
                    None => false,
                };
            (
                pt.get("x").and_then(|n| n.as_f64()).unwrap_or(0.0),
                pt.get("y").and_then(|n| n.as_f64()).unwrap_or(0.0),
                nav,
            )
        }
        Some("GLADIUS_NOTFOUND") => return Err(stale_gone("click", element, id)),
        Some("GLADIUS_DISABLED") => {
            return Err(ToolErr::typed(
                format!("click: {at_id} is disabled"),
                json!({"code": ToolCode::NotActionable.as_str(), "reason": ToolReason::Disabled.as_str(), "tool": "click", "ref": at_id, "frame": fid}),
            ))
        }
        Some("GLADIUS_OCCLUDED") => {
            return Err(ToolErr::typed(
                format!("click: {at_id} is occluded by another element (no click dispatched)"),
                json!({"code": ToolCode::NotActionable.as_str(), "reason": ToolReason::Occluded.as_str(), "tool": "click", "ref": at_id, "frame": fid}),
            ))
        }
        _ => {
            return Err(ToolErr::typed(
                format!("click: {at_id} not visible or not clickable"),
                json!({"code": ToolCode::NotActionable.as_str(), "reason": ToolReason::Hidden.as_str(), "tool": "click", "ref": at_id, "frame": fid}),
            ))
        }
    };
    let (mx, my) = frame_owner_hit_ok(browser, "click", element, fid, lx, ly).await?;
    let h0 = browser
        .eval("window.location.href")
        .await
        .ok()
        .and_then(|v| v.as_str().map(|s| s.to_string()))
        .unwrap_or_default();
    let st = click_dispatch(
        browser,
        mx,
        my,
        &h0,
        hover_first,
        button,
        click_count,
        session.is_some(),
        nav,
        modifiers,
    )
    .await?;
    click_settle(browser, &st).await;
    Ok(click_ok(browser).await)
}

async fn click_settle(browser: &Browser, state: &str) {
    let st: Value = serde_json::from_str(state).unwrap_or(Value::Null);
    let h0 = st.get("h0").and_then(|v| v.as_str()).unwrap_or("");
    let h1 = st.get("h1").and_then(|v| v.as_str()).unwrap_or(h0);
    let rs = st.get("rs").and_then(|v| v.as_str()).unwrap_or("complete");
    if h1 != h0 || rs != "complete" {
        browser
            .wait_for_load(std::time::Duration::from_secs(10))
            .await;
        return;
    }
    if h0.is_empty() {
        return;
    }
    let window_ms = if st.get("nav").and_then(|v| v.as_bool()) == Some(false) {
        15
    } else {
        60
    };
    let deadline = std::time::Instant::now() + std::time::Duration::from_millis(window_ms);
    let mut reused = true;
    loop {
        if browser.last_dialog().await.is_some() {
            browser
                .wait_for_load(std::time::Duration::from_secs(10))
                .await;
            return;
        }
        if reused {
            reused = false;
        } else if let Ok(v) = browser.eval("[location.href, document.readyState]").await {
            let href = v.get(0).and_then(|x| x.as_str()).unwrap_or(h0);
            let cur = v.get(1).and_then(|x| x.as_str()).unwrap_or("complete");
            if href != h0 || cur != "complete" {
                browser
                    .wait_for_load(std::time::Duration::from_secs(10))
                    .await;
                return;
            }
        }
        if std::time::Instant::now() >= deadline {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    }
}

async fn click_ok(browser: &Browser) -> Value {
    match browser.last_dialog().await {
        Some(d) => {
            let note = if d.held {
                format!(
                    "dialog held: {} {:?} (resolve with browser_act dialog action=resolve)",
                    d.dtype, d.message
                )
            } else {
                let verb = if d.accepted { "accepted" } else { "dismissed" };
                format!(
                    "dialog auto-handled: {} {:?} ({verb}, page unblocked)",
                    d.dtype, d.message
                )
            };
            ok_text(
            json!({"ok": true, "dialog": {"type": d.dtype, "message": d.message, "url": d.url, "held": d.held},
                   "note": note})
                .to_string(),
            )
        }
        None => ok_text(json!({"ok": true}).to_string()),
    }
}

fn type_preflight_ref(id: &str) -> String {
    let rid = serde_json::to_string(id).unwrap_or_else(|_| "\"\"".to_string());
    format!(
        "((ref) => {{ const el = document.querySelector('[data-gladius-ref=\"' + ref + '\"]'); if (!el) return 'GLADIUS_NOTFOUND'; if (el.disabled) return 'GLADIUS_DISABLED'; if (el.readOnly) return 'GLADIUS_READONLY'; const cs = getComputedStyle(el); if (cs.display === 'none' || cs.visibility === 'hidden' || cs.visibility === 'collapse') return 'GLADIUS_HIDDEN'; const r = el.getBoundingClientRect(); if (!r || (r.width === 0 && r.height === 0)) return 'GLADIUS_HIDDEN'; const tag = (el.tagName || '').toUpperCase(); let kind = ''; if (tag === 'INPUT') {{ const ty = String(el.type || 'text').toLowerCase(); if (['text','search','url','tel','password','email','number'].includes(ty)) kind = 'TEXT'; else kind = 'NOTEDIT:' + ty; }} else if (tag === 'TEXTAREA') kind = 'TEXT'; else if (el.isContentEditable) kind = 'CE'; else kind = 'NOTEDIT:tag:' + tag; if (kind.startsWith('NOTEDIT:')) return 'GLADIUS_NOTEDIT:' + kind.slice(8); try {{ el.focus(); }} catch (e) {{ return 'GLADIUS_HIDDEN'; }} try {{ if (kind === 'TEXT') {{ if (typeof el.select === 'function') el.select(); else if (typeof el.setSelectionRange === 'function') el.setSelectionRange(0, el.value.length); }} else {{ const range = document.createRange(); range.selectNodeContents(el); const sel = getSelection(); sel.removeAllRanges(); sel.addRange(range); }} }} catch (e) {{ return 'GLADIUS_HIDDEN'; }} return 'GLADIUS_READY'; }})({rid})"
    )
}

fn type_preflight_sel(sel: &str) -> String {
    format!(
        "(() => {{ const el = document.querySelector({sel}); if (!el) return 'GLADIUS_NOTFOUND'; if (el.disabled) return 'GLADIUS_DISABLED'; if (el.readOnly) return 'GLADIUS_READONLY'; const cs = getComputedStyle(el); if (cs.display === 'none' || cs.visibility === 'hidden' || cs.visibility === 'collapse') return 'GLADIUS_HIDDEN'; const r = el.getBoundingClientRect(); if (!r || (r.width === 0 && r.height === 0)) return 'GLADIUS_HIDDEN'; const tag = (el.tagName || '').toUpperCase(); let kind = ''; if (tag === 'INPUT') {{ const ty = String(el.type || 'text').toLowerCase(); if (['text','search','url','tel','password','email','number'].includes(ty)) kind = 'TEXT'; else kind = 'NOTEDIT:' + ty; }} else if (tag === 'TEXTAREA') kind = 'TEXT'; else if (el.isContentEditable) kind = 'CE'; else kind = 'NOTEDIT:tag:' + tag; if (kind.startsWith('NOTEDIT:')) return 'GLADIUS_NOTEDIT:' + kind.slice(8); try {{ el.focus(); }} catch (e) {{ return 'GLADIUS_HIDDEN'; }} try {{ if (kind === 'TEXT') {{ if (typeof el.select === 'function') el.select(); else if (typeof el.setSelectionRange === 'function') el.setSelectionRange(0, el.value.length); }} else {{ const range = document.createRange(); range.selectNodeContents(el); const sel = getSelection(); sel.removeAllRanges(); sel.addRange(range); }} }} catch (e) {{ return 'GLADIUS_HIDDEN'; }} return 'GLADIUS_READY'; }})()"
    )
}

fn type_not_editable(tool: &str, detail: &str, ctx: &Value) -> ToolErr {
    let mut sc = serde_json::Map::new();
    sc.insert("code".to_string(), json!("not_actionable"));
    sc.insert("reason".to_string(), json!("not_editable"));
    sc.insert("tool".to_string(), json!(tool));
    if let Some(r) = ctx.get("ref").and_then(|v| v.as_str()) {
        sc.insert("ref".to_string(), json!(r));
        ToolErr::typed(
            format!("type: {r} is not editable for typing (input type '{detail}'; use the matching tool)"),
            Value::Object(sc),
        )
    } else if let Some(e) = ctx.get("element").and_then(|v| v.as_str()) {
        sc.insert("element".to_string(), json!(e));
        ToolErr::typed(
            format!("type: element is not editable for typing (input type '{detail}'): {e}"),
            Value::Object(sc),
        )
    } else {
        ToolErr::typed(
            format!("type: target is not editable for typing (input type '{detail}')"),
            Value::Object(sc),
        )
    }
}

fn editing_host_probe_js(sel: &str) -> String {
    format!(
        "(() => {{ const el = document.querySelector({sel}); if (!el) return 'NOTFOUND'; const hostSel = 'textarea,[contenteditable=\"\"],[contenteditable=\"true\"],.native-edit-context'; let host = (el.matches && el.matches(hostSel)) ? el : el.querySelector(hostSel); if (!host) {{ const a = document.activeElement; if (a && el.contains(a) && a.matches(hostSel)) host = a; }} if (!host) return 'NOHOST'; try {{ host.focus(); }} catch (e) {{ return 'FOCUSFAIL'; }} return document.activeElement === host ? 'HOST' : 'HOSTUNFOCUSED'; }})()"
    )
}

async fn selector_editing_host(browser: &Browser, element: &str, frame: Option<&str>) -> bool {
    let Ok(sel) = serde_json::to_string(element) else {
        return false;
    };
    let expr = editing_host_probe_js(&sel);
    let v = match frame {
        Some(f) => frame_realm_eval(browser, "type", f, &expr).await.ok(),
        None => browser.eval(&expr).await.ok(),
    };
    matches!(v, Some(Value::String(s)) if s == "HOST")
}

async fn editing_host_read(browser: &Browser, frame: Option<&str>, expr: &str) -> Option<String> {
    match frame {
        Some(f) => browser.eval_in_frame(f, expr).await.ok(),
        None => browser.eval(expr).await.ok(),
    }
    .and_then(|v| v.as_str().map(|s| s.to_string()))
}

fn text_landed(before: &str, after: &str, needle: &str) -> bool {
    if needle.is_empty() || after == before {
        return false;
    }
    after.matches(needle).count() > before.matches(needle).count()
}

async fn editing_host_poll(
    browser: &Browser,
    frame: Option<&str>,
    expr: &str,
    needle: &str,
    before: &str,
) -> bool {
    for _ in 0..10 {
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        if let Some(t) = editing_host_read(browser, frame, expr).await {
            if text_landed(before, &t, needle) {
                return true;
            }
        }
    }
    false
}

async fn editing_host_type(
    browser: &Browser,
    element: &str,
    text: &str,
    slowly: bool,
    frame: Option<&str>,
) -> Option<Value> {
    if text.is_empty() {
        return None;
    }
    if !selector_editing_host(browser, element, frame).await {
        return None;
    }
    let sel = serde_json::to_string(element).ok()?;
    let text_now = format!(
        "(() => {{ const el = document.querySelector({sel}); if (!el) return null; const hostSel = 'textarea,[contenteditable=\"\"],[contenteditable=\"true\"],.native-edit-context'; let host = (el.matches && el.matches(hostSel)) ? el : el.querySelector(hostSel); if (!host) return null; const t = (typeof host.value === 'string') ? host.value : (el.innerText || ''); return t.replace(/\\u00A0/g, ' '); }})()"
    );
    let before = editing_host_read(browser, frame, &text_now).await?;
    let needle = text.replace('\u{00A0}', " ");
    let mut via = "";
    if !slowly {
        insert_type_text(browser, text, false).await.ok()?;
        if editing_host_poll(browser, frame, &text_now, &needle, &before).await {
            via = "editing-host-insert-text";
        }
    }
    if via.is_empty() {
        let lit = serde_json::to_string(text).ok()?;
        let paste_expr = format!(
            "(() => {{ const el = document.querySelector({sel}); if (!el) return false; const hostSel = 'textarea,[contenteditable=\"\"],[contenteditable=\"true\"],.native-edit-context'; let host = (el.matches && el.matches(hostSel)) ? el : el.querySelector(hostSel); if (!host) return false; try {{ host.focus(); }} catch (e) {{}} const dt = new DataTransfer(); dt.setData('text/plain', {lit}); host.dispatchEvent(new ClipboardEvent('paste', {{ clipboardData: dt, bubbles: true, cancelable: true }})); return true; }})()"
        );
        let dispatched = match frame {
            Some(f) => frame_realm_eval(browser, "type", f, &paste_expr).await.ok(),
            None => browser.eval(&paste_expr).await.ok(),
        };
        if dispatched.as_ref().and_then(|v| v.as_bool()) == Some(true)
            && editing_host_poll(browser, frame, &text_now, &needle, &before).await
        {
            via = "editing-host-paste-event";
        }
    }
    if via.is_empty() {
        insert_type_text(browser, text, true).await.ok()?;
        if editing_host_poll(browser, frame, &text_now, &needle, &before).await {
            via = "editing-host-per-key";
        }
    }
    if via.is_empty() {
        return None;
    }
    let after_len = editing_host_read(browser, frame, &text_now)
        .await
        .map(|t| t.len());
    let mut out = json!({
        "ok": true,
        "via": via,
        "typedChars": text.chars().count(),
    });
    if let Some(n) = after_len {
        out["valueLength"] = json!(n);
    }
    Some(ok_text(out.to_string()))
}

async fn tool_type(
    browser: &Browser,
    element: &str,
    text: &str,
    submit: bool,
    slowly: bool,
    frame: Option<&str>,
) -> Result<Value, ToolErr> {
    let fid = frame_id_ok("type", frame)?;
    if let Some(sel) = ax_sel_parse("type", element)? {
        let hit = ax_resolve(browser, "type", &sel, element, fid.as_deref()).await?;
        return ax_type(browser, element, &hit, text, submit, slowly).await;
    }
    if let Some(ref f) = fid {
        if parse_ref(element).is_some() {
            return Err(ref_in_frame("type", element, f));
        }
        let sel = serde_json::to_string(element).map_err(|e| e.to_string())?;
        let expr = type_preflight_sel(&sel);
        let v = frame_realm_eval(browser, "type", f, &expr).await?;
        match v.as_str() {
            Some("GLADIUS_READY") => {}
            Some("GLADIUS_DISABLED") => {
                return Err(ToolErr::typed(
                    format!("type: element is disabled: {element}"),
                    json!({"code": ToolCode::NotActionable.as_str(), "reason": ToolReason::Disabled.as_str(), "tool": "type", "element": element, "frame": f}),
                ));
            }
            Some("GLADIUS_READONLY") => {
                return Err(ToolErr::typed(
                    format!("type: element is read-only: {element}"),
                    json!({"code": ToolCode::NotActionable.as_str(), "reason": ToolReason::Readonly.as_str(), "tool": "type", "element": element, "frame": f}),
                ));
            }
            Some("GLADIUS_HIDDEN") => {
                return Err(ToolErr::typed(
                    format!("type: element not visible or not editable: {element}"),
                    json!({"code": ToolCode::NotActionable.as_str(), "reason": ToolReason::Hidden.as_str(), "tool": "type", "element": element, "frame": f}),
                ));
            }
            Some(s) if s.starts_with("GLADIUS_NOTEDIT:") => {
                if let Some(reply) =
                    editing_host_type(browser, element, text, slowly, Some(f)).await
                {
                    if submit {
                        submit_enter(browser).await?;
                    }
                    return Ok(reply);
                }
                let kind = &s["GLADIUS_NOTEDIT:".len()..];
                return Err(type_not_editable(
                    "type",
                    kind,
                    &json!({"element": element, "frame": f}),
                ));
            }
            _ => {
                return Err(ToolErr::typed(
                    format!("type: element not found: {element}"),
                    json!({"code": ToolCode::InvalidTarget.as_str(), "reason": ToolReason::NotFound.as_str(), "tool": "type", "element": element, "frame": f}),
                ));
            }
        }
        insert_type_text(browser, text, slowly).await.map_err(|e| {
            type_not_editable(
                "type",
                &format!("insertText failed: {e}"),
                &json!({"element": element, "frame": f}),
            )
        })?;
        let len_expr = format!(
            "(() => {{ const el = document.querySelector({sel}); return el && typeof el.value === 'string' ? el.value.length : null; }})()"
        );
        let value_length = browser
            .eval_in_frame(f, &len_expr)
            .await
            .ok()
            .and_then(|v| v.as_u64());
        if submit {
            submit_enter(browser).await?;
        }
        return Ok(type_reply(text, value_length));
    }
    if let Some(id) = parse_ref(element) {
        let at_id = guard_ref(browser, "type", element, &id).await?;
        let oid = resolve_ref_object(browser, "type", &id).await?;
        let v = match &oid {
            Some(o) => call_on_object(browser, o, type_preflight_fn(), vec![]).await?,
            None => {
                let expr = type_preflight_ref(&id);
                browser.eval(&expr).await?
            }
        };
        match v.as_str() {
            Some("GLADIUS_READY") => {}
            Some("GLADIUS_NOTFOUND") => return Err(stale_gone("type", element, &id)),
            Some("GLADIUS_DISABLED") => {
                return Err(ToolErr::typed(
                    format!("type: {at_id} is disabled"),
                    json!({"code": ToolCode::NotActionable.as_str(), "reason": ToolReason::Disabled.as_str(), "tool": "type", "ref": at_id}),
                ))
            }
            Some("GLADIUS_READONLY") => {
                return Err(ToolErr::typed(
                    format!("type: {at_id} is read-only"),
                    json!({"code": ToolCode::NotActionable.as_str(), "reason": ToolReason::Readonly.as_str(), "tool": "type", "ref": at_id}),
                ))
            }
            Some("GLADIUS_HIDDEN") => {
                return Err(ToolErr::typed(
                    format!("type: {at_id} not visible or not editable"),
                    json!({"code": ToolCode::NotActionable.as_str(), "reason": ToolReason::Hidden.as_str(), "tool": "type", "ref": at_id}),
                ))
            }
            Some(s) if s.starts_with("GLADIUS_NOTEDIT:") => {
                let kind = &s["GLADIUS_NOTEDIT:".len()..];
                return Err(type_not_editable("type", kind, &json!({"ref": at_id})));
            }
            _ => return Err(stale_gone("type", element, &id)),
        }
        insert_type_text(browser, text, slowly).await.map_err(|e| {
            type_not_editable(
                "type",
                &format!("insertText failed: {e}"),
                &json!({"ref": at_id}),
            )
        })?;
        let value_length = match &oid {
            Some(o) => call_on_object(browser, o, VALUE_LEN_FN, vec![])
                .await
                .ok()
                .and_then(|v| v.as_u64()),
            None => {
                let lit = serde_json::to_string(&format!("[data-gladius-ref=\"{id}\"]"))
                    .map_err(|e| e.to_string())?;
                let expr = format!(
                    "(() => {{ const el = document.querySelector({lit}); return el && typeof el.value === 'string' ? el.value.length : null; }})()"
                );
                browser.eval(&expr).await.ok().and_then(|v| v.as_u64())
            }
        };
        if submit {
            submit_enter(browser).await?;
        }
        return Ok(type_reply(text, value_length));
    }
    let sel = serde_json::to_string(element).map_err(|e| e.to_string())?;
    let expr = type_preflight_sel(&sel);
    let v = browser.eval(&expr).await?;
    match v.as_str() {
        Some("GLADIUS_READY") => {}
        Some("GLADIUS_DISABLED") => {
            return Err(ToolErr::typed(
                format!("type: element is disabled: {element}"),
                json!({"code": ToolCode::NotActionable.as_str(), "reason": ToolReason::Disabled.as_str(), "tool": "type", "element": element}),
            ));
        }
        Some("GLADIUS_READONLY") => {
            return Err(ToolErr::typed(
                format!("type: element is read-only: {element}"),
                json!({"code": ToolCode::NotActionable.as_str(), "reason": ToolReason::Readonly.as_str(), "tool": "type", "element": element}),
            ));
        }
        Some("GLADIUS_HIDDEN") => {
            return Err(ToolErr::typed(
                format!("type: element not visible or not editable: {element}"),
                json!({"code": ToolCode::NotActionable.as_str(), "reason": ToolReason::Hidden.as_str(), "tool": "type", "element": element}),
            ));
        }
        Some(s) if s.starts_with("GLADIUS_NOTEDIT:") => {
            if let Some(reply) = editing_host_type(browser, element, text, slowly, None).await {
                if submit {
                    submit_enter(browser).await?;
                }
                return Ok(reply);
            }
            let kind = &s["GLADIUS_NOTEDIT:".len()..];
            return Err(type_not_editable(
                "type",
                kind,
                &json!({"element": element}),
            ));
        }
        Some("GLADIUS_NOTFOUND") => {
            if closed_shadow_hit(browser, element).await {
                return Err(shadow_closed("type", element));
            }
            return Err(ToolErr::typed(
                format!("type: element not found: {element}"),
                json!({"code": ToolCode::InvalidTarget.as_str(), "reason": ToolReason::NotFound.as_str(), "tool": "type", "element": element}),
            ));
        }
        _ => {
            return Err(ToolErr::typed(
                format!("type: element not found: {element}"),
                json!({"code": ToolCode::InvalidTarget.as_str(), "reason": ToolReason::NotFound.as_str(), "tool": "type", "element": element}),
            ))
        }
    }
    insert_type_text(browser, text, slowly).await.map_err(|e| {
        type_not_editable(
            "type",
            &format!("insertText failed: {e}"),
            &json!({"element": element}),
        )
    })?;
    let len_expr = format!(
        "(() => {{ const el = document.querySelector({sel}); return el && typeof el.value === 'string' ? el.value.length : null; }})()"
    );
    let value_length = browser.eval(&len_expr).await.ok().and_then(|v| v.as_u64());
    if submit {
        submit_enter(browser).await?;
    }
    Ok(type_reply(text, value_length))
}

async fn submit_enter(browser: &Browser) -> Result<(), String> {
    browser
        .command(
            "Input.dispatchKeyEvent",
            json!({"type": "keyDown", "key": "Enter", "code": "Enter", "text": "\r",
                   "windowsVirtualKeyCode": 13, "nativeVirtualKeyCode": 13}),
            true,
        )
        .await?;
    browser
        .command(
            "Input.dispatchKeyEvent",
            json!({"type": "keyUp", "key": "Enter", "code": "Enter",
                   "windowsVirtualKeyCode": 13, "nativeVirtualKeyCode": 13}),
            true,
        )
        .await?;
    Ok(())
}

async fn eval_public(
    browser: &Browser,
    target: Option<&str>,
    frame: Option<&str>,
    expression: &str,
) -> Result<(Value, bool), ToolErr> {
    let (raw, same_process_frame): (Result<Value, String>, bool) = match (target, frame) {
        (Some(tid), None) => (browser.eval_in_target(tid, expression).await, false),
        (None, Some(fid)) => match browser.oop_session_for_frame(fid).await {
            Some((_, sid)) => (browser.eval_in_session(&sid, expression).await, false),
            None => (browser.eval_in_frame(fid, expression).await, true),
        },
        (None, None) => (browser.eval(expression).await, false),
        _ => unreachable!("target and frame are mutually exclusive at the dispatch boundary"),
    };
    match raw {
        Ok(v) => Ok((v, false)),
        Err(e) if crate::browser::is_undefined_result(&e) => Ok((Value::Null, true)),
        Err(e) if same_process_frame => Err(frame_lookup_err("evaluate", frame.expect("frame"), e)),
        Err(e) => Err(ToolErr::from(e)),
    }
}

async fn tool_evaluate(
    browser: &Browser,
    expression: &str,
    target: Option<&str>,
    frame: Option<&str>,
) -> Result<Value, ToolErr> {
    if target.is_some() && frame.is_some() {
        return Err(ToolErr::typed(
            "evaluate: 'target' and 'frame' are mutually exclusive (one realm per call)"
                .to_string(),
            json!({"code": ToolCode::InvalidArgs.as_str(), "reason": ToolReason::BadValue.as_str(), "tool": "evaluate"}),
        ));
    }
    browser.take_dialog().await;
    let (v, void) = eval_public(browser, target, frame, expression).await?;
    let mut obj = serde_json::Map::new();
    obj.insert("value".to_string(), v);
    if void {
        obj.insert("void".to_string(), json!(true));
    }
    if let Some(d) = browser.last_dialog().await {
        obj.insert(
            "dialog".to_string(),
            json!({"type": d.dtype, "message": d.message, "url": d.url, "held": d.held}),
        );
        let note = if d.held {
            format!(
                "dialog held: {} {:?} (resolve with browser_act dialog action=resolve)",
                d.dtype, d.message
            )
        } else {
            let verb = if d.accepted { "accepted" } else { "dismissed" };
            format!(
                "dialog auto-handled: {} {:?} ({verb}, page unblocked)",
                d.dtype, d.message
            )
        };
        obj.insert("note".to_string(), json!(note));
    }
    Ok(ok_text(Value::Object(obj).to_string()))
}

async fn tool_console(
    browser: &Browser,
    action: &str,
    limit: Option<i64>,
    level: Option<&str>,
) -> Result<Value, ToolErr> {
    let cap = browser.console_cap().await;
    let lim = limit.unwrap_or(cap as i64).clamp(1, cap.max(1) as i64) as usize;
    match action {
        "get" => Ok(ok_text(browser.console_get(lim, level).await.to_string())),
        "drain" => Ok(ok_text(browser.console_drain(lim, level).await.to_string())),
        "clear" => {
            let n = browser.console_clear().await;
            Ok(ok_text(
                json!({"cleared": n, "cap": browser.console_cap().await}).to_string(),
            ))
        }
        other => Err(ToolErr::typed(
            format!("console: unknown action '{other}' (get|drain|clear)"),
            json!({"code": ToolCode::InvalidArgs.as_str(), "reason": ToolReason::UnknownAction.as_str(), "tool": "console"}),
        )),
    }
}

async fn tool_upload(
    browser: &Browser,
    element: &str,
    paths: &[String],
    frame: Option<&str>,
    agent_max_bytes: Option<u64>,
) -> Result<Value, ToolErr> {
    let file_cap = derive_file_cap_bytes(agent_max_bytes);
    let check_files = |tool: &str, paths: &[String]| -> Result<(), ToolErr> {
        for p in paths {
            let path = std::path::Path::new(p);
            if !path.is_file() {
                return Err(ToolErr::typed(
                    format!("{tool}: file not found: {p}"),
                    json!({"code": ToolCode::FileNotFound.as_str(), "reason": ToolReason::MissingPath.as_str(), "tool": tool, "path": p}),
                ));
            }
            let len = std::fs::metadata(path)
                .map_err(|e| {
                    ToolErr::fallback(format!("{tool}: reading '{p}' metadata failed: {e}"))
                })?
                .len();
            if len > file_cap {
                return Err(ToolErr::typed(
                    format!(
                        "{tool}: file too large: {p} ({len} bytes over the {file_cap} byte cap)"
                    ),
                    json!({"code": ToolCode::TooLarge.as_str(), "reason": ToolReason::BadValue.as_str(), "tool": tool, "path": p, "capBytes": file_cap}),
                ));
            }
        }
        Ok(())
    };
    if element.is_empty() {
        let rtt = browser.measured_rtt_ms().await;
        let poll_budget_ms = (rtt * 8).max(250);
        let deadline = std::time::Instant::now() + std::time::Duration::from_millis(poll_budget_ms);
        loop {
            if browser.pending_file_chooser().await.is_some() {
                break;
            }
            if std::time::Instant::now() >= deadline {
                return Err(ToolErr::typed(
                    "upload: no file chooser is pending (open one by clicking the \
                     upload control first, or pass 'element' to name the input)"
                        .to_string(),
                    json!({"code": ToolCode::InvalidTarget.as_str(), "reason": ToolReason::NotFound.as_str(), "tool": "upload", "arg": "element"}),
                ));
            }
            let remain = deadline.saturating_duration_since(std::time::Instant::now());
            let poll = derive_poll_ms(rtt, remain.as_millis() as u64);
            tokio::time::sleep(remain.min(std::time::Duration::from_millis(poll))).await;
        }
        check_files("upload", paths)?;
        let chooser = browser
            .answer_file_chooser(paths)
            .await
            .map_err(ToolErr::from)?;
        tokio::time::sleep(std::time::Duration::from_millis(80)).await;
        return Ok(ok_text(
            json!({"ok": true, "files": paths.len(), "chooser": chooser,
                   "cancelled": paths.is_empty(), "maxBytes": file_cap})
            .to_string(),
        ));
    }
    if paths.is_empty() {
        return Err(ToolErr::typed(
            "upload: 'paths' is empty".to_string(),
            json!({"code": ToolCode::InvalidArgs.as_str(), "reason": ToolReason::MissingArg.as_str(), "tool": "upload"}),
        ));
    }
    check_files("upload", paths)?;
    let fid = frame_id_ok("upload", frame)?;
    if let Some(sel) = ax_sel_parse("upload", element)? {
        let hit = ax_resolve(browser, "upload", &sel, element, fid.as_deref()).await?;
        return ax_upload(browser, element, &hit, paths).await;
    }
    if let Some(ref f) = fid {
        if parse_ref(element).is_some() {
            return Err(ref_in_frame("upload", element, f));
        }
        let lit = serde_json::to_string(element).map_err(|e| e.to_string())?;
        let probe = format!(
            "(() => {{ const el = document.querySelector({lit}); if (!el) return 'GLADIUS_NOTFOUND'; if (el.disabled) return 'GLADIUS_DISABLED'; if (el.tagName !== 'INPUT' || (el.type || '').toLowerCase() !== 'file') return 'GLADIUS_NOTFILE'; return 'GLADIUS_OK'; }})()"
        );
        match frame_realm_eval(browser, "upload", f, &probe)
            .await?
            .as_str()
        {
            Some("GLADIUS_OK") => {}
            Some("GLADIUS_NOTFOUND") => {
                return Err(ToolErr::typed(
                    format!("upload: element not found: {element}"),
                    json!({"code": ToolCode::InvalidTarget.as_str(), "reason": ToolReason::NotFound.as_str(), "tool": "upload", "element": element, "frame": f}),
                ));
            }
            Some("GLADIUS_DISABLED") => {
                return Err(ToolErr::typed(
                    format!("upload: element is disabled: {element}"),
                    json!({"code": ToolCode::NotActionable.as_str(), "reason": ToolReason::Disabled.as_str(), "tool": "upload", "element": element, "frame": f}),
                ));
            }
            _ => {
                return Err(ToolErr::typed(
                    format!("upload: element is not a file input: {element}"),
                    json!({"code": ToolCode::InvalidTarget.as_str(), "reason": ToolReason::NotFile.as_str(), "tool": "upload", "element": element, "frame": f}),
                ));
            }
        }
        if let Some((_, sid)) = browser.oop_session_for_frame(f).await {
            return match browser.upload_in_session(&sid, element, paths).await {
                Ok(n) => Ok(ok_text(json!({"ok": true, "files": n as i64}).to_string())),
                Err(e) if e.contains("element not found") => Err(ToolErr::typed(
                    format!("upload: element not found: {element}"),
                    json!({"code": ToolCode::InvalidTarget.as_str(), "reason": ToolReason::NotFound.as_str(), "tool": "upload", "element": element, "frame": f}),
                )),
                Err(e) => Err(ToolErr::fallback(e)),
            };
        }
        let node = match browser.frame_query_node(f, element).await {
            Ok(n) => n,
            Err(e) => {
                let l = e.to_lowercase();
                if l.contains("no frame with id") {
                    return Err(frame_lookup_err("upload", f, e));
                }
                if l.contains("not reachable") {
                    let mapped = browser.oop_target_for_frame(f).await;
                    let prose = match mapped {
                        Some(tid) => format!("upload: frame '{f}' is out-of-process (target {tid}); frame upload needs a mapped same-process document (no upload dispatched)"),
                        None => format!("upload: frame '{f}' has no accessible document (out-of-process-unmapped or detached; no upload dispatched)"),
                    };
                    return Err(ToolErr::typed(
                        prose,
                        json!({"code": ToolCode::InvalidTarget.as_str(), "reason": ToolReason::NotFound.as_str(), "tool": "upload", "element": element, "frame": f}),
                    ));
                }
                if l.contains("not found in frame") {
                    return Err(ToolErr::typed(
                        format!("upload: element not found: {element}"),
                        json!({"code": ToolCode::InvalidTarget.as_str(), "reason": ToolReason::NotFound.as_str(), "tool": "upload", "element": element, "frame": f}),
                    ));
                }
                return Err(frame_lookup_err("upload", f, e));
            }
        };
        if node == 0 {
            return Err(ToolErr::typed(
                format!("upload: element not found: {element}"),
                json!({"code": ToolCode::InvalidTarget.as_str(), "reason": ToolReason::NotFound.as_str(), "tool": "upload", "element": element, "frame": f}),
            ));
        }
        browser
            .command(
                "DOM.setFileInputFiles",
                json!({"nodeId": node, "files": paths}),
                true,
            )
            .await
            .map_err(|e| format!("upload: {e}"))?;
        return Ok(ok_text(
            json!({"ok": true, "files": paths.len()}).to_string(),
        ));
    }
    if let Some(id) = parse_ref(element) {
        guard_ref(browser, "upload", element, &id).await?;
        if let Some(backend) = browser.ref_backend(&id).await {
            let oid = resolve_ref_object(browser, "upload", &id)
                .await?
                .unwrap_or_default();
            let probe_fn = r#"function() { const el = this; if (!el || !el.isConnected) return 'GLADIUS_NOTFOUND'; if (el.disabled) return 'GLADIUS_DISABLED'; if (el.tagName !== 'INPUT' || (el.type || '').toLowerCase() !== 'file') return 'GLADIUS_NOTFILE'; return 'GLADIUS_OK'; }"#;
            match call_on_object(browser, &oid, probe_fn, vec![])
                .await?
                .as_str()
            {
                Some("GLADIUS_OK") => {}
                Some("GLADIUS_NOTFOUND") => {
                    return Err(stale_gone("upload", element, &id));
                }
                Some("GLADIUS_DISABLED") => {
                    return Err(ToolErr::typed(
                        format!("upload: element is disabled: {element}"),
                        json!({"code": ToolCode::NotActionable.as_str(), "reason": ToolReason::Disabled.as_str(), "tool": "upload", "ref": format!("@{id}")}),
                    ));
                }
                _ => {
                    return Err(ToolErr::typed(
                        format!("upload: element is not a file input: {element}"),
                        json!({"code": ToolCode::InvalidTarget.as_str(), "reason": ToolReason::NotFile.as_str(), "tool": "upload", "ref": format!("@{id}")}),
                    ));
                }
            }
            browser.command("DOM.enable", json!({}), true).await?;
            browser
                .command(
                    "DOM.setFileInputFiles",
                    json!({"backendNodeId": backend, "files": paths}),
                    true,
                )
                .await
                .map_err(|e| format!("upload: {e}"))?;
            return Ok(ok_text(
                json!({"ok": true, "files": paths.len()}).to_string(),
            ));
        }
    }
    let sel_owned;
    let (sel, rid): (&str, Option<String>) = match parse_ref(element) {
        Some(id) => {
            guard_ref(browser, "upload", element, &id).await?;
            sel_owned = format!("[data-gladius-ref=\"{id}\"]");
            (&sel_owned, Some(id))
        }
        None => (element, None),
    };
    let lit = serde_json::to_string(sel).map_err(|e| e.to_string())?;
    let probe = format!(
        "(() => {{ const el = document.querySelector({lit}); if (!el) return 'GLADIUS_NOTFOUND'; if (el.disabled) return 'GLADIUS_DISABLED'; if (el.tagName !== 'INPUT' || (el.type || '').toLowerCase() !== 'file') return 'GLADIUS_NOTFILE'; return 'GLADIUS_OK'; }})()"
    );
    match browser.eval(&probe).await?.as_str() {
        Some("GLADIUS_OK") => {}
        Some("GLADIUS_NOTFOUND") => match rid {
            Some(id) => return Err(stale_gone("upload", element, &id)),
            None => {
                return Err(ToolErr::typed(
                    format!("upload: element not found: {element}"),
                    json!({"code": ToolCode::InvalidTarget.as_str(), "reason": ToolReason::NotFound.as_str(), "tool": "upload", "element": element}),
                ))
            }
        },
        Some("GLADIUS_DISABLED") => {
            return Err(match &rid {
                Some(id) => ToolErr::typed(
                    format!("upload: element is disabled: {element}"),
                    json!({"code": ToolCode::NotActionable.as_str(), "reason": ToolReason::Disabled.as_str(), "tool": "upload", "ref": format!("@{id}")}),
                ),
                None => ToolErr::typed(
                    format!("upload: element is disabled: {element}"),
                    json!({"code": ToolCode::NotActionable.as_str(), "reason": ToolReason::Disabled.as_str(), "tool": "upload", "element": element}),
                ),
            });
        }
        _ => {
            return Err(match &rid {
                Some(id) => ToolErr::typed(
                    format!("upload: element is not a file input: {element}"),
                    json!({"code": ToolCode::InvalidTarget.as_str(), "reason": ToolReason::NotFile.as_str(), "tool": "upload", "ref": format!("@{id}")}),
                ),
                None => ToolErr::typed(
                    format!("upload: element is not a file input: {element}"),
                    json!({"code": ToolCode::InvalidTarget.as_str(), "reason": ToolReason::NotFile.as_str(), "tool": "upload", "element": element}),
                ),
            });
        }
    }
    browser.command("DOM.enable", json!({}), true).await?;
    let doc = browser
        .command("DOM.getDocument", json!({"depth": 0}), true)
        .await?;
    let root = doc
        .get("root")
        .and_then(|r| r.get("nodeId"))
        .and_then(|n| n.as_i64())
        .ok_or("upload: no document node".to_string())?;
    let found = browser
        .command(
            "DOM.querySelector",
            json!({"nodeId": root, "selector": sel}),
            true,
        )
        .await?;
    let node = found.get("nodeId").and_then(|n| n.as_i64()).unwrap_or(0);
    if node == 0 {
        return match rid {
            Some(id) => Err(stale_gone("upload", element, &id)),
            None => Err(ToolErr::typed(
                format!("upload: element not found: {element}"),
                json!({"code": ToolCode::InvalidTarget.as_str(), "reason": ToolReason::NotFound.as_str(), "tool": "upload", "element": element}),
            )),
        };
    }
    browser
        .command(
            "DOM.setFileInputFiles",
            json!({"nodeId": node, "files": paths}),
            true,
        )
        .await
        .map_err(|e| format!("upload: {e}"))?;
    Ok(ok_text(
        json!({"ok": true, "files": paths.len()}).to_string(),
    ))
}

#[expect(
    clippy::too_many_arguments,
    reason = "wait conditions are mutually exclusive wire fields; a params struct would hide that contract"
)]
async fn tool_wait_for(
    browser: &Browser,
    selector: Option<&str>,
    text: Option<&str>,
    text_gone: Option<&str>,
    ms: Option<i64>,
    time_secs: Option<f64>,
    network_idle: bool,
    idle_ms: Option<i64>,
    expression: Option<&str>,
    poll_ms: Option<u64>,
) -> Result<Value, ToolErr> {
    let wait_started = std::time::Instant::now();
    let budget_ms: i64 = match ms.or_else(|| time_secs.map(|t| (t * 1000.0) as i64)) {
        Some(v) => v.max(0),
        None => {
            let mut rtt = browser.measured_rtt_ms().await;
            if rtt == 0 {
                let t0 = std::time::Instant::now();
                let _ = browser.eval("1").await;
                rtt = t0.elapsed().as_millis() as u64;
            }
            let settle = browser.measured_nav_settle_ms().await;
            if network_idle {
                let hint = browser.measured_idle_hint_ms().await;
                (hint * 8)
                    .max(rtt * 16)
                    .max(settle * 2)
                    .clamp(2_000, 120_000) as i64
            } else {
                derive_wait_default_ms(rtt, settle) as i64
            }
        }
    };
    let budget = std::time::Duration::from_millis(budget_ms.max(0) as u64);
    if expression.is_some() && (selector.is_some() || text.is_some() || text_gone.is_some()) {
        return Err(ToolErr::typed(
            "wait_for: 'expression' is mutually exclusive with 'selector'/'text'/'textGone' (one condition per call)".to_string(),
            json!({"code": ToolCode::InvalidArgs.as_str(), "reason": ToolReason::BadValue.as_str(), "tool": "wait_for"}),
        ));
    }
    let waited_ms = |started: std::time::Instant| started.elapsed().as_millis() as i64;
    if budget_ms == 0 && !network_idle {
        return Ok(ok_text(
            json!({"ok": true, "budgetMs": budget_ms, "waitedMs": 0}).to_string(),
        ));
    }
    let deadline = std::time::Instant::now() + budget;
    let mut pinned: Option<String> = None;
    if selector.is_some() || text.is_some() || text_gone.is_some() {
        let sel_expr = selector.map(|s| {
            let lit = serde_json::to_string(s).unwrap_or_else(|_| "\"\"".to_string());
            format!("(() => {{ const el = document.querySelector({lit}); if (!el) return false; const cs = getComputedStyle(el); if (cs.display === 'none' || cs.visibility === 'hidden' || cs.visibility === 'collapse') return false; const r = el.getBoundingClientRect(); return r.width > 0 && r.height > 0; }})()")
        });
        let text_lit =
            text.map(|t| serde_json::to_string(t).unwrap_or_else(|_| "\"\"".to_string()));
        let gone_lit =
            text_gone.map(|t| serde_json::to_string(t).unwrap_or_else(|_| "\"\"".to_string()));
        loop {
            let mut done = true;
            if let Some(ref e) = sel_expr {
                if std::time::Instant::now() >= deadline {
                    return Err(wait_timeout());
                }
                let remaining = deadline.saturating_duration_since(std::time::Instant::now());
                match tokio::time::timeout(remaining, browser.eval(e)).await {
                    Ok(Ok(v)) => {
                        if let Some(msg) = browser.check_session_pin(&mut pinned).await {
                            return Err(ToolErr::from(msg));
                        }
                        if v != Value::Bool(true) {
                            done = false;
                        }
                    }
                    Ok(Err(e)) => {
                        if let Some(se) = stale_session_err(&e) {
                            return Err(se);
                        }
                        done = false;
                    }
                    _ => done = false,
                }
                if std::time::Instant::now() >= deadline {
                    return Err(wait_timeout());
                }
            }
            if done && (text_lit.is_some() || gone_lit.is_some()) {
                let mut text_present = false;
                let mut gone_present = false;
                let mut text_failed = false;
                let mut gone_failed = false;
                if let Some(ref lit) = text_lit {
                    if std::time::Instant::now() >= deadline {
                        return Err(wait_timeout());
                    }
                    let remaining = deadline.saturating_duration_since(std::time::Instant::now());
                    let e = format!(
                        "((document.body && document.body.innerText) || '').includes({lit})"
                    );
                    match tokio::time::timeout(remaining, browser.eval(&e)).await {
                        Ok(Ok(v)) => {
                            if let Some(msg) = browser.check_session_pin(&mut pinned).await {
                                return Err(ToolErr::from(msg));
                            }
                            text_present = v == Value::Bool(true);
                        }
                        Ok(Err(e)) => {
                            if let Some(se) = stale_session_err(&e) {
                                return Err(se);
                            }
                            text_failed = true;
                        }
                        _ => text_failed = true,
                    }
                    if std::time::Instant::now() >= deadline {
                        return Err(wait_timeout());
                    }
                }
                if let Some(ref lit) = gone_lit {
                    if std::time::Instant::now() >= deadline {
                        return Err(wait_timeout());
                    }
                    let remaining = deadline.saturating_duration_since(std::time::Instant::now());
                    let e = format!(
                        "((document.body && document.body.innerText) || '').includes({lit})"
                    );
                    match tokio::time::timeout(remaining, browser.eval(&e)).await {
                        Ok(Ok(v)) => {
                            if let Some(msg) = browser.check_session_pin(&mut pinned).await {
                                return Err(ToolErr::from(msg));
                            }
                            gone_present = v == Value::Bool(true);
                        }
                        Ok(Err(e)) => {
                            if let Some(se) = stale_session_err(&e) {
                                return Err(se);
                            }
                            gone_failed = true;
                        }
                        _ => gone_failed = true,
                    }
                    if std::time::Instant::now() >= deadline {
                        return Err(wait_timeout());
                    }
                }
                done = match (&text_lit, &gone_lit) {
                    (Some(_), Some(_)) => {
                        (text_present && !text_failed) || (!gone_present && !gone_failed)
                    }
                    (Some(_), None) => text_present && !text_failed,
                    (None, Some(_)) => !gone_present && !gone_failed,
                    (None, None) => true,
                };
            }
            if done {
                break;
            }
            if std::time::Instant::now() >= deadline {
                return Err(wait_timeout());
            }
            let remaining = deadline.saturating_duration_since(std::time::Instant::now());
            let poll_ms = match poll_ms {
                Some(p) => p,
                None => derive_poll_ms(
                    browser.measured_rtt_ms().await,
                    remaining.as_millis() as u64,
                ),
            };
            tokio::time::sleep(remaining.min(std::time::Duration::from_millis(poll_ms))).await;
        }
    } else if !network_idle && expression.is_none() {
        let remaining = deadline.saturating_duration_since(std::time::Instant::now());
        tokio::time::sleep(remaining).await;
        return Ok(ok_text(
            json!({"ok": true, "budgetMs": budget_ms, "waitedMs": waited_ms(wait_started)})
                .to_string(),
        ));
    }
    if let Some(expr) = expression {
        let remaining = deadline.saturating_duration_since(std::time::Instant::now());
        match browser.wait_for_expression(expr, remaining).await {
            Ok(true) => {}
            Ok(false) => return Err(wait_timeout()),
            Err(e) => return Err(stale_session_err(&e).unwrap_or_else(|| ToolErr::fallback(e))),
        }
    }
    if network_idle {
        let idle_ms = match idle_ms {
            Some(v) => v.max(0),
            None => {
                let hint = browser.measured_idle_hint_ms().await;
                if hint > 0 {
                    hint as i64
                } else {
                    (browser.measured_rtt_ms().await * 8).max(100) as i64
                }
            }
        };
        let idle_win = std::time::Duration::from_millis(idle_ms as u64);
        let remaining = deadline.saturating_duration_since(std::time::Instant::now());
        match tokio::time::timeout(remaining, browser.ensure_network()).await {
            Ok(Ok(())) => {
                if let Some(msg) = browser.check_session_pin(&mut pinned).await {
                    return Err(ToolErr::from(msg));
                }
            }
            Err(_) => return Err(wait_timeout()),
            Ok(Err(e)) => return Err(e.into()),
        }
        let remaining = deadline.saturating_duration_since(std::time::Instant::now());
        match browser
            .wait_network_idle(idle_win, remaining, &mut pinned)
            .await
        {
            Ok(true) => {}
            Ok(false) => return Err(wait_timeout()),
            Err(e) => return Err(stale_session_err(&e).unwrap_or_else(|| ToolErr::fallback(e))),
        }
        if let Some(msg) = browser.check_session_pin(&mut pinned).await {
            return Err(ToolErr::from(msg));
        }
    }
    Ok(ok_text(
        json!({"ok": true, "budgetMs": budget_ms, "waitedMs": waited_ms(wait_started)}).to_string(),
    ))
}

fn wait_timeout() -> ToolErr {
    ToolErr::typed(
        "wait_for: timeout".to_string(),
        json!({"code": ToolCode::Timeout.as_str(), "reason": ToolReason::BudgetExceeded.as_str(), "tool": "wait_for"}),
    )
}

fn stale_session_err(e: &str) -> Option<ToolErr> {
    e.strip_prefix("stale session: ")
        .map(|_| ToolErr::from(e.to_string()))
}

async fn tool_hover(
    browser: &Browser,
    element: &str,
    frame: Option<&str>,
) -> Result<Value, ToolErr> {
    let fid = frame_id_ok("hover", frame)?;
    if let Some(sel) = ax_sel_parse("hover", element)? {
        let hit = ax_resolve(browser, "hover", &sel, element, fid.as_deref()).await?;
        return ax_hover(browser, element, &hit, fid.as_deref()).await;
    }
    if let Some(ref f) = fid {
        if parse_ref(element).is_some() {
            return Err(ref_in_frame("hover", element, f));
        }
        let sel = serde_json::to_string(element).map_err(|e| e.to_string())?;
        let expr = format!(
            "(() => {{ const el = document.querySelector({sel}); if (!el) return 'GLADIUS_NOTFOUND'; const cs = getComputedStyle(el); if (cs.display === 'none' || cs.visibility === 'hidden' || cs.visibility === 'collapse') return 'GLADIUS_HIDDEN'; try {{ el.scrollIntoView({{block: 'center', inline: 'center'}}); }} catch (e) {{}} const r = el.getBoundingClientRect(); if (!r || r.width === 0 || r.height === 0) return 'GLADIUS_HIDDEN'; const cx = r.left + r.width / 2, cy = r.top + r.height / 2; let hit = null; try {{ hit = document.elementFromPoint(cx, cy); }} catch (e) {{ return 'GLADIUS_OCCLUDED'; }} if (!hit || (hit !== el && !el.contains(hit))) return 'GLADIUS_OCCLUDED'; return JSON.stringify({{x: cx, y: cy}}); }})()"
        );
        let v = frame_realm_eval(browser, "hover", f, &expr).await?;
        if v.as_str() == Some("GLADIUS_NOTFOUND") {
            return Err(ToolErr::typed(
                format!("hover: element not found: {element}"),
                json!({"code": ToolCode::InvalidTarget.as_str(), "reason": ToolReason::NotFound.as_str(), "tool": "hover", "element": element, "frame": f}),
            ));
        }
        if v.as_str() == Some("GLADIUS_HIDDEN") {
            return Err(ToolErr::typed(
                format!("hover: element not visible or not hoverable: {element}"),
                json!({"code": ToolCode::NotActionable.as_str(), "reason": ToolReason::Hidden.as_str(), "tool": "hover", "element": element, "frame": f}),
            ));
        }
        if v.as_str() == Some("GLADIUS_OCCLUDED") {
            return Err(ToolErr::typed(
                format!("hover: element is occluded by another element (no hover dispatched): {element}"),
                json!({"code": ToolCode::NotActionable.as_str(), "reason": ToolReason::Occluded.as_str(), "tool": "hover", "element": element, "frame": f}),
            ));
        }
        let pt: Value = serde_json::from_str(v.as_str().unwrap_or(""))
            .map_err(|_| "hover: no layout box".to_string())?;
        let lx = pt.get("x").and_then(|n| n.as_f64()).unwrap_or(0.0);
        let ly = pt.get("y").and_then(|n| n.as_f64()).unwrap_or(0.0);
        let (mx, my) = frame_owner_hit_ok(browser, "hover", element, f, lx, ly).await?;
        browser.mouse_move(mx, my).await?;
        return Ok(ok_text(json!({"ok": true}).to_string()));
    }
    if let Some(id) = parse_ref(element) {
        let at_id = guard_ref(browser, "hover", element, &id).await?;
        let v = match resolve_ref_object(browser, "hover", &id).await? {
            Some(oid) => call_on_object(browser, &oid, hover_preflight_fn(), vec![]).await?,
            None => {
                let rid = serde_json::to_string(&id).map_err(|e| e.to_string())?;
                let expr = format!(
                    "((ref) => {{ const el = document.querySelector('[data-gladius-ref=\"' + ref + '\"]'); if (!el) return 'GLADIUS_NOTFOUND'; const cs = getComputedStyle(el); if (cs.display === 'none' || cs.visibility === 'hidden' || cs.visibility === 'collapse') return 'GLADIUS_HIDDEN'; try {{ el.scrollIntoView({{block: 'center', inline: 'center'}}); }} catch (e) {{}} const r = el.getBoundingClientRect(); if (!r || r.width === 0 || r.height === 0) return 'GLADIUS_HIDDEN'; const cx = r.left + r.width / 2, cy = r.top + r.height / 2; let hit = null; try {{ hit = document.elementFromPoint(cx, cy); }} catch (e) {{ return 'GLADIUS_OCCLUDED'; }} if (!hit || (hit !== el && !el.contains(hit))) return 'GLADIUS_OCCLUDED'; return JSON.stringify({{x: cx, y: cy}}); }})({rid})"
                );
                browser.eval(&expr).await?
            }
        };
        if v.as_str() == Some("GLADIUS_NOTFOUND") {
            return Err(stale_gone("hover", element, &id));
        }
        if v.as_str() == Some("GLADIUS_HIDDEN") {
            return Err(ToolErr::typed(
                format!("hover: {at_id} not visible or not hoverable"),
                json!({"code": ToolCode::NotActionable.as_str(), "reason": ToolReason::Hidden.as_str(), "tool": "hover", "ref": at_id}),
            ));
        }
        if v.as_str() == Some("GLADIUS_OCCLUDED") {
            return Err(ToolErr::typed(
                format!("hover: {at_id} is occluded by another element (no hover dispatched)"),
                json!({"code": ToolCode::NotActionable.as_str(), "reason": ToolReason::Occluded.as_str(), "tool": "hover", "ref": at_id}),
            ));
        }
        return hover_move(browser, &v).await;
    }
    let sel = serde_json::to_string(element).map_err(|e| e.to_string())?;
    let expr = format!(
        "(() => {{ const el = document.querySelector({sel}); if (!el) return 'GLADIUS_NOTFOUND'; const cs = getComputedStyle(el); if (cs.display === 'none' || cs.visibility === 'hidden' || cs.visibility === 'collapse') return 'GLADIUS_HIDDEN'; try {{ el.scrollIntoView({{block: 'center', inline: 'center'}}); }} catch (e) {{}} const r = el.getBoundingClientRect(); if (!r || r.width === 0 || r.height === 0) return 'GLADIUS_HIDDEN'; const cx = r.left + r.width / 2, cy = r.top + r.height / 2; let hit = null; try {{ hit = document.elementFromPoint(cx, cy); }} catch (e) {{ return 'GLADIUS_OCCLUDED'; }} if (!hit || (hit !== el && !el.contains(hit))) return 'GLADIUS_OCCLUDED'; return JSON.stringify({{x: cx, y: cy}}); }})()"
    );
    let v = browser.eval(&expr).await?;
    if v.as_str() == Some("GLADIUS_NOTFOUND") {
        if closed_shadow_hit(browser, element).await {
            return Err(shadow_closed("hover", element));
        }
        return Err(ToolErr::typed(
            format!("hover: element not found: {element}"),
            json!({"code": ToolCode::InvalidTarget.as_str(), "reason": ToolReason::NotFound.as_str(), "tool": "hover", "element": element}),
        ));
    }
    if v.as_str() == Some("GLADIUS_HIDDEN") {
        return Err(ToolErr::typed(
            format!("hover: element not visible or not hoverable: {element}"),
            json!({"code": ToolCode::NotActionable.as_str(), "reason": ToolReason::Hidden.as_str(), "tool": "hover", "element": element}),
        ));
    }
    if v.as_str() == Some("GLADIUS_OCCLUDED") {
        return Err(ToolErr::typed(
            format!(
                "hover: element is occluded by another element (no hover dispatched): {element}"
            ),
            json!({"code": ToolCode::NotActionable.as_str(), "reason": ToolReason::Occluded.as_str(), "tool": "hover", "element": element}),
        ));
    }
    hover_move(browser, &v).await
}

async fn hover_move(browser: &Browser, v: &Value) -> Result<Value, ToolErr> {
    let s = v.as_str().unwrap_or("").to_string();
    let pt: Value = serde_json::from_str(&s).map_err(|_| "hover: no layout box".to_string())?;
    let x = pt.get("x").and_then(|n| n.as_f64()).unwrap_or(0.0);
    let y = pt.get("y").and_then(|n| n.as_f64()).unwrap_or(0.0);
    browser.mouse_move(x, y).await?;
    Ok(ok_text(json!({"ok": true}).to_string()))
}

async fn tool_select(
    browser: &Browser,
    element: &str,
    value: Option<&str>,
    text: Option<&str>,
    frame: Option<&str>,
) -> Result<Value, ToolErr> {
    if value.is_none() && text.is_none() {
        return Err(ToolErr::typed(
            "select: need 'value' or 'text'".to_string(),
            json!({"code": ToolCode::InvalidArgs.as_str(), "reason": ToolReason::NeedOption.as_str(), "tool": "select"}),
        ));
    }
    let fid = frame_id_ok("select", frame)?;
    if let Some(sel) = ax_sel_parse("select", element)? {
        let hit = ax_resolve(browser, "select", &sel, element, fid.as_deref()).await?;
        return ax_select(browser, element, &hit, value, text).await;
    }
    if let Some(ref f) = fid {
        if parse_ref(element).is_some() {
            return Err(ref_in_frame("select", element, f));
        }
        let sel = serde_json::to_string(element).map_err(|e| e.to_string())?;
        let val_lit = match value {
            Some(s) => serde_json::to_string(s).map_err(|e| e.to_string())?,
            None => "null".to_string(),
        };
        let txt_lit = match text {
            Some(s) => serde_json::to_string(s).map_err(|e| e.to_string())?,
            None => "null".to_string(),
        };
        let expr = format!(
            "(() => {{ const el = document.querySelector({sel}); if (!el) return 'GLADIUS_NOTFOUND'; if (!el || el.tagName !== 'SELECT') return 'GLADIUS_NOTSELECT'; const wantValue = {val_lit}; const wantText = {txt_lit}; const opts = Array.from(el.options); let opt = null; if (wantValue !== null) {{ opt = opts.find(o => o.value === wantValue); }} else {{ opt = opts.find(o => o.text === wantText || o.textContent === wantText); }} if (!opt) return 'GLADIUS_NOOPT'; el.value = opt.value; el.selectedIndex = opts.indexOf(opt); el.dispatchEvent(new Event('input', {{bubbles: true}})); el.dispatchEvent(new Event('change', {{bubbles: true}})); return 'GLADIUS_OK'; }})()"
        );
        let v = frame_realm_eval(browser, "select", f, &expr).await?;
        return match v.as_str() {
            Some("GLADIUS_OK") => Ok(ok_text(json!({"ok": true}).to_string())),
            Some("GLADIUS_NOTFOUND") => Err(ToolErr::typed(
                format!("select: element not found: {element}"),
                json!({"code": ToolCode::InvalidTarget.as_str(), "reason": ToolReason::NotFound.as_str(), "tool": "select", "element": element, "frame": f}),
            )),
            Some("GLADIUS_NOTSELECT") => Err(ToolErr::typed(
                format!("select: element is not a <select>: {element}"),
                json!({"code": ToolCode::InvalidTarget.as_str(), "reason": ToolReason::NotSelect.as_str(), "tool": "select", "element": element, "frame": f}),
            )),
            _ => {
                let want = value.or(text).unwrap_or("");
                Err(ToolErr::typed(
                    format!("select: option not found: {want}"),
                    json!({"code": ToolCode::OptionNotFound.as_str(), "reason": ToolReason::NoMatch.as_str(), "tool": "select", "want": want, "frame": f}),
                ))
            }
        };
    }
    if let Some(id) = parse_ref(element) {
        guard_ref(browser, "select", element, &id).await?;
        let val_lit = match value {
            Some(s) => serde_json::to_string(s).map_err(|e| e.to_string())?,
            None => "null".to_string(),
        };
        let txt_lit = match text {
            Some(s) => serde_json::to_string(s).map_err(|e| e.to_string())?,
            None => "null".to_string(),
        };
        let v = match resolve_ref_object(browser, "select", &id).await? {
            Some(oid) => {
                call_on_object(
                    browser,
                    &oid,
                    &select_preflight_fn(&val_lit, &txt_lit),
                    vec![],
                )
                .await?
            }
            None => {
                let rid = serde_json::to_string(&id).map_err(|e| e.to_string())?;
                let expr = format!(
                    "((ref) => {{ const el = document.querySelector('[data-gladius-ref=\"' + ref + '\"]'); if (!el) return 'GLADIUS_NOTFOUND'; if (!el || el.tagName !== 'SELECT') return 'GLADIUS_NOTSELECT'; const wantValue = {val_lit}; const wantText = {txt_lit}; const opts = Array.from(el.options); let opt = null; if (wantValue !== null) {{ opt = opts.find(o => o.value === wantValue); }} else {{ opt = opts.find(o => o.text === wantText || o.textContent === wantText); }} if (!opt) return 'GLADIUS_NOOPT'; el.value = opt.value; el.selectedIndex = opts.indexOf(opt); el.dispatchEvent(new Event('input', {{bubbles: true}})); el.dispatchEvent(new Event('change', {{bubbles: true}})); return 'GLADIUS_OK'; }})({rid})"
                );
                browser.eval(&expr).await?
            }
        };
        return match v.as_str() {
            Some("GLADIUS_OK") => Ok(ok_text(json!({"ok": true}).to_string())),
            Some("GLADIUS_NOTFOUND") => Err(stale_gone("select", element, &id)),
            Some("GLADIUS_NOTSELECT") => Err(ToolErr::typed(
                format!("select: @{id} is not a <select>"),
                json!({"code": ToolCode::InvalidTarget.as_str(), "reason": ToolReason::NotSelect.as_str(), "tool": "select", "ref": format!("@{id}")}),
            )),
            _ => {
                let want = value.or(text).unwrap_or("");
                Err(ToolErr::typed(
                    format!("select: option not found: {want}"),
                    json!({"code": ToolCode::OptionNotFound.as_str(), "reason": ToolReason::NoMatch.as_str(), "tool": "select", "want": want}),
                ))
            }
        };
    }
    let sel = serde_json::to_string(element).map_err(|e| e.to_string())?;
    let val_lit = match value {
        Some(s) => serde_json::to_string(s).map_err(|e| e.to_string())?,
        None => "null".to_string(),
    };
    let txt_lit = match text {
        Some(s) => serde_json::to_string(s).map_err(|e| e.to_string())?,
        None => "null".to_string(),
    };
    let expr = format!(
        "(() => {{ const el = document.querySelector({sel}); if (!el) return 'GLADIUS_NOTFOUND'; if (!el || el.tagName !== 'SELECT') return 'GLADIUS_NOTSELECT'; const wantValue = {val_lit}; const wantText = {txt_lit}; const opts = Array.from(el.options); let opt = null; if (wantValue !== null) {{ opt = opts.find(o => o.value === wantValue); }} else {{ opt = opts.find(o => o.text === wantText || o.textContent === wantText); }} if (!opt) return 'GLADIUS_NOOPT'; el.value = opt.value; el.selectedIndex = opts.indexOf(opt); el.dispatchEvent(new Event('input', {{bubbles: true}})); el.dispatchEvent(new Event('change', {{bubbles: true}})); return 'GLADIUS_OK'; }})()"
    );
    let v = browser.eval(&expr).await?;
    match v.as_str() {
        Some("GLADIUS_OK") => Ok(ok_text(json!({"ok": true}).to_string())),
        Some("GLADIUS_NOTFOUND") => {
            if closed_shadow_hit(browser, element).await {
                return Err(shadow_closed("select", element));
            }
            Err(ToolErr::typed(
                format!("select: element not found: {element}"),
                json!({"code": ToolCode::InvalidTarget.as_str(), "reason": ToolReason::NotFound.as_str(), "tool": "select", "element": element}),
            ))
        }
        Some("GLADIUS_NOTSELECT") => Err(ToolErr::typed(
            format!("select: element is not a <select>: {element}"),
            json!({"code": ToolCode::InvalidTarget.as_str(), "reason": ToolReason::NotSelect.as_str(), "tool": "select", "element": element}),
        )),
        _ => {
            let want = value.or(text).unwrap_or("");
            Err(ToolErr::typed(
                format!("select: option not found: {want}"),
                json!({"code": ToolCode::OptionNotFound.as_str(), "reason": ToolReason::NoMatch.as_str(), "tool": "select", "want": want}),
            ))
        }
    }
}

fn key_map(key: &str) -> Option<(String, String, u32, Option<String>)> {
    let lower = key.to_lowercase();
    Some(match lower.as_str() {
        "enter" => ("Enter".into(), "Enter".into(), 13, Some("\r".into())),
        "tab" => ("Tab".into(), "Tab".into(), 9, None),
        "escape" | "esc" => ("Escape".into(), "Escape".into(), 27, None),
        "backspace" => ("Backspace".into(), "Backspace".into(), 8, None),
        "delete" | "del" => ("Delete".into(), "Delete".into(), 46, None),
        "arrowup" | "up" => ("ArrowUp".into(), "ArrowUp".into(), 38, None),
        "arrowdown" | "down" => ("ArrowDown".into(), "ArrowDown".into(), 40, None),
        "arrowleft" | "left" => ("ArrowLeft".into(), "ArrowLeft".into(), 37, None),
        "arrowright" | "right" => ("ArrowRight".into(), "ArrowRight".into(), 39, None),
        "home" => ("Home".into(), "Home".into(), 36, None),
        "end" => ("End".into(), "End".into(), 35, None),
        "pageup" => ("PageUp".into(), "PageUp".into(), 33, None),
        "pagedown" => ("PageDown".into(), "PageDown".into(), 34, None),
        "space" | "spacebar" => (" ".into(), "Space".into(), 32, Some(" ".into())),
        "shift" => ("Shift".into(), "ShiftLeft".into(), 16, None),
        "control" | "ctrl" => ("Control".into(), "ControlLeft".into(), 17, None),
        "alt" => ("Alt".into(), "AltLeft".into(), 18, None),
        "meta" | "cmd" | "command" => ("Meta".into(), "MetaLeft".into(), 91, None),
        _ => {
            if lower.len() > 1
                && lower.len() <= 3
                && lower.as_bytes()[0] == b'f'
                && lower[1..].chars().all(|c| c.is_ascii_digit())
            {
                if let Ok(n) = lower[1..].parse::<u32>() {
                    if (1..=12).contains(&n) {
                        let name = format!("F{n}");
                        return Some((name.clone(), name, 111 + n, None));
                    }
                }
            }
            if key.chars().count() == 1 {
                let c = key.chars().next().unwrap();
                let up = c.to_ascii_uppercase();
                let code = if c.is_ascii_alphabetic() {
                    format!("Key{up}")
                } else if c.is_ascii_digit() {
                    format!("Digit{c}")
                } else if c == ' ' {
                    "Space".to_string()
                } else {
                    String::new()
                };
                return Some((c.to_string(), code, up as u32, Some(c.to_string())));
            }
            return None;
        }
    })
}

async fn key_readback(browser: &Browser) -> Value {
    let expr = "(() => { const el = document.activeElement; if (!el) return JSON.stringify({activeElement:null,selectionStart:null,selectionEnd:null,valueLength:null}); const g = (f) => { try { return f(); } catch (e) { return null; } }; const vl = g(() => typeof el.value === 'string' ? el.value.length : null); return JSON.stringify({activeElement: el.tagName || null, selectionStart: g(() => el.selectionStart), selectionEnd: g(() => el.selectionEnd), valueLength: vl}); })()";
    match browser.eval(expr).await {
        Ok(Value::String(s)) => serde_json::from_str::<Value>(&s).unwrap_or(Value::Null),
        _ => Value::Null,
    }
}

async fn tool_key(browser: &Browser, key: &str) -> Result<Value, ToolErr> {
    if key.is_empty() {
        return Err(ToolErr::typed(
            "key: missing required arg 'key'".to_string(),
            json!({"code": ToolCode::InvalidArgs.as_str(), "reason": ToolReason::MissingArg.as_str(), "tool": "key"}),
        ));
    }
    if key.contains('+') {
        return tool_key_combo(browser, key).await;
    }
    let Some((k, code, vk, text)) = key_map(key) else {
        return Err(ToolErr::typed(
            format!("key: unknown key '{key}' (not a recognized key name or single character)"),
            json!({"code": ToolCode::InvalidArgs.as_str(), "reason": ToolReason::BadValue.as_str(), "tool": "key", "arg": "key", "want": key}),
        ));
    };
    let mut down = serde_json::Map::new();
    down.insert("type".to_string(), json!("keyDown"));
    down.insert("key".to_string(), json!(k));
    if !code.is_empty() {
        down.insert("code".to_string(), json!(code));
    }
    if vk != 0 {
        down.insert("windowsVirtualKeyCode".to_string(), json!(vk));
        down.insert("nativeVirtualKeyCode".to_string(), json!(vk));
    }
    if let Some(t) = text {
        down.insert("text".to_string(), json!(t));
    }
    browser
        .command("Input.dispatchKeyEvent", Value::Object(down), true)
        .await?;
    let mut up = serde_json::Map::new();
    up.insert("type".to_string(), json!("keyUp"));
    up.insert("key".to_string(), json!(k));
    if !code.is_empty() {
        up.insert("code".to_string(), json!(code));
    }
    if vk != 0 {
        up.insert("windowsVirtualKeyCode".to_string(), json!(vk));
        up.insert("nativeVirtualKeyCode".to_string(), json!(vk));
    }
    browser
        .command("Input.dispatchKeyEvent", Value::Object(up), true)
        .await?;
    Ok(ok_text(
        json!({"ok": true, "readback": key_readback(browser).await}).to_string(),
    ))
}

async fn tool_key_combo(browser: &Browser, key: &str) -> Result<Value, ToolErr> {
    fn unknown(k: &str) -> ToolErr {
        ToolErr::typed(
            format!(
                "key: unknown key '{k}' (not a recognized key name, modifier, or single character)"
            ),
            json!({"code": ToolCode::InvalidArgs.as_str(), "reason": ToolReason::BadValue.as_str(), "tool": "key", "arg": "key", "want": k}),
        )
    }
    let raw_parts: Vec<String> = key.split('+').map(|s| s.trim().to_string()).collect();
    let (mod_parts, base_str): (Vec<String>, String) =
        if raw_parts.last().map(|s| s.is_empty()).unwrap_or(false) {
            let mods: Vec<String> = raw_parts[..raw_parts.len() - 1]
                .iter()
                .filter(|s| !s.is_empty())
                .cloned()
                .collect();
            if mods.is_empty() {
                let Some(mapped) = key_map("+") else {
                    return Err(unknown(key));
                };
                return tool_key_single(browser, mapped).await;
            }
            (mods, "+".to_string())
        } else {
            let b = raw_parts.last().cloned().unwrap_or_default();
            let m = raw_parts[..raw_parts.len().saturating_sub(1)].to_vec();
            (m, b)
        };
    if mod_parts.iter().any(|s| s.is_empty()) || base_str.is_empty() {
        return Err(unknown(key));
    }
    if mod_parts.is_empty() {
        return Err(unknown(key));
    }
    let mut mods: Vec<(String, String, u32)> = Vec::new();
    let mut mask: u32 = 0;
    for m in &mod_parts {
        match m.to_ascii_lowercase().as_str() {
            "ctrl" | "control" => {
                mask |= 2;
                mods.push(("Control".to_string(), "ControlLeft".to_string(), 17));
            }
            "shift" => {
                mask |= 8;
                mods.push(("Shift".to_string(), "ShiftLeft".to_string(), 16));
            }
            "alt" => {
                mask |= 1;
                mods.push(("Alt".to_string(), "AltLeft".to_string(), 18));
            }
            "meta" | "cmd" | "command" => {
                mask |= 4;
                mods.push(("Meta".to_string(), "MetaLeft".to_string(), 91));
            }
            _ => return Err(unknown(key)),
        }
    }
    let Some((bk, bcode, bvk, btext)) = key_map(&base_str) else {
        return Err(unknown(key));
    };
    let raw_base = mask & 0x7 != 0;
    let mut seq: Vec<Value> = Vec::new();
    for (k, code, vk) in &mods {
        let mut p = serde_json::Map::new();
        p.insert("type".to_string(), json!("keyDown"));
        p.insert("key".to_string(), json!(k));
        if !code.is_empty() {
            p.insert("code".to_string(), json!(code));
        }
        if *vk != 0 {
            p.insert("windowsVirtualKeyCode".to_string(), json!(vk));
            p.insert("nativeVirtualKeyCode".to_string(), json!(vk));
        }
        p.insert("modifiers".to_string(), json!(mask));
        seq.push(Value::Object(p));
    }
    {
        let mut p = serde_json::Map::new();
        p.insert(
            "type".to_string(),
            json!(if raw_base { "rawKeyDown" } else { "keyDown" }),
        );
        p.insert("key".to_string(), json!(bk));
        if !bcode.is_empty() {
            p.insert("code".to_string(), json!(bcode));
        }
        if bvk != 0 {
            p.insert("windowsVirtualKeyCode".to_string(), json!(bvk));
            p.insert("nativeVirtualKeyCode".to_string(), json!(bvk));
        }
        if !raw_base {
            if let Some(t) = btext {
                p.insert("text".to_string(), json!(t));
            }
        }
        p.insert("modifiers".to_string(), json!(mask));
        seq.push(Value::Object(p));
    }
    {
        let mut p = serde_json::Map::new();
        p.insert("type".to_string(), json!("keyUp"));
        p.insert("key".to_string(), json!(bk));
        if !bcode.is_empty() {
            p.insert("code".to_string(), json!(bcode));
        }
        if bvk != 0 {
            p.insert("windowsVirtualKeyCode".to_string(), json!(bvk));
            p.insert("nativeVirtualKeyCode".to_string(), json!(bvk));
        }
        p.insert("modifiers".to_string(), json!(mask));
        seq.push(Value::Object(p));
    }
    for (k, code, vk) in mods.iter().rev() {
        let mut p = serde_json::Map::new();
        p.insert("type".to_string(), json!("keyUp"));
        p.insert("key".to_string(), json!(k));
        if !code.is_empty() {
            p.insert("code".to_string(), json!(code));
        }
        if *vk != 0 {
            p.insert("windowsVirtualKeyCode".to_string(), json!(vk));
            p.insert("nativeVirtualKeyCode".to_string(), json!(vk));
        }
        p.insert("modifiers".to_string(), json!(mask));
        seq.push(Value::Object(p));
    }
    for params in seq {
        browser
            .command("Input.dispatchKeyEvent", params, true)
            .await
            .map_err(ToolErr::from)?;
    }
    Ok(ok_text(
        json!({"ok": true, "readback": key_readback(browser).await}).to_string(),
    ))
}

async fn tool_key_single(
    browser: &Browser,
    mapped: (String, String, u32, Option<String>),
) -> Result<Value, ToolErr> {
    let (k, code, vk, text) = mapped;
    let mut down = serde_json::Map::new();
    down.insert("type".to_string(), json!("keyDown"));
    down.insert("key".to_string(), json!(k));
    if !code.is_empty() {
        down.insert("code".to_string(), json!(code));
    }
    if vk != 0 {
        down.insert("windowsVirtualKeyCode".to_string(), json!(vk));
        down.insert("nativeVirtualKeyCode".to_string(), json!(vk));
    }
    if let Some(t) = text {
        down.insert("text".to_string(), json!(t));
    }
    browser
        .command("Input.dispatchKeyEvent", Value::Object(down), true)
        .await?;
    let mut up = serde_json::Map::new();
    up.insert("type".to_string(), json!("keyUp"));
    up.insert("key".to_string(), json!(k));
    if !code.is_empty() {
        up.insert("code".to_string(), json!(code));
    }
    if vk != 0 {
        up.insert("windowsVirtualKeyCode".to_string(), json!(vk));
        up.insert("nativeVirtualKeyCode".to_string(), json!(vk));
    }
    browser
        .command("Input.dispatchKeyEvent", Value::Object(up), true)
        .await?;
    Ok(ok_text(
        json!({"ok": true, "readback": key_readback(browser).await}).to_string(),
    ))
}

async fn tool_storage(browser: &Browser, args: &Value) -> Result<Value, ToolErr> {
    let action = args.get("action").and_then(|v| v.as_str()).unwrap_or("get");
    if !["get", "set", "clear", "save", "load"].contains(&action) {
        return Err(ToolErr::typed(
            format!("storage: unknown action '{action}' (get|set|clear|save|load)"),
            json!({"code": ToolCode::InvalidArgs.as_str(), "reason": ToolReason::UnknownAction.as_str(), "tool": "storage"}),
        ));
    }
    let scope = args.get("scope").and_then(|v| v.as_str()).unwrap_or("all");
    let want_cookies = matches!(scope, "cookies" | "all");
    let want_local = matches!(scope, "localStorage" | "all");
    let want_session = matches!(scope, "sessionStorage" | "all");
    if !(want_cookies || want_local || want_session) {
        return Err(ToolErr::typed(
            format!("storage: unknown scope '{scope}' (cookies|localStorage|sessionStorage|all)"),
            json!({"code": ToolCode::InvalidArgs.as_str(), "reason": ToolReason::BadValue.as_str(), "tool": "storage", "arg": "scope", "want": scope}),
        ));
    }
    let pair = browser
        .eval("JSON.stringify([window.location.href, window.location.origin])")
        .await
        .map_err(ToolErr::from)?;
    let (url, origin) = match pair
        .as_str()
        .and_then(|s| serde_json::from_str::<Value>(s).ok())
    {
        Some(v) => (
            v.get(0).and_then(|x| x.as_str()).unwrap_or("").to_string(),
            v.get(1).and_then(|x| x.as_str()).unwrap_or("").to_string(),
        ),
        None => (String::new(), String::new()),
    };
    let req = StorageReq {
        browser,
        scope,
        want_cookies,
        want_local,
        want_session,
        url: &url,
        origin: &origin,
    };
    match action {
        "get" => storage_get(&req, flag(args, "allSites"), flag(args, "redact")).await,
        "set" => storage_set(&req, args).await,
        "clear" => storage_clear(&req, args, flag(args, "allSites")).await,
        "save" => storage_save(&req, args, flag(args, "allSites")).await,
        _ => storage_load(&req, args).await,
    }
}

struct StorageReq<'a> {
    browser: &'a Browser,
    scope: &'a str,
    want_cookies: bool,
    want_local: bool,
    want_session: bool,
    url: &'a str,
    origin: &'a str,
}

fn flag(args: &Value, key: &str) -> bool {
    args.get(key).and_then(|v| v.as_bool()).unwrap_or(false)
}

fn opaque_err() -> ToolErr {
    ToolErr::typed(
        "storage: web storage is blocked on this page (opaque origin: no origin to scope it to)"
            .to_string(),
        json!({"code": ToolCode::InvalidTarget.as_str(), "reason": ToolReason::OpaqueOrigin.as_str(), "tool": "storage"}),
    )
}

async fn storage_realm_ok(
    browser: &Browser,
    want_local: bool,
    want_session: bool,
) -> Result<(), ToolErr> {
    let expr = match (want_local, want_session) {
        (true, true) => "(() => { try { void localStorage.length; void sessionStorage.length; return 'ok'; } catch (e) { return 'GLADIUS_OPAQUE'; } })()",
        (true, false) => "(() => { try { void localStorage.length; return 'ok'; } catch (e) { return 'GLADIUS_OPAQUE'; } })()",
        _ => "(() => { try { void sessionStorage.length; return 'ok'; } catch (e) { return 'GLADIUS_OPAQUE'; } })()",
    };
    match browser.eval(expr).await.map_err(ToolErr::from)?.as_str() {
        Some("GLADIUS_OPAQUE") => Err(opaque_err()),
        _ => Ok(()),
    }
}

async fn read_storage_maps(
    browser: &Browser,
) -> Result<
    (
        std::collections::BTreeMap<String, String>,
        std::collections::BTreeMap<String, String>,
    ),
    ToolErr,
> {
    let v = browser.eval("(() => { try { const dump = (s) => { const o = Object.create(null); for (let i = 0; i < s.length; i++) { const k = s.key(i); o[k] = s.getItem(k); } return o; }; return JSON.stringify({local: dump(localStorage), session: dump(sessionStorage)}); } catch (e) { return 'GLADIUS_OPAQUE'; } })()").await.map_err(ToolErr::from)?;
    if v.as_str() == Some("GLADIUS_OPAQUE") {
        return Err(opaque_err());
    }
    let parsed: Value = serde_json::from_str(v.as_str().unwrap_or("{}"))
        .map_err(|_| "storage: unreadable web storage".to_string())?;
    let conv = |key: &str| {
        parsed
            .get(key)
            .and_then(|x| x.as_object())
            .map(|o| {
                o.iter()
                    .filter_map(|(k, val)| val.as_str().map(|s| (k.clone(), s.to_string())))
                    .collect()
            })
            .unwrap_or_default()
    };
    Ok((conv("local"), conv("session")))
}

fn shape_cookie(c: &Value, redact: bool) -> Value {
    json!({
        "name": c.get("name").cloned().unwrap_or(Value::Null),
        "value": if redact { json!("Ã”Ã‡Ã³Ã”Ã‡Ã³Ã”Ã‡Ã³Ã”Ã‡Ã³") } else { c.get("value").cloned().unwrap_or(Value::Null) },
        "domain": c.get("domain").cloned().unwrap_or(Value::Null),
        "path": c.get("path").cloned().unwrap_or(Value::Null),
        "secure": c.get("secure").and_then(|v| v.as_bool()).unwrap_or(false),
        "httpOnly": c.get("httpOnly").and_then(|v| v.as_bool()).unwrap_or(false),
        "sameSite": c.get("sameSite").cloned().unwrap_or(Value::Null),
        "expires": c.get("expires").cloned().unwrap_or(Value::Null),
    })
}

fn lifetime_note(want_session: bool) -> Value {
    if want_session {
        json!("sessionStorage is tab-scoped and clears with the tab; localStorage persists across reloads")
    } else {
        Value::Null
    }
}

async fn storage_get(r: &StorageReq<'_>, all_sites: bool, redact: bool) -> Result<Value, ToolErr> {
    let StorageReq {
        browser,
        scope,
        want_cookies,
        want_local,
        want_session,
        url,
        origin,
    } = *r;
    if want_local || want_session {
        storage_realm_ok(browser, want_local, want_session).await?;
    }
    let raw: Vec<Value> = if want_cookies {
        let r = if all_sites {
            browser
                .cdp_raw("Storage.getCookies", json!({}), None)
                .await
                .map_err(ToolErr::from)?
        } else {
            browser
                .command("Network.getCookies", json!({"urls": [url]}), true)
                .await
                .map_err(ToolErr::from)?
        };
        r.get("cookies")
            .and_then(|v| v.as_array())
            .cloned()
            .unwrap_or_default()
    } else {
        Vec::new()
    };
    let (local, session) = if want_local || want_session {
        read_storage_maps(browser).await?
    } else {
        (Default::default(), Default::default())
    };
    let mask = |m: &std::collections::BTreeMap<String, String>| -> Value {
        if redact {
            json!(m
                .keys()
                .map(|k| (k.clone(), json!("Ã”Ã‡Ã³Ã”Ã‡Ã³Ã”Ã‡Ã³Ã”Ã‡Ã³")))
                .collect::<serde_json::Map<String, Value>>())
        } else {
            json!(m)
        }
    };
    let mut out = serde_json::Map::new();
    out.insert("ok".to_string(), json!(true));
    out.insert("action".to_string(), json!("get"));
    out.insert("scope".to_string(), json!(scope));
    out.insert("url".to_string(), json!(url));
    out.insert("origin".to_string(), json!(origin));
    if want_cookies {
        out.insert(
            "cookies".to_string(),
            json!(raw
                .iter()
                .map(|c| shape_cookie(c, redact))
                .collect::<Vec<_>>()),
        );
    }
    if want_local {
        out.insert("localStorage".to_string(), mask(&local));
    }
    if want_session {
        out.insert("sessionStorage".to_string(), mask(&session));
    }
    out.insert(
        "counts".to_string(),
        json!({
            "cookies": raw.len(),
            "localStorage": local.len(),
            "sessionStorage": session.len(),
        }),
    );
    out.insert("redacted".to_string(), json!(redact));
    let note = lifetime_note(want_session);
    if !note.is_null() {
        out.insert("note".to_string(), note);
    }
    Ok(ok_text(Value::Object(out).to_string()))
}

struct SetCookie {
    name: String,
    value: String,
    url: Option<String>,
    domain: Option<String>,
    path: Option<String>,
    secure: bool,
    http_only: bool,
    same_site: Option<String>,
    expires: Option<f64>,
}

fn bad_cookie(what: &str) -> ToolErr {
    ToolErr::typed(
        format!("storage: bad cookie entry ({what}; need name+value strings)"),
        json!({"code": ToolCode::InvalidArgs.as_str(), "reason": ToolReason::BadValue.as_str(), "tool": "storage", "arg": "cookies"}),
    )
}

fn parse_set_cookie(c: &Value) -> Result<SetCookie, ToolErr> {
    let obj = c.as_object().ok_or_else(|| bad_cookie("not an object"))?;
    let name = obj
        .get("name")
        .and_then(|v| v.as_str())
        .ok_or_else(|| bad_cookie("missing name"))?
        .to_string();
    let value = obj
        .get("value")
        .and_then(|v| v.as_str())
        .ok_or_else(|| bad_cookie("missing value"))?
        .to_string();
    let opt_str = |key: &str| -> Result<Option<String>, ToolErr> {
        match obj.get(key) {
            None | Some(Value::Null) => Ok(None),
            Some(Value::String(s)) => Ok(Some(s.clone())),
            _ => Err(bad_cookie(&format!("bad {key}"))),
        }
    };
    let opt_bool = |key: &str| -> Result<bool, ToolErr> {
        match obj.get(key) {
            None | Some(Value::Null) => Ok(false),
            Some(Value::Bool(b)) => Ok(*b),
            _ => Err(bad_cookie(&format!("bad {key}"))),
        }
    };
    let same_site = match opt_str("sameSite")? {
        None => None,
        Some(s) => Some(match s.to_ascii_lowercase().as_str() {
            "strict" => "Strict".to_string(),
            "lax" => "Lax".to_string(),
            "none" => "None".to_string(),
            _ => {
                return Err(ToolErr::typed(
                    format!("storage: bad cookie sameSite '{s}' (want Strict|Lax|None)"),
                    json!({"code": ToolCode::InvalidArgs.as_str(), "reason": ToolReason::BadValue.as_str(), "tool": "storage", "arg": "cookies"}),
                ));
            }
        }),
    };
    let secure = opt_bool("secure")?;
    if same_site.as_deref() == Some("None") && !secure {
        return Err(ToolErr::typed(
            "storage: Secure is required with SameSite=None".to_string(),
            json!({"code": ToolCode::InvalidArgs.as_str(), "reason": ToolReason::BadValue.as_str(), "tool": "storage", "arg": "cookies"}),
        ));
    }
    let expires = match obj.get("expires") {
        None | Some(Value::Null) => None,
        Some(v) => match v.as_f64() {
            Some(f) if f.is_finite() => Some(f),
            _ => return Err(bad_cookie("bad expires")),
        },
    };
    Ok(SetCookie {
        name,
        value,
        url: opt_str("url")?,
        domain: opt_str("domain")?,
        path: opt_str("path")?,
        secure,
        http_only: opt_bool("httpOnly")?,
        same_site,
        expires,
    })
}

fn cookie_matches(stored: &Value, name: &str, value: &str, domain: &str, path: &str) -> bool {
    if stored.get("name").and_then(|v| v.as_str()) != Some(name) {
        return false;
    }
    if stored.get("value").and_then(|v| v.as_str()) != Some(value) {
        return false;
    }
    if !domain.is_empty() {
        let sd = stored
            .get("domain")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .trim_start_matches('.');
        if sd != domain.trim_start_matches('.') {
            return false;
        }
    }
    if !path.is_empty() {
        let sp = stored.get("path").and_then(|v| v.as_str()).unwrap_or("");
        if sp != path {
            return false;
        }
    }
    true
}

async fn apply_cookies(
    browser: &Browser,
    default_url: &str,
    cookies: &[SetCookie],
) -> Result<(usize, Vec<Value>), ToolErr> {
    let mut failed = Vec::new();
    for c in cookies {
        let mut params = serde_json::Map::new();
        params.insert("name".to_string(), json!(c.name));
        params.insert("value".to_string(), json!(c.value));
        params.insert(
            "url".to_string(),
            json!(c.url.clone().unwrap_or_else(|| default_url.to_string())),
        );
        if let Some(d) = &c.domain {
            params.insert("domain".to_string(), json!(d));
        }
        if let Some(p) = &c.path {
            params.insert("path".to_string(), json!(p));
        }
        if c.secure {
            params.insert("secure".to_string(), json!(true));
        }
        if c.http_only {
            params.insert("httpOnly".to_string(), json!(true));
        }
        if let Some(s) = &c.same_site {
            params.insert("sameSite".to_string(), json!(s));
        }
        if let Some(e) = c.expires {
            params.insert("expires".to_string(), json!(e));
        }
        match browser
            .command("Network.setCookie", Value::Object(params), true)
            .await
        {
            Ok(r) if r.get("success").and_then(|v| v.as_bool()) == Some(true) => {}
            _ => failed.push(json!({
                "cookie": c.name,
                "domain": c.domain.clone().unwrap_or_default(),
                "reason": ToolReason::SetFailed.as_str(),
            })),
        }
    }
    if !cookies.is_empty() {
        let live = browser
            .cdp_raw("Storage.getCookies", json!({}), None)
            .await
            .map_err(ToolErr::from)?;
        let jar = live
            .get("cookies")
            .and_then(|v| v.as_array())
            .cloned()
            .unwrap_or_default();
        for c in cookies {
            if failed
                .iter()
                .any(|f| f.get("cookie").and_then(|v| v.as_str()) == Some(c.name.as_str()))
            {
                continue;
            }
            let dom = c.domain.clone().unwrap_or_default();
            let pth = c.path.clone().unwrap_or_default();
            if !jar
                .iter()
                .any(|s| cookie_matches(s, &c.name, &c.value, &dom, &pth))
            {
                failed.push(json!({
                    "cookie": c.name,
                    "domain": dom,
                    "reason": ToolReason::NotStored.as_str(),
                }));
            }
        }
    }
    let applied = cookies.len().saturating_sub(failed.len());
    Ok((applied, failed))
}

fn cookie_rejected(first: &Value, failed: &[Value]) -> ToolErr {
    ToolErr::typed(
        format!(
            "storage: cookie rejected (not stored): {}",
            first.get("cookie").and_then(|v| v.as_str()).unwrap_or("?")
        ),
        json!({
            "code": ToolCode::CookieRejected.as_str(),
            "reason": ToolReason::Rejected.as_str(),
            "tool": "storage",
            "cookie": first.get("cookie").cloned().unwrap_or(Value::Null),
            "domain": first.get("domain").cloned().unwrap_or(Value::Null),
            "failed": failed,
        }),
    )
}

fn parse_items(v: Option<&Value>) -> Result<std::collections::BTreeMap<String, String>, ToolErr> {
    let Some(obj) = v else {
        return Ok(Default::default());
    };
    let map = obj.as_object().ok_or_else(|| {
        ToolErr::typed(
            "storage: 'items' must be an object (key->value strings)".to_string(),
            json!({"code": ToolCode::InvalidArgs.as_str(), "reason": ToolReason::BadValue.as_str(), "tool": "storage", "arg": "items"}),
        )
    })?;
    let mut out = std::collections::BTreeMap::new();
    for (k, val) in map {
        match val.as_str() {
            Some(s) => {
                out.insert(k.clone(), s.to_string());
            }
            None => {
                return Err(ToolErr::typed(
                    format!("storage: bad item value for key '{k}' (want a string)"),
                    json!({"code": ToolCode::InvalidArgs.as_str(), "reason": ToolReason::BadValue.as_str(), "tool": "storage", "arg": "items"}),
                ));
            }
        }
    }
    Ok(out)
}

async fn apply_items(
    browser: &Browser,
    local: bool,
    items: &std::collections::BTreeMap<String, String>,
) -> Result<(usize, Vec<Value>), ToolErr> {
    if items.is_empty() {
        return Ok((0, Vec::new()));
    }
    let scope = if local {
        "localStorage"
    } else {
        "sessionStorage"
    };
    let store = if local {
        "localStorage"
    } else {
        "sessionStorage"
    };
    let pairs: Vec<(&String, &String)> = items.iter().collect();
    let lit = serde_json::to_string(&pairs).map_err(|e| e.to_string())?;
    let expr = format!("((pairs) => {{ const s = {store}; const failed = []; for (const [k, v] of pairs) {{ try {{ s.setItem(k, v); }} catch (e) {{ failed.push(k); }} }} return JSON.stringify({{failed}}); }})({lit})");
    let v = browser.eval(&expr).await.map_err(ToolErr::from)?;
    let keys: Vec<String> = v
        .as_str()
        .and_then(|s| serde_json::from_str::<Value>(s).ok())
        .and_then(|p| {
            p.get("failed").and_then(|f| f.as_array()).map(|a| {
                a.iter()
                    .filter_map(|x| x.as_str().map(|s| s.to_string()))
                    .collect()
            })
        })
        .unwrap_or_default();
    let failed: Vec<Value> = keys
        .into_iter()
        .map(|k| json!({"scope": scope, "key": k, "reason": ToolReason::NotStored.as_str()}))
        .collect();
    Ok((items.len().saturating_sub(failed.len()), failed))
}

async fn storage_set(r: &StorageReq<'_>, args: &Value) -> Result<Value, ToolErr> {
    let StorageReq {
        browser,
        scope,
        want_cookies,
        want_local,
        want_session,
        url,
        origin,
    } = *r;
    let mut cookies = Vec::new();
    if want_cookies {
        match args.get("cookies") {
            None => {}
            Some(Value::Array(a)) => {
                for c in a {
                    cookies.push(parse_set_cookie(c)?);
                }
            }
            _ => {
                return Err(ToolErr::typed(
                    "storage: 'cookies' must be an array of {name, value, ...}".to_string(),
                    json!({"code": ToolCode::InvalidArgs.as_str(), "reason": ToolReason::BadValue.as_str(), "tool": "storage", "arg": "cookies"}),
                ));
            }
        }
    }
    let items = parse_items(args.get("items"))?;
    let has_cookies = want_cookies && !cookies.is_empty();
    let has_items = (want_local || want_session) && !items.is_empty();
    if !has_cookies && !has_items {
        return Err(ToolErr::typed(
            "storage: set needs 'cookies' and/or 'items'".to_string(),
            json!({"code": ToolCode::InvalidArgs.as_str(), "reason": ToolReason::NeedOption.as_str(), "tool": "storage"}),
        ));
    }
    if want_local || want_session {
        storage_realm_ok(browser, want_local, want_session).await?;
    }
    let (applied_cookies, mut failed) = if has_cookies {
        apply_cookies(browser, url, &cookies).await?
    } else {
        (0, Vec::new())
    };
    let (applied_local, failed_local) = if want_local {
        apply_items(browser, true, &items).await?
    } else {
        (0, Vec::new())
    };
    let (applied_session, failed_session) = if want_session {
        apply_items(browser, false, &items).await?
    } else {
        (0, Vec::new())
    };
    failed.extend(failed_local);
    failed.extend(failed_session);
    if !failed.is_empty() {
        if let Some(first) = failed.iter().find(|f| f.get("cookie").is_some()) {
            return Err(cookie_rejected(first, &failed));
        }
        return Err(ToolErr::fallback(format!(
            "storage: {} web-storage item(s) not stored",
            failed.len()
        )));
    }
    Ok(ok_text(
        json!({
            "ok": true, "action": "set", "scope": scope, "url": url, "origin": origin,
            "set": {"cookies": applied_cookies, "localStorage": applied_local, "sessionStorage": applied_session},
            "failed": [],
        })
        .to_string(),
    ))
}

async fn storage_clear(
    r: &StorageReq<'_>,
    args: &Value,
    all_sites: bool,
) -> Result<Value, ToolErr> {
    let StorageReq {
        browser,
        scope,
        want_cookies,
        want_local,
        want_session,
        url,
        origin,
    } = *r;
    let mut cleared = (0usize, 0usize, 0usize);
    if want_cookies {
        if all_sites {
            if crate::browser::cdp_url_override().is_some() && !flag(args, "confirm") {
                return Err(ToolErr::typed(
                    "storage: clear with allSites:true on an attached engine needs confirm:true (browser-wide cookie wipe)".to_string(),
                    json!({"code": ToolCode::InvalidArgs.as_str(), "reason": ToolReason::MissingArg.as_str(), "tool": "storage", "arg": "confirm"}),
                ));
            }
            let before = browser
                .cdp_raw("Storage.getCookies", json!({}), None)
                .await
                .map_err(ToolErr::from)?;
            cleared.0 = before
                .get("cookies")
                .and_then(|v| v.as_array())
                .map(|a| a.len())
                .unwrap_or(0);
            browser
                .cdp_raw("Storage.clearCookies", json!({}), None)
                .await
                .map_err(ToolErr::from)?;
        } else {
            let live = browser
                .command("Network.getCookies", json!({"urls": [url]}), true)
                .await
                .map_err(ToolErr::from)?;
            let jar = live
                .get("cookies")
                .and_then(|v| v.as_array())
                .cloned()
                .unwrap_or_default();
            for c in &jar {
                if let Some(name) = c.get("name").and_then(|v| v.as_str()) {
                    browser
                        .command(
                            "Network.deleteCookies",
                            json!({"name": name, "url": url}),
                            true,
                        )
                        .await
                        .map_err(ToolErr::from)?;
                    cleared.0 += 1;
                }
            }
        }
    }
    if want_local || want_session {
        storage_realm_ok(browser, want_local, want_session).await?;
        if want_local {
            let v = browser.eval("(() => { try { const n = localStorage.length; localStorage.clear(); return n; } catch (e) { return 'GLADIUS_OPAQUE'; } })()").await.map_err(ToolErr::from)?;
            if v.as_str() == Some("GLADIUS_OPAQUE") {
                return Err(opaque_err());
            }
            cleared.1 = v.as_i64().unwrap_or(0).max(0) as usize;
        }
        if want_session {
            let v = browser.eval("(() => { try { const n = sessionStorage.length; sessionStorage.clear(); return n; } catch (e) { return 'GLADIUS_OPAQUE'; } })()").await.map_err(ToolErr::from)?;
            if v.as_str() == Some("GLADIUS_OPAQUE") {
                return Err(opaque_err());
            }
            cleared.2 = v.as_i64().unwrap_or(0).max(0) as usize;
        }
    }
    let mut out = serde_json::Map::new();
    out.insert("ok".to_string(), json!(true));
    out.insert("action".to_string(), json!("clear"));
    out.insert("scope".to_string(), json!(scope));
    out.insert("url".to_string(), json!(url));
    out.insert("origin".to_string(), json!(origin));
    out.insert(
        "cleared".to_string(),
        json!({"cookies": cleared.0, "localStorage": cleared.1, "sessionStorage": cleared.2}),
    );
    let note = lifetime_note(want_session);
    if !note.is_null() {
        out.insert("note".to_string(), note);
    }
    Ok(ok_text(Value::Object(out).to_string()))
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

async fn storage_save(r: &StorageReq<'_>, args: &Value, all_sites: bool) -> Result<Value, ToolErr> {
    let StorageReq {
        browser,
        scope,
        want_cookies,
        want_local,
        want_session,
        url,
        origin,
    } = *r;
    let path = match args.get("path").and_then(|v| v.as_str()) {
        Some(p) => p.to_string(),
        None => {
            return Err(ToolErr::typed(
                "storage: save needs required arg 'path'".to_string(),
                json!({"code": ToolCode::InvalidArgs.as_str(), "reason": ToolReason::MissingArg.as_str(), "tool": "storage"}),
            ));
        }
    };
    let dest = std::path::Path::new(&path);
    if let Some(parent) = dest.parent() {
        if !parent.as_os_str().is_empty() && !parent.is_dir() {
            return Err(ToolErr::typed(
                format!(
                    "storage: save parent directory does not exist: {}",
                    parent.display()
                ),
                json!({"code": ToolCode::InvalidArgs.as_str(), "reason": ToolReason::BadValue.as_str(), "tool": "storage", "arg": "path"}),
            ));
        }
    }
    if dest.exists() && !flag(args, "overwrite") {
        return Err(ToolErr::typed(
            format!("storage: refusing to overwrite existing file (pass overwrite:true): {path}"),
            json!({"code": ToolCode::InvalidArgs.as_str(), "reason": ToolReason::BadValue.as_str(), "tool": "storage", "arg": "path"}),
        ));
    }
    let cookies: Vec<Value> = if want_cookies {
        let r = if all_sites {
            browser
                .cdp_raw("Storage.getCookies", json!({}), None)
                .await
                .map_err(ToolErr::from)?
        } else {
            browser
                .command("Network.getCookies", json!({"urls": [url]}), true)
                .await
                .map_err(ToolErr::from)?
        };
        r.get("cookies")
            .and_then(|v| v.as_array())
            .cloned()
            .unwrap_or_default()
    } else {
        Vec::new()
    };
    let (local, session) = if want_local || want_session {
        read_storage_maps(browser).await?
    } else {
        (Default::default(), Default::default())
    };
    let doc = json!({
        "gladiusStorage": 1,
        "savedAt": now_ms(),
        "url": url,
        "origin": origin,
        "cookies": if want_cookies { cookies.clone() } else { Vec::new() },
        "localStorage": if want_local { json!(local) } else { json!({}) },
        "sessionStorage": if want_session { json!(session) } else { json!({}) },
    });
    let bytes = serde_json::to_string(&doc).map_err(|e| e.to_string())?;
    std::fs::write(dest, &bytes).map_err(|e| format!("storage: save failed: {e}"))?;
    let counts = json!({
        "cookies": cookies.len(),
        "localStorage": local.len(),
        "sessionStorage": session.len(),
    });
    Ok(ok_text(
        json!({
            "ok": true, "action": "save", "scope": scope,
            "url": url, "origin": origin,
            "counts": counts, "path": path, "bytes": bytes.len() as i64,
        })
        .to_string(),
    ))
}

async fn storage_load(r: &StorageReq<'_>, args: &Value) -> Result<Value, ToolErr> {
    let StorageReq {
        browser,
        scope,
        want_cookies,
        want_local,
        want_session,
        url,
        origin,
    } = *r;
    let path = match args.get("path").and_then(|v| v.as_str()) {
        Some(p) => p.to_string(),
        None => {
            return Err(ToolErr::typed(
                "storage: load needs required arg 'path'".to_string(),
                json!({"code": ToolCode::InvalidArgs.as_str(), "reason": ToolReason::MissingArg.as_str(), "tool": "storage"}),
            ));
        }
    };
    let text = match std::fs::read_to_string(&path) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Err(ToolErr::typed(
                format!("storage: file not found: {path}"),
                json!({"code": ToolCode::FileNotFound.as_str(), "reason": ToolReason::MissingPath.as_str(), "tool": "storage", "path": path}),
            ));
        }
        Err(e) => return Err(ToolErr::fallback(format!("storage: load failed: {e}"))),
    };
    let doc: Value = serde_json::from_str(&text).map_err(|_| {
        ToolErr::typed(
            "storage: not valid gladius storage JSON (want {gladiusStorage:1,...})".to_string(),
            json!({"code": ToolCode::InvalidArgs.as_str(), "reason": ToolReason::BadValue.as_str(), "tool": "storage", "arg": "path"}),
        )
    })?;
    if doc.get("gladiusStorage").and_then(|v| v.as_i64()) != Some(1) {
        return Err(ToolErr::typed(
            "storage: unsupported storage version (want gladiusStorage:1)".to_string(),
            json!({"code": ToolCode::InvalidArgs.as_str(), "reason": ToolReason::BadValue.as_str(), "tool": "storage", "arg": "path"}),
        ));
    }
    let file_origin = doc
        .get("origin")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    if file_origin != origin && !flag(args, "force") {
        return Err(ToolErr::typed(
            format!("storage: origin mismatch (file {file_origin} vs current {origin}; pass force:true to apply anyway)"),
            json!({"code": ToolCode::OriginMismatch.as_str(), "reason": ToolReason::Mismatch.as_str(), "tool": "storage", "fileOrigin": file_origin, "origin": origin, "path": path}),
        ));
    }
    let mut cookies = Vec::new();
    let mut failed: Vec<Value> = Vec::new();
    if want_cookies {
        match doc.get("cookies") {
            None | Some(Value::Null) => {}
            Some(Value::Array(a)) => {
                for c in a {
                    match parse_set_cookie(c) {
                        Ok(sc) => cookies.push(sc),
                        Err(_) => failed.push(json!({
                            "cookie": c.get("name").and_then(|v| v.as_str()).unwrap_or("?"),
                            "domain": c.get("domain").and_then(|v| v.as_str()).unwrap_or(""),
                            "reason": ToolReason::BadEntry.as_str(),
                        })),
                    }
                }
            }
            _ => {
                return Err(ToolErr::typed(
                    "storage: bad file cookies (want an array)".to_string(),
                    json!({"code": ToolCode::InvalidArgs.as_str(), "reason": ToolReason::BadValue.as_str(), "tool": "storage", "arg": "path"}),
                ));
            }
        }
    }
    let file_items = |key: &str| -> Result<std::collections::BTreeMap<String, String>, ToolErr> {
        match doc.get(key) {
            None | Some(Value::Null) => Ok(Default::default()),
            Some(v) => parse_items(Some(v)).map_err(|_| {
                ToolErr::typed(
                    format!("storage: bad file {key} (want an object)"),
                    json!({"code": ToolCode::InvalidArgs.as_str(), "reason": ToolReason::BadValue.as_str(), "tool": "storage", "arg": "path"}),
                )
            }),
        }
    };
    let local_items = if want_local {
        file_items("localStorage")?
    } else {
        Default::default()
    };
    let session_items = if want_session {
        file_items("sessionStorage")?
    } else {
        Default::default()
    };
    if (want_local && !local_items.is_empty()) || (want_session && !session_items.is_empty()) {
        storage_realm_ok(browser, want_local, want_session).await?;
    }
    let (applied_cookies, failed_cookies) = if want_cookies && !cookies.is_empty() {
        apply_cookies(browser, url, &cookies).await?
    } else {
        (0, Vec::new())
    };
    failed.extend(failed_cookies);
    let (applied_local, failed_local) = if want_local {
        apply_items(browser, true, &local_items).await?
    } else {
        (0, Vec::new())
    };
    let (applied_session, failed_session) = if want_session {
        apply_items(browser, false, &session_items).await?
    } else {
        (0, Vec::new())
    };
    failed.extend(failed_local);
    failed.extend(failed_session);
    Ok(ok_text(
        json!({
            "ok": true, "action": "load", "scope": scope,
            "url": url, "origin": origin,
            "path": path, "fileOrigin": file_origin,
            "applied": {"cookies": applied_cookies, "localStorage": applied_local, "sessionStorage": applied_session},
            "failed": failed,
        })
        .to_string(),
    ))
}

#[expect(
    clippy::too_many_lines,
    reason = "one validation table per emulated feature keeps the refusal messages identical in shape"
)]
async fn tool_emulate_media(browser: &Browser, args: &Value) -> Result<Value, ToolErr> {
    let table: [(&str, &str, &[&str]); 4] = [
        ("colorScheme", "prefers-color-scheme", &["light", "dark"]),
        (
            "reducedMotion",
            "prefers-reduced-motion",
            &["reduce", "no-preference"],
        ),
        ("forcedColors", "prefers-forced-colors", &["active", "none"]),
        ("contrast", "prefers-contrast", &["more", "no-preference"]),
    ];
    let bad = |arg: &str, detail: String| {
        ToolErr::typed(
            format!("viewport: {detail}"),
            json!({"code": ToolCode::InvalidArgs.as_str(), "reason": ToolReason::BadValue.as_str(), "tool": "viewport", "arg": arg}),
        )
    };
    let state = browser.media_state().await.map_err(ToolErr::from)?;
    let mut media = state
        .get("media")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let mut features: Vec<(String, String)> = Vec::new();
    if let Some(list) = state.get("features").and_then(|v| v.as_array()) {
        for f in list {
            let name = f.get("name").and_then(|v| v.as_str()).unwrap_or("");
            let value = f.get("value").and_then(|v| v.as_str()).unwrap_or("");
            if !name.is_empty() {
                features.push((name.to_string(), value.to_string()));
            }
        }
    }
    let set_feature = |features: &mut Vec<(String, String)>, name: &str, value: &str| {
        if let Some(slot) = features.iter_mut().find(|(n, _)| n == name) {
            slot.1 = value.to_string();
        } else {
            features.push((name.to_string(), value.to_string()));
        }
    };
    let mut applied = serde_json::Map::new();
    let mut cleared: Vec<&str> = Vec::new();
    let mut want_true: Vec<(String, String)> = Vec::new();
    let mut want_false: Vec<(String, String)> = Vec::new();
    for (key, feature, allowed) in table {
        if !args.as_object().is_some_and(|o| o.contains_key(key)) {
            continue;
        }
        match args.get(key) {
            Some(Value::Null) => {
                if let Some((_, prev)) = features.iter().find(|(n, _)| n == feature).cloned() {
                    want_false.push((feature.to_string(), prev));
                }
                features.retain(|(n, _)| n != feature);
                cleared.push(key);
            }
            Some(v) => {
                let Some(value) = v.as_str() else {
                    return Err(bad(
                        key,
                        format!(
                            "'{key}' must be one of {}, or null to clear, got {v}",
                            allowed.join("|")
                        ),
                    ));
                };
                if !allowed.contains(&value) {
                    return Err(bad(
                        key,
                        format!(
                            "'{key}' must be one of {}, or null to clear, got '{value}'",
                            allowed.join("|")
                        ),
                    ));
                }
                set_feature(&mut features, feature, value);
                want_true.push((feature.to_string(), value.to_string()));
                applied.insert(key.to_string(), json!(value));
            }
            None => unreachable!("contains_key checked above"),
        }
    }
    if args.as_object().is_some_and(|o| o.contains_key("media")) {
        match args.get("media") {
            Some(Value::Null) => {
                if !media.is_empty() {
                    want_false.push(("media".to_string(), media.clone()));
                }
                media.clear();
                cleared.push("media");
            }
            Some(v) => {
                let Some(value) = v.as_str() else {
                    return Err(bad(
                        "media",
                        format!("'media' must be screen|print, or null to clear, got {v}"),
                    ));
                };
                if !matches!(value, "screen" | "print") {
                    return Err(bad(
                        "media",
                        format!("'media' must be screen|print, or null to clear, got '{value}'"),
                    ));
                }
                want_true.push(("media".to_string(), value.to_string()));
                media = value.to_string();
                applied.insert("media".to_string(), json!(value));
            }
            None => unreachable!("contains_key checked above"),
        }
    }
    if let Some(obj) = args.get("features").and_then(Value::as_object) {
        for (name, v) in obj {
            match v {
                Value::Null => {
                    if let Some((_, prev)) = features.iter().find(|(n, _)| n == name).cloned() {
                        want_false.push((name.clone(), prev));
                    }
                    features.retain(|(n, _)| n != name);
                    cleared.push(name);
                }
                Value::String(value) => {
                    set_feature(&mut features, name, value);
                    want_true.push((name.clone(), value.clone()));
                    applied.insert(name.clone(), json!(value));
                }
                _ => {
                    return Err(bad(
                        "features",
                        format!(
                            "features['{name}'] must be a string value or null to clear, got {v}"
                        ),
                    ));
                }
            }
        }
    }
    let params = json!({
        "media": media,
        "features": features.iter().map(|(n, v)| json!({"name": n, "value": v})).collect::<Vec<_>>(),
    });
    browser
        .emulate_media_set(params)
        .await
        .map_err(ToolErr::from)?;
    let queries: Vec<String> = want_true
        .iter()
        .chain(want_false.iter())
        .map(|(feature, value)| {
            if feature == "media" {
                serde_json::to_string(value).unwrap_or_else(|_| "\"\"".to_string())
            } else {
                serde_json::to_string(&format!("({feature}: {value})"))
                    .unwrap_or_else(|_| "\"\"".to_string())
            }
        })
        .collect();
    let rb_expr = format!(
        "[{}]",
        queries
            .iter()
            .map(|q| format!("matchMedia({q}).matches"))
            .collect::<Vec<_>>()
            .join(",")
    );
    let rb = if queries.is_empty() {
        json!([])
    } else {
        browser.eval(&rb_expr).await.map_err(ToolErr::from)?
    };
    let read = |i: usize| {
        rb.as_array()
            .and_then(|a| a.get(i))
            .and_then(Value::as_bool)
            .unwrap_or(false)
    };
    let query_index = |feature: &str, value: &str| -> Option<usize> {
        want_true
            .iter()
            .chain(want_false.iter())
            .position(|(f, v)| f == feature && v == value)
    };
    let holds = |(feature, value): &(String, String)| query_index(feature, value).is_some_and(read);
    let matched = want_true.iter().all(holds) && want_false.iter().all(|w| !holds(w));
    let mut readback = serde_json::Map::new();
    for (feature, value) in want_true.iter().chain(want_false.iter()) {
        readback.insert(
            format!("{feature}: {value}"),
            json!(holds(&(feature.clone(), value.clone()))),
        );
    }
    Ok(ok_text(
        json!({
            "applied": Value::Object(applied),
            "cleared": cleared,
            "readback": Value::Object(readback),
            "matched": matched,
        })
        .to_string(),
    ))
}

async fn tool_viewport(browser: &Browser, args: &Value) -> Result<Value, ToolErr> {
    check_unknown(
        "viewport",
        args,
        &[
            "width",
            "height",
            "deviceScaleFactor",
            "mobile",
            "reset",
            "colorScheme",
            "reducedMotion",
            "forcedColors",
            "contrast",
            "media",
            "features",
        ],
    )?;
    let media_keys = [
        "colorScheme",
        "reducedMotion",
        "forcedColors",
        "contrast",
        "media",
        "features",
    ];
    if media_keys
        .iter()
        .any(|k| args.as_object().is_some_and(|o| o.contains_key(*k)))
    {
        return tool_emulate_media(browser, args).await;
    }
    if args.get("reset").and_then(|v| v.as_bool()).unwrap_or(false) {
        browser.viewport_reset().await?;
        let (w, h, dpr) = browser.viewport_readback().await?;
        return Ok(ok_text(
            json!({
                "reset": true,
                "applied": Value::Null,
                "readback": {"innerWidth": w, "innerHeight": h, "devicePixelRatio": dpr},
                "note": "override cleared; the read-back above is the engine default for this page",
            })
            .to_string(),
        ));
    }
    let dim = |name: &str| -> Result<i64, ToolErr> {
        let v = args.get(name).ok_or_else(|| {
            ToolErr::typed(
                format!("viewport: missing required arg '{name}'"),
                json!({"code": ToolCode::InvalidArgs.as_str(), "reason": ToolReason::MissingArg.as_str(), "tool": "viewport"}),
            )
        })?;
        let n = match v.as_i64() {
            Some(n) => n,
            None => match v.as_f64() {
                Some(f) if f.fract() == 0.0 => f as i64,
                _ => {
                    return Err(ToolErr::typed(
                        format!("viewport: '{name}' must be an integer, got {v}"),
                        json!({"code": ToolCode::InvalidArgs.as_str(), "reason": ToolReason::BadValue.as_str(), "tool": "viewport"}),
                    ));
                }
            },
        };
        if n < 1 {
            return Err(ToolErr::typed(
                format!("viewport: '{name}' must be >= 1, got {n}"),
                json!({"code": ToolCode::InvalidArgs.as_str(), "reason": ToolReason::BadValue.as_str(), "tool": "viewport"}),
            ));
        }
        Ok(n)
    };
    let (cur_w, cur_h, cur_dpr) = browser.viewport_readback().await?;
    if args.get("width").is_none() && args.get("height").is_none() {
        return Err(ToolErr::typed(
            "viewport: missing required arg 'width' (pass width and/or height; an omitted dimension keeps its current value)".to_string(),
            json!({"code": ToolCode::InvalidArgs.as_str(), "reason": ToolReason::MissingArg.as_str(), "tool": "viewport"}),
        ));
    }
    let width = match args.get("width") {
        Some(_) => dim("width")?,
        None => cur_w,
    };
    let height = match args.get("height") {
        Some(_) => dim("height")?,
        None => cur_h,
    };
    let dsf = match args.get("deviceScaleFactor") {
        None | Some(Value::Null) => cur_dpr,
        Some(v) => match v.as_f64() {
            Some(f) if f > 0.0 => f,
            _ => {
                return Err(ToolErr::typed(
                    format!("viewport: 'deviceScaleFactor' must be a number > 0, got {v}"),
                    json!({"code": ToolCode::InvalidArgs.as_str(), "reason": ToolReason::BadValue.as_str(), "tool": "viewport"}),
                ));
            }
        },
    };
    let mobile = args
        .get("mobile")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let params = json!({
        "width": width,
        "height": height,
        "deviceScaleFactor": dsf,
        "mobile": mobile,
    });
    browser.viewport_set(params).await?;
    let (w, h, dpr) = browser.viewport_readback().await?;
    Ok(ok_text(
        json!({
            "applied": {
                "width": width,
                "height": height,
                "deviceScaleFactor": dsf,
                "mobile": mobile,
            },
            "readback": {"innerWidth": w, "innerHeight": h, "devicePixelRatio": dpr},
            "matched": w == width && h == height,
        })
        .to_string(),
    ))
}

async fn tool_tabs(
    browser: &Browser,
    action: &str,
    url: Option<&str>,
    index: Option<i64>,
    target_id: Option<&str>,
    title_contains: Option<&str>,
) -> Result<Value, ToolErr> {
    let to_usize = |i: Option<i64>| -> Result<usize, ToolErr> {
        match i {
            Some(n) if n >= 0 => Ok(n as usize),
            Some(n) => Err(ToolErr::typed(
                format!("tabs: bad index {n}"),
                json!({"code": ToolCode::InvalidArgs.as_str(), "reason": ToolReason::BadIndex.as_str(), "tool": "tabs"}),
            )),
            None => Err(ToolErr::typed(
                "tabs: missing required arg 'index'".to_string(),
                json!({"code": ToolCode::InvalidArgs.as_str(), "reason": ToolReason::MissingArg.as_str(), "tool": "tabs"}),
            )),
        }
    };
    let named_index: Option<usize> = if index.is_none()
        && (target_id.is_some() || title_contains.is_some())
    {
        let list = browser.tabs_list().await.map_err(tabs_err)?;
        let tabs = list
            .get("tabs")
            .and_then(|v| v.as_array())
            .cloned()
            .unwrap_or_default();
        let by_tid: Vec<&Value> = tabs
            .iter()
            .filter(|t| {
                target_id
                    .is_some_and(|want| t.get("targetId").and_then(Value::as_str) == Some(want))
            })
            .collect();
        if target_id.is_some() && by_tid.is_empty() {
            return Err(ToolErr::typed(
                format!("tabs: no tab with targetId '{target_id:?}'"),
                json!({"code": ToolCode::InvalidTarget.as_str(), "reason": ToolReason::NotFound.as_str(), "tool": "tabs"}),
            ));
        }
        let by_title: Vec<&Value> = tabs
            .iter()
            .filter(|t| {
                title_contains.is_some_and(|want| {
                    t.get("title")
                        .and_then(Value::as_str)
                        .is_some_and(|title| title.to_lowercase().contains(&want.to_lowercase()))
                })
            })
            .collect();
        if title_contains.is_some() && by_title.is_empty() {
            return Err(ToolErr::typed(
                format!("tabs: no tab title contains '{title_contains:?}'"),
                json!({"code": ToolCode::InvalidTarget.as_str(), "reason": ToolReason::NotFound.as_str(), "tool": "tabs"}),
            ));
        }
        let pool: Vec<&Value> = if !by_tid.is_empty() {
            by_tid
        } else if !by_title.is_empty() {
            by_title
        } else {
            tabs.iter().collect()
        };
        match pool.len() {
            1 => Some(pool[0].get("index").and_then(Value::as_u64).unwrap_or(0) as usize),
            n => {
                return Err(ToolErr::typed(
                    format!("tabs: {n} tabs match; pass index or a unique targetId/titleContains"),
                    json!({"code": ToolCode::InvalidTarget.as_str(), "reason": ToolReason::AmbiguousTarget.as_str(), "tool": "tabs"}),
                ))
            }
        }
    } else {
        None
    };
    let era_index = |idx: Option<i64>, named: Option<usize>| -> Result<usize, ToolErr> {
        match named {
            Some(n) => Ok(n),
            None => to_usize(idx),
        }
    };
    let inner = match action {
        "list" => browser.tabs_list().await.map_err(tabs_err)?,
        "new" => browser.tabs_new(url).await.map_err(tabs_err)?,
        "select" => browser
            .tabs_select(era_index(index, named_index)?)
            .await
            .map_err(tabs_err)?,
        "close" => browser
            .tabs_close(era_index(index, named_index)?)
            .await
            .map_err(tabs_err)?,
        other => {
            return Err(ToolErr::typed(
                format!("tabs: unknown action '{other}'"),
                json!({"code": ToolCode::InvalidArgs.as_str(), "reason": ToolReason::UnknownAction.as_str(), "tool": "tabs"}),
            ))
        }
    };
    Ok(ok_text(inner.to_string()))
}

fn tabs_err(e: String) -> ToolErr {
    if e.starts_with("tabs: no tab at index ") {
        ToolErr::typed(
            e,
            json!({"code": ToolCode::InvalidTarget.as_str(), "reason": ToolReason::NotFound.as_str(), "tool": "tabs"}),
        )
    } else {
        ToolErr::fallback(e)
    }
}

async fn tool_targets(
    browser: &Browser,
    action: &str,
    target: Option<&str>,
) -> Result<Value, ToolErr> {
    match action {
        "list" => {
            let frames = browser
                .frame_tree()
                .await
                .map_err(targets_err)?
                .get("frames")
                .cloned()
                .unwrap_or(json!([]));
            let mut merged = browser.targets_all().await.map_err(targets_err)?;
            if let Some(obj) = merged.as_object_mut() {
                obj.insert("frames".to_string(), frames);
            }
            Ok(ok_text(merged.to_string()))
        }
        "select" => {
            let tid = match target {
                Some(t) => t,
                None => {
                    return Err(ToolErr::typed(
                        "targets: missing required arg 'target' (CDP targetId)".to_string(),
                        json!({"code": ToolCode::InvalidArgs.as_str(), "reason": ToolReason::MissingArg.as_str(), "tool": "targets"}),
                    ));
                }
            };
            let inner = browser.select_target(tid).await.map_err(targets_err)?;
            Ok(ok_text(inner.to_string()))
        }
        other => Err(ToolErr::typed(
            format!("targets: unknown action '{other}' (list|select)"),
            json!({"code": ToolCode::InvalidArgs.as_str(), "reason": ToolReason::UnknownAction.as_str(), "tool": "targets"}),
        )),
    }
}

fn targets_err(e: String) -> ToolErr {
    if e.starts_with("targets: no target with id ") {
        ToolErr::typed(
            e,
            json!({"code": ToolCode::InvalidTarget.as_str(), "reason": ToolReason::NotFound.as_str(), "tool": "targets"}),
        )
    } else if e.contains("not a page (select takes page targets") {
        ToolErr::typed(
            e,
            json!({"code": ToolCode::InvalidTarget.as_str(), "reason": ToolReason::NotSelect.as_str(), "tool": "targets"}),
        )
    } else {
        ToolErr::fallback(e)
    }
}

async fn tool_dialog(
    browser: &Browser,
    action: &str,
    accept: Option<bool>,
    prompt_text: Option<&str>,
    hold: Option<bool>,
    hold_timeout_ms: Option<u64>,
) -> Result<Value, ToolErr> {
    match action {
        "get" => {
            let last = browser.last_dialog().await;
            let held = last.as_ref().is_some_and(|d| d.held);
            let expired = last.as_ref().is_some_and(|d| d.held_expired);
            let last = match last {
                Some(d) => {
                    json!({"type": d.dtype, "message": d.message, "url": d.url, "held": d.held, "heldExpired": d.held_expired})
                }
                None => Value::Null,
            };
            let p = browser.dialog_policy_get().await;
            Ok(ok_text(
                json!({"dialog": last, "held": held, "heldExpired": expired,
                       "policy": {"accept": p.accept, "promptText": p.prompt_text, "hold": p.hold, "holdTimeoutMs": p.hold_timeout_ms}})
                .to_string(),
            ))
        }
        "policy" => {
            let a = match accept {
                Some(v) => v,
                None => {
                    return Err(ToolErr::typed(
                        "dialog: 'policy' needs required arg 'accept' (bool)".to_string(),
                        json!({"code": ToolCode::InvalidArgs.as_str(), "reason": ToolReason::MissingArg.as_str(), "tool": "dialog"}),
                    ));
                }
            };
            let p = browser
                .dialog_policy_set(a, prompt_text.map(|s| s.to_string()), hold, hold_timeout_ms)
                .await
                .map_err(ToolErr::fallback)?;
            Ok(ok_text(
                json!({"policy": {"accept": p.accept, "promptText": p.prompt_text, "hold": p.hold, "holdTimeoutMs": p.hold_timeout_ms}}).to_string(),
            ))
        }
        "resolve" => {
            let a = match accept {
                Some(v) => v,
                None => {
                    return Err(ToolErr::typed(
                        "dialog: 'resolve' needs required arg 'accept' (bool)".to_string(),
                        json!({"code": ToolCode::InvalidArgs.as_str(), "reason": ToolReason::MissingArg.as_str(), "tool": "dialog", "arg": "accept"}),
                    ));
                }
            };
            match browser
                .dialog_resolve(a, prompt_text.map(|s| s.to_string()))
                .await
            {
                Ok(d) => Ok(ok_text(
                    json!({"ok": true, "accepted": d.accepted, "dialog": {"type": d.dtype, "message": d.message, "url": d.url}})
                        .to_string(),
                )),
                Err(e) => Err(ToolErr::from(e)),
            }
        }
        other => Err(ToolErr::typed(
            format!("dialog: unknown action '{other}' (get|policy|resolve)"),
            json!({"code": ToolCode::InvalidArgs.as_str(), "reason": ToolReason::UnknownAction.as_str(), "tool": "dialog"}),
        )),
    }
}

async fn tool_history(browser: &Browser, action: &str) -> Result<Value, ToolErr> {
    match browser.history(action).await {
        Ok(v) => Ok(ok_text(v.to_string())),
        Err(e) => Err(history_err(e)),
    }
}

fn history_err(e: String) -> ToolErr {
    if e.starts_with("history: unknown action ") {
        ToolErr::typed(
            e,
            json!({"code": ToolCode::InvalidArgs.as_str(), "reason": ToolReason::UnknownAction.as_str(), "tool": "history"}),
        )
    } else if e.contains("(at boundary)") {
        ToolErr::typed(
            e,
            json!({"code": ToolCode::InvalidTarget.as_str(), "reason": ToolReason::NotFound.as_str(), "tool": "history"}),
        )
    } else {
        ToolErr::fallback(e)
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "network fields are the validated wire arguments; a params struct would hide that contract"
)]
async fn tool_network(
    browser: &Browser,
    action: &str,
    filter: Option<&str>,
    regex: Option<&str>,
    include_static: Option<bool>,
    limit: Option<i64>,
    index: Option<i64>,
    part: Option<&str>,
) -> Result<Value, ToolErr> {
    let cap = browser.net_cap().await;
    let lim = limit.unwrap_or(cap as i64).clamp(1, cap.max(1) as i64) as usize;
    match action {
        "get" => match browser
            .network_get_filtered(filter, regex, include_static, lim)
            .await
        {
            Ok(v) => Ok(ok_text(v.to_string())),
            Err(e) => {
                if e.contains("is not a valid RegExp") {
                    Err(ToolErr::typed(
                        e,
                        json!({"code": ToolCode::InvalidArgs.as_str(), "reason": ToolReason::BadValue.as_str(), "tool": "network", "arg": "regex"}),
                    ))
                } else {
                    Err(ToolErr::from(e))
                }
            }
        },
        "drain" => Ok(ok_text(
            browser.network_drain(filter, lim).await.to_string(),
        )),
        "detail" => {
            let idx = match index {
                Some(i) if i >= 1 => i as usize,
                _ => {
                    return Err(ToolErr::typed(
                        "network: 'detail' needs required arg 'index' (integer >= 1, from a get list entry)".to_string(),
                        json!({"code": ToolCode::InvalidArgs.as_str(), "reason": ToolReason::MissingArg.as_str(), "tool": "network", "arg": "index"}),
                    ));
                }
            };
            if let Some(p) = part {
                if !matches!(
                    p,
                    "request-headers" | "request-body" | "response-headers" | "response-body"
                ) {
                    return Err(ToolErr::typed(
                        format!("network: 'part' must be one of request-headers|request-body|response-headers|response-body, got {p:?}"),
                        json!({"code": ToolCode::InvalidArgs.as_str(), "reason": ToolReason::BadValue.as_str(), "tool": "network", "arg": "part"}),
                    ));
                }
            }
            match browser.network_detail(idx, part).await {
                Ok(v) => Ok(ok_text(v.to_string())),
                Err(e) => Err(ToolErr::from(e)),
            }
        }
        "clear" => {
            let n = browser.network_clear().await;
            Ok(ok_text(
                json!({"cleared": n, "cap": browser.net_cap().await}).to_string(),
            ))
        }
        other => Err(ToolErr::typed(
            format!("network: unknown action '{other}' (get|drain|clear|detail)"),
            json!({"code": ToolCode::InvalidArgs.as_str(), "reason": ToolReason::UnknownAction.as_str(), "tool": "network"}),
        )),
    }
}

async fn tool_cdp(
    browser: &Browser,
    method: &str,
    params: Value,
    session: Option<String>,
) -> Result<Value, ToolErr> {
    if method.trim().is_empty() {
        return Err(ToolErr::typed(
            "cdp: missing required arg 'method'".to_string(),
            json!({"code": ToolCode::InvalidArgs.as_str(), "reason": ToolReason::MissingArg.as_str(), "tool": "cdp"}),
        ));
    }
    match browser.cdp_raw(method, params, session).await {
        Ok(v) => Ok(ok_text(json!({"result": v}).to_string())),
        Err(e) => Err(ToolErr::fallback(e)),
    }
}

#[cfg(test)]
mod error_taxonomy_tests {
    use super::{ToolCode, ToolReason};

    #[test]
    fn every_variant_round_trips_through_its_wire_string() {
        for code in ToolCode::ALL {
            assert_eq!(
                ToolCode::from_wire(code.as_str()),
                Some(*code),
                "{} does not round trip",
                code.as_str()
            );
        }
        for reason in ToolReason::ALL {
            assert_eq!(
                ToolReason::from_wire(reason.as_str()),
                Some(*reason),
                "{} does not round trip",
                reason.as_str()
            );
        }
    }

    #[test]
    fn wire_strings_are_unique() {
        let mut seen: Vec<&str> = ToolCode::ALL.iter().map(|c| c.as_str()).collect();
        seen.sort_unstable();
        let before = seen.len();
        seen.dedup();
        assert_eq!(seen.len(), before, "duplicate code wire string");

        let mut seen: Vec<&str> = ToolReason::ALL.iter().map(|r| r.as_str()).collect();
        seen.sort_unstable();
        let before = seen.len();
        seen.dedup();
        assert_eq!(seen.len(), before, "duplicate reason wire string");
    }

    #[test]
    fn marker_prefix_matches_the_minted_marker() {
        let minted = super::typed_marker(ToolCode::JsError, ToolReason::Thrown, "boom");
        assert!(minted.starts_with(&ToolCode::JsError.marker()), "{minted}");
        let err: super::ToolErr = minted.into();
        let sc = err.sc.clone();
        assert_eq!(sc.get("code").and_then(|v| v.as_str()), Some("js_error"));
        assert_eq!(sc.get("reason").and_then(|v| v.as_str()), Some("thrown"));
    }

    #[test]
    fn an_unknown_marker_falls_back() {
        let err: super::ToolErr = super::typed_marker(ToolCode::JsError, ToolReason::Thrown, "x")
            .replace("js_error", "not_a_code")
            .into();
        assert_eq!(
            err.sc.get("code").and_then(|v| v.as_str()),
            Some("error"),
            "an unknown code is not trusted"
        );
    }
}

#[cfg(test)]
mod text_landed_tests {
    use super::text_landed;

    #[test]
    fn counts_increase_only() {
        assert!(!text_landed("hello world", "hello world!", "hello"));
        assert!(text_landed("hello world", "hello world hello", "hello"));
        assert!(!text_landed("", "abc", ""));
        assert!(!text_landed("abc", "abc", "abc"));
        assert!(!text_landed("aaa", "aa", "a"));
        assert!(text_landed("", "x", "x"));
        assert!(text_landed("aaa", "aaaa", "aa"));
    }
}

#[cfg(test)]
mod screenshot_file_tests {
    use super::write_screenshot_file;

    const TINY_PNG_B64: &str =
        "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg==";
    const PNG_MAGIC: [u8; 8] = [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];

    fn decode_fixture() -> Vec<u8> {
        use base64::Engine as _;
        base64::engine::general_purpose::STANDARD
            .decode(TINY_PNG_B64)
            .expect("fixture must decode")
    }

    #[test]
    fn path_writes_valid_png_and_creates_missing_parents() {
        let dir =
            std::env::temp_dir().join(format!("gladius-screenshot-test-{}", std::process::id()));
        let target = dir.join("nested").join("shot.png");
        let _ = std::fs::remove_dir_all(&dir);
        if let Err(e) = write_screenshot_file(target.to_str().unwrap(), &decode_fixture()) {
            panic!("write must succeed: {}", e.prose);
        }
        let back = std::fs::read(&target).expect("file must exist");
        assert!(
            back.len() >= 8 && back[..8] == PNG_MAGIC,
            "file must start with the PNG magic bytes"
        );
        assert_eq!(back, decode_fixture(), "round trip must be exact");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn relative_path_is_rejected() {
        let r = write_screenshot_file("relative/shot.png", &decode_fixture());
        assert!(r.is_err(), "relative path must fail closed");
    }
}

#[cfg(test)]
mod inline_verify_until_tests {
    use serde_json::{json, Value};

    use super::{
        inline_ax_delta, ok_text, parse_until, parse_verify, verify_js, with_inline_verdict,
        InlineAxState, ToolCode, VerifyCheck, VerifySpec,
    };

    fn err_code(r: Result<impl std::fmt::Debug, super::ToolErr>) -> String {
        r.expect_err("must fail")
            .sc
            .get("code")
            .and_then(|c| c.as_str())
            .unwrap_or("")
            .to_string()
    }

    #[test]
    fn verify_parsing_covers_generic_and_explicit_shapes() {
        assert_eq!(
            parse_verify("click", &json!(true)).expect("generic"),
            Some(VerifySpec::Generic)
        );
        assert_eq!(
            parse_verify("click", &json!("auto")).expect("generic alias"),
            Some(VerifySpec::Generic)
        );
        assert_eq!(parse_verify("click", &json!(false)).expect("off"), None);
        assert_eq!(
            parse_verify(
                "click",
                &json!([{"selector": "#ok"}, "Saved", "expression:window.done"])
            )
            .expect("array checks"),
            Some(VerifySpec::Assertions(vec![
                VerifyCheck {
                    kind: "selector",
                    target: "#ok".into()
                },
                VerifyCheck {
                    kind: "text",
                    target: "Saved".into()
                },
                VerifyCheck {
                    kind: "expression",
                    target: "window.done".into()
                },
            ]))
        );
        assert_eq!(
            parse_verify(
                "click",
                &json!({"text": "Saved", "selector": "#ok", "expression": "true"})
            )
            .expect("object checks"),
            Some(VerifySpec::Assertions(vec![
                VerifyCheck {
                    kind: "selector",
                    target: "#ok".into()
                },
                VerifyCheck {
                    kind: "text",
                    target: "Saved".into()
                },
                VerifyCheck {
                    kind: "expression",
                    target: "true".into()
                },
            ]))
        );
        assert_eq!(
            parse_verify("click", &json!(["selector:.done", "text:Hello"])).expect("prefixed"),
            Some(VerifySpec::Assertions(vec![
                VerifyCheck {
                    kind: "selector",
                    target: ".done".into()
                },
                VerifyCheck {
                    kind: "text",
                    target: "Hello".into()
                },
            ]))
        );
        for bad in [
            json!(123),
            json!([]),
            json!({}),
            json!([{}]),
            json!([{"text": 5}]),
            json!({"bogus": "x"}),
            json!({"selector": "#a", "text": "b", "expression": "true", "extra": 1}),
            json!(["selector:"]),
        ] {
            assert_eq!(
                err_code(parse_verify("click", &bad)),
                ToolCode::InvalidArgs.as_str(),
                "bad verify: {bad}"
            );
        }
    }

    #[test]
    fn until_parsing_accepts_one_condition_and_bounds() {
        let spec = parse_until(
            "click",
            &json!({"selector": "#ok", "timeout_ms": 1200, "poll_ms": 25}),
        )
        .expect("selector until")
        .expect("some");
        assert_eq!(spec.kind, "selector");
        assert_eq!(spec.target, "#ok");
        assert_eq!(spec.timeout_ms, Some(1200));
        assert_eq!(spec.poll_ms, Some(25));

        let alias = parse_until(
            "click",
            &json!({"textGone": "Loading", "timeoutMs": 500, "pollMs": 10}),
        )
        .expect("camelCase aliases")
        .expect("some");
        assert_eq!(alias.kind, "textGone");
        assert_eq!(alias.target, "Loading");
        assert_eq!(alias.timeout_ms, Some(500));
        assert_eq!(alias.poll_ms, Some(10));

        for (cond, kind, target) in [
            ("text", "text", json!("Done")),
            ("expression", "expression", json!("window.ready")),
            ("stable", "stable", json!(true)),
        ] {
            let spec = parse_until("click", &json!({cond: target}))
                .expect(cond)
                .expect("some");
            assert_eq!(spec.kind, kind);
            assert_eq!(
                spec.target,
                if kind == "stable" {
                    "true"
                } else {
                    target.as_str().unwrap()
                }
            );
        }
        for bad in [
            json!({}),
            json!({"selector": "#ok", "text": "Done"}),
            json!({"timeout_ms": 100}),
            json!({"selector": "#ok", "timeout_ms": -1}),
            json!({"selector": "#ok", "pollMs": "fast"}),
            json!({"bogus": true}),
            json!({"stable": false}),
            json!({"selector": 7}),
        ] {
            assert_eq!(
                err_code(parse_until("click", &bad)),
                ToolCode::InvalidArgs.as_str(),
                "bad until: {bad}"
            );
        }
    }

    #[test]
    fn inline_ax_delta_reports_added_removed_and_capped_lines() {
        let before = InlineAxState {
            lines: vec!["button Old".to_string(), "textbox Name".to_string()],
            hash: 1,
            count: 2,
            text: "Old Name".to_string(),
        };
        let after = InlineAxState {
            lines: vec!["button New".to_string(), "textbox Name".to_string()],
            hash: 2,
            count: 2,
            text: "New Name".to_string(),
        };
        let delta = inline_ax_delta(&before, &after);
        assert_eq!(delta["changed"], json!(true));
        assert_eq!(delta["added"], json!(1));
        assert_eq!(delta["removed"], json!(1));
        assert_eq!(delta["lines"], json!(["+ button New", "- button Old"]));
        assert_eq!(delta["beforeLines"], json!(2));
        assert_eq!(delta["afterLines"], json!(2));
        assert_eq!(inline_ax_delta(&before, &before)["changed"], json!(false));
    }

    #[test]
    fn inline_verdict_is_distinct_from_delivery() {
        let base = ok_text(json!({"ok": true, "delivered": true, "value": 42}).to_string());
        let original_text = base["content"][0]["text"].clone();
        let until = json!({"satisfied": false, "by": "selector", "ms": 50, "timed_out": true});
        let verification = json!({
            "ok": false,
            "checks": [{"kind": "selector", "target": "#ok", "matched": false, "detail": "not visible"}],
            "delta": {"changed": false, "added": 0, "removed": 0, "lines": []},
            "ms": 60
        });
        let reply = with_inline_verdict(base, Some(until.clone()), Some(verification.clone()));
        assert_eq!(reply["content"][0]["text"], original_text);
        assert_eq!(reply["structuredContent"]["ok"], json!(true));
        assert_eq!(reply["structuredContent"]["delivered"], json!(true));
        assert_eq!(reply["structuredContent"]["value"], json!(42));
        assert_eq!(reply["structuredContent"]["until"], until);
        assert_eq!(reply["structuredContent"]["verification"], verification);
        assert_eq!(reply.get("isError"), None, "verdict is never an error");
    }

    #[test]
    fn verify_js_matches_wait_condition_semantics() {
        let sel = verify_js(&VerifyCheck {
            kind: "selector",
            target: "#ok".into(),
        });
        assert!(sel.contains("document.querySelector(\"#ok\")"), "{sel}");
        assert!(sel.contains("getBoundingClientRect"), "{sel}");
        let txt = verify_js(&VerifyCheck {
            kind: "text",
            target: "It's done".into(),
        });
        assert!(txt.contains(".includes(\"It's done\")"), "{txt}");
        assert_eq!(
            verify_js(&VerifyCheck {
                kind: "expression",
                target: "window.done === true".into()
            }),
            "window.done === true"
        );
    }

    async fn inline_fake_cdp(ax: Value) -> (String, tokio::task::JoinHandle<()>) {
        use futures_util::{SinkExt, StreamExt};
        use tokio::net::TcpListener;
        use tokio_tungstenite::tungstenite::Message;

        let ln = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("loopback bind");
        let port = ln.local_addr().expect("loopback addr").port();
        let srv = tokio::spawn(async move {
            while let Ok((s, _)) = ln.accept().await {
                let ax = ax.clone();
                tokio::spawn(async move {
                    let mut ws = match tokio_tungstenite::accept_async(s).await {
                        Ok(w) => w,
                        Err(_) => return,
                    };
                    while let Some(msg) = ws.next().await {
                        let Ok(Message::Text(t)) = msg else { continue };
                        let Ok(v) = serde_json::from_str::<Value>(&t) else {
                            continue;
                        };
                        let Some(id) = v.get("id").and_then(|x| x.as_u64()) else {
                            continue;
                        };
                        let method = v.get("method").and_then(|x| x.as_str()).unwrap_or("");
                        let expr = v
                            .get("params")
                            .and_then(|p| p.get("expression"))
                            .and_then(Value::as_str)
                            .unwrap_or("");
                        let result = match method {
                            "Target.getTargets" => json!({"targetInfos": [
                                {"targetId": "T1", "type": "page", "url": "about:blank", "title": "fake"}
                            ]}),
                            "Target.attachToTarget" => json!({"sessionId": "S1"}),
                            "Accessibility.getFullAXTree" => ax.clone(),
                            "Runtime.evaluate" => {
                                let val = if expr.contains("includes(") {
                                    json!(false)
                                } else if expr.contains("innerText") {
                                    json!("Hello World")
                                } else if expr == "true" || expr == "1" {
                                    json!(true)
                                } else {
                                    json!(null)
                                };
                                json!({"result": {"type": "string", "value": val}})
                            }
                            _ => json!({}),
                        };
                        let _ = ws
                            .send(Message::Text(
                                json!({"id": id, "result": result}).to_string().into(),
                            ))
                            .await;
                    }
                });
            }
        });
        (format!("ws://127.0.0.1:{port}/"), srv)
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn call_keeps_plain_reply_byte_identical_and_adds_inline_verdicts() {
        let ax = json!({"nodes": [
            {"backendDOMNodeId": 11, "role": {"value": "button"}, "name": {"value": "Submit"}},
            {"backendDOMNodeId": 12, "role": {"value": "statictext"}, "name": {"value": "Hello World"}}
        ]});
        let (ws_url, srv) = inline_fake_cdp(ax).await;
        let browser = super::Browser::new();
        browser
            .attach_endpoint(&ws_url)
            .await
            .expect("attach to fake cdp");

        let plain = super::call("evaluate", &json!({"expression": "1"}), &browser).await;
        let off = super::call(
            "evaluate",
            &json!({"expression": "1", "verify": false}),
            &browser,
        )
        .await;
        assert_eq!(plain, off, "verify:false must be byte-identical to plain");
        assert_eq!(plain["structuredContent"]["value"], json!(true));

        let inline = super::call(
            "evaluate",
            &json!({
                "expression": "1",
                "until": {"text": "Done", "timeout_ms": 40, "poll_ms": 10},
                "verify": {"text": "Done"}
            }),
            &browser,
        )
        .await;
        assert_eq!(
            inline.get("isError"),
            None,
            "timeout is a verdict, not an error"
        );
        assert_eq!(
            inline["structuredContent"]["value"],
            json!(true),
            "delivery intact"
        );
        assert_eq!(
            inline["structuredContent"]["until"]["satisfied"],
            json!(false)
        );
        assert_eq!(
            inline["structuredContent"]["until"]["timed_out"],
            json!(true)
        );
        assert_eq!(inline["structuredContent"]["until"]["by"], json!("text"));
        let v = &inline["structuredContent"]["verification"];
        assert_eq!(v["ok"], json!(false));
        assert_eq!(v["checks"][0]["kind"], json!("text"));
        assert_eq!(v["checks"][0]["target"], json!("Done"));
        assert_eq!(v["checks"][0]["matched"], json!(false));
        assert_eq!(v["checks"][0]["detail"], json!("absent"));
        assert_eq!(v["delta"]["changed"], json!(false));
        assert_eq!(v["delta"]["lines"], json!([]));
        assert!(v["ms"].as_u64().is_some());

        let generic = super::call(
            "evaluate",
            &json!({"expression": "1", "verify": true}),
            &browser,
        )
        .await;
        assert_eq!(
            generic["structuredContent"]["verification"]["ok"],
            json!(true)
        );
        assert_eq!(
            generic["structuredContent"]["verification"]["checks"],
            json!([])
        );
        assert_eq!(
            generic["structuredContent"]["verification"]["delta"]["afterLines"],
            json!(2)
        );

        let until_ok = super::call(
            "evaluate",
            &json!({"expression": "1", "until": {"expression": "true", "timeout_ms": 200, "poll_ms": 5}}),
            &browser,
        )
        .await;
        assert_eq!(
            until_ok["structuredContent"]["until"]["satisfied"],
            json!(true)
        );
        assert_eq!(
            until_ok["structuredContent"]["until"]["timed_out"],
            json!(false)
        );
        assert!(until_ok["structuredContent"].get("verification").is_none());

        browser.close().await.expect("close fake browser");
        srv.abort();
    }
}

pub fn typed_envelope(prose: &str, structured: Value) -> Value {
    ToolErr::typed(prose.to_string(), structured).envelope()
}
