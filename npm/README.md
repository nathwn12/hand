<h1 align="center">hand-mcp</h1>
<p align="center"><strong>One MCP server for the browser and the Windows desktop.</strong></p>

<p align="center">
  <a href="https://www.npmjs.com/package/hand-mcp"><img src="https://img.shields.io/npm/v/hand-mcp" alt="npm version" /></a>
  <img src="https://img.shields.io/badge/platform-windows%20x64-blue" alt="Windows x64" />
  <img src="https://img.shields.io/badge/tools-9-brightgreen" alt="9 tools" />
  <img src="https://img.shields.io/badge/license-MIT-green" alt="MIT license" />
</p>

**Windows only.** Windows 10 or 11, x64. macOS and Linux are not supported.

## Run it

```powershell
npx -y hand-mcp
npx -y hand-mcp --version
```

A global install is refused by design (`preinstall` enforces it); the server
belongs in the client's process tree. Pin an exact version when you need a
repeatable build, e.g. `npx -y hand-mcp@0.13.0`. A healthy run prints nothing
during MCP work.

## Wire it to a client

hand speaks newline-delimited JSON-RPC 2.0 on stdio; stdout carries protocol
frames only. Any host that spawns a local stdio server can run it:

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

No browser environment is needed. When `GLADIUS_OBSCURA_CACHE` is
unset and none of `HAND_BROWSER`, `GLADIUS_CDP_URL`, or
`GLADIUS_OBSCURA_EXE` is set, the npm launcher sets it for you to
`%LOCALAPPDATA%\gladius\obscura`, so the owned Obscura backend runs
and hand reuses the cached engine or downloads it on first launch. An explicit
value always wins: set `GLADIUS_OBSCURA_CACHE` yourself to move the
cache, or set `HAND_BROWSER=chromium` for the pinned Chrome for
Testing build instead. Running the executable directly (no
launcher) defaults to Chromium instead; set `HAND_BROWSER=obscura`
there to force the owned backend.

Known config locations (shapes verified against host docs; hosts themselves
not tested): Claude Desktop `%APPDATA%\Claude\claude_desktop_config.json`;
Claude Code `claude mcp add --transport stdio hand -- npx -y hand-mcp mcp` or
project `.mcp.json`; OpenAI Codex `~/.codex/config.toml` (`[mcp_servers.hand]`,
TOML form); VS Code Copilot workspace `.mcp.json` (add `"type": "stdio"`);
OpenCode `opencode mcp add hand -- npx -y hand-mcp`.

## Skills and MCP clients

hand serves its two bundled skills (`hand-driving` and `routing`) over the
`io.modelcontextprotocol/skills` extension on both `initialize` and
`server/discover`, and also exposes them as `prompts/*` and `resources/*`.
Host support differs; these are the hosts' documented surfaces, not a test
receipt:

- **MCP skills** (`io.modelcontextprotocol/skills`): opencode lists them as
  `<server>:<skill>`; Claude Code supports skills from MCP servers; Claude
  apps made them generally available on 2026-12-18. Other hosts do not
  document MCP skills support.
- **Prompts**: Claude Code, opencode, and Zed document MCP prompts. Zed
  documents no MCP resources support.
- **Resources**: opencode and Claude Code document MCP resources.
- **Server instructions**: opencode and Claude Code document using them;
  the MCP spec makes `instructions` optional for clients.

For hosts that read local skill folders, install the same two skills:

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

## Tools

One connection, **9 tools, 0 deprecated aliases**. Waiting rides
`browser_act{action:"wait", ...}` and
`desktop_act{actions:[{type:"wait_for", ...}]}`; removed wait tools and
legacy verb names answer `unknown_tool`.

| Tool | What it does |
| --- | --- |
| `browser_observe` | AX tree as `e<N>` pseudo-eye lines (`format:"json"` for entries); targets, layout, network, console, fetch, audit, metrics, assert modes |
| `browser_act` | goto, click, type, eval, hover, select, key, upload, drag, wheel, form, download, cdp, clipboard, storage, dialog, navigate, `wait`, ordered `run` batches; tighter click settle (15/60 ms, 5 ms poll) |
| `browser_shot` | screenshots, visual baselines, traces (HAR, step PNGs, optional video). Evidence only, never to locate a click |
| `browser_session` | launch owned engine, CDP attach (`confirm:true`), detach; tabs, isolated contexts, viewport |
| `desktop_observe` | window list, UIA tree with stable fingerprints, local OCR, `mode:"screen"` entire-desktop eyes (displays, window map, cursor, local OCR, no target or focus steal; warm latest frame with `frame_age_ms`/`generation` when `watch` is active), cursor position, layout verdicts |
| `desktop_act` | ordered burst on one locked window (Invoke first, posted fallback), including `wait_for` actions; `presence` (`"auto"`|`"strict"`|`"afk"`, default `"auto"`) gates input flags: `"afk"` follows `"auto"` and requires measured AFK for those flags; `"strict"` always blocks them; `interrupt_on` defaults to `["input"]` and `pace` sets cadence; `allow_overlay:true` + `annotate` for temporary silent on-screen annotations; real pointer/focus/clipboard writes need explicit opt-ins and an AFK owner |
| `desktop_shot` | window/region screenshot and diff, targeted recording. GPU-agnostic capture (any DXGI adapter) with exact-size scaling, WGC negative cache, 250 ms deadline, 20 ms stale sleep and 9-point occlusion probe; never activates the window or moves the pointer |
| `desktop_session` | locked-window focus (gated by `allow_foreground:true`), persistent window pin (`pin`/`unpin`/`status`, revalidated every call, no focus steal), `watch`/`unwatch` warm full-desktop frame ring (OCR default on), `clear_overlay`, `instructions` (persistent preferences, `memory_reset`), or program launch, including on a hidden desktop |
| `hand_status` | backend, provisioning, environment presence, `watch` status, owner `presence` (state, idle_ms, threshold_ms, last_signal, foreground_hwnd, typing, owner_present, mode), agent instructions, and tool counts (9 tools, 0 aliases) — launches nothing |

## Browser backends

The tarball ships `hand.exe` without the Obscura executables.
The npm postinstall script tries to cache Obscura from GitHub, even
when Chromium is selected. Set `HAND_SKIP_PROVISION=1` before installation
to skip prefetch. An explicit `GLADIUS_CDP_URL` or `GLADIUS_OBSCURA_EXE`
also skips it. If prefetch fails, installation can still finish.

On a cache miss at first launch, the owned backend downloads the pinned
Obscura 0.2.7 artifact into the local cache, verifies the archive and
every extracted file against `obscura-manifest.json` (SHA-256), and
launches it — no separate install step. Set `HAND_BROWSER=chromium`
to force the pinned Chrome for Testing `chrome-headless-shell`
(158.0.8127.36): first start then downloads it (~128 MB), verifies
size and SHA-256, and caches it locally.
Skip flags: `GLADIUS_CHROMIUM` (existing exe), `HAND_SKIP_PROVISION=1`,
`GLADIUS_CHROMIUM_CACHE` (cache root) — see the
[repository README](https://github.com/nathwn12/hand#configuration). `GLADIUS_CDP_URL` attaches to a browser you
already run and wins over both; `initialize` reports the backend selected.
For the owned loopback-bound Obscura engine, private-network and file
access are on by default. Re-lock either one per launch with its launch
arg, or set `HAND_OBSCURA_ALLOW_PRIVATE_NETWORK` or
`HAND_OBSCURA_ALLOW_FILE_ACCESS` to `0` or `false`. Measured Obscura
limits: context destruction reports a still-tracked leak until the
engine exits, mute unverified.

## Defaults and limits

- Desktop input is posted by default: no pointer move, focus steal, or
  clipboard write without `allow_cursor`, `allow_foreground`, or
  `allow_clipboard` on a locked target. Points outside the target refuse as
  `point_not_target`. On-screen annotations are off by default and need
  `allow_overlay:true`; they auto-clear, never take focus, move the pointer,
  or make sound, and are the one explicit carve of the no-steal attention
  invariant ([ADR-0010](https://github.com/nathwn12/hand/blob/main/adr/0010-skydive-parity.yaml)),
  now additionally gated by owner presence
  ([ADR-0011](https://github.com/nathwn12/hand/blob/main/adr/0011-zero-steal-adaptive-posture.yaml)).
- Presence-aware zero-steal: read-only local signals drive `active`/`afk`
  state (`HAND_AFK_MS` default 15000 ms, clamped 1000..600000). While the
  owner is present, cursor, focus, clipboard, and overlay writers refuse
  typed `owner_present`; `interrupt_on` defaults to `["input"]` and is forced
  while the owner is present, so owner input aborts a burst. Synthetic cursor
  state is frame metadata only, never a
  physical pointer move.
- Unredacted full-desktop default: screen eyes and `watch` cover the entire
  virtual desktop including background windows and connected monitors.
  `privacyMasks` still apply per call. Frames and OCR stay local.
- Occluded windows capture without being uncovered; minimized windows refuse
  screenshots (`window_minimized`) and are never restored; hidden windows
  stay out of listings and are never shown.
- No credential or payment tool, no UAC bypass, no challenge bypass.
  Elevated windows are reported UIPI-blocked. Do not put secrets on the
  clipboard before a read, or pass credentials in tool arguments.
- No telemetry, upload, cloud video streaming, or microphone capture.
  Outbound traffic is caller-driven only:
  caller-named URLs, the pinned Obscura download (first owned-Obscura
  launch only), the pinned Chrome download (Chromium forced only), and
  an external CDP endpoint you name.

Read the [privacy notice](https://github.com/nathwn12/hand/blob/main/PRIVACY.md)
before using hand on a machine with private data: what it reads, where it is
stored locally, who receives it, retention, and controls.

## Package contents

`bin/hand-mcp.js`, `skills/`, `hand.exe`, both vcruntime DLLs,
`obscura-manifest.json`,
`chromium-manifest.json`, `LICENSE`, `README.md`, `PRIVACY.md`, and
`THIRD-PARTY-NOTICES.md`. Requires Node >= 22.14.0. No compiler and no
install-time downloads are needed to run the package.

## Links

- [Repository](https://github.com/nathwn12/hand)
- [Privacy notice](https://github.com/nathwn12/hand/blob/main/PRIVACY.md)
- [Changelog](https://github.com/nathwn12/hand/blob/main/CHANGELOG.md)
- [Issues](https://github.com/nathwn12/hand/issues)
- [MIT license](https://github.com/nathwn12/hand/blob/main/LICENSE)
- [Third-party notices](https://github.com/nathwn12/hand/blob/main/THIRD-PARTY-NOTICES.md)
