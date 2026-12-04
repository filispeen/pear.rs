use gpui_kit::component::{ActiveTheme as _, Theme, ThemeMode as UiThemeMode};
use gpui_kit::{App, Hsla, hsla};
use pear_core::ThemeMode;

/// Фірмовий акцентний колір YouTube Music / PEAR Desktop (`#FF0033`).
#[must_use]
pub fn pear_brand_accent() -> Hsla {
    hsla(348.0 / 360.0, 1.0, 0.50, 1.0)
}

/// Застосовує початковий режим теми та фірмові акценти PEAR Desktop.
///
/// Має викликатися одразу після `gpui_kit::init(cx)` до створення вікон.
pub fn configure_initial_theme(mode: ThemeMode, cx: &mut App) {
    apply_theme_mode(mode, cx);
    apply_accent_color(pear_brand_accent(), cx);
}

/// Перемикає глобальний режим теми через `Theme::change` (оновлює `colors`, `tokens` і `Base`).
pub fn apply_theme_mode(mode: ThemeMode, cx: &mut App) {
    let target = match mode {
        ThemeMode::Dark => UiThemeMode::Dark,
        ThemeMode::Light => UiThemeMode::Light,
        ThemeMode::System => {
            Theme::sync_system_appearance(None, cx);
            return;
        }
    };
    Theme::change(target, None, cx);
}

/// Перемикає між темною та світлою темою зі збереженням PEAR-акценту.
pub fn toggle_theme_mode(cx: &mut App) {
    let next_mode = if cx.theme().mode.is_dark() {
        ThemeMode::Light
    } else {
        ThemeMode::Dark
    };
    let current_accent = cx.theme().primary;
    apply_theme_mode(next_mode, cx);
    apply_accent_color(current_accent, cx);
}

/// Оновлює акцентну палітру теми (підтримує динамічний акцент з обкладинки треку).
///
/// Використовує `Theme::update`, щоб `colors`, `tokens` та `Base`-проєкція залишалися
/// синхронізованими, а всі відкриті вікна автоматично перемальовувалися.
pub fn apply_accent_color(accent: Hsla, cx: &mut App) {
    let hover = hsla(accent.h, accent.s, (accent.l + 0.06).min(0.92), accent.a);
    let active = hsla(accent.h, accent.s, (accent.l - 0.06).max(0.12), accent.a);
    let foreground = if accent.l > 0.62 {
        hsla(0.0, 0.0, 0.08, 1.0)
    } else {
        hsla(0.0, 0.0, 0.98, 1.0)
    };

    Theme::update(cx, |theme| {
        theme.colors.primary = accent;
        theme.colors.primary_hover = hover;
        theme.colors.primary_active = active;
        theme.colors.primary_foreground = foreground;
        theme.colors.ring = accent;
    });
}
