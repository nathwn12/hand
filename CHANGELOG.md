# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [0.13.0] - 2026-12-28

### Upgrading from 0.10.4

This release includes the local 0.11.0 and 0.12.0 milestones below.
Refresh the MCP tool list and any allowlists. The nine tools have no
aliases. Replace `browser_wait` with `browser_act` (`action:"wait"`) and
`desktop_wait` with `desktop_act` (`actions:[{type:"wait_for", ...}]`).
npm now tries to cache Obscura during installation. Set
`HAND_SKIP_PROVISION=1` to skip that download.

### Fixed

- `desktop_act` accepts `presence:"afk"` and evaluates it as `"auto"`: an
  active owner blocks gated writers even with `"afk"`, and `"strict"` always
  blocks them. Clipboard writes now honor the presence gate, and window
  move/resize/stacking/minimize/restore/close require measured idle.
  Held controls and focus changes restart the idle clock; shared-input bursts
  re-check for owner return before restoring cursor or focus.

### Added

- **Owner presence detection** — read-only session signals (`GetLastInputInfo`
  with wrap-safe math against `GetTickCount64`, cursor movement, held keys and mouse
  buttons, and focus changes) drive an
  `active`/`afk` state machine with `HAND_AFK_MS` (default 15000 ms, clamped
  1000..600000 ms). `hand_status` reports `presence` with `state`, `idle_ms`,
  `threshold_ms`, `last_signal`, `foreground_hwnd`, `typing`, `owner_present`,
  and `mode`, plus `HAND_AFK_MS` in the env-presence booleans.
- **`desktop_act` `presence`** — top-level enum `["auto","strict","afk"]`
  (default `"auto"`), forwarded to the engine. `auto` follows the observed
  state; `strict` forces owner-present background delivery; `afk` respects
  measured activity but allows background-only calls to opt out of input
  interrupts. With `owner_present:true`, every attention/cursor/focus/clipboard
  writer refuses typed `owner_present`, including `allow_overlay:true`.
- **Default owner-priority interrupt** — `desktop_act` now defaults
  `interrupt_on:["input"]`, so any owner input aborts a burst and reports
  `interrupted` as a verdict rather than a protocol error. Callers can still
  override `interrupt_on` explicitly.
- **Synthetic cursor telemetry** — frame metadata reports synthetic cursor
  state for background actuation; hand never calls `SetCursorPos` to simulate
  an owner cursor or reads the physical pointer as an actuation channel.

### Changed

- `initialize.instructions` and `server/discover` instructions carry a concise
  presence rule (owner-present → strict zero-steal background delivery; AFK →
  input flags allowed; owner input aborts the burst via the default
  `interrupt_on:["input"]`) within the existing 4096-byte budget.
- Catalog descriptions, skills, compatibility, performance, and privacy notes
  updated for presence-aware zero-steal; bundled `skills/` and `npm/skills/`
  stay byte-identical. ADR-0010's `allow_overlay:true` carve is now
  additionally gated by presence; ADR-0006 invariants are preserved.

### Privacy

- Presence signals are read-only, local to the hand process, and never
  uploaded. `PRIVACY.md` and `npm/PRIVACY.md` record the presence telemetry
  fields and the local-only no-upload stance. [ADR-0011](adr/0011-zero-steal-adaptive-posture.yaml)
  records the state machine, typed refusals, and primary-source citations.

## [0.12.0] - 2026-12-27

Additive Skydive-parity on top of the 9-tool / 0-alias surface. No tool
names, removed aliases, or default safety contracts change; every new
attention-visible behavior is opt-in and local-only.

### Added

- **Continuous live frame ring** — `desktop_session action:"watch"` starts a
  bounded background capture ring of the full virtual desktop, with optional
  `ocr` (default `true`) and `interval_ms`; `action:"unwatch"` stops it;
  `desktop_observe mode:"screen"` reads the warm latest frame with zero
  capture latency and reports `frame_age_ms`/`generation`; `hand_status`
  reports `watch` status.
- **OCR always-on by default on watched frames** — `ocr:false` opts out; a
  missing Windows OCR language pack degrades to `ocr.unavailable` while the
  live frame ring stays usable.
- **User-priority interrupt** — `desktop_act` `interrupt_on` (`"cursor"`,
  `"foreground"`, `"input"`, or an array) aborts a burst on owner pointer,
  foreground, or input change; `pace` (`"deliberate"`, `"balanced"`,
  `"fast"`) controls inter-action cadence; `interrupted` is a reported
  verdict, never a protocol error.
- **Opt-in on-screen annotations** — `desktop_act allow_overlay:true` plus
  `{"type":"annotate","text":"...","x":...,"y":...,"color":"#...","r":...,"shape":"circle"|"text"|"highlight","ms":...}`;
  `desktop_session action:"clear_overlay"` clears immediately; annotations
  auto-clear, never take focus, move the pointer, or make sound; requests
  without `allow_overlay:true` refuse as typed `overlay_policy`.
- **Persistent agent preferences** — `desktop_session action:"instructions"`
  with `text` (empty clears) and `memory_reset`; echoed in
  `initialize.instructions` and `hand_status`.

### Changed

- **Unredacted full-desktop default** — capture covers the entire virtual
  desktop including background windows and monitors; hand remains local-only
  (no telemetry or upload path). Per-call `privacyMasks` remain available.
- Documentation, skills, compatibility notes, and integration tests updated
  for the additive 0.12.0 grammar; bundled `skills/` and `npm/skills/` stay
  byte-identical.

### Privacy

- `PRIVACY.md` and `npm/PRIVACY.md` now describe the warm full-desktop
  frame ring, always-on OCR on watched frames, persistent preferences, and
  the local-only no-upload stance versus cloud-streamed desktop agents.
  Annotations and watched frames never leave the Windows machine except in
  tool replies to the local MCP client, and `privacyMasks` still apply per
  call. [ADR-0010](adr/0010-skydive-parity.yaml) records the explicit
  bright-line carve of ADR-0006's attention invariant for
  `allow_overlay:true`.

## [0.11.0] - 2026-12-27

A destructive, superseding redesign of the published MCP surface, aimed at a
lighter, faster, more correct agent loop with fewer tool calls. Legacy names
and compatibility shims are removed, not deprecated.

### Added

- `desktop_observe` `mode:"screen"`: entire-screen eyes with no target
  required and no focus steal. Returns virtual-desktop displays, a window map,
  and the cursor; `ocr:true` adds local OCR lines/words, `ocr:false` gives the
  fast map only.
- `desktop_session` `action:"pin"|"unpin"|"status"`: persistent focused-window
  pin. `pin` takes `target` (or `title`/`hwnd`) and applies to every
  target-accepting desktop call on subsequent calls without stealing focus.
  Identity is revalidated on every call and survives alt-tab, background /
  foreground transitions, and title changes.
- `browser_act` `action:"wait"`: waits for `selector`, `text`,
  `textGone`, `expression`, `ms`, `time`, or `networkIdle`, folding the
  removed `browser_wait` into the action tool.
- `desktop_act` `actions:[{type:"wait_for"}]`: window, pixel, stable-frame,
  and element waits folded into the action batch, replacing `desktop_wait`.

### Changed

- Published surface reduced to **9 tools**: `browser_observe`,
  `browser_act`, `browser_shot`, `browser_session`, `desktop_observe`,
  `desktop_act`, `desktop_shot`, `desktop_session`, and `hand_status`.
  `hand_status` reports `tools: 9` and `aliases: 0`.
- Skills rewritten for the 9-tool grammar, pin workflow, screen eyes, and
  waiting through actions; bundled `skills/` and `npm/skills/` stay
  byte-identical.
- Documentation, compatibility baseline notes, and integration tests updated
  for the 9-tool surface and zero aliases.

### Removed

- `browser_wait` and `desktop_wait` as published tools (use
  `browser_act action:"wait"` and `desktop_act actions:[{type:"wait_for"}]`).
- All 46 deprecated legacy aliases (0 aliases). Unknown legacy names return the
  typed `unknown_tool` protocol error; there is no compatibility routing.

### Performance

- Browser click settle tightened to 15/60 ms with a 5 ms poll.
- Desktop capture adds a WGC negative cache with a 250 ms deadline, 20 ms
  stale-detection sleep, and a 9-point occlusion probe.

## [0.10.4] - 2026-12-26

### Added

- `hand-driving` skill quickstart with schema-verified call shapes for the
  browser and desktop tools, valid enum values, and the common wrong shapes.
- Strict-YAML regression test over every `skills/*/SKILL.md` frontmatter.
- `hand-mcp skills install [--target agents|opencode|claude|codex|cursor|gemini|all]
  [--project] [--dry-run] [--force]`: installs the bundled skills into local
  skill folders (shared `~/.agents/skills` by default); dry-run by default,
  idempotent, never writes into the source tree. `skills/` now ships in the
  npm tarball.
- Self-correcting typed errors: `invalid_args` payloads carry `expected` and
  `example`, and `unknown_tool` carries `did_you_mean` (alias-aware).
- Tool descriptions and the published `browser_session` `subAction` enum now
  state the agent-facing grammar: `desktop_act` actions are objects
  `{type:"type",text:"..."}`, tabs open with `action:"tab", subAction:"new"`,
  and `browser_observe` takes no `url` (navigate via `browser_act` goto).
- `resources/list` skill entries carry the skill `name` and `description`;
  `prompts/get` returns the skill body without frontmatter (`skills/get` and
  `resources/read` stay byte-exact).

### Changed

- Skills frontmatter parser accepts CRLF, quoted scalars, and multi-line/block
  or list values, keeps every frontmatter field in `skills/list`/`skills/get`,
  and reports skipped skills instead of dropping them silently.
- Docs: `docs/COMPATIBILITY.md` protocol surface lists every dispatched method
  and the 4096-byte instructions budget; README and npm README add a
  "Skills and MCP clients" section with host support and local skill folders;
  PRIVACY, THIRD-PARTY-NOTICES, PERFORMANCE, CAPABILITIES, docs structure and
  docs-check version checks updated for 0.10.4.

### Fixed

- `skills/hand-driving/SKILL.md` frontmatter had an unquoted `description`
  containing `: `, which made strict YAML loaders reject the skill
  (`skill://hand-driving/SKILL.md` failed to load in opencode). The
  description is quoted and the new test prevents regressions.


## [0.10.3] - 2026-12-22

### Added

- `HAND_LOG_LEVEL` stderr logger (new `hand-log` crate,
  `crates/hand-log/src/lib.rs`): levels `off`/`error`/`warn`/`info`/`debug`,
  default `warn`, one timestamped line per record on stderr only (stdout
  stays protocol frames). Legacy `HAND_DEBUG`/`HAND_VERBOSE=1` still imply
  `debug` when `HAND_LOG_LEVEL` is unset.

### Changed

- Release profile moves from `opt-level = "s"` + fat LTO to
  `opt-level = "z"` + thin LTO (`Cargo.toml` working-tree diff). Release
  exe is 13,067,776 bytes, −13.0% (Pine-measured figure; not re-measured
  by the docs pass). Tradeoff: screenshot encoding runs slower under
  `opt-z`, +19% PNG / +23% JPEG runtime (Pine-measured). Cold build time
  falls 69% (Pine-measured; Pine's warm own-build reference was 94.5 s —
  the 94.5 s figure is a warm build, not a cold-build timing).
- `reqwest` replaced in `browser-engine` by a minimal HTTP/1.1 GET client
  over tokio TCP with rustls for HTTPS (`crates/browser-engine/Cargo.toml`
  and `src/fetch.rs` working-tree diffs; `fetch.rs` states it replaces
  reqwest, which only the two GET sites used). Redirects (up to 10),
  chunked/content-length/close-delimited bodies, and native-root TLS
  verification are preserved.
- Browser `_budgetMs` gains a 900000 ms agent ceiling (typed refusal
  above it, naming the ceiling and the derived floor); desktop calls get
  a derived budget banded 2 s..120 s from measured job latency
  (`src/server.rs` working-tree diff).
- Merge of `fix/0.10.1-hand-usability` (#96, `00d327e`) landed after the
  `v0.10.2` tag in this history; its usability fixes are already recorded
  under [0.10.1] above and are not repeated here. Clippy/fmt cleanup
  (`888be1d`, `a10aa91`); trace-test video duration pinned (`3fa6cb8`).

### Fixed

- Broken stdout pipe: a failed stdout write ends the serve loop instead
  of spinning, and the process exits 1 (`src/server.rs` `writer_loop`
  broken-stdout path returns an error from `serve()`; `src/main.rs`
  `run_server` maps a serve error to exit code 1).
- Browser popup viewport replay and download fixes (`05519b9`).
- Desktop zero-steal burst hardening (`935f0d5`); byte-exact posted
  typing units restored (`983ce3f`).
- Gates: ledger root ignored `tests/` and the guard now covers the
  tests dir (`4c3b932`; CI-only, no user-visible behaviour claim).

## [0.10.2] - 2026-12-17

### Fixed

- Launcher startup: `verifyCache` no longer treats Chromium runtime
  logs (e.g. `debug.log` written beside the exe) as cache corruption;
  other unexpected files still fail closed.
- Launcher startup: Chromium provisioning is skipped when Obscura is
  already configured (`GLADIUS_OBSCURA_EXE` / `GLADIUS_OBSCURA_CACHE`
  or the bundled binary) instead of provisioning Chromium and failing
  before spawn; explicit `HAND_BROWSER=chromium` still provisions.

## [0.10.1] - 2026-12-17

### Added

- Canonical `hand-driving` skill (`skills/hand-driving/SKILL.md`),
  embedded at build time and served via `skills/list`, alongside the
  existing routing skill.
- `benchmarks/eval/run.mjs`: ledger-driven stdio eval (gripes
  HG-001..009) over the public MCP surface; a run exits 0 only when
  every non-known case passes against the built exe.

### Changed

- Catalog grammar stated where callers trip: `desktop_shot` region is
  `[x1,y1,x2,y2]` screen-px corners inside the frame rect (the
  schema-level region description is restored after compaction
  stripped it), contrasted with browser `clip={x,y,width,height}`
  viewport CSS in both descriptions.
- `initialize.instructions` carries worked shape examples within the
  existing 4096-byte bound.
- `desktop_session` documents hidden-launch same-call teardown (the
  window does not persist); the `hand_status` description points at
  `skills/list` routing (response body unchanged).
- Version bump to 0.10.1 (version lines only in `Cargo.toml`,
  `Cargo.lock`, and `npm/package.json`).

### Fixed

- Stringified object targets (`'{"hwnd":264014}'`) parse as the object
  instead of falling back to a title search, on both `desktop_shot`
  and `desktop_act`; regression test
  `spec_parses_stringified_object_target_not_as_title`. Verified
  live: `desktop_act` with `{hwnd}` locks the real window
  (`target_spec: "hwnd=..."`), matching the shot path.
- Release lane: prefer System32 bsdtar on Windows; Git's GNU tar
  misreads `C:\...` archive paths as remote hosts when it precedes
  System32 on PATH, which broke the packed-artifact proof under the
  pre-push hook shell.

## [0.10.0] - 2026-12-17

### Added

- Frame-relative point interaction in the browser engine: frame point
  click and hover with in-frame bounds check, `elementFromPoint` hit
  probe as `browser_observe` mode=hit, and wheel settle that no longer
  breaks before the first scroll frame.
- Computer-use Phase #1: coordinate point click with typed refusals,
  pixel verify on coordinate/posted/cursor clicks, `content_trust`
  provenance on snapshot/elements/OCR replies, and an OCR centre-click
  path for desktop canvas windows.
- Benchmark scenarios: visual-baseline save/compare (an identical
  fixture must diff 0px) and a desktop-loop scenario driving a
  bench-owned WinForms fixture (observe, type, UIA readback verify).

### Changed

- The owned Obscura engine now allows private-network (loopback and
  private-IP) navigation and file access by default, behind the
  loopback bind; re-lock either per launch or with
  `HAND_OBSCURA_ALLOW_PRIVATE_NETWORK` or
  `HAND_OBSCURA_ALLOW_FILE_ACCESS` set to `0` or `false`.
- Browser and desktop knob surfaces derived from measured signals
  (Batch-2/Batch-3, U9): payload, element and diff-region caps,
  deadlines and wait budgets from RTT EMAs, pixel-noise EMA feeding
  pixel verify (which now polls for settle before the after-capture;
  verified residual: settle can miss paint delayed beyond one poll
  interval), layout tolerance, and clipboard/upload/download caps.
  Per-op RTT EMAs in `deadline::bound` so cheap UIA ops cannot starve
  walks at the 500ms floor.
- npm provision lock timeout derived from asset size (explicit arg
  over `HAND_PROVISION_LOCK_TIMEOUT_MS` over the asset-size band
  60s..3600s; the poll derives from the remaining budget).
- `docs/KNOB-AUDIT.md` register items U1, U2, U4, U7, and U8 are
  closed with live evidence; the U9 remainder rows are closed with
  code/probe/precedent evidence in-row. Parity register: 8
  engine-limit reductions accepted, fail closed.
- Version bump to 0.10.0 (version lines only in `Cargo.toml`,
  `Cargo.lock`, and `npm/package.json`): frame-point interaction, hit
  probe, derived caps/deadlines across browser and desktop engines.

### Fixed

- Server protocol errors: an unknown tool is a `-32602` protocol
  error in both MCP generations with the typed reason in
  `error.data`; modern results carry `_meta` serverInfo; modern
  `ping` is Method not found (removed in 2026-07-28) while legacy
  `ping` answers the empty 2025 result.
- Desktop: corrected stale burst-budget and depth mirrors
  (knob-audit U5/U11).

### Fixed

- Pending 0.10.1 candidates, observed live against published 0.10.0
  during the 2026-12-16 portfolio release session (not yet fixed):
  - `browser_session` viewport contract: the documented
    `viewport{w,h}` shape is refused with `'viewport.width' must be a
    positive integer, got null`; only `width`/`height` keys work, and
    launch-level `width`/`height` are silently ignored (launched
    1920x1080, navigation reported 2560x1440). Accept both spellings,
    honor launch size, echo the effective viewport.
  - `browser_act` eval: an arrow-function expression
    (`() => ({...})`) returns its own source text unevaluated instead
    of invoking it or refusing typed. Silent wrong result.
  - `browser_shot`: `Page.captureScreenshot did not answer within
    2000ms` three times in a row at a 2560x1440 viewport under WebGL
    load; downscaled capture succeeded immediately. Needs a
    budget-aware timeout with a genuine retry.
  - Console observe: the buffer persists across navigation, so stale
    errors from a previous build report as current until manually
    cleared. Epoch the buffer on navigation.
  - Backend capability visibility: Obscura has no WebGL2 and cannot
    decode video (`webgl2:false`, video stuck at `readyState 0`), yet
    status/launch publish no capability list even with
    `chromiumProvisioned=true`, so capable pages read as broken.
    Surface per-backend caps.
  - Minor: the Chromium cache manifest refuses to launch over one
    stray `debug.log`; tolerate unknown files in the cache dir.
- Pending 0.10.1 usability fixes (this change): `desktop_shot` region
  is now stated as `[x1,y1,x2,y2]` screen-px corners in both the tool
  description and the published schema (previously stripped by schema
  compaction), contrasted with browser `clip{x,y,width,height}`
  viewport CSS px; a stringified JSON object target such as
  `{"hwnd":264014}` now parses as the object it names instead of a
  literal `titleContains` substring, with a regression test;
  `instructions()` gained worked shape examples within the existing
  size budget; `desktop_session` now documents that a hidden launch
  drives and tears down in the same call (the window does not
  persist); the `hand-driving` skill is embedded and listed.

## [0.9.1] - 2026-12-15

### Changed

- Version bump to 0.9.1 (version lines only in `Cargo.toml`,
  `Cargo.lock`, and `npm/package.json`). It carries the main-only
  teardown hardening (ERROR_BUSY restore budget, owner shutdown wait)
  into the npm artifact.

## [0.9.0] - 2026-12-15

### Added

- GPU-agnostic desktop capture and scaling: any compatible DXGI adapter
  is enumerated and tried in turn (no vendor or model checks), exact-size
  `width`/`height` output scales on the GPU via D3D11, and the CPU path
  remains as a labeled fallback.
- Interactive-desktop guard for GPU capture (typed `gpu_unavailable` with
  PrintWindow fallthrough elsewhere) and black warmup-frame skipping.
- Foreign-desktop windows resolve, capture, and expose elements from the
  owner thread (`capture_background` coverage, 11/11), including the
  exact-size shot proof (500×400) on a hidden desktop.

### Changed

- Teardown proofs release the retained-desktop cache before the
  open-after-close probe, so destroyed desktops can be proven gone
  instead of being kept alive by the engine's own handle cache.

### Fixed

- Hidden launch of packaged/stub programs (e.g. the Win11 Notepad stub),
  which refused creation inside a kill-on-close job list with error 5:
  launch now retries once jobless and reports `hard_kill_cover=false`;
  explicit teardown (close + terminate by pid) is unchanged.
- `live_target_post_delivers_without_stealing` pointed its click at the
  fixture OK button, which snap-activates via UIA and posts nothing; the
  click now targets empty client area and pins `delivered="posted"`.

## [0.8.0] - 2026-12-13

### Changed

- Surface reduced from 46 tools to 11: `browser_observe`, `browser_act`, `browser_wait`, `browser_shot`, `browser_session`, `desktop_observe`, `desktop_act`, `desktop_wait`, `desktop_shot`, `desktop_session`, `hand_status`. The 46 old names remain as deprecated aliases for one release; each alias routes to its new tool and answers with `deprecated:true`, the alias, and the replacement name.
- Observe replies lead with pseudo-eye compact ref lines (`e<N> role "name"` with value and state flags) for the browser AX tree and the desktop UIA tree; `format:"json"` keeps the structured entries.
- `browser_session` gains `launch` and CDP `attach` (with `endpoint` and `confirm:true`); `desktop_act` documents the Invoke-first pattern ladder; `desktop_wait` promotes the burst `wait_for` verb; `hand_status` reports backend, provisioning, env presence, and tool counts without launching anything.
- Chromium discovery falls back to the profile AppData Local folder when the LOCALAPPDATA environment variable is unset, so sanitized MCP launcher environments still find the pinned browser. The paired Obscura browser now ships inside the npm tarball and is the default on first start with zero downloads; `HAND_BROWSER=chromium` forces Chrome for Testing, and `GLADIUS_OBSCURA_EXE` or `GLADIUS_OBSCURA_CACHE` still supply a caller-pinned Obscura.
- Desktop work is background-first across tiers: snap captures, coalesced bursts, and deleted sleeps on the default path. Desktop capture reuses the capture eye across calls instead of re-acquiring it per observation.
- Browser observation refs stay stable across calls, and an unchanged page answers with the same snapshot token.
- Speed pass two: resolve, delta, and browser roundtrip cuts across the browser and desktop hot paths.
- Catalog and release gates aligned to the 11-tool surface and the bundled-Obscura tarball contents.

## [0.7.7] - 2026-12-12

### Changed

- Windows crates aligned to 0.101.0 (windows, windows-core, windows-sys) with vision.rs HSTRING lossy conversion (PR #86).
- serde_json 1.0.157 and sha2 0.11.3 dependency updates (#79).
- Code comments purged across src and crates; no behavior change (PR #87).

## [0.7.6] - 2026-12-12

### Fixed

- Headless scroll blank-frame base capture no longer fails on the private-desk runner; live-desktop blank check preserved (PR #84).

## [0.7.5] - 2026-12-12

### Fixed

- Headless D9 occlusion byte-identity check is a named skip on headless runners (PR #82); the full live-desktop check is preserved off headless runners.

### Changed

- Version alignment to 0.7.5.

## [0.7.4] - 2026-12-12

### Fixed

- `desktop_matrix` click-postcondition check is ignored on headless runners (PR #80, ff0471d) after the v0.7.3 publish run failed the required `desktop_matrix` rows; the registry stayed at 0.6.10, so 0.7.3 is re-released as 0.7.4.

## [0.7.3] - 2026-12-12

### Changed

- Version alignment across Cargo, npm, lockfile and docs to 0.7.3.
- Fold in the prior uncommitted documentation corrections: 46-tool CAPABILITIES/COMPATIBILITY/PERFORMANCE updates and live acceptance script.

## [0.7.0] - 2026-12-12

### Added

- The catalog now publishes 46 tools (36 `browser_*`, 10 `desktop_*`) against the 32-tool floor, including `desktop_assert_layout`, `desktop_record` and `desktop_text`.
- Optional Obscura browser backend, off by default: set `GLADIUS_OBSCURA_EXE` or `GLADIUS_OBSCURA_CACHE` to opt in. No Obscura engine is bundled, and Chromium stays the default.

## [0.6.10] - 2026-12-10

### Fixed

- UIA auto-focus is disabled so pattern writes no longer steal focus.
- Verified pattern-based text entry on the owner desktop with `set_value` and `type` to an element, with read-back comparison after every pattern write.
- Typed refusals for disabled, read-only, or pattern-less elements.
- A pattern write whose read-back matches but whose post-write `IsEnabled` or `IsReadOnly` state is unreadable now refuses typed as written-but-unverified, instead of reporting a clean ok.

### Changed

- Breaking: `file_rename` with `"allow_undo":true` now refuses typed (`bad_args`: "file_rename has no allow_undo; allow_undo applies to file_copy and file_move only. Nothing was renamed.") and renames nothing. `allow_undo` applies to `file_copy` and `file_move` only.
- Server `instructions` text now states unknown tools return tool-level `isError` results by design, and the browser `_budgetMs` range (2000..600000), default (90000), and the `HAND_TOOL_BUDGET_MS` override (with `GLADIUS_TOOL_BUDGET_MS` compatibility).
- Served MCP contract corrections from #77: four tool annotation corrections, top-level `additionalProperties:false` on every `inputSchema`, cache hints (`ttlMs`/`cacheScope`) and the `resultType` sweep, version-aware resource-not-found replies (`-32002`/`-32602`), refusal of a null request id, `tools/list` order now pinned deterministic by test (the order itself pre-existed via fixed Vec concatenation; no order code changed), the `desktop_do` pattern-write contract text, and a `resources/templates/list` handler.

## [0.6.9] - 2026-12-09

### Fixed

- Fixed `file_copy`, `file_move` and `file_rename` against real target file paths. In 0.6.8 the destination was resolved as a folder item and the verbs failed with `0x80070057`.
- The `to` contract is a fully-qualified target file path, never a folder.
- An existing target refuses with typed `destination_exists`.
- A malformed target refuses with typed `bad_path`.

## [0.6.8] - 2026-12-09

Pristine desktop capture is the default, and native file verbs join the desktop surface. No entry was recorded for 0.6.6 or 0.6.7 in this file.

### Added

- Pristine screenshot defaults: omitting `max_px` means native pixels, with no 1280 clamp.
- Element-targeted capture for a named element.
- `allow_blank` override for blank capture.
- Native `file_copy`, `file_move` and `file_rename` with undo opt-in.

### Fixed

- A region that leaves the frame is typed-refused.
- `file_rename` refuses to overwrite and reports typed `destination_exists`.

## [0.6.5] - 2026-12-03

Snapshot can report the viewport CSS box of each rendered node, and desktop capture origin mapping gains a pixel-level regression. No tool name or default changed.

### Added

- `browser_snapshot` accepts `boxes:true` on the default AX render of the top-level page: every node with a layout box carries `box` with `{x,y,w,h}` in viewport CSS pixels. A detached or zero-size node carries no `box`, and no `0,0,0,0` box is fabricated. `boxes:true` is refused as a typed `invalid_args` with `frame`, `context` or `page`, and with `mode:"legacy"` or `mode:"text"`, so a frame-local or page-space coordinate is never reported as a viewport box; a present non-boolean `boxes` is a typed error. A paged render reuses the cached render's boxes instead of re-measuring.
- Desktop capture regression tests pin `origin` to a decoded image: frame and client origins, the signed `frame_to_client` offset, the native and image slots, and one image pixel translated back through the published mapping against an owned offscreen fixture. Test-only; the capture path is unchanged.

### Fixed

- `--status` no longer treats a not-yet-published tag as a contradiction, so the tag-triggered publish lane can run.
- The decide job now resolves the release tag from the pushed ref instead of passing an undefined tag.

## [0.6.2] - 2026-12-01

A no-steal contract, enforced by tests rather than prose. Nothing about the tool surface changed.

### Added

- `adr/0006-no-steal-contract.yaml`: every session-touching call site audited with a verdict - removed, gated, or justified. `FlashWindow`, `MessageBeep`, `MessageBox`, `SetActiveWindow`, `BringWindowToTop`, `SwitchToThisWindow`, `AttachThreadInput`, `SetPhysicalCursorPos`, `mouse_event`, `keybd_event`, `SetCapture` and `SetFocus` have zero call sites, and a guard test fails the build if one returns.
- `tests/non_steal_guard.rs`: static guardrails - banned writers, opt-in seam confinement, `SWP_NOACTIVATE` on every production `SetWindowPos`, and capture modules free of input or clipboard writers.
- `tests/posted_delivery.rs`: posted input proven inert against a message-only window - 0 `sendinput_calls`, 0 events, per-action `delivery:"posted"`; an unflagged sendinput is refused with `no_foreground_policy`.
- `tests/capture_background.rs`: a non-foreground window captures identically to an independent memory-DC render, and an occluded capture differs by 0 of 69,158 interior pixels, with owner foreground and z-order unchanged.

### Changed

- Capture runs through `PrintWindow` into a memory DC on a private desktop thread; it never activates, focuses or reorders the target window.
- `SetCursorPos`, `SendInput`, foreground activation and clipboard writes stay gated behind `allow_cursor`, `allow_foreground` and `allow_clipboard` with a locked target, plus new injection-time and flush-time re-checks.

### Known limits

- The 0.6.1 warm-capture and ten-second drift timings were not re-timed here: reproducing them requires a visible focus change, which the no-steal rule forbids. Their dated provenance stands in `docs/PERFORMANCE.md`.
- Live `SendInput` into a focused third-party window remains unproven; only its guard and refusal shape are tested.

## [0.6.1] - 2026-12-01

Desktop gains perception and real input, and both say what they did. Every number below was printed by the gate or the seam that produced it; the rows that could not be measured are listed as limits, not filled in.

### Added

- `desktop_text`: local OCR for windows that have no native controls, through the Windows OCR engine with no network and no second service. Each word carries client and screen rects, a centre, a confidence with its basis, its line and block, and a z index; lines, blocks and layout classes (heading, body line, button, button background, field, list row, image) carry the evidence rule that produced them, and the reply carries its own capture, OCR and perception timings beside the pixel grid, DPI and clamp state. It refuses with one cause and one next_action — no language pack, no capture, minimized window — instead of an empty result dressed as success.
- An element walk that finds no controls is now typed: `elements:{empty:true, reason:"no_native_controls", depth, count}`, so an agent switches strategy instead of concluding the window is empty.
- Real keyboard input, opt-in: `delivery` names what every action used (`posted`, `sendinput`, `cursor`, `uia`, `foreground`, `none`). `type` sends `KEYEVENTF_UNICODE` and `key`/`hotkey` send real virtual-key events only behind `allow_foreground`, a locked target and one bounded focus re-acquire; the default stays posted and never takes focus.
- `verify` on `type`, scroll and drag, the same opt-in pixel diff `key` had: `changed` plus the changed bounding box, so a mutation is proven rather than assumed.
- Geometry in every click reply: `point` in client pixels with `coordSpace:"client"`, and `relocked`/`relock_attempts`/`relocks` beside it, so a caller reads what it hit and whether the target had to be re-resolved.
- Capture states its frame and its scale: `capture.frame` (`window`/`client`), `frame_rect`, `window.dpi`, `window.created`, `capture.scale_kind:"clamp"` with `max_px`, `scale_notice`, `capture.z_index`, and an `origin` block carrying the frame-to-client mapping. `list_windows` rows now carry `z_index` (0 frontmost) from the same enumeration the capture reply uses.
- Four decision records (0002–0005) for opt-in input, canvas perception, the capture frame and the measured-perception contract.

### Changed

- `desktop_screenshot` returns the same frame for the same target twice in a row. The measured defect behind it was one hwnd captured as 746x593 and later as 762x632 at `scale:1`.
- A second capture of an unchanged window costs 64.6 ms through the reuse probe against 243.5 ms for the stale-retry path, and `capture.reused` is true only when the probe and the full-pixel signature agree within the 2000 ms window; any doubt takes the slow path.
- `desktop_do`'s schema now declares the delivery selection, the required key name, `verify`, the click echo and the re-lock contract.

### Fixed

- A key with no name no longer reports `unknown key name ""`. `bad_key_name` names the argument used (`name` or `keys`) and the valid set.
- A canvas-drawn window no longer answers with an empty element list that reads as "nothing here".

### Known limits

- OCR is unproven on a host without a Windows OCR language pack, which is this machine. The tool refuses with the action that fixes it; the speed and recall targets in `docs/PERFORMANCE.md` stay marked unmeasured until a host with the pack reports them.
- Text actually landing in a third-party app is unproven: the fixture swallows characters, so only `changed:0`/`bbox:null` was exercised.
- The focus-change half of the ten-second lock test could not run here; `SetForegroundWindow` returned 0 in this session, so identity and dimension stability are proven across ten seconds and across a foreground switch are not.
- `desktop_screenshot`'s public arguments still default to the window frame; the frame request is reachable at the engine entry point and is not yet exposed on the tool.

## [0.6.0] - 2026-12-01

Shrink and harden: the served surface stays at 44 tools while the discovery frame and the binary get smaller, and stalled browser waits get bounded with honest errors.

### Added

- `tests/tools_payload.rs` serves `tools/list` through the shipped stdio server and pins the served contract: all 44 tool names, parameter names, types and top-level required arrays, with every safety annotation present.

### Changed

- Compact published tool descriptions to the trigger plus the replaced CLI, stripping optional MCP metadata and redundant schema keywords. The `tools/list` frame falls from 90,943 bytes (0.4.0 run) to 29,937 bytes (0.6.0 run) in `docs/PERFORMANCE.md`.
- Shrink the release binary with `codegen-units = 1`, dev `debug = 0`, tokio `full` replaced by the nine features the workspace uses, and sha2 0.10 to 0.11. Registry unpacked size falls from 20,822,205 bytes (0.5.3) to 13,303,023 bytes (0.6.0) via `npm view hand-mcp@<version> dist.unpackedSize`.
- Restore call-accuracy schema facts whose absence changed published calls (maskRect positions, `wait_for` minimums, cookie name/value plus origin, batch and point required fields, value bounds) and republish annotations on all 44 tools.

### Fixed

- `browser_run` is hard-bounded at 120 s: the schema publishes `maximum: 120000`, the effective step budget takes the larger of the requested and the step's own budget, and a wrapper timeout reports `step_budget_exceeded` distinct from a step's own `budget_exceeded`.
- CDP reply timeouts name the method, the budget and the recovery instead of a bare response timeout.
- `browser_trace` cancel names each undeleted file with its reason, keeps state on cleanup failure behind an honest `ok:false` envelope, and failed-start rollback failures reach both text and structured content.
- The build watcher follows resolved git paths instead of worktree `.git` files, and the clipboard env-suite case is gated on an interactive desktop.

## [0.5.3] - 2026-11-30

### Fixed

- The README installed hand with `cmd /c npx` and led with `npx --version` instead of OpenCode's own MCP command. Install now starts with `opencode mcp add hand -- npx -y hand-mcp`, keeps the raw `mcp.servers` block as a portable `["npx", "-y", "hand-mcp"]` alternative, and names the global config path on Windows and macOS/Linux. The command form is identical on every platform; no runtime or tool behaviour changed.

## [0.5.2] - 2026-11-29

### Fixed

- The `hand:routing` skill failed to load on strict YAML clients: its frontmatter `description` held an unquoted `host: sessions`, which a strict parser rejects with `a plain value cannot contain ": "`. The served description now uses a semicolon in place of that colon-space, keeping the trigger words, so `skills/list` publishes a description the client can parse and the routing skill loads again. A regression check in `tests/skills.rs` refuses any unquoted description that still carries a colon-space.

## [0.5.1] - 2026-11-28

### Fixed

- Ten tools published a root `oneOf`/`anyOf`/`allOf` in their `inputSchema` (`browser_click`, `browser_type`, `browser_upload`, `browser_hover`, `browser_select`, `browser_viewport`, `browser_assert_layout`, `browser_layout`, `desktop_window`, `desktop_elements`). Model providers reject a function whose parameters schema has a combinator at the root, so a request containing one of those tools failed entirely and the session died before the tool ran. The keywords are gone from the published schemas; the conditions they described remain enforced in the handlers, and a call with neither `ref` nor `selector` still returns a typed `invalid_args`/`missing_arg`.
- `skills/list` and `skills/get` results now carry `resultType: "complete"`, `ttlMs` and `cacheScope`, and each skill entry carries a top-level `name`; a client implementing protocol revision 2026-07-28 rejected the old results as invalid, so skills had never listed on a compliant client.
- `resources/list` is implemented and answers with the skill resources. The server advertised the `resources` capability without that method, so every client that read the handshake received `-32601 Method not found`.
- The compatibility baseline is recaptured from gladius `928341d` and puppet `eb2c382`, so the published floor no longer carries the removed keywords.

## [0.5.0] - 2026-11-28

### Added

- hand advertises the SEP-2640 skills extension (`io.modelcontextprotocol/skills`) on `initialize` beside the `resources` capability. `skills/list` publishes each skill with its frontmatter and sorted resource list (URI, SHA-256 digest, byte size); `resources/read` returns a `skill://` resource as `text/markdown` with the embedded bytes; `skills/get` returns one skill by URI. An unknown skill URI is a typed `-32602` error, with no fallback.
- Skills are discovered at build time from `skills/<name>/SKILL.md`. `build.rs` walks `skills/`, parses the frontmatter and embeds each file with its digest and size in the binary. The first skill is `skills/routing/SKILL.md`, served as `skill://routing/SKILL.md`; `tests/skills.rs` checks the listing, the digest and size against the on-disk bytes, and that `resources/read` returns those same bytes.
- `tests/skills.rs` now runs in the `test` job of ci.yml as `cargo test --locked -p hand --test skills`, gated on the full-suite scope, so the extension advertisement, the list/read/get round-trip and the unknown-URI error are checked in CI.

## [0.4.1] - 2026-11-28

### Fixed

- The pinned-browser provisioner now grants ALL APPLICATION PACKAGES (`S-1-15-2-1`) RX on the provisioned Chromium tree after fresh provisioning, after `-Update`, and on every cache reuse, and verifies the ACE from the SDDL DACL, exiting loudly instead of handing out an unreadable browser.
- `tool_navigate` now waits, bounded at 2 s, for the network service to answer `Network.getCookies` before the first navigation. On a runner the sandbox could not open the provisioned `chrome.exe` (`Access is denied 0x5`), the network service crashed and restarted, and the first navigation to a loopback fixture was cancelled before any socket opened (`net::ERR_ABORTED`); measured on the same branch, 4 sandbox denials / 4 network-service crashes / 4 aborts became 0 / 0 / 0, and browser-engine went from 136/1 and 135/2 to 137 passing.

## [0.4.0] - 2026-11-28

### Added

- `browser_metrics`: an eleventh hand browser tool, reading measured page timings (TTFB, DOMContentLoaded, load) and Web Vitals (FCP, LCP, CLS, INP proxy) through read-only page evaluation. Every number is measured; an entry with no data is `null` with a `reason` and a per-field `<field>Reason`, never a fabricated zero. `context:` reads a page of a named isolated context. The catalog is now 44 tools: 36 browser, 8 desktop; the pinned floor stays 32.
- `browser_trace` video: opt-in MJPEG AVI written by hand from a CDP screencast, with no external encoder. Every screencast frame is acknowledged and the AVI is constant-rate: a late or tail slot repeats the previous frame so the file spans the requested duration. The manifest reports `frames` (all slots), `capturedFrames` (fresh screencast frames) and `paddedFrames` (repeats) beside `durationMs`, `fps`, `bytes` and `container: "mjpeg-avi"`. `videoDurationMs` is 250–15000 (an out-of-range value is clamped and reported), and cancellation removes only the files the call wrote. `video` defaults off, so the existing HAR plus step-screenshot bundle is unchanged for callers that do not ask for it.
- `desktop_do` clipboard opt-in: `allow_clipboard:true` permits one real `CF_UNICODETEXT` write; without it `clipboard_set` is refused `no_clipboard_policy` before the clipboard is opened. `restore_clipboard:true` snapshots the previous text before the first write and restores it after the last action, including a partial or failed burst; empty or non-text content is cleared on restore. Both flags default to false: restore is opt-in, not automatic, and `clipboard_get` reads never need either flag.
- `desktop_do` pointer and focus opt-in: `allow_cursor:true` unlocks a real pointer move for `move` and coordinate pointer verbs, only with a locked target; a point not on the target or its descendants is refused `point_not_target`, and without a target the call refuses `target_required`. `cursor_restore:true` (the default) restores the entry pointer after the last action. `allow_foreground:true` unlocks `focus_window`; `focus_guard:true` restores the entry foreground when the call changed it.
- `browser_clipboard`: read or write the PAGE clipboard through `navigator.clipboard` (`Runtime.evaluate` with `awaitPromise:true` and `userGesture:true`; `Browser.grantPermissions` for `clipboardReadWrite` and `clipboardSanitizedWrite` scoped to the page's real origin). In Chromium `navigator.clipboard` IS the Windows clipboard: a write REPLACES the owner's clipboard text (the previous contents are neither snapshotted nor restored) and requires `allow_clipboard:true`; a read needs no flag. hand calls no Windows clipboard API itself and synthesises no desktop input. `action=write` requires non-empty `text` capped at 1 MiB, with an oversized write typed `too_large` before the page is touched; `action=read` returns the page clipboard text capped at 1 MiB with `truncated` when it was cut, and a rejected clipboard call is typed `clipboard_unavailable` with the page's own error message. `context:` reads or writes a page of a named isolated browser context (`page:` selects a specific page); `about:blank` and `data:` pages have no real origin and are refused.
- `desktop_record`: record ONE targeted window to a playable MJPEG AVI file without ever activating the window, moving the pointer or touching the clipboard. `target` is required (an object or selector string), resolved to one top-level window and revalidated before every frame with no fallback to the foreground window; `out` is required, an absolute `.avi` path whose parent exists and whose file does not, with a pre-existing, relative or wrong-extension path refused as typed `invalid_args` before any capture. `duration_ms` 250..15000 (default 3000), `fps` 1..15 (default 8), `max_px` 160..1280 (default 960) and `quality` 1..100 (default 75) are clamped and named in `warnings[]`; overrun slots are dropped (and, once a frame exists, the previous JPEG is written again to keep the AVI constant-rate) and counted in `droppedFrames`; `capturedFrames` counts only fresh captures and `frames` counts every AVI chunk. Foreground, pointer and clipboard invariants are measured before and after like screenshot. If the target vanishes mid-recording the typed result names the frames already written and the partial AVI is kept; if no frame was captured the result is `capture_unavailable` and no file is written.

### Changed

- The default path is unchanged: no pointer movement, no focus theft and no clipboard write. Every new capability above is behind an explicit opt-in, so an existing caller keeps the no-steal contract byte for byte.
- Capture and desktop replies now name the three pointer/focus writers the binary links for the opt-in paths in `noSteal.optInImports`; `bannedImports` lists every other writer and must stay empty.

### Fixed

- `browser_assert` refuses unknown or empty expectation keys instead of silently ignoring them: an ignored key became an empty `contains` needle that passed.
- `browser_run` counts an assertion whose verdict is false (or the string `"fail"` for `ax`) as an `assert_failed` step, so the batch's `ok` is false, and reports `assertions {passed, failed}` over steps that carried a verdict.
- `browser_audit`'s top-level verdict now means every requested check measured and passed, `measured` carries coverage alone, and the page's focus is restored with a failed restore named rather than reported as success.
- `desktop_window`'s `allow_foreground` is a permission for focus/maximize only; the other verbs always proceed no-steal.
- `desktop_do {actions:[]}` is now a typed `invalid_args`/`bad_value` before any action runs; a dry run validates but reports `delivered:"none"` on every result.
- The clipboard open path retries transient contention (30 attempts, 2 ms backoff, 60 ms cap), naming the stage and Win32 error in `clipboard_unavailable`.
- `desktop_do` `clipboard_get` reports a distinct `no_text_format` result when the clipboard is empty or holds no `CF_UNICODETEXT`; the check runs before `OpenClipboard`, so it never reports a retry that did not happen.

## [0.3.4] - 2026-11-26

### Changed

- `npm/README.md` follows the short install-first page: What it does, Configure it and Known limits fold into Tools and Requirements; the retired signature-glyph footer is gone; Status precedes uniform Links with the MIT licence last.
- `npm/package.json` carries a benefit-led description and aligned discovery keywords; the licence entry points at `npm/LICENSE`.

## [0.3.3] - 2026-11-25

### Fixed

- H12: `browser_snapshot` and `browser_assert` reach a named isolated browser context page through an explicit `context:` argument (plus `page:` when the context holds several pages). The reply names the context and page target read. An unknown context or page is a typed `invalid_target`/`not_found` that never falls back to the legacy page; several pages without `page:` is a typed `invalid_args`/`ambiguous_target` listing them. A call without `context:` reads the legacy page unchanged, and `targets select` still refuses a context page.

## [0.3.2] - 2026-11-24

### Fixed

- Modern MCP results now carry `ttlMs` and `cacheScope` beside `resultType` on `tools/list` and `server/discover`, so OpenCode 2.4.1 accepts a 2026-07-28 peer. Legacy results are unchanged.

## [0.3.1] - 2026-11-23

### Changed

- Release tags bind to the published source commit. An existing remote tag is left untouched instead of being retagged; the full gate runs locally and CI only publishes the gated artifact.
- Weekly Dependabot version updates added. README lists all 34 browser tools and `ai/llms.txt` carries a machine-readable project summary.

## [0.3.0] - 2026-11-22

### Added

- `browser_run`: ordered browser batches of 1..64 steps. Each step reports `{index, tool, status, ms, result?|error?}` with its own structured content as evidence, plus an `ok`/`failed`/`ms` aggregate. `continueOnError` (default false) stops at the first failing step; `timeoutMs` defaults to 30000. `run` and `close` are excluded from the tool enum. The catalog is now 41 tools: 34 browser, 7 desktop.
- `selector` is a published alias for `element` on click, type, select, hover, upload and screenshot; passing both is a typed `invalid_args`/`ambiguous_target` refusal. Argument errors now carry the sorted `received` keys.
- `browser_evaluate` returns `value:null` with `void:true` for a valueless result; an explicit `null` stays unflagged. Internal eval helpers keep refusing undefined.
- `initialize.instructions` carries a generated parameter line per tool: required keys first, then optional keys, built from the same prefixed catalog the server publishes (2772 bytes at 41 tools).
- Owned Chromium launches pin 1440x900 (window flag plus device-metrics override); an attached engine keeps its owner's viewport. Navigate, snapshot and screenshot echo the live `{width,height}`.
- Screenshot `freeze` pauses running animations and videos, injects a pause style and restores them; `motion` names residual sources, `paused` names what was acted on. `waitForStable` polls checksums and refuses an unsettled page unless `force` accepts the last frame with an `unfrozen` verdict.
- Screenshot `scale` (0.1..1) scales the CDP clip; `size` is read from png IHDR and jpeg SOF; webp RIFF parsing is implemented but not live-measured. Measured on the 320x200 noise fixture: jpeg q80 40392 bytes, png 89983 bytes; scale 0.5 reported 160x100.

### Changed

- The compatibility floor gained declared input/output properties for the fields above; the floor itself and the 32 pinned bodies are unchanged. The generated instruction index replaced the hand-maintained tool list.

### Fixed

- Discovery, not capture: `format`, `quality` and `fullPage` already existed in 0.2.0. Clients pruned undeclared keys before hand saw them, so adding `selector` to the published schema and generating the parameter index closed the real gap.

## [0.2.0] - 2026-11-21

### Added

- `browser_audit`: responsive audit at six viewports (360, 390, 768, 1024, 1440, 2560) measuring overflow, WCAG 4.5:1 contrast with the relative-luminance formula shipped in every measurement, focus rings and target sizes; per-viewport and overall verdicts; viewports restored on success and failure.
- `browser_trace`: opt-in artifact bundle in a caller-supplied absolute directory - one HAR 1.2 wrapping the live CDP network log plus one deterministic screenshot per recorded step, literal-only counted redaction, and a cancel that removes only the files it wrote.
- Actionability on `browser_click`, `browser_type` and `browser_select`: a bounded wait for visible, enabled, geometrically stable targets, reported as a verdict+delta; a target that never becomes actionable answers a typed timeout. A selector that does not parse refuses typed on the first poll.
- Capture stability on `browser_screenshot`: a double-capture comparison; frames that keep differing are reported typed `unfrozen` with checksums, never pretended final.
- Failure evidence on `browser_form` steps: a failing step carries a screenshot, the console log and the network log beside its status.
- Network interception on `browser_network`: `route`, `mock`, `abort`, `offline` and `restore` plus `blockedUrls`, state keyed per context and removed at every verified teardown point.
- `ax` assertions in `browser_assert`, reading the same accessibility tree `browser_snapshot` prints.
- Desktop: a 14-case capture matrix with 1-px anchor proof, hosted-window locking with appId provenance, typed capture codes for minimized windows, privacy masks with no cross leak, and restore-on-exit semantics. Six cases stay Unverified on hardware (monitor scales 125/150/200, a second monitor, an elevated process, the secure desktop) and are never passed by omission.
- Browser-focused tests grown from 52 to 104; the 30-task browser suite passes three consecutive clean runs.

### Changed

- The server's `instructions` index all 41 tools, including `browser_audit` and `browser_trace`.
- The compatibility floor records the additive `browser_network` action extension through its generator (`applyHand020Extensions`), documented in `docs/COMPATIBILITY.md`.

### Fixed

- The server instructions omitted `audit` and `trace`.
- The `ERR_ABORTED` startup race is retried in every test binary's first navigation, not only the lane-owned ones.
- Two dead counter increments in the desktop burst path and a deprecated atomic rename are cleared; the release build compiles warning-free.

## [0.1.1] - 2026-11-20

### Added

- Initial public release: 38 tools over the pinned, credited Gladius browser engine and Puppet desktop engine. Quiet by default; typed errors; a compact published catalog (instructions 1,301 B to 725 B, `tools/list` 74,054 B to 61,560 B).
