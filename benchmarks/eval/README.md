# Hand eval (ledger-driven)

Opt-in stdio eval for the hand MCP server. Every case traces to the harness
gripes ledger (`brain/wiki/hand-gripes.md`, HG-001..HG-009) or the catalog
contract in `src/catalog.rs`. It adds no new testing philosophy: static cases
read the live `tools/list` descriptions and `initialize` instructions, live
cases drive the public MCP surface with a bogus hwnd (no real window is
touched), and Rust-side coverage stays in the existing suites below.

## Run

```powershell
cargo build --release
node benchmarks/eval/run.mjs --expect-version 0.10.4
# installed binary instead of the repo build:
node benchmarks/eval/run.mjs --exe <path-to-hand.exe> --expect-version 0.10.4
```

Writes `report-<timestamp>.json` beside the runner (same receipt habit as
`benchmarks/modern-web/`). Exit codes follow `benchmarks/README.md`:
0 pass, 1 fail, 2 unsupported (exe missing), 3 usage, 4 driver error.
`known` = open ledger gripe reproduced (never fails the run);
`changed` = behavior moved vs the ledger — update the ledger row.

## Case map (ledger -> eval -> existing Rust coverage)

| Ledger | Eval case | Existing Rust coverage |
| --- | --- | --- |
| HG-001 region grammar | `hg001-region-grammar` | catalog schema tests (`RESTORED_SCHEMA_PATHS`) |
| HG-002 stringified object target | `hg002-live-stringified-object` | `spec_parses_stringified_object_target_not_as_title` (desktop-engine `target.rs`) |
| HG-003 worked examples | `hg003-instructions-examples` | instructions size test in `src/server.rs` (<=4096 bytes) |
| HG-004 hidden launch teardown | `hg004-hidden-teardown` | catalog text + live probe (8720b91) |
| HG-005 skill habit (our-side) | `hg005-skills-listed` | `tests/skills.rs` |
| HG-006 clip vs region contrast | `hg006-clip-vs-region` | catalog strings both sides |
| HG-007 status pointer | `hg007-status-pointer` | partial by design; body one-liner deferred |
| HG-008 flaky suites | — (not stdio-exercisable) | `tests/server_regressions.rs`; run via `cargo test` |
| HG-009 act object target (open) | `hg009-live-act-object` (`known`) | shot path covered; act audit open |
| meta | `meta-tools-count`, `meta-version`, `meta-unknown-tool` | `tests/discovery.rs`, unknown-tool protocol error (0335888) |

HG-008 stays a `cargo test` matter on purpose: the eval proves live-server
behavior, the suites prove internals. Run both before claiming a release.
