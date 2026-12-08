# Stdio client install lines

One line per client, no decision ladder. hand is always the command; each
client's own config shape is given exactly as its primary source documents it.
Only Claude Code and OpenCode document protocol revision 2026-07-28. The other
four are UNKNOWN for that revision and must not be assumed to speak it.

| Client | Stdio install line | 2026-07-28 |
| --- | --- | --- |
| Claude Code | `.mcp.json` `mcpServers.<name> = {type:stdio, command:<hand.exe>, args:[mcp], env:{}}` — https://code.claude.com/docs/en/mcp | documented |
| Cursor | UNKNOWN — no primary source; no config shape or revision support asserted | unknown |
| Codex CLI | `config.toml` `[mcp_servers.<name>]` with `command`, `args`, `env_vars` — https://learn.chatgpt.com/docs/extend/mcp?surface=cli | unknown; feature behind `mcp_2026_07_28`, default off |
| VS Code | `.mcp.json` `mcpServers.<name> = {type:stdio, command:<hand.exe>, args:[mcp]}` — https://code.visualstudio.com/docs/agents/reference/mcp-configuration.md | unknown; request #329848 open |
| Gemini CLI | `~/.gemini/settings.json` `mcpServers.<name> = {command:<hand.exe>, args:[mcp], env:{}, cwd:<dir>}` — https://github.com/google-gemini/gemini-cli/blob/main/docs/tools/mcp-server.md | unknown; no primary source |
| OpenCode | `opencode.json` `mcp.servers.<name> = {type:local, command:[<hand.exe>, mcp], cwd:<dir>, environment:{}, protocol:"2026-07-28"}` — https://opencode.ai/docs/mcp-servers/ | documented |

The older four clients speak earlier revisions; the 2026-07-28 transport is
stdio NDJSON-RPC with per-request `_meta` carrying
`io.modelcontextprotocol/protocolVersion` and
`io.modelcontextprotocol/clientCapabilities`. A client that cannot send those
fields is outside the documented modern surface.
