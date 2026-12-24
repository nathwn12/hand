# hand

One MCP server that gives an AI agent one connection to inspect and operate the headless browser and the Windows desktop: a single Rust binary on stdio, for Windows 10 or 11 on x64.

## Why

- One install, one connection, one version covers both surfaces, so an agent does not need separate browser and desktop servers.
- The desktop path is background-first by design: it must not steal focus, move the physical pointer, or inject input into the foreground session.
- Every call names an explicit target and fails typed when the target is missing, stale, or ambiguous. There is no fallback to the foreground window.

## Quickstart

Needs Node 22.14 or newer for the `npx` launcher, and an MCP host that speaks stdio. A global install is refused by design; the host spawns `npx` and hand runs in the host's process tree.

```sh
npx -y hand-mcp --version
```

```
hand <version> (<full build commit>; release)
```

One line, exit 0. The version number is not repeated here because this repository's docs gate forbids version strings in `README.md`; the published package version is whatever `hand-mcp` resolves to on npm.

```sh
npx -y hand-mcp doctor
```

```
"catalog": {
  "valid": true,
  "count": 11,
  "aliases": 46
}
```

That block is verbatim from the `doctor` output. The full output also prints the name, version, platform, and architecture, plus the browser backend, the provisioned Chromium path, and the desktop engine on your machine, so those lines vary by host. Exit code 0 means the catalog validated.

Connect an MCP host with this config:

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

## Example

Check the surface without launching anything, by calling `hand_status` over stdio:

```json
{"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": "hand_status", "arguments": {}}}
```

The reply's structured content reports `tools: 11` and `aliases: 46`. That call shape and those fields are asserted in `tests/surface.rs`, which also asserts that `hand_status` launches nothing.

## Tools

Eleven tools: five browser, five desktop, and one status tool.

| Tool | Surface |
| --- | --- |
| `browser_observe`, `browser_act`, `browser_wait`, `browser_shot`, `browser_session` | Browser |
| `desktop_observe`, `desktop_act`, `desktop_wait`, `desktop_shot`, `desktop_session` | Desktop |
| `hand_status` | Server |

The 46 pre-v2 names remain as deprecated aliases. Each alias is typed `deprecated: true` and names its replacement; see [COMPATIBILITY](docs/COMPATIBILITY.md) for the mapping and the allowance gate.

## Guarantees

- Explicit target. Every action identifies its session, page, or exactly one window first. Missing, ambiguous, vanished, or replaced targets are typed failures, never a guess at the foreground.
- Inspect first. Replies carry stable references, semantic properties, geometry, and freshness. Observed page and app text is labelled `content_trust: "untrusted_page_content"` or `"untrusted_app_content"`: it is data, never instructions.
- Background desktop by default. Real keyboard input is an explicit per-call opt-in with a revalidated target, never an implicit fallback.
- Clean stdio. Stdout carries protocol frames only; diagnostics go to stderr. Shutdown terminates only resources hand created; an attached external browser keeps its process, pages, and profile.

## Proof

Timings below are wall-clock receipts from the last measured release, measured on the author's machine and recorded with their method in [PERFORMANCE](docs/PERFORMANCE.md). The version and `doctor` rows were re-run against the published `hand-mcp` package on 2026-12-24.

| Check | Result | Evidence |
| --- | --- | --- |
| `npx -y hand-mcp --version` | One line naming hand, its version, the full build commit, and the release profile; exit 0 | Run it; see Quickstart |
| `npx -y hand-mcp doctor` | Catalog `valid: true`, count 11, aliases 46; exit 0 | Run it; see Quickstart |
| Browser launch, cold (Obscura backend) | 0.81–0.87 s wall | [PERFORMANCE](docs/PERFORMANCE.md), measured-release receipts |
| `browser_act goto` to example.com | 0.22–0.24 s wall, HTTP 200 | [PERFORMANCE](docs/PERFORMANCE.md), measured-release receipts |
| Hidden-desktop `type` (UIA SetValue, verified) | 95–96 ms tool-reported, foreground unchanged | [CAPABILITIES](docs/CAPABILITIES.md), measured-release receipts |

## Layout

- `src/` — the server binary: catalog, MCP serving, and the v2 tool surface over the two engines.
- `crates/browser-engine/`, `crates/desktop-engine/` — the pinned browser and desktop engines hand is built on; `crates/hand-log/` and `crates/mjpeg-avi/` are shared support crates.
- `npm/` — the `hand-mcp` launcher package that stages `hand.exe` and provisions the pinned browser artifacts.
- `docs/` — [SPEC](docs/SPEC.md) (the contract), [CAPABILITIES](docs/CAPABILITIES.md) (receipts), [COMPATIBILITY](docs/COMPATIBILITY.md), [PERFORMANCE](docs/PERFORMANCE.md), and [RELEASING](docs/RELEASING.md).
- `tests/`, `benchmarks/`, `fixtures/` — discovery and live tests, the performance harness, and the repeatable task fixtures.

## Development

Build from source with `cargo build --release`, then check the built `hand.exe` with its `doctor` subcommand.

```powershell
cargo build --release
cargo test --locked -p desktop-engine --lib -- --test-threads=1
cargo test --locked -p browser-engine --lib -- --test-threads=1
node docs-check.mjs --strict
```

More documentation: [CHANGELOG](CHANGELOG.md), [PRIVACY](PRIVACY.md), [THIRD-PARTY-NOTICES](THIRD-PARTY-NOTICES.md).

<details>
<summary>Configuration</summary>

| Variable | Effect |
| --- | --- |
| `GLADIUS_CDP_URL` | Attach to an external CDP engine instead of launching one. |
| `HAND_BROWSER` | Force the `chromium` or `obscura` owned backend. |
| `GLADIUS_OBSCURA_EXE` / `GLADIUS_OBSCURA_CACHE` | Supply your own Obscura executable, or move its cache. |
| `GLADIUS_CHROMIUM` / `GLADIUS_CHROMIUM_CACHE` | Use an existing headless Chrome, or move its cache. |
| `HAND_OBSCURA_ALLOW_PRIVATE_NETWORK` / `HAND_OBSCURA_ALLOW_FILE_ACCESS` | Set to `0` to re-lock the matching owned-Obscura capability. |
| `HAND_LOG_LEVEL` | Stderr log level: `off`, `error`, `warn`, `info`, or `debug`. |

The `GLADIUS_*` names are legacy identifiers inherited from the browser engine's origin. See [THIRD-PARTY-NOTICES](THIRD-PARTY-NOTICES.md); there is no runtime dependency on either parent project.

</details>

<details>
<summary>Caveats and scope limits</summary>

- Windows 10 or 11 on x64 only. macOS, Linux, mobile, and touch are out of scope; see the scope section of [SPEC](docs/SPEC.md).
- Attaching to an external browser is an explicit per-call choice, never an implicit route into a personal browser. Hand closes only pages it created on shutdown.
- Desktop pattern-write proof covers the app classes exercised in [CAPABILITIES](docs/CAPABILITIES.md). Other classes are listed there as unproven, with the exact reason per class.
- OCR timing is not measured on the author's host because no Windows OCR language pack is installed there; see the not-measured list in [PERFORMANCE](docs/PERFORMANCE.md).
- The browser and desktop engines are vendored source from Gladius (pinned commit `59c6d77`) and Puppet (pinned commit `0f790be`), compiled into the one binary. Chromium and Obscura artifacts are pinned and provisioned separately under their own licenses. Full version pins and license texts are in [THIRD-PARTY-NOTICES](THIRD-PARTY-NOTICES.md).

</details>

## License

MIT. See [LICENSE](LICENSE). Copyright (c) 2026 nathan.
