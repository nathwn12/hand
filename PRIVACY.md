# Privacy notice for hand

**STATUS: DRAFT.** The owner must confirm the controller name, the contact address, and the host or model-provider disclosure before publication. No legal advice is given here. This notice makes no compliance claim.

## 1. Scope and controller

This notice covers hand only. hand is a local MCP server. It reads data because a calling client asks it to. hand does not choose pages, windows, files, or clipboard content to inspect. It has no account and no background collection.

Draft controller: nathan <137482711+nathwn12@users.noreply.github.com>. This is the copyright holder in `LICENSE`. **OWNER-CONFIRM:** use this name only if the owner confirms it.

Draft contact: <137482711+nathwn12@users.noreply.github.com>. **OWNER-CONFIRM:** confirm or replace this address.

This notice does not cover the host agent, the MCP client, the model provider, npm, or GitHub. Those parties have their own data paths. The owner must name them and link their notices. Do not attribute their processing to hand.

## 2. Data hand reads

| Data | Source | When |
| --- | --- | --- |
| Page URL, title, DOM, accessibility tree, computed styles, boxes | Browser tools such as `browser_navigate`, `browser_snapshot`, `browser_layout` | On call |
| Network URL, method, status, MIME, timestamp | CDP network ring, cap 500 entries | On call; headers and bodies are not captured by that ring |
| Console messages | CDP console ring, cap 200 entries | On call |
| Cookies and web storage | `browser_storage`, `browser_context` state export | On call |
| Page or window pixels, clips, diffs, video frames | `browser_screenshot`, `desktop_screenshot`, `desktop_diff`, `browser_trace`, `desktop_record` | On call |
| OCR words, boxes, centre points, and layout classes | `desktop_text` | On call; needs an installed Windows OCR language pack |
| Window handle, pid, exe, title, class, rects, dpi, elevated flag | `desktop_list_windows` | On call; read-only |
| UI Automation names, automation ids, roles, rects, fingerprints | `desktop_elements` | On call |
| Clipboard text | `browser_clipboard` read, `desktop_do` `clipboard_get` | On explicit call. The text returns to the caller. |
| File paths | `browser_upload`, `browser_download`, `browser_trace`, `desktop_record`, visual baselines | The caller supplies every path. |
| Tool arguments and replies | MCP stdio channel | Every call |

hand does not read the clipboard on capture. hand does not record screens by default. hand does not collect device ids, advertising ids, or locations. The server declares "No telemetry or upload" in its instructions and capability list.

Clipboard reads return text. Blind clipboard or file transfer is not current behavior. Do not place secrets on the clipboard before a read.

## 3. Purpose

hand reads data to answer the caller's tool call and to produce evidence for tests. It writes artifacts only when a caller asks. It does not use data for advertising, profiling, model training, or sale.

## 4. Local processing and storage

- Processing happens on the Windows machine in one hand process.
- An owned browser starts with a private `--user-data-dir` under the OS temporary directory. The profile is swept on close.
- The pinned Chrome build is cached at `%LOCALAPPDATA%\gladius\chromium\<version>-<zip-sha8>`. It stays there until the user removes it.
- Visual baselines default to `%LOCALAPPDATA%\gladius\visual` unless `GLADIUS_VISUAL_DIR` is set.
- Trace, download, recording, and baseline outputs go to caller-chosen directories. hand does not choose those directories.
- `browser_trace` cancel deletes only the files that tool created. Trace artifacts have no automatic retention expiry. Manage those directories yourself.
- Diagnostics go to stderr only when `HAND_DEBUG` or `HAND_VERBOSE` is set to a truthy `1` or `true`. A healthy run is silent.

## 5. Recipients

- hand sends tool replies to the MCP client on stdio. That client is the recipient.
- hand operates no collection server. No third party receives data from hand by default.
- Three outbound paths are caller-driven: a page URL in `browser_navigate`, `browser_fetch_text`, `browser_tabs` `open`, `browser_context` `open`, or a raw `browser_cdp` call; the pinned Chrome download from Google storage, only when Chromium is forced with `HAND_BROWSER=chromium` or `GLADIUS_CHROMIUM` (the bundled Obscura default downloads nothing); and an external CDP endpoint named by `GLADIUS_CDP_URL`.
- Use `GLADIUS_CDP_URL` only with a trusted endpoint. Its browser state can be exposed.
- The host agent may send tool output to a model provider. hand does not control that step. **OWNER-CONFIRM:** name the model providers, state what they receive, and link their notices.

## 6. Retention

- hand keeps no database, account record, or long-term event history.
- The network ring holds up to 500 entries. The console ring holds up to 200 entries. Both live for the engine session.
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
- `browser_network` supports `blockedUrls`, `abort`, `offline`, and `restore`. The caller controls traffic.
- `browser_trace redact[]` replaces literal substrings in HAR text and counts each one. It is not regex and it does not detect secrets. It does not redact screenshot pixels.
- `browser_screenshot maskRects` and desktop capture `privacyMasks` take caller-supplied rectangles. hand does not detect sensitive fields for you.
- Do not pass credentials or payment data in tool arguments. Do not use hand for UAC bypass or privilege escalation.

## 8. Transfers

- When Chromium is forced, the launcher downloads one pinned Chrome for Testing archive from `storage.googleapis.com`. It checks size and SHA-256. The bundled Obscura default downloads nothing.
- Caller-named URLs receive browser traffic. The caller decides each destination.
- An optional external CDP URL receives a connection when the caller sets `GLADIUS_CDP_URL`.
- No other hand-operated transfer appears in the reviewed sources.

## 9. Changes

This file is versioned with the repository. The owner publishes changes with a release. This draft was written for hand 0.6.6 and aligned to hand 0.8.0.

**OWNER-CONFIRM before publication:** controller, contact address, host and model-provider disclosure, and legal review. Remove this status line only after those items are settled.
