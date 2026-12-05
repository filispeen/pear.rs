# PLAN.md — Дорожня карта та стан реалізації `pear-rs`

## Зафіксовані архітектурні рішення

- **InnerTube-клієнт**: Варіант А — `rustypipe` (`0.11`) + тонкий модуль авторизованих мутацій (`pear-ytm::actions`), ізольовані за трейтом `YtmProvider`. Ліцензія: `GPL-3.0-or-later`.
- **UI**: `gpui-kit = "0.12"` (дефолтний бекенд `gpui-pre`, міграція на `gpui-fast` опціональна пізніше).
- **Декодування аудіо**: `symphonia = "0.6"` + `symphonia-opus = "0.1"` (pure Rust, без C/CMake).
- **Залежності**: додаються в кореневий `Cargo.toml` поетапно, лише коли реально використовуються.

---

## Етап 1 — Workspace, `pear-core` і каркас UI `pear-app` ✅ ЗАВЕРШЕНО

- [x] **Крок 1.1**: `rust-toolchain.toml`, кореневий `Cargo.toml`, `crates/pear-core/Cargo.toml`, `error.rs`, `models/track.rs`.
- [x] **Крок 1.2**: `pear-core/src/models/{collection.rs, queue.rs}` (`PlaybackQueue`, `RepeatMode`, неруйнівний `Shuffle`, `insert_next`, `move_entry`, `peek_next`).
- [x] **Крок 1.3**: `pear-core/src/{state.rs, events.rs, config.rs}` (`PlayerSnapshot`, `SponsorSegment`, `EventBus` на `flume`, `AppConfig` з TOML та `settings.json`).
- [x] **Крок 1.4**: `crates/pear-app/Cargo.toml`, `main.rs`, `router.rs` (`NavigationHistory` Back/Forward), `theme.rs` (`Theme::change` + `Theme::update`).
- [x] **Крок 1.5**: `app.rs` (`AppShell` із підпискою `cx.spawn` на `EventBus`), `ui/{titlebar, sidebar, player_bar, right_panel}.rs`, тестовий координатор Етапу 1.
- [x] **Крок 1.6**: `ui/pages/{mod, home, explore, library, search, settings, plugins}.rs` (6 екранів, прев'ю Album/Playlist/Artist, живі акценти теми, 1-клік каталог 15 плагінів).

**Перевірено:** `cargo test --workspace` (15 тестів: 14 у `pear-core`, 1 у `pear-app`) + `cargo clippy --workspace --all-targets` — 0 помилок, 0 попереджень.

---

## Етап 2 — Аудіо-рушій `pear-audio` ✅ ЗАВЕРШЕНО

- [x] **Крок 2.1 (`step-2.1-audio-dsp.patch`)**:
  - `crates/pear-audio/Cargo.toml`, `src/lib.rs`, `src/error.rs`.
  - Повний lock-free DSP-ланцюг у `src/dsp/`:
    - `biquad.rs` — 10-смуговий параметричний EQ (RBJ biquad у `f64`, пресети Flat/BassBoost/Vocal/Rock/Electronic).
    - `dynamics.rs` — `AudioCompressor`, `SilenceDetector`, `CrossfadeConfig` (equal-power).
    - `fft_tap.rs` — lock-free `FftTapProducer` (`ringbuf`) + `SpectrumAnalyzer` (`rustfft`, вікно Ханна, логарифмічні смуги).
    - `mod.rs` — `DspPipeline` + `DspCommand` + плавна рампа гучності (експоненційна/лінійна) + потоковий ресемплер швидкості/sample-rate.
- [x] **Крок 2.2 (`step-2.2-audio-stream.patch`)**:
  - Додати `reqwest = "0.12"` (`rustls-tls`, `stream`), `symphonia = "0.6"`, `symphonia-opus = "0.1"`, `bytes = "1"`, `tokio`, `tracing`, `pear-core` у `pear-audio`.
  - `crates/pear-audio/src/stream.rs`: HTTP Range streaming (`MediaSource` для Symphonia), адаптивний кеш чанків, звітність `BufferedRange`, автооновлення протухлих URL потоків YouTube (HTTP 403/410) через трейт `StreamUrlResolver`.
  - `crates/pear-audio/src/decoder.rs`: `SymphoniaDecoder` із реєстрацією `symphonia_opus::OpusDecoder` + AAC/MP3/FLAC/Vorbis, точний `seek(position_ms)`, конвертація у `f32` interleaved PCM.
- [x] **Крок 2.3 (`step-2.3-audio-engine.patch`)**:
  - Додати `cpal = "0.18"`.
  - `crates/pear-audio/src/output.rs`: real-time CPAL вивід із lock-free `ringbuf::HeapRb<f32>` (0 алокацій і 0 mutex у callback), перелік пристроїв та перемикання на льоту.
  - `crates/pear-audio/src/engine.rs`: `AudioEngine` (оркестрація decode thread ↔ `DspPipeline` ↔ `ringbuf` ↔ CPAL ↔ `EventBus`, play/pause/stop/seek/volume/speed/crossfade hook, віддача `SpectrumAnalyzer`).

---

## Етап 3 — `pear-ytm` + `pear-storage` ✅ ЗАВЕРШЕНО

- [x] **Крок 3.1 (`step-3.1-storage-db.patch`)**: `rusqlite = "0.43"` (`bundled`, WAL-режим) — міграції БД, кеш метаданих (треки/альбоми/плейлисти), локальні плейлисти, історія, збереження/відновлення черги, дисковий кеш обкладинок (`directories`, `image`).
- [x] **Крок 3.2 (`step-3.2-storage-secrets-config.patch`)**: системний keyring (`keyring` / `oo7`) для токенів/cookies без зберігання секретів у відкритому вигляді + завантаження/збереження `config.toml` та імпорт/експорт `settings.json`.
- [x] **Крок 3.3 (`step-3.3-ytm-provider.patch`)**: трейт `YtmProvider`, інтеграція `rustypipe = "0.11"` (Home, Explore, Charts, Moods, Search + suggestions, Album, Playlist, Artist, Radio, Related, Lyrics fallback, резолвер аудіопотоків Opus/AAC із вибором бітрейту).
- [x] **Крок 3.4 (`step-3.4-ytm-auth-actions.patch`)**: авторизація (Google OAuth Device Flow + Cookie auth через `pear-storage` keyring) та тонкий модуль `actions.rs` (мутації: like/dislike, керування плейлистами, синхронізація бібліотеки/історії).

**Перевірено:** `cargo test --workspace` (53 тести: 14 `pear-core`, 20 `pear-audio`, 9 `pear-storage`, 9 `pear-ytm`, 1 `pear-app`) + `cargo clippy --workspace --all-targets` — 0 помилок, 0 попереджень.

---

## Етап 4 — Інтеграція UI з реальним аудіо, API та ОС 🔄 У РОБОТІ

- [ ] **Крок 4.1 (НАСТУПНИЙ КРОК)**: Заміна `spawn_stage1_coordinator` у `pear-app` на реальний `AppController` (`pear-audio` + `pear-ytm` + `pear-storage`), реальне відтворення YouTube Music, піксельно-точний `SeekBar` із відображенням буферизації та SponsorBlock-маркерів, динамічний акцент з обкладинки.
- [ ] **Крок 4.2**: Віртуалізовані списки (`uniform_list` / `gpui-base` virtual list) на 1000+ треків, асинхронний кеш обкладинок у GPUI, повноцінні екрани Home / Explore / Library / Search (інпут із live-підказками) / Album / Playlist / Artist.
- [ ] **Крок 4.3**: Command Palette (`Ctrl+K` / `Cmd+K`), повна клавіатурна навігація, drag-and-drop у черзі, Mini-Player / Picture-in-Picture вікно, AccessKit-ролі.
- [ ] **Крок 4.4**: Системні інтеграції ОС — `souvlaki` (Windows SMTC, Linux MPRIS2, macOS Now Playing), системний трей (`tray-icon`), глобальні гарячі клавіші (`global-hotkey`).

---

## Етап 5 — Модульна система плагінів `pear-plugins` ⏳ ЗАПЛАНОВАНО

- [ ] **Крок 5.1**: Крейт `pear-plugins` — трейт `PearPlugin`, типізована схема налаштувань з автогенерацією UI в Plugins Manager, `PluginManager` із hot-toggle без перезапуску, хуки життєвого циклу, DSP-слоти та UI-слоти.
- [ ] **Кроки 5.2–5.9** (по 1–2 плагіни за крок):
  1. **SponsorBlock** (API сегментів + маркери на таймлайні + автопропуск)
  2. **Synced Lyrics** (LRCLib API + YT Music fallback + автопрокрутка + клік-seek)
  3. **Discord Rich Presence** (`discord-rich-presence`)
  4. **Scrobbler** (Last.fm + ListenBrainz + офлайн черга повтору в SQLite)
  5. **Equalizer** (UI 10 смуг + пресети поверх `DspPipeline`)
  6. **Audio Compressor** (UI порогу/ratio/attack/release поверх `DspPipeline`)
  7. **Crossfade** (1–12 с плавне зведення між треками)
  8. **Skip Silences** (dBFS поріг поверх `SilenceDetector`)
  9. **Exponential & Precise Volume** (крива + точний крок колесом + HUD)
  10. **Playback Speed** (0.5x–2.0x контрол у player bar)
  11. **Skip Disliked Songs**
  12. **Disable Autoplay**
  13. **Notifications** (`notify-rust` із обкладинкою та кнопками де підтримує ОС)
  14. **Audio Visualizer** (рендеринг `SpectrumAnalyzer` через GPUI Canvas)
  15. **Downloader** (локальне збереження потоку + теги/обкладинка через `lofty`)

---

## Етап 6 — Тестування, edge-cases та оптимізація ⏳ ЗАПЛАНОВАНО

- [ ] Headless UI-тести через `gpui_kit::TestSupportExt`.
- [ ] Обробка edge-cases: обрив/відновлення мережі, протухлі URL посеред треку, гаряча заміна аудіопристрою, коректний shutdown.
- [ ] Профілювання пам'яті (< 120 МБ RAM) і кадрів (120 FPS), опціональний бенчмарк `gpui-fast`.
