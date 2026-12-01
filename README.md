<p align="center">
  <img src="assets/icon.svg" width="120" height="120" alt="hand" />
</p>

<h1 align="center">hand</h1>

<p align="center"><strong>The MCP server that can see and touch both the browser and Windows.</strong></p>

<p align="center">
  <a href="https://www.npmjs.com/package/hand-mcp"><img src="https://img.shields.io/npm/v/hand-mcp" alt="npm version"></a>
  <img src="https://img.shields.io/badge/platform-windows%20x64-blue" alt="platform">
  <img src="https://img.shields.io/badge/tools-45-brightgreen" alt="45 tools">
  <img src="https://img.shields.io/badge/license-MIT-green" alt="MIT">
</p>

One stdio connection. One Rust binary. Two domains.

- **Browser**: headless Chrome over CDP. Navigate, snapshot, click, type, screenshot, inspect, test.
- **Desktop**: Windows apps through UI Automation and Win32. Name a window, click its buttons, type into it, screenshot it.

An agent can test your web app in the morning and drive its native installer in the afternoon. Same server, same session, no second toolchain.

## Why hand

Most agent tooling makes you choose: a browser MCP *or* a desktop MCP. hand is both, and every action is evidence-based.

- **No pointer steal by default.** A desktop action posts to the chosen window. By default nothing moves, no clipboard is written and no window is focused, so the machine stays usable while the agent works. Each is an explicit per-call opt-in: `desktop_do` with `allow_cursor:true` moves the real pointer after a point guard and restores it, `allow_clipboard:true` writes the real clipboard with optional restore, and `allow_foreground:true` focuses a window; `desktop_window` needs `allow_foreground:true` for `focus` or `maximize`.
- **Evidence, not vibes.** Every capture reports the backend, the window it matched, whether the frame was blank or stale, and whether the foreground window and cursor stayed put.
- **Refusals that say why.** Typed error codes beside the prose. Cancellation and budget answer `outcome: unknown, retry: unsafe` instead of implying the work stopped.
- **Code-mode ready.** Every tool carries an output schema, so a code-mode host builds a typed API. A healthy run writes nothing to the terminal; diagnostics open only with `HAND_DEBUG=1`.
- **One server binary.** It ships in the npm tarball; on a fresh machine the first `mcp` start downloads the pinned Chrome for Testing from Google, verifies it and caches it for later runs. No Python sidecar.

## Non-steal policy

hand must be provably non-invasive on the desktop the owner sits at. One line
per surface, with the check that proves it:

- **Mouse.** No SetCursorPos or SendInput without `allow_cursor`; each point is guarded before and again at injection, and `cursor_restore` puts the pointer back. Proved by `tests/non_steal_guard.rs` and `tests/posted_delivery.rs`.
- **Keyboard.** Posted delivery is the default. SendInput requires `allow_foreground`, a locked target and a foreground check at the instant of injection; a stale lock refuses `target_not_foreground` and injects nothing. Proved by the `sendinput_target_ok` and flush re-guard unit tests and `tests/posted_delivery.rs`.
- **Clipboard.** Reads are explicit actions; writes require `allow_clipboard` and are ledgered with optional restore. No capture or window path opens the clipboard. Proved by `tests/non_steal_guard.rs`.
- **Window.** Move, resize, minimize, restore, close and topmost act only on the locked target with `SWP_NOACTIVATE` or `SW_SHOWMINNOACTIVE`; only explicit `allow_foreground` focus or maximize activates, with `focus_guard` restoring the entry window. Capture changes neither focus nor z order. Proved by `tests/non_steal_guard.rs` and `tests/capture_background.rs`.
- **Attention.** No flash, sound, message box, popup or visible fixture on the owner's screen. Capture uses a PrintWindow memory DC on a private desktop fixture. Proved by `tests/non_steal_guard.rs` and `tests/capture_background.rs`.

The decision and the full call-site audit are in
[ADR-0006](adr/0006-no-steal-contract.yaml).

## What changed in the latest update

This update adds opt-in real keyboard input, a typed answer for windows with no
native controls plus local OCR, and a capture path that names its frame and
DPI. It costs 316,416 bytes in the release binary, 1,203 bytes in the
`tools/list` frame and 2.97 ms in the launcher median. OCR has no number on
this host: there is no Windows OCR language pack, so install one and retry
`desktop_text`.

- **Desktop input.** Posted delivery stays the default; opt-in real keyboard
  names its delivery and verifies its effect. No before/after ms: the harness
  times browser input, not desktop keyboard delivery. An app that ignores
  posted messages becomes drivable when the caller opts in.
- **Perception.** `desktop_elements` says `no_native_controls` instead of an
  empty list; `desktop_text` returns rects in client and screen pixels plus a
  z index. OCR timing is NOT MEASURED here (no language pack); install one and
  rerun `desktop_text`. A canvas window no longer looks like an empty app.
- **Capture.** Harness desktop screenshot 77.01 -> 77.13 ms on `explorer.exe`
  (no change within noise); seam reproduction: occluded vs uncovered 0/110,398
  pixels, unchanged second frame 243.5 -> 69.78 ms, frame and DPI named. A
  crop or pixel diff now uses one stated frame, including when the window is
  covered.
- **Browser.** Warm navigate 20.63 -> 19.12 ms, snapshot 6.42 -> 5.17 ms,
  screenshot 114.91 -> 106.77 ms; tools 44 -> 45. Warm inspection takes less
  time per call while the catalog and binary grow by the amounts above.

Method: 10 reps per harness row on the same Ryzen 7 5800X / Windows 11 Pro
host, `node benchmarks/perf/run.mjs --exe <path> --reps 10 --json`; seam rows
printed by `cargo test --test shot_frame -- --nocapture`. Full table and
min/max: [docs/PERFORMANCE.md](docs/PERFORMANCE.md).

## Install

Add hand to OpenCode with its official MCP command:

```sh
opencode mcp add hand -- npx -y hand-mcp
```

The same command works on Windows, macOS and Linux: OpenCode spawns `npx` directly, so no `cmd /c` wrapper is needed. It writes the project config; pass `--global` to write the global config instead, or `--env key=value` to give the server an environment variable.

Or edit the config yourself. The global config file is `%USERPROFILE%\.config\opencode\opencode.jsonc` on Windows and `~/.config/opencode/opencode.jsonc` on macOS and Linux. Path values also accept `{env:USERPROFILE}` / `{env:HOME}` — config syntax, not shell expansion.

```jsonc
{
  "mcp": {
    "servers": {
      "hand": {
        "type": "local",
        "command": ["npx", "-y", "hand-mcp"]
      }
    }
  }
}
```

The client spawns npx, which runs the bundled binary and speaks newline-delimited JSON-RPC 2.0 on stdio. stdout carries protocol frames only; diagnostics go to stderr. A global install is not supported on purpose; the server belongs in the client's process tree.

Verify the launcher with `npx -y hand-mcp --version`.

From source: `cargo build --release`, then `hand doctor` proves the build, the pinned engines and the browser path.

## Browser, 36 tools

`browser_snapshot` returns stable `@eN` references. Every action returns `resolved`, so a stale ref fails typed instead of clicking the wrong thing.

- Navigate and inspect: `browser_navigate`, `browser_snapshot`, `browser_targets`, `browser_tabs`, `browser_viewport`, `browser_dialog`, `browser_history`
- Act: `browser_click` (left, right, middle, double), `browser_type`, `browser_hover`, `browser_select`, `browser_key`, `browser_upload`, `browser_wheel`, `browser_drag`, `browser_form` (ordered form batches)
- Prove: `browser_assert_layout`, `browser_layout`, `browser_visual`, `browser_assert` (dom, text, url, ax, network), `browser_audit` (1..12 caller-supplied viewport widths, WCAG contrast evidence), `browser_screenshot` (whole page, one element, or a clip; png, jpeg, webp)
- Read: `browser_evaluate`, `browser_console`, `browser_network`, `browser_fetch_text`, `browser_storage` (cookies and web storage)
- Download: `browser_download` (caller directory, SHA-256, MIME, cancel cleanup)
- Record: `browser_trace` (opt-in HAR over the live network log plus step screenshots, literal counted redaction, into a caller-supplied absolute directory; optional MJPEG AVI video from a CDP screencast, written at a constant frame rate with late and tail slots repeating the previous frame, reported as `capturedFrames` and `paddedFrames` in the manifest, no external encoder)
- Measure: `browser_metrics` (measured page timings and Web Vitals; an unmeasured entry is null with a reason, never a fabricated zero)
- Batch: `browser_run` (ordered tool batch)
- Clipboard: `browser_clipboard` reads or writes the clipboard through the page's `navigator.clipboard`, which in Chromium is the Windows clipboard; a write replaces the owner's clipboard text and requires `allow_clipboard:true`; hand calls no Windows clipboard API itself.
- Isolate: `browser_context` (named, separate cookie and storage jars)
- Reach the protocol: `browser_cdp`
- Wait and close: `browser_wait_for`, `browser_close`

Headless extension testing works out of the box: load an unpacked extension into the owned Chromium, drive its popup, read the console.

## Desktop, 9 tools

- `desktop_list_windows`: every top-level window with hwnd, pid, rect, dpi, foreground and elevated flags
- `desktop_window`: move, resize, minimize, restore, topmost, close; never steals focus by default: `focus` and `maximize` are explicit per-call opt-ins via `allow_foreground:true` (real `SetForegroundWindow` / `SW_MAXIMIZE`)
- `desktop_elements`: UI Automation tree with stable fingerprints
- `desktop_text`: local OCR for a window with no native controls; text boxes
  carry rects in client and screen pixels plus a z index (needs a Windows OCR
  language pack; this host has none)
- `desktop_do`: invoke, set value, click, type on an element
- `desktop_screenshot`, `desktop_diff`: capture and compare, with blank and stale detection
- `desktop_cursor`: where the pointer actually is
- `desktop_record`: record one targeted window to a playable MJPEG AVI, without activating the window, moving the pointer or touching the clipboard; `duration_ms` 250..15000, `fps` 1..15, `max_px` 160..1280 and `quality` 1..100 are clamped and reported

## One session, both domains

```js
// code mode: a typed call per schema
await browser_navigate({ url: "http://localhost:3000" });
const snap = await browser_snapshot();
await browser_click({ ref: "@e12", button: "left" });
await browser_screenshot({ format: "png", fullPage: true });

const windows = await desktop_list_windows();
await desktop_do({ hwnd: windows[0].hwnd, action: "invoke", name: "Install" });
```

## Compatibility

hand serves 45 tools: 36 browser tools (25 mapped one-to-one from Gladius plus `browser_context`, `browser_wheel`, `browser_drag`, `browser_form`, `browser_download`, `browser_assert`, `browser_audit`, `browser_trace`, `browser_metrics`, `browser_run`, `browser_clipboard`) and 9 desktop tools (Puppet's 7 plus `desktop_record` and `desktop_text`). Names are prefixed, bodies are the pins'. A client migrating from either engine has a one-to-one mapping. Intentional differences, fifteen description rewrites and one property-description rewrite included, are declared in `baseline/declared-additions.json`; `tests/discovery.rs` asserts them against the committed floor and `baseline/scripts/compare-catalog.mjs` recaptures it independently. The 45 is the live hand catalog a user gets; the 32 in `baseline/hand-catalog.json` (`tools: 32`) is the pinned engine floor (25 Gladius browser + 7 Puppet desktop) that the comparison check diffs against.

An earlier release added `selector` as an alias for `element`, a `void` flag on `browser_evaluate`, a generated parameter index in `initialize.instructions`, a 1440x900 owned-launch viewport echoed by navigate/snapshot/screenshot, screenshot `freeze`, `waitForStable`, `force` and `scale` with motion evidence and jpeg/webp `size`, and the `browser_run` ordered batch. `format`, `quality` and `fullPage` were already present before that; discovery was the gap. This release adds `browser_metrics`, `browser_clipboard`, opt-in trace video and `desktop_record`; see `CHANGELOG.md`. Known limits are named in `docs/CAPABILITIES.md`.

Engine versions and source pins live under `sources` in `baseline/pins.json` and in the table in `docs/COMPATIBILITY.md`; both engines are MIT, credited in `THIRD-PARTY-NOTICES.md`.

## Compared

| | hand | Playwright MCP | Chrome DevTools MCP |
| --- | --- | --- | --- |
| Browser automation | yes | yes | yes |
| Windows desktop control | yes | no | no |
| One connection for both | yes | - | - |
| No pointer steal | yes | - | - |
| Single Rust binary | yes | no | no |

## Configure it

No flag serves MCP: `hand` with no argument is `hand mcp`. The other subcommands are `doctor`, `--version` and `--help`.

| Variable | Default | Effect |
| --- | --- | --- |
| `GLADIUS_CDP_URL` | unset | Attach to an engine you already run instead of launching one. hand does not launch, kill or sweep it, and closes only pages it created. |
| `HAND_DEBUG` | unset | Print engine diagnostics to stderr. Off by default: a healthy run is silent. |

With no override, `browser_*` launches the pinned Chrome-for-Testing `chrome.exe` from the per-user cache under `gladius/chromium/<pin>` on first use, in a private temporary profile, attached to a kill-on-close job.

## Requirements

- Windows 10/11 x64. The desktop domain is Win32 and UI Automation; there is no other platform.
- An MCP client that speaks stdio.
- The first browser call provisions the pinned Chrome-for-Testing browser; later runs reuse it. Rust is needed to build, not to run.

## Development

```powershell
cargo test                                  # hand end-to-end suite
cargo test -p browser-engine                # vendored Gladius unit tests
cargo test -p desktop-engine -- --skip live_ # vendored Puppet unit tests
node baseline/scripts/compare-catalog.mjs --serve target\debug\hand.exe --baseline hand
node npm/release.mjs --check                # packaged artifact, from its own bytes
```

The live browser test starts a loopback fixture and drives inspect, act and verify; the desktop test enumerates real windows and inspects one read-only while the foreground window and pointer stay put. Vendored engine sources are MIT, pinned and listed in `THIRD-PARTY-NOTICES.md`.

## Status

**Experimental**: pre-release; interfaces may change.

Three commits in this history carried the local harness seed: `a0bdbe5`, `3295432` and `f1013fa`. They remain reachable objects. Leaving them was deliberate: they contain no secret, and a copy of the seed is kept in the harness archive. The seed files stopped being tracked at `f08da64`.

## Links

- [Issues](https://github.com/nathwn12/hand/issues)
- [Releases](https://github.com/nathwn12/hand/releases)
- [Releasing](docs/RELEASING.md)
- [Capabilities](docs/CAPABILITIES.md)
- [Compatibility](docs/COMPATIBILITY.md)
- [Third-party notices](THIRD-PARTY-NOTICES.md)
- [MIT](LICENSE)

<p align="center"><sub>Built by nathwn12</sub></p>
