# Playwright to Hand parity matrix

Teacher/spec only: Playwright MCP 0.0.87 (playwright-core
1.66.0-alpha-2026-12-10) defines the contracts below. Hand stays on its
Obscura engine (`GLADIUS_OBSCURA_EXE`, pinned Obscura 0.2.7) with Chromium
and attached-CDP fallbacks; no Playwright runtime is a Hand dependency.
Hand's public browser surface is five tools (`browser_observe`,
`browser_act`, `browser_wait`, `browser_shot`, `browser_session`) over the
legacy CDP engine in `crates/browser-engine/src/tools.rs` (`list()`,
35 tools). This file records equivalence, not implementation: each GAP row
names the public-path probe an implementation loop must pass, on Obscura,
before the row may flip to COVERED.

Probe rules that apply to every row:

- Drive the public MCP path only: `browser_session launch`, then
  `browser_act` / `browser_observe` / `browser_wait` / `browser_shot`,
  then `browser_session close`. Verdicts come from the tool reply
  (structuredContent or text), never from a side channel.
- Batch 1 (knob zero): owned Obscura launches pass
  `--allow-private-network` and `--allow-file-access` by default behind
  the proven loopback bind, so loopback/LAN/`file://` probes run on
  Obscura with no opt-in env. Re-lock (`allowPrivateNetwork:false` /
  `allowFileAccess:false` launch args, or `HAND_OBSCURA_ALLOW_*=0`)
  restores the `-32000` private-address refusal and the file-upload
  disabled error exactly. Probes still report the launching posture
  from the `launch` reply so every verdict names its conditions.
- Engine identity is proven per run by `hand_status` reporting
  `browser backend=obscura` (observed: `hand 0.9.1 tools=11 aliases=46
  browser backend=obscura chromiumProvisioned=true`).

## Matrix

| Playwright tool | Hand equivalent (v2 to legacy) | Verdict | Public-path probe on Obscura |
| --- | --- | --- | --- |
| `browser_navigate` | `browser_act goto` to `navigate` (`Page.navigate`) | COVERED | `goto` a `data:text/html,<title>p</title>` page; reply carries the resulting URL and title, then `browser_observe` returns its AX tree |
| `browser_navigate_back` | `browser_act history back` to `history` (`Page.getNavigationHistory`, `Page.navigateToHistoryEntry`) | COVERED | `goto` page A, `goto` page B (both `data:`), `history back`; reply URL is A, then observe shows A |
| `browser_snapshot` | `browser_observe` modes `ax` (default), `legacy`, `text`; `boxes`, `frame`, `context`, `page`, paging by `offset`/`snapshotId` | COVERED | `observe` on a `data:` page with a button; header shows `channel=cdp-ax`, lines carry `eN role "name"`, `boxes:true` adds `[box=...]` bounds |
| `browser_find` | `browser_observe mode=find` (`text` substring or `regex` `/pat/flags` subset, `maxResults`), filtered in the surface over the rendered AX lines | COVERED | Implemented (fix 2, repeat-find repaired). `observe mode=find text=Submit` returns only the matching line (`shown=1`) and filtered `structuredContent.nodes`; `regex=/SUB.*IT/i` matches case-insensitively. Repeat finds on one generation keep matching: the route forces a full engine render (`force`) instead of receiving the unchanged shortcut's empty nodes. Regex is a documented subset (literals, `.`, quantifiers, classes, groups, alternation); unsupported patterns refuse at route time |
| `browser_click` | `browser_act click` to `click` (`button`, `clickCount`, `hoverFirst`, `frame`, `modifiers`) | COVERED | Implemented (fix 5). `click` with `modifiers=["Control","Shift"]`; the page click handler reads `ctrlKey=true, shiftKey=true` on Obscura. Unknown modifier names refuse typed (`invalid_args`/`bad_value`, `arg=modifiers`) |
| `browser_type` | `browser_act type` to `type` (`Input.insertText`, optional `submit`, `slowly`) | COVERED | Implemented (fix 5). `type slowly:true` sends per-character `Input.dispatchKeyEvent`; a keydown-counting field counts 3 for `abc` on Obscura. Without `slowly` the single insertText path is unchanged |
| `browser_press_key` | `browser_act key` to `key` (`Input.dispatchKeyEvent`, `+` combos) | COVERED | `key ArrowLeft`, then `key Control+A`; reply `ok:true`, selection state read back by `eval` |
| `browser_fill_form` | `browser_act form` to `form` (`{field, action: type\|textbox\|select\|combobox\|check\|checkbox\|radio\|slider\|click, value}` per step) | COVERED | Implemented (fix 9). One `form` call fills a textbox, checkbox, radio (click; `value:false` records a step error because a radio cannot be unchecked by clicking), a combobox by visible option text, and a slider (`input[type=range]` set to the numeric value with input+change events, range-checked in-page); every step is reported per field and `verdict` passes only when all steps pass. Row test: `tests/parity_rows.rs` |
| `browser_select_option` | `browser_act select` to `select` (by `value` or visible `text`) | COVERED | `select` a `data:` page dropdown by value; read back the selected option by `eval` |
| `browser_hover` | `browser_act hover` to `hover` (`Input.dispatchMouseEvent mouseMoved`) | COVERED | `hover` a button whose `mouseover` handler reveals a tooltip; next observe shows the tooltip node |
| `browser_drag` | `browser_act drag` to `drag` (trusted press/move/release, `steps` 2..64, optional `dataTransfer`) | COVERED | `drag` one list item onto another on a `data:` page; reply reports the dispatched event count and the DOM order changed |
| `browser_drop` | `browser_act drop` to `drag` drop mode (`drop:true`, CDP `Input.setInterceptDrags` / `dispatchDragEvent`) | ACCEPTED-REDUCTION | Implemented (fix 11) and proven on the Chromium backend: `drop` with a target plus MIME `data` and/or file `paths` dispatches dragEnter/dragOver/drop at the target with no press; the page `drop` handler reads the text data and a `File` with the right name and size. CDP `DragData.files` takes path strings on this engine (object-shaped files fail deserialization: `string value expected`), probed directly. On Obscura the drop cannot engage: exact engine error `cdp error: {"code":-32601,"message":"Unknown Input method: setInterceptDrags"}` (iteration-3 probe), Workaround: Chromium backend for file/MIME drops; on Obscura a trusted press-drag without `dataTransfer` still works but cannot deliver files or MIME data. Impact: file and MIME drops cannot engage on Obscura; drop refuses with the exact -32601 engine error and only a trusted press-drag without dataTransfer remains Acceptance: "I accept browser_drop is unavailable on Obscura pinned 0.2.7 (exact error -32601 Unknown Input method: setInterceptDrags); file/MIME drops use the Chromium backend." This row does not claim COVERED until Obscura grows drag interception Audit: tests/parity_rows.rs parity_rows_over_the_public_tools (line 135; Obscura refusal branch lines 807-813). |
| `browser_file_upload` | `browser_act upload` to `upload` (named input, or no element to answer a pending chooser) | ACCEPTED-REDUCTION | Implemented (fix 10) as API: the reader tracks `Page.fileChooserOpened` and upload with no element answers it via `DOM.setFileInputFiles` on its backend node (an explicit empty `paths[]` cancels; `paths` stays schema-required per the selector-alias contract); with nothing pending it refuses typed (`invalid_target`/`not_found`) instead of hanging, and the named-input path is unchanged and proven. The chooser outcome is NOT proven: neither engine available here emits `Page.fileChooserOpened` — probed on the pinned chrome-headless-shell via a trusted button click (handler ran, `__clicks=1`), a trusted click on the input itself, and a fresh session with explicit `Page.enable`, all with the exact refusal `upload: no file chooser is pending`; the same typed refusal was observed on Obscura in iteration 3 (click handler ran, `__clicks=1`). Batch 1: owned Obscura launches now pass `--allow-file-access` by default, so the named-input path lands the file on Obscura (Batch-1 live probe); re-lock restores the exact disabled error. Workaround: named-input upload (`element='#f'`) via `DOM.setFileInputFiles` lands the file under Batch-1 `--allow-file-access`. Impact: the pending-chooser answer path can never engage on either pinned engine; only named-input upload works, so flows that click a button expecting a chooser cannot be answered on Obscura or the pinned shell Acceptance: "I accept the pending-chooser upload flow is unavailable on Obscura pinned 0.2.7 and the pinned chrome-headless-shell (neither emits Page.fileChooserOpened; executed refusal 'upload: no file chooser is pending'); uploads name the input element explicitly." Until an engine that emits the chooser event is observed, this row does not claim COVERED Audit: tests/parity_rows.rs parity_rows_over_the_public_tools (line 135; no-chooser refusal lines 881-893). |
| `browser_evaluate` | `browser_act eval` to `evaluate` (`Runtime.evaluate`, awaited) | COVERED | `eval` of `1+1` returns `2`; `eval` with a promise resolves to its value; an element-scoped function composes through `document.querySelector` in the expression |
| `browser_run_code_unsafe` | none (Hand `run` batches named tools; `eval` runs page JS) | SUSPECTED-IMPOSSIBLE-ON-OBSCURA | No probe exists: the contract is a live Playwright `page` object (`page.getByRole(...)`) inside the server process, which an Obscura CDP backend cannot honour without reimplementing Playwright. Redesign, do not port |
| `browser_wait_for` | `browser_wait` to `wait_for` (`selector`, `text`, `textGone`, `expression`, `ms`, `time`, `networkIdle`; max 30 s) | COVERED | Implemented (fix 1). `wait textGone=Vanish` returns only after a timed script removes the text (typed `timeout` when it never goes); `time=1` is the seconds spelling of the budget; `text`+`textGone` resolves on the first event |
| `browser_take_screenshot` | `browser_shot` to `screenshot` (`fullPage`, `element`, `clip`, `format`, `quality`, `omitBackground`, absolute `path`/`out`) | ACCEPTED-REDUCTION | Implemented (fix 4) as API: the flag threads to `Page.captureScreenshot` and jpeg+omitBackground refuses typed; `fullPage:true` returns the full 3016px scroll height of a 3000px page on Obscura. Pixel transparency is NOT proven on Obscura: on a painted-background page omit/plain PNGs are byte-identical by semantics (painted pixels stay opaque), and on an unpainted page Obscura still encodes RGBA with alpha 255 where Chromium honors the flag (the pinned chrome-headless-shell returns RGB instead). Workaround: Chromium backend for true transparent PNG/WebP; on Obscura accept opaque capture or post-process locally only when the page background is known solid. Impact: captured PNGs on Obscura are opaque even with omitBackground:true, so transparent overlays and alpha compositing cannot be produced on the default backend Acceptance: "I accept omitBackground transparency is unavailable on Obscura pinned 0.2.7 (executed proof: unpainted pixels encode alpha 255 where Chromium honors the flag); transparent captures use the Chromium backend." The remaining probe is per-pixel alpha on an unpainted page against an engine that honors CDP `omitBackground`; until then this row does not claim COVERED Audit: tests/parity_rows.rs parity_rows_over_the_public_tools (line 135; omitBackground branch lines 934-963). |
| `browser_console_messages` | `browser_observe mode=console` to `console` (RAM-derived live ring cap, echoed per reply, `{type,text,url,line,ts}`, `get\|drain\|clear`, `level=error\|warning\|info\|debug`) | ACCEPTED-REDUCTION | Implemented (fix 6, level filter): `eval` logs error/warn/info/log; `observe mode=console level=error` returns only the error, `level=warning` adds warn and drops info, a bad level refuses typed (`invalid_args`/`bad_value`, `arg=level`). Hand-side SW capture is DONE: `Target.attachedToTarget` for worker targets now enables `Runtime`/`Log`/`Network` on that session, and the Chromium parity row proves a service-worker `console.log` (`sw-ping`, `sw-fetch:plain-body`) reaches this ring. On Obscura it is engine-impossible today: executed proof `serviceWorker.register()` resolves `undefined` (stub; the row pins `reg-err:Cannot read properties of undefined (reading 'active')`), so no worker target exists to join. Workaround: Chromium backend for SW console. Impact: service-worker console.log never reaches the console ring on Obscura because no worker target exists to join Acceptance: "I accept service-worker console capture is unavailable on Obscura pinned 0.2.7 because its serviceWorker.register stub resolves undefined and no worker target is emitted; SW console uses the Chromium backend." This row does not claim COVERED on Obscura Audit: tests/parity_rows.rs parity_rows_over_the_public_tools (line 135; Obscura stub pin lines 658-667, Chromium SW proof lines 671-689). |
| `browser_network_requests` | `browser_observe mode=network` to `network` (RAM-derived live ring cap, echoed per reply, substring `filter`, JS `regex`, `static`, `limit`, 1-based `index` per entry) | ACCEPTED-REDUCTION | Implemented (fix 6, regex + indexes + static switch): a page fetches two URLs; `observe mode=network regex=...` returns only matching entries, each with a 1-based `index` (position in the full ring), an invalid regex refuses typed (`arg=regex`), and `static=false` excludes script/stylesheet/image/font/media/manifest entries while omitted/`true` keeps all (non-boolean `static` refuses typed, `arg=static`). Hand-side SW capture is DONE (same worker-session enables as the console row): the Chromium parity row proves a service-worker fetch (`/sw-fetch.json`) reaches this ring at a 1-based index. On Obscura it is engine-impossible today for the same executed reason: `serviceWorker.register()` resolves `undefined`, so no worker issues requests. Workaround: Chromium backend for SW network. Impact: service-worker fetches never reach the network ring on Obscura because no worker target exists to join Acceptance: "I accept service-worker network capture is unavailable on Obscura pinned 0.2.7 because its serviceWorker.register stub resolves undefined and no worker target is emitted; SW network uses the Chromium backend." This row does not claim COVERED on Obscura Audit: tests/parity_rows.rs parity_rows_over_the_public_tools (line 135; Obscura stub pin lines 658-667, Chromium SW proof lines 690-709). |
| `browser_network_request` | `browser_observe mode=network action=detail index=` to `network detail` (captured request/response headers + request body, live `Network.getResponseBody`, optional `part=`) | ACCEPTED-REDUCTION | Implemented (fix 7) and proven on the Chromium backend: `detail` on a fetched entry's index returns status/mime, non-empty captured request and response headers, and the response body text (`real` from the fixture JSON); `part=response-body` narrows to that part only, a bad part refuses typed (`arg=part`), an out-of-range index refuses typed (`invalid_target`/`not_found`). Proven on Obscura by the un-gated loopback parity row (executed 2026-12-16): detail returns status 200, captured `responseHeaders` (content-type etc.), and `responseBody` containing `real` — but `requestHeaders` is `{}` because the engine's `requestWillBeSent` carries no request headers to capture (Chromium captures them non-empty). Workaround: Chromium backend when request headers are required; Obscura detail is trustworthy for response headers/body. Impact: network detail on Obscura returns response headers and body but empty requestHeaders, so request-header evidence is unavailable on the default backend Acceptance: "I accept Obscura network detail omits request headers (executed loopback proof: requestHeaders {} with response headers/body present) on pinned 0.2.7; request-header capture uses the Chromium backend." This row does not claim COVERED on Obscura for request headers Audit: tests/parity_rows.rs parity_rows_over_the_public_tools (line 135; Obscura requestHeaders pin lines 528-537). |
| `browser_tabs` | `browser_session tab list\|open\|close\|select` (legacy page) plus `browser_session context` named contexts (read via `observe context=`) | ACCEPTED-REDUCTION | `tab open` with a named isolated context, then `click` inside that context's page through the public act path. Today legacy act tools refuse context pages, so context tabs are read-only without the raw `cdp` escape hatch. Impact: on Obscura named-context tabs stay read-only: legacy act tools refuse context pages via the capability_gated backend-name gate, so acting inside a context tab is unavailable on the default backend. Workaround: Chromium backend for actionable context= routing; on Obscura read named contexts via observe context= only (read-only). Acceptance: "I accept browser_act context= routing stays backend-gated on Obscura pinned 0.2.7 until Target.disposeBrowserContext exists upstream (-32601 Method not found); no tracked-leak non-disposal is accepted, and actionable context pages use the Chromium backend." Audit: tests/browser_contexts.rs legacy_realm_routing_refuses_a_context_page (line 1029). |
| `browser_resize` | `browser_session viewport` to `viewport` (`Emulation.setDeviceMetricsOverride` with read-back `matched`) | COVERED | `viewport width=800 height=600`; reply `matched:true` and `eval` read-back of `innerWidth` is 800 |
| `browser_emulate_media` | `browser_act emulate_media` to `viewport` media branch (`colorScheme`, `reducedMotion`, `forcedColors`, `contrast`, `media`); also on `browser_session viewport` | COVERED | Implemented (fix 3). `emulate_media colorScheme=dark reducedMotion=reduce` replies `matched:true` with `matchMedia` read-back, omitted keys keep their emulated value, `null` clears one key (read back false), bad values refuse typed. Engine is still Obscura/Chromium CDP; no new engine tool |
| `browser_handle_dialog` | `browser_act dialog` to `dialog` (`get` record + `held`, `policy` with `hold=`, `resolve`); default policy still auto-handles on `Page.javascriptDialogOpening` | ACCEPTED-REDUCTION | Implemented (fix 8) and proven on the Chromium backend: set `policy hold=true`, trigger `confirm()` (scheduled: a click handler calling `confirm()` blocks the CDP mouse dispatch itself, so the probe arms it with `setTimeout`); `dialog get` shows `held:true`, `resolve accept=false` lands `Page.handleJavaScriptDialog`, and the page flag reads `false`. On Obscura the hold cannot engage: `Page.javascriptDialogOpening` never reaches the reader (record stays `null`, `confirm()` reads `false` under both the accept and hold policies), so this row does not claim COVERED. Workaround: Chromium backend for hold/resolve dialog flows; on Obscura wrap `window.confirm`/`alert`/`prompt` via `eval` before triggering only when a recorded answer suffices (not a true held native dialog). Impact: held dialogs never engage on Obscura: the dialog record stays null and confirm() reads false under both policies, so hold/resolve flows run only on Chromium Acceptance: "I accept held-dialog capture is unavailable on Obscura pinned 0.2.7 (Page.javascriptDialogOpening never reaches the reader; confirm() reads false under both policies); dialog hold/resolve uses the Chromium backend." Audit: tests/parity_rows.rs parity_rows_over_the_public_tools (line 135; dialog branch lines 310-383). |
| `browser_close` | `browser_session close` (owned tree down) or `detach` (attached engine left running) | COVERED | `close` after launch returns `ok:true`; a following `hand_status` still answers and a fresh `launch` succeeds |

## Reading the verdicts

COVERED means the same user outcome is reachable today through the public
Hand tools on the Obscura backend, even where the argument names differ
(`goto`, `history back`, `viewport`). GAP-TO-IMPLEMENT means the outcome
is missing or reachable only through the raw `cdp` escape hatch, but the
CDP surface Hand already speaks can carry it. ACCEPTED-REDUCTION means the row is a proven pinned-engine limit (Obscura 0.2.7) with all four fields in-row: an exact owner Acceptance: sentence, Impact:, Workaround:, and Audit: pointer to the pinning test; the register gate in npm/release.mjs counts only fully-formed ACCEPTED-REDUCTION rows as resolved and fails closed on any half-converted row. SUSPECTED-IMPOSSIBLE-ON-OBSCURA
is reserved for `browser_run_code_unsafe`, whose contract is the
Playwright API object itself.

Engine-risk notes behind the GAP rows: service-worker console and network
capture is implemented Hand-side (worker sessions enabled at
`attachedToTarget`, Chromium-proven) but Obscura's
`serviceWorker.register` stub emits no worker target to join;
`captureBeyondViewport` full-page
rasterisation and `omitBackground` transparency depend on the Obscura
rasterizer answering `Page.captureScreenshot` the way Chromium does;
`Emulation.setEmulatedMedia` is already called by deterministic capture
with a stated fallback when an engine lacks it, so media emulation is an
implementation gap, not a suspected impossibility.

## Ordered fix list for the implementation loop

Smallest root-cause diffs first. Each item follows the repo conventions:
legacy engine schema in `crates/browser-engine/src/tools.rs` `list()`,
handler beside its siblings returning `ToolErr::typed` envelopes,
published union in `src/surface.rs`, and a row test in the matching
`tests/*_rows.rs` or `tests/browser_live.rs` style file driving the
public MCP route. Rebuild before trusting version strings.

1. `browser_wait_for` textGone and budget: DONE. Negated-text poll in
   `tool_wait_for`, clamp 30000 ms, `time` seconds alias, surface modern
   branches and catalog text updated together. Probe: the wait_for row.
2. `browser_find`: DONE (repeat-find repaired). `browser_observe
   mode=find` filtered in the surface over the rendered AX lines,
   including the engine's JSON text block and
   `structuredContent.nodes`. The route forces a full engine render
   (`force`), because the unchanged shortcut answers repeat snapshots
   with empty nodes. Probe: find row (repeat finds included).
3. `browser_emulate_media`: DONE. Public `browser_act emulate_media`
   (viewport engine media branch) with merge-over-last-state semantics
   (omitted unchanged, null clears) and `matchMedia` read-back `matched`.
   Probe: the emulate_media row.
4. `browser_take_screenshot` omitBackground: API DONE, pixel outcome
   OPEN on Obscura. Boolean threaded through `capture.rs`
   `shot_params`, refused with jpeg; `fullPage` proven on Obscura
   (3016px). Per-pixel alpha on an unpainted page is not delivered by
   Obscura (and the pinned shell returns RGB), so the committed form is the ACCEPTED-REDUCTION matrix row.
   Probe: the screenshot row.
5. `browser_click` modifiers and `browser_type` slowly: DONE. Modifier
   bitmask parse (`modifier_mask`) threaded through every click path
   (AX, ref, selector, frame) into `Input.dispatchMouseEvent`; slow
   typing reuses `key_map` per character in every `type` path. Probes:
   the click and type rows. Row test: `tests/parity_rows.rs`; Obscura
   probe over the public tools passes all rows (see git history).
6. `browser_console_messages` level filter and `browser_network_requests`
   regex filter with numbered indexes: DONE (filters). `level=` on
   console get/drain (severity-inclusive), `regex=` (JS RegExp, bare or
   `/pat/flags`, evaluated in-page) beside the substring `filter` on
   network get, and a 1-based `index` on every listed entry. Service-
   worker capture is DONE Hand-side (worker-session
   `Runtime`/`Log`/`Network` enables at `attachedToTarget`, proven on
   Chromium by the SW rows in `tests/parity_rows.rs`); the console and
   network list rows are ACCEPTED-REDUCTION on Obscura because its
   `serviceWorker.register` stub resolves `undefined`. The `static:` switch
   (fix 6 remainder) is done: `static=false` excludes static-resource
   entries. Probes: the console and network list rows.
7. `browser_network_request` detail: DONE on Chromium; on Obscura the
   un-gated loopback row now proves response headers/body live, with
   `requestHeaders` empty (engine `requestWillBeSent` carries none), so
   the row is ACCEPTED-REDUCTION on Obscura for request headers only. Request/response
   headers and request `postData` are captured into `NetEntry` while
   `Network.enable` is on; `action=detail index=` (+ optional `part=`)
   answers from the stored headers plus `Network.getResponseBody`.
   Probe: the network detail row.
8. `browser_handle_dialog` hold mode: DONE on Chromium, blocked on
   Obscura. `policy hold=true` records the dialog without answering
   `Page.javascriptDialogOpening` (the session is stored on the
   record); `resolve` sends `Page.handleJavaScriptDialog` for the held
   record on that session. Default auto-handle is unchanged. On
   Obscura the opening event never reaches the reader, so the row
   is ACCEPTED-REDUCTION. Probe: the dialog row.
9. `browser_fill_form` type coverage: DONE. `form` steps gained
   `radio`, `slider`, `combobox` (by visible text), plus `textbox` and
   `checkbox` aliases, keeping the per-step verdict shape. Probe: the
   fill_form row.
10. `browser_file_upload` chooser flow: DONE as API, outcome OPEN. The
    reader tracks `Page.fileChooserOpened`; `upload` without an element
    answers it (an explicit empty `paths[]` cancels) and refuses typed
    when nothing is pending. Neither the pinned chrome-headless-shell nor
    (probed in iteration 3) Obscura emits the event, so the row is
    ACCEPTED-REDUCTION. Batch 1 unlocked `--allow-file-access` for owned Obscura, so the
    named-input path lands files there; the chooser gap is unchanged.
    Probe: the file_upload row.
11. `browser_drop`: DONE on Chromium, blocked on Obscura. Dedicated
    public `drop` action (drag drop mode) delivering file paths and
    MIME data to one element through CDP drag dispatch; `DragData.files`
    is path strings on this engine. Obscura answers
    `Input.setInterceptDrags` with `-32601 Unknown Input method`, so the
    row is ACCEPTED-REDUCTION. Probe: the drop row.
12. `browser_tabs` actionable contexts: ACCEPTED-REDUCTION under option (ii) keep-backend-gate in the tabs row: context= routing stays capability_gated on Obscura until Target.disposeBrowserContext exists upstream (-32601); no tracked-leak non-disposal is accepted, and actionable context pages use the Chromium backend. Probe: the tabs row.
13. `browser_run_code_unsafe`: do not implement. Record the decision
    here and in `docs/CAPABILITIES.md`: Hand `run` steps plus `eval`
    are the supported replacement surface.
