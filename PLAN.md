# PLAN.md: Roadmap and implementation status for `pear-rs`

## Architectural decisions

- InnerTube client: Option A, `rustypipe` (`0.11`) plus a thin authenticated mutations module (`pear-ytm::actions`), isolated behind the `YtmProvider` trait. License: `GPL-3.0-or-later`.
- UI: `gpui-kit = "0.12"` (default `gpui-pre` backend; optional migration to `gpui-fast` later).
- Audio decoding: `symphonia = "0.6"` with `symphonia-opus = "0.1"` (pure Rust, no C or CMake).
- Dependencies: added to the root `Cargo.toml` incrementally, only when actually used.

## Stage 1: Workspace, `pear-core`, and `pear-app` UI shell (Completed)

- [x] Step 1.1: `rust-toolchain.toml`, root `Cargo.toml`, `crates/pear-core/Cargo.toml`, `error.rs`, `models/track.rs`.
- [x] Step 1.2: `pear-core/src/models/{collection.rs, queue.rs}` (`PlaybackQueue`, `RepeatMode`, non-destructive `Shuffle`, `insert_next`, `move_entry`, `peek_next`).
- [x] Step 1.3: `pear-core/src/{state.rs, events.rs, config.rs}` (`PlayerSnapshot`, `SponsorSegment`, `EventBus` on `flume`, `AppConfig` with TOML and `settings.json`).
- [x] Step 1.4: `crates/pear-app/Cargo.toml`, `main.rs`, `router.rs` (`NavigationHistory` Back/Forward), `theme.rs` (`Theme::change` and `Theme::update`).
- [x] Step 1.5: `app.rs` (`AppShell` with `cx.spawn` subscription to `EventBus`), `ui/{titlebar, sidebar, player_bar, right_panel}.rs`, Stage 1 test coordinator.
- [x] Step 1.6: `ui/pages/{mod, home, explore, library, search, settings, plugins}.rs` (6 screens, Album/Playlist/Artist previews, live theme accents, 1-click catalog of 15 plugins).

Verified: `cargo test --workspace` (15 tests: 14 in `pear-core`, 1 in `pear-app`) and `cargo clippy --workspace --all-targets` passed with 0 errors and 0 warnings.

## Stage 2: Audio engine `pear-audio` (Completed)

- [x] Step 2.1 (`step-2.1-audio-dsp.patch`):
  - `crates/pear-audio/Cargo.toml`, `src/lib.rs`, `src/error.rs`.
  - Complete lock-free DSP chain in `src/dsp/`:
    - `biquad.rs`: 10-band parametric EQ (RBJ biquad in `f64`, Flat/BassBoost/Vocal/Rock/Electronic presets).
    - `dynamics.rs`: `AudioCompressor`, `SilenceDetector`, `CrossfadeConfig` (equal-power).
    - `fft_tap.rs`: lock-free `FftTapProducer` (`ringbuf`) and `SpectrumAnalyzer` (`rustfft`, Hann window, logarithmic bands).
    - `mod.rs`: `DspPipeline`, `DspCommand`, smooth volume ramp (exponential/linear), and streaming speed/sample-rate resampler.
- [x] Step 2.2 (`step-2.2-audio-stream.patch`):
  - Added `reqwest = "0.12"` (`rustls-tls`, `stream`), `symphonia = "0.6"`, `symphonia-opus = "0.1"`, `bytes = "1"`, `tokio`, `tracing`, and `pear-core` to `pear-audio`.
  - `crates/pear-audio/src/stream.rs`: HTTP Range streaming (`MediaSource` for Symphonia), adaptive chunk cache, `BufferedRange` reporting, and automatic refresh of expired YouTube stream URLs (HTTP 403/410) through the `StreamUrlResolver` trait.
  - `crates/pear-audio/src/decoder.rs`: `SymphoniaDecoder` with `symphonia_opus::OpusDecoder` registration plus AAC/MP3/FLAC/Vorbis, accurate `seek(position_ms)`, and conversion to `f32` interleaved PCM.
- [x] Step 2.3 (`step-2.3-audio-engine.patch`):
  - Added `cpal = "0.18"`.
  - `crates/pear-audio/src/output.rs`: real-time CPAL output with lock-free `ringbuf::HeapRb<f32>` (0 allocations and 0 mutexes in the callback), device listing, and hot switching.
  - `crates/pear-audio/src/engine.rs`: `AudioEngine` orchestrating the decode thread, `DspPipeline`, `ringbuf`, CPAL, and `EventBus` (play/pause/stop/seek/volume/speed/crossfade hook, plus `SpectrumAnalyzer` access).

## Stage 3: `pear-ytm` and `pear-storage` (Completed)

- [x] Step 3.1 (`step-3.1-storage-db.patch`): `rusqlite = "0.43"` (`bundled`, WAL mode) with DB migrations, metadata cache (tracks/albums/playlists), local playlists, history, queue persistence, and disk cover cache (`directories`, `image`).
- [x] Step 3.2 (`step-3.2-storage-secrets-config.patch`): system keyring (`keyring` / `oo7`) for tokens and cookies without plaintext secret storage, plus `config.toml` load/save and `settings.json` import/export.
- [x] Step 3.3 (`step-3.3-ytm-provider.patch`): `YtmProvider` trait and `rustypipe = "0.11"` integration (Home, Explore, Charts, Moods, Search with suggestions, Album, Playlist, Artist, Radio, Related, Lyrics fallback, and Opus/AAC audio stream resolver with bitrate selection).
- [x] Step 3.4 (`step-3.4-ytm-auth-actions.patch`): authentication (Google OAuth Device Flow and Cookie auth through `pear-storage` keyring) and thin `actions.rs` module (mutations: like/dislike, playlist management, library/history sync).

Verified: `cargo test --workspace` (53 tests: 14 `pear-core`, 20 `pear-audio`, 9 `pear-storage`, 9 `pear-ytm`, 1 `pear-app`) and `cargo clippy --workspace --all-targets` passed with 0 errors and 0 warnings.

## Stage 4: UI integration with real audio, API, and OS (Completed)

- [x] Step 4.1 (`step-4.1a-app-controller.patch`, `fix-4.1a-persist-order.patch`, `step-4.1b-seekbar-dynamic-accent.patch`): replaced Stage 1 stub with real `AppController` (`pear-audio`, `pear-ytm`, `pear-storage`, FIFO persistence worker), real YouTube Music playback, pixel-accurate `SeekBar` with buffering and SponsorBlock markers, and dynamic accent color from cover art.
- [x] Step 4.2 (`step-4.2a-ui-data-and-covers.patch`, `fix-4.2a-styled-image.patch`, `step-4.2b-live-pages-and-search.patch`): virtualized lists (`uniform_list`) for 1000+ tracks, deduplicated async cover art cache in GPUI, and live Home / Explore / Library / Search (GPUI `Input` with live suggestions) / Album / Playlist / Artist screens.
- [x] Step 4.3 (`step-4.3a-command-palette-and-shortcuts.patch`, `fix-4.3a-palette-test-types.patch`, `step-4.3b-queue-dnd-mini-player-a11y.patch`): Command Palette (`Ctrl+K` / `Cmd+K`), global keyboard shortcuts, queue drag-and-drop reordering, in-window Mini-Player plus standalone Picture-in-Picture window, and AccessKit roles.
- [x] Step 4.4 (`step-4.4-os-integrations.patch`): OS integrations with `souvlaki` (Windows SMTC via safe `raw-window-handle` HWND, Linux MPRIS2, macOS Now Playing), procedural system tray (`tray-icon`) with native context menu, and global media hotkeys (`global-hotkey`).

## Stage 5: Modular plugin system `pear-plugins` (Completed)

- [x] Step 5.1 (`step-5.1-pear-plugins-core.patch`): `pear-plugins` crate with `PearPlugin` trait, typed settings schema (`Bool`, `Float`, `Int`, `Select`, `Text`) with auto-generated UI in Plugins Manager, `PluginManager` with hot-toggle without restart, lifecycle hooks, DSP slots, UI slots, and all 15 built-in plugin descriptors.
- [x] Step 5.2 (`step-5.2-sponsorblock-and-lyrics.patch`): live `SponsorBlockPlugin` (SponsorBlock segment API, SeekBar timeline markers, category-filtered auto-skip) and `SyncedLyricsPlugin` (LRCLib LRC parser + YouTube Music fallback, live Right Panel Lyrics tab with active line highlight and click-to-seek).
- [x] Step 5.3 (`step-5.3-discord-rpc-and-scrobbler.patch`): live `DiscordRpcPlugin` (`discord-rich-presence`, non-blocking IPC worker, Listening activity, elapsed timer, YouTube Music link) and `ScrobblerPlugin` (Last.fm with pure-Rust MD5 signing + ListenBrainz + persistent SQLite `scrobble_queue` offline retry queue).
- [x] Step 5.4 (`step-5.4-equalizer-and-compressor.patch`): wired live `AudioEngine::dsp_sender()` into `PluginContext` and implemented `EqualizerPlugin` (presets + 10-band custom sliders) and `AudioCompressorPlugin` (threshold/ratio/attack/release/makeup gain) over lock-free `DspCommand`.
- [x] Step 5.5 (`step-5.5-crossfade-and-skip-silences.patch`): implemented `CrossfadePlugin` (1 to 12 s equal-power transitions via `DspCommand::SetCrossfade`) and `SkipSilencesPlugin` (dBFS threshold and minimum silence duration via `DspCommand::SetSilenceDetector`).
- [x] Step 5.6 (`step-5.6-volume-and-playback-speed.patch`): implemented `PreciseVolumePlugin` (exponential DSP volume curve and fine-step Player Bar volume controls) and `PlaybackSpeedPlugin` (0.5x to 2.0x DSP tempo with Player Bar quick speed cycler).
- [x] Step 5.7 (`step-5.7-skip-disliked-and-disable-autoplay.patch`): implemented `SkipDislikedPlugin` (deduplicated automatic skip of disliked tracks) and `DisableAutoplayPlugin` (pauses newly loaded tracks once until manual Play).
- [x] Step 5.8 (`step-5.8-notifications-and-visualizer.patch`): implemented `NotificationsPlugin` (`notify-rust` with cached cover art) and `AudioVisualizerPlugin` (wired `AudioEngine::take_spectrum_analyzer()` to live GPUI FFT spectrum bars in the Player Bar).
- [x] Step 5.9 (`step-5.9-downloader.patch`): implemented `DownloaderPlugin` (local audio stream saving, filename sanitization, deduplication, and `lofty` metadata and cover art embedding, plus Player Bar download button) and removed the last catalog placeholder so all 15 built-in plugins are live implementations.

## Stage 6: Testing, edge cases, and optimization (Completed)

- [x] Step 6.1 (`step-6.1-headless-ui-tests.patch`): headless GPUI UI tests via `gpui_kit::TestSupportExt`, `TestAppContext`, and `VisualTestContext` covering landmarks, navigation, right panel, mini-player mode, Command Palette, EventBus updates, and live plugin hot-toggling.
- [x] Step 6.2 (`step-6.2-edge-cases-and-optimization.patch`): transient network drop/recovery exponential backoff retry in `HttpRangeStream` (plus mock-server recovery test), live auto-dismissing Toast overlay in `AppShell`, CPAL audio output device hot-swap selector in Settings with live toast feedback, bounded `CoverArtCache` LRU eviction, redundant `PlaybackPositionTick` repaint throttling, and clean `AppCommand::Stop` shutdown.
