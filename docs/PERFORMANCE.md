# Performance

Measured on 2026-11-28 with the 0.4.0 release build. Every timing below is a wall-clock
reading taken by benchmarks/perf/run.mjs (Node process.hrtime.bigint()), every size is
a byte count from a real file or a real protocol frame, and nothing is estimated.
Reproduce with "node benchmarks/perf/run.mjs" (optionally --exe <path> --reps N --json).

## 0.13.0 measured 10x win: screen/watch capture (2026-12-27, debug build)

Measured on the owner's interactive Windows desktop (2560x1440 virtual desktop,
debug profile) against a clean 0.12.0 source snapshot (1620880) with a serial
interleaved A/B harness over MCP stdio; full ledger in
`work/runs/10x-hunt/LEDGER.md` (ignored). Commands:
`cargo build --offline --bin hand --target-dir <iso>`,
`node hunt.mjs`, `node hunt2.mjs`, `node stress.mjs`, `node ab.mjs`,
`node ab-ocr.mjs`, `bench_parts.exe 10`, `bench_gdi.exe`, `bench_shot.exe`.

Stage breakdown (p50 ms): `window_rows` 14.69, `BitBlt` 28.02,
`GetDIBits` 3.17, scalar BGRA->RGB loop 135.23, `encode_png` 345.48,
`ocr_png` 284.15. `capture_frame_inner` ran the 135 ms conversion and
345 ms PNG encode on every `ocr:false` watch frame even though nobody
consumed the pixels, saturating the 100 ms watch ring at ~2.5 fps.

| Metric | Before | After | Ratio | Risk |
| --- | ---: | ---: | ---: | --- |
| `screen` / watch `ocr:false` p50 | 440.32 ms | 56.15 ms | 7.8x | low |
| Serial interleaved A/B (3 rounds) | 349.88 / 324.63 / 377.31 ms | 34.67 / 35.20 / 46.30 ms | 10.09x / 9.22x / 8.15x | low |
| `capture_ms` (`ocr:false`) | 336 ms | 26 ms | 12.9x | low |
| Watch `last_capture_ms` / effective fps | 609 ms / ~2.5 fps | 47 ms / ~10 fps | ~4x fps | low |
| `ocr:true` p50 (direct BGRA8 -> WinRT SoftwareBitmap) | 785.26 ms | 220.04 ms | 3.57x | medium |
| `capture_ms` (`ocr:true`) | 332 ms | 37 ms | 8.97x | medium |
| Rapid 15 calls / full desktop / 800x600 region | 484.32 / 535.27 / 103.99 ms | 61.64 / 43.51 / 25.80 ms | 7.85x / 12.30x / 4.03x | low |
| Compact screen JSON (`ocr:false`) | 26,699 B | 25,248 B | 1.06x | low |

Bad conditions checked: rapid calls, full-desktop and small regions,
`bad_region` typed error unchanged, OCR output parity (53 lines / 420 words,
identical word samples). Untaken lower wins in the ledger: defer WGC until
after REUSE-cache check (1.19-1.24x, medium risk), persistent WGC session
caching (high risk).

## Last measured release: 0.9.0 (2026-12-15)

0.10.3 figures (release-build measurement; not re-timed by the docs pass -
see CHANGELOG [0.10.3]): release exe 13,067,776 bytes (-13.0%),
cold build -69% (warm own-build reference was 94.5 s), and an
`opt-z` screenshot-encode tradeoff of +19% PNG / +23% JPEG runtime.

0.11.0 redesign targets the round-trip loop, not just per-tool latency:
9 published tools with 0 aliases (down from 11 and 46), persistent focused
window pin, entire-screen eyes, action-based waits, tighter browser click
settle (15/60 ms with a 5 ms poll), and desktop capture with a WGC negative
cache + 250 ms deadline, 20 ms stale-detection sleep, and a 9-point
occlusion probe. These are design targets recorded in
[CHANGELOG.md](../CHANGELOG.md) [0.11.0]; no new timing table is claimed
until the 0.11.0 release build is re-measured. The dated tables below
remain the historical record; their exe sizes (0.4.0, 0.6.x) are not
overwritten.

0.12.0 adds a warm continuous live frame ring (`desktop_session
action:"watch"`) so `desktop_observe mode:"screen"` reads the latest
cached full-desktop frame instead of capturing on demand; the reply reports
`frame_age_ms` and `generation` so staleness is measured rather than
assumed. `desktop_act` `interrupt_on` and `pace` bound burst latency and
give owner input priority, and the `interrupted` verdict is reported, never a protocol error. No new timing table is claimed
for 0.12.0: `target/debug/hand.exe` was held by a concurrent session
during the docs pass, so no benchmark was run. Re-measure warm
`mode:"screen"` frame age and capture cadence on a 0.12.0 release build
before claiming a number.

0.13.0 adds read-only owner presence detection (HAND_AFK_MS default 15000 ms,
clamped 1000..600000 ms) and a default interrupt_on:["input"] burst abort.
The state machine switches desktop_act between strict zero-steal background
delivery while owner_present is true and opt-in input flags when measured AFK
in `auto` or `afk` mode. `strict` always blocks those flags. Owner
input aborts a burst rather than waiting for its pace cadence to finish.
Synthetic cursor state is carried as frame metadata, never through a physical
pointer move. Published background-computer-use work reports an in-process
perception loop improving from 594.6 ms to 9.9 ms p50
(https://saturday.mershlab.com/blog/ghost-display-background-computer-use);
that is an external result, not a hand measurement. No new timing table is
claimed for 0.13.0: presence signal overhead and AFK burst latency must be
re-measured on a release build before quoting a number.

Wall-clock timings from the live probes on the release exe (owner's
machine, RX 9070 XT, interactive desktop with owner activity present).
These are receipts for the stated operations, not the ≥100-request gate
below; the gate tables remain the historical record.

| Operation | Measured |
| --- | --- |
| Browser launch (obscura, cold stdio server) | 0.81–0.87 s wall |
| `browser_act goto` https://example.com | 0.22–0.24 s wall (HTTP 200) |
| `browser_observe` AX | ~0.01 s wall |
| `browser_act` eval / type / click | 0.01 s / 0.06 s / 0.18–0.19 s wall |
| `browser_shot` 1280×720 | 0.04 s wall |
| Hidden-desktop `type` (UIA SetValue, verified) | 95–96 ms tool-reported |
| Desktop lib suite (serial, 443 tests) | 217 s wall total |

Tool-reported browser timings inside pooled replies (`0.0` request/
response spans on the obscura backend) are not used as numbers; wall
clock around the stdio call is the receipt.

## Method

- Repetitions. Every timing row is a median of 10 independent runs; min and max are the
  observed extremes. Size rows are single readings of real files (no timing noise).
- Cold browser. A fresh server process for every repetition: start hand mcp, initialize,
  tools/list, then time the first browser_navigate to a loopback fixture served by the
  harness. The pinned per-user chrome-headless-shell cache is left exactly as found; the
  harness never deletes, replaces or re-provisions it. One cold repetition in an earlier
  pass hit the engine's known first-load race and retried once; the reported time is first
  attempt through first successful load, and the attempt count is a row in the table.
- Warm browser. Calls made after that first successful navigation in the same server
  process: a second browser_navigate, then browser_snapshot, browser_click on a ref from
  the live snapshot, browser_screenshot (png, full page), browser_evaluate,
  browser_metrics, and a browser_run batch of 10 steps (1 navigate + 9 evaluates).
- Handshake. Spawn to the tools/list response frame, including initialize and the
  notifications/initialized notification. The response size is the raw newline-delimited
  JSON frame in bytes.
- Launcher. Spawn-to-exit wall time of node npm/bin/hand-mcp.js --version.
- Sizes. Release hand.exe by stat; a real npm pack into a temp directory from a temp copy
  of the package with this build staged there (the owned npm/ tree is never written);
  unpacked size is the sum of the tarball's file entries. All temp files are removed.
- Desktop. The largest visible, uncloaked, non-minimized top-level window (here
  explorer.exe, 2560x1440) is the target. desktop_record asks for 1000 ms at 8 fps.
  frames counts every AVI chunk written (fresh captures plus repeats of the previous
  frame); capturedFrames counts fresh captures; droppedFrames counts overrun slots.
  Achieved fps is fresh captures per recorded second, AVI fps is written chunks per
  recorded second; both come from the tool's own counts, not the requested fps.

## Machine

| | |
| --- | --- |
| CPU | AMD Ryzen 7 5800X, 8 physical / 16 logical cores |
| RAM | 31.9 GiB (34,276,126,720 bytes reported) |
| OS | Windows 11 Pro, build 26300, x64 |
| Date | 2026-11-28 |
| Toolchain | Node v26.13.1, npm 12.2.3, cargo/rustc 1.100.1 |
| Binary | target/release/hand.exe, 19,881,984 bytes |

## Desktop cached UIA walk (rung 2, 2026-12-09)

Measured on the repo fixture at depth 8 with
`cargo test --locked -p desktop-engine --lib cached_walk_beats_raw_walk_median -- --ignored --test-threads=1 --nocapture`.
Both sources ran in the same process; each median is 15 timed reads after warmup.
The driver is the desktop-engine unit-test bench location; the CLI `node benchmarks/scripts/bench.mjs --product hand --scenario desktop-enumerate` needs a built release binary and a named target window, so it is not fixture-targetable here.

| Source | Median | Pre/post |
| --- | ---: | --- |
| Raw walker (pre-change default) | 12.82 ms | before |
| Cached walker (post-change default) | 11.11 ms | after |

The served-level golden diff is byte-identical for unfiltered, query, role and offset=200.

## 0.4.0 results (run C, 2026-11-28T08:21:35Z)

Timings are ms; units for the other rows are in the Metric column. Reps is 10 for all
measurement rows and 1 for the three size rows.

| Metric | Unit | Median | Min | Max | Reps | Detail |
| --- | --- | ---: | ---: | ---: | ---: | --- |
| startup --version | ms | 13.73 | 12.88 | 17.70 | 10 | hand 0.4.0 |
| handshake to tools/list | ms | 24.46 | 22.35 | 30.32 | 10 | 44 tools |
| tools/list response frame | bytes | 90,943 | 90,943 | 90,943 | 10 | newline-delimited JSON |
| browser_navigate cold | ms | 388.97 | 365.51 | 742.19 | 10 | first browser call in a fresh server |
| browser_navigate warm | ms | 27.73 | 17.06 | 34.35 | 10 | same process, browser already up |
| browser_snapshot | ms | 6.84 | 4.86 | 11.23 | 10 | |
| browser_click | ms | 133.81 | 125.75 | 135.81 | 10 | ref from the live snapshot |
| browser_screenshot | ms | 128.44 | 95.58 | 151.14 | 10 | png, full page |
| browser_evaluate | ms | 0.56 | 0.45 | 1.19 | 10 | |
| browser_metrics | ms | 1.87 | 1.48 | 2.36 | 10 | |
| browser_run 10 steps | ms | 20.74 | 19.08 | 26.33 | 10 | 1 navigate + 9 evaluates, end to end |
| cold navigate attempts | tries | 1 | 1 | 1 | 10 | one earlier pass saw a 2-try cold load |
| snapshot nodes | nodes | 5 | 5 | 5 | 10 | loopback fixture accessibility tree |
| browser_screenshot png | bytes | 10,691 | 10,691 | 10,691 | 10 | 1440x900 viewport |
| browser_run reported ms | ms | 20 | 18 | 25 | 10 | server-side aggregate |
| browser_run steps | steps | 10 | 10 | 10 | 10 | all ok |
| desktop_list_windows | ms | 3.01 | 2.69 | 7.71 | 10 | |
| visible windows | windows | 16 | 16 | 16 | 10 | reported window count |
| desktop_screenshot | ms | 72.50 | 67.11 | 80.09 | 10 | target explorer.exe |
| desktop_screenshot png | bytes | 18,781 | 18,781 | 18,781 | 10 | decoded image/png frame |
| desktop_record | ms | 955.69 | 948.86 | 970.17 | 10 | 1000 ms requested, 8 fps |
| record frames written | frames | 8 | 8 | 8 | 10 | AVI chunks (fresh + repeats) |
| record fresh captures | frames | 4 | 4 | 4 | 10 | capturedFrames |
| record dropped slots | frames | 4 | 4 | 4 | 10 | droppedFrames |
| record achieved fps | fps | 4 | 4 | 4 | 10 | fresh captures per recorded second |
| record AVI fps | fps | 8 | 8 | 8 | 10 | written chunks per recorded second |
| record AVI size | bytes | 90,280 | 90,280 | 90,280 | 10 | file on disk |
| launcher node --version | ms | 74.53 | 70.75 | 84.95 | 10 | staged launcher binary reported 0.4.0 |
| release exe | bytes | 19,881,984 | - | - | 1 | stat of the built binary |
| npm tarball | bytes | 6,611,734 | - | - | 1 | hand-mcp-0.4.0.tgz, real npm pack |
| installed unpacked | bytes | 19,890,344 | - | - | 1 | 5 files in the tarball |

npx -y hand-mcp --version was NOT MEASURED: no hand-mcp package is present in the local
npm cache, and an offline probe exited ENOTCACHED ("cache mode is only-if-cached but no
cached response is available"). A network fetch would be required, so no number is
reported for it.

## Comparison with 0.3.3

The same two measurements, in the same run C, against
<hand-mcp-0.3.3-install-dir>/node_modules/hand-mcp/hand.exe
(hand 0.3.3 (2e8b48b5b42d0d5958fab6871d4f9e5369718292; release)).

| Metric | 0.3.3 median | 0.3.3 min-max | 0.4.0 median | Change |
| --- | ---: | ---: | ---: | --- |
| startup --version | 12.92 ms | 11.98-15.06 ms | 13.73 ms | +0.81 ms, within run-to-run noise |
| handshake to tools/list | 24.87 ms | 21.88-27.27 ms | 24.46 ms | -0.41 ms, within run-to-run noise |
| tools/list response frame | 77,550 bytes | 77,550-77,550 | 90,943 bytes | +13,393 bytes (41 to 44 tools) |

Startup and handshake are effectively unchanged; the catalog carries three more tools and
a 13,393-byte larger discovery frame. The tooling additions in this release did not add a
measurable start-up or handshake cost.

## Reproducibility

Two back-to-back passes of the final script (C at 08:21:35Z, D at 08:22:03Z) agree within
noise:

- Identical in both passes: every byte count, every count row, both comparison frame sizes.
- Startup 13.73 vs 13.95 ms (1.6%); handshake 24.46 vs 24.62 ms (0.6%); browser_click
  133.81 vs 133.89 ms (0.1%); browser_run 20.74 vs 21.72 ms (4.5%); desktop_record
  955.69 vs 961.78 ms (0.6%); launcher 74.53 vs 76.41 ms (2.5%).
- Largest relative moves are on the smallest timings: browser_snapshot 6.84 vs 9.15 ms
  (25.2%), warm navigate 27.73 vs 33.40 ms (17.0%), cold navigate 388.97 vs 439.10 ms
  (11.4%). Their distributions overlap.
- Earlier passes A and B, taken while other sessions were building, had startup medians
  12.21 vs 27.87 ms and comparison medians 39.17 vs 12.32 ms: load moved between their
  phases. No cargo process was running for C and D. These are scheduling artifacts on a
  shared box, not a release difference; C and D are the reported pair.

Commands used, all exit 0: cargo build --locked --release; node benchmarks/perf/run.mjs
(A, B, C, D); node docs-check.mjs --strict.

## 0.6.0 -> 0.6.1: same machine, same harness

Method: `node benchmarks/perf/run.mjs --exe <path> --reps 10 --json` from the
repository root for each binary; both runs exited 0. Timing rows are medians
of 10 repetitions; min/max stay in `target/base-report.json` and
`target/current-report.json`. The harness drives a loopback browser fixture
in a fresh server per repetition, captures the largest visible desktop window
(`explorer.exe`), times the launcher through the repo's
`npm/bin/hand-mcp.js` with each binary staged in a temp copy, and reads sizes
from real files and a real `npm pack`. No number below was hand-timed.
Machine: the host in [Machine](#machine) above; the runs are 2026-11-30 UTC
(base 22:14:44.874Z, current 22:15:12.204Z), back to back.

| Binary | Provenance | tools/list |
| --- | --- | ---: |
| 0.6.0 baseline | tag `v0.6.0` (`31510d6`) built into `target/base`; stamps `hand 0.6.0 (31510d6…; release)` | 44 |
| 0.6.1 current | `release/0.6.1` tip `cbeaacf` built into `target/current`; stamps `hand 0.6.0 (cbeaacf…-dirty; release)` because the catalog additions were uncommitted at build time | 45 |

| Metric | Unit | 0.6.0 | 0.6.1 | Delta |
| --- | --- | ---: | ---: | ---: |
| startup `--version` | ms | 12.80 | 13.41 | +0.61 (+4.8%) |
| handshake to tools/list | ms | 22.09 | 21.94 | -0.15 (-0.7%) |
| tools/list response frame | bytes | 29,937 | 31,140 | +1,203 (+4.0%) |
| browser_navigate cold | ms | 381.91 | 370.25 | -11.66 (-3.1%) |
| browser_navigate warm | ms | 20.63 | 19.12 | -1.51 (-7.3%) |
| browser_snapshot | ms | 6.42 | 5.17 | -1.25 (-19.5%) |
| browser_click | ms | 132.14 | 131.08 | -1.06 (-0.8%) |
| browser_screenshot | ms | 114.91 | 106.77 | -8.14 (-7.1%) |
| browser_run 10 steps | ms | 18.85 | 18.09 | -0.76 (-4.0%) |
| desktop_list_windows | ms | 2.65 | 2.60 | -0.05 (-1.9%) |
| desktop_screenshot (explorer.exe) | ms | 77.01 | 77.13 | +0.12 (+0.2%) |
| desktop_record (1000 ms requested) | ms | 951.08 | 935.29 | -15.79 (-1.7%) |
| launcher `node --version` | ms | 67.02 | 69.99 | +2.97 (+4.4%) |
| release exe | bytes | 13,210,624 | 13,527,040 | +316,416 (+2.4%) |
| npm tarball | bytes | 4,440,091 | 4,516,949 | +76,858 (+1.7%) |
| installed unpacked | bytes | 13,282,286 | 13,598,702 | +316,416 (+2.4%) |

The change was four landed seams: `28c7e6e` added opt-in real keyboard input
and action readback; `89f241f` added typed canvas absence and local OCR
(`desktop_text`); `a866f56` named the capture frame, DPI and z order;
`1709199` reused verified frames. The catalog seam's working-tree additions
published the 46th tool (36 browser, 10 desktop) in the current binary. The
costs are in the same table: 316,416 more binary bytes, 1,203 more frame bytes
and a 2.97 ms slower launcher median. Handshake and desktop screenshot are
unchanged within noise. Cold navigate has a wide tail in both columns (max
749.44 ms before, 944.14 ms after), so its median delta is not a guarantee.

### 0.6.1-only rows, reproduced from the seam

Reproduced at `cbeaacf` with `cargo test --offline --test shot_frame --
--nocapture --test-threads=1` (exit 0, 10 passed, 0 failed), from a detached
checkout of `release/0.6.1`. The test creates its own windows and prints each
number through the production tool entry point. The contract is in
[ADR-0005](../adr/0005-perception-is-measured-framed-and-background-safe.yaml) and the frame rule in [ADR-0004](../adr/0004-capture-frame-and-dpi-are-stated.yaml).

| Row | 0.6.0 | 0.6.1 | Printed evidence |
| --- | --- | --- | --- |
| Warm 900x900 capture | NOT MEASURED: 0.6.0 had no named frame or per-call ms | 58.001 ms warm; five samples 67.143, 60.666, 62.659, 60.347, 58.001 (median 60.666), frame 886x893, target <=120 | `TIMING` line; five samples, not the 100-call gate. The brief's 63 ms sample was not reproduced exactly |
| Occluded vs uncovered | NOT MEASURED: 0.6.0 published no occlusion delta | 0 / 110,398 interior pixels changed, 382x289, `printwindow`, occlusion `full`, inset 2 px, threshold 8, ratio 0.000000, gate 1% | `OCCLUDED` line |
| Two captures 10 s apart with a focus change | NOT MEASURED: 0.6.0 had no frame/identity readback | 0 px width/height drift, same hwnd/pid/created, `relocked=false`, `focus_changed=false` | `LOCK` line; the test asserts both dimensions equal |
| Consecutive unchanged frame | 243.5 ms on the seam's expired-memo slow path | 69.78 ms, `stale=false`, pixel-identical output | `TIMING` line plus commit `1709199`; not a harness column |
| Warm OCR of a 900x900 window | NOT MEASURED: no OCR in 0.6.0 | NOT MEASURED: this host has no Windows OCR language pack | Next action: install the language pack in Settings, retry `desktop_text`, print its ms |

The OCR row keeps the target from the previous section: p95 <= 250 ms over at
least 100 warm calls after at least 10 warmups, on this machine, with the
reply's own ms and method. Until a language pack exists, that row stays a
target; no other row here claims the 100x gate from fewer than 100 samples.

## Re-proved on the non-steal branch (2026-12-01)

Commands: `cargo test --locked -p desktop-engine --test capture_background -- --nocapture` and
`cargo test --locked -p desktop-engine --test posted_delivery` (both exit 0). Fixtures live
on a private desktop created by the test process; no window is visible on the owner's
screen, no activation or focus API is called and no app is launched.

| Row | Measured | Printed evidence |
| --- | --- | --- |
| Non-foreground target vs independent memory-DC render | 0 differing pixels; backend `printwindow`; frame `window` | byte equality assertion in `nonforeground_capture_matches_the_memory_dc_render_without_stealing` |
| Occluded vs uncovered interior | 0 / 69,158 pixels changed, 302x229, ratio 0.000000, second capture `reused:false` | `OCCLUDED_PRIVATE` line |
| Posted delivery hardware state | 0 SendInput calls, 0 injected events; foreground and cursor unchanged | `posted_burst_never_touches_hardware_input_state` |

The 0.6.1 timing rows above (warm 900x900 capture, reuse probe and the ten-second
drift with a focus change) were NOT re-timed here: reproducing them needs visible
fixtures and an explicit focus change, which the non-steal constraint forbids.

## SPEEDMAXX: chrome-headless-shell default (2026-12-09)

One lever at a time. Each lever kept only a measured gain.
The shell flip passed its kill criterion before the click change ran.

Commands, all from the repository root:

- `cargo build --locked --release`
- `node benchmarks/perf/run.mjs --exe target/release/hand.exe --reps 10 --json --skip-desktop`
- `node benchmarks/perf/launch-bench.mjs --exe <browser> --reps 10`
- `node benchmarks/scripts/bench.mjs --product hand --scenario warm-ping`
- `node benchmarks/scripts/bench.mjs --product hand --scenario browser-snapshot`

Environment: `GLADIUS_CHROMIUM` unset for the baseline and after runs.
The shell pre-click column set `GLADIUS_CHROMIUM` to the shell path on the pre-flip binary.
Tests used `CARGO_TERM_COLOR=never` and captured all output to log files.
Rows that ran: startup, handshake, browser, launcher, sizes.
Desktop rows did not run in either run.
The muted runs must not capture a visible window, so `run.mjs` gained `--skip-desktop`.
Baseline measured at 2026-12-08T21:54:55Z; after measured at 2026-12-08T22:16:15Z.
Same host as the Machine table above. Every timing row is a median of 10.

Launch-to-ready method (`benchmarks/perf/launch-bench.mjs`):

- Spawn the browser with the production owned-launch argv and a fresh temp profile.
- Poll `GET /json/version` every 5 ms from spawn; ready is the first HTTP 200.
- Sample tree working set every 25 ms during the poll (Win32_Process parent chain).
- Peak RSS is the largest sample in the poll window. 10 fresh reps per binary.

| Browser | Launch-to-ready median | Peak RSS median |
| --- | ---: | ---: |
| full Chrome 158.0.8127.36 | 327.00 ms | 485,498,880 bytes |
| chrome-headless-shell 158.0.8127.36 | 109.77 ms | 210,081,792 bytes |

| Metric (ms, median of 10) | Full baseline | Shell, pre-click | After: shell + click |
| --- | ---: | ---: | ---: |
| browser_navigate cold | 511.23 | 226.00 | 220.79 |
| browser_navigate warm | 25.49 | 9.85 | 9.25 |
| browser_snapshot | 8.26 | 6.42 | 6.28 |
| browser_click | 133.43 | 132.58 | 131.82 |
| browser_screenshot | 113.16 | 104.47 | 105.28 |
| browser_evaluate | 0.60 | 0.66 | 0.56 |
| browser_metrics | 2.30 | 2.21 | 1.69 |
| browser_run 10 steps | 23.45 | 13.26 | 12.63 |

Cold ranges: baseline 434.52-1453.37 ms; after 200.71-768.78 ms.
The cold tail is wide in both columns, so read the median with the range.
Click rung 1 (<65 ms) is lost in this round and is not claimed.
A first version measured 39.66 ms by giving non-navigable elements a 30 ms watch.
Cold verify found the counterexample: a JS handler that navigates async at 31-119 ms was missed.
`tests/browser_live.rs::click_settles_async_handler_navigation` proves that case red, then green.
The fixture button carries an inline `onclick`, so it takes the full watch again: 131.82 ms, range 129.36-134.83 ms.
The shell gains above (cold, warm, launch) are kept.
Click mechanism: `click_settle` polls a quiet window after dispatch.
The full 120 ms watch runs for a potential navigator: default-action navigation,
an inline `onclick` on the element or an ancestor, or a click listener found via CDP
(`DOMDebugger.getEventListeners`) on the resolved node.
Other elements get 30 ms, because no handler can run and a synchronous default
navigation already shows in the post-dispatch eval.
Navigation starting after the watch expires is eventual, not settled by the click.
The shell zip is 127,876,264 bytes, SHA-256 `9655950d...a71e`, extracted into the versioned cache.
Bench driver: warm-ping passed (exit 0).
Browser-snapshot passed 100/100, p50 24.829 ms, p95 32.717 ms, max 41.981 ms (target 250 ms).
The driver fingerprint sha256 `c8522395...be5` is the shell exe in the new manifest.
The driver now sets `HAND_DEBUG=1` for browser scenarios so the launched-browser log line exists.
Receipts were not committed; they embed the dirty-tree binary identity.

Tests, muted and headless only:

- `cargo test --locked -p desktop-engine -- --skip live_` passed.
- `cargo test --locked -p hand --test discovery --test no_steal --test skills` passed.
- `cargo test --locked -p browser-engine --lib -- --test-threads=1` passed 147/147, including both pin tests.
- On the shell: `browser_live` 6/6, `pointer_frames` 7/7, `selectors` 17/17, `browser_rows` 16/16.

Coverage gap, stated and not widened here:
the required slice runs 3 of 27 root test files (`discovery`, `no_steal`, `skills`).
Four more live files ran above for this change.
The other 20 root test files did not run in this phase.
CI test steps are unchanged except the browser cache comment and key name.

`GLADIUS_*` env names are legacy identifiers inherited from the Gladius and Puppet origins.
See THIRD-PARTY-NOTICES.md. There is no runtime dependency on either parent project.
Renaming them is out of scope for this speed change.

## Act-observe loop + task success (2026-12-16)

Lane-B draft. Measured with
`node benchmarks/perf/run.mjs --exe target/release/hand.exe --reps 3 --skip-desktop --loop-rounds 10 --loop-budget-ms 90000 --json`
(exit 0). Row values verbatim from that run (medians of 3 reps):

| Metric | Unit | Median | Min | Max | Values |
| --- | --- | ---: | ---: | ---: | --- |
| act-observe loop wall | ms | 1342.09 | 1337.41 | 1343.16 | [1337.41,1342.09,1343.16] |
| act-observe loop frame bytes | bytes | 20026 | 20026 | 20026 | [20026,20026,20026] |
| loop rounds to success | rounds | 10 | 10 | 10 | [10,10,10] |
| task-success wall | ms | 521.83 | 470.75 | 547.45 | [470.75,521.83,547.45] |
| task-success frame bytes | bytes | 4112 | 4111 | 4114 | [4111,4112,4114] |
| task-success rate | ok | 1 | 1 | 1 | [1,1,1] |

- Method: `loopRep` (benchmarks/perf/run.mjs) runs `--loop-rounds` rounds
  of snapshot → click the counter by ref → evaluate the page's own counter
  text, judged from page text each round; `taskSuccessRep` runs navigate →
  snapshot → click → evaluate, judged from the fixture's `#title` text, with
  `taskSteps` 4. Loop rows exclude setup (initialize/tools-list/navigate);
  `taskBytes` counts the navigate last-attempt frame plus snapshot, click
  and evaluate frames. Byte rows are wire bytes, not tokens. Flags:
  `--loop-rounds` (default 10) and `--loop-budget-ms` (default 90000) bound
  the loop rep.

## Not measured

- OCR timing and accuracy on this host: no Windows OCR language pack. Next
  action: install one in Settings, then retry `desktop_text` and print its ms.
- Network install of either binary: the harness `npx` probe resolved the
  cached `hand-mcp 0.5.1`, not these builds. Next action: publish 0.6.1 and
  run `npx -y hand-mcp --version` online.
- The harness `--compare` default (0.3.3 executable) is absent on this
  machine, so no third binary appears in the table above.
- Desktop keyboard delivery timing: the harness times browser input only, so
  there is no before/after ms for the `type`/`key` opt-in.
- Multi-monitor behaviour (one monitor was present; monitor 0 only).
- DPI scaling other than 100% (all reported windows were dpi 96, scale 1).
  In these receipts `scale` predates the clamp contract in
  [ADR-0004](../adr/0004-capture-frame-and-dpi-are-stated.yaml); it is not a DPI-derived scale.
- Non-elevated desktop targets: all 16 windows observed in this session reported
  elevated:true. The desktop numbers above are from an elevated target.
- 4K capture: the screenshot target was capped at max_px 1280, recording at 960.
  Those receipts do not state a frame; [ADR-0004](../adr/0004-capture-frame-and-dpi-are-stated.yaml) now requires one.
- Long recordings: only a 1000 ms recording at 8 fps was measured.
- Network install: npx fetching hand-mcp from the registry (see the note above).
