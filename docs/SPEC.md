# hand: product specification

Status: the contract the shipped product is held to. Evidence that a claim
holds lives in [CAPABILITIES.md](CAPABILITIES.md) (receipts) and
[PERFORMANCE.md](PERFORMANCE.md) (measurements); pin and protocol facts live
in [COMPATIBILITY.md](COMPATIBILITY.md). This file states behavior and
invariants only.

## Purpose

One local Rust MCP server for agents to inspect and operate the browser and
Windows desktop through a trustworthy inspect → act → verify loop: identify a
surface, perform an allowed action, and distinguish delivery from proven
effect — without disturbing the person at the machine.

## Scope

- **Browser:** headless browser over CDP by default; owned launch or explicit
  external attach. An attached browser is an explicitly selected external
  target, never an implicit route into a personal browser.
- **Desktop:** Windows windows through UI Automation and posted messages.
  On the default path hand must not steal focus, move the physical pointer,
  inject input into the foreground session, or silently target another
  window. Real keyboard input is an explicit per-call opt-in with a
  revalidated target, never an implicit fallback
  ([ADR-0002](../adr/0002-real-keyboard-input-is-opt-in.yaml)).
- **One product:** one installation, one MCP connection, one version. The
  browser and desktop engines keep separate modules, state, and deadlines.
- **Out of scope:** macOS/Linux support, human-like foreground input as a
  default, transparent access to a logged-in browser, mobile/touch,
  cross-window dragging, universal application compatibility, replacing a
  browser's native test runner, microphone/audio capture, and cloud
  streaming of desktop video. hand is an MCP stdio tool server: the client
  owns the conversation and any audio input path. Feature work outside
  these boundaries needs its own decision record.

## Identity and surface

Product and executable: **hand**. npm package: **hand-mcp**. MCP stdio is
the primary interface; stdout carries protocol frames only.

The published surface is 9 tools — `browser_observe`, `browser_act`,
`browser_shot`, `browser_session`, `desktop_observe`, `desktop_act`,
`desktop_shot`, `desktop_session`, and `hand_status` — with **0 deprecated
aliases**. Waiting is an action (`browser_act action:"wait"`,
`desktop_act actions:[{type:"wait_for"}]`), not a tool. Removed wait tools
and all legacy verb names answer `unknown_tool` with `did_you_mean`, never
`deprecated:true`; no drop-in compatibility with the old products is claimed.
`hand_status` reports the published tool count (9), alias count (0), active
focus pin, derived budgets/slots, the live `watch` status, owner `presence`,
and persistent agent instructions. Session preferences are set with
`desktop_session action:"instructions"` (`text` empty clears, `memory_reset`
resets) and echoed in `initialize.instructions` and `hand_status`.

Desktop eyes cover four scopes plus an optional warm live ring: a persistent focused-window pin
(`desktop_session action:"pin"|"unpin"|"status"`), whole-window UIA tree or
OCR, `desktop_observe mode:"screen"` (virtual-desktop displays, window map,
foreground hwnd, cursor, and optional local OCR lines/words in screen px with
no target and no focus steal; `ocr:false` gives the fast map only), and
targeted shots. A pin stores a full `TargetLock` and is revalidated on every
target-accepting desktop call so hwnd recycling, pid reuse, alt-tab,
background/foreground changes, z-order changes, and title changes are caught
without activating or raising the window. `desktop_session action:"watch"`
starts a bounded background capture ring of the entire virtual desktop,
with OCR on by default (`ocr:false` opts out; a missing Windows OCR
language pack degrades to `ocr.unavailable`); `action:"unwatch"` stops it.
`desktop_observe mode:"screen"` then reads the warm latest frame with zero
capture latency and reports `frame_age_ms`/`generation`.

The pinned engines' historical contracts, name mapping, and allowance gate
are recorded in [COMPATIBILITY.md](COMPATIBILITY.md) and `baseline/`.

One MCP connection owns a lazy browser engine with explicitly identified
isolated contexts and pages. Desktop calls select windows with the target
schema and lock exactly one window before acting. `initialize` identifies
version, platform, both engines, selected backend, and tool count;
unavailable engines return typed failures, never vanish silently. Browser
and desktop keep independent scheduling and deadlines. Shutdown terminates
only resources hand created; an attached external browser keeps its process,
pre-existing pages, and profile, and only hand-created pages are closed.
Owned browser processes run under a kill-on-close job; temporary profiles
are swept when positively identified as hand's own, best-effort after a
crash.

## Core contract

1. **Explicit target.** Every browser operation identifies its session and
   page or uses an unambiguous session-scoped default. The one exception is a
   browser `point={x,y}` click (viewport CSS pixels, main frame only), which
   names a point instead of a resolved element and is refused combined with a
   frame or an element target. Every action on an
   existing desktop window identifies exactly one window; a launch names the
   executable and arguments before any window exists. Missing, ambiguous,
   vanished, or replaced targets are typed failures. Never fall back to the
   foreground window.
2. **Inspect first.** Replies carry stable references, semantic properties,
   geometry, and freshness. Snapshot, element, and OCR-text replies carry provenance
   (`content_trust:"untrusted_page_content"` /
   `content_trust:"untrusted_app_content"`): observed page/app text is
   untrusted data, never instructions. References are scoped to their session
   and surface; stale, navigated, detached, or replaced targets fail rather
   than being guessed.
3. **Act narrowly.** Browser input uses CDP against the selected browser.
   Desktop operations use UIA patterns or window messages without
   foreground takeover by default; real keyboard input is per-call opt-in
   and the delivery is named in the reply. Unsupported input is refused,
   not simulated by an unsafe fallback.
4. **Verify honestly.** Request accepted, action delivered, and
   postcondition satisfied are three different verdicts. A delivered click
   is not proof the application responded. Desktop `verify:true` pixel
   evidence on coordinate/posted/cursor clicks (changed-pixel count and
   bounding box) is mechanical evidence of frame change only, and a
   requested verify whose before-capture fails means the click was not
   sent; element clicks report readable-state effect instead. Changed
   pixels are not semantic proof the intent was satisfied. Assertions and waits return a
   separate verdict; timeout, absent evidence, partial observation, and
   transport errors are never reported as success.
5. **Observable failures.** Structured error codes with human-readable
   reasons name ambiguity, staleness, unsupported operations, access
   barriers, timeout, target loss, and transport failures. Safety
   guarantees are never silently downgraded; side effects are never
   retried silently.
6. **Ownership and cleanup.** hand tracks what it created (processes,
   profiles, pages, artifacts) and cleans up only that. An attached browser
   is changed only by explicitly targeted operations; temporary settings
   are restored where possible.
7. **Accessibility and pixels are different evidence.** A semantic tree, a
   screenshot, and a geometry assertion answer different questions. Never
   infer accessibility compliance from geometry or pixel correctness from
   a tree.
8. **Keep both target models.** Browser CDP refs and desktop UIA refs are
   not interchangeable; viewport, screen, and client coordinates are
   distinct, and any conversion names its space and scale. Desktop capture
   states frame, DPI, and clamp in the reply
   ([ADR-0004](../adr/0004-capture-frame-and-dpi-are-stated.yaml)). Headless
   Chromium is not a visible desktop window; a joint visible-browser
   scenario requires an explicitly attached compatible browser and separate
   validation.

## Safety and privacy

- Background safety is the default. The per-call real-keyboard opt-in is
  named in the reply, is never a fallback after posted input fails, and
  does not relax target validation
  ([ADR-0002](../adr/0002-real-keyboard-input-is-opt-in.yaml)). Perception
  never restores, focuses, or re-z-orders a background target
  ([ADR-0005](../adr/0005-perception-is-measured-framed-and-background-safe.yaml)).
  Every action, including each action in a batch, revalidates its target
  first; a batch is ordered, not atomic.
- **Attention invariant, one explicit carve.** ADR-0006 forbids visible
  fixtures, popups, sound, and attention grabs on the owner's screen in any
  production path. ADR-0010 amends that rule for `allow_overlay:true` only:
  `desktop_act` accepts `{"type":"annotate",...}` with `ms` auto-clear,
  `desktop_session action:"clear_overlay"` clears immediately, and a call
  without `allow_overlay:true` refuses typed `overlay_policy`. The overlay
  is a non-interactive, click-through, silent layer that never takes focus,
  moves the pointer, or makes sound. ADR-0011 additionally gates that carve
  by presence: while `owner_present` is true, `allow_overlay:true` refuses
  typed `owner_present`. No other attention rule is weakened.
- **Presence-aware zero-steal (ADR-0011).** Read-only local session signals
  (`GetLastInputInfo` with wrap-safe `GetTickCount64` math,
  cursor movement, held keys and mouse buttons, and foreground/focus
  activity) drive an `active`/`afk` state machine with `HAND_AFK_MS`
  (default 15000 ms, clamped 1000..600000 ms). `hand_status.presence`
  reports `state`, `idle_ms`, `threshold_ms`, `last_signal`,
  `foreground_hwnd`, `typing`, `owner_present`, and `mode`. `desktop_act` defaults to
  `presence:"auto"`. `"afk"` is accepted for compatibility and follows
  `"auto"`: only measured AFK permits opt-in cursor, focus, clipboard and
  overlay writers. Neither mode can override an active owner. `"strict"`
  blocks these writers even when idle. Window move, resize, stacking,
  minimize, restore and close also require measured idle. Blocked writers
  return `owner_present`; posted messages and UIA background actions remain
  available (ADR-0012). `interrupt_on` defaults to `["input"]` and is
  forced on while `owner_present` is true in `"auto"` mode, or whenever
  shared input is enabled, so owner input aborts a burst with an `interrupted`
  verdict. `"afk"` keeps background-only bursts from being force-interrupted
  while still blocking every stealing writer. Changes in
  focus or held input restart the idle interval. Synthetic cursor state is
  frame metadata only, never the physical pointer. Presence telemetry stays
  local and is never uploaded.
- Elevated windows and inaccessible desktops fail explicitly; hand never
  escalates. Background-safe transport does not make a sensitive action
  safe — authorization stays with the calling agent.
- An owned browser uses its own temporary profile. External CDP attach is
  explicit and discloses that the endpoint can expose browser state.
  Browser credentials are never imported.
- A private Windows desktop isolates windows and input, not profiles,
  documents, or credentials. It is not a security sandbox.
- Capture only what the caller requests. Screenshots, text, titles, and
  logs can contain private data; there is no telemetry or upload by
  default, no secrets in diagnostic logs by default, and no persistent
  artifacts unless requested. On watched frames and `desktop_observe
  mode:"screen"` the default capture is the unredacted entire virtual
  desktop including background windows and connected monitors; per-call
  `privacyMasks` remain available. Watch frames, OCR text, and annotations
  stay in the local hand process and are returned only in tool replies to
  the local MCP client; hand has no streaming or upload path
  ([ADR-0010](../adr/0010-skydive-parity.yaml)). Snapshot/element/OCR-text content is labelled
  `content_trust` (`untrusted_page_content` / `untrusted_app_content`);
  labelling does not detect secrets. Named challenges and consent steps are
  not bypassed — return the blocker.
- A disconnect or crash does not undo a sent action. A response lost after
  dispatch is **outcome unknown**, never safe to replay; the client
  correlates request IDs and classifies unanswered dispatched calls
  itself. hand promises no crash recovery or durable action journal.

## Browser requirements

Implemented surface (evidence in [CAPABILITIES.md](CAPABILITIES.md)):

- Navigation and page/context lifecycle, including isolated named contexts
  with separate cookies and storage, multiple pages, popups, and frames
  with typed cross-origin limits. No accidental cross-context leakage.
- Semantic snapshots and refs by role, accessible name, text, CSS, and
  frame scope, with uniqueness and staleness enforced before acting.
  Navigation invalidates refs. Extended navigation results report observed
  HTTP status when known, `null` otherwise — never inferred from a title.
- Actions and form input: click (including right/middle/double and the
  `point={x,y}` viewport form, main frame only), type,
  hover, select, key, drag with data transfer, upload, download to a
  caller-named directory, dialogs, and ordered form/run batches with
  per-step verdicts and partial-failure reporting. No automatic opening,
  execution, or exfiltration of downloaded files.
- Waits for explicit conditions; assertions on DOM, accessibility,
  visibility, text, URL, and network observations with bounded polling;
  console, network, and page-error capture with stated limits.
- Network interception and mocks scoped per context, restored on teardown
  and cancellation; registrations are owned, serialized per context, and
  conflicting rules fail explicitly or follow documented priority.
- Deterministic clock, viewport, device-scale, locale, and permission
  controls where supported, with limits stated. Emulation never claims to
  be a real device or a substitute for assistive-technology testing.
- Layout and geometry checks, visual baselines with strict identity and
  tolerance as separate verdicts, and scoped audit checks (contrast, focus,
  target size) — four measured checks, not a WCAG audit or screen-reader
  verdict.
- Bounded opt-in traces (HAR, step captures, optional video) with
  caller-specified literal redaction. Redaction counts what it replaced;
  it never claims automatic secret detection.

Raw CDP is an explicitly advanced tool and does not broaden the desktop
safety contract.

## Desktop requirements

- Window and application lifecycle: find windows, observe state, launch an
  explicitly selected program on the owner or a hidden desktop, close only
  caller-selected resources. Launching is a side effect that needs caller
  authority. A hidden desktop is never entered by switching the user's
  desktop; when it cannot be established, launch refuses. The no-steal
  invariant covers hand's own operations — launched applications and their
  descendants may independently touch the interactive desktop, and that
  cannot be guaranteed against.
- Semantic trees with paging, roles, names, patterns, and coordinate
  provenance. Missing data is distinct from empty or false; an empty UIA
  walk is typed, never an empty list
  ([ADR-0003](../adr/0003-canvas-windows-are-typed-and-read-by-ocr.yaml)).
  OCR is offered only for windows with no native controls.
- Background UIA pattern actions and target-locked posted keyboard,
  pointer, and scroll messages. Selection, expand/collapse, and range
  operations are exposed only where a safe background mechanism exists.
  No silent reinterpretation of verbs across mechanisms.
- Capture of a selected window or region with exact source and
  image-to-screen mapping, stated frame/DPI/clamp, occlusion and
  minimized/elevated/secure-desktop restrictions reported rather than
  misleading pixels returned
  ([ADR-0004](../adr/0004-capture-frame-and-dpi-are-stated.yaml)).
- Waits on semantic state, window lifecycle, and bounded visual change,
  returning observed evidence separately from delivery. A vanished target
  mid-flow prevents later actions reaching a replacement.
- Clipboard reads are explicit and bounded; writes stay opt-in. Screenshots
  and clipboard data are never logged or uploaded by default.
- A warm live frame ring (`desktop_session action:"watch"`/`"unwatch"`)
  keeps the latest full-desktop frame and optional OCR in memory for
  zero-capture-latency `desktop_observe mode:"screen"` reads, reporting
  `frame_age_ms`/`generation` and `ocr.unavailable` when the Windows OCR
  language pack is absent. `desktop_act` `interrupt_on` (`"cursor"`,
  `"foreground"`, `"input"`, or an array) aborts a burst on owner
  pointer/foreground/input change; `pace` (`"deliberate"`, `"balanced"`,
  `"fast"`) sets inter-action cadence; `interrupted` is a reported verdict,
  never a protocol error; `interrupt_on` now defaults to `["input"]` so
  owner input aborts a burst without extra arguments.
- Presence-aware delivery (`desktop_act` `presence`:
  `"auto"`|`"strict"`|`"afk"`, default `"auto"`) gates input flags by
  read-only owner presence; `hand_status` reports `presence` state,
  threshold, idle time and last signal (ADR-0011).
- Opt-in on-screen annotations (`allow_overlay:true` and `{"type":"annotate"}`)
  are a local presentation channel only, bounded by `ms` auto-clear and
  `desktop_session action:"clear_overlay"`, with no activation, pointer
  movement, or sound (ADR-0010 carve of ADR-0006).

Coordinate spaces stay explicit: element and window rectangles in screen
pixels, target-bound pointer coordinates in client pixels, screenshots
carrying the mapping back to screen coordinates. OCR word centres are in
client pixels; the `sx`/`sy` screen mapping remains screen coordinates.
Multiple monitors, DPI,
and offscreen elements are never silently normalized.

## Performance gate

Performance is an acceptance gate measured on the owner's machine, never a
claim from the implementation language. Protocol (≥100 measured requests
after ≥10 warmups, median/p95/max, failures counted in the full set, one
request at a time) and dated results live in
[PERFORMANCE.md](PERFORMANCE.md). Initial targets: warm no-op round trip
p95 ≤ 50 ms; warm browser snapshot p95 ≤ 250 ms; desktop enumeration
p95 ≤ 250 ms; 1280×720 window capture p95 ≤ 500 ms. Release is blocked by
any failed measured operation or a p95 over target; thresholds change only
by documented spec revision with measured tradeoffs, never silently.

## Acceptance checklist

The release bar; each item needs a receipt in
[CAPABILITIES.md](CAPABILITIES.md) or a named gap:

1. One server discovers both domains with explicit engine availability.
2. Browser inspect → act → verify on a controlled fixture, plus a
   deliberately false assertion failing with observed evidence.
3. Background desktop window actuated with proven state change while
   foreground and pointer stay unchanged; ambiguous and stale targets
   refuse without touching the wrong window.
4. A target that ignores posted input reports delivered-but-unverified
   (without `verify:true`; with it, pixel evidence is mechanical only);
   elevated targets refuse.
5. Navigation invalidates refs; attached external browsers survive
   shutdown with only hand-created pages closed.
6. Cross-domain failures do not corrupt the other session; unanswered
   dispatched calls classify as unknown.
7. Context isolation proven both ways (cookie and mock in one context,
   absent in the other; cancellation restores interception).
8. Popup, frame, download, upload, dialog, console error, and failed
   assertion exercised locally with artifacts inside requested
   destinations.
9. Private/hidden-desktop launch actuated with owner foreground and
   pointer unchanged; unsupported controls refuse typed, never fall back
   to physical input.
10. Typed absence is not `false`; stale targets cannot receive later
    actions; wait timeout is distinguishable from postcondition success.
11. Trace opt-in, caller redaction, owned-artifact cleanup; no false
    secret-detection claim.
12. Source-level no-steal checks plus live fixtures prove no physical
    pointer move, activation, or global injection on the default path,
    with owner-caused changes attributed by raw before/after samples.
13. Package installation and MCP discovery proven from the public install
    route before any release claim.

## Known risks

- One process serves both domains; there is no crash isolation between
  them, and internal module boundaries do not prove otherwise.
- Browser refs and UIA refs have different lifetimes; no common ID may
  erase that difference.
- Some applications require foreground focus, read raw input, run elevated,
  use a secure desktop, or expose no UIA. For those, hand refuses or
  reports unverified — hidden operation and the no-steal invariant outrank
  coverage and latency.
- "Complete" means the capabilities above with honest reporting of
  unimplemented or platform-impossible cases — not that every application
  is controllable invisibly.

Decisions behind this contract: [ADR-0002](../adr/0002-real-keyboard-input-is-opt-in.yaml)
(opt-in real keyboard), [ADR-0003](../adr/0003-canvas-windows-are-typed-and-read-by-ocr.yaml)
(typed canvas absence, OCR), [ADR-0004](../adr/0004-capture-frame-and-dpi-are-stated.yaml)
(stated capture frame and DPI), [ADR-0005](../adr/0005-perception-is-measured-framed-and-background-safe.yaml)
(measured, framed, background-safe perception), and
[ADR-0006](../adr/0006-no-steal-contract.yaml) (no-steal contract), and
[ADR-0010](../adr/0010-skydive-parity.yaml) (0.12.0 Skydive parity,
local-only no-upload stance, and the explicit opt-in overlay carve of
ADR-0006's attention invariant), and
[ADR-0011](../adr/0011-zero-steal-adaptive-posture.yaml) (0.13.0
presence-aware zero-steal posture, AFK-gated input flags, and synthetic
cursor telemetry).

