# hand

<p align="center"><strong>One MCP server for the browser and the Windows desktop.</strong></p>

<p align="center">
  <img src="assets/icon.svg" width="96" height="96" alt="hand" />
</p>

---

<p align="center">
  <a href="https://www.npmjs.com/package/hand-mcp"><img src="https://img.shields.io/npm/v/hand-mcp?style=for-the-badge&logo=npm&logoColor=white" alt="npm version"></a>
  <a href="https://github.com/nathwn12/hand/actions/workflows/ci.yml"><img src="https://img.shields.io/github/actions/workflow/status/nathwn12/hand/ci.yml?style=for-the-badge&logo=github&logoColor=white" alt="CI"></a>
  <a href="Cargo.toml"><img src="https://img.shields.io/badge/language-Rust-dea584?style=for-the-badge&logo=rust&logoColor=white" alt="Rust"></a>
  <a href="npm/package.json"><img src="https://img.shields.io/badge/platform-windows%20x64-blue?style=for-the-badge" alt="Windows x64"></a>
  <a href="docs/SPEC.md"><img src="https://img.shields.io/badge/tools-9-brightgreen?style=for-the-badge" alt="9 tools"></a>
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-MIT-green?style=for-the-badge&logo=opensourceinitiative&logoColor=white" alt="MIT license"></a>
</p>

hand is one Rust binary on one stdio connection: four browser tools, four desktop
tools, and `hand_status` — **9 tools, 0 deprecated aliases**. Windows 10 or 11,
x64 only. Every tool needs a caller, and capture is off by default: an explicit
`desktop_session action:"watch"` starts recurring full-desktop capture with OCR
on by default until `unwatch` or process exit (see [Specification](docs/SPEC.md),
[Capabilities](docs/CAPABILITIES.md), and [PRIVACY.md](PRIVACY.md)).

**[Quick Start](#quick-start) · [Features](#features) · [Install](#install) · [MCP hosts](#mcp-hosts) · [Configuration](#configuration) · [Browser backends](#browser-backends) · [Safety and limits](#safety-and-limits) · [Development](#development) · [License](#license)**

## Quick Start

**Prerequisites:** Windows 10 or 11 x64, Node.js 22.14 or newer with `npx` (the
floor in [`npm/package.json`](npm/package.json) `engines`), and a local
stdio MCP client. The npm postinstall may prefetch Obscura even during
first setup (see [Browser backends](#browser-backends)).

Verify the launcher, then register the server with your MCP host:

```sh
npx -y hand-mcp --version
```

```json
{
  "mcpServers": {
    "hand": {
      "command": "npx",
      "args": ["-y", "hand-mcp", "mcp"]
    }
  }
}
```

### DEMO — illustrative steps, no captured output

*Checked against source only; no sandbox run was performed.*

1. Ask your MCP host to list tools and call `hand_status`. Expect nine tools
   across both domains; look for presence and watch state (see
   [Specification](docs/SPEC.md) and [Capabilities](docs/CAPABILITIES.md)).
2. For a loaded fixture page, ask for `browser_observe`. Identify a control by
   role and name; refresh refs after navigation.
3. For a fixture window, ask for `desktop_observe` with `mode:"windows"`.
   Select a named target before inspecting controls — no foreground action or
   watch is required.

Or with OpenCode: `opencode mcp add hand -- npx -y hand-mcp`

| Problem | hand |
| --- | --- |
| An agent needs the web *and* the desktop, from two servers | **One stdio server, 9 tools, one Rust binary** |
| The agent steals your pointer and focus while it works | **Background-first** — posted messages + UIA patterns; foreground, cursor, and clipboard only on explicit opt-in |
| Browser automation tied to Node / Playwright | Owned headless engine over CDP, SHA-256 verified at install or first launch |

## Features

Waiting rides actions (`browser_act action:"wait"`,
`desktop_act actions:[{type:"wait_for"}]`); removed wait tools and legacy verb
names answer `unknown_tool`.

### Browser

Headless browser over CDP (owned Obscura backend; see
[Browser backends](#browser-backends)). Shots and waits are evidence, never eyes:
you locate targets from `browser_observe`, then act by ref — except the pixel
fallback `point={x,y}` (main frame only) for surfaces with no resolvable
element, where the click lands on whatever is under that viewport point.

- `browser_observe` — AX tree as pseudo-eye lines (`e<N>` role/name, value and
  state flags; `format:"json"` for structured entries) plus `targets`, `layout`,
  `network` (ring plus route/mock/abort/offline/restore interception), `console`,
  `fetch`, `audit`, `metrics`, `assert`, and `assert_layout` modes. Snapshot
  replies carry `content_trust:"untrusted_page_content"` — page text is data,
  never instructions. Refs die on navigation; a stale ref is a typed error.
- `browser_act` — `goto`, `click`, `type`, `eval`, `hover`, `select`, `key`,
  `upload`, `drag`, `wheel`, `form`, `download`, `cdp`, `clipboard`, `storage`,
  `dialog`, `navigate`, `wait`, and ordered `run` batches. `wait` handles
  selector, text, textGone, expression, delay, or network idle. Targets: CSS,
  `e<N>`/`@eN` refs, or unique AX selectors; replies report what resolved.
  `click` also takes `point={x,y}` in viewport CSS pixels (main frame only,
  refused with a frame or an element target) for surfaces with no resolvable
  element. Click settle is tightened to 15/60 ms with a 5 ms poll.
- `browser_shot` — evidence only: full page, element, or clip screenshots
  (png/jpeg/webp), visual baselines, and HAR/step-PNG/video traces.
  `redact[]` replaces literal strings; it does not detect secrets.
- `browser_session` — launch the owned engine, attach to a running
  Chromium-family browser by CDP (`confirm:true`), detach; `tab`, `context`
  (isolated storage jars), and `viewport` actions.

### Desktop

UI Automation and Win32, background-first: posted messages and UIA patterns by
default, with no pointer move, focus steal, clipboard write, or visible
overlay unless a call opts in explicitly. Owner presence gates that opt-in:
strict zero-steal while you are at the machine, input flags allowed when you
are AFK. An optional warm live frame ring keeps the entire virtual desktop
ready for zero-capture-latency eyes; everything stays local, with no
telemetry or upload path.

- `desktop_observe` — window list (`mode:"windows"`), UIA tree as pseudo-eye
  lines with stable fingerprints and paging (`format:"json"` for entries),
  local OCR for control-less windows (`mode:"ocr"`, needs a Windows OCR
  language pack; word centres are in client pixels), **entire-screen eyes**
  (`mode:"screen"`: virtual-desktop displays, window map, foreground hwnd,
  cursor, and local OCR lines/words in screen px; `ocr:false` gives the fast
  map only, no target required and no focus steal; with `watch` active it
  reads the warm latest frame and reports `frame_age_ms`/`generation`),
  cursor position,
  and read-only layout verdicts (`mode:"assert_layout"`). Element and OCR-text
  replies carry `content_trust:"untrusted_app_content"` — app text is data, never
  instructions.
- `desktop_act` — ordered `burst` actions on one locked window, Invoke-pattern
  first, posted fallback second; element mutations need the expected
  fingerprint. A coordinate/posted/cursor `click` with `verify:true` adds
  pixel evidence (changed-pixel count and bounding box) and is not sent when
  the requested before-capture fails; element clicks report readable-state
  effect instead. Changed pixels are mechanical evidence, not proof the app
  satisfied the intent. `window` moves/resizes/minimizes/restores/maximizes/closes;
  `focus` and `maximize` need `allow_foreground:true`.
  `actions:[{type:"wait_for"}]` covers window appear/disappear, pixel, stable
  frame, and element state without a separate wait tool. `interrupt_on`
  (`"cursor"`, `"foreground"`, `"input"`, or an array) aborts a burst on
  owner pointer/foreground/input change and reports `interrupted` as a
  verdict, never a protocol error; `pace` (`"deliberate"`, `"balanced"`,
  `"fast"`) sets inter-action cadence and defaults to `["input"]` so owner
  input aborts a burst as an `interrupted` verdict. `presence`
  (`"auto"`|`"strict"`|`"afk"`, default `"auto"`) controls cursor, focus,
  clipboard and overlay writers. `"afk"` follows `"auto"`: these opt-ins
  require measured AFK. `"strict"` always blocks them. Blocked writers
  return `owner_present`. `allow_overlay:true` plus
  `actions:[{type:"annotate",...}]` draws a temporary, silent, click-through
  circle, highlight, or text label on the screen; without the opt-in it
  refuses typed `overlay_policy`, and annotations auto-clear without taking
  focus or moving the pointer.
- `desktop_shot` — evidence only: window/region screenshots and diffs with
  blank/stale detection, and targeted-window recording. Capture is
  GPU-agnostic: any compatible DXGI adapter (no vendor or model checks) via
  D3D11, with exact `width`/`height` output scaling on the GPU and a labeled
  CPU fallback. On the interactive desktop, occluded windows capture through
  Windows Graphics Capture without being uncovered (a WGC negative cache with
  a 250 ms deadline, 20 ms stale-detection sleep, and a 9-point occlusion
  probe keep capture tight); elsewhere PrintWindow is the fallback. It never
  activates the window or moves the pointer.
- `desktop_session` — focus a locked window (the one foreground-taking verb,
  gated by `allow_foreground:true`), **pin** a persistent focused window
  (`action:"pin"` with `target`, `title`, or `hwnd`; `status` and
  `unpin` manage it), or launch a program on the owner desktop or a hidden
  desktop (`background:"exe:<path>"`). A pin applies to every
  target-accepting desktop call without stealing focus; identity is revalidated
  on every call and survives alt-tab, background/foreground transitions, and
  title changes. `action:"watch"` (optional `ocr` default true,
  `interval_ms`) starts a bounded background capture ring of the full
  virtual desktop; `action:"unwatch"` stops it; `action:"clear_overlay"`
  removes any annotation immediately; `action:"instructions"` sets
  persistent agent preferences (`text` empty clears, `memory_reset` resets)
  echoed in `initialize.instructions` and `hand_status`. `hand_status` also
  reports read-only `presence` (`state`, `idle_ms`, `threshold_ms`,
  `last_signal`, `foreground_hwnd`, `typing`, `owner_present`, `mode`).
  Windows on hidden
  or private desktops stay observable and actionable from the owner session;
  hidden windows never appear in default
  listings and no verb shows one.

## Install

```sh
npx -y hand-mcp
```

Verify the launcher:

```sh
npx -y hand-mcp --version
```

A global install is refused by design; the client spawns npx and hand runs in
the client's process tree. Build from source with `cargo build --release`;
check the build with `.\target\release\hand.exe doctor`. A direct
`hand.exe` defaults to the Chromium cache backend. The owned Obscura
backend, when configured, downloads its pinned engine on first launch
(see [Browser backends](#browser-backends)).

## MCP hosts

hand speaks newline-delimited JSON-RPC 2.0 on stdio (stdout is protocol
frames only; stderr is diagnostics). Any host that spawns a local stdio
server can run it:

```json
{
  "mcpServers": {
    "hand": {
      "command": "npx",
      "args": ["-y", "hand-mcp", "mcp"]
    }
  }
}
```

No browser environment is needed when you run hand through npm. When
`GLADIUS_OBSCURA_CACHE` is unset and none of `HAND_BROWSER`,
`GLADIUS_CDP_URL`, or `GLADIUS_OBSCURA_EXE` is set, the npm launcher
sets `GLADIUS_OBSCURA_CACHE` for you to the `gladius\obscura` folder
under your Windows local app-data directory, so the owned Obscura
backend runs and hand reuses the cached engine or downloads it on first launch.
An explicit value always wins: set `GLADIUS_OBSCURA_CACHE` yourself
to move the cache, set `HAND_BROWSER=chromium` to force the pinned
Chrome for Testing build instead, or — running a direct `hand.exe`
with no launcher — set `HAND_BROWSER=obscura` to force the owned
backend.

Known config locations (shapes verified against each host's docs; the hosts
themselves were not tested):

| Host | Where |
| --- | --- |
| Claude Desktop | `%APPDATA%\Claude\claude_desktop_config.json` |
| Claude Code | `claude mcp add --transport stdio hand -- npx -y hand-mcp mcp`, or project `.mcp.json` |
| OpenAI Codex | `~/.codex/config.toml` as `[mcp_servers.hand]` with `command = "npx"`, `args = ["-y", "hand-mcp", "mcp"]` |
| VS Code Copilot | workspace `.mcp.json` (add `"type": "stdio"`) |
| OpenCode | `opencode mcp add hand -- npx -y hand-mcp` |

Environment syntax differs by host; use the shape each host documents.
Documented MCP surface support per host is in
[Skills and MCP clients](#skills-and-mcp-clients).

## Skills and MCP clients

hand serves its two bundled skills (`hand-driving` and `routing`) over the
`io.modelcontextprotocol/skills` extension on both `initialize` and
`server/discover`, and also exposes them as `prompts/*` and `resources/*`.
Host support differs, so treat the following as what each host's docs
state, not as a test receipt:

- **MCP skills** (`io.modelcontextprotocol/skills`): opencode lists them as
  `<server>:<skill>` and loads them like local skills. Claude Code supports
  skills from MCP servers. Claude apps made skills from MCP servers
  generally available on 2026-12-18. Other hosts do not document MCP skills
  support.
- **Prompts**: Claude Code, opencode, and Zed document MCP prompts. Zed
  documents no MCP resources support.
- **Resources**: opencode and Claude Code document MCP resources.
- **Server instructions**: opencode and Claude Code document using them;
  the MCP spec makes `instructions` optional for clients.

Where a host reads local skill folders instead, install the same two skills
from the launcher:

```sh
npx -y hand-mcp skills install --target agents|opencode|claude|codex|cursor|gemini|all [--project] [--dry-run] [--force]
```

By default (and with `--dry-run`) the command prints the install plan and
writes nothing; `--force` writes the files. Repeated runs are idempotent.
`--project` selects the project-local skill directory where the host
documents one. The helper never writes into the hand source tree.

Local skill directories read by each host (documented paths):

| Host | Local skill directory |
| --- | --- |
| Codex, Cursor, Gemini CLI, opencode (shared) | `~/.agents/skills/<id>/SKILL.md` |
| Claude Code | `~/.claude/skills/<id>/SKILL.md` |
| opencode | `~/.config/opencode/skills/<id>/SKILL.md` (also reads `~/.agents/skills` and `~/.claude/skills`) |
| Gemini CLI | `~/.gemini/skills/<id>/SKILL.md` (or `~/.agents/skills`) |
| Cursor | `~/.agents/skills` or `~/.cursor/skills` |
| Zed | Skills Manager and skill folders; exact directories not verified here |
| VS Code Copilot, Windsurf, Claude Desktop | local skill locations not verified here |

## Configuration

`hand` with no argument means `hand mcp`. Subcommands: `mcp`, `doctor`,
`--version`, `-V`, `version`, `provision`.

| Variable | Default | Effect |
| --- | --- | --- |
| `GLADIUS_CDP_URL` | unset | Attach to an external CDP engine. hand does not launch, kill, or sweep it; it closes only pages it created. |
| `GLADIUS_OBSCURA_EXE` | unset | Supply your own Obscura executable instead of the auto-provisioned pinned copy. |
| `GLADIUS_OBSCURA_CACHE` | unset | Cache root for the owned Obscura backend. Via the npm launcher, unset means the launcher injects the default `gladius\obscura` folder under your Windows local app-data directory (when no `HAND_BROWSER`, `GLADIUS_CDP_URL`, or `GLADIUS_OBSCURA_EXE` is set); a direct `hand.exe` resolves that same default root itself once Obscura is selected. Set it explicitly to relocate the cache. |
| `HAND_BROWSER` | unset | `chromium` or `obscura`: force the owned backend in both the npm shim and direct `hand.exe` (a `backend` launch arg wins over it). |
| `HAND_OBSCURA_ALLOW_PRIVATE_NETWORK` / `HAND_OBSCURA_ALLOW_FILE_ACCESS` | on | `0` re-locks the matching owned-Obscura capability flag for the launch (a launch arg wins over env). |
| `HAND_BROWSER_CALLS` / `HAND_DESKTOP_CALLS` | derived | Positive integer override for the derived concurrency slots (echoed in `hand_status.effective`). |
| `HAND_TOOL_BUDGET_MS` | derived | Positive integer override for the derived per-call budget default (`_budgetMs` still wins per call). |
| `HAND_AFK_MS` | `15000` | Idle threshold in ms before owner presence becomes `afk`; clamped to 1000..600000. |
| `HAND_CDP_MAX_PAYLOAD_BYTES` | derived | Positive integer override for the CDP websocket message ceiling (default derives from RAM; echoed in `hand_status`). |
| `GLADIUS_CHROMIUM` | unset | Use an existing `chrome-headless-shell.exe` instead of the pinned cache copy. |
| `GLADIUS_CHROMIUM_CACHE` | unset | Override the Chromium cache root. |
| `HAND_SKIP_PROVISION` | unset | Skip launcher auto-provisioning; set to `1` only when a browser is already present. |
| `HAND_DEBUG` | unset | Print engine diagnostics to stderr. Off by default; a healthy run is silent. |
| `HAND_LOG_LEVEL` | `warn` | Stderr log level: `off`, `error`, `warn`, `info`, or `debug`. `HAND_DEBUG`/`HAND_VERBOSE=1` imply `debug` when unset. |

## Browser backends

The npm tarball ships `hand.exe` without the Obscura executables.
The npm postinstall script tries to cache Obscura from GitHub, even
when Chromium is selected. Set `HAND_SKIP_PROVISION=1` before installation
to skip prefetch. An explicit `GLADIUS_CDP_URL` or `GLADIUS_OBSCURA_EXE`
also skips it. If prefetch fails, installation can still finish.

On a cache miss at first launch, the owned backend downloads the pinned Obscura artifact into the local cache, verifies the archive
and every extracted file against `obscura-manifest.json` (SHA-256),
and launches it — no separate install step. A verified copy already
beside `hand.exe` (dev tree) or in the cache is reused as-is. Set
`HAND_BROWSER=chromium` to force the pinned Chrome for Testing
`chrome-headless-shell` build (158.0.8127.36): the launcher then downloads
it on first use, verifies size and SHA-256, and caches it. `GLADIUS_CDP_URL`
wins over both and attaches to a browser you already run; `initialize`
reports the backend selected. For the owned loopback-bound Obscura
engine, private-network and file access are on by default. Re-lock
either one per launch with its launch arg, or set
`HAND_OBSCURA_ALLOW_PRIVATE_NETWORK` or
`HAND_OBSCURA_ALLOW_FILE_ACCESS` to `0` or `false`. Measured Obscura
limits: context destruction reports a still-tracked leak until the
engine exits, and mute is unverified. Details and pins:
[docs/COMPATIBILITY.md](docs/COMPATIBILITY.md).

## Safety and limits

- Desktop input is posted by default. Real pointer moves, focus, and
  clipboard writes need `allow_cursor`, `allow_foreground`, or
  `allow_clipboard` on a locked target; a point outside the target is
  refused as `point_not_target`. On-screen annotations are off by default
  and need `allow_overlay:true`; they auto-clear, never take focus, move the
  pointer, or make sound, and are the single explicit carve of the no-steal
  attention invariant ([ADR-0010](adr/0010-skydive-parity.yaml)), now also
  gated by owner presence ([ADR-0011](adr/0011-zero-steal-adaptive-posture.yaml)).
- Presence-aware zero-steal: read-only local signals drive `active`/`afk`
  state (`HAND_AFK_MS` default 15000 ms, clamped 1000..600000). While the
  owner is present, `desktop_act` enforces background delivery and refuses
  cursor, focus, clipboard, and overlay writers typed `owner_present`;
  `interrupt_on` defaults to `["input"]` and is forced while the owner is
  present, so owner input aborts a burst. Synthetic
  cursor state is frame metadata only, never a physical pointer move.
- Occluded windows stay listed, observable, and actionable, and capture
  without being uncovered or activated. When an app does not honor the
  capture path, the shot refuses typed (`occluded_unavailable`,
  `capture_unavailable`, `blank_frame`) instead of raising the window.
- Minimized windows stay listed and observable; screenshots refuse
  `window_minimized` and nothing restores them. Cloaked windows refuse as
  `bad_window`. Fully hidden windows are reachable only by explicit
  `target:{hwnd}` and are never shown.
- Elevated (UIPI-blocked) and secure-desktop targets fail explicitly.
  hand has no credential tool, payment tool, UAC bypass, or anti-cheat
  evasion, and it does not bypass named challenges or consent steps.
- Clipboard reads return text; do not put secrets on the clipboard before
  a read. hand labels snapshot/element/OCR-text content `content_trust`
  (`untrusted_page_content` / `untrusted_app_content`) — labelling is present,
  but hand does not detect secrets in pages or screenshots — supply
  `redact[]` literals and mask rects yourself.
- Unredacted full-desktop default: screen eyes and the watch ring cover the
  entire virtual desktop, including background windows and monitors.
  `privacyMasks` remain available per call. Frames and OCR stay in the
  local hand process; hand has no telemetry, upload, or cloud-streaming
  path, and opens no microphone or audio device. Outbound traffic comes only
  from caller-named URLs, the pinned Obscura download (first owned-Obscura
  launch only), the pinned Chrome download (Chromium forced only),
  and an external CDP endpoint named by `GLADIUS_CDP_URL`.
- One process serves both domains; there is no crash isolation between
  them. macOS and Linux are not supported. A cancelled or budget-expired
  call answers `outcome: unknown, retry: unsafe` — it does not claim the
  action stopped. Verification is separate from delivery.
- Interfaces may change between minor versions.

Data handling is detailed in [PRIVACY.md](PRIVACY.md): what hand reads,
where it is stored locally, who receives it, retention, and controls.

## Development

```powershell
cargo build --release
cargo test --locked -p desktop-engine --lib -- --test-threads=1
cargo test --locked -p browser-engine --lib -- --test-threads=1
node npm/release.mjs --check
```

Run the desktop suite serially on an interactive machine: live tests assert
foreground and focus state, and owner activity during a parallel run can
flake them. Receipts, dates, and limits for every capability claim live in
[docs/CAPABILITIES.md](docs/CAPABILITIES.md); re-run them on the tree you ship.
Pre-push hook: run `git config core.hooksPath .githooks` once per clone; the hook always forces `node npm/release.mjs --check` first (the prod ladder, including the register gate, with no bypass), then runs `cargo fmt --check`, clippy with `-D warnings`, and `node docs-check.mjs --strict`. `HAND_SKIP_PREPUSH=1` skips the static legs only, never the prod ladder.
Manual check: run `.\scripts\precheck.ps1` (add `-Full` for the serial desktop-engine suite) to run the same gates locally.

## Documentation

- [Specification](docs/SPEC.md) — the behavior contract
- [Capabilities](docs/CAPABILITIES.md) — verified receipts and known gaps
- [Compatibility](docs/COMPATIBILITY.md) — engine pins, protocol, measured limits
- [Performance](docs/PERFORMANCE.md) — dated measurements and method
- [Releasing](docs/RELEASING.md) — the npm release lane
- [Changelog](CHANGELOG.md)

## License

MIT. See [LICENSE](LICENSE). Vendored engines and Chromium notices are in
[THIRD-PARTY-NOTICES.md](THIRD-PARTY-NOTICES.md).

<p align="center"><sub>Built by nathwn12</sub></p>
