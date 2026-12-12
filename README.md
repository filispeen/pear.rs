# pear-rs

> [!NOTE]  
> This repo was made in for my educational purposes to extend my skills working with AI. But i will not work on it unless i have job to do in other projects like [EDPE](https://github.com/filispeen/EDPE) but if anyone will use it and if anyone will occur some issue and report it, i work on it. 

A native cross-platform alternative to PEAR Desktop (YouTube Music desktop client, formerly `th-ch/youtube-music`), written in Rust with GPUI Kit (`longbridge/gpui-kit`).

The project replaces Electron and Chromium with GPU rendering (120 FPS), low memory usage (< 120 MB RAM), and a one-click modular plugin system for Windows, Linux (Wayland/X11), and macOS.

## Key technologies

- Rust: Edition 2024, MSRV `1.93+` (verified on `1.100.1`), Cargo Workspace (`resolver = "3"`).
- UI: `gpui-kit = "0.12"` (the sole UI dependency, re-exporting `gpui`, `gpui-base`, `gpui-component`, and assets; `gpui-pre` backend).
- Async runtime: background `tokio` runtime with a non-blocking `EventBus` on `flume` (no blocking operations on the GPUI UI thread).
- Audio and DSP: HTTP Range streaming (`reqwest 0.12`), `symphonia 0.6` with 100% pure-Rust Opus (`symphonia-opus 0.1`), a lock-free DSP chain (`ringbuf 0.4`, `rustfft 6`, RBJ biquad EQ, dynamic compressor, silence detector, resampler), and real-time `cpal 0.18` output.
- YouTube Music API: native InnerTube client `rustypipe 0.11` plus a thin authenticated mutations module behind the `YtmProvider` trait (no `yt-dlp`, Python, or Node.js).
- Storage and secrets: `rusqlite` (SQLite in WAL mode, `bundled`) and system keyring (`keyring` / `oo7`).
- OS integrations: `souvlaki` (SMTC / MPRIS2 / Now Playing), `tray-icon`, `global-hotkey`, and native OS notifications.

## Workspace architecture

```text
pear-rs/
├── Cargo.toml                  # Workspace manifest, shared dependencies, and lints
├── rust-toolchain.toml         # Pinned stable toolchain (clippy, rustfmt)
├── AGENTS.md                   # Engineering rules for AI agents and developers
├── PLAN.md                     # Staged roadmap and current progress
└── crates/
    ├── pear-core/              # [Done] Domain models, queue, player state, EventBus, config
    ├── pear-audio/             # [Done] Lock-free DSP, HTTP Range streaming, Symphonia/Opus, CPAL
    ├── pear-ytm/               # [Done] InnerTube client (rustypipe), OAuth/Cookie auth, mutations
    ├── pear-storage/           # [Done] SQLite (WAL), cover cache, keyring/oo7, config.toml/JSON
    ├── pear-plugins/           # [Stage 5] PearPlugin trait, hot-toggle manager, 15 built-in plugins
    └── pear-app/               # [Shell done] GPUI Kit 0.12 interface, navigation, themes, OS integrations
```

## Build and run

### Prerequisites

- Rust `1.93+` (`rustup` picks up `rust-toolchain.toml` automatically).
- Standard system graphics libraries for GPUI (Windows: DirectX / Vulkan SDK if needed; Linux: Wayland/X11 and Vulkan; macOS: Metal).

### Commands

```bash
# Run the application
cargo run -p pear-app

# Run all workspace tests
cargo test --workspace

# Check lints (unsafe_code, unwrap_used, expect_used are denied)
cargo clippy --workspace --all-targets

# Run with verbose logging
RUST_LOG=pear_app=debug,pear_core=debug,pear_audio=debug cargo run -p pear-app
```

## Current status

- Stage 1 (`pear-core` and `pear-app` shell): completed.
- Stage 2 (`pear-audio`): completed (DSP pipeline, HTTP Range streaming, `symphonia 0.6` with `symphonia-opus`, `cpal 0.18`, `AudioEngine`, 20 tests).
- Stage 3 (`pear-storage` and `pear-ytm`): completed (SQLite WAL, cover cache, `keyring`/`oo7`, `config.toml`/`settings.json`, `rustypipe 0.11`, OAuth/Cookie auth, InnerTube mutations, 18 tests).
- Next step (Stage 4, Step 4.1): wire a real `AppController` (`pear-audio`, `pear-ytm`, `pear-storage`) into `pear-app`, with real YouTube Music playback, `SeekBar`, and dynamic cover-art accent colors.

See [`PLAN.md`](PLAN.md) for the full checklist.

## License

Licensed under GPL-3.0-or-later (aligned with `rustypipe`).
