# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [0.10.3] - 2026-12-22

- `HAND_LOG_LEVEL` stderr logger (new `hand-log` crate, `crates/hand-log/src/lib.rs`): levels `off`/`error`/`warn`/`info`/`debug`, default `warn`, one timestam...

## [0.10.2] - 2026-12-17

- Launcher startup: `verifyCache` no longer treats Chromium runtime logs (e.g

## [0.10.1] - 2026-12-17

- Canonical `hand-driving` skill (`skills/hand-driving/SKILL.md`), embedded at build time and served via `skills/list`, alongside the existing routing skill

## [0.10.0] - 2026-12-17

- Frame-relative point interaction in the browser engine: frame point click and hover with in-frame bounds check, `elementFromPoint` hit probe as `browser_obse...

## [0.9.1] - 2026-12-15

- Version bump to 0.9.1 (version lines only in `Cargo.toml`, `Cargo.lock`, and `npm/package.json`)

## [0.9.0] - 2026-12-15

- GPU-agnostic desktop capture and scaling: any compatible DXGI adapter is enumerated and tried in turn (no vendor or model checks), exact-size `width`/`height...

## [0.8.0] - 2026-12-13

- Surface reduced from 46 tools to 11: `browser_observe`, `browser_act`, `browser_wait`, `browser_shot`, `browser_session`, `desktop_observe`, `desktop_act`, `...

## [0.7.7] - 2026-12-12

- Windows crates aligned to 0.101.0 (windows, windows-core, windows-sys) with vision.rs HSTRING lossy conversion (PR #86)

## [0.7.6] - 2026-12-12

- Headless scroll blank-frame base capture no longer fails on the private-desk runner; live-desktop blank check preserved (PR #84)

## [0.7.5] - 2026-12-12

- Headless D9 occlusion byte-identity check is a named skip on headless runners (PR #82); the full live-desktop check is preserved off headless runners

## [0.7.4] - 2026-12-12

- `desktop_matrix` click-postcondition check is ignored on headless runners (PR #80, ff0471d) after the v0.7.3 publish run failed the required `desktop_matrix`...

## [0.7.3] - 2026-12-12

- Version alignment across Cargo, npm, lockfile and docs to 0.7.3

## [0.7.0] - 2026-12-12

- The catalog now publishes 46 tools (36 `browser_*`, 10 `desktop_*`) against the 32-tool floor, including `desktop_assert_layout`, `desktop_record` and `deskt...

## [0.6.10] - 2026-12-10

- UIA auto-focus is disabled so pattern writes no longer steal focus

## [0.6.9] - 2026-12-09

- Fixed `file_copy`, `file_move` and `file_rename` against real target file paths

## [0.6.8] - 2026-12-09

- Pristine screenshot defaults: omitting `max_px` means native pixels, with no 1280 clamp

## [0.6.5] - 2026-12-03

- `browser_snapshot` accepts `boxes:true` on the default AX render of the top-level page: every node with a layout box carries `box` with `{x,y,w,h}` in viewpo...

## [0.6.2] - 2026-12-01

- `adr/0006-no-steal-contract.yaml`: every session-touching call site audited with a verdict - removed, gated, or justified

## [0.6.1] - 2026-12-01

- `desktop_text`: local OCR for windows that have no native controls, through the Windows OCR engine with no network and no second service

## [0.6.0] - 2026-12-01

- `tests/tools_payload.rs` serves `tools/list` through the shipped stdio server and pins the served contract: all 44 tool names, parameter names, types and top...

## [0.5.3] - 2026-11-30

- The README installed hand with `cmd /c npx` and led with `npx --version` instead of OpenCode's own MCP command

## [0.5.2] - 2026-11-29

- The `hand:routing` skill failed to load on strict YAML clients: its frontmatter `description` held an unquoted `host: sessions`, which a strict parser reject...

## [0.5.1] - 2026-11-28

- Ten tools published a root `oneOf`/`anyOf`/`allOf` in their `inputSchema` (`browser_click`, `browser_type`, `browser_upload`, `browser_hover`, `browser_selec...

## [0.5.0] - 2026-11-28

- hand advertises the SEP-2640 skills extension (`io.modelcontextprotocol/skills`) on `initialize` beside the `resources` capability

## [0.4.1] - 2026-11-28

- The pinned-browser provisioner now grants ALL APPLICATION PACKAGES (`S-1-15-2-1`) RX on the provisioned Chromium tree after fresh provisioning, after `-Updat...

## [0.4.0] - 2026-11-28

- `browser_metrics`: an eleventh hand browser tool, reading measured page timings (TTFB, DOMContentLoaded, load) and Web Vitals (FCP, LCP, CLS, INP proxy) thro...

## [0.3.4] - 2026-11-26

- `npm/README.md` follows the short install-first page: What it does, Configure it and Known limits fold into Tools and Requirements; the retired signature-gly...

## [0.3.3] - 2026-11-25

- H12: `browser_snapshot` and `browser_assert` reach a named isolated browser context page through an explicit `context:` argument (plus `page:` when the conte...

## [0.3.2] - 2026-11-24

- Modern MCP results now carry `ttlMs` and `cacheScope` beside `resultType` on `tools/list` and `server/discover`, so OpenCode 2.4.1 accepts a 2026-07-28 peer

## [0.3.1] - 2026-11-23

- Release tags bind to the published source commit

## [0.3.0] - 2026-11-22

- `browser_run`: ordered browser batches of 1..64 steps

## [0.2.0] - 2026-11-21

- `browser_audit`: responsive audit at six viewports (360, 390, 768, 1024, 1440, 2560) measuring overflow, WCAG 4.5:1 contrast with the relative-luminance form...

## [0.1.1] - 2026-11-20

- Initial public release: 38 tools over the pinned, credited Gladius browser engine and Puppet desktop engine
