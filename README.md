# hand

One MCP server for the browser and the Windows desktop, in a single Rust binary on stdio.
Windows 10 or 11, x64 only.

## Run

```sh
npx -y hand-mcp
```

MCP host config:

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

A global install is refused by design. The client spawns npx and hand runs in the client's process tree.

Build from source with `cargo build --release`. Check the build with the `doctor` subcommand on the built `hand.exe`.

## Tools

Eleven tools: `browser_observe`, `browser_act`, `browser_wait`, `browser_shot`, `browser_session`, `desktop_observe`, `desktop_act`, `desktop_wait`, `desktop_shot`, `desktop_session`, and `hand_status`.
Older tool names remain as deprecated aliases that name their replacement.

## Configuration

| Variable | Effect |
| --- | --- |
| `GLADIUS_CDP_URL` | Attach to an external CDP engine instead of launching one. |
| `HAND_BROWSER` | Force the `chromium` or `obscura` owned backend. |
| `GLADIUS_OBSCURA_EXE` / `GLADIUS_OBSCURA_CACHE` | Supply your own Obscura executable, or move its cache. |
| `GLADIUS_CHROMIUM` / `GLADIUS_CHROMIUM_CACHE` | Use an existing headless Chrome, or move its cache. |
| `HAND_OBSCURA_ALLOW_PRIVATE_NETWORK` / `HAND_OBSCURA_ALLOW_FILE_ACCESS` | Set to `0` to re-lock the matching owned-Obscura capability. |
| `HAND_LOG_LEVEL` | Stderr log level: `off`, `error`, `warn`, `info`, or `debug`. |

## Development

```powershell
cargo build --release
cargo test --locked -p desktop-engine --lib -- --test-threads=1
cargo test --locked -p browser-engine --lib -- --test-threads=1
node docs-check.mjs --strict
```

Documentation: [SPEC](docs/SPEC.md), [CAPABILITIES](docs/CAPABILITIES.md), [COMPATIBILITY](docs/COMPATIBILITY.md), [RELEASING](docs/RELEASING.md), [CHANGELOG](CHANGELOG.md), [PRIVACY](PRIVACY.md).

## License

MIT. See [LICENSE](LICENSE).
