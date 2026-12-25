---
name: hand-driving
description: "Drive hand desktop and browser tools without guessing grammar: rect conventions, target forms, observe-act-verify loops, launch semantics, and failure recovery."
---

# hand-driving

## Quickstart

Exact call shapes from the published input schemas. `tool{...}` is JSON
arguments.

Browser (localhost http, never file://):

- Start: `browser_session{action:"launch"}`
- Go: `browser_act{action:"goto", url:"http://127.0.0.1:8080/"}`
- Observe: `browser_observe{}` -> `eN` refs. `browser_observe` takes no `url`; goto first.
- Click: `browser_act{action:"click", element:"@e3"}`
- Type: `browser_act{action:"type", element:"@e4", text:"hello"}`
- Wait: `browser_wait{selector:"#done", ms:5000}`; selector/text/expression waits default to the derived call budget (~250 ms idle here) unless `ms` is given, and `ms` alone is a plain delay (also `{text:"Done"}`, `{expression:"..."}`, `{ms:300}`)
- Eval: `browser_act{action:"eval", expression:"document.title"}`
- Shot: `browser_shot{purpose:"view"}` or `browser_shot{path:"<absolute>.png", purpose:"proof"}`
- New tab: `browser_session{action:"tab", subAction:"new", url:"http://127.0.0.1:8080/"}`

Desktop (name a window from observe; never the foreground window):

- Windows: `desktop_observe{mode:"windows", exe:"App.exe"}` -> hwnd, dwm_rect, title
- Window tree: `desktop_observe{mode:"tree", hwnd:12345}`
- Type: `desktop_act{target:{hwnd:12345}, actions:[{type:"type", text:"hello"}]}`
- Shot: `desktop_shot{target:"<title>"}` (or `target:{hwnd:12345}`)
- Wait: `desktop_wait{kind:"window_appear", selector:"<title>", timeout_ms:5000}` or `desktop_wait{kind:"element", element:"name:OK", state:"appear", target:{hwnd:12345}, timeout_ms:5000}`
- Focus (opt-in): `desktop_session{action:"focus", hwnd:12345, allow_foreground:true}`
- Launch: `desktop_session{action:"launch", background:"exe:C:\\path\\app.exe", background_args:[]}`

Valid values:

- `browser_act` action: `goto|click|type|eval|hover|select|key|upload|drag|drop|wheel|form|download|cdp|clipboard|storage|dialog|navigate|emulate_media|run`
- `browser_observe` mode: `ax|legacy|text|find|targets|layout|network|console|fetch|audit|metrics|assert|assert_layout|hit`
- `browser_session` action: `launch|attach|detach|close|tab|context|viewport` (tab uses `subAction` `list|new|select|close`; there is no `tabs` action)
- `browser_shot` mode: `screenshot|baseline|trace`
- `desktop_observe` mode: `tree|windows|cursor|ocr|assert_layout`
- `desktop_act` action: `burst|window`; `window` needs `subAction` `move|resize|minimize|maximize|restore|close|topmost|focus`
- `desktop_act` actions[].type: `move|click|down|up|drag|scroll|type|key|hotkey|wait|wait_for|focus_window|invoke|set_value|clipboard_set|clipboard_get|paste|hover|file_copy|file_move|file_rename|retarget|clipboard_set_image|clipboard_get_image`
- `desktop_shot` mode: `screenshot|diff|record`
- `desktop_wait` kind: `window_appear|window_disappear|pixel|stable|element` (not `window`)
- `desktop_session` action: `focus|launch`

Wrong shapes that fail: `browser_observe{url:...}` (unknown_arg; goto
first), `browser_act{action:"goto", url:"file://..."}` (use localhost http),
`browser_session{action:"tabs"}` (bad_value), `desktop_act{hwnd:...}` (use
`target:{hwnd:...}` or `target:"<title>"`), `desktop_act` action items
`{action:...}` (use `{type:...}`), `desktop_wait{kind:"window"}` (bad_value),
`desktop_session` action other than `focus|launch`.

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

1. Observe windows first: `desktop_observe{mode:"windows", exe:"App.exe"}`
   gives hwnd, rect, dwm_rect, title. Never guess a window or its rect.
2. Screenshot by plain title string: `desktop_shot{target:"<title>"}`. This is
   the reliable form. Object targets such as `{hwnd:…}` are honored by the
   shot resolver (a stringified JSON object target parses as the object too);
   close or avoid duplicate same-title windows (observe lists every match).
3. Act by observed refs on the locked named window. Never the foreground
   window; never pointer, clipboard, or focus without the explicit opt-in
   (`allow_cursor`, `allow_clipboard`, `allow_foreground`).
4. Verify by screenshot after acting, and read the pixels. A success flag is
   delivery, not proof.
5. Persistent own-app windows: hidden-desktop launch drives and tears down in
   the same call, so the window does not stay. Start the exe yourself
   (Start-Process), then observe and shoot by title. Kill only PIDs you
   started, verified by path.

## Browser loop

1. `browser_session{action:"launch"}` starts the engine. `_budgetMs` is a
   positive integer up to 900000; `browser_wait` ignores it, pass `ms` for
   waits.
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
| `target_gone` on shot | window closed, title changed, or object target ignored | re-observe windows; shoot by title string |
| `bad_region` | region outside frame or wrong space | screen corners inside dwm_rect from observe |
| `right>left` | sent `[x,y,w,h]` | region is `[x1,y1,x2,y2]` |
| stale ref | navigation since observe | re-observe, act on the new generation |
| ambiguous selector | name matches many | add role= or index; filter the observe |
| launched window vanished | hidden-desktop teardown | start the exe yourself, then observe/shot by title |
| blank or occluded shot | window covered | window-scope shot still captures occluded windows; `allow_blank` only when measuring blankness itself |

## Rules that never bend

- Select one named window from observe output; never the foreground window.
- Background-first action ladder; focus, cursor, and clipboard rungs need
  their opt-in flags or they refuse typed.
- Cancel or budget expiry answers `outcome: unknown, retry: unsafe`:
  re-observe state before any retry; never blind-repeat a mutating action.
- Close what you open, and verify before reporting.
