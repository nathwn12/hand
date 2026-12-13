# Non-Chromium backend: implementation plan (Obscura-first, Chromium preserved)

Status: prerequisites only. This plan authorises no implementation yet.
Decision: adr/0007-non-chromium-backend.yaml (linked, not restated here).
Spec: docs/NONCHROMIUM-BACKEND.md (linked; see precondition P0).
Evidence home: docs/COMPATIBILITY.md, External CDP engines section.
Capability tags used below: measured = observed and cited; vendor claim =
repeated from the vendor and not measured here; UNVERIFIED = do not rely.

Measured baseline (single home, cited not retyped):
- One attach measurement exists: see docs/COMPATIBILITY.md:506-507.
- Working calls in that measurement: docs/COMPATIBILITY.md:509-516.
- Failing or limited calls in that measurement: docs/COMPATIBILITY.md:524-538.
- Vendor performance numbers are vendor claims: docs/COMPATIBILITY.md:539-542.
- Signature state in that measurement: docs/COMPATIBILITY.md:543.
- No other platform is claimed. Windows win64 attach is the only measured case.
- Owned launch of Obscura is implemented and enabled behind a pinned `--host 127.0.0.1` bind preflight before launch (`browser.rs:5182-5203`); a live loopback socket with no window was measured (session `ses_ocd_call_268d5b0b8002eG6Mp3A6uo7NUn`). Mute stays UNVERIFIED and private-IP navigation is blocked; neither is claimed to work. The attach measurement is recorded above.

## 1. Preconditions

All preconditions must hold before any bundling or default flip.
A failed precondition blocks the stage that depends on it. It blocks nothing else.

| ID | Precondition | Evidence required | Blocks |
| --- | --- | --- | --- |
| P0 | Spec link resolves | docs/NONCHROMIUM-BACKEND.md exists in tree | W1-W6 start |
| P1 | Artifact pin exists | Explicit version, repo-computed zip sha256, exact per-file set with sizes and sha256, in an Obscura manifest analog of crates/browser-engine/scripts/chromium-manifest.json | W1, W5 |
| P2 | Licence handling is ready | Apache-2.0 text and NOTICE handling placed in THIRD-PARTY-NOTICES.md (root and npm copies); primary source dated 2026-12-12, raw.githubusercontent.com/h4ckf0r0day/obscura/main/LICENSE | W5 |
| P3 | Context-destroy behaviour is documented | Measured destroy outcome on the target launch mode, not only on attach; typed refusal or leak report names the outcome | W3, any default flip |
| P4 | File-access policy is written | Visual compare rule, opt-in boundary, and refusal text; no silent engine flag | W4 |
| P5 | Measured parity verdict exists | benchmarks/engines/run.mjs report with verdict obscura-eligible, or an explicit not-eligible record | Any default flip |
| P6 | Release route is proved | Release receipt records distribution mode (packaged or provisioned) and measured tarball bytes and sha256; staging includes manifest and notices; dry proof on clean tree | W5, release |

Notes on preconditions:
- P1 hashes must be computed from the real downloaded archive in-repo.
  An upstream checksum page is vendor claim, not a pin. (UNVERIFIED until done.)
- P2: confirm the current THIRD-PARTY-NOTICES.md state in W5.
  At initial authoring it covered only Gladius, Puppet, and Chromium; the missing Obscura entry is now resolved with an Apache-2.0 entry (`## Obscura`). The pinned archive itself is not redistributed by npm/hand: the provisioning script is verify-only (`fetch-obscura.ps1 -VerifyOnly`) and the engine is user-supplied.
- P3: attach destroy failure is measured (docs/COMPATIBILITY.md:524-529).
  Owned-launch destroy behaviour is UNVERIFIED until W3 measures it.
- P4: visual compare measured ok only with --allow-file-access
  (measured: docs/COMPATIBILITY.md:530-533). Without that flag: UNVERIFIED.
- P5: eligibility rule lives in benchmarks/engines/run.mjs:498-525,647-652.
  This plan cites that rule. It does not restate the 25% or 2x thresholds as policy.
- P6: receipt records mode, tarball bytes, and sha256. The checker already
  prints bytes, sha256, and packed files (npm/release.mjs:733-735,750-753).
- Packaged is the target. Provisioned is fallback only on a measured limit breach.

## 2. Workstreams

Each workstream ends green with Chromium still the default.
No workstream flips a default. Only the ADR gates (P1-P6) allow a flip.

### W1 - Artifact integrity and provisioning

Goal: Pin one Obscura artifact and verify it on every reuse, as Chromium is pinned.
Owned files: see Ownership table (W1 rows).
Steps:
1. Download the pinned archive once, outside the product path.
2. Compute zip sha256 and per-file sha256 and sizes from the real files.
3. Record the exact file set in scripts/obscura-manifest.json (analog home:
   crates/browser-engine/scripts/chromium-manifest.json:2-26 shows the shape).
4. Add a fetch/verify script in the shape of fetch-chromium.ps1:
   verify zip and every file, exact set, no extras; refuse on mismatch
   without an explicit force act; cache versioned by sha8.
   (Chromium shape: crates/browser-engine/scripts/fetch-chromium.ps1:8-12,43-49,113-129.)
5. (Done) npm per-file cache verification: `verifyCache` re-hashes every pinned
   file on reuse and refuses a mismatched tree (npm/bin/hand-mcp.js, verifyCache).
   The reuse gap is closed; keep this green.
6. No runtime auto-update. A pin change is a manual, reviewed commit.
   (Chromium today: fetch-chromium.ps1:85-98,226-229,337-356.)
Proof command (to-run, lands with W1):
  pwsh -NoProfile -File crates/browser-engine/scripts/fetch-obscura.ps1 -VerifyOnly
Expected marker: exit 0 and a line naming the pinned version and zip sha256.
Also run: git diff --check (exit 0).

### W2 - Backend lifecycle and selection

Goal: Make backend identity, capability, and ownership explicit and truthful.
Owned files: see Ownership table (W2 rows).
Current seam (measured in code, read in recon):
- GLADIUS_CDP_URL accepts ws/wss/http/https; GLADIUS_BACKEND_CAPS accepts
  render or dom-only; unset means chromium/render (browser.rs:384-449,492-535).
- Attach is not owned, not reaped, never relaunched (browser.rs:1246-1255,
  2356-2377; docs/COMPATIBILITY.md:497-500). Owned-launch Obscura is implemented
  and enabled behind the pinned `--host 127.0.0.1` bind preflight (browser.rs:5182-5203);
  a live loopback socket with no window was measured (session ses_ocd_call_268d5b0b8002eG6Mp3A6uo7NUn).
- Owned Chromium binds loopback with exact port and origin allowlist
  (browser.rs:4860-4881). Parity claim for Obscura launch: UNVERIFIED.
Steps:
1. Name backends in initialize distinctly: owned chromium, owned obscura,
   external-cdp attach. Never label an attach as owned.
2. Refuse or disclose dom-only honestly: pixel tools refuse, never fake pixels.
3. Owned launch binds 127.0.0.1, exact port, origin allowlist; readiness via
   loopback /json/version. No silent --allow-private-network.
4. Attach teardown: detach only; leave the external process running unreaped.
   Owned teardown: reap only the process hand launched, by verified identity.
5. Verify download confinement before relying on it: the incoming CDP
   filePath acceptance at crates/browser-engine/src/download.rs:378-390 shows
   an is_file check with no visible confinement check. State: UNVERIFIED.
   Do not assert a hole. W2 either proves confinement or types a refusal.
6. Presence: default owned-launch argv stays headless and muted (shape: browser.rs:4860-4881); assert no visible window and no foreground/z-order change. Headed launch is explicit opt-in only, never default.
7. Attach disclosure: attach visibility and audio are outside hand's control. Disclose both. Never label an attach headless or muted, and prefer capability refusal over any visible workaround.
Proof command (to-run):
  cargo test --locked -p browser-engine --lib -- --test-threads=1
Expected marker: exit 0; lifecycle and backend-cap tests pass.

### W3 - Context semantics

Goal: Report context teardown truthfully on every backend. Never claim disposal unproved.
Owned files: see Ownership table (W3 rows).
Current state (measured):
- Destroy on the measured attach engine fails -32601 and leaks until engine
  exit; disposeOnDetach cannot be honoured there (docs/COMPATIBILITY.md:524-529).
- Create sends disposeOnDetach:true (crates/browser-engine/src/contexts.rs:3392-3393).
- Disposal is verified after the call: page targets gone plus cookie probe
  must fail to find the context (contexts.rs:3902-3967). Unproved disposal
  keeps the context tracked and says so. That behaviour stays.
- Context isolation is a storage partition, not a crash boundary
  (contexts.rs:4-10,63-67,83-91).
Steps:
1. Keep verify-then-report. A failed destroy returns a typed refusal or a
   leak report naming still-tracked state. Never ok without proof gone.
2. Add a backend-aware test: destroy on Obscura attach reports leak, not success.
3. Measure destroy on owned-launch Obscura if W2 lands owned launch. Until
   then that behaviour stays UNVERIFIED and must be disclosed as such.
4. Document the leak window in docs/CAPABILITIES.md via W6.
Proof command (to-run):
  cargo test --locked -p browser-engine --lib -- --test-threads=1
Expected marker: exit 0; new destroy-report test passes on chromium and
reports leak (not success) on the attach case it simulates.

### W4 - File-access and visual policy

Goal: Keep visual compare honest without silently widening file access.
Owned files: see Ownership table (W4 rows).
Current state (measured in code and docs):
- Visual diff navigates a scratch page by file:// URL (visual.rs:867-874,1107-1113).
- Compare on the measured engine needed --allow-file-access
  (measured: docs/COMPATIBILITY.md:530-533; visual.rs:1156-1160).
- That flag also permits file:// navigation. hand does not request it.
- Baselines are engine-scoped: backend and version are recorded, and a
  cross-engine compare reports a mismatch by design (docs/COMPATIBILITY.md:536-538).
Steps:
1. Without the flag, visual compare returns a typed refusal naming the flag
   requirement. It must not silently add the flag.
2. With an explicit user opt-in, compare proceeds and the reply names the
   flag and the engine. Baselines stay per-engine; no cross-engine compare.
3. RootWebArea.name absence is normalised to "" today
   (measured: docs/COMPATIBILITY.md:534-535). Keep that; selectors keyed on
   the root name must refuse by name, not guess.
4. No OS clipboard access from browser clipboard actions on the default path: prove no OS clipboard read/write, or return a typed refusal. Accept the capability reduction; never fall back to the OS clipboard.
Proof command (to-run):
  cargo test --locked -p browser-engine --lib -- --test-threads=1
Expected marker: exit 0; typed-refusal test for the no-flag path passes.

### W5 - Packaging and release

Goal: Ship nothing unpinned, unsigned-claimed, or licence-incomplete.
Owned files: see Ownership table (W5 rows).
Current state (measured in code):
- npm ships hand.exe and chromium-manifest.json only (npm/package.json:39-47).
- First run downloads and hashes the Chromium zip, extracts, and on reuse
  `verifyCache` re-hashes every pinned file, checks size and exact file set, and
  refuses a mismatched tree (npm/bin/hand-mcp.js, verifyCache, provision path).
  The per-file re-verification gap is closed.
- Release is tag-gated and npm-only (.github/workflows/npm-release.yml).
Steps:
5a. Packaged (target default): stage pinned artifact under versioned npm/obscura/** path; add that path to package.json files; verify exact file set at pack time; record tarball bytes and sha256; measure against documented registry limit before choosing this mode.
5b. Provisioned (fallback): stage npm/obscura-manifest.json; fetch and verify on first use; re-verify on reuse; cache keyed by version and hash prefix; no prompt, no channel.
Both modes: refuse mismatch with nothing written; ship Apache-2.0 text and NOTICE handling in both THIRD-PARTY files; make no signature claim (state: docs/COMPATIBILITY.md:543).
Release workflow must fail if manifest, hashes, notices, mode, or bytes are absent.
"Bundled" may be claimed only in packaged mode. Provisioned is never "bundled".
Proof commands (to-run):
  node npm/release.mjs --check
  node docs-check.mjs --strict
Expected marker: --check prints tarball bytes, sha256, packed list, exit 0 (npm/release.mjs:750-753); docs-check strict exit 0.

### W6 - Evidence and docs

Goal: Keep every capability claim tied to a fresh measured run.
Owned files: see Ownership table (W6 rows).
Current state (measured in code):
- The harness launches chromium and obscura, compares AX count, innerText
  length, screenshot non-blank, and title, and gates eligibility on all
  checks plus speed (benchmarks/engines/run.mjs:30-35,498-525,586,647-652,681-708).
- Its obscura launch currently passes --allow-private-network
  (benchmarks/engines/run.mjs:647-652). That is harness-only test setup.
Steps:
1. Run the harness; record verdict, reps, engine versions, port, and args verbatim.
2. Update docs/COMPATIBILITY.md only with measured rows; tag vendor numbers
   as vendor claims. No parity sentence without a run behind it.
3. Update docs/CAPABILITIES.md: checked only where exercised on this machine.
4. File the harness JSON report path in the run record. Do not edit the report.
5. Presence proof on the real artifact: add a browser_presence_default check to scripts/acceptance/live.mjs. Sample each surface before and after a default launch and run:
   - Visible windows: enumerate with `desktop_observe` mode `windows` and require the same window set, with no new visible window and no taskbar entry.
   - Foreground: sample the foreground window handle (GetForegroundWindow) and require it unchanged.
   - Clipboard: sample a read-only sequence number or content hash and require it unchanged.
   - Audio: record the muted launch argv as intent. If no audio-session enumeration exists, mark audible output UNVERIFIED and forbid a muted claim in release copy; never gate on an unmeasured absence.
   Desktop isolation is proved per release by this run, never claimed from code inspection or backend choice alone.
Proof commands (to-run):
  node benchmarks/engines/run.mjs --reps 10
  node scripts/acceptance/live.mjs --exe target/release/hand.exe
Expected marker: exit 0 and a report path line; verdict line printed verbatim.

## 3. Ownership table

One writer per path. No path appears twice. Paths are repo-relative.
test-suite-0.7.0/ is untracked and excluded via the tracked `.gitignore` entry, and owned by no workstream.

| Path | Workstream | Writer role |
| --- | --- | --- |
| crates/browser-engine/scripts/obscura-manifest.json | W1 | new pin manifest |
| crates/browser-engine/scripts/fetch-obscura.ps1 | W1 | new fetch/verify script |
| npm/bin/hand-mcp.js | W1 | first-run provisioning, reuse re-verify |
| crates/browser-engine/src/browser.rs | W2 | backend lifecycle and selection |
| crates/browser-engine/src/download.rs | W2 | confinement verify only |
| crates/browser-engine/src/contexts.rs | W3 | context semantics |
| tests/browser_contexts.rs | W3 | context tests |
| crates/browser-engine/src/visual.rs | W4 | file-access and visual policy |
| npm/package.json | W5 | packaging file list |
| npm/obscura/** | W5 | packaged artifact tree |
| npm/release.mjs | W5 | release receipt fields |
| npm/stage.mjs | W5 | staging |
| npm/obscura-manifest.json | W5 | staged manifest copy |
| THIRD-PARTY-NOTICES.md | W5 | root notices |
| npm/THIRD-PARTY-NOTICES.md | W5 | shipped notices |
| .github/workflows/npm-release.yml | W5 | release gate |
| docs/COMPATIBILITY.md | W6 | measured evidence update |
| docs/CAPABILITIES.md | W6 | verified/missing update |
| benchmarks/engines/run.mjs | W6 | harness report only |
| scripts/acceptance/live.mjs | W6 | presence proof check only |

Excluded via the tracked `.gitignore` entry: test-suite-0.7.0/ (untracked; never touch).
This plan and adr/0007-non-chromium-backend.yaml are prerequisites.
No W1-W6 workstream owns them; they merge before W1 starts.

## 4. Sequence and merge points

Every stage merges green with Chromium as the default backend.
Rollback at each stage: revert that stage commit; Chromium path is untouched.

| Stage | Lands | Merge gate | Rollback |
| --- | --- | --- | --- |
| S0 | This plan, ADR 0007, spec link resolves (P0) | docs-check report clean | Revert S0 commits |
| S1 | W1 pin manifest + verify script, no product change | -VerifyOnly exit 0 (P1) | Delete new pin files |
| S2 | W2 backend naming/caps/teardown, attach unchanged | browser-engine lib tests exit 0 | Revert W2 commit |
| S3 | W3 context leak report + tests | browser-engine lib tests exit 0 (P3) | Revert W3 commit |
| S4 | W4 visual typed refusal + opt-in boundary | browser-engine lib tests exit 0 (P4) | Revert W4 commit |
| S5 | W5 staging + notices + release gate | docs-check strict exit 0 (P2, P6) | Revert W5; remove staged artifact |
| S6 | W6 harness run + measured doc update | harness exit 0, verdict recorded (P5) | Revert doc update; keep report |

Default flip is not a stage above. It needs P1-P6 all true and a new
decision record or an ADR amendment. S6 alone never flips a default.

## 5. Proof matrix

Run from repo root unless stated. Historical = already sits in a cited file.
To-run = required at the named stage gate; not run by this planning lane.

| Command | Cwd | Expected marker / exit | Artifact | Status |
| --- | --- | --- | --- | --- |
| cargo test --locked -p browser-engine --lib -- --test-threads=1 | repo root | exit 0, tests pass | test output | To-run (S2-S4) |
| cargo test --locked -p hand --test discovery --test no_steal --test skills | repo root | exit 0, tests pass | test output | To-run (S2-S6) |
| node fixtures/run-tasks.mjs --repeat 3 | repo root | exit 0, tasks pass x3 | task report | To-run (S6) |
| node benchmarks/engines/run.mjs --reps 10 | repo root | exit 0, verdict line printed | benchmarks/engines/report JSON | To-run (S6); rule historical at run.mjs:498-525 |
| node benchmarks/perf/run.mjs --exe target/release/hand.exe --reps 10 --json --skip-desktop | repo root | exit 0, JSON emitted | perf JSON | To-run (S6, only if a perf claim is made) |
| node npm/release.mjs --check | repo root | exit 0; prints tarball bytes, sha256, packed files (npm/release.mjs:750-753) | release receipt | To-run (S5) |
| node docs-check.mjs --strict | repo root | exit 0 | checker output | To-run (S5, S6) |
| git diff --check | repo root | exit 0, no output | diff | To-run (every stage) |
| node scripts/acceptance/live.mjs --exe target/release/hand.exe | repo root | exit 0; browser_presence_default pass: unchanged window set and foreground, unchanged clipboard, muted argv recorded; audio UNVERIFIED unless measured | live acceptance output | To-run (S6 presence proof) |
| node docs-check.mjs --report | repo root | exit 0 in report mode | checker output | Historical per recon; re-run at S0 |

Workstream proof map: W1 uses the S1 verify command in section 2.
W2, W3, W4 use the browser-engine lib command. W5 uses release --check and docs-check strict.
W6 uses the harness command. A claim without its command is unverified.

## 6. Safe-default decision

The safe-default decision lives in adr/0007-non-chromium-backend.yaml.
This plan states only its ordering effect: Chromium stays the default
through S0-S6, and no stage above may flip it.
Read the decision there. Do not restate it here.

## 7. Risks and stop conditions

Stop the affected stage when any condition below fires. Chromium stays default.

| Risk | Stop condition | Action |
| --- | --- | --- |
| Unknown artifact hash | Zip or any file hash cannot be computed from the real archive, or mismatches on reuse | Stop W1. Refuse provisioning. Never fall back to latest |
| Unresolved context leak | Destroy cannot be proved gone and no typed leak report exists | Stop W3 and any default flip. Keep contexts tracked |
| Visual flag requirement | Compare needs --allow-file-access and no opt-in boundary exists | Stop W4. Typed refusal only; never enable silently |
| Platform gap | Target platform was not measured (only win64 attach is measured) | Stop claims for that platform. Mark UNVERIFIED |
| npm per-file cache verification | Closed: `verifyCache` re-hashes every pinned file on reuse (`npm/bin/hand-mcp.js`) | Keep green; re-open only if per-file verification regresses |
| Signature absence | Artifact signature is not verified (measured state, COMPATIBILITY.md:543) | Never claim signing. Release notes must not imply it |
| Spec link missing | docs/NONCHROMIUM-BACKEND.md absent at S0 | Stop hard. Resolve P0 before W1 |
| Download confinement UNVERIFIED | download.rs:378-390 path cannot be proved confined | Stop W2 sign-off on downloads. Prove or refuse typed |
| Registry tarball limit unmeasured | Byte count or documented limit not recorded | Do not choose packaged mode. Fall back to provisioned and say so |
| Presence breach on default path | New visible window, audible output, focus/z-order change, or OS clipboard access observed | Stop the stage. Fall back to typed refusal, never to visibility |

Harness note: the harness passes --allow-private-network to obscura
(benchmarks/engines/run.mjs:647-652). That flag is test-only setup.
The product must not enable it silently. Same for --allow-file-access (W4).
