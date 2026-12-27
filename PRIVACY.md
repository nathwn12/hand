# Privacy notice for hand

Published with hand 0.11.0. This notice describes hand's own behavior and makes no compliance claim; it is not legal advice.

## 1. Scope and controller

This notice covers hand only. hand is a local MCP server. It reads data because a calling client asks it to. hand does not choose pages, windows, files, or clipboard content to inspect. It has no account and no background collection.

Controller: nathan <137482711+nathwn12@users.noreply.github.com>, the copyright holder in `LICENSE`.

Contact: <137482711+nathwn12@users.noreply.github.com>.

This notice does not cover the host agent, the MCP client, the model provider, npm, or GitHub. Those parties have their own data paths and their own notices: npm's terms and privacy notice cover the registry and package download; GitHub's terms and privacy statement cover the repository, releases, and issue tracker; the host agent's and model provider's notices cover anything the host sends them. hand does not attribute their processing to itself.

## 2. Data hand reads

| Data | Source | When |
| --- | --- | --- |
| Page URL, title, DOM, accessibility tree, computed styles, boxes | Browser tools such as `browser_act` (goto), `browser_observe`, `browser_shot` | On call |
| Network URL, method, status, MIME, timestamp | CDP network ring, RAM-derived byte budget (live cap echoed per reply) | On call; headers and bodies are not captured by that ring |
| Console messages | CDP console ring, RAM-derived byte budget (live cap echoed per reply) | On call |
| Cookies and web storage | `browser_act` storage action, `browser_session` context state export | On call |
| Page or window pixels, clips, diffs, video frames | `browser_shot`, `desktop_shot` (screenshot/diff/record), `browser_shot` (trace) | On call |
| OCR words, boxes, centre points, and layout classes | `desktop_observe` OCR mode, `desktop_observe` screen mode (`ocr:true`) | On call; needs an installed Windows OCR language pack; screen mode degrades to `ocr.unavailable` when it is missing |
| Virtual-desktop displays, window map, foreground hwnd, cursor | `desktop_observe` screen mode | On call; read-only, no target and no focus change |
| Pinned window identity (hwnd, pid, exe, class, appId, host) | `desktop_session` pin/status | On explicit pin; held for the session until `unpin`, revalidated on every call |
| Window handle, pid, exe, title, class, rects, dpi, elevated flag | `desktop_observe` windows mode | On call; read-only |
| UI Automation names, automation ids, roles, rects, fingerprints | `desktop_observe` tree mode | On call |
| Clipboard text | `browser_act` clipboard read, `desktop_act` burst `clipboard_get` | On explicit call. The text returns to the caller. |
| File paths | `browser_act` upload/download, `browser_shot` trace, `desktop_shot` record, visual baselines | The caller supplies every path. |
| Tool arguments and replies | MCP stdio channel | Every call |

hand does not read the clipboard on capture. hand does not record screens by default. hand does not collect device ids, advertising ids, or locations. The server declares "No telemetry or upload" in its instructions and capability list.

Clipboard reads return text. Blind clipboard or file transfer is not current behavior. Do not place secrets on the clipboard before a read.

## 3. Purpose

hand reads data to answer the caller's tool call and to produce evidence for tests. It writes artifacts only when a caller asks. It does not use data for advertising, profiling, model training, or sale.

## 4. Local processing and storage

- Processing happens on the Windows machine in one hand process.
- An owned browser starts with a private `--user-data-dir` under the OS temporary directory. The profile is swept on close.
- The pinned Chrome build is cached at `%LOCALAPPDATA%\gladius\chromium\<version>-<zip-sha8>`. It stays there until the user removes it.
- The pinned Obscura build is cached at `%LOCALAPPDATA%\gladius\obscura` unless `GLADIUS_OBSCURA_CACHE` is set. It stays there until the user removes it.
- Visual baselines default to `%LOCALAPPDATA%\gladius\visual` unless `GLADIUS_VISUAL_DIR` is set.
- Trace, download, recording, and baseline outputs go to caller-chosen directories. hand does not choose those directories.
- `browser_shot` trace cancel deletes only the files that tool created. Trace artifacts have no automatic retention expiry. Manage those directories yourself.
- Stderr diagnostics are controlled by `HAND_LOG_LEVEL` (`off`, `error`, `warn`, `info`, `debug`; default `warn`); `HAND_DEBUG` or `HAND_VERBOSE` set to a truthy `1` or `true` imply `debug` when `HAND_LOG_LEVEL` is unset. stdout carries protocol frames only.

## 5. Recipients

- hand sends tool replies to the MCP client on stdio. That client is the recipient.
- hand operates no collection server. No third party receives data from hand by default.
- Outbound paths are caller-driven: a page URL in `browser_act` goto, `browser_observe` fetch mode, `browser_session` tab or context open, or a raw `browser_act` cdp call; the pinned Obscura 0.2.7 download from its GitHub release on first launch of the owned Obscura backend; the pinned Chrome download from Google storage, only when Chromium is forced with `HAND_BROWSER=chromium` or `GLADIUS_CHROMIUM`; and an external CDP endpoint named by `GLADIUS_CDP_URL`.
- Use `GLADIUS_CDP_URL` only with a trusted endpoint. Its browser state can be exposed.
- The host agent may send tool output to whichever model provider the user configured for that host. hand does not know, choose, or control that provider, and cannot list every provider a user might select. What that provider receives is decided by the host and the provider's own notice; when a host forwards hand's tool replies, they can include any of the data listed in section 2.

## 6. Retention

- hand keeps no database, account record, or long-term event history.
- The network and console rings hold entries against a RAM-derived byte budget (the count cap derives from measured entry sizes and is echoed in every ring reply). Both live for the engine session.
- The browser temporary profile is removed at close. The Chrome cache persists until the user deletes it.
- Artifacts persist in caller directories until the caller deletes them.
- There is no automatic trace retention schedule. A process crash does not guarantee cleanup of every artifact.

## 7. Controls

- Desktop input is posted by default. hand does not move the pointer, take focus, or write the clipboard without an opt-in.
- `allow_clipboard:true` opts in to a clipboard write. Each call must ask for it.
- `allow_cursor:true` opts in to a real pointer move on a locked target. The pointer is restored after the burst.
- `allow_foreground:true` opts in to focus or maximize on a locked target.
- `HAND_SKIP_PROVISION=1`, `GLADIUS_CHROMIUM`, and `GLADIUS_CHROMIUM_CACHE` control browser provisioning and the cache path.
- `GLADIUS_CDP_URL` attaches to an external engine instead of launching one.
- `browser_observe` network mode supports `blockedUrls`, `abort`, `offline`, and `restore`. The caller controls traffic.
- `browser_shot` trace `redact[]` replaces literal substrings in HAR text and counts each one. It is not regex and it does not detect secrets. It does not redact screenshot pixels.
- `browser_shot` `maskRects` and desktop capture `privacyMasks` take caller-supplied rectangles. hand does not detect sensitive fields for you.
- Do not pass credentials or payment data in tool arguments. Do not use hand for UAC bypass or privilege escalation.

## 8. Transfers

- On first launch of the owned Obscura backend, hand downloads one pinned Obscura 0.2.7 archive from its GitHub release. It checks the archive size and SHA-256 and every extracted file against `obscura-manifest.json`.
- When Chromium is forced, the launcher downloads one pinned Chrome for Testing archive from `storage.googleapis.com`. It checks size and SHA-256.
- Caller-named URLs receive browser traffic. The caller decides each destination.
- An optional external CDP URL receives a connection when the caller sets `GLADIUS_CDP_URL`.
- No other hand-operated transfer appears in the reviewed sources.

## 9. Changes

This file is versioned with the repository. The owner publishes changes with a release. This notice was first written for hand 0.6.6 and is published for hand 0.11.0; the controller, contact address, and host/model-provider disclosure above were confirmed by the owner on 2026-12-26. It describes hand's behavior as implemented and is not legal advice.
