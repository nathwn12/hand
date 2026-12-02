# Hidden checkpoint sequence — latency baseline (measured)

Scope: the additive `checkpoints` option on `desktop_do` with
`desktop:"hidden"` and a disposable Rust fixture. This document reports only
numbers actually observed; every unmeasured phase is named at the end.

## Method

- Entry point: a SEPARATE candidate `hand` process over stdio MCP
  (`baseline/scripts/lib/mcp-stdio.mjs`), never the managed/live service.
- Candidate: `target/debug/hand.exe` built in worktree
  `.worktrees/harden-seq`; the client saw **45 tools** from `tools/list`
  (no new public tool).
- Fixture: `tests/desktop_fixture/fixture_app.rs`, compiled with `rustc`
  at test time, launched on the engine's private desktop. It writes its own
  journal from its own window procedure; the C# benchmark fixture is
  fixed-content and was not used for a content-change claim.
- Actions per trial: posted `type "alpha"`, posted click at the fixture's
  BUTTON centre, posted `type "beta"`; checkpoints requested after each
  action. No cursor/foreground/clipboard opt-in, no SendInput.
- Clock: server-side `std::time::Instant` for `launch_ms`, per-action
  `ms`, `observe_ms`, `readback_ms` and `teardown_ms`; client-side
  `process.hrtime.bigint()` in the stdio client for end-to-end elapsed.
- N = 3 candidate-process trials in
  `C:/Users/nathan/AppData/Local/Temp/opencode/hand-desktop-hardening/candidate-transcript.txt`.
  The full gate transcript is `.../green.txt`.

## Measured phases (N = 3, ms)

| Phase | min | median | max | Source field |
| --- | ---: | ---: | ---: | --- |
| Launch (CreateDesktop through window resolve) | 4084.945 | 4087.865 | 4088.784 | `launch_ms` |
| Act (sum of the three posted actions) | 0.3777 | 0.5333 | 0.5654 | `act_ms[].ms` |
| Observe, per checkpoint (capture + PNG encode) | 33.069 | 36.283 | 48.142 | `checkpoints[].observe_ms` |
| Semantic read-back, per checkpoint (fixture control text) | 0.117 | 0.162 | 0.504 | `checkpoints[].readback_ms` |
| Teardown (close + reap + desktop proof) | 43.464 | 46.626 | 51.093 | `teardown_ms` |
| `do.total_ms` (sampled BEFORE capture/teardown) | 4207.741 | 4212.31 | 4213.879 | `total_ms` |

Checkpoint identity in all three trials: `step-typed` → readback
`alpha\nstatus=idle`, `step-toggled` → `alpha\nstatus=on`,
`step-final` → `alphabeta\nstatus=on`; capture 420x320, print flag 2,
PNG bytes 1666 / 1782 / 1841; measured changed pixels against the previous
checkpoint 0 / 169 / 111.

A separate gate trial (`cargo test --locked -p hand --test hidden_sequence --
--nocapture`, output in
`C:/Users/nathan/AppData/Local/Temp/opencode/hand-desktop-hardening/green.txt`)
reported client elapsed 5264 ms, launch 4084.96 ms and teardown 47.676 ms
(`green.txt:156`), observe 40.016 / 41.091 / 33.535 ms and read-back
0.137 / 0.13 / 0.3 ms (`green.txt:157-159`), and `test result: ok. 7 passed;
0 failed` (`green.txt:163`). Those lines carry no surface-verdict fields; no
`ok`, `noSteal`, foreground/cursor/clipboard or teardown-proof claim is made
for this trial.

## Residuals — NOT measured phases

- The trials report `total_ms`, per-checkpoint capture fields and
  `teardown_ms` separately; no single field in the transcript is an
  end-to-end figure.
- Client hrtime minus `total_ms` is a **post-total residual** (capture,
  teardown, PNG assembly and transport together). Its sub-phases are not
  separated here.
- `total_ms` minus the sum of `act_ms[].ms` is a **setup residual** (target lock + launch + window polling). The transcript prints no settle field, so any settle delay is folded into it; the result is derived, not a direct measurement of any one of those steps.
- The transcript prints one `observe_ms` per checkpoint; capture and
  encoding are not split in it.

## Surface truth and leak evidence

- All three trials in `candidate-transcript.txt` are CLEAN: `ok:true`,
  `code:null`, `noSteal:true` on every checkpoint, foreground/cursor/clipboard
  all unchanged and 0 SendInput calls. No physical delta was measured in them.
- The real `no_steal_violation` denials are gate cases, not transcript trials.
  `SEQ_DENIED` at `green.txt:155` and `seq-run.txt:12` reports a physical
  foreground and cursor delta: `foregroundUnchanged:false`,
  `cursorUnchanged:false`, `clipboardUnchanged:true`, `sendinput_calls:0`,
  `teardown_proven:true`. `SEQ_DEADLINE` at `green.txt:149` and
  `seq-run.txt:6` reports only `code:no_steal_violation` with
  `teardown_proven:true`; no surface object is printed there, so no measured
  delta is claimed for those two.
- `no_steal_violation` reports a MEASURED PHYSICAL DELTA at a checkpoint; it is
  not a measurement of Hand injecting input. The engine compares before/after
  samples and denies success when a delta is present, but does not attribute
  the delta to an actor — provenance is UNKNOWN. In the cited denials SendInput
  calls and clipboard writes were 0 (`sendinput_calls:0`,
  `clipboardUnchanged:true`), and a time-aligned control measured comparable
  cursor deltas with no `desktop_do` in flight
  (`hand-dogfood-control/dogfood-control-report.md:44`; attribution stays
  UNKNOWN at `:70-71`), so correlation alone does not attribute movement to
  Hand. No success or zero-steal claim is made for those calls.
- All three trials in `candidate-transcript.txt` reported `teardown.proven:true`,
  `desktop_empty:true`, `process_exited:true` and `open_after_close_null:true`
  in each trial's `teardown` object.

## Explicitly UNMEASURED

- Duration/cost of the no-steal verdict itself (only before/after samples are
  taken; no timer brackets the decision).
- Sub-phases behind the single `launch_ms` field are not separated in the
  transcript.
- Any split between capture and encoding within the single `observe_ms`
  field printed per checkpoint.
- Any owner-hardware attribution: a measured cursor/foreground delta is
  denied, but the engine does not claim to know who moved the pointer.
- End-to-end latency of a persistent lease across calls — that design was
  ruled out; no such path was measured.
- The C# benchmark fixture and any non-checkpoint hidden call.
