# Non-Chromium browser backend — product specification

Status: prerequisite specification for a non-Chromium browser backend. The backend is Obscura-first; Chromium compatibility stays preserved.
This document states product requirements only. The decision lives in the ADR; the work breakdown lives in the plan.
See the evidence index for both homes.

Capability tags used throughout:

- `measured` — observed on the recorded artifact, cited to `docs/COMPATIBILITY.md`.
- `vendor claim` — stated by the vendor, cited, never treated as a receipt.
- `UNVERIFIED` — not observed; no product claim may rely on it.

## 1. Status and scope

Windows v1 ships an owned Chromium default, an owned Obscura launch, and an explicit external-attach route.
Obscura owned launch is implemented and enabled behind a pinned `--host 127.0.0.1` bind preflight before launch (`crates/browser-engine/src/browser.rs`, `obscura_launch_preflight`, browser.rs:5182-5203). The launch was measured opening a live loopback socket with no window (measured, session `ses_ocd_call_268d5b0b8002eG6Mp3A6uo7NUn`). Private-IP navigation is blocked and mute is UNVERIFIED; neither is claimed to work.
Chromium stays the default; Obscura becomes default only after every gate in section 6 passes.

In scope for Windows v1: the owned Chromium default, the owned Obscura launch, the explicit external-attach route, honoured `render`/`dom-only` caps, tagged Obscura claims, and the binding presence limits in section 7.1.

Explicitly out of scope for Windows v1:

- Every platform other than win64. Those platforms are UNVERIFIED.
- CLI redesign.
- Tool renames or a merged browser/desktop tool surface.
- Desktop backend changes caused by a browser backend choice.
- Any silent enablement of `--allow-file-access` or `--allow-private-network`.
- Visible/headed or audible operation by default; explicit opt-in only (section 7.1).

Supersedes the earlier opt-in-only scope: owned Obscura launch is no longer out of scope; it is implemented and enabled under the bind preflight stated above (section 1). Its mute stays UNVERIFIED and private-IP navigation blocked; see section 1.

## 2. Platform and license

Platform: win64 is the only measured platform. The measured Obscura case used the Windows archive over loopback attach with a `data:` fixture (measured, `docs/COMPATIBILITY.md`, "External CDP engines"). Every other platform is UNVERIFIED and must not be claimed.

License: the vendor `LICENSE` file is the Apache License 2.0 (primary
source (LICENSE file), fetched 2026-12-12 from
`raw.githubusercontent.com/h4ckf0r0day/obscura/main/LICENSE`).

Redistribution requirements:

- Ship the full Apache-2.0 license text with every redistribution.
- Preserve vendor NOTICE content only if the artifact contains a NOTICE file.
- State every material modification to the vendor artifact plainly.
- Add an Obscura entry to `THIRD-PARTY-NOTICES.md` before redistribution.
- Refuse release while the Obscura notices entry is absent.

At initial authoring `THIRD-PARTY-NOTICES.md` lacked an Obscura entry, which blocked redistribution at that time; the gap is now resolved and the file carries an Obscura Apache-2.0 entry (`## Obscura`). The pinned archive itself is not redistributed by npm/hand: the provisioning script is verify-only (`fetch-obscura.ps1 -VerifyOnly`) and the engine is user-supplied.

Signature state: the measured artifact signature was not verified (measured, `docs/COMPATIBILITY.md`, "External CDP engines"). Hash pinning in section 5.1 is therefore mandatory, and signature verification stays an open question in section 8.


### 2.1 Distribution and zero-friction contract

Two distribution modes are permitted:

- Packaged: the pinned artifact ships inside the published npm tarball.
- Provisioned: hand fetches the pinned artifact on first use.

Both modes must satisfy every control:

- Pin the exact artifact before any packing or fetch.
- Verify the archive hash before extraction.
- Verify per-file hashes and the exact extracted file set.
- Refuse any mismatch; write nothing on refusal.
- Never prompt the user during provisioning.
- Never resolve a channel or latest endpoint.

Claim and fallback rules:

- Claim "bundled" only for the packaged mode.
- State in provisioned mode that first use needs network access.
- Target the packaged mode by default.
- Fall back to provisioned mode only on measured limit excess.
- Or fall back when the exact packed file list is unprovable.
- Record measured tarball bytes and the documented registry package limit first.

Acceptance:

- On a clean machine, start Obscura with no manual step.
- Run packaged mode offline after install.
- Fetch exactly once in provisioned mode; reuse the cache after that.

Precedent, stated exactly: `README.md` says the first `mcp` start downloads
and verifies Chrome for Testing. `npm/package.json` (`files`) lists `hand.exe`
plus `chromium-manifest.json`; it ships no browser binary today. Packaged mode
claims no current precedent. Provisioned mode follows that first-start pattern.

## 3. Backend model

Four backend facts exist today and this specification preserves them:

| Mode | Selection | Ownership | `initialize` label |
| --- | --- | --- | --- |
| Owned Chromium | Default; no override set | hand launches, owns, reaps | `chromium` |
| Owned Obscura | `GLADIUS_OBSCURA_EXE` or `GLADIUS_OBSCURA_CACHE` set (explicit opt-in); guarded by the pinned `--host 127.0.0.1` bind preflight (`obscura_launch_preflight`, browser.rs:5182-5203) | hand launches, owns, reaps; no profile to sweep | `obscura` |
| External attach | `GLADIUS_CDP_URL` set explicitly | Not owned, not reaped, never relaunched | `external-cdp` plus `cdpUrl` |
| Capability caps | `GLADIUS_BACKEND_CAPS` set explicitly | Independent of mode | `render` or `dom-only` |

Environment contract:

- `GLADIUS_CDP_URL` accepts `ws://`, `wss://`, `http://`, or `https://`
  endpoints only (`crates/browser-engine/src/browser.rs`, `resolve_ws_url`).
- `http://` and `https://` attach resolves `/json/version` first.
- `GLADIUS_BACKEND_CAPS` accepts only `render` or `dom-only` (case-insensitive, surrounding whitespace ignored).
- Unset or blank `GLADIUS_BACKEND_CAPS` means `render`.
- Unset `GLADIUS_CDP_URL` means the owned Chromium launch.

Model rules:

- Treat every env override as explicit user configuration, never ambient state.
- Disclose backend, caps, and any attach URL in `initialize`.
- Refuse unknown caps values with a typed error on the tool path.
- Report `invalid` caps in the cold handshake only; never guess a fallback.
- Refuse pixel tools under `dom-only`; never fake an image (`BackendCaps`).
- Never relaunch an attached engine; return a typed engine-dead refusal.
- Leave the external engine running on detach; hand does not reap it (measured contract, `docs/COMPATIBILITY.md`, "External CDP engines").

## 4. Capability tiers and parity rule

Parity evidence lives in `docs/COMPATIBILITY.md` and is not duplicated here.
That file is the single home for measured Obscura results.
This section states only how evidence maps to tiers.

| Tier | Entry condition | Product behaviour |
| --- | --- | --- |
| Certified | Measured working and section 6 gates pass | Claimable; eligible for default |
| Opt-in | Measured partial, or gates still open | Usable only by explicit selection |
| Refused | Measured failing, or unmeasured | Typed refusal; never silent degradation |

Tier rules:

- Drive every tier assignment from measured evidence only.
- Treat a vendor domain list as no evidence of support (measured lesson,
  `docs/COMPATIBILITY.md`, "External CDP engines").
- Never state unmeasured parity between engines.
- Never degrade silently, and never fake results, for a refused capability.
- Name the missing capability in every refusal.

Tier input mapping, citing only `docs/COMPATIBILITY.md` ("External CDP engines"):

- Surfaces recorded working there: certified candidate, pending every section 6 gate.
- Context destroy recorded failing there: refused/opt-in per the leak rule in section 5.6.
- Everything else: UNVERIFIED until measured and recorded there.

## 5. Threat model

Each subsection states required controls and one proof method.

### 5.1 Artifact integrity and provenance

Controls:

- Pin the exact artifact name, version, byte size, and SHA-256.
- Verify the archive hash before extraction.
- Verify the exact extracted file set, with no extras and none missing.
- Verify every extracted file against its pinned hash and size.
- Refuse on any mismatch; write nothing on refusal.
- Require an explicit force flag to discard a failed cache.
- Record signature status honestly: checked, or not checked.

The Chromium chain is the model: pin, archive hash, per-file hashes, exact set, refusal without force, cache keyed by version and hash prefix (`crates/browser-engine/scripts/fetch-chromium.ps1`, `crates/browser-engine/scripts/chromium-manifest.json`).

Proof method: clean-cache provisioning logs hashes matching the pin; one corrupted byte must refuse, write nothing, exit nonzero.

### 5.2 Provisioning and updates

Controls:

- Provide no runtime auto-update path.
- Download pinned artifacts only; never a channel name.
- Resolve a channel to an exact version before any download.
- Let only a named, owner-approved change rewrite a pin.
- Rewrite manifest, script constants, and runtime pins in lockstep.
- Validate lockstep in the same pass; fail closed on drift.

Manual `-Check` and `-Update` flows are operator actions, not product runtime paths (`crates/browser-engine/scripts/fetch-chromium.ps1`).

Proof method: two launches cause no fetch and no pin change; one drifted pin fails validation, writing nothing.

### 5.3 Permissions and process model

Controls:

- Run every engine without elevation.
- Pass no ambient credentials to any engine process.
- Create no profile for an attached engine.
- Sweep only profiles hand itself created.
- Retry owned-profile sweep within a bounded budget on close.
- Report sweep failure; never discard it silently.
- Never sweep, kill, or reap an attached engine or its profile.

Owned launch creates a private profile and sweeps it on close (`crates/browser-engine/src/browser.rs`, `sweep_profile_dir`).
Attach creates no profile and sweeps nothing (`crates/browser-engine/src/browser.rs`, attach path).

Proof method: close an owned session; the profile directory is gone. Run an attached session; confirm no profile was created or swept.

### 5.4 Loopback and remote attach

Controls:

- Bind the owned engine to loopback only.
- Pin the owned debugging port exactly; allow no drift.
- Allowlist only the owned loopback origin.
- Reject non-loopback owned WebSocket endpoints.
- Reject owned endpoints on any port except the owned port.
- Poll readiness on loopback `/json/version` only.
- Treat the attach URL as user-supplied configuration.
- Disclose the attach URL verbatim in `initialize`.
- Require `wss://` for any non-loopback attach the product brokers.
- Never downgrade `wss://` to plaintext silently.

Owned launch already pins port and `remote-allow-origins` to loopback, and rejects non-loopback owned endpoints (`crates/browser-engine/src/browser.rs`, `chromium_argv`, `confine_owned_ws_uri`).

Proof method: inspect the owned argv and the `initialize` payload. Show loopback bind, exact port, exact origin, and disclosed attach URL.

### 5.5 Downloads and file access

Controls:

- Require an absolute destination directory; create it if absent.
- Set CDP download behaviour to allow with that exact path.
- Restore the engine default download behaviour after every download.
- Reject filenames containing separators, NUL, `.` , or `..`.
- Enforce the MIME allowlist on every delivered file.
- Enforce `maxBytes` on every delivered file.
- Delete partial files and `.crdownload` remnants on failure paths.
- Never enable `--allow-file-access` implicitly, for any tool.
- Treat visual compare baselines as engine-scoped only.

Current download behaviour implements these controls in `crates/browser-engine/src/download.rs` (absolute dir, filename rules, MIME allowlist, size cap, partial cleanup, default restored).

Measured boundary: visual compare needs `--allow-file-access`, which also permits `file://` navigation, so hand does not request it (measured, `docs/COMPATIBILITY.md`). Cross-engine compare must report a mismatch.

UNVERIFIED gap: an incoming CDP `filePath` is accepted when it is a file, with no visible confinement check (`crates/browser-engine/src/download.rs`). Do not assert a hole. Require confinement proof before certified tier.

Proof method: run download refusal cases for relative dir, bad filename,
bad MIME, and oversize. Confirm partials are gone and refusals are typed.

### 5.6 Context isolation and leak disclosure

Controls:

- Treat a context as a storage partition only.
- Never claim a context is a crash boundary.
- Verify disposal before claiming disposal.
- Prove no page target still carries the disposed context id.
- Prove the cookie probe refuses the disposed context id.
- Report a failed destroy as still tracked, never as disposed.
- Report a leaked context plainly until the engine exits.

A context partitions cookies and storage inside one browser process; it is not process isolation (`crates/browser-engine/src/contexts.rs`). Disposal verification already requires both probes above (`crates/browser-engine/src/contexts.rs`, `dispose_verified`).
`disposeOnDetach: true` is requested at create (`crates/browser-engine/src/contexts.rs`, `create_browser_context`).

Measured limit: Obscura destroy fails, leaks until engine exit, and cannot
honour `disposeOnDetach` (measured, `docs/COMPATIBILITY.md`). Report it.

Proof method: destroy a context on each backend. Chromium passes both probes. Obscura returns a still-tracked result naming the leak.

### 5.7 Supply-chain fallback

Controls:

- Verify every prebuilt artifact against its pin before use.
- Or build from source and hash the build output.
- Record provenance: source, hash, builder, and date.
- Refuse any artifact that cannot be verified.
- Never fetch from a "latest" or channel endpoint.
- Never substitute a fallback artifact silently.

Proof method: repeat the public install route on a clean machine. Show the fetched artifact hash matching the pin, or a source build whose output hash is pinned before first use.

## 6. Measurable acceptance

### 6.1 Browser gates

Engine harness (`node benchmarks/engines/run.mjs`) compares Chromium and Obscura per URL: AX node count and `innerText` length within 25%, screenshot non-blank on every repetition, equal page title, and navigate-plus-AX speed at least 2x (`benchmarks/engines/run.mjs`, `within25`, `compare`, `VERDICT` lines). `obscura-eligible` requires every check passing on every URL, with both engines producing measurements.

The harness launches Obscura with `--allow-private-network`
(`benchmarks/engines/run.mjs`, engine definitions). That flag is a
harness-only, explicit choice. The product must never enable it implicitly.

Fixture gate: run the 30-task sequence (`docs/BROWSER-TASKS.md`) on the selected backend. Promotion requires `pass=30 pending=0 fail=0`. A pending line names a missing capability; it is never a pass. Any pending or failed task keeps the backend at opt-in tier.

### 6.2 Desktop gates

- Keep desktop behaviour identical under every browser backend choice.
- Keep the no-steal suite green (`adr/0006-no-steal-contract.yaml`).
- Prove a browser crash never retargets a desktop tool.
- Prove a browser disconnect never retargets a desktop tool.
- Report in-flight browser requests as outcome unknown after disconnect.
- Never fabricate a result for an interrupted request.
- Prove on the real running artifact: unchanged visible-window set, unchanged foreground handle, and unchanged clipboard sequence or hash on the default path.
- Prove audible output absent only where an audio-session measurement exists. Otherwise record mute intent in argv and mark audible output UNVERIFIED; never claim muted without that measurement.
- Prove the attached case discloses visibility as outside hand control; never claim headless or muted for an attach.
- Record the proof command and observed result; absence of a window is evidence, not an assumption.

### 6.3 Performance gates

Reuse the protocol in `docs/SPEC.md` (performance targets section): at least 100 measured requests after at least 10 warmups, reporting median, p95, and max, with failures counted in the full set. Calculate p95 over all attempts; never omit failures as samples.

Add launch metrics by the launch-bench method in `docs/PERFORMANCE.md` (`benchmarks/perf/launch-bench.mjs`, reps=10): launch-to-ready time and peak RSS, each as a median across reps. Poll readiness from spawn; sample the process tree during the poll; peak RSS is the largest sample.

Receipt rules:

- Publish backend name and version with every receipt.
- Publish caps with every receipt.
- Refuse default promotion for a slow or failing backend.
- Treat vendor performance numbers as claims, never receipts.

### 6.4 Release gates

- Exercise the public install route end to end before release.
- Show backend and caps in `initialize` on the installed route.
- Show a clean-machine first run provisioning the pinned artifact.
- Confirm the npm per-file cache verification below stays green at release.

npm reuse: the first run downloads and hashes the zip; on reuse `verifyCache` re-hashes every pinned file, checks size and exact file set, and refuses a mismatch tree (`npm/bin/hand-mcp.js`, `verifyCache`, provision path; shipped files in `npm/package.json`). The per-file re-verification gap is closed; no open gap is asserted here.

## 7. Safe default and opt-in contract

- Keep owned Chromium as the default until every section 6 gate passes.
- Allow zero silent fallback between backends.
- Label external attach plainly as `external-cdp` in `initialize`.
- Disclose the user-supplied attach URL in `initialize`.
- Disclose caps as `render` or `dom-only` in `initialize`.
- Refuse typed, naming the cause, when Obscura is absent.
- Refuse typed, naming the cause, when the artifact is unverified.
- Hold a parity-failing backend at opt-in tier; never promote it.
- Never attach, download, or substitute an engine silently.
- Never relaunch an attached engine after disconnect; refuse typed.

### 7.1 Presence and visibility (binding)

- Default launch is headless: no visible window, taskbar entry, focus change, or z-order change.
- Default launch is muted: no audible output. Unproven mute stays UNVERIFIED; never claim muted.
- Treat attached-engine visibility and audio as outside hand control. Disclose the attach plainly in `initialize`; never call an attach headless or muted.
- Headed or visible operation is explicit opt-in only. Never launch headed implicitly or spawn a visible engine silently.
- Prefer a typed capability refusal over a visible, audible, or focus-stealing workaround. Accept capability reduction; never accept silent presence.
- Touch no OS clipboard on the default path. Prove browser clipboard actions leave the owner clipboard untouched, or refuse them.
- Capture, activate, move, or re-order no owner window from the browser backend.
- Desktop isolation is proved per release; it is never inherited from the code path or another engine.

## 8. Non-goals and open questions

Non-goals:

- No non-win64 platform claim in Windows v1.
- No CLI redesign.
- No tool renames.
- No desktop change driven by browser backend choice.
- Visible/headed or audible operation by default; explicit opt-in only (section 7.1).

Open questions:

- Context leak: Obscura destroy fails (`-32601`, measured) and leaks until engine exit. Who owns cleanup? What may the product promise meanwhile?
- Visual flag: `--allow-file-access` also permits `file://` navigation (measured). Who may enable it? How is consent disclosed per session?
- npm per-file cache verification (closed): `verifyCache` re-hashes every pinned file on reuse (`npm/bin/hand-mcp.js`); no risk acceptance needed.
- Artifact signature: not verified on the measured artifact (measured). Is publisher signature verification required beyond hash pinning?
- Download confinement: CDP `filePath` acceptance shows no visible confinement check (UNVERIFIED, section 5.5). Prove confinement.
- Root name: `RootWebArea.name` absent on Obscura, normalised to empty (measured). Root-keyed selectors stay unresolved; carry that limit.
- Audio mute: can mute be proven on the attach path? Until proven, muted stays UNVERIFIED for attached engines (section 7.1).

## 9. Evidence index

- Measured parity and limits: [docs/COMPATIBILITY.md](COMPATIBILITY.md)
- Verified capability inventory: [docs/CAPABILITIES.md](CAPABILITIES.md)
- Protocol and targets: [docs/SPEC.md](SPEC.md)
- Launch method and receipts: [docs/PERFORMANCE.md](PERFORMANCE.md)
- 30-task fixture sequence: [docs/BROWSER-TASKS.md](BROWSER-TASKS.md)
- No-steal contract: [adr/0006-no-steal-contract.yaml](../adr/0006-no-steal-contract.yaml)
- Decision home: [adr/0007-non-chromium-backend.yaml](../adr/0007-non-chromium-backend.yaml)
- Plan home: [docs/BACKEND-PLAN.md](BACKEND-PLAN.md)

The ADR owns the decision. The plan owns sequence and lane ownership.
This specification owns neither.
