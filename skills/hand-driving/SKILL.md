---
name: hand-driving
description: "Drive hand's 9 browser and desktop tools without guessing grammar: rect conventions, target forms, warm screen eyes and watch ring, window pin, presence-aware zero-steal and AFK-gated input flags, user-priority interrupt, opt-in overlay, waiting via actions, observe-act-verify loops, launch semantics, and failure recovery."
---

# hand-driving

hand publishes **9 tools**: `browser_observe`, `browser_act`,
`browser_shot`, `browser_session`, `desktop_observe`, `desktop_act`,
`desktop_shot`, `desktop_session`, and `hand_status`. There are **0
deprecated aliases**; `browser_wait`, `desktop_wait`, and all legacy verb
names are gone. Waits ride actions instead.

## Quickstart

Exact call shapes from the published input schemas. `tool{...}` is JSON
arguments.

Browser (localhost http, never file://):

- Start: `browser_session{action:"launch"}`
- Go: `browser_act{action:"goto", url:"http://127.0.0.1:8080/"}`
- Observe: `browser_observe{}` -> `eN` refs. `browser_observe` takes no `url`; goto first.
- Click: `browser_act{action:"click", element:"@e3"}`
- Type: `browser_act{action:"type", element:"@e4", text:"hello"}`
- Wait: `browser_act{action:"wait", selector:"#done", ms:5000}` (also
  `{action:"wait", text:"Done"}`, `{action:"wait", expression:"..."}`,
  `{action:"wait", ms:300}`, `{action:"wait", networkIdle:true}`;
  selector/text/expression waits use the derived call budget unless `ms` is given)
- Eval: `browser_act{action:"eval", expression:"document.title"}`
- Shot: `browser_shot{purpose:"view"}` or `browser_shot{path:"<absolute>.png", purpose:"proof"}`
- New tab: `browser_session{action:"tab", subAction:"new", url:"http://127.0.0.1:8080/"}`

Desktop (name a window from observe, or pin one; never the foreground window
by default):

- Entire-screen eyes (no target, no focus steal):
  `desktop_observe{mode:"screen"}` -> virtual-desktop displays, window map,
  cursor; OCR is on by default on watched frames, `ocr:false` gives the fast
  map only, and a missing Windows OCR language pack degrades to
  `ocr.unavailable`.
- Warm live frame ring:
  `desktop_session{action:"watch", ocr:true, interval_ms:100}` starts a
  bounded background capture ring of the full virtual desktop;
  `desktop_observe{mode:"screen"}` then reads the warm latest frame with
  zero capture latency and reports `frame_age_ms`/`generation`;
  `desktop_session{action:"unwatch"}` stops it; `hand_status` reports
  `watch` status.
- Windows: `desktop_observe{mode:"windows", exe:"App.exe"}` -> hwnd, dwm_rect, title
- Window tree: `desktop_observe{mode:"tree", hwnd:12345}`
- Pin a focused window once, then omit `target` on later calls:
  `desktop_session{action:"pin", target:{hwnd:12345}}`,
  `desktop_session{action:"status"}`, `desktop_session{action:"unpin"}`.
  Pin revalidates window identity on every call and survives alt-tab,
  background/foreground changes, and title changes; it never steals focus.
- Act: `desktop_act{target:{hwnd:12345}, actions:[{type:"type", text:"hello"}]}`
  (with a pin, `desktop_act{actions:[{type:"type", text:"hello"}]}`)
- Presence and owner-picked policy (ADR-0011): `hand_status` reports
  `presence` {state:"active"|"afk", idle_ms, threshold_ms, last_signal,
  foreground_hwnd, typing, owner_present, mode}; `HAND_AFK_MS` defaults to
  15000 ms (clamped 1000..600000). `desktop_act` accepts top-level
  `presence:"auto"|"strict"|"afk"` (default `"auto"`). While
  `owner_present` is true, cursor/focus/clipboard/overlay writers refuse
  typed `owner_present`, including `allow_overlay:true`. `"afk"` follows
  `"auto"`: only measured AFK permits those flags. `"strict"` always
  blocks them. Synthetic cursor state is frame metadata only,
  never a physical pointer move.
- Interrupt and pace:
  `desktop_act{interrupt_on:"cursor", pace:"balanced", actions:[...]}`
  (also `interrupt_on:"foreground"`, `"input"`, or an array; `pace` is
  `"deliberate"`, `"balanced"`, or `"fast"`). Owner pointer, foreground,
  or input change aborts the burst and reports `interrupted` as a verdict,
  never a protocol error. `interrupt_on` defaults to `["input"]` and is
  forced while `owner_present` is true, so owner input aborts a burst
  without extra arguments.
- Opt-in overlay (off by default):
  `desktop_act{allow_overlay:true, actions:[{type:"annotate", text:"Click here", x:400, y:300, shape:"circle", r:30, color:"#F9726E", ms:3000}]}`
  (`shape` is `circle`|`text`|`highlight`); `desktop_session{action:"clear_overlay"}`
  clears immediately. Annotations auto-clear and never take focus, move the
  pointer, or make sound. Without `allow_overlay:true`, `annotate` refuses
  typed `overlay_policy`.
- Persistent agent preferences:
  `desktop_session{action:"instructions", text:"Prefer posted input"}`
  (empty `text` clears; `memory_reset:true` resets); echoed in
  `initialize.instructions` and `hand_status`.
- Wait: `desktop_act{actions:[{type:"wait_for", kind:"window_appear", selector:"<title>", timeout_ms:5000}]}`
  or `desktop_act{target:{hwnd:12345}, actions:[{type:"wait_for", kind:"element", element:"name:OK", state:"appear", timeout_ms:5000}]}`
- Shot: `desktop_shot{target:"<title>"}` (or `target:{hwnd:12345}`, or omit with a pin)
- Focus (opt-in): `desktop_session{action:"focus", hwnd:12345, allow_foreground:true}`
- Launch: `desktop_session{action:"launch", background:"exe:C:\path\app.exe", background_args:[]}`

Valid values:

- `browser_act` action: `goto|click|type|eval|hover|select|key|upload|drag|drop|wheel|form|download|cdp|clipboard|storage|dialog|navigate|emulate_media|wait|run`
- `browser_observe` mode: `ax|legacy|text|find|targets|layout|network|console|fetch|audit|metrics|assert|assert_layout|hit`
- `browser_session` action: `launch|attach|detach|close|tab|context|viewport` (tab uses `subAction` `list|new|select|close`)
- `browser_shot` mode: `screenshot|baseline|trace`
- `desktop_observe` mode: `tree|windows|cursor|ocr|screen|assert_layout`
- `desktop_act` action: `burst|window`; `window` needs `subAction` `move|resize|minimize|maximize|restore|close|topmost|focus`; `presence: auto|strict|afk` (default `auto`)
- `desktop_act` actions[].type: `move|click|down|up|drag|scroll|type|key|hotkey|wait|wait_for|focus_window|invoke|set_value|clipboard_set|clipboard_get|paste|hover|file_copy|file_move|file_rename|retarget|clipboard_set_image|clipboard_get_image|annotate`
- `desktop_shot` mode: `screenshot|diff|record`
- `desktop_session` action: `focus|launch|pin|unpin|status|watch|unwatch|clear_overlay|instructions`

Wrong shapes that fail: `desktop_act{actions:[{type:"annotate",...}]}` without
`allow_overlay:true` (typed `overlay_policy`), `desktop_act{presence:"afk",
allow_cursor:true}` while `owner_present` (typed `owner_present`), `browser_observe{url:...}` (unknown_arg; goto
first), `browser_act{action:"goto", url:"file://..."}` (use localhost http),
`browser_session{action:"tabs"}` (bad_value), `desktop_act{hwnd:...}` (use
`target:{hwnd:...}`, `target:"<title>"`, or a pin), `desktop_act` action
items `{action:...}` (use `{type:...}`), the removed `desktop_wait` or
`browser_wait` tools (unknown_tool; use `actions:[{type:"wait_for"}]` or
`browser_act{action:"wait"}`), `desktop_session{action:"pin"}` with no
`target` when nothing is pinned, legacy tool names such as
`browser_snapshot` or `desktop_do` (unknown_tool; 0 aliases).

hand announces param names in initialize instructions and semantics in tool
descriptions. The shapes below are the ones descriptions leave implicit; they
were learned from typed errors. Observe first, act by ref, verify by shot.

## Rect conventions (two systems, one server)

| Surface | Param | Format | Space |
|---|---|---|---|
| desktop_shot region | `region` | `[x1,y1,x2,y2]` corners | screen px, wholly inside the frame rect (dwm_rect from desktop_observe mode=windows) |
| browser_shot clip | `clip` | `{x,y,width,height}` | viewport CSS px |

Desktop region is corners; browser clip is x/y/w/h. Mixing them is the classic
`bad_region` / `right>left` failure.

## Desktop loop

1. Choose your eyes: `desktop_session{action:"watch"}` once for a warm
   live frame ring, then `desktop_observe{mode:"screen"}` for the whole
   virtual desktop (displays + window map + cursor, OCR on by default), or
   `desktop_observe{mode:"windows", exe:"App.exe"}` for a targeted window
   list with hwnd, rect, dwm_rect, title. Never guess a window or its rect.
2. Pin or name the target. `desktop_session{action:"pin", target:{hwnd:12345}}`
   binds one window for all subsequent target-accepting desktop calls without
   focus steal; revalidation happens on every call. Otherwise pass
   `target` explicitly (plain title string is most reliable for shots).
3. Screenshot by plain title string or hwnd: `desktop_shot{target:"<title>"}`.
   Object targets such as `{hwnd:…}` are honored by the shot resolver; close
   or avoid duplicate same-title windows (observe lists every match).
4. Act by observed refs on the locked named window. Never the foreground
   window; never pointer, clipboard, or focus without the explicit opt-in
   (`allow_cursor`, `allow_clipboard`, `allow_foreground`).
5. Verify by screenshot after acting, and read the pixels. A success flag is
   delivery, not proof.
6. Persistent own-app windows: hidden-desktop launch drives and tears down in
   the same call, so the window does not stay. Start the exe yourself, then
   observe and shoot by title. Kill only PIDs you started, verified by path.

## Browser loop

1. `browser_session{action:"launch"}` starts the engine. `_budgetMs` is a
   positive integer up to 900000; `browser_act{action:"wait", ...}` uses the
   derived call budget unless `ms` is given.
2. `browser_observe` returns `e<N>` refs bound to the snapshot generation.
3. `browser_act` by `@eN` ref or `role=/name=/text=` selector. Refs die on
   navigation: re-observe after any navigation or reload before acting again.
   A stale ref fails typed; re-observe instead of retrying blind.
4. Zero or many selector matches is a typed error, never first-match. Narrow
   with role+name or observe filters.
5. `browser_shot` is evidence, never eyes: act by ref, shoot to prove.

## Failure → recovery

| Error | Cause | Recovery |
|---|---|---|
| `unknown_tool` | removed wait tool or legacy alias | use the 9 published tools; waits ride actions |
| `target_gone` on shot | window closed, title changed, or object target ignored | re-observe windows; re-pin or shoot by title string |
| `bad_region` | region outside frame or wrong space | screen corners inside dwm_rect from observe |
| `right>left` | sent `[x,y,w,h]` | region is `[x1,y1,x2,y2]` |
| stale ref | navigation since observe | re-observe, act on the new generation |
| ambiguous selector | name matches many | add role= or index; filter the observe |
| launched window vanished | hidden-desktop teardown | start the exe yourself, then observe/shot by title |
| blank or occluded shot | window covered | window-scope shot still captures occluded windows; `allow_blank` only when measuring blankness itself |
| `overlay_policy` | `annotate` without `allow_overlay:true` | pass `allow_overlay:true` deliberately, or use a text reply instead |
| `owner_present` | gated writer while active or in `"strict"` mode | use posted/UIA background actions; opt-in writers require measured AFK and `"auto"` or `"afk"` |
| `interrupted` | owner pointer/foreground/input changed during a burst | re-observe state before any retry; do not blind-repeat a mutating action |

## Rules that never bend

- Select one named window from observe output, or pin one; never assume the
  foreground window is your target.
- Background-first action ladder; focus, cursor, clipboard, and overlay rungs
  need their opt-in flags and an AFK owner, or they refuse typed
  `owner_present` (ADR-0011). Annotations are the one explicit carve of the
  attention invariant (ADR-0010): default off, additionally gated by
  presence, auto-clear, no activation, pointer move, or sound. `interrupt_on`
  defaults to `["input"]` so owner input aborts a burst. Unwatch and
  clear_overlay before handing the desktop back to the owner.
- Cancel or budget expiry answers `outcome: unknown, retry: unsafe`:
  re-observe state before any retry; never blind-repeat a mutating action.
- Close what you open, and verify before reporting.
