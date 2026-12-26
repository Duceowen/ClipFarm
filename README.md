# ClipFarm

ClipFarm is a standalone Windows app for turning gameplay clips into finished videos and Shorts. It combines a clip stitcher, Shorts Remix, a copyright-free Music Library, a Thumbnail Maker, YouTube Studio upload, and optional local AI powered by [Ollama](https://ollama.com). It is a single native executable with no account, no cloud service and no API keys.

## Downloads

Grab the latest build from the [Releases](../../releases) page. **Both downloads bundle FFmpeg**, so ClipFarm works offline out of the box and you do not need to install FFmpeg yourself.

| Download | What it is |
| --- | --- |
| **ClipFarm-Setup.exe** | Windows installer. Installs per user into `%LOCALAPPDATA%\ClipFarm` (no admin/UAC prompt), adds a Start Menu shortcut, an optional Desktop shortcut, and an uninstaller in Add/Remove Programs. |
| **ClipFarm-Windows-Portable.zip** | Portable version. Unzip anywhere and run `ClipFarm.exe`. Keep the `ffmpeg` folder next to it. |

The bundled FFmpeg builds are the official static Windows "essentials" builds from [gyan.dev](https://www.gyan.dev/ffmpeg/builds/) and are licensed under the GNU GPL v3; their license is included as `FFMPEG-LICENSE.txt`.

## Features

- **Clip Stitcher & Companion 9:16 Short**: add clips, reorder them, and export your main video — optionally rendering a companion 9:16 Short directly from the raw clips at the same time with distinct hook-first pacing (AI-ordered when Ollama is enabled) and the exact same music track.
- **Streamlined Video -> Thumbnail -> YouTube Pipeline**: freshly exported videos and saved thumbnails auto-sync across Thumbnail Maker and YouTube Upload with one-click next-step buttons, plus seamless Music Library <-> Stitcher & Shorts Remix integration.
- **Auto-order** clips and **auto-trim dead areas** (silent or inactive stretches) automatically.
- **Crossfade (xfade) transitions** between clips and an optional black-screen outro.
- **One-Click Archive (`_used`) Loader**: switch between Active Clips and Archive (`_used`) right in Clip Stitcher to recursively load all previously used clips (including nested session subfolders) in one click while keeping archived originals untouched.
- **Beat-Synced Kill Montage**: automatically locates the peak kill/explosion moment in each clip and hard-cuts directly on your music track's BPM beat grid (4, 8, or 16 beats per kill).
- **Music beat-sync**: detects BPM and beats of background music and aligns cuts to the beat.
- **Multi-GPU encoding**: uses NVIDIA NVENC, AMD AMF or Intel Quick Sync when available, with CPU fallback.
- **Optional ultrawide to 16:9 crop** for ultrawide recordings.
- **Studio Dark UI & custom icon**: dark obsidian studio theme with Solar Orange accents and a custom ClipFarm icon.
- **Shorts Remix**: turn a video into a vertical YouTube Short of 2 minutes or less. An offline scanner finds kills, explosions, and action peaks; optional local AI can pick and order the best hooks. Choose a 9:16 center crop with horizontal pan, or a blurred background.
- **Playable Live Video Preview**: play, pause, and scrub videos inside the app instead of relying on a still frame.
- **My Videos & Thumbnail Maker**: browse finished videos and design thumbnails with custom text, fonts, colors and outlines. Landscape videos use 1280x720 (16:9); vertical Shorts use 1080x1920 (9:16), detected automatically.
- **Music Library**: find fast, instrumental, copyright-clean music for kill clips and montages with no API key. It opens on the **Action / Kill Clips** picks, with quick vibes for **Metal / Hard Rock**, **Synthwave**, **Fast Electronic**, **Epic / Boss** and **Phonk / Bass**. Tracks come only from clean catalogs: **Incompetech** (Kevin MacLeod, CC-BY 4.0), **OpenGameArt** (CC0 / CC-BY, license re-checked on each track page) and **Jamendo** instrumentals via Openverse. Unverified Internet Archive uploads are not used, because uploaders can label commercial albums as public domain there. **Instrumental Only** and **Filter AI Slop** are on by default. The live filter narrows results by length instantly as you type (seconds or `m:ss`), by license, or by text. Preview volume is adjustable.
- **YouTube Studio Upload**: copy the title, description (including music credit), and tags, then open YouTube Studio with the video highlighted in Explorer. Optional direct upload uses the YouTube Data API v3 with your own Google OAuth desktop client, including a custom thumbnail.
- **Optional local AI (Ollama)**: pick the best thumbnail frame, pick an opener hook, suggest thumbnail text, titles and tags, and order clips for pacing. Everything runs locally on your machine; AI is off by default.

## Quick Start

1. Download `ClipFarm-Setup.exe` or `ClipFarm-Windows-Portable.zip` from Releases.
2. Install, or unzip and run `ClipFarm.exe`.
3. In **Folders & Settings**, choose your clips folder and output folder.
4. Add clips in **Clip Stitcher**, pick music if you like, and export.

### FFmpeg

FFmpeg is bundled with both downloads. ClipFarm looks for FFmpeg in this order:

1. A custom path you set in **Folders & Settings**.
2. `ffmpeg\bin\ffmpeg.exe` next to `ClipFarm.exe` (bundled).
3. `ffmpeg.exe` next to `ClipFarm.exe`.
4. Your system `PATH`, WinGet installs, and common folders such as `C:\ffmpeg\bin`.

If you build from source or use a bare `ClipFarm.exe`, install FFmpeg yourself (for example `winget install Gyan.FFmpeg`) or put the FFmpeg binaries in an `ffmpeg\bin` folder next to the exe.

### Optional local AI

1. Install [Ollama](https://ollama.com/download).
2. Pull a vision model, for example `ollama pull llava:7b`.
3. In ClipFarm, open **Folders & Settings**, enable **Enable Local AI (Ollama)** and pick the model.

## Building from source

Requires [Rust](https://rustup.rs) (stable). To build the Windows exe on Windows:

```
cargo build --release
```

The exe is written to `target\release\ClipFarm.exe`.

To cross-compile for Windows from Linux, install the MinGW-w64 toolchain and run:

```
rustup target add x86_64-pc-windows-gnu
cargo build --release --target x86_64-pc-windows-gnu
```

Run the tests with `cargo test`.

### Building the installer

Install [NSIS](https://nsis.sourceforge.io/), stage `ClipFarm.exe`, `ffmpeg/bin/*.exe` and `FFMPEG-LICENSE.txt` in a folder, then run from the repository root:

```
makensis -DSTAGE=<stage folder> -DOUTFILE=ClipFarm-Setup.exe installer/clipfarm.nsi
```

Pushing a tag starting with `v` runs the GitHub Actions workflow in `.github/workflows/release.yml`, which builds both downloads with bundled FFmpeg and attaches them to the release.

## License

ClipFarm is released under the [MIT License](LICENSE). Bundled FFmpeg binaries are separate programs under the GNU GPL v3 (see `FFMPEG-LICENSE.txt` in the downloads).
