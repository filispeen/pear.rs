# AGENTS.md: Engineering rules for `pear-rs`

This file defines the technical constraints, verified API patterns, pair-development workflow, and writing style rules for the `pear-rs` repository. Follow them in every change.

## 1. Architectural constraints

1. Toolchain and lints:
   - Rust `1.92+`, Edition 2024, Cargo `resolver = "3"`.
   - `[workspace.lints]` forbids `unsafe_code = "deny"`, `clippy::unwrap_used = "deny"`, and `clippy::expect_used = "deny"`.
   - Error handling: `thiserror` in library crates (`pear-core`, `pear-audio`, `pear-ytm`, `pear-storage`, `pear-plugins`), `anyhow` in `pear-app`.
   - Logging: `tracing` and `tracing-subscriber` (`RUST_LOG`).
   - Cargo `1.100+` warns on `unused_dependencies` and `unused_workspace_dependencies` by default. Add a dependency to `Cargo.toml` only in the step where it is actually imported.

2. UI framework (`gpui-kit 0.12.x`):
   - The only UI dependency is `gpui-kit = "0.12"` (default `gpui-pre` backend). Never add `gpui` as a separate dependency.
   - Initialization: call `gpui_kit::application().with_assets(gpui_kit::assets::AllAssets).run(...)` and run `gpui_kit::init(cx)` before opening windows.
   - Window creation: use `gpui_kit::open_window(options, cx, ...)` (wraps the view in `Root` automatically) with `TitleBar::window_options()`.
   - Themes: use `Theme::change(UiThemeMode::Dark | Light, None, cx)`, `Theme::sync_system_appearance(None, cx)`, and `Theme::update(cx, |theme| { ... })` (public theme structs are `#[non_exhaustive]`).
   - Date and time: use `jiff = "1.0"` only (never add `chrono`).
   - No blocking operations (network, disk I/O, SQLite, audio decoding) on the main GPUI UI thread. Run all blocking work on the background `tokio` runtime and communicate through `EventBus` (`flume`) with `cx.spawn` and `this.update(cx, ...)`.

3. Verified `gpui-kit 0.12` and Rust Edition 2024 details:
   - For `.when(...)`, import `gpui_kit::prelude::FluentBuilder as _`.
   - `Button::outline()` is an inherent method on `Button`; `.ghost()` and `.primary()` require `gpui_kit::component::button::ButtonVariants as _`. Do not import `ButtonVariants` if you only use `.outline()`.
   - For dynamic `ElementId`, use a tuple `(&'static str, usize)` (for example `("queue-row", idx)`), not `(&'static str, &str)`.
   - Edition 2024 RPIT: helper functions that take `cx: &mut Context<T>` and are called inside `.map(...)` must return a concrete owned type (`Button`, `AnyElement`, `Div`), not `-> impl IntoElement`, or the closure will fail borrow checking.

4. Audio and real-time playback (`pear-audio`):
   - Inside the `cpal` audio callback, memory allocations, mutex locks, and syscalls are forbidden. Use only lock-free `ringbuf`.
   - Decoding: `symphonia = "0.6"` with `symphonia-opus = "0.1"` (100% pure-Rust Opus with no C or CMake dependencies).
   - The DSP chain receives parameter updates without blocking through `flume::Receiver<DspCommand>` before each block.

5. InnerTube and secrets (`pear-ytm`, `pear-storage`):
   - Selected client: Option A, `rustypipe` (`0.11`) plus a thin authenticated mutations module (`like/dislike`, `edit_playlist`), isolated behind the `YtmProvider` trait (returning only `pear-core` types).
   - No external subprocesses (`yt-dlp`, Python, Node.js), except the optional native Rust sidecar `rustypipe-botguard` for YouTube BotGuard PO token generation.
   - Store tokens and cookies exclusively in the system keyring (`keyring` on Windows/macOS, `oo7` on Linux).

## 2. Pair-development workflow and `.patch` format

Work proceeds in stages (the user compiles locally on Windows / PowerShell):

1. Small atomic steps: 2 to 4 logically related files (or one small submodule) per message.
2. Single Git `.patch` only:
   - Output all new files and edits for the current step in one ` ```diff ` block in standard `git diff` format (`LF` line endings, at least 3 lines of context, exact `@@ -a,b +c,d @@` hunk headers).
   - No omissions (`// ... rest of code`) and no commentary inside the `diff` block.
   - End every patch with the standard Git trailer:
     ```text
     --
     2.47.0
     ```
     This keeps `git apply` working even if copying from Markdown strips the trailing `\n`.
   - Always provide a short patch filename (for example `step-2.2-audio-stream.patch` or `fix-2.2-seek.patch`).
3. Apply and verification commands:
   Immediately after the `diff` block, provide the exact apply command from `F:/Downloads/` and the verification command, then stop and wait for the build log:
   ```bash
   git apply --ignore-whitespace F:/Downloads/<patch-name>.patch
   cargo test -p <crate> && cargo clippy --workspace --all-targets
   ```
4. Do not guess signatures: if you need a file's contents or `Cargo.lock` to fix an error, ask the user for it directly.

## 3. Writing and formatting style

Apply these rules to all documentation, Markdown files, code comments, docstrings, commit messages, and UI text:

1. English only: write all prose, comments, docstrings, log messages, error messages, and UI strings in English.
2. No emojis: never use emojis or pictographs in Markdown files, headings, list items, code comments, log messages, or UI text.
3. No em dashes, en dashes, or spaced dashes: never use em dashes, en dashes, or spaced double hyphens (` -- `) in prose, Markdown, or code comments. Replace them with periods, commas, colons, or parentheses, or rewrite the sentence. Leave hyphens inside identifiers, CLI flags, commands, paths, numeric ranges in code, and URLs untouched.
4. No decorative formatting:
   - Do not put decorative arrows or symbols in headings or prose.
   - Do not insert horizontal rules (`---`) between sections in Markdown files.
   - Use sentence case for headings instead of Title Case.
   - Do not bold labels on every bullet item by default. Use plain text or prose when bold adds no meaning.
   - Use straight quotes (`"..."`), not curly quotes.
5. Plain, direct technical prose:
   - State facts directly. Avoid staged openers ("Let's dive in", "Here's what you need to know"), one-line dramatic closers, and "not X, but Y" contrasts unless correcting a real misconception.
   - Avoid forced triads, inflated claims ("pivotal", "crucial", "robust", "seamless", "testament"), and vague filler ("serves as", "stands as", "in order to"). Use simple verbs like "is", "are", and "has".
   - Write about the code or behavior itself rather than narrating what a change replaced (save change history for commit messages and changelogs).
