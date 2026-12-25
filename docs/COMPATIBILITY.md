# Compatibility contract

What the integration preserves from the two pinned engines, what it
deliberately changes, and how each claim is checked. Receipts for live
behavior live in [CAPABILITIES.md](CAPABILITIES.md); this file owns pins,
the alias floor, protocol facts, and measured engine limits.

## Baseline

| Engine | Product version | Pinned source | License |
| --- | --- | --- | --- |
| Browser | Gladius 0.8.0 | `59c6d77` | MIT |
| Desktop | Puppet 8.0.0 | `0f790be` | MIT |

Both sources are vendored in this tree at those pins. Engine behavior is
the source: the same modules, locks, deadlines, schemas, typed codes, and
result bodies are compiled in, adapted in place (see
[Intentional differences](#intentional-differences)).

Executable check:

```powershell
node baseline/scripts/compare-catalog.mjs --serve <path-to-hand.exe> --baseline hand
```

## Published surface

hand publishes 11 tools. The 46 pre-v2 names (32-name floor plus 14 hand
additions below) remain as deprecated aliases: each routes to its new tool
and answers with `deprecated:true` naming the replacement. The floor is
served with no undeclared allowances — names, parameters, bounds,
annotations, and result bodies are the pinned source's; every permitted
difference is declared in `baseline/declared-additions.json`, the single
versioned allowance file. `outputSchema`, `title`, and
`additionalProperties:false` are not published (no runtime consumer reads
them; unknown keys are still refused by name).

Migration is one-to-one by group:

| Legacy group | Published as |
| --- | --- |
| Gladius navigate/snapshot/evaluate/console/network/fetch_text | `browser_act` goto/eval, `browser_observe` ax/console/network/fetch modes |
| Gladius click/type/hover/select/key/upload/wait_for | `browser_act` actions, `browser_wait` |
| Gladius screenshot/visual/viewport/tabs/targets/close/storage/dialog/history/cdp | `browser_shot`, `browser_observe` layout/audit modes, `browser_session`, `browser_act` storage/dialog/cdp actions |
| Puppet screenshot/diff | `desktop_shot` screenshot/diff |
| Puppet list_windows/window/cursor/elements | `desktop_observe` windows/tree/cursor modes |
| Puppet `do` | `desktop_act` burst/window actions, `desktop_wait` |

Hand additions with no legacy counterpart live inside the 11 tools as
modes and actions: isolated contexts, wheel, drag, form batches,
downloads, assertions, layout audit, traces, metrics, page clipboard,
record, OCR, and layout verdicts. Their bodies are new; a migration stays
one-to-one for every legacy name. The old products are not modified or
retired; no drop-in compatibility is claimed.

Gate tests: `tests/discovery.rs`
(`tool_bodies_are_engine_bodies_under_the_prefix`,
`catalog_is_the_floor_plus_hand_additions`) parse the committed floor and
declared additions and require structural equality outside the declared
paths; `baseline/test/declared-additions.test.mjs` proves the comparator
red on an undeclared addition, a deleted declared path, and a stale
description, and green on the declared set. The reference is the
regenerated floor on disk, never the engine's own `list()` — a deleted
published field must be able to go red.

## Protocol surface

- Transport: newline-delimited JSON-RPC 2.0 over stdio. LSP-style
  `Content-Length` framing is not implemented.
- Versions: `2024-11-05`, `2025-06-18`, `2025-11-25`,
  `2026-07-28`. `initialize` echoes a supported requested version, else
  `2025-11-25`; an explicit unsupported version is refused `-32022` with
  the supported list.
- Methods: `initialize`, `notifications/initialized` (accepted
  notification, no reply), `notifications/cancelled`, `ping`,
  `tools/list`, `tools/call`, `prompts/list`, `prompts/get`,
  `resources/list`, `resources/read`, `resources/templates/list`,
  `skills/list`, `skills/get`, `server/discover`.
  `resources/directory/read` is not implemented; any other request method
  is refused `-32601`. `ping` answers `{}` on a legacy peer and
  `-32601` on a `2026-07-28` peer.
- Capabilities, advertised on both `initialize` and `server/discover`:
  `tools` (`listChanged: false`), `resources` (`{}`), `prompts`
  (`listChanged: false`), and `extensions` with
  `io.modelcontextprotocol/skills` set to `{}` — no `directoryRead`.
  `server/discover` also carries `supportedVersions`.
- Instructions: `initialize` and `server/discover` carry `instructions`
  (identity and rules, per-tool parameter index, examples), capped at
  4096 bytes; the unit test
  `instructions_index_every_tool_and_keep_the_rules` enforces the cap.
- `resultType: "complete"` is added to `initialize` (when it echoes
  `2026-07-28`) and `tools/list` results for a `2026-07-28` peer, to
  `tools/call` results for a modern peer, and to `server/discover`
  results.
- Tool failures are results (`isError: true` plus `structuredContent`)
  except request-level faults: missing tool name `-32602`, unknown method
  `-32601`, malformed frames `-32700`/`-32600`, reused in-flight desktop
  request id `-32600` (`duplicate_in_flight`), desktop worker fault
  outside engine containment `-32603`.
- Concurrency: 4 browser calls, 8 desktop jobs. Excess calls are not
  started and return a typed `busy`/`concurrency_limit` result with
  `inFlight`, `available`, `started: false`, `retry: "safe"`.
- A timed-out or cancelled call is never described as stopped: it carries
  `stopped: false`, `outcome: "unknown"`, `retry: "unsafe"`,
  `sideEffects: "may_still_land"`, and the browser slot it still holds.
- Browser budgets: `_budgetMs` 2 s–900 s (900000 ms agent ceiling, typed
  refusal above it), derived default overridable by `HAND_TOOL_BUDGET_MS`
  then `GLADIUS_TOOL_BUDGET_MS`. `_budgetMs` is a browser-domain argument;
  desktop tools refuse it. Desktop calls get a derived budget banded
  2 s–120 s from measured job latency.
- Shutdown is bounded and reported: EOF drains tracked workers (5 s owned
  engine, 30 s attached), a 1 s shared abort settle, browser close (30 s
  bound), 2 s runtime teardown. Work cut at a bound reports `UNVERIFIED`
  restoration; a started desktop job cannot be aborted and its outcome is
  `UNKNOWN` when the process exits.

### Identity

`initialize` answers once with both engines (live shape, 0.10.4):

```json
{
  "name": "hand", "title": "hand", "version": "0.10.4", "platform": "windows-x64",
  "engines": {
    "browser": {"engine": "gladius", "sourcePin": "59c6d77", "version": "0.8.0",
                "available": true, "backend": "obscura", "toolCount": 35,
                "caps": "render", "cdpUrl": null},
    "desktop": {"engine": "puppet", "sourcePin": "0f790be", "version": "8.0.0",
                "available": true, "backend": "uia+win32", "toolCount": 10}
  },
  "count": 11
}
```

`toolCount` per engine is that engine's internal legacy catalog size;
`count` is the published 11-tool surface. `browser.backend`/`caps`/
`cdpUrl` come from the browser engine's own `backend_info()`, so an
attached or capability-restricted engine is described as it really is.

## Preserved behavior

- Browser refs are the engine's own (`eN` in observe replies, `@eN` in
  action arguments). Navigation invalidates refs; a stale ref is a typed
  failure.
- Browser typed codes, envelopes, budgets, lazy launch, explicit attach,
  private profile, kill-on-close job, deterministic capture with
  freeze/skip reporting.
- Desktop target schema and lock, pre-delivery refusal (including dry
  run), independent `effect`/`satisfied` verdicts, fingerprint as
  identity, bounded bursts, stated capture mapping, and the no-steal
  invariants.
- Desktop calls run through the production admission wrapper (admission
  guard, mutating-input lock, cancellation token, panic containment), not
  a direct engine call.

Post-floor contracts are decisions in
[ADR-0002](../adr/0002-real-keyboard-input-is-opt-in.yaml)–[ADR-0005](../adr/0005-perception-is-measured-framed-and-background-safe.yaml),
not changes to the pinned floor: every new argument or reply field enters
through `baseline/declared-additions.json` before publication.

## Intentional differences

1. **Cancellation is domain-specific.** Browser: the client gets the typed
   `cancelled` result immediately; the in-flight engine call finishes so
   restoration can continue, its late result is discarded, and
   `stopped:false`/`outcome:"unknown"` say the action may still land.
   Desktop: the token flips, the job result is dropped, and no response is
   written for that id. The desktop cancellation token is published before
   execution so a cancel between dispatch and execution is never lost.
2. **One initialize.** The old servers each described themselves; hand
   answers once with both engines. Bodies and descriptions are the pinned
   ones except the declared additions.
3. **Hidden launch that never created its target is an error**
   (`ok:false`, `hidden_desktop.desktop_created:false`) instead of a
   silent `ok:true`. An explicit `target` still takes precedence.
4. **Vendored-tree adaptations** (marked in place): the desktop engine's
   `lib.rs` is Puppet's `main.rs` as a library; `serve.rs` gains the hand
   catalog seam over the production job wrapper; `cancel.rs` gains
   register-if-absent; the browser engine gains `typed_envelope` and a
   new `lib.rs`. The fixture self-test floor is 15 files instead of 20
   because the library crate carries no integration `tests/` tree.
5. **Declared additions are one versioned file.**
   `baseline/declared-additions.json` is the only place a legacy tool may
   differ, and `baseline/scripts/lib/catalog.mjs` is its only reader.
   Groups: `inputSchema` extensions (selector/clickCount on click-like
   tools, capture options on screenshots, desktop opt-ins
   `allow_cursor`/`allow_foreground`/`cursor_restore`/
   `restore_clipboard`, `privacyMasks`), `outputSchema` extensions
   (actionability verdicts, capture stability, extended navigation
   `observed`/`viewport`, no-steal telemetry), 15 one-line presentation
   description trims, and one in-place rewrite
   (`desktop_do` `allow_clipboard.description`, whose pinned text claimed
   the flag "buys nothing" — it now gates a real clipboard write).
   The gate checks presence first (missing or renamed declared paths
   fail), then equality with the pin after removing exactly the declared
   paths; a listed description that still equals the pin fails as stale.
   The `legacy` re-capture profile never reads the file: a pinned binary
   must still emit what is committed, byte for byte.

## External CDP engines

`GLADIUS_CDP_URL` attaches the browser domain to any CDP endpoint;
`initialize` then reports `backend: "external-cdp"` with that URL. The
engine is not bundled, installed, owned, or reaped. Compatibility is per
release and **by observation**: a vendor's documented domain list is not
evidence.

Measured 2026-11-18 against Obscura v0.2.7 (loopback attach, `data:` URL
fixture, no credentials), in current tool names:

| Call | Result |
| --- | --- |
| `browser_act` goto | ok, title `probe` |
| `browser_act` cdp `Accessibility.getFullAXTree` | ok, 8 nodes; `button "Press"`, `textbox "Field"`, `StaticText "body text"` |
| `browser_observe` ax | 6 nodes `@e1..@e6`, page text `Press body text` |
| `browser_act` click `#b` | `{"ok":true}`; `#b.textContent` `"Press"` → `"1"` |
| `browser_observe` assert_layout `#b` | `pass:true`, box `8,8 19×20`, viewport 1280×720 |
| `browser_shot` | PNG 6,958 B, 1280×720 |

The accessibility tree works on that engine even though its documentation
does not list the domain. Measured limits on that engine:

- Context destroy fails `-32601` and leaks until engine exit;
  `disposeOnDetach` cannot be honored. hand reports the context as still
  tracked.
- Visual compare needs the engine started with `--allow-file-access`
  (which also permits `file://` navigation); owned launches pass it by
  default behind the loopback bind (re-lockable per launch/env).
- `RootWebArea.name` is absent rather than empty; normalized to `""`, so
  root-keyed selectors do not resolve.
- Visual baselines are comparable only within one engine; a cross-engine
  comparison reports an environment mismatch by design.

Vendor performance claims for that engine (resident memory, load and
startup times) were **not** measured here and are claims, not receipts.
The pinned artifact's signature was not verified; hash pinning against
the manifest is the integrity control. The owned Obscura backend and
owned Chromium launch are specified in
[NONCHROMIUM-BACKEND.md](NONCHROMIUM-BACKEND.md); this section records
only the measured external-attach evidence.

