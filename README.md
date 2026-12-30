# Z95

<p align="center"><img src="assets/branding/z95-text-256.png" width="280" alt="Z95"></p>

Z95 watches your F95Zone game folders and tells you when a newer version is out.

## Contents

- [Download](#download)
- [How to use](#how-to-use)
- [Features](#features)
- [Technical implementation](#technical-implementation)
- [Building from source](#building-from-source)
- [Disclaimer](#disclaimer)
- [License](#license)

## Download

Download `z95.exe` from the [Releases page](../../releases) and run it. There is nothing to install and no extra files. It runs on 64-bit Windows 10 (1809+) or Windows 11.

## How to use

1. Add the folder that contains your game folders.
2. Confirm the version you have installed for each game found.
3. Run **Check confirmed**; games with updates are marked in the background.

To follow a game before installing it, add it under **Tracked games** in the sidebar, then use **Mark as installed** once you have the folder.

## Features

- Update checks for one game or all confirmed games
- Finds F95Zone threads by name when you have no link
- Tracked games tab for games you have not installed yet
- Handles site challenges in an embedded browser
- Picks up renamed and new folders while running
- No account, no analytics. Your library stays on your PC.

## Technical implementation

Rust with eframe/egui. All network work runs on one background thread (`src/worker.rs`), one request at a time, paced 1.5 seconds apart.

| File | Role |
| --- | --- |
| `src/model.rs` | Library types, folder scanning, version parsing and comparison |
| `src/f95.rs` | Version tracker, thread fetching, discovery, candidate ranking |
| `src/worker.rs` | Background thread that runs requests sequentially |
| `src/webview.rs` | Embedded WebView2 browser for site challenges |
| `src/app.rs` | App state, commands, worker and verification polling |
| `src/ui/` | Library, details pane, onboarding, tracked games, settings |

**Folder detection.** Watched folders are scanned every few seconds. A subfolder counts as a game when it has game markers such as a launcher executable, `package.json`, or engine data (Ren'Py, RPGMaker, Unity). A wrapper folder holding a game one to three levels down resolves to the nested folder, and several nested games become separate entries. Folders that fail detection can be confirmed or skipped permanently, renamed folders are matched by creation time, and a missing folder removes its entry unless the watched root is temporarily unreadable.

**Update checking.** Confirmed games are checked in batches against the F95Zone version tracker (`sam/checker.php`, by thread id); games it does not know fall back to the thread page title or starter post. Versions compare numerically (`v1.10` > `v1.9`). Changing a game's sentinel files (root executables, `package.json`, engine data) after confirmation marks its version unconfirmed until you reconfirm it.

**Thread finding.** Names are display names and need not match the F95Zone title. With no link set, the name is matched against a local index of thread URLs built from the site's public sitemap (cached locally and refreshed when the sitemap changes), falling back to Brave then DuckDuckGo search for newer threads. Candidates are ranked by name tokens and version, including the installed version when known, and verified against F95Zone. Nothing is stored until you confirm the suggestion.

**Tracked games.** Entries live in `library.json` under `watchlist`, with a free-form name and optional thread URL and current version. Checks record the latest version; with a current version set, a newer latest version counts as an update. **Mark as installed** turns the entry into a normal game in the folder you pick, keeping its id and thread data.

**Browser verification.** When Cloudflare or DuckDuckGo blocks a plain HTTP request, the embedded WebView2 browser (`wry`) loads the page instead. Sessions start hidden and only appear if a challenge needs you; the loaded HTML is then parsed like an HTTP response. Navigation stays on F95Zone thread pages, or DuckDuckGo search pages for search sessions.

**Data storage.** Library, settings, window placement, and the cached thread index live in `%APPDATA%\z95\`. Saves go to a temporary file, are synced, keep a `.bak`, then rename over the target; unparseable files are quarantined rather than overwritten. The browser profile (cookies and clearance) is in `%LOCALAPPDATA%\z95\webview2-profile\`, and only one instance runs per user profile.

## Building from source

Requires the Rust MSVC toolchain and the Visual Studio Build Tools (for `rc.exe`).

```powershell
cargo +stable-x86_64-pc-windows-msvc build --release --target x86_64-pc-windows-msvc
# -> target\x86_64-pc-windows-msvc\release\z95.exe (the only file needed)
```

The exe statically links the C runtime, so no VC++ redistributable is needed.

## Disclaimer

Z95 is an unofficial tool, not associated with F95Zone, Brave, or DuckDuckGo. It reads their public pages (version tracker, thread pages, sitemap, and search results when needed); use it in line with each site's terms.

## License

GPL-3.0. See [LICENSE](LICENSE).
