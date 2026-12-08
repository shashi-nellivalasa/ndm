# Maglev (NDM)

Lightweight cross-platform torrent, HTTP/HLS/DASH, and media downloader ported from [Maglev](https://github.com/Kaos599/Maglev) to **Rust + Tauri v2 + Preact + TypeScript** for Desktop and Android.

## Downloads

| Platform | Version | Download |
| --- | --- | --- |
| **Android** *(Universal: `arm64-v8a`, `armeabi-v7a`, `x86_64`)* | Latest Release | [Latest GitHub Release](https://github.com/shashi-nellivalasa/ndm/releases/latest) |
| **Android** *(Universal APK)* | `v1.1` | [Maglev-v1.1-android.apk](https://github.com/shashi-nellivalasa/ndm/releases/download/v1.1/Maglev-v1.1-android.apk) |
| **Android** *(Previous APK)* | `v1.0` | [Maglev-v1.0-android.apk](https://github.com/shashi-nellivalasa/ndm/releases/download/v1.0/Maglev-v1.0-android.apk) |
| **All Releases & Checksums** | — | [GitHub Releases](https://github.com/shashi-nellivalasa/ndm/releases) |
| **CI Development Builds** | `main` | [Android CI Artifacts](https://github.com/shashi-nellivalasa/ndm/actions/workflows/ci.yml) |

> **Note:** Release APKs are built automatically via GitHub Actions on `v*` tags (`release.yml`). Unless custom signing secrets (`ANDROID_KEYSTORE_*`) are configured, CI signs APKs with an ephemeral test certificate so they can still be installed directly for testing.

## Features

- **Torrents & Direct Downloads:** Native Rust core (`crates/maglev-core` powered by vendored `librqbit`) supporting magnet links, `.torrent` files, sequential streaming, file priority selection, speed limits, and multi-part HTTP / HLS / DASH downloads.
- **Search & RSS Feeds:** 40+ built-in public torrent search sources, custom Torznab indexers, RSS feed subscriptions with auto-download rules, and watchlists.
- **Subtitles & Debrid:** Subtitle search across 21+ sources + OpenSubtitles REST API integration, alongside Debrid client support for TorBox, Real-Debrid, AllDebrid, and Offcloud.
- **Browser & Ad Blocking:** Integrated `adblock-rust` filter engine (`easylist`, `easyprivacy`, `hagezi`, custom lists) and desktop multi-webview browser with media/stream sniffing (`maglev-sniff://`).
- **Video Sites & Assistant:** Desktop `yt-dlp` / `ffmpeg` video & audio downloads (`mp3lame-sys`), Netscape `cookies.txt` import, transfer statistics, backup/restore, and an optional OpenRouter AI assistant.

## Architecture

- [`crates/maglev-core`](crates/maglev-core): Shared Rust BitTorrent, HTTP/HLS/DASH, Debrid, adblock filter, storage guard, and MP3 encoding engine.
- [`src-tauri`](src-tauri): Tauri v2 desktop & Android backend exposing engine, debrid, filters, network proxy, video-site, and multi-webview browser commands.
- [`src`](src): Lightweight Preact + Vite + TypeScript frontend.

## Building from Source

### Prerequisites
- Node.js 20+
- Rust (`rustup`)
- **Desktop:** Platform WebView prerequisites (`WebView2` + MSVC Build Tools on Windows; `webkit2gtk` on Linux)
- **Android:** Android SDK (`android-34` / `android-35`), NDK `27.2.12479018`, Java 17, and Rust Android targets (`aarch64-linux-android`, `armv7-linux-androideabi`, `x86_64-linux-android`)

### Commands
```bash
npm install
npx tsc --noEmit

# Desktop
npm run tauri dev
npm run tauri build

# Android
npx tauri android init
npx tauri android build --apk --target aarch64 --target armv7 --target x86_64
```

## License

Licensed under **GPL-3.0-only** — see [LICENSE](LICENSE). Derived from [Kaos599/Maglev](https://github.com/Kaos599/Maglev).
