# Hand product vision and requirements ledger

Status: owner intent recorded for later work. This is neither a specification nor a decision record and it authorizes no implementation. `docs/SPEC.md` remains the contract, `docs/CAPABILITIES.md` the verified/missing inventory and `CHANGELOG.md` the release record. Facts already owned by those files are cited, not restated.

Recorded: 2026-12-04. Sources: the owner request in this session and the clarifying owner message delivered by peer handoff (full personal desktop/computer-use assistant scope; consent and clipboard preservation; explicit implemented/gap split; no unrestricted-autonomy claim). This repository has no GitHub issues and no existing backlog file, so this document is the ledger home.

## Classification

- **Implemented (verified)** — present in the current catalog and receipted in `docs/CAPABILITIES.md` or `CHANGELOG.md`. Every such claim here carries a citation.
- **Requested gap** — the owner asks for it; no tool, receipt or decision record in this tree covers it.
- **Unverified hypothesis** — plausible but not measured or exercised on the owner's host. Stays labelled until a command or receipt proves it.
- **External verification** — a blocker owned by a third party (for example a CAPTCHA). Not a Hand defect and not something Hand may bypass.

## Owner vision

### V1 — Near-real-time action → look → action → look

The owner wants a tight loop: act, look at the result locally with few tokens, then act again, escalating to a larger model only when local evidence is insufficient.

- Implemented (verified): the inspect/act/verify primitives exist — `browser_observe` (`@eN`, optional `boxes`), `browser_act` eval/click/type, `browser_observe` assert mode, `browser_shot` baselines, `desktop_observe`, `desktop_observe` ocr mode, `desktop_act` with `verify`, `desktop_shot` screenshot/diff (README "Browser"/"Desktop"; `docs/CAPABILITIES.md` "Verified"). Also receipted: browser pixel-fallback point click (main frame only), desktop click `verify:true` pixel evidence, `content_trust` labelling on snapshot/element/OCR replies, and OCR word centres in client pixels when an OCR language pack exists (`docs/CAPABILITIES.md`).
- Requested gap: orchestrating those primitives into a low-token local verification step plus an explicit model-escalation handoff. No tool or receipt defines "low-token" (wire bytes are not tokens) or the escalation trigger; the loop budget is a bench-harness parameter, not a SPEC gate. Low-token measurement and the escalation handoff stay open.
- Unverified hypothesis: that the loop is fast enough for routine use end to end. Per-operation timings live in `docs/PERFORMANCE.md`; the browser act-observe loop is now measured there (2026-12-16 bench-harness receipt, browser-only, no desktop loop measured), which narrows but does not settle this hypothesis.

### V2 — Background planning, queued actions, checkpoints, pause for human verification, resume

The owner wants long workflows to plan in the background, queue actions, checkpoint progress, pause so a human can verify, and resume.

- Implemented (verified): `browser_act` run is an ordered batch with per-step verdicts and `continueOnError`; cancellation and bounded work are receipted (`docs/CAPABILITIES.md`). Neither is a plan, queue, checkpoint or pause/resume control. Guard: bench drivers (including the perf act-observe loop) are not the state machine.
- Requested gap: a plan/queue/checkpoint/pause/resume state machine and its wire contract. Durable checkpoints conflict with the stated "no durable action journal" decision in `docs/SPEC.md`, so that needs a decision record before code.
- Unverified hypothesis: that a resumed flow can safely re-validate every target. The "validate target before every action" rule in `docs/SPEC.md` already applies to batches.

### V3 — Opt-in guarded clipboard for text, images and files

The owner wants guarded, opt-in copy/cut/paste logic and clipboard storage for text, images and files, with clipboard preservation and user consent.

- Implemented (verified): text only. `browser_act` clipboard reads and writes through the page's `navigator.clipboard` and requires `allow_clipboard:true` to write; `desktop_act` `clipboard_get`/`clipboard_set` handle `CF_UNICODETEXT` under the same opt-in, with `restore_clipboard:true` restoring prior text (`docs/CAPABILITIES.md`, "Desktop opt-ins and clipboard" and "Missing or unverified"). The no-steal contract is `adr/0006-no-steal-contract.yaml`.
- Requested gap: image and file clipboard formats, a store spanning those types, copy/cut/paste verbs, and a consent/preservation policy broader than restoring previous text.
- Unverified hypothesis: that any non-text clipboard format can be carried without disturbing the owner's clipboard; the current guarantee is text restore only.

### V4 — Fast desktop interaction

The owner wants fast desktop interaction as part of the loop, not as a standalone adjective.

- Implemented (verified): posted delivery is the default; real-keyboard opt-in is governed by `adr/0002-real-keyboard-input-is-opt-in.yaml`; capture and perception contracts by `adr/0004-capture-frame-and-dpi-are-stated.yaml` and `adr/0005-perception-is-measured-framed-and-background-safe.yaml`; measured per-operation numbers in `docs/PERFORMANCE.md` and `docs/CAPABILITIES.md`. Guard: the measured bench loop is browser-only; no desktop loop latency is claimed from it.
- Requested gap: a latency budget for the whole observe→act→observe desktop loop, stated as a gate and measured on the owner's host, rather than a number attached to one call.
- Unverified hypothesis: that "fast" in the owner's sense is already achieved by the per-call numbers. `docs/CAPABILITIES.md` reports desktop enumeration as slower than its baseline.

### V5 — Personal computer-use assistant scope

The owner describes the goal as a full personal desktop/computer-use assistant: writing and typing, copy/cut/paste logic, clipboard storage of text/images/files, OCR, image storage, visual discovery, and figuring unfamiliar workflows out.

- Implemented (verified): typing/writing primitives (`browser_act` type, `desktop_act` type/key), text OCR (`desktop_observe` ocr mode), visual inspection (`desktop_observe`, screenshots, `browser_observe` audit mode), and evidence-based verification (`browser_observe` assert mode, pixel `verify`), all receipted in `docs/CAPABILITIES.md`.
- Requested gap: image storage as a first-class artifact, copy/cut/paste logic, and a discovery layer that works out an unfamiliar workflow instead of requiring the caller to name every target.
- Unverified hypothesis: that an unfamiliar workflow can be discovered reliably from UIA/OCR/pixels alone. `docs/SPEC.md` denies universal application compatibility; canvas, elevated and secure-desktop cases are typed blockers there.

### V6 — Safety, consent and privacy invariants

The owner restates safe local observe→act→verify, user consent, clipboard preservation and privacy, and explicitly does not claim unrestricted autonomy.

- Implemented (verified): non-steal default and opt-ins, typed errors and refusals, cancellation/budget honesty, capture privacy masks and no-upload-by-default (`docs/SPEC.md`, `adr/0006-no-steal-contract.yaml`).
- Requested gap: a general consent gate and a preservation policy spanning clipboard images/files and stored images, not just text restore.
- Boundary: this vision does not authorize autonomous action without a caller's explicit target and opt-in. `docs/SPEC.md` (core contract and safety sections) remains the authority.

## Boundary — CAPTCHA and other external verification

CAPTCHA and equivalent third-party challenges are external verification, not Hand defects. `docs/SPEC.md` states that named challenges, access controls, permissions and user-confirmation steps are not bypassed: Hand returns the blocker and must not claim success. Record such an encounter as `status: external`, never as a Hand `fail` and never as a target for automation.

## Friction ledger

Every row needs all four of action / expected / actual / workaround, plus `status` and `source`. `actual` values below are quoted from their cited source; this file records no new measurement.

| ID | Action (exact) | Expected | Actual | Workaround | Status | Source |
| --- | --- | --- | --- | --- | --- | --- |
| FR-01 | Agent calls `browser_act` goto to a CAPTCHA-gated page, then `browser_observe` | Workflow continues to the target content | Named challenge blocks; Hand returns the blocker rather than bypassing it | Human completes the challenge in their own session; agent resumes against its owned context | external | `docs/SPEC.md`, safety section |
| FR-02 | `desktop_text` against a canvas window on this host | Recognized words with client/screen rects and timings | Typed refusal: no OCR language pack | Install a Windows OCR language pack, then rerun `desktop_text` | unverified | `CHANGELOG.md` 0.6.1 Known limits |
| FR-03 | `desktop_screenshot` on one hwnd twice at `scale:1` | Identical frame both times | 746x593 then 762x632 | Reuse probe with full-pixel signature inside 2000 ms; any doubt takes the slow path | fixed in 0.6.1 | `CHANGELOG.md` 0.6.1 Changed |
| FR-04 | `desktop_act` type into the owned fixture | Characters land in the target app | Fixture swallows characters; only `changed:0`/`bbox:null` exercised | Exercise a real target app with opt-in real keyboard and its `verify` pixel diff | unverified | `CHANGELOG.md` 0.6.1 Known limits |
| FR-05 | Focus-change half of the ten-second lock test via `SetForegroundWindow` | Lock survives a foreground change | `SetForegroundWindow` returned 0 in that session | Run under `HAND_LIVE_DESKTOP=1` on a session with a foreground holder | unverified | `CHANGELOG.md` 0.6.1 Known limits |
| FR-06 | `node fixtures/run-tasks.mjs` before row B3 landed | Task t13 passes | `PEND` naming `browser_network(action=mock)`; exit 0 | Capability check names the absent tool; the same `fixtures/tasks.json` cells run once the engine lane lands it | fixed | `docs/BROWSER-TASKS.md` |

### Owner-reported friction awaiting exact reproduction

The owner reported these pain points without the four fields above. They stay here as open ledger rows, not as claims about current behavior:

| ID | Reported pain | Action | Expected | Actual | Workaround |
| --- | --- | --- | --- | --- | --- |
| OR-01 | Loop is not near-real-time and costs too many tokens | not supplied | low-token local verification with escalation | not supplied | not recorded |
| OR-02 | No background plan, queue, checkpoint or pause/resume | not supplied | long workflow can pause for a human and resume | not supplied | not recorded |
| OR-03 | Clipboard limited to guarded text | not supplied | opt-in copy/cut/paste of text, images and files | not supplied | not recorded |
| OR-04 | Unfamiliar workflows need too much caller guidance | not supplied | assistant discovers the workflow visually | not supplied | not recorded |

No implementation, dependency, release or publish action follows from this ledger. Each gap needs its own spec and decision record under the repository's change-control order before code.
