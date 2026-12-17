---
name: hand-driving
description: Drive hand desktop and browser tools without guessing grammar: rect conventions, target forms, observe-act-verify loops, launch semantics, and failure recovery.
---

# hand-driving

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

1. `browser_session{action:"launch"}` starts the engine. `_budgetMs` is any
   positive agent-set integer, no ceiling.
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
