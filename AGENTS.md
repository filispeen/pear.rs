# AGENTS.md — Інженерні правила для `pear-rs`

Цей файл описує жорсткі технічні обмеження, перевірені API-патерни та формат парної розробки в репозиторії `pear-rs`. Дотримуйтесь їх у кожній зміні.

---

## 1. Жорсткі архітектурні обмеження

1. **Тулчейн та лінти**:
   - Rust `1.92+`, **Edition 2024**, Cargo `resolver = "3"`.
   - У `[workspace.lints]` заборонено: `unsafe_code = "deny"`, `clippy::unwrap_used = "deny"`, `clippy::expect_used = "deny"`.
   - Помилки: `thiserror` у бібліотечних крейтах (`pear-core`, `pear-audio`, `pear-ytm`, `pear-storage`, `pear-plugins`), `anyhow` у `pear-app`.
   - Логування: `tracing` + `tracing-subscriber` (`RUST_LOG`).
   - Cargo `1.100+` видає попередження `unused_dependencies` / `unused_workspace_dependencies` за замовчуванням: **додавайте залежність у `Cargo.toml` лише в тому кроці, де вона реально імпортується**.

2. **UI-фреймворк (`gpui-kit 0.12.x`)**:
   - **Єдина** UI-залежність — `gpui-kit = "0.12"` (дефолтний бекенд `gpui-pre`). **Ніколи** не додавайте `gpui` окремою залежністю.
   - Ініціалізація: `gpui_kit::application().with_assets(gpui_kit::assets::AllAssets).run(...)` → `gpui_kit::init(cx)` до відкриття вікон.
   - Створення вікна: `gpui_kit::open_window(options, cx, ...)` (автоматично обгортає view у `Root`) + `TitleBar::window_options()`.
   - Теми: використовуйте `Theme::change(UiThemeMode::Dark | Light, None, cx)`, `Theme::sync_system_appearance(None, cx)` та `Theme::update(cx, |theme| { ... })` (публічні структури тем мають `#[non_exhaustive]`).
   - Дата і час: тільки **`jiff = "1.0"`** (ніколи не додавайте `chrono`).
   - **Жодних блокуючих операцій** (мережа, дисковий I/O, SQLite, декодування аудіо) у головному UI-потоці GPUI. Уся робота — у фоновому `tokio` runtime; зв'язок — через `EventBus` (`flume`) та `cx.spawn` + `this.update(cx, ...)`.

3. **Перевірені нюанси `gpui-kit 0.12` + Rust Edition 2024**:
   - Для `.when(...)` імпортуйте `gpui_kit::prelude::FluentBuilder as _`.
   - `Button::outline()` — власний метод `Button`; `.ghost()` і `.primary()` потребують `gpui_kit::component::button::ButtonVariants as _`. Не імпортуйте `ButtonVariants`, якщо використовуєте лише `.outline()`.
   - Для динамічних `ElementId` використовуйте кортеж `(&'static str, usize)` (наприклад `("queue-row", idx)`), а не `(&'static str, &str)`.
   - **Edition 2024 RPIT**: функції-хелпери, що приймають `cx: &mut Context<T>` і викликаються всередині `.map(...)`, мають повертати конкретний володіючий тип (`Button`, `AnyElement`, `Div`), а не `-> impl IntoElement`, інакше замикання не пройде borrow-checker.

4. **Аудіо та реальний час (`pear-audio`)**:
   - У `cpal` audio callback заборонені алокації пам'яті, mutex-локи та системні виклики — тільки lock-free `ringbuf`.
   - Декодування: `symphonia = "0.6"` + `symphonia-opus = "0.1"` (100% pure-Rust Opus без C/CMake залежностей).
   - DSP-ланцюг приймає зміни параметрів без блокування через `flume::Receiver<DspCommand>` перед кожним блоком.

5. **InnerTube та секрети (`pear-ytm`, `pear-storage`)**:
   - Обраний клієнт: **Варіант А** — `rustypipe` (`0.11`) + тонкий модуль авторизованих мутацій (`like/dislike`, `edit_playlist`), повністю ізольований за трейтом `YtmProvider` (повертає лише типи `pear-core`).
   - Жодних зовнішніх subprocess-ів (`yt-dlp`, Python, Node.js).
   - Токени/cookies зберігаються виключно в системному keyring (`keyring` на Windows/macOS, `oo7` на Linux).

---

## 2. Режим парної розробки та формат `.patch`

Робота ведеться поетапно (користувач компілює код локально на Windows / PowerShell):

1. **Малі атомарні кроки**: 2–4 логічно пов'язані файли (або один невеликий підмодуль) за повідомлення.
2. **Тільки єдиний Git `.patch`**:
   - Усі нові файли та правки поточного кроку видаються **одним** блоком ` ```diff ` у стандартному форматі `git diff` (переноси `LF`, мінімум 3 рядки контексту, точні лічильники `@@ -a,b +c,d @@`).
   - Без жодних скорочень (`// ... решта коду`) і без коментарів усередині `diff`-блоку.
   - У кінці кожного патча обов'язково ставиться стандартний Git-трейлер:
     ```text
     --
     2.47.0
     ```
     Це гарантує коректний `git apply`, навіть якщо копіювання з Markdown обрізає фінальний `\n`.
   - Завжди вказуйте коротку назву файлу патча (наприклад, `step-2.2-audio-stream.patch`, `fix-2.2-seek.patch`).
3. **Команда застосування та перевірки**:
   Одразу після блоку `diff` надавайте точну команду застосування з `F:/Downloads/` і команду перевірки, після чого зупиняйтесь і чекайте лог компіляції:
   ```bash
   git apply --ignore-whitespace F:/Downloads/<patch-name>.patch
   cargo test -p <crate> && cargo clippy --workspace --all-targets
   ```
4. **Не вгадуйте сигнатури**: якщо для виправлення помилки бракує вмісту файлу або `Cargo.lock`, прямо попросіть користувача надати їх.
