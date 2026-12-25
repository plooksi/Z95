# Z95

<p align="center"><img src="assets/branding/z95-text-256.png" width="280" alt="Z95"></p>

Z95 watches your F95Zone game folders and tells you when a newer version is out.

## Download

Download `z95.exe` from the [Releases page](../../releases) and run it — no installation, no extra files needed.

Requires 64-bit Windows 10 (1809+) or Windows 11. Update checks work out of the box; the embedded-browser fallback for site challenges uses the [WebView2 Runtime](https://developer.microsoft.com/microsoft-edge/webview2/), which ships with Windows 11 and most recent Windows 10 installs.

## How to use

1. **Add folder** — point Z95 at the folder containing your game folders. Games nested inside wrapper folders are found too.
2. **Confirm versions** — answer once per game what version you have installed.
3. **Check confirmed** — Z95 checks F95Zone in the background and flags games with updates.

Want to follow a game before you install it? Open the **Tracked games** tab below your folders, add it there, and Z95 will keep an eye on its latest version. When you install it, mark it installed to start comparing versions.

## Features

- Automatic update checks, one game or all confirmed games at once
- Finds F95Zone threads by name when you don't have a link
- **Tracked games** tab for games you follow but haven't installed yet
- Passes Cloudflare/DuckDuckGo challenges in an embedded browser, then resumes automatically
- Renames and new folders are picked up while the app is running
- No account and no analytics — your library stays on your PC; checks only contact F95Zone (and DuckDuckGo when finding a link), like visiting those sites

## Where your data lives

- Library and settings: `%APPDATA%\z95\`
- Embedded-browser profile: `%LOCALAPPDATA%\z95\webview2-profile\`

## Building from source

Requires Rust with the MSVC toolchain and the Visual Studio Build Tools:

```powershell
cargo +stable-x86_64-pc-windows-msvc build --release --target x86_64-pc-windows-msvc
# -> target\x86_64-pc-windows-msvc\release\z95.exe (the only file needed)
```

The exe statically links the C runtime, so no VC++ redistributable is needed on a clean Windows install.

## Not affiliated with F95Zone

Z95 is an unofficial, community-made tool. It is **not associated with, endorsed by, or sponsored by F95Zone** (or DuckDuckGo).

It works by reading public pages on those sites: F95Zone's version tracker and thread pages for update checks, and DuckDuckGo search results to find a game's thread when you don't have a link. If a site shows a bot challenge, Z95 opens it in an embedded browser so you can pass it yourself. Please use it responsibly and in line with each site's terms.

## License

GPL-3.0 — see [LICENSE](LICENSE).
