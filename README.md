# pear-rs

Нативна кросплатформна альтернатива **PEAR Desktop** (YouTube Music desktop client, раніше `th-ch/youtube-music`), написана мовою **Rust** із використанням **GPUI Kit** (`longbridge/gpui-kit`).

Мета проєкту — відмовитися від Electron/Chromium і забезпечити надшвидкий GPU-рендеринг (**120 FPS**), низьке споживання пам'яті (**< 120 МБ RAM**) та повну модульну систему плагінів в один клік для **Windows**, **Linux (Wayland/X11)** і **macOS**.

---

## Ключові технології

- **Rust** — Edition 2024, MSRV `1.92+` (перевірено на `1.100.1`), Cargo Workspace (`resolver = "3"`).
- **UI** — `gpui-kit = "0.12"` (єдина UI-залежність, реекспортує `gpui`, `gpui-base`, `gpui-component` та асети; бекенд `gpui-pre`).
- **Асинхронність** — фоновий `tokio` runtime + неблокуюча шина команд і подій `EventBus` на `flume` (жодних блокуючих операцій у UI-потоці GPUI).
- **Аудіо та DSP** — HTTP Range streaming (`reqwest 0.12`) + `symphonia 0.6` із 100% pure-Rust Opus (`symphonia-opus 0.1`) + lock-free DSP-ланцюг (`ringbuf 0.4`, `rustfft 6`, RBJ biquad EQ, динамічний компресор, детектор тиші, ресемплер) + real-time вивід `cpal 0.18`.
- **YouTube Music API** — нативний InnerTube-клієнт `rustypipe 0.11` + тонкий модуль авторизованих мутацій за трейтом `YtmProvider` (без `yt-dlp`, Python або Node.js).
- **Сховище та секрети** — `rusqlite` (SQLite у WAL-режимі, `bundled`) + системний keyring (`keyring` / `oo7`).
- **Системні інтеграції** — `souvlaki` (SMTC / MPRIS2 / Now Playing), `tray-icon`, `global-hotkey`, нативні сповіщення ОС.

---

## Архітектура Workspace

```text
pear-rs/
├── Cargo.toml                  # Workspace manifest, спільні залежності та лінти
├── rust-toolchain.toml         # Фіксація stable toolchain (clippy, rustfmt)
├── AGENTS.md                   # Інженерні правила для AI-агентів та розробників
├── PLAN.md                     # Поетапна дорожня карта та поточний прогрес
└── crates/
    ├── pear-core/              # [Готово] Доменні моделі, черга, стан плеєра, EventBus, конфіг
    ├── pear-audio/             # [Готово] Lock-free DSP, HTTP Range streaming, Symphonia/Opus, CPAL
    ├── pear-ytm/               # [Готово] InnerTube клієнт (rustypipe), OAuth/Cookie auth, мутації
    ├── pear-storage/           # [Готово] SQLite (WAL), кеш обкладинок, keyring/oo7, config.toml/JSON
    ├── pear-plugins/           # [Етап 5] Trait PearPlugin, hot-toggle менеджер, 15 вбудованих плагінів
    └── pear-app/               # [Каркас готовий] GPUI Kit 0.12 інтерфейс, навігація, теми, інтеграції ОС
```

---

## Збірка та запуск

### Передумови
- Rust `1.92+` (`rustup` автоматично підхопить `rust-toolchain.toml`).
- Стандартні системні бібліотеки графіки для GPUI (Windows: DirectX / Vulkan SDK за потреби; Linux: Wayland/X11 + Vulkan; macOS: Metal).

### Команди

```bash
# Запустити застосунок
cargo run -p pear-app

# Прогнати всі тести workspace
cargo test --workspace

# Перевірити лінти (unsafe_code, unwrap_used, expect_used заборонені)
cargo clippy --workspace --all-targets

# Запуск із детальним логуванням
RUST_LOG=pear_app=debug,pear_core=debug,pear_audio=debug cargo run -p pear-app
```

---

## Поточний статус

- **Етап 1 (`pear-core` + каркас `pear-app`)**: повністю завершено.
- **Етап 2 (`pear-audio`)**: повністю завершено (DSP-пайплайн, HTTP Range streaming, `symphonia 0.6` + `symphonia-opus`, `cpal 0.18`, `AudioEngine`, 20 тестів).
- **Етап 3 (`pear-storage` + `pear-ytm`)**: повністю завершено (SQLite WAL, кеш обкладинок, `keyring`/`oo7`, `config.toml`/`settings.json`, `rustypipe 0.11`, OAuth/Cookie auth, InnerTube мутації, 18 тестів).
- **Наступний крок — Етап 4, Крок 4.1**: підключення реального `AppController` (`pear-audio` + `pear-ytm` + `pear-storage`) у `pear-app`, реальне відтворення YouTube Music, `SeekBar` та динамічний акцент з обкладинки.

Детальний чекліст див. у [`PLAN.md`](PLAN.md).

---

## Ліцензія

Поширюється під ліцензією **GPL-3.0-or-later** (узгоджено з `rustypipe`).
