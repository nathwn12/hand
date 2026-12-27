# Capabilities: verified and missing

Scope: the initial integration slice. A checked item was exercised on this
machine in this working tree; an unchecked item is missing or unverified and is
not to be claimed.

## Last receipted release: `0.9.0` (2026-12-15); `0.11.0`/`0.12.0`/`0.13.0` receipts pending re-run

Receipts below are for the 0.9.0 release commit; re-run them on the 0.13.0 tree before claiming them for it. The 0.12.0 and 0.13.0 additive contract tables below are contract statements, not live receipts: a concurrent session holds the live dev-profile binary, so no dev-profile build or live binary probe was run by the docs lane. Integration owns the re-run.

### 0.13.0 additive contract (decisions, receipts pending)

| Contract | Where it is defined |
| --- | --- |
| Read-only presence state machine (`active`/`afk`, `GetLastInputInfo` wrap-safe against `GetTickCount64`, `SetWinEventHook EVENT_SYSTEM_FOREGROUND`, typing/foreground activity); `HAND_AFK_MS` default 15000 clamped 1000..600000 | [ADR-0011](../adr/0011-zero-steal-adaptive-posture.yaml), [SPEC.md](SPEC.md) |
| `hand_status.presence` (`state`, `idle_ms`, `threshold_ms`, `last_signal`, `foreground_hwnd`, `typing`, `owner_present`, `mode`) and `HAND_AFK_MS` env-presence boolean | [ADR-0011](../adr/0011-zero-steal-adaptive-posture.yaml), `src/server.rs` |
| `desktop_act` `presence` (`"auto"`|`"strict"`|`"afk"`, default `"auto"`) with typed `owner_present` refusal on cursor/focus/clipboard/overlay writers; `"afk"` follows `"auto"` and requires measured AFK for these flags; `"strict"` always blocks them | [ADR-0012](../adr/0012-measured-presence.yaml), [PRIVACY.md](../PRIVACY.md) |
| Default `interrupt_on:["input"]`, forced while `owner_present` or `presence:"strict"`, aborts a burst on owner input with an `interrupted` verdict, never a protocol error | [ADR-0011](../adr/0011-zero-steal-adaptive-posture.yaml), [ADR-0010](../adr/0010-skydive-parity.yaml) |
| Synthetic cursor state as frame metadata only, never the physical pointer; ADR-0006 invariants preserved; ADR-0010 overlay additionally gated by presence | [ADR-0011](../adr/0011-zero-steal-adaptive-posture.yaml), [ADR-0006](../adr/0006-no-steal-contract.yaml) |

### 0.12.0 additive contract (decisions, receipts pending)

| Contract | Where it is defined |
| --- | --- |
| Warm full-desktop frame ring (`desktop_session action:"watch"`/`"unwatch"`, `ocr` default true, `interval_ms`); `desktop_observe mode:"screen"` reads warm latest frame with `frame_age_ms`/`generation`; `hand_status` reports `watch` | [ADR-0010](../adr/0010-skydive-parity.yaml), [SPEC.md](SPEC.md), `tests/` |
| OCR always-on on watched frames; `ocr:false` opts out; missing Windows OCR language pack degrades to `ocr.unavailable` | [ADR-0010](../adr/0010-skydive-parity.yaml), [PRIVACY.md](../PRIVACY.md) |
| User-priority interrupt (`desktop_act interrupt_on` with `"cursor"`, `"foreground"`, `"input"`, or an array) and cadence (`pace` with `"deliberate"`, `"balanced"`, `"fast"`); `interrupted` verdict, never a protocol error | [ADR-0010](../adr/0010-skydive-parity.yaml) |
| Opt-in on-screen annotations (`allow_overlay:true`, `{"type":"annotate",...}`, `desktop_session action:"clear_overlay"`); typed `overlay_policy` refusal without opt-in; auto-clear; no focus/cursor/sound | [ADR-0010](../adr/0010-skydive-parity.yaml) explicit carve of [ADR-0006](../adr/0006-no-steal-contract.yaml) |
| Persistent agent preferences (`desktop_session action:"instructions"`, `text` empty clears, `memory_reset`); echoed in `initialize.instructions` and `hand_status` | [ADR-0010](../adr/0010-skydive-parity.yaml) |
| Unredacted full-desktop default including background windows/monitors; local-only, no telemetry or upload; `privacyMasks` still per call | [ADR-0010](../adr/0010-skydive-parity.yaml), [PRIVACY.md](../PRIVACY.md) |

 The
0.11.0 destructive redesign publishes 9 tools and 0 aliases (added
`desktop_observe mode:"screen"`, `desktop_session action:"pin"|"unpin"|"status"`,
`browser_act action:"wait"`, `desktop_act actions:[{type:"wait_for"}]`;
removed `browser_wait`, `desktop_wait`, and all 46 deprecated aliases), with
tighter browser click settle (15/60 ms, 5 ms poll) and desktop capture
(WGC negative cache + 250 ms deadline, 20 ms stale-detection sleep, 9-point
occlusion probe). Each row names its command; re-run on the tree you ship.
Historical sections below keep their original dates and tool names as receipts.

| Claim | Evidence |
| --- | --- |
| Desktop lib suite green serially | `cargo test --locked -p desktop-engine --lib -- --test-threads=1` → 443 passed, 0 failed, 12 ignored. Parallel runs on an owner-active machine flake ~1 focus-sensitive live test per run; every such test passes solo repeatedly |
| Hidden-desktop observe/act/readback | Farm probe (hidden Notepad): observe 53 elements cross-desktop, UIA `type` verified ~95 ms background, readback contains marker, foreground unchanged |
| Exact-size shot | Same farm: native 1044×946; `width:500,height:400` → PNG IHDR exactly 500×400, backend honestly `printwindow` on the hidden desktop (GPU gate refuses non-interactive desktops) |
| GPU capture, occluded real window | ArcInstaller window occluded below the foreground window, captured via `graphics_capture` (602×572 DWM frame, not blank); foreground/cursor unchanged, clean close. Shipped as the repo screenshot |
| Browser headless loop | Dev exe: launch ~0.8 s, goto example.com ~0.2 s wall (200), AX observe, eval inject, type, click, title readback, 1280×720 shot, close; foreground/cursor unchanged |
| GPU-agnostic adapters | Multi-adapter DXGI discovery with per-candidate device creation, software-adapter classification tests, no vendor/model branching; exact-size GPU scaling with labeled CPU fallback (`gpu_scale_exact_sizes` green) |
| Hidden launch | `hidden_process_window_resolves_and_captures_from_owner` green after the jobless fallback: packaged stubs that refuse job-list creation (error 5) retry jobless with `hard_kill_cover=false` |
| Wiring | `settings.json` spawns the dev `hand.exe` + pinned obscura; fresh-spawn `hand_status` returns `hand 0.9.0 tools=11 aliases=46 browser backend=obscura chromiumProvisioned=true` |

Known remaining gaps are unchanged from the sections below (no
crash-isolation between domains, no callback files, no macOS/Linux).
The owner-thread elements walk no longer leaves the thread unable to
switch desktops (`elements_walk_leaves_thread_able_to_switch_desktop_immediately`
green; restore landed in `6d7328e`).

## Environment used (historical: 0.4.0 receipts)

| | |
| --- | --- |
| Host | `NECESSE`, Windows 11 Pro, x64, Ryzen 7 5800X, 31.9 GB |
| Build | `cargo` 1.100.0, dev and release profiles, `hand 0.4.0` |
| Browser | `chrome-headless-shell` 158.0.8127.36 (`Google Chrome for Testing`) |
| Browser path | `%LOCALAPPDATA%\gladius\chromium\158.0.8127.36-9655950d\chrome-headless-shell-win64\chrome-headless-shell.exe` |
| Browser SHA-256 | `c8522395b1e3c0cb9c86308b4a963abf6a2bb49d28acddb76ca26fe8b68a3be5` (matches `crates/browser-engine/scripts/chromium-manifest.json`) |

Full Chrome for Testing is an opt-in fallback selected with `GLADIUS_CHROMIUM`; `chrome-headless-shell` is the pinned default.

## Verified

| Capability | Evidence |
| --- | --- |
| One executable, one stdio MCP connection | `tests/discovery.rs` (14 passed, `cargo test --locked --test discovery` in this gate run): initialize, ping, tools/list, tools/call, server/discover, version gate |
| Both catalogs plus hand's own tools, legacy bodies byte-identical except the declared additions in `baseline/declared-additions.json` | `catalog_is_the_floor_plus_hand_additions`, `tool_bodies_are_engine_bodies_under_the_prefix` (compares each published body with `baseline/hand-catalog.json` after the declared paths are checked present and stripped; `baseline/test/declared-additions.test.mjs` proves it red on an undeclared addition and on a deleted one); independent `node baseline/scripts/compare-catalog.mjs --serve target/debug/hand.exe` PASS in this gate run: 32/32 legacy tools compared, 14 hand tools reported as extras, 0 declared addition groups, 0 property-description rewrites and 0 undeclared title/description differences. That gate run's live catalog was **46** tools: 36 `browser_*` (the floor's 25 Gladius browser bodies plus 11 hand additions — `browser_context`, `browser_wheel`, `browser_drag`, `browser_form`, `browser_download`, `browser_assert`, `browser_audit`, `browser_trace`, `browser_metrics`, `browser_run`, `browser_clipboard`) and 10 `desktop_*` (the floor's 7 Puppet bodies plus `desktop_record`, `desktop_text` and `desktop_assert_layout`). Additions are reported as extras by the independent comparison and are never entered in `baseline/declared-additions.json` |
| Isolated, named browser contexts over the real MCP route | `tests/context_wire.rs`: published schema; two contexts with separate cookie jars; legacy page and legacy tab space untouched; `targets select` refuses a context page; typed errors; H12: `browser_snapshot` and `browser_assert` read a named context page only when the call says `context:` (with `page:` when the context holds several pages), name the context and page target in the reply, and refuse an unknown context/page as a typed `invalid_target`/`not_found` instead of falling back to the legacy page, while a call without `context:` still reads the legacy page; shutdown disposes only hand's contexts (two clients attached to one external engine, the other's context, page and cookie survive) |
| Browser backend identity and availability | `initialize_identifies_version_platform_and_both_engines`: `gladius` pin, `puppet` pin, platform, counts, instructions |
| Live headless browser inspect → act → verify | `tests/browser_live.rs`: loopback fixture; navigate, AX snapshot, click by `@eN`, DOM effect proven by evaluate, type into a labelled field and read back |
| Deterministic browser screenshot | same test: `deterministic:true`, PNG > 1000 bytes, checksum present |
| 0.3.0 field bar on the live MCP route | `tests/browser_live.rs`: `selector` alias click and typed `ambiguous_target` on both keys; `void 0` returns `value:null` with `void:true` while `null` has no flag; owned launch reports 1440x900 in evaluate/navigate/snapshot/screenshot; CSS-animation page names `spin` in `motion`, `freeze` empties residual motion and names it in `paused`, `waitForStable` refuses an unsettled page and `force` accepts the last frame; jpeg and png carry `size` (webp parsing implemented, not live-measured), scale 0.5 halves it, jpeg q80 40392 B vs png 89983 B on the noise fixture; `browser_run` returns three step verdicts and honours continueOnError |
| Navigation invalidates refs; stale ref refused | same test: old ref after navigation returns typed `stale_ref` (prose names staleness), engine stays healthy |
| Pointer completeness: right/middle click, double click, wheel with read-back, drag | `tests/pointer_frames.rs`: right click raises the page's own `contextmenu` and the menu appears as `menu`/`menuitem` nodes in the next snapshot; `clickCount:2` raises exactly one `dblclick`; a 400 px wheel scrolls (`scrollY` 400) and the reply reports the measured offset, `moved:false` over a page that cannot scroll; a drag reorders the DOM with `isTrusted:true` pointer events (no synthetic DragEvent) and dispatches one positioning move, press, the moves and the release. Click settle contract: when a click can reach a potential navigator (default-action navigation, inline `onclick`, or a click listener on the resolved node), the click watches up to 120 ms for navigation onset and waits for load, so the next read sees the new page; `tests/browser_live.rs::click_settles_async_handler_navigation` proves the async-handler case. Selector/frame-selector clicks detect inline handlers only. Navigation starting after the watch expires is eventual, not settled by the click |
| Browser pixel-fallback point click (main frame only) | `tests/pointer_frames.rs::point_click_lands_by_viewport_coordinates` green: `point={x,y}` in viewport CSS pixels lands on the element under that point (page DOM proves the hit); refused combined with `frame` or an element target and outside the viewport before any input; reply echoes `point {x,y,space:viewport_css}` with `effect:unverified` |
| Desktop click/scroll/drag `verify:true` pixel evidence | `click_verify_reports_pixel_fields` green (`CLICK_VERIFY_OK effect="unchanged" changed=0`: changed-pixel count, bbox and effect fields reported); `scroll_and_drag_verify_report_changed_fields` green (`SCROLL_DRAG_VERIFY_OK changed+bbox`). Changed pixels are mechanical frame-change evidence, not semantic proof the intent was satisfied |
| Canvas posted point click + recording roundtrip | `tests/canvas_fallback.rs::canvas_click_recording_roundtrip` green (`CANVAS_CLICK_OK`): a posted click at client `(120,845)` with `verify:true` reports `changed`/`bbox` and the canvas window records the posted point; `coordSpace:"client"`, `delivered:"posted"` |
| Observed-content provenance (`content_trust`) | `snapshot_second_identical_plain_snapshot_is_unchanged_and_refs_still_resolve` 1 passed and `elements_live_offscreen_fixture_lists_edit_and_ok` 1 passed (serial rerun): browser snapshot replies label `content_trust:"untrusted_page_content"` and desktop element/OCR-text replies label `content_trust:"untrusted_app_content"` |
| OCR-grounded click (this host) | SKIPPED — no Windows OCR language pack on this host; OCR tests skip honestly. No executed OCR click is claimed |
| Element and clip screenshot, format passthrough | same test: `element` captures the element's border box (PNG IHDR width equals `browser_layout`'s box width), two `deterministic:true` captures share a checksum, `jpeg`/`webp` with `quality` answer their own `mimeType`, `png` + `quality` is refused by name, an unknown ref is typed `stale_ref` |
| Out-of-process frame scoping | same test: a cross-site iframe (`127.0.0.1` vs `localhost`, site isolation on) is addressable by its frame id - `browser_snapshot frame=` returns that frame's nodes and `browser_click frame=` lands inside it (proven by the child's own DOM); a frame id no session owns is typed `invalid_target` from snapshot, click and evaluate, never a main-frame action |
| Desktop window enumeration | `tests/desktop_live.rs`: real `EnumWindows` rows with hwnd, pid, exe, rects, dpi, flags |
| Desktop semantic inspection of a background window | same test: `desktop_elements` on a real non-foreground window, backend named, `rect_space: "screen"`, explicit empty/UIA state |
| Pattern text entry on the owner desktop | `crates/desktop-engine/src/{burst,gate,uia}.rs` tests: `set_value` and element `type` write through ValuePattern/RangeValuePattern with `IUIAutomation2.AutoSetFocus` disabled on every automation instance (`CUIAutomation8` created, `put_AutoSetFocus(false)` verified by read-back), identity (fp fields + rect) re-verified on the single resolved element before any setter call, read back twice and compared before ok, with a post-write focus probe (typed `focus_moved`). Covered branches: Value writable/read-only/disabled (live fixture EDIT), RangeValue writable/disabled/bounds/non-numeric-refused (live trackbars, lengths only, sentinel never echoed; RangeValue read-only pinned at the gate, no Win32 trackbar readonly style exists), read-back mismatch proven live on a password EDIT (lengths only, sentinel never echoed); read-back unreadable pinned only at `mismatch_text` (no live fixture produces an unreadable read-back); unreadable pre-write IsReadOnly/IsEnabled pinned at the gate (`None` fails closed without claiming false/true) and unreadable post-write IsEnabled/IsReadOnly pinned only at `post_write_gate_text` (no live fixture produces an unreadable post-write state; typed refusal, lengths only, sentinel never echoed), TextOnly isolated from Absent at the gate and classifier (no Win32 fixture control exposes TextPattern without a setter: button/static probe Absent, RichEdit/EDIT expose Value), identical-fingerprint `path:`/`auto_id:` collisions refused, already-present value stays `verified`, dry-run `set_value`/`type` run the same precheck and never call a setter. Owner-desktop focus invariance is automated as the ignored test `owner_desktop_pattern_write_leaves_focus_foreground_and_zorder_unchanged` (asserts foreground, `hwndFocus`, z-order neighbours and zero activations with no re-baselining; skip only on foreground 0) and as the gated `desktop_set_value_owner_fixture` check in `scripts/acceptance/live.mjs` (only under `--owner-set-value`; it compiles and spawns the repo's own `tests/desktop_fixture/fixture_app.rs` test-owned Win32 window, never a third-party application) |
| Desktop typed missing-target refusal | same test: unknown `titleContains` → tool error containing `target_gone`/`bad_target` |
| Private-desktop act and effect | `tests/desktop_fixture.rs`: controlled app receives posted input and independently records the resulting state; the tool's unverified delivery verdict (without `verify:true`) is not promoted to proof |
| Hidden launch cleanup | `tests/hidden_cleanup.rs`: hard server kill reaps the controlled target and child; a failed launch reports `ok:false` and `isError:true`; the test cleanup terminates only identity-verified processes (image plus creation time) |
| Browser and desktop shutdown bounds | `tests/server_regressions.rs` (11 tests): a timed-out capture still restores; a timed-out or cancelled call can still land its action and says so; a full pool answers typed `busy`; EOF drain is globally bounded and names the abandoned work; a blocking desktop job cannot stop the process indefinitely |
| No-steal and hidden safety after shutdown changes | `tests/no_steal.rs` (13 passed, `cargo test --locked --test no_steal` in this gate run) and `tests/hidden_cleanup.rs` (9 passed, `cargo test --locked --test hidden_cleanup` in this gate run) still pass on this tree |
| No foreground takeover or pointer movement on the default path | same test + `HAND_LIVE_DESKTOP=1 cargo test --test no_steal live_read_only_target_capture_keeps_foreground` (captured a real GitHub Desktop window, foreground stayed on the terminal); `desktop_live` and `desktop_matrix` run their live proofs under the same `HAND_LIVE_DESKTOP=1` gate and name their skip on a bare session - a hosted runner has no foreground holder, measured |
| Desktop no-steal static, wire and gate checks | `tests/no_steal.rs`, 13 tests (13 passed, `cargo test --locked --test no_steal` in this gate run): every pointer/focus writer except the three opt-in ones (`SendInput`, `SetCursorPos`, `SetForegroundWindow`) absent from all three source trees and named in `noSteal.optInImports`; target on every acting tool; zero `sendinput_calls` on the default path; focus refused without the flag; dead target typed; clipboard write refused while the burst continues |
| Browser cancellation | `tests/cancel.rs`: typed `cancelled` immediately, no late second response, engine usable afterwards |
| Desktop cancellation admission | `tests/cancel.rs`: token published before the worker, cancelled job stays silent (direct through the production wrapper) |
| Desktop cached UIA eyes | `crates/desktop-engine/src/uia.rs` unit tests: served-level raw/cached golden diff (path, ref, fp, key, role, name, auto_id, rect, offscreen, invokable, next_offset) is byte-identical for unfiltered, query, role and offset=200 on the repo fixture at depth 8; an ignored 30-run median gate measured 12.82 ms raw against 11.11 ms cached |
| Vendored engine unit tests | `cargo test --locked -p browser-engine --lib`: 147 passed, 0 failed in this gate run (includes B2-B7, page metrics, page clipboard, video padding and the Chromium pin/headless-shell identity checks); `cargo test --locked -p desktop-engine --lib -- --test-threads=1`: 380 passed, 0 failed, 12 ignored in this gate run |
| Clean EOF shutdown with a launched engine | `tests/lifecycle.rs`: exit 0, bounded; a manual probe observed 0.06 s, zero owned Chrome processes before and after, and the next start swept the previous run's stale owned profile |
| Pinned browser artifact | File SHA-256 recomputed and equal to the manifest; `--version` reports 158.0.8127.36 |
| Selector engine: `role=`, `role=…[name="…"]`, `name=`, `text=`, `label=` | `tests/selectors.rs` (17 tests), resolved on `Accessibility.getFullAXTree` and acted on by backend id. Uniqueness is enforced before acting: zero → `invalid_target`/`not_found`, many → `invalid_target`/`ambiguous` listing every candidate. Names match case-insensitively after whitespace normalisation, and the resolver accepts both the raw AX name and the name `browser_snapshot` prints. `text=` reads visible text with fragments concatenated, innermost owner first; `label=` accepts only `labelfor`/`labelwrapped` provenance. CSS keeps first-match, `@eN` stays snapshot-bound with typed stale refs. Measured on 158.0.8127.36: a frame's tree excludes iframe content (the iframe is one opaque node), so scope is one frame tree and the refusals say so. |
| Installed server proven, not assumed | `scripts/verify-install.mjs`: the installed binary's stamp must equal HEAD and not be `-dirty`; `--loaded` additionally requires a running process on that exact file started after it was written. The binary name is read from `Cargo.toml`, so a rename cannot leave a stale path. |
| Extended navigation result | red-line-then-green test: `browser_navigate` returns an `observed` object with `status`, `redirects` and `timings` |
| Frame-scoped layout, layout assertion and visual | red-line-then-green test: `browser_layout`, `browser_assert_layout` and `browser_visual` accept `frame=` and act inside that frame's DOM |
| Trusted drag with a data transfer | red-line-then-green test: a trusted drag carries a `dataTransfer` into the page's `dragover` and `drop` handlers. CDP has no `dragstart` dispatch, so the page's native `dragstart` sees an empty `DataTransfer`; the tool description states this and the test locks it |
| Ordered form batches | red-line-then-green test: `browser_form` runs an ordered batch and reports a per-step status and verdict |
| Browser download | red-line-then-green test: `browser_download` writes to a caller-supplied directory and reports SHA-256 and MIME; a cancelled download cleans up its partial file |
| Browser assertions | red-line-then-green test: `browser_assert` covers `dom`, `text`, `url`, `ax` and `network` with bounded polling (`ax` reads the same accessibility tree `browser_snapshot` prints). `network` reads the live CDP ring `browser_network` drains, enables it lazily for observation only, and answers a false verdict with a note on an empty ring; unknown or empty expectation keys are refused typed `invalid_args` |
| Browser trace | red-line-then-green test: `browser_trace` writes a HAR 1.2 wrapping the existing CDP Network ring plus one deterministic step PNG, counts literal HAR redactions (no regex, no false detection) and refuses a relative dir as a typed error. `video:true` writes a playable MJPEG AVI from an acknowledged CDP screencast at constant frame rate, repeating the previous frame for late/tail slots and reporting `capturedFrames` (fresh), `paddedFrames` (repeats) and `frames` (all slots) in the manifest; cancel removes only owned artifacts |
| Page metrics | `crates/browser-engine/src/metrics.rs` unit tests: the schema is read-only, measured timings and Vitals are returned with real values, and an unmeasured entry stays `null` with a `reason` and a per-field `<field>Reason` |
| Page clipboard | `crates/browser-engine/src/clipboard.rs` unit tests (9): a read needs no flag and reports `systemClipboard:true`, a write round-trips only with `allow_clipboard:true` and is refused `no_clipboard_policy` before the page without it, oversized text is `too_large` before the page, a rejected promise is `clipboard_unavailable`, and `about:blank`/`data:` pages are refused. In Chromium `navigator.clipboard` IS the Windows clipboard, so a write replaces the owner's text; hand calls no Windows clipboard API itself |
| Desktop recording | `crates/desktop-engine/src/record.rs` unit tests and the live fixture test: one targeted window to a playable MJPEG AVI, with `capturedFrames` for fresh captures, `frames` for every chunk and overrun slots dropped or repeating the previous frame; a vanished target names the frames written, and a first-slot overrun writes no file |
| Desktop opt-ins and clipboard | `crates/desktop-engine/src/gate.rs`, `src/burst.rs` and `src/winop.rs` unit tests: `allow_cursor`, `allow_foreground` and `allow_clipboard` are the only gates to real pointer, focus and `CF_UNICODETEXT` writes; a point off the locked target is `point_not_target`; `restore_clipboard` restores the prior text; `clipboard_get` distinguishes `no_text_format` (checked before `OpenClipboard`) from `clipboard_unavailable` after the bounded retry; empty `actions[]` is typed `invalid_args` and a dry run reports `delivered:"none"`. `desktop_window` gives `allow_foreground` to focus/maximize only |
| Per-monitor v2 DPI awareness | the process sets per-monitor v2 DPI awareness and reads it back at startup; `doctor` reports it |
| Native file verbs via IFileOperation | `crates/desktop-engine/src/fileop.rs` and `burst.rs` tests: `file_copy`, `file_move`, `file_rename` are the only file verbs; they use `IFileOperation` with `CopyItem`/`MoveItem`/`RenameItem` + `PerformOperations`: `from` is one fully-qualified source file path and `to` is one fully-qualified target FILE path for all three verbs, never a folder (copy/move resolve the destination folder from the parent of `to` and pass the file name to the operation); the target file must not exist or the verb refuses typed `destination_exists`, and a folder-shaped or malformed `to` refuses typed naming the target-file shape; `FOF_ALLOWUNDO` only when `allow_undo:true` is passed, a progress/error sink, and on-disk destination verification before ok; `file_delete` does not exist; typed refusals for relative paths and cross-directory renames; no Explorer keystroke automation; the real `IFileOperation` copy/move/rename round-trips run un-ignored and serially as the `fileop IFileOperation integration (serial)` step of the publish `ci` job (the parallel desktop-engine line skips those two tests by name), `npm/release.mjs --check` drives `desktop_do` file_copy/file_move/file_rename plus `desktop_list_windows` against the packaged server and verifies content on disk, and `desktop_file_verbs` in `scripts/acceptance/live.mjs` proves the verbs over the shipped binary |\n| Pristine screenshot capture | `crates/desktop-engine/src/{cap,screen,serve,schemas}.rs` tests: omitted `max_px` publishes no clamp and returns native pixels; a region that overlaps the frame only partially is a typed `bad_region`, and `covers:true` means the exact requested rect; `element:<ref\|key>` resolves to one element's exact screen rect; `allow_blank:true` is the only override of the full-frame blank refusal and the reply still reports `blank_check` and the detector verdict; a minimized window stays refused `window_minimized` |
| Typed capture codes for frame and no-steal faults | `blank_frame`, `stale_frame`, `too_large` and `no_steal_violation` are typed codes; `no_steal_violation` fails closed and returns no pixels |
| Repeatable browser task suite | `node fixtures/run-tasks.mjs`: pass=30 pending=0 fail=0, exit 0, including t30 trace/HAR/cancel; t30 was red (`PEND waits for browser_trace`) before row B6 landed; B13: `--repeat 3` → three consecutive clean runs, pass=90 pending=0 fail=0, exit 0 |
| Network interception | red-line-then-green tests: `browser_network` `route`/`mock`/`abort`/`offline`/`restore` plus `blockedUrls`, state keyed per context and removed at every verified teardown point; a context's route dies with its context; t17/t18/t19 PASS; `net_rows` ten-run 10/0/0 |
| Viewport audit | red-line-then-green test: `browser_audit` measures six viewports (360/390/768/1024/1440/2560) for overflow, WCAG 4.5:1 contrast with the relative-luminance formula shipped in each measurement, focus rings and target sizes; per-viewport and overall verdicts; viewports restored on success and failure; t29 PASS. Four measured checks - not a screen-reader verdict or a full WCAG audit |
| Browser-focused test count | 104 by the spec's rule (`#[test]` in the browser-domain files): browser_contexts 25, browser_rows 16, reductions 14, selectors 17, determinism 10, net_rows 10, context_wire 4, pointer_frames 6, browser_live 1, navigation_blank 1 |

Commands run (all exit 0):

```powershell
cargo test
cargo test -p browser-engine
cargo test -p desktop-engine -- --skip live_
$env:HAND_LIVE_DESKTOP='1'; cargo test --test no_steal live_read_only_target_capture_keeps_foreground
node baseline/scripts/compare-catalog.mjs --serve target\debug\hand.exe --baseline hand
node baseline/scripts/compare-catalog.mjs --serve target\release\hand.exe
node fixtures/run-tasks.mjs
```

## Declared 0.6.1 contracts (decisions, not receipts)

The verified table above is 0.4.0-era evidence. The 0.6.1 contracts live in
their records, not in that table: keyboard delivery opt-in
([ADR-0002](../adr/0002-real-keyboard-input-is-opt-in.yaml)), typed empty UIA with local OCR
([ADR-0003](../adr/0003-canvas-windows-are-typed-and-read-by-ocr.yaml)), stated capture frame and DPI
([ADR-0004](../adr/0004-capture-frame-and-dpi-are-stated.yaml)), and measured, framed, background-safe perception
([ADR-0005](../adr/0005-perception-is-measured-framed-and-background-safe.yaml)). The implementing seams own the tests; the four
falsifiable numbers are targets in [PERFORMANCE.md](PERFORMANCE.md) until
those seams report them.

## Missing or unverified

These are not implemented, not exercised, or not safe to claim from this slice.

### Browser extensions from the specification

- Isolated browser contexts: built and routed (`browser_context`, see above).
  Remaining limits, all stated in the tool's own `limits` and in
  `capability_info()`: storage partitioning inside one browser process, not a
  crash boundary; IndexedDB and HTTP-cache separation expected but unverified;
  context-scoped permissions are receipted by t23; no dialog auto-handling in
  a context page; a hard kill of hand is not a cleanup path for an attached
  engine.
- Frame-scoped acting: `snapshot`, `click`, `evaluate`, `type`, `hover` and
  `select` cover same-process frames and mapped OOPIFs; `layout`,
  `assert_layout` and `visual` are frame-scoped as well (verified above). A
  frame-scoped snapshot's refs are actionable only with the same `frame=`.
- Playwright `browser_run_code_unsafe` is a deliberate do-not-port: its
  contract is a live Playwright `page` object inside the server process,
  which this CDP engine cannot honour without reimplementing Playwright.
  The supported replacement surface is `browser_act` `run` steps plus
  `eval` (see [PLAYWRIGHT-PARITY.md](PLAYWRIGHT-PARITY.md)).
- Service-worker console and network capture: the reader joins the page
  session only, so worker-session messages and requests are absent from
  the console/network rings.
- Native HTML5 `dragstart`: CDP has no `dragstart` dispatch, so the page's
  native `dragstart` sees an empty `DataTransfer`. Trusted `dragover`/`drop`
  with a `dataTransfer` is verified above; that empty `dragstart` is the stated
  limit, not a drop driven end to end from `dragstart`.
- Assertions: all five `browser_assert` kinds (`dom`, `text`, `url`, `ax`,
  `network`) are shipped and receipted above. The remaining limit belongs to
  `network`: it reads only the CDP ring this engine observes, and an empty ring
  is a false verdict with a note, never a pass.
- Responsive viewport audit (row B7) is landed and receipted above; its
  remaining limit is named there: four measured checks, not a screen-reader
  verdict or a full WCAG audit.
- Opt-in traces/artifacts (row B6): `browser_trace` writes a HAR 1.2 over
  `browser.network_get`'s CDP ring and deterministic step captures into a
  caller's absolute directory; `redact[]` is literal and counted, never regex
  or automatic secret detection; cancel deletes only the names it wrote. The
  `video` field now writes a playable MJPEG AVI from a CDP screencast: frames
  are acknowledged, the file is constant-rate with previous-frame repeats for
  late and tail slots, and the manifest reports `capturedFrames`,
  `paddedFrames` and `frames`; no external encoder is used. Retention expiry is
  still not implemented: retention is the caller's directory and retention
  cleanup is cancel's owned-file removal.

### Desktop additions from the specification

- UIA pattern actuation with a proven state change on a private desktop.
#### App-class live matrix (desktop UIA pattern writes)

Only classes exercised through `desktop_do` `set_value`/`type` in this lane
are claimed. Everything else is unproven, with the exact reason per class.

| Class | Status | Exact reason |
| --- | --- | --- |
| Win32 | Proven | Test-owned fixture EDIT/trackbar/dup-pair/password controls in `crates/desktop-engine/src/burst.rs` tests (private desktop), the ignored owner-desktop invariance test on the same test-owned fixture, and the gated `desktop_set_value_owner_fixture` check in `scripts/acceptance/live.mjs` (`--owner-set-value` only) |
| Chromium (desktop UIA) | Unproven | Browser coverage is CDP AX through `browser_*`, a different surface; no `desktop_do` pattern write was run against a Chromium desktop window in this lane |
| Electron | Unproven | VS Code is installed on this host, but no Electron app was launched and driven through `desktop_do` in this lane; no Electron fixture exists in the harness |
| WPF | Unproven | The .NET runtime is present, but no WPF fixture app was built or driven through `desktop_do` in this lane |
| Qt | Unproven | No Qt runtime or `qmake` on this host, and no Qt fixture app exists |
| Java (Swing/AWT) | Unproven | JDK 21 is present on this host, but no Swing fixture app was built or driven through `desktop_do` in this lane |
| VCL (Delphi) | Unproven | No Delphi/VCL runtime or app on this host |
| Tk | Unproven | Python is present on this host, but no Tk fixture app was built or driven through `desktop_do` in this lane |
| UWP | Unproven | UWP activation takes the foreground by design, so launching one would break the background-write invariant this proof guards; not attempted |

Residual limits of the pattern-write proof itself: identity re-verification
compares fingerprint fields plus bounding rect on the resolved element, so
two overlapping controls with identical fingerprint and identical rect stay
indistinguishable (the collision refusal covers identical fingerprints for
`path:`/`auto_id:` resolution in the fresh walk; `name:` with an explicit
index is exempt from that refusal and disambiguates by position, so an
inserted sibling that shifts the index between resolve and `SetValue` is a
disclosed residual); cross-process writers are detected at write time by
the same re-verification but are not serialized against hand, so another
writer can still interleave between resolve and `SetValue`; a provider
that settles its value asynchronously after the second read-back is
reported by the `effect` read, not by the write verdict.

#### Flake masking that remains after this lane

- Official MCP conformance suite (`@modelcontextprotocol/conformance`) is
  not wired into CI: its server mode is HTTP-only (`--url` is required;
  `--stdio "hand.exe mcp"` answers "required option '--url <url>' not
  specified") and hand ships stdio only (`hand` subcommands are `mcp`,
  `doctor`, `--version`). Wiring it needs an HTTP transport hand does not
  ship. The closest honest equivalent in tree is the protocol suite in
  `tests/discovery.rs` plus the packaged-artifact handshake in
  `npm/release.mjs --check`.
- `.github/workflows/ci.yml:197` `env-suites` job
  (`continue-on-error: true`); `.github/workflows/flake-rate.yml:63` also
  carries `continue-on-error: true` by design. In the ci.yml job,
  `browser-engine`, `browser_rows` and `desktop_matrix` failures do
  not block a pull request. Removing the advisory flag without fixing the
  runner environment (loopback aborts, no interactive desktop) would block
  every PR, so it stays as a named residual. The publish lane is not
  advisory: `desktop_matrix` required rows and the serial fileop step run
  blocking in CI (`ci.yml`), which `release.yml` gates on.
- `crates/desktop-engine/src/fixture.rs:1263` `assert_foreground_held_owned`
  re-baselines third-party foreground changes (by design, so owner activity
  is not blamed on the tool), and `fixture.rs:1364`
  `check_foreground_left_clean` never fails. Same pattern:
  `tests/desktop_matrix.rs:517` logs external foreground as re-baselined;
  `tests/no_steal.rs:868` and `tests/no_steal.rs:957` re-baseline a
  third-party taker. A real steal that coincides with owner activity in
  tests using those helpers can still classify as external churn. The
  owner-desktop pattern-write test and the runtime `focus_moved` probe do
  not re-baseline.

- Verifying `satisfied` separately from `effect` over hand's endpoint.
  Effect-vs-delivery is receipted for click `verify:true` (pixel
  changed/bbox fields above); effect-vs-satisfied remains unverified —
  changed pixels do not prove the intent was satisfied.
- Semantic-tree paging past one page, menus/dialogs/lists navigation evidence.
- Visual-change waits, window-lifecycle waits, cancellation of a long desktop
  flow.
- Screenshot privacy masks are receipted (uniform black, named, no cross
  leak); the 14-case capture matrix landed with 8 passes at 0 px anchor error
  and 6 Unverified-named on hardware (scales 125/150/200, a second monitor,
  an elevated process, the UAC secure desktop).
- Clipboard is no longer uniformly prohibited. `browser_clipboard` reads and
  writes the page clipboard through `navigator.clipboard`, which in Chromium is
  the Windows clipboard: a write replaces the owner's text and needs
  `allow_clipboard:true`, while hand calls no Windows clipboard API itself.
  `desktop_do` `clipboard_get` reads the owner's clipboard without a flag;
  `clipboard_set` writes real `CF_UNICODETEXT` only with `allow_clipboard:true`
  and `restore_clipboard:true` restores the previous text. A desktop clipboard
  write is still an explicit opt-in, never a default.
- Human desktop verbs: `paste` sets the clipboard only with
  `allow_clipboard:true` and a `text` field, then posts Ctrl+V to the locked
  target text control (or named element); without `text` it posts Ctrl+V of
  the current clipboard. `hover` posts one `WM_MOUSEMOVE` at x/y or an
  element centre, with no cursor move and no activation. A click with
  `count>=2` sends `WM_LBUTTONDBLCLK` as the second click (right/middle:
  `WM_RBUTTONDBLCLK`/`WM_MBUTTONDBLCLK`), not a repeated down. An element
  click with `button` other than `left` or `count` other than 1 never fires
  the UIA pattern; it posts at the element centre, and the receipt names
  `click_path: pattern|posted` so a posted fallback cannot be mistaken for
  an invoke. `verify:true` on click/scroll/drag adds pixel evidence
  (`changed`, `bbox`, `effect`); it is mechanical frame-change evidence
  only, never semantic proof.
- Occluded windows stay listed (`occluded:true`), observable, and
  actionable by posted messages, and capture is receipted (PrintWindow to
  a memory DC, byte-identical to the unoccluded frame when the app honours
  PrintWindow; otherwise a typed `occluded_unavailable` or
  `capture_unavailable` refusal, never an uncover). A minimized window
  stays listed (`minimized:true`) and observable; its screenshot returns
  the typed `window_minimized` and nothing ever restores it. A cloaked
  window's screenshot returns `bad_window`. A fully hidden window stays
  out of default listings and is reachable only by explicit
  `target:{hwnd}`; its screenshot refuses typed and no verb shows it.
  Mode B pixel capture (Windows.Graphics.Capture) stays deferred.
  Receipts: `crates/desktop-engine/tests/capture_background.rs`
  (`occluded_observe_act_and_shot_leave_owner_state_unchanged`,
  `minimized_observe_act_and_shot_never_restore_or_steal`,
  `hidden_window_unlisted_typed_shot_and_posted_act_without_steal`) and
  `tests/shot_frame.rs`
  (`occluded_and_minimized_stay_listed_hidden_does_not`,
  `minimized_target_refuses_without_a_restore`). The secure-desktop and
  elevated cases stay Unverified on hardware and are never passed by
  omission.

Hidden launches use a kill-on-close job assigned at process creation. The
creation-time job attribute requires Windows 10 version 1607 or later and the
launch fails closed when cover cannot be established. Breakaway is not enabled;
an independently running external process is not owned or covered. An explicit
existing target takes precedence over the hidden-launch request.

The owned browser launches with `--mute-audio`. An engine attached through `GLADIUS_CDP_URL` is not muted.

### Lifecycle and distribution

- `oc-hand` OpenCode wiring: an installed copy serves the local
  OpenCode config; its version follows the release. Public remote
  `github.com/nathwn12/hand`; `hand-mcp` is published on npm through
  `0.1.1` and `0.2.0`, with `0.4.0` shipping as this release.
- Product and executable are `hand`; the repo, crate and binary were renamed
  from `hand-mcp`. Fixture ids, baseline captures and benchmark receipt schemas
  keep the `hand-mcp` names on purpose: they record what was measured, and
  rewriting a fingerprint would invalidate archived receipts.
- The live capture in `baseline/hand-catalog.json` is a **baseline debug
  capture**, not release evidence. Its receipt names the source SHA of the debug
  binary that produced it (the honest convention), and it is rebuilt from the
  final tree whenever the published catalog changes. No release claim rides on
  it; the separate benchmark build receipts are the release identity evidence.
- Attached external browser (`GLADIUS_CDP_URL`) survival of hand shutdown: not
  tested end to end. A clean detach preserves an external engine, but a restore
  cut at the EOF drain bound is reported `UNVERIFIED`, and no external CDP
  fixture exercises that path in the suite.
- Context page `source`/`titleNote`: a page's `url` and membership come from CDP
  target info, while its `title` is labelled `targetInfo+liveRead` when the
  document itself supplied it and `targetInfo` when the engine's cached value is
  all that exists; a failed live read carries a `titleNote` instead of pretending
  the cached title is current. `tests/browser_contexts.rs` covers both labels.
- Hard-kill reap/job-object behavior inside hand: inherited from the engine,
  not re-tested.
- Crash isolation between domains: none (one process by design).
- Performance gate: partially measured. `benchmarks/` binds each receipt to a
  fingerprinted fixture, a fingerprinted browser and a reproduced local release
  build, and the comparison gate rejects debug or unverifiable builds.
  Measured on this machine (release binaries, 10 warmups + 100 attempts):

  | Scenario | hand p95 | baseline p95 |
  | --- | ---: | ---: |
  | warm-ping | 0.071 ms | Gladius 0.115 ms, Puppet 0.093 ms |
  | browser-snapshot | 18.6 ms | Gladius 29.1 ms |
  | desktop-enumerate | 1.854 ms | Puppet 1.683 ms |

  Enumerate is one shared measurement: both products ran against the same
  content-addressed fixture (`sha256:d6a8a05b…`) on the same machine hash, 100
  attempts, 0 failures each. hand is **10 % slower** than Puppet here, and that
  is what the receipt says.

  `desktop-capture` is **measured and passing**. Two consecutive release runs on
  an active desktop each produced 100 attempts against the 500 ms target: 100
  passed, 0 failed, p95 245.802 ms and 257.813 ms. The raw `cursorUnchanged` and
  `foregroundUnchanged` flags can read false while a person uses the machine;
  the attribution engine separates owner input from tool action, and the binary
  links no pointer or foreground writer, so the harness verdict - not a raw
  flag - is the no-steal gate. The release identity is attested by a recorded
  build receipt under `benchmarks/receipts/builds`, not a self-report:
  `compare.mjs` re-checks the embedded commit, profile and artifact hash
  against it before a receipt is claimable.
- Windows x64 only; no macOS/Linux desktop support is implied.

### Scope notes

- `browser_*` result bodies and `desktop_*` result bodies are the engines';
  hand adds only the prefix and the modern `resultType` marker.
- The engine's `visual` tool keeps its own strict/tolerance behavior; hand did
  not add or change it and this slice did not exercise it.

### Known limits

- WebP screenshot `size` parsing is implemented but not live-measured; JPEG and
  PNG are.
- The 500 KB target for a 2560-wide JPEG q80 shot is page-dependent. On the
  seeded-noise fixture, JPEG q80 is 40,392 B against PNG 89,983 B.
- The desktop test suite serializes its live tests inside one binary. An
  external pointer or foreground actor can still flake a no-steal assertion;
  the attribution engine, not a raw flag, remains the gate.
- The browser-only visual-QA lane that drove this release did not exercise the
  desktop tools. They remain Unverified by that lane, not faulty.
