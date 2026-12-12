<p align="center">
  <img src="assets/icon.svg" width="120" height="120" alt="hand" />
</p>

<h1 align="center">hand</h1>

<p align="center"><strong>One MCP server for the browser and the Windows desktop.</strong></p>

<p align="center">
  <a href="https://www.npmjs.com/package/hand-mcp"><img src="https://img.shields.io/npm/v/hand-mcp" alt="npm version"></a>
  <img src="https://img.shields.io/badge/platform-windows%20x64-blue" alt="Windows x64">
  <img src="https://img.shields.io/badge/tools-46-brightgreen" alt="46 tools">
  <img src="https://img.shields.io/badge/license-MIT-green" alt="MIT license">
</p>

hand is one Rust binary on one stdio connection. It serves 46 tools: 36 browser tools and 10 desktop tools. It runs on Windows 10 or 11, x64.

The browser domain drives headless Chrome over CDP. The desktop domain reads Windows through UI Automation and Win32. Both domains share one MCP session.

## What hand can see and do

Every tool below needs a caller. hand does not capture, read, or send anything on a timer.

### Browser: 36 tools

- Navigate and inspect: `browser_navigate`, `browser_snapshot`, `browser_targets`, `browser_tabs`, `browser_viewport`, `browser_dialog`, `browser_history`. Snapshots return stable `@eN` references. References die on navigation. A stale reference fails with a typed error.
- Act: `browser_click` (left, right, middle, double), `browser_type`, `browser_hover`, `browser_select`, `browser_key`, `browser_upload`, `browser_wheel`, `browser_drag`, `browser_form`. Each action reports what it resolved.
- Read: `browser_evaluate`, `browser_console`, `browser_fetch_text`, `browser_storage`. `browser_fetch_text` is a plain HTTP GET that the caller names. `browser_storage` reads cookies and web storage when called.
- Capture network: `browser_network` reads a CDP ring capped at 500 entries with `get`, `drain`, and `clear`. It also intercepts traffic with `route`, `mock`, `abort`, `offline`, and `restore`. Rules are scoped per context and removed at teardown.
- Prove: `browser_assert_layout`, `browser_layout`, `browser_visual`, `browser_assert`, `browser_audit`, `browser_screenshot`. `browser_assert` covers `dom`, `text`, `url`, `ax`, and `network`. `browser_audit` measures four checks per viewport. It is not a full WCAG audit or a screen-reader verdict. Screenshots cover the whole page, one element, or a clip, in png, jpeg, or webp.
- Save artifacts: `browser_download` writes to a caller-supplied absolute directory and reports SHA-256 and MIME. `browser_trace` writes a HAR 1.2 bundle, deterministic step PNGs, and an optional MJPEG AVI from a CDP screencast. `redact[]` replaces literal strings and counts each one. It does not detect secrets.
- Measure and batch: `browser_metrics` reports measured timings and Web Vitals. Missing values stay `null` with a reason. `browser_run` runs an ordered batch with per-step evidence.
- Isolate and reach the protocol: `browser_context` creates named browser contexts with separate storage jars. `browser_cdp` sends a raw CDP call. `browser_clipboard` reads page clipboard text up to 1 MiB and writes text only with `allow_clipboard:true`. A write replaces the owner's Windows clipboard. hand calls no Windows clipboard API itself.
- Wait and close: `browser_wait_for`, `browser_close`.

hand drives headless Chrome over CDP through its browser tools. Extension loading is not a published capability.

### Desktop: 10 tools

- `desktop_list_windows`: read-only hwnd, pid, exe, title, class, rects, dpi, and flags. An elevated window is flagged as UIPI-blocked.
- `desktop_elements`: UI Automation tree with stable fingerprints and 200-entry pages.
- `desktop_text`: local OCR for a window with no native controls. It probes UIA first. It needs a Windows OCR language pack. It returns word boxes, centre points, client and screen rects, dpi, and measured time.
- `desktop_do`: ordered actions on one locked window. Element mutation needs an expected fingerprint. Real pointer, focus, and clipboard writes need explicit flags.
- `desktop_window`: move, resize, minimize, restore, topmost, and close. `focus` and `maximize` need `allow_foreground:true`.
- `desktop_screenshot`, `desktop_diff`: capture and compare windows with blank and stale detection.
- `desktop_assert_layout`: read-only geometry checks on named elements of a locked window. Checks cover exists, enabled, in-window, box with tolerance, overlaps, and offscreen; the reply gives a verdict and per-check detail.
- `desktop_cursor`: read-only pointer position.
- `desktop_record`: record one targeted window to a playable MJPEG AVI. It does not activate the window, move the pointer, or touch the clipboard.

## Defaults and non-capabilities

- Desktop input is posted by default. hand does not move the pointer, take focus, or write the clipboard without an opt-in.
- `desktop_do` uses `allow_cursor`, `allow_foreground`, and `allow_clipboard`. `desktop_window` uses `allow_foreground` for focus and maximize. A point outside the locked target is refused as `point_not_target`.
- Clipboard reads return text. Do not put secrets on the clipboard before a read. Blind clipboard and file transfer are goals, not current behavior.
- hand has no credential tool, payment tool, or UAC bypass. Do not pass credentials or payment data in tool arguments. Named challenges and consent steps are not bypassed. Elevated windows are not escalated. Secure-desktop capture is unverified.
- hand has no anti-cheat detection or bypass. Desktop input is posted by default, and real foreground input needs `allow_foreground`.
- hand has no telemetry or upload path. Outbound traffic comes from caller-named URLs, the pinned Chrome download, and an optional external CDP endpoint named by `GLADIUS_CDP_URL`. The host agent decides what to send to a model provider.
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
> The first `mcp` start downloads the pinned Chrome for Testing, about 205 MB, then verifies its SHA-256 and caches it.
> No telemetry or external upload happens by default. Privacy details are in [PRIVACY.md](PRIVACY.md). The current repo states the rule in `docs/SPEC.md`.

Hosts not verified here: Cursor, Windsurf, Cline, Zed, Continue, and JetBrains AI Assistant. Their config is unknown for this pass. Check each host's own docs before you copy a block into it.

## Configuration

`hand` with no argument means `hand mcp`. The subcommands are `mcp`, `doctor`, `--version`, `-V`, and `version`.

| Variable | Default | Effect |
| --- | --- | --- |
| `GLADIUS_CDP_URL` | unset | Attach to an engine you already run. hand does not launch, kill, or sweep it. hand closes only pages it created. |
| `GLADIUS_CHROMIUM` | unset | Use an existing `chrome-headless-shell.exe` instead of the pinned cache copy. |
| `HAND_SKIP_PROVISION` | unset | Skip launcher auto-provisioning. Set it to `1` only when a browser is already present. |
| `HAND_DEBUG` | unset | Print engine diagnostics to stderr. Off by default. A healthy run is silent. |

Without an override, the owned browser is the pinned Chrome for Testing `chrome-headless-shell` build, version 158.0.8127.36, at `chrome-headless-shell-win64/chrome-headless-shell.exe`. The launcher downloads it on first use and verifies SHA-256. Full Chrome for Testing is an opt-in fallback through `GLADIUS_CHROMIUM`.

## Optional non-Chromium backend

Chromium is the default. Obscura is an optional non-Chromium backend, off unless you opt in: set `GLADIUS_OBSCURA_EXE` to a user-supplied executable, or `GLADIUS_OBSCURA_CACHE` to a user-supplied cache. hand does not bundle the Obscura engine. `initialize` names the backend it selected.

Measured Obscura limits: private-IP navigation is blocked, context destruction reports a still-tracked leak until the engine exits, and mute is unverified. The pinned artifact is authenticated by the GitHub release asset digest, not a publisher signature, and no publisher signature is available. Chromium stays the default until parity gates pass.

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
- The first browser start downloads the pinned Chrome for Testing, about 205 MB, from Google storage and verifies its SHA-256. Provisioning stages to a unique path under a lock the installer owns, re-verifies every cached file on reuse, and rolls back a failed placement.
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
