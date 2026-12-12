<h1 align="center">hand-mcp</h1>
<p align="center"><strong>One MCP server for the browser and the Windows desktop.</strong></p>

<p align="center">
  <a href="https://www.npmjs.com/package/hand-mcp"><img src="https://img.shields.io/npm/v/hand-mcp" alt="npm version" /></a>
  <img src="https://img.shields.io/badge/platform-windows%20x64-blue" alt="Windows x64" />
  <img src="https://img.shields.io/badge/tools-46-brightgreen" alt="46 tools" />
  <img src="https://img.shields.io/badge/license-MIT-green" alt="MIT license" />
</p>

**Windows only.** hand-mcp runs on Windows 10 or 11, x64. macOS and Linux are not supported.

## Run it

```powershell
npx -y hand-mcp
```

Pin an exact version when you need a repeatable build:

```powershell
npx -y hand-mcp@0.6.10
```

Check the launcher with `npx -y hand-mcp --version`. A healthy run prints no terminal output during MCP work.

A global install is not supported. The server belongs in the client's process tree. `preinstall` refuses a global install. On npm 12 and newer, dependency install scripts are blocked by default, so `npm install -g` can still place the files. Use `npx -y hand-mcp` either way.

## Wire it to a client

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

The client spawns npx. npx runs the bundled binary. The server speaks newline-delimited JSON-RPC 2.0 on stdio. stdout carries protocol frames only.

## Works with any MCP host

MCP defines a stdio transport. The client launches the server as a child process and exchanges newline-delimited JSON-RPC over stdin and stdout. hand follows that contract. Any host that can spawn a local stdio server can run this package on Windows 10 or 11 x64.

For Claude Desktop, add this entry to `%APPDATA%\Claude\claude_desktop_config.json`:

```json
{
  "mcpServers": {
    "hand": {
      "command": "npx",
      "args": ["-y", "hand-mcp@0.6.10", "mcp"]
    }
  }
}
```

The GitHub README also has blocks for Claude Code, OpenAI Codex, and VS Code Copilot.

We verified those shapes against official docs and did not test each host. Windows x64 only. Host env syntax differs. The first `mcp` start downloads and verifies the pinned Chrome for Testing. No telemetry or external upload happens by default. See PRIVACY.md in the GitHub repo.

## Package contents and gates

The tarball contains `bin/hand-mcp.js`, `hand.exe`, `chromium-manifest.json`, `LICENSE`, and `README.md`. After staging, the tarball also includes `PRIVACY.md` and `THIRD-PARTY-NOTICES.md`.

The manifest declares Node `>=22.14.0`, `os: win32`, and `cpu: x64`. No compiler is needed to run the package. No install script downloads a browser. The launcher provisions Chrome when you start MCP.

npm renders this file as the package page. It is a copy, not the GitHub README. Use the absolute repository links below. Relative links in this file may not resolve on the package page.

## First start downloads Chrome

The pinned artifact is Chrome for Testing `chrome-headless-shell` 158.0.8127.36. The launcher reads `chromium-manifest.json`. On the first `mcp` start it downloads `chrome-headless-shell-win64.zip` from `storage.googleapis.com`, about 128 MB. It checks size and SHA-256, extracts with Windows `tar.exe`, and caches the result under `%LOCALAPPDATA%\gladius\chromium\158.0.8127.36-9655950d`. Later starts re-verify every cached file against the pin. Provisioning stages to a unique path under a lock the installer owns and rolls back a failed placement.

Two settings skip that download:

- `GLADIUS_CHROMIUM=<path>` points at an existing `chrome-headless-shell.exe`.
- `HAND_SKIP_PROVISION=1` skips auto-provisioning.

`npx -y hand-mcp provision` performs the download explicitly. `GLADIUS_CHROMIUM_CACHE` overrides the cache root. Full Chrome for Testing is an opt-in fallback through `GLADIUS_CHROMIUM`.

## Optional non-Chromium backend

Chromium is the default. Obscura is opt-in: set `GLADIUS_OBSCURA_EXE` to a user-supplied executable or `GLADIUS_OBSCURA_CACHE` to a user-supplied cache. No Obscura engine is bundled. `initialize` reports the selected backend.

Measured limits: private-IP navigation is blocked, context destruction reports a still-tracked leak until the engine exits, and mute is unverified. The pinned artifact is authenticated by the GitHub release asset digest, not a publisher signature. Chromium stays the default.

## Tools

One connection, two domains, 46 tools: 36 browser tools and 10 desktop tools.

Browser:

- Navigate and inspect: `browser_navigate`, `browser_snapshot` with stable `@eN` refs, `browser_targets`, `browser_tabs`, `browser_viewport`, `browser_dialog`, `browser_history`.
- Act: click with left, right, middle, or double; type; hover; select; key; upload; wheel; drag; ordered form batches.
- Network: `browser_network` reads a 500-entry CDP ring with `get`, `drain`, and `clear`. It also intercepts traffic with `route`, `mock`, `abort`, `offline`, and `restore`.
- Read and prove: evaluate, console, fetch text, storage, layout, layout assertions, DOM/text/URL/ax/network assertions, viewport audits with four measured checks and WCAG contrast evidence, visual baselines, screenshots in png/jpeg/webp.
- Artifacts and measurement: `browser_download` with SHA-256, `browser_trace` with HAR, step PNGs, and optional MJPEG AVI from a CDP screencast, `browser_metrics` with null reasons for missing values.
- Session: `browser_context` with named storage jars, raw `browser_cdp`, ordered `browser_run`, `browser_wait_for`, `browser_close`.
- Clipboard: `browser_clipboard` reads page text up to 1 MiB. A write replaces the Windows clipboard and needs `allow_clipboard:true`. hand calls no Windows clipboard API itself.

Desktop:

- `desktop_list_windows`, `desktop_elements`, `desktop_text`, `desktop_do`, `desktop_window`, `desktop_screenshot`, `desktop_diff`, `desktop_assert_layout`, `desktop_cursor`, `desktop_record`.

`desktop_text` runs local OCR after a UIA probe. It needs a Windows OCR language pack. `desktop_record` writes one targeted window to a playable MJPEG AVI. It does not activate the window, move the pointer, or touch the clipboard.

## Defaults and limits

Desktop input is posted by default. hand does not move the pointer, take focus, or write the clipboard without an opt-in. `desktop_do` uses `allow_cursor`, `allow_foreground`, and `allow_clipboard`. `desktop_window` uses `allow_foreground` for focus and maximize. A point outside the locked target is refused as `point_not_target`.

Clipboard reads return text. Do not put secrets on the clipboard before a read. Blind clipboard and file transfer are goals, not current behavior. hand has no credential tool, payment tool, or UAC bypass. Do not pass credentials or payment data in tool arguments. Elevated windows are reported as UIPI-blocked. Secure-desktop capture is unverified. hand has no telemetry or upload path. Three outbound paths are caller-driven: caller-named URLs, the pinned Chrome download, and an external CDP endpoint named by `GLADIUS_CDP_URL`.

Other limits:

- `GLADIUS_CDP_URL` attaches to a browser you already run. hand does not launch, kill, or sweep it. hand closes only pages it created.
- `HAND_DEBUG` prints engine diagnostics to stderr. It is off by default.
- WebP screenshot `size` is read from the encoded file. It has not been checked against a live capture. Screenshot byte size has no fixed target.
- Other pointer or foreground activity on the machine can still affect an observation. hand reports its own actions instead of trusting a raw flag.
- There is no self-update path. hand ships updates as new package versions; it has no trust root for an in-place upgrade.
- Status: experimental. Interfaces may change.

## Data handling

Read the privacy notice before you use hand on a machine with private data. It lists the data hand reads, the local cache and temporary profile, the recipients, retention, and the controls.

## Links

- [Repository README](https://github.com/nathwn12/hand#readme)
- [Privacy notice](https://github.com/nathwn12/hand/blob/main/PRIVACY.md)
- [Issues](https://github.com/nathwn12/hand/issues)
- [Version tags](https://github.com/nathwn12/hand/tags)
- [MIT license](https://github.com/nathwn12/hand/blob/main/LICENSE)
- [Third-party notices](https://github.com/nathwn12/hand/blob/main/THIRD-PARTY-NOTICES.md)
