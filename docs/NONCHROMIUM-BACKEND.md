# Non-Chromium browser backend

Status: shipped behavior. The owned Obscura browser is the default since
0.8.0; Chromium stays available as the forced fallback; external CDP
attach is explicit. Decision: [ADR-0007](../adr/0007-non-chromium-backend.yaml).
Implementation sequence is complete; see [BACKEND-PLAN.md](BACKEND-PLAN.md).
Measured evidence lives in [COMPATIBILITY.md](COMPATIBILITY.md) ("External
CDP engines") and is not duplicated here.

Capability tags: `measured` (observed on the recorded artifact),
`vendor claim` (stated by the vendor, never a receipt), `UNVERIFIED`
(not observed; no claim may rely on it).

## 0.11.0 backend decision

Decision: [ADR-0008](../adr/0008-0.11.0-redesign.yaml). The 0.11.0
destructive tool-surface redesign does **not** swap the shipped browser
backend to `context-dot-dev/blood-browser`. ADR-0006 no-steal invariants
and [ADR-0007](../adr/0007-non-chromium-backend.yaml) remain in force;
the Obscura pin facts below are unchanged.

hand is Windows x64 and requires a stateful CDP server; the Windows
blood-browser build is a stateless CLI. Upstream
[docs/WINDOWS.md](https://github.com/context-dot-dev/blood-browser/blob/main/docs/WINDOWS.md)
states verbatim:

> The experimental CLI requires an x86-64-v3 CPU with AVX2. It supports HTML, text, Markdown, JavaScript, screenshots and PDFs. Use WSL or Docker for servers, CDP, WebDriver, MCP, agents and saved scripts.

> The service, agent, saved scripts, MCP, CDP and WebDriver still need Unix worker support.

Upstream `docs/CDP.md` documents CDP coverage (AX tree, Fetch, Runtime,
Page, Input, screencast) on Linux/macOS; Windows lacks it.
`GLADIUS_CDP_URL` already allows attaching to any CDP engine if upstream
adds Windows CDP, or if hand runs under WSL/Linux; such an attach is
reported as `external-cdp`, never upgraded to an owned backend.

## Backends

| Mode | Selection | Ownership | `initialize` label |
| --- | --- | --- | --- |
| Owned Obscura (provisioned) | Default; pinned artifact downloaded into the local cache on first launch when no verified copy is present | hand launches, owns, reaps; pinned `--host 127.0.0.1` bind preflight | `obscura` |
| Owned Obscura (supplied) | `GLADIUS_OBSCURA_EXE` or `GLADIUS_OBSCURA_CACHE` set | hand launches, owns, reaps | `obscura` |
| Owned Chromium | `HAND_BROWSER=chromium`, or `GLADIUS_CHROMIUM` set | hand launches, owns, reaps; private profile swept on close | `chromium` |
| External attach | `GLADIUS_CDP_URL` set explicitly | Not owned, not reaped, never relaunched; no profile created or swept | `external-cdp` plus `cdpUrl` |
| Capability caps | `GLADIUS_BACKEND_CAPS` set (`render` or `dom-only`, case-insensitive; unset means `render`) | Independent of mode | as set |

Environment contract:

- `GLADIUS_CDP_URL` accepts `ws://`, `wss://`, `http://`, or `https://`
  only; `http(s)` attach resolves `/json/version` first. `GLADIUS_CDP_URL`
  wins over owned modes.
- Unknown `GLADIUS_BACKEND_CAPS` values are refused typed on the tool
  path and reported `invalid` in the cold handshake; no fallback is
  guessed. Under `dom-only`, pixel tools refuse typed — never fake pixels.
- When a verified `obscura.exe` sits beside the launcher (dev tree),
  the launcher points `GLADIUS_OBSCURA_EXE` at it only when none of
  `GLADIUS_OBSCURA_EXE`, `GLADIUS_OBSCURA_CACHE`, or `GLADIUS_CHROMIUM`
  is set and `HAND_BROWSER` is not `chromium`. Otherwise the Rust
  launch path provisions the pinned artifact (see Distribution
  contract).
- Every override is explicit user configuration, disclosed in
  `initialize` (backend, caps, attach URL). Nothing is selected silently.

Platform and license: win64 is the only measured platform. Obscura is
Apache-2.0; the full license text and NOTICE handling ship in
[THIRD-PARTY-NOTICES.md](../THIRD-PARTY-NOTICES.md) (root and npm copies).
The pinned artifact's publisher signature was not verified (measured
state); hash pinning against the manifest is the integrity control, and
no signature claim is made anywhere.

## Distribution contract

Two modes, both under the same controls:

- **Provisioned (default):** the npm tarball ships `hand.exe` without
  the Obscura executables. On the first owned-Obscura launch, hand
  downloads the pinned Obscura 0.2.7 artifact into the local cache,
  verifies the archive and every extracted file against the manifest,
  and launches it — no separate install step. First launch therefore
  needs network access; later launches reuse the verified cache.
- **Adjacent (dev tree):** a verified `obscura.exe` beside `hand.exe`
  is used as-is, with no download.

Controls for both modes:

- Pin the exact artifact (name, version, byte size, SHA-256) before any
  packing or fetch; verify the archive hash before extraction, the exact
  extracted file set, and every file's pinned hash and size; refuse any
  mismatch and write nothing on refusal (an explicit force flag is
  required to discard a failed cache).
- Never prompt during provisioning; never resolve a channel or `latest`
  endpoint — a channel name is resolved to an exact version before any
  download, and only a named, owner-approved, reviewed change rewrites a
  pin (manifest, script, and runtime pins in lockstep; drift fails
  closed). There is no runtime auto-update path.
- Never claim "bundled" for the npm tarball: it ships without the
  Obscura executables. Record measured tarball bytes and the registry
  limit before choosing packaged mode for any distribution.
- The Chromium chain is the model: pin, archive hash, per-file hashes,
  exact set, refusal without force, cache keyed by version and hash
  prefix, per-file re-verification on every reuse (`verifyCache`).

## Capability tiers

Parity evidence lives in [COMPATIBILITY.md](COMPATIBILITY.md); this
section only maps evidence to tiers.

| Tier | Entry condition | Behavior |
| --- | --- | --- |
| Certified | Measured working and the acceptance gates pass | Claimable; eligible for default |
| Opt-in | Measured partial, or gates still open | Usable only by explicit selection |
| Refused | Measured failing, or unmeasured | Typed refusal naming the missing capability |

Rules: drive every assignment from measured evidence only; a vendor
domain list is no evidence of support; never state unmeasured parity and
never degrade silently.

## Controls

- **Artifact integrity:** pin name, version, size, SHA-256; verify archive
  and every extracted file before use; refuse mismatch writing nothing;
  record signature status honestly (not verified — see above).
- **Provisioning:** pinned artifacts only, no channels, no auto-update;
  manual `-Check`/`-Update` flows are operator actions, not runtime paths.
- **Process model:** engines run without elevation and without ambient
  credentials. Owned launch creates a private profile and sweeps it on
  close within a bounded retry, reporting sweep failure; attach creates
  no profile and sweeps nothing. Never sweep, kill, or reap an attached
  engine.
- **Loopback:** owned engines bind loopback only, on the pinned port with
  an exact origin allowlist; readiness polls loopback `/json/version`.
  Non-loopback attach requires `wss://`; no silent downgrade.
- **Downloads:** absolute caller directory (created if absent), filename
  rules (no separators, NUL, `.`, `..`), MIME allowlist and `maxBytes`
  enforced on every file, partials deleted on failure, engine default
  download behavior restored after each download. Owned launches pass
  `--allow-file-access` by default behind the proven loopback bind
  (re-lockable per launch/env); visual baselines are engine-scoped and a
  cross-engine compare reports a mismatch.
- **Contexts:** a context is a storage partition inside one browser
  process, never a crash boundary. Disposal is claimed only after
  verification (no page target still carries the context id and the
  cookie probe refuses it); a failed destroy reports still-tracked.
  Measured Obscura limit: destroy fails and leaks until engine exit;
  `disposeOnDetach` cannot be honored there.
- **Supply chain:** verify every prebuilt artifact against its pin or
  build from source and hash the output; record provenance (source,
  hash, builder, date); refuse unverifiable artifacts; never substitute
  a fallback silently.

## Acceptance gates

- **Browser:** the engine harness (`node benchmarks/engines/run.mjs`)
  compares Chromium and Obscura per URL (AX count and `innerText` within
  25%, screenshot non-blank every repetition, equal title, navigate+AX at
  least 2×). Its `--allow-private-network` launch flag mirrors the
  owned-launch product default (both behind the loopback bind). The
  30-task fixture sequence
  ([BROWSER-TASKS.md](BROWSER-TASKS.md)) must pass 30/30 on the selected
  backend; a pending task is never a pass.
- **Desktop:** behavior identical under every backend choice; no-steal
  suite green ([ADR-0006](../adr/0006-no-steal-contract.yaml)); a browser
  crash or disconnect never retargets a desktop tool; interrupted
  requests report outcome unknown, never a fabricated result.
- **Presence:** prove on the real artifact per release — unchanged
  visible-window set and foreground handle, unchanged clipboard sequence
  or hash on the default path. Muted launch argv is intent; audible
  absence is claimed only where an audio-session measurement exists,
  otherwise it stays `UNVERIFIED`.
- **Performance:** the protocol in [PERFORMANCE.md](PERFORMANCE.md)
  (≥100 measured requests after ≥10 warmups, median/p95/max, failures
  counted), plus launch-to-ready time and peak RSS by the launch-bench
  method. Publish backend, version, and caps with every receipt; vendor
  performance numbers are claims, never receipts.
- **Release:** exercise the public install route end to end; show backend
  and caps in `initialize` on the installed route; clean-machine first
  run provisions the pinned artifact; per-file cache verification stays
  green.

## Presence contract (binding)

- Default launch is headless: no visible window, taskbar entry, focus or
  z-order change. Default launch is muted in intent; unproven mute stays
  `UNVERIFIED` and is never claimed.
- Attached-engine visibility and audio are outside hand's control:
  disclose the attach plainly; never call an attach headless or muted.
- Headed or visible operation is explicit opt-in only. Prefer a typed
  capability refusal over any visible, audible, or focus-stealing
  workaround.
- No OS clipboard access on the default browser path. The browser backend
  captures, activates, moves, and re-orders no owner window.

## Open questions

- **Context leak:** Obscura destroy fails (`-32601`, measured) and leaks
  until engine exit. Who owns cleanup, and what may the product promise
  meanwhile?
- **Visual flag:** `--allow-file-access` also permits `file://`
  navigation (measured). RESOLVED (Batch 1): owned launches enable it by
  default behind the loopback bind; the launch reply echoes the
  effective posture + source, and either flag re-locks per launch/env.
- **Artifact signature:** not verified on the measured artifact. Is
  publisher signature verification required beyond hash pinning?
- **Download confinement:** incoming CDP `filePath` acceptance showed no
  visible confinement check (`UNVERIFIED`). Prove confinement before any
  certified-tier claim on downloads.
- **Root name:** `RootWebArea.name` is absent on Obscura (measured);
  root-keyed selectors stay unresolved. Carry the limit.
- **Audio mute:** unproven on the attach path; stays `UNVERIFIED` there.

## Evidence index

- Measured parity and limits: [COMPATIBILITY.md](COMPATIBILITY.md)
- Verified capability inventory: [CAPABILITIES.md](CAPABILITIES.md)
- Contract and targets: [SPEC.md](SPEC.md), [PERFORMANCE.md](PERFORMANCE.md)
- 30-task fixture sequence: [BROWSER-TASKS.md](BROWSER-TASKS.md)
- No-steal contract: [ADR-0006](../adr/0006-no-steal-contract.yaml)
- Decision: [ADR-0007](../adr/0007-non-chromium-backend.yaml) ·
  Completed plan: [BACKEND-PLAN.md](BACKEND-PLAN.md)

The ADR owns the decision; this specification owns the behavior. The
completed plan owns neither.


