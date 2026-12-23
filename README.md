# ClipFarm

ClipFarm is a standalone Windows app for turning gameplay clips into finished videos. It combines a clip stitcher, a copyright-free Music Library with live length filtering, a Thumbnail Maker, and optional local AI powered by [Ollama](https://ollama.com). It is a single native executable with no account, no cloud service and no API keys.

## Downloads

Grab the latest build from the [Releases](../../releases) page. **Both downloads bundle FFmpeg**, so ClipFarm works offline out of the box and you do not need to install FFmpeg yourself.

| Download | What it is |
| --- | --- |
| **ClipFarm-Setup.exe** | Windows installer. Installs per user into `%LOCALAPPDATA%\ClipFarm` (no admin/UAC prompt), adds a Start Menu shortcut, an optional Desktop shortcut, and an uninstaller in Add/Remove Programs. |
| **ClipFarm-Windows-Portable.zip** | Portable version. Unzip anywhere and run `ClipFarm.exe`. Keep the `ffmpeg` folder next to it. |

The bundled FFmpeg builds are the official static Windows "essentials" builds from [gyan.dev](https://www.gyan.dev/ffmpeg/builds/) and are licensed under the GNU GPL v3; their license is included as `FFMPEG-LICENSE.txt`.

## Features

- **Clip Stitcher**: add clips, include or exclude them, reorder them, and export one video.
- **Auto-order** clips and **auto-trim dead areas** (silent or inactive stretches) automatically.
- **Crossfade (xfade) transitions** between clips and an optional black-screen outro.
- **Music beat-sync**: detects BPM and beats of background music and aligns cuts to the beat.
- **Multi-GPU encoding**: uses NVIDIA NVENC, AMD AMF or Intel Quick Sync when available, with CPU fallback.
- **Optional ultrawide to 16:9 crop** for ultrawide recordings.
- **My Videos & Thumbnail Maker**: browse finished videos and design 1280x720 thumbnails with custom text, fonts, colors and outlines.
- **Music Library**: search copyright-free music from Openverse and the Internet Archive with no API key. Searches pull a large pool of tracks, and the live filter narrows them by length instantly as you type (seconds or `m:ss`), by license, or by text.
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
