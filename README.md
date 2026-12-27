# Z95

<p align="center"><img src="assets/branding/z95-text-256.png" width="280" alt="Z95"></p>

Z95 watches your F95Zone game folders and tells you when a newer version is out.

## Contents

- [Download](#download)
- [How to use](#how-to-use)
- [Features](#features)
- [Technical implementation](#technical-implementation)
  - [Architecture](#architecture)
  - [Folder detection](#folder-detection)
  - [Update checking](#update-checking)
  - [Thread finding](#thread-finding)
  - [Tracked games](#tracked-games)
  - [Browser verification](#embedded-browser-verification)
  - [Data storage](#data-storage)
- [Building from source](#building-from-source)
- [Disclaimer](#disclaimer)
- [License](#license)

## Download

Download `z95.exe` from the [Releases page](../../releases) and run it. No installation and no extra files.

Requires 64-bit Windows 10 (1809+) or Windows 11. The [WebView2 Runtime](https://developer.microsoft.com/microsoft-edge/webview2/) is only needed for the embedded-browser fallback (see [Browser verification](#embedded-browser-verification)); update checks work without it.

## How to use

1. **Add folder.** Point Z95 at the folder that contains your game folders.
2. **Confirm versions.** For each game found, confirm the version you have installed.
3. **Check confirmed.** Z95 checks F95Zone in the background and marks games with updates.

To follow a game before installing it, open **Tracked games** in the sidebar and add it under any name you like. After you install it, select it there and choose **Mark as installed**.

## Features

- Update checks for one game or all confirmed games
- Finds F95Zone threads by name when you have no link
- Tracked games tab for games you have not installed yet
- Handles site challenges in an embedded browser (see [Browser verification](#embedded-browser-verification))
- Picks up renamed and new folders while running
- No account and no analytics. Your library stays on your PC. Checks contact F95Zone, and DuckDuckGo when finding a link, in the same way visiting those sites would.

## Technical implementation

### Architecture

Rust with eframe/egui (immediate-mode UI). All network work runs on one background thread (`src/worker.rs`), one request at a time, paced 1.5 seconds apart. The UI polls the worker for results each frame.

| File | Role |
| --- | --- |
| `src/model.rs` | Library types (`Game`, `TrackedGame`), folder scanning, version parsing and comparison |
| `src/f95.rs` | F95Zone version tracker and thread fetching, DuckDuckGo search, candidate ranking |
| `src/worker.rs` | Background thread that runs requests sequentially |
| `src/webview.rs` | Embedded WebView2 browser used when a site challenge blocks plain HTTP |
| `src/app.rs` | App state, commands, worker and verification polling |
| `src/ui/` | Rendering: library, details pane, onboarding, tracked games, settings |

### Folder detection

Each watched folder is scanned every few seconds. An immediate subfolder is admitted as a game when it contains game markers (a launcher executable, `package.json`, or engine data such as Ren'Py, RPGMaker, or Unity folders). A subfolder that is not itself a game but contains a game one to three levels down (for example `Little Braver\LittleBraver\Game.exe` or `...\game_data\Game.exe`) resolves to the nested folder; several nested games become separate entries. Folders that fail detection are listed once and can be confirmed as games or skipped permanently. Renamed folders are matched back to their existing entry by creation time. A game whose folder disappears is removed, unless its watched root is temporarily unreadable, in which case its data is kept.

### Update checking

Confirmed games are checked in batches against the F95Zone version tracker (`sam/checker.php`, by thread id). Games the tracker does not know fall back to fetching the thread page and parsing the version from its title or starter post. Versions are compared numerically chunk by chunk, so `v1.10` is newer than `v1.9`. Changes to a game's sentinel files (root executables, `package.json`, engine data folders) after its version was confirmed mark the version unconfirmed until you reconfirm it.

### Thread finding

A game's name is its display name. It does not have to match the F95Zone thread title. When no link is set, the name is used as a DuckDuckGo search query. Candidates are then verified against F95Zone and ranked by name tokens and version tags, including the installed version when one is known. Only a confident match is shown, and nothing is stored until you confirm the suggestion.

### Tracked games

Tracked games are stored in the same `library.json` as installed games, under `watchlist`, and share the same id counter. A tracked entry has a name (any name you like) and optionally a thread URL and a current version. Checks record the latest version found on the thread. With a current version set, a newer latest version counts as an update and is included in the batch-check summary toast, like installed games. **Mark as installed** asks you to pick the game folder; the entry keeps its id and thread data and becomes a normal game. Its recorded current version becomes the installed version (confirmed); without one, the installed version is guessed from the folder name and left unconfirmed for you to check.

### Embedded browser verification

When Cloudflare (thread pages) or DuckDuckGo (search) blocks a plain HTTP request, the operation is queued for the embedded WebView2 browser (`wry`). The session starts hidden. Probe scripts classify the page as loading, challenge, blocked, or ready. If a challenge persists, the browser window is shown for you to solve it. Once the page loads, its HTML is read back and parsed exactly like an HTTP response, so the check or search completes as if it had not been blocked. Navigation inside the browser is confined to F95Zone thread pages, or DuckDuckGo search pages for search sessions.

### Data storage

Library, settings, and window placement live in `%APPDATA%\z95\` (`library.json`, `settings.json`, `window.json`). Saves are written to a temporary file, synced, kept as a `.bak` of the previous file, then renamed over the target. A file that fails to parse is quarantined to `*.corrupt-<timestamp>` instead of being overwritten. Only one instance runs per user profile, enforced with an OS mutex. The embedded browser profile (cookies and site clearance) is in `%LOCALAPPDATA%\z95\webview2-profile\`.

## Building from source

Requires Rust with the MSVC toolchain and the Visual Studio Build Tools (for `rc.exe`).

```powershell
cargo +stable-x86_64-pc-windows-msvc build --release --target x86_64-pc-windows-msvc
# -> target\x86_64-pc-windows-msvc\release\z95.exe (the only file needed)
```

The exe statically links the C runtime, so no VC++ redistributable is needed on a clean Windows install.

## Disclaimer

Z95 is an unofficial, community-made tool. It is not associated with, endorsed by, or sponsored by F95Zone or DuckDuckGo.

It reads public pages on those sites: the F95Zone version tracker and thread pages for checks, and DuckDuckGo search results for finding threads. Use it in line with each site's terms.

## License

GPL-3.0. See [LICENSE](LICENSE).
