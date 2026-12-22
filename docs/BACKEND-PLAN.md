# Browser backend plan — completed record

> **Status: complete.** This file records the sequence that landed the
> non-Chromium backend. It owns no behavior: the contract is
> [NONCHROMIUM-BACKEND.md](NONCHROMIUM-BACKEND.md), the decision is
> [ADR-0007](../adr/0007-non-chromium-backend.yaml), and receipts live in
> [CAPABILITIES.md](CAPABILITIES.md). Superseded planning detail was
> removed in the 2026-12-15 docs remaster; the specs below still govern.

## What landed

| Step | Outcome |
| --- | --- |
| 0. Pin the artifact | Obscura v0.2.7 pinned (name, size, SHA-256) in `npm/release.mjs` and the manifest; hash-only integrity, signature status recorded honestly |
| 1. Launcher routes | `HAND_BROWSER`, `GLADIUS_OBSCURA_EXE`, `GLADIUS_OBSCURA_CACHE`, `GLADIUS_CHROMIUM`, `GLADIUS_CDP_URL` per the backend spec; bundled exe injected only when no override is set |
| 2. Parity evidence | AX tree, labels, click/type, assertions, and screenshots measured on the real artifact; context-destroy leak and root-name limit recorded as carried limits |
| 3. Provisioned default | Obscura executables removed from the npm tarball; first owned-Obscura launch downloads and verifies the pinned artifact into the local cache; `HAND_BROWSER=chromium` forces the pinned Chrome fallback download |
| 4. Gates | Engine harness per-URL comparison, 30-task fixture hooked to the release check, no-steal suite, presence checks (`--check` A1) |

## Governing specs

- Behavior: [NONCHROMIUM-BACKEND.md](NONCHROMIUM-BACKEND.md)
- Contract: [SPEC.md](SPEC.md) · Compatibility: [COMPATIBILITY.md](COMPATIBILITY.md)
- Decision: [ADR-0007](../adr/0007-non-chromium-backend.yaml)
  (`implemented`, verified receipt 2026-11-19)

Open items carried forward from the plan live in the backend spec's
[Open questions](NONCHROMIUM-BACKEND.md#open-questions). Nothing here is
a remaining task list.
