---
name: routing
description: "Route work between hand's 9 browser and desktop tools and avoid damaging the host; sessions, pinning, warm screen eyes and watch ring, presence-aware zero-steal, user-priority interrupt, opt-in overlay, scoping, and cleanup rules."
---

# routing

hand exposes **9 tools** over one stdio MCP connection: four browser tools
(`browser_observe`, `browser_act`, `browser_shot`, `browser_session`),
four desktop tools (`desktop_observe`, `desktop_act`, `desktop_shot`,
`desktop_session`), and `hand_status`. There are **0 deprecated aliases**;
`browser_wait`, `desktop_wait`, and all legacy verb names are removed. Pick
by where the target lives, not by convenience.

## Choose the domain

- Web page, DOM, network, console, storage, screenshot of a page, extension popup, or anything reachable by URL: use browser_*.
- A native window, installer, dialog, tray app, or anything outside the browser: use desktop_*.
- Whole-screen situational awareness (displays, window map, cursor, OCR on by default) with no target and no focus steal: `desktop_observe{mode:"screen"}`. For a reactive loop, start `desktop_session{action:"watch"}` once (bounded local frame ring, `ocr:false` opts out of watched-frame OCR) and read warm frames with `frame_age_ms`/`generation`; stop with `unwatch`. For Chromium-family windows, read page content through `browser_observe`, never through the UIA tree.
- Never drive a native app through the browser, or a web page through UI Automation. If a task spans both, run them as separate steps and keep their state separate.
- Waiting is an action, not a tool: `browser_act{action:"wait", ...}` for selector/text/expression/ms/networkIdle; `desktop_act{actions:[{type:"wait_for", ...}]}` for window/pixel/stable/element waits.

## Sessions and scoping

- One MCP connection owns one browser engine and one desktop session. Named browser contexts (`browser_session` context action) give separate cookie/storage jars; a context does not share tabs with the legacy page.
- `browser_observe` ax and assert modes and `browser_act` eval read the legacy page unless context: (and page: when the context holds several) is passed. An unknown context or page is refused typed; there is no fallback to the legacy page.
- Desktop actions always name a target window (hwnd or titleContains) or use a persistent pin; a dead target returns a typed refusal. A window handle is never assumed to survive a close or relaunch.
- `desktop_session{action:"pin", target:...}` binds one focused window for all subsequent target-accepting desktop calls without stealing focus; `status` reports the pin and `unpin` clears it. Identity is revalidated on every call and survives alt-tab, background/foreground transitions, and title changes. Unpin before switching to a different target, or pass an explicit `target` to override for one call.
- `desktop_session{action:"instructions", text:...}` stores persistent agent preferences for the MCP session (empty `text` clears, `memory_reset` resets); they are echoed in `initialize.instructions` and `hand_status`.
- Check `hand_status` `presence` before requesting input flags: read-only local signals drive `active`/`afk` state with `HAND_AFK_MS` (default 15000 ms, clamped 1000..600000). `desktop_act` `presence` (`"auto"`|`"strict"`|`"afk"`, default `"auto"`) enforces strict zero-steal background delivery while `owner_present` is true and allows opt-in input flags when AFK; `owner_present` refusals are typed `owner_present`. Synthetic cursor state is frame metadata only, never a physical pointer move (ADR-0011).
- `desktop_act` `interrupt_on` defaults to `["input"]` and is forced while `owner_present` is true (`"cursor"`, `"foreground"`, `"input"`, or an array also accepted), yielding to owner pointer/foreground/input changes during a burst; `pace` (`"deliberate"`, `"balanced"`, `"fast"`) sets inter-action cadence. An `interrupted` verdict is a reported result, not a protocol error.
- Cancellation or budget expiry answers outcome: unknown, retry: unsafe. Do not retry unless you can verify state or the call is read-only.

## The rule that prevents damage

- Never touch the foreground window, the physical pointer, or the clipboard unless the call opts in explicitly.
- Default desktop actions post to the chosen window without focus, pointer movement, or clipboard writes.
- `desktop_act` with allow_cursor:true moves the real pointer (point guard, then restored); allow_clipboard:true writes the real clipboard (optional restore); allow_foreground:true focuses a window.
- `desktop_act` window action and `desktop_session` focus need allow_foreground:true for focus or maximize. Pinning does not take focus.
- `browser_act` clipboard writes replace the owner's clipboard text and need allow_clipboard:true.
- `desktop_act allow_overlay:true` + `actions:[{type:"annotate",...}]` is the single explicit carve of the attention invariant (ADR-0010), now additionally gated by presence (ADR-0011): while `owner_present` is true it refuses typed `owner_present`. Annotations auto-clear, never take focus, move the pointer, or make sound; without the opt-in they refuse typed `overlay_policy`. `desktop_session{action:"clear_overlay"}` removes them immediately.
- Unredacted full-desktop capture (background windows and monitors) is the local default; there is no telemetry or upload path. Use `privacyMasks` per call to withhold regions. hand opens no microphone or audio device.
- Do not pass these flags "just in case". Pass them only when the task requires it and the consequence is understood.

## Cleanup

- Close what you open: tabs, contexts, traces, downloads, window pins (`desktop_session{action:"unpin"}`), the watch ring (`desktop_session{action:"unwatch"}`), and any overlay (`desktop_session{action:"clear_overlay"}`). A launched browser profile is owned and reaped on EOF; an attached engine (GLADIUS_CDP_URL) is not.
- Verify before reporting: a tool result is delivery, not proof. Re-read state or capture evidence; re-check `hand_status` `presence` before escalating to cursor, focus, clipboard, or overlay flags.
- On failure, prefer typed errors and refusals over retries; a refused call leaves state intact.

## Evidence and verification

- A snapshot, screenshot, or assertion is evidence; a tool's success flag is delivery. Re-check after acting.
- Typed errors name the cause (stale ref, dead target, missing policy flag). Read them before retrying.
- For desktop, prefer posted input on a named or pinned window; reserve cursor, clipboard, and focus opt-ins for cases that truly need them.
