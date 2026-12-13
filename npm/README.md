<h1 align="center">hand-mcp</h1>
<p align="center"><strong>One MCP server for the browser and the Windows desktop.</strong></p>

<p align="center">
  <a href="https://www.npmjs.com/package/hand-mcp"><img src="https://img.shields.io/npm/v/hand-mcp" alt="npm version" /></a>
  <img src="https://img.shields.io/badge/platform-windows%20x64-blue" alt="Windows x64" />
  <img src="https://img.shields.io/badge/tools-11-brightgreen" alt="11 tools" />
  <img src="https://img.shields.io/badge/license-MIT-green" alt="MIT license" />
</p>

**Windows only.** hand-mcp runs on Windows 10 or 11, x64. macOS and Linux are not supported.

## Run it

```powershell
npx -y hand-mcp
```

Pin an exact version when you need a repeatable build:

```powershell
npx -y hand-mcp@0.8.0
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
      "args": ["-y", "hand-mcp@0.8.0", "mcp"]
    }
  }
}
```

The GitHub README also has blocks for Claude Code, OpenAI Codex, and VS Code Copilot.

We verified those shapes against official docs and did not test each host. Windows x64 only. Host env syntax differs. The first `mcp` start uses the bundled Obscura browser and downloads nothing. The pinned Chrome for Testing downloads only when Chromium is forced (see below). No telemetry or external upload happens by default. See PRIVACY.md in the GitHub repo.

## Package contents and gates

The tarball contains `bin/hand-mcp.js`, `hand.exe`, the bundled Obscura browser (`obscura.exe`, `obscura-worker.exe`, `vcruntime140.dll`, `vcruntime140_1.dll`), `obscura-manifest.json`, `chromium-manifest.json`, `LICENSE`, and `README.md`. After staging, the tarball also includes `PRIVACY.md` and `THIRD-PARTY-NOTICES.md`.

The manifest declares Node `>=22.14.0`, `os: win32`, and `cpu: x64`. No compiler is needed to run the package. No install script downloads a browser. The launcher uses the bundled Obscura by default and provisions Chrome only when Chromium is forced.

npm renders this file as the package page. It is a copy, not the GitHub README. Use the absolute repository links below. Relative links in this file may not resolve on the package page.

## First start uses the bundled Obscura browser

The tarball bundles the pinned Obscura v0.2.7 browser beside `hand.exe`. On the first `mcp` start the launcher sets `GLADIUS_OBSCURA_EXE` to that bundled `obscura.exe`, and the server verifies every bundled file against `obscura-manifest.json` before launch. Nothing downloads. Chromium remains available: set `HAND_BROWSER=chromium` or `GLADIUS_CHROMIUM=<path>` to force it, and the download below applies.

The pinned artifact is Chrome for Testing `chrome-headless-shell` 158.0.8127.36. The launcher reads `chromium-manifest.json`. When Chromium is forced, the first `mcp` start downloads `chrome-headless-shell-win64.zip` from `storage.googleapis.com`, about 128 MB. It checks size and SHA-256, extracts with Windows `tar.exe`, and caches the result under `%LOCALAPPDATA%\gladius\chromium\158.0.8127.36-9655950d`. Later starts re-verify every cached file against the pin. Provisioning stages to a unique path under a lock the installer owns and rolls back a failed placement.

Two settings skip that download:

- `GLADIUS_CHROMIUM=<path>` points at an existing `chrome-headless-shell.exe`.
- `HAND_SKIP_PROVISION=1` skips auto-provisioning.

`npx -y hand-mcp provision` performs the download explicitly. `GLADIUS_CHROMIUM_CACHE` overrides the cache root. Full Chrome for Testing is an opt-in fallback through `GLADIUS_CHROMIUM`.

## Browser backends

Obscura is the default when the bundled files are present, which is every normal install. The launcher points `GLADIUS_OBSCURA_EXE` at the bundled `obscura.exe` only when you have set none of `GLADIUS_OBSCURA_EXE`, `GLADIUS_OBSCURA_CACHE`, or `GLADIUS_CHROMIUM`, and `HAND_BROWSER` is not `chromium`. You can still supply your own pinned Obscura with `GLADIUS_OBSCURA_EXE` or a cache with `GLADIUS_OBSCURA_CACHE` (the cache must hold `0.2.7-be983b66/obscura.exe` beside its pinned siblings). `GLADIUS_CDP_URL` still wins over both and attaches to a browser you already run. `initialize` reports the selected backend.

Measured limits: private-IP navigation is blocked, context destruction reports a still-tracked leak until the engine exits, and mute is unverified. The pinned artifact is authenticated by the GitHub release asset digest, not a publisher signature. Chromium stays available as the forced fallback. Obscura is Apache-2.0; the full license text is in `THIRD-PARTY-NOTICES.md` and the pins are in `obscura-manifest.json`.

## Tools

One connection, two domains, 11 tools: five browser tools, five desktop tools, and `hand_status`. The 46 pre-v2 names remain as deprecated aliases for one release; each alias routes to its new tool and answers with a `deprecated:true` marker naming the replacement.

Browser (Obscura by default, Chrome over CDP when forced):

- `browser_observe`: page AX tree as compact `e<N>` lines with `@eN` refs, plus targets, layout, network, console, fetch, audit, metrics, and assert modes.
- `browser_act`: goto, click (left, right, middle, double), type, eval, hover, select, key, upload, drag, wheel, form, download, cdp, clipboard, storage, dialog, navigate, and ordered `run` batches.
- `browser_wait`: waits for a selector, text, an expression, a delay, or network idle.
- `browser_shot`: screenshots, visual baselines, and traces (HAR, step PNGs, optional MJPEG AVI). Evidence only, never to locate a click.
- `browser_session`: launch, CDP attach, detach, and tab, context, and viewport actions. Named contexts have separate storage jars.

Desktop, background-first through UI Automation and posted messages:

- `desktop_observe`: windows list, UIA tree, local OCR (after a UIA probe; needs a Windows OCR language pack), cursor position, and layout assertions.
- `desktop_act`: ordered burst on one locked window, Invoke-pattern first. Real pointer, focus, and clipboard writes need explicit opt-ins.
- `desktop_wait`: window, pixel, stable-frame, or element-state waits.
- `desktop_shot`: screenshot, diff, and targeted-window recording as evidence only. It does not activate the window, move the pointer, or touch the clipboard.
- `desktop_session`: locked-window focus (gated by `allow_foreground:true`) or program launch.

`hand_status` reports backend, provisioning, environment presence, and tool counts without launching anything.

## Defaults and limits

Desktop input is posted by default. hand does not move the pointer, take focus, or write the clipboard without an opt-in. `desktop_act` uses `allow_cursor`, `allow_foreground`, and `allow_clipboard`. Its `window` action and `desktop_session` focus use `allow_foreground` for focus and maximize. A point outside the locked target is refused as `point_not_target`.

Clipboard reads return text. Do not put secrets on the clipboard before a read. Blind clipboard and file transfer are goals, not current behavior. hand has no credential tool, payment tool, or UAC bypass. Do not pass credentials or payment data in tool arguments. Elevated windows are reported as UIPI-blocked. Secure-desktop capture is unverified. hand has no telemetry or upload path. Three outbound paths are caller-driven: caller-named URLs, the pinned Chrome download (only when Chromium is forced), and an external CDP endpoint named by `GLADIUS_CDP_URL`. Bundled Obscura adds no outbound path.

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
