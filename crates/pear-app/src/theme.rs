use gpui_kit::component::{ActiveTheme as _, Theme, ThemeMode as UiThemeMode};
use gpui_kit::{App, Hsla, hsla};
use pear_core::ThemeMode;

/// Brand accent color for YouTube Music / PEAR Desktop (`#FF0033`).
#[must_use]
pub fn pear_brand_accent() -> Hsla {
    hsla(348.0 / 360.0, 1.0, 0.50, 1.0)
}

/// Converts an extracted cover-art RGB color into a legible, saturated UI accent.
///
/// Near-grayscale covers fall back to [`pear_brand_accent`] so interactive controls
/// keep clear visual contrast.
#[must_use]
pub fn rgb_to_accent_hsla(rgb: [u8; 3]) -> Hsla {
    let r = f32::from(rgb[0]) / 255.0;
    let g = f32::from(rgb[1]) / 255.0;
    let b = f32::from(rgb[2]) / 255.0;

    let max_c = r.max(g).max(b);
    let min_c = r.min(g).min(b);
    let delta = max_c - min_c;
    let l = (max_c + min_c) * 0.5;

    if delta < 1e-4 {
        return pear_brand_accent();
    }

    let s = if l > 0.5 {
        delta / (2.0 - max_c - min_c)
    } else {
        delta / (max_c + min_c)
    };
    if s < 0.10 {
        return pear_brand_accent();
    }

    let mut h = if (max_c - r).abs() < 1e-5 {
        (g - b) / delta + if g < b { 6.0 } else { 0.0 }
    } else if (max_c - g).abs() < 1e-5 {
        (b - r) / delta + 2.0
    } else {
        (r - g) / delta + 4.0
    };
    h = (h / 6.0).rem_euclid(1.0);

    hsla(h, s.clamp(0.42, 0.92), l.clamp(0.44, 0.60), 1.0)
}

/// Applies the initial theme mode and PEAR Desktop brand accents.
///
/// Must be called right after `gpui_kit::init(cx)` before creating windows.
pub fn configure_initial_theme(mode: ThemeMode, cx: &mut App) {
    apply_theme_mode(mode, cx);
    apply_accent_color(pear_brand_accent(), cx);
}

/// Switches the global theme mode via `Theme::change` (updating `colors`, `tokens`, and `Base`).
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

/// Toggles between dark and light themes while preserving the PEAR accent.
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

/// Updates the theme accent palette (supports dynamic accent from track cover art).
///
/// Uses `Theme::update` so `colors`, `tokens`, and the `Base` projection stay
/// in sync and all open windows repaint automatically.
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rgb_to_accent_hsla_clamps_saturation_and_lightness() {
        let ocean = rgb_to_accent_hsla([20, 140, 240]);
        assert!((0.42..=0.92).contains(&ocean.s));
        assert!((0.44..=0.60).contains(&ocean.l));
        assert!(ocean.h > 0.50 && ocean.h < 0.65);

        let grayscale = rgb_to_accent_hsla([128, 128, 128]);
        assert_eq!(grayscale, pear_brand_accent());
    }
}
