<p align="center">
  <img src="assets/icon.svg" width="120" height="120" alt="hand" />
</p>

<h1 align="center">hand</h1>

<p align="center"><strong>One MCP server for the browser and the Windows desktop.</strong></p>

<p align="center">
  <a href="https://www.npmjs.com/package/hand-mcp"><img src="https://img.shields.io/npm/v/hand-mcp" alt="npm version"></a>
  <img src="https://img.shields.io/badge/platform-windows%20x64-blue" alt="Windows x64">
  <img src="https://img.shields.io/badge/tools-11-brightgreen" alt="11 tools">
  <img src="https://img.shields.io/badge/license-MIT-green" alt="MIT license">
</p>

hand is one Rust binary on one stdio connection. It serves 11 tools: five browser tools, five desktop tools, and `hand_status`. The 46 pre-v2 names remain as deprecated aliases for one release; each alias routes to its new tool and answers with a `deprecated:true` marker naming the replacement. It runs on Windows 10 or 11, x64.

The browser domain drives headless Chrome over CDP. The desktop domain reads Windows through UI Automation and Win32. Both domains share one MCP session.

## What hand can see and do

Every tool below needs a caller. hand does not capture, read, or send anything on a timer.

### Browser: 5 tools

- Observe by meaning: `browser_observe` reads the page as pseudo-eye compact lines (`e<N>` role and name, with value and disabled flags) and answers by `mode`: `ax`, `targets`, `layout`, `network`, `console`, `fetch`, `audit`, `metrics`, `assert`, `assert_layout`. References die on navigation. A stale reference fails with a typed error. `format:"json"` keeps the structured entries.
- Act: `browser_act` with `action` set to `goto`, `click` (left, right, middle, double), `type`, `eval`, `hover`, `select`, `key`, `upload`, `drag`, `wheel`, `form`, `download`, `cdp`, `clipboard`, `storage`, `dialog`, or `navigate`. Legacy sub-actions ride `subAction`. Targets accept CSS, bare `e<N>` refs, `@eN` refs, or unique AX selectors; each reply reports what it resolved. `action:"run"` (or `steps[]` alone) runs an ordered batch with per-step evidence. Downloads write to a caller-supplied absolute directory and report SHA-256 and MIME. `fetch` mode is a plain HTTP GET that the caller names, with no browser.
- Capture network: `browser_observe` mode `network` reads a CDP ring capped at 500 entries with `get`, `drain`, and `clear`. It also intercepts traffic with `route`, `mock`, `abort`, `offline`, and `restore`. Rules are scoped per context and removed at teardown.
- Prove and shoot evidence: `browser_observe` modes `assert` (`dom`, `text`, `url`, `ax`, and `network`), `assert_layout`, `layout`, and `audit` (four checks per viewport; not a full WCAG audit or a screen-reader verdict) and `metrics` (measured timings and Web Vitals; missing values stay `null` with a reason). `browser_shot` captures evidence only, never to locate a click: `screenshot` covers the whole page, one element, or a clip, in png, jpeg, or webp; `baseline` keeps visual regression baselines; `trace` writes a HAR 1.2 bundle, deterministic step PNGs, and an optional MJPEG AVI from a CDP screencast. `redact[]` replaces literal strings and counts each one. It does not detect secrets.
- Lifecycle: `browser_session` launches the owned engine, attaches to a running Chromium-family browser by CDP endpoint (needs `confirm:true`), detaches, and carries the `tab`, `context`, and `viewport` actions. Named contexts have separate storage jars. `browser_wait` waits for a selector, text, an expression, a delay, or network idle. `browser_act` action `cdp` sends a raw CDP call, and action `clipboard` reads page clipboard text up to 1 MiB and writes text only with `allow_clipboard:true`. A write replaces the owner's Windows clipboard. hand calls no Windows clipboard API itself.

hand drives headless Chrome over CDP through its browser tools. Extension loading is not a published capability.

### Desktop: 5 tools

- `desktop_observe` mode `windows`: read-only hwnd, pid, exe, title, class, rects, dpi, and flags. An elevated window is flagged as UIPI-blocked.
- `desktop_observe` mode `tree` (the default): the UI Automation tree as pseudo-eye compact lines with stable fingerprints and 200-entry pages, or structured entries with `format:"json"`.
- `desktop_observe` mode `ocr`: local OCR for a window with no native controls. It probes UIA first. It needs a Windows OCR language pack. It returns word boxes, centre points, client and screen rects, dpi, and measured time. Mode `cursor` reads the pointer position. Mode `assert_layout` (or `checks` without a mode) gives read-only geometry verdicts over named elements of a locked window: exists, enabled, in-window, box with tolerance, overlaps, and offscreen.
- `desktop_act` action `burst`: ordered actions on one locked window, Invoke-pattern first. Element mutation needs an expected fingerprint. Real pointer, focus, and clipboard writes need explicit flags. Action `window` with `subAction` moves, resizes, minimizes, restores, maximizes, tops, or closes a window; `focus` and `maximize` need `allow_foreground:true`.
- `desktop_wait`: the burst `wait_for` verb on its own, for a window, a pixel, a stable frame, or an element state.
- `desktop_shot` is evidence only, never the eyes: `screenshot` and `diff` capture and compare windows with blank and stale detection, and `record` writes one targeted window to a playable MJPEG AVI. It does not activate the window, move the pointer, or touch the clipboard. `desktop_session` focuses a locked window (the one foreground-taking verb, gated by `allow_foreground:true`) or launches a program on the owner desktop or a hidden desktop.

## Defaults and non-capabilities

- Desktop input is posted by default. hand does not move the pointer, take focus, or write the clipboard without an opt-in.
- Occluded windows stay listed, observable, and actionable by posted messages, and they capture through PrintWindow to a memory DC without being uncovered or activated. When an app does not honor PrintWindow, the shot refuses typed (`occluded_unavailable` or `capture_unavailable`) instead of raising the window.
- Minimized windows stay listed and observable, but screenshots refuse `window_minimized` and no verb restores a minimized window to reach it. Cloaked windows refuse screenshots as `bad_window`. Fully hidden windows stay out of window listings and are reachable only by an explicit `target:{hwnd}`; no verb shows one.
- `desktop_act` burst uses `allow_cursor`, `allow_foreground`, and `allow_clipboard`. Its `window` action and `desktop_session` focus use `allow_foreground` for focus and maximize. A point outside the locked target is refused as `point_not_target`.
- Clipboard reads return text. Do not put secrets on the clipboard before a read. Blind clipboard and file transfer are goals, not current behavior.
- hand has no credential tool, payment tool, or UAC bypass. Do not pass credentials or payment data in tool arguments. Named challenges and consent steps are not bypassed. Elevated windows are not escalated. Secure-desktop capture is unverified.
- hand has no anti-cheat detection or bypass. Desktop input is posted by default, and real foreground input needs `allow_foreground`.
- hand has no telemetry or upload path. Outbound traffic comes from caller-named URLs, the pinned Chrome download (only when Chromium is forced; the bundled Obscura default downloads nothing), and an optional external CDP endpoint named by `GLADIUS_CDP_URL`. The host agent decides what to send to a model provider.
- hand does not detect secrets in page content or screenshots. Supply `redact[]` literals and mask rects yourself.
- One process serves both domains. Crash isolation between domains does not exist.
- macOS and Linux are not supported. Global install is not supported. The server belongs in the client's process tree.
- This is experimental, pre-release software. Interfaces may change.

## Install

Use the OpenCode command:

```sh
opencode mcp add hand -- npx -y hand-mcp
```

Or write the config yourself. The global OpenCode config is `%USERPROFILE%\.config\opencode\opencode.jsonc`.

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

The client spawns npx. npx runs the bundled binary. The server speaks newline-delimited JSON-RPC 2.0 on stdio. stdout carries protocol frames only. stderr carries diagnostics.

Check the launcher with `npx -y hand-mcp --version`.

Build from source with `cargo build --release`. Check the build with `.\target\release\hand.exe doctor`.

## Works with any MCP host

MCP defines a stdio transport. The client launches the server as a child process, writes newline-delimited JSON-RPC to stdin, and reads JSON-RPC from stdout. hand follows that contract. It speaks newline-delimited JSON-RPC 2.0 on stdio, and stdout carries protocol frames only. Any host that can spawn a local stdio server can run hand on Windows x64.

The blocks below use the launcher `npx -y hand-mcp mcp`. Verify it first:

```sh
npx -y hand-mcp --version
```

### Claude Desktop

File: `%APPDATA%\Claude\claude_desktop_config.json`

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

Restart Claude Desktop after editing the file.

#### Claude Code

CLI:

```sh
claude mcp add --transport stdio hand -- npx -y hand-mcp mcp
```

Project config, at `.mcp.json` in the project root:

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

The `--` separator keeps `-y` and `mcp` in the server argv. Claude Code asks for approval before it uses a project-scoped server.

#### OpenAI Codex

File: `~/.codex/config.toml`. Use `.codex/config.toml` in a trusted project for project scope.

```toml
[mcp_servers.hand]
command = "npx"
args = ["-y", "hand-mcp", "mcp"]
```

Codex shares this config across the CLI, the IDE extension, and the ChatGPT desktop app.

#### VS Code Copilot

File: workspace-root `.mcp.json`, or `~/.copilot/mcp-config.json` for all workspaces. The workspace-root `.mcp.json` location is Experimental and may need `chat.mcp.workspaceRootConfig.enabled`.

```json
{
  "mcpServers": {
    "hand": {
      "type": "stdio",
      "command": "npx",
      "args": ["-y", "hand-mcp", "mcp"]
    }
  }
}
```

Set `type` to `stdio` for a command in this host format.

> **Read this before you file an issue.**
> We verified these config shapes against the official docs for each host. We did not test hand on those hosts.
> hand runs on Windows 10 and 11 x64 only.
> Environment variable syntax differs by host. Use the `env` shape that the host documents.
> The first `mcp` start uses the bundled Obscura browser and downloads nothing. The pinned Chrome for Testing downloads only when Chromium is forced, then verifies its SHA-256 and caches it.
> No telemetry or external upload happens by default. Privacy details are in [PRIVACY.md](PRIVACY.md). The current repo states the rule in `docs/SPEC.md`.

Hosts not verified here: Cursor, Windsurf, Cline, Zed, Continue, and JetBrains AI Assistant. Their config is unknown for this pass. Check each host's own docs before you copy a block into it.

## Configuration

`hand` with no argument means `hand mcp`. The subcommands are `mcp`, `doctor`, `--version`, `-V`, and `version`.

| Variable | Default | Effect |
| --- | --- | --- |
| `GLADIUS_CDP_URL` | unset | Attach to an engine you already run. hand does not launch, kill, or sweep it. hand closes only pages it created. |
| `GLADIUS_CHROMIUM` | unset | Use an existing `chrome-headless-shell.exe` instead of the pinned cache copy. |
| `HAND_BROWSER` | unset | Set to `chromium` to force Chrome for Testing instead of the bundled Obscura default. |
| `HAND_SKIP_PROVISION` | unset | Skip launcher auto-provisioning. Set it to `1` only when a browser is already present. |
| `HAND_DEBUG` | unset | Print engine diagnostics to stderr. Off by default. A healthy run is silent. |

By default the owned browser is the paired Obscura browser bundled inside the npm tarball beside `hand.exe`; the first `mcp` start uses it and downloads nothing, and the server verifies every bundled file against `obscura-manifest.json` before launch. Set `HAND_BROWSER=chromium` to force the pinned Chrome for Testing `chrome-headless-shell` build (version 158.0.8127.36, at `chrome-headless-shell-win64/chrome-headless-shell.exe`); the launcher then downloads it on first use and verifies SHA-256. Full Chrome for Testing is also an opt-in fallback through `GLADIUS_CHROMIUM`.

## Browser backends

Obscura is the default when the bundled files are present, which is every normal install: the tarball ships the paired Obscura browser beside `hand.exe`, so the first start needs zero downloads. Set `HAND_BROWSER=chromium` to force Chrome for Testing instead. You can still supply your own Obscura with `GLADIUS_OBSCURA_EXE` or a cache with `GLADIUS_OBSCURA_CACHE`; the launcher points `GLADIUS_OBSCURA_EXE` at the bundled `obscura.exe` only when none of `GLADIUS_OBSCURA_EXE`, `GLADIUS_OBSCURA_CACHE`, or `GLADIUS_CHROMIUM` is set and `HAND_BROWSER` is not `chromium`. `GLADIUS_CDP_URL` still wins over both. `initialize` names the backend it selected.

Measured Obscura limits: private-IP navigation is blocked, context destruction reports a still-tracked leak until the engine exits, and mute is unverified. The pinned artifact is authenticated by the GitHub release asset digest, not a publisher signature, and no publisher signature is available. Chromium stays available as the forced fallback.

## Evidence and verification

Receipts, their dates, and their limits live in [docs/CAPABILITIES.md](docs/CAPABILITIES.md). Re-run them on the tree you ship.

```powershell
cargo test
cargo test -p browser-engine
cargo test -p desktop-engine -- --skip live_
node baseline/scripts/compare-catalog.mjs --serve target\debug\hand.exe --baseline hand
node fixtures/run-tasks.mjs
node npm/release.mjs --check
```

A cancelled or budget-expired call answers `outcome: unknown, retry: unsafe`. That reply does not claim the action stopped. Verification is separate from delivery.

## Data handling

hand runs locally. It keeps no account, no analytics SDK, and no hand-operated collection endpoint. Page content, screenshots, OCR text, window titles, and logs can contain private data. Those values go to the MCP client that spawned hand. What the host sends to a model provider is outside hand.

Read [PRIVACY.md](PRIVACY.md) for the data list, local storage paths, recipients, retention, and controls.

## Compatibility, limits, and releasing

- Windows 10 or 11, x64. Node 22.14 or newer runs the launcher. Rust 1.95 builds the source.
- The first browser start uses the bundled Obscura browser and downloads nothing. Only when Chromium is forced does the first start download the pinned Chrome for Testing from Google storage and verify its SHA-256; provisioning stages to a unique path under a lock the installer owns, re-verifies every cached file on reuse, and rolls back a failed placement.
- There is no self-update path. hand has no trust root for an in-place upgrade; a version change is a reviewed change to the pins.
- WebP screenshot `size` parsing is implemented but has not been checked against a live capture. Screenshot byte size has no fixed target.
- Attached external browsers survive a clean detach. A restore cut at the EOF drain bound is unverified.
- Engine pins and source versions are in `baseline/pins.json` and [docs/COMPATIBILITY.md](docs/COMPATIBILITY.md).
- Release history is in [CHANGELOG.md](CHANGELOG.md). The release process is in [docs/RELEASING.md](docs/RELEASING.md).

## License

MIT. See [LICENSE](LICENSE). Vendored engines and Chromium notices are in [THIRD-PARTY-NOTICES.md](THIRD-PARTY-NOTICES.md).

## Links

- [Issues](https://github.com/nathwn12/hand/issues)
- [Releases](https://github.com/nathwn12/hand/releases)
- [Capabilities](docs/CAPABILITIES.md)
- [Compatibility](docs/COMPATIBILITY.md)
- [Privacy](PRIVACY.md)
- [Third-party notices](THIRD-PARTY-NOTICES.md)
- [MIT](LICENSE)

<p align="center"><sub>Built by nathwn12</sub></p>
