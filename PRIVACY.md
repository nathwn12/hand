# Privacy notice for hand

Published with hand 0.13.0. This notice describes hand's own behavior and makes no compliance claim; it is not legal advice.

## 1. Scope and controller

This notice covers hand only. hand is a local MCP server. It reads data because a calling client asks it to. hand does not choose pages, windows, files, or clipboard content to inspect. It has no account and no background collection.

Controller: nathan <137482711+nathwn12@users.noreply.github.com>, the copyright holder in `LICENSE`.

For general questions, use [GitHub Issues](https://github.com/nathwn12/hand/issues) without posting personal data. For security concerns, [report privately](https://github.com/nathwn12/hand/security/advisories/new).

This notice does not cover the host agent, the MCP client, the model provider, npm, or GitHub. Those parties have their own data paths and their own notices: npm's terms and privacy notice cover the registry and package download; GitHub's terms and privacy statement cover the repository, releases, and issue tracker; the host agent's and model provider's notices cover anything the host sends them. hand does not attribute their processing to itself.

## 2. Data hand reads

| Data | Source | When |
| --- | --- | --- |
| Page URL, title, DOM, accessibility tree, computed styles, boxes | Browser tools such as `browser_act` (goto), `browser_observe`, `browser_shot` | On call |
| Network URL, method, status, MIME, timestamp | CDP network ring, RAM-derived byte budget (live cap echoed per reply) | On call; headers and bodies are not captured by that ring |
| Console messages | CDP console ring, RAM-derived byte budget (live cap echoed per reply) | On call |
| Cookies and web storage | `browser_act` storage action, `browser_session` context state export | On call |
| Page or window pixels, clips, diffs, video frames | `browser_shot`, `desktop_shot` (screenshot/diff/record), `browser_shot` (trace) | On call |
| OCR words, boxes, centre points, and layout classes | `desktop_observe` OCR mode, `desktop_observe` screen mode (`ocr:true`), watched frames | On call, or continuously on watched frames while OCR is enabled (default true; `ocr:false` opts out); needs an installed Windows OCR language pack; degrades to `ocr.unavailable` when it is missing |
| Virtual-desktop displays, window map, foreground hwnd, cursor | `desktop_observe` screen mode | On call; read-only, no target and no focus change |
| Full-desktop frames (all monitors, including background windows) | `desktop_session action:"watch"` live frame ring, `desktop_observe mode:"screen"` warm reads | Only after explicit `watch`; bounded in-memory ring; `unwatch` clears it; no file is written. Unredacted by default; `privacyMasks` apply per call |
| Persistent agent preferences (`text`, `memory_reset`) | `desktop_session action:"instructions"` | On explicit call; held in memory for the MCP session; `initialize.instructions` and `hand_status` echo them |
| On-screen annotation text, coordinates, color, shape, duration | `desktop_act allow_overlay:true` with `{"type":"annotate",...}` | Only with explicit opt-in and an AFK owner; auto-clears after `ms` or on `clear_overlay`; no screenshot is written |
| Owner presence signals: session idle ms, `HAND_AFK_MS` threshold, last signal, foreground hwnd, typing flag, active/afk mode | `hand_status` `presence`, `desktop_act` `presence` gating | Read-only local session observation on every presence check; held in process memory, never uploaded |
| Pinned window identity (hwnd, pid, exe, class, appId, host) | `desktop_session` pin/status | On explicit pin; held for the session until `unpin`, revalidated on every call |
| Window handle, pid, exe, title, class, rects, dpi, elevated flag | `desktop_observe` windows mode | On call; read-only |
| UI Automation names, automation ids, roles, rects, fingerprints | `desktop_observe` tree mode | On call |
| Clipboard text | `browser_act` clipboard read, `desktop_act` burst `clipboard_get` | On explicit call. The text returns to the caller. |
| File paths | `browser_act` upload/download, `browser_shot` trace, `desktop_shot` record, visual baselines | The caller supplies every path. |
| Tool arguments and replies | MCP stdio channel | Every call |

hand does not read the clipboard on capture. Presence detection uses read-only Windows session signals (GetLastInputInfo with wrap-safe GetTickCount64 math, cursor movement, held keys and mouse buttons, and focus changes); it never injects input or reads keystroke content. Synthetic cursor state is carried as frame metadata, never by moving or reading the physical pointer as an actuation channel. hand does not record screens by default; `desktop_session action:"watch"` is an explicit opt-in that keeps a bounded in-memory ring of full-desktop frames, never a file or a video stream. hand does not open a microphone or audio device, and does not collect device ids, advertising ids, or locations. The server declares "No telemetry or upload" in its instructions and capability list.

Clipboard reads return text. Blind clipboard or file transfer is not current behavior. Do not place secrets on the clipboard before a read.

## 3. Purpose

hand reads data to answer the caller's tool call and to produce evidence for tests. It writes artifacts only when a caller asks. It does not use data for advertising, profiling, model training, or sale.

## 4. Local processing and storage

- Processing happens on the Windows machine in one hand process. Watched full-desktop frames, their OCR text, owner presence signals, persistent agent instructions, and any annotations live only in that process's memory; no cloud video streaming, no upload path, and no audio capture exist.
- An owned browser starts with a private `--user-data-dir` under the OS temporary directory. The profile is swept on close.
- The pinned Chrome build is cached at `%LOCALAPPDATA%\gladius\chromium\<version>-<zip-sha8>`. It stays there until the user removes it.
- The pinned Obscura build is cached at `%LOCALAPPDATA%\gladius\obscura` unless `GLADIUS_OBSCURA_CACHE` is set. It stays there until the user removes it.
- Visual baselines default to `%LOCALAPPDATA%\gladius\visual` unless `GLADIUS_VISUAL_DIR` is set.
- Trace, download, recording, and baseline outputs go to caller-chosen directories. hand does not choose those directories.
- `browser_shot` trace cancel deletes only the files that tool created. Trace artifacts have no automatic retention expiry. Manage those directories yourself.
- Stderr diagnostics are controlled by `HAND_LOG_LEVEL` (`off`, `error`, `warn`, `info`, `debug`; default `warn`); `HAND_DEBUG` or `HAND_VERBOSE` set to a truthy `1` or `true` imply `debug` when `HAND_LOG_LEVEL` is unset. stdout carries protocol frames only.

## 5. Recipients

- hand sends tool replies to the MCP client on stdio. That client is the recipient.
- hand operates no collection server. No third party receives data from hand by default. Watched frames and OCR stay on the Windows machine and are returned only in tool replies to the local MCP client; unlike cloud-streamed desktop agents, hand has no real-time video upload and no flagged-session summary or transcript retention.
- Outbound connections include: a page URL in `browser_act` goto, `browser_observe` fetch mode, `browser_session` tab or context open, or a raw `browser_act` cdp call; the pinned Obscura 0.2.7 download from its GitHub release during npm installation or on first launch; the pinned Chrome download from Google storage, only when Chromium is forced with `HAND_BROWSER=chromium` or `GLADIUS_CHROMIUM`; and an external CDP endpoint named by `GLADIUS_CDP_URL`.
- Use `GLADIUS_CDP_URL` only with a trusted endpoint. Its browser state can be exposed.
- The host agent may send tool output to whichever model provider the user configured for that host. hand does not know, choose, or control that provider, and cannot list every provider a user might select. What that provider receives is decided by the host and the provider's own notice; when a host forwards hand's tool replies, they can include any of the data listed in section 2.

## 6. Retention

- hand keeps no database, account record, or long-term event history.
- The network and console rings hold entries against a RAM-derived byte budget (the count cap derives from measured entry sizes and is echoed in every ring reply). Both live for the engine session.
- The watched full-desktop frame ring is bounded in frame count and memory; new captures replace the oldest frame, and `desktop_session action:"unwatch"` or process exit clears it. Persistent agent instructions live for the MCP session and are cleared by empty `text`, `memory_reset`, or process exit. Annotations auto-clear after their `ms` duration or immediately on `desktop_session action:"clear_overlay"`.
- The browser temporary profile is removed at close. The Chrome cache persists until the user deletes it.
- Artifacts persist in caller directories until the caller deletes them.
- There is no automatic trace retention schedule. A process crash does not guarantee cleanup of every artifact.

## 7. Controls

- Desktop input is posted by default. hand does not move the pointer, take focus, or write the clipboard without an opt-in.
- `allow_clipboard:true` opts in to a clipboard write. Each call must ask for it.
- `allow_cursor:true` opts in to a real pointer move on a locked target. The pointer is restored after the burst.
- `allow_foreground:true` opts in to focus or maximize on a locked target.
- `desktop_session action:"watch"` opts in to the full-desktop frame ring (`ocr:false` disables watched-frame OCR; `action:"unwatch"` stops it). Unredacted full-desktop capture is the default; `privacyMasks` on a capture call withhold named rectangles before a reply leaves the machine.
- `desktop_session action:"instructions"` sets persistent preferences (`text` empty clears, `memory_reset` resets), and `desktop_session action:"clear_overlay"` removes any active annotation immediately.
- `desktop_act allow_overlay:true` opts in to temporary on-screen annotations (`{"type":"annotate",...}`); without it an annotate action refuses typed `overlay_policy`. While `owner_present` is true, cursor, focus, clipboard, and overlay writers (including annotations) refuse typed `owner_present`; `desktop_act` `presence` (`"auto"`|`"strict"`|`"afk"`, default `"auto"`) selects the policy. `"afk"` follows `"auto"` and cannot override measured activity. `"strict"` always blocks these writers. `HAND_AFK_MS` (default 15000 ms, clamped 1000..600000) sets the idle threshold. `interrupt_on` defaults to `["input"]` so owner input aborts a burst; `"cursor"`, `"foreground"`, `"input"`, or an array can be passed explicitly.
- `HAND_SKIP_PROVISION=1`, `GLADIUS_CHROMIUM`, and `GLADIUS_CHROMIUM_CACHE` control browser provisioning and the cache path.
- `GLADIUS_CDP_URL` attaches to an external engine instead of launching one.
- `browser_observe` network mode supports `blockedUrls`, `abort`, `offline`, and `restore`. The caller controls traffic.
- `browser_shot` trace `redact[]` replaces literal substrings in HAR text and counts each one. It is not regex and it does not detect secrets. It does not redact screenshot pixels.
- `browser_shot` `maskRects` and desktop capture `privacyMasks` take caller-supplied rectangles. hand does not detect sensitive fields for you.
- Do not pass credentials or payment data in tool arguments. Do not use hand for UAC bypass or privilege escalation.

## 8. Transfers

- The npm postinstall script tries to cache Obscura even when Chromium is selected. Set `HAND_SKIP_PROVISION=1` before installation to skip prefetch. An explicit `GLADIUS_CDP_URL` or `GLADIUS_OBSCURA_EXE` also skips prefetch. If the cache is missing on first launch, the owned Obscura backend can retry. Both paths download a pinned Obscura 0.2.7 archive from its GitHub release. It checks the archive size and SHA-256 and every extracted file against `obscura-manifest.json`.
- When Chromium is forced, the launcher downloads one pinned Chrome for Testing archive from `storage.googleapis.com`. It checks size and SHA-256.
- Caller-named URLs receive browser traffic. The caller decides each destination.
- An optional external CDP URL receives a connection when the caller sets `GLADIUS_CDP_URL`.
- No other hand-operated transfer appears in the reviewed sources. In particular, watched frames, OCR text, presence signals, annotations, persistent instructions, and microphone audio are never uploaded by hand; [ADR-0010](adr/0010-skydive-parity.yaml) records the local-only stance against cloud-streamed desktop agents and [ADR-0011](adr/0011-zero-steal-adaptive-posture.yaml) records the presence-aware zero-steal posture.

## 9. Changes

This file is versioned with the repository. The owner publishes changes with a release. This notice was first written for hand 0.6.6 and is published for hand 0.13.0; the controller and host/model-provider disclosure above were confirmed by the owner on 2026-12-26. It describes hand's behavior as implemented and is not legal advice.
