use gpui_kit::component::{Theme, ThemeMode as UiThemeMode};
use gpui_kit::{App, Hsla, hsla};
use pear_core::{ThemeConfig, ThemeMode};

/// Brand accent color for YouTube Music / PEAR Desktop (`#FF0033`).
#[must_use]
pub fn pear_brand_accent() -> Hsla {
    hsla(348.0 / 360.0, 1.0, 0.50, 1.0)
}

/// Semantic surface and ink palette matching the YouTube Music desktop web client.
#[derive(Debug, Clone, Copy)]
pub struct YtmPalette {
    pub is_dark: bool,
    /// Primary page canvas (`#030303` in dark mode).
    pub canvas: Hsla,
    /// Left navigation guide surface (`#030303` in dark mode).
    pub sidebar: Hsla,
    /// Bottom player bar surface (`#212121` in dark mode).
    pub player_bar: Hsla,
    /// Secondary card/panel surface (`#121212` in dark mode).
    pub surface: Hsla,
    /// Elevated control/input surface (`#212121` in dark mode).
    pub surface_elevated: Hsla,
    /// Subtle hover overlay (`rgba(255,255,255,0.10)` in dark mode).
    pub hover: Hsla,
    /// Active/selected item fill (`rgba(255,255,255,0.15)` in dark mode).
    pub active: Hsla,
    /// Hairline divider (`rgba(255,255,255,0.12)` in dark mode).
    pub divider: Hsla,
    /// Search bar background (`#212121` in dark mode).
    pub search_bg: Hsla,
    /// Search bar border (`rgba(255,255,255,0.18)` in dark mode).
    pub search_border: Hsla,
    /// Unselected filter chip background.
    pub chip_bg: Hsla,
    /// Unselected filter chip hover background.
    pub chip_hover: Hsla,
    /// High-contrast pill background (white in dark mode, near-black in light mode).
    pub pill_bg: Hsla,
    /// High-contrast pill foreground (near-black in dark mode, white in light mode).
    pub pill_fg: Hsla,
    /// Primary ink.
    pub text_primary: Hsla,
    /// Secondary ink (artists, subtitles).
    pub text_secondary: Hsla,
    /// Muted ink (timestamps, tertiary metadata).
    pub text_muted: Hsla,
    /// YouTube Music brand red (`#FF0033`).
    pub brand_red: Hsla,
}

/// Returns the YouTube Music surface palette derived from the active GPUI theme mode.
#[must_use]
pub fn ytm_palette(theme: &Theme) -> YtmPalette {
    if theme.mode.is_dark() {
        YtmPalette {
            is_dark: true,
            canvas: hsla(0.0, 0.0, 0.012, 1.0),
            sidebar: hsla(0.0, 0.0, 0.012, 1.0),
            player_bar: hsla(0.0, 0.0, 0.129, 1.0),
            surface: hsla(0.0, 0.0, 0.071, 1.0),
            surface_elevated: hsla(0.0, 0.0, 0.129, 1.0),
            hover: hsla(0.0, 0.0, 1.0, 0.10),
            active: hsla(0.0, 0.0, 1.0, 0.16),
            divider: hsla(0.0, 0.0, 1.0, 0.12),
            search_bg: hsla(0.0, 0.0, 0.129, 1.0),
            search_border: hsla(0.0, 0.0, 1.0, 0.16),
            chip_bg: hsla(0.0, 0.0, 1.0, 0.10),
            chip_hover: hsla(0.0, 0.0, 1.0, 0.18),
            pill_bg: hsla(0.0, 0.0, 1.0, 1.0),
            pill_fg: hsla(0.0, 0.0, 0.012, 1.0),
            text_primary: hsla(0.0, 0.0, 1.0, 0.96),
            text_secondary: hsla(0.0, 0.0, 1.0, 0.70),
            text_muted: hsla(0.0, 0.0, 1.0, 0.50),
            brand_red: pear_brand_accent(),
        }
    } else {
        YtmPalette {
            is_dark: false,
            canvas: hsla(0.0, 0.0, 1.0, 1.0),
            sidebar: hsla(0.0, 0.0, 0.976, 1.0),
            player_bar: hsla(0.0, 0.0, 1.0, 1.0),
            surface: hsla(0.0, 0.0, 0.961, 1.0),
            surface_elevated: hsla(0.0, 0.0, 0.933, 1.0),
            hover: hsla(0.0, 0.0, 0.0, 0.06),
            active: hsla(0.0, 0.0, 0.0, 0.11),
            divider: hsla(0.0, 0.0, 0.0, 0.10),
            search_bg: hsla(0.0, 0.0, 0.949, 1.0),
            search_border: hsla(0.0, 0.0, 0.0, 0.14),
            chip_bg: hsla(0.0, 0.0, 0.0, 0.06),
            chip_hover: hsla(0.0, 0.0, 0.0, 0.12),
            pill_bg: hsla(0.0, 0.0, 0.059, 1.0),
            pill_fg: hsla(0.0, 0.0, 1.0, 1.0),
            text_primary: hsla(0.0, 0.0, 0.059, 1.0),
            text_secondary: hsla(0.0, 0.0, 0.376, 1.0),
            text_muted: hsla(0.0, 0.0, 0.540, 1.0),
            brand_red: pear_brand_accent(),
        }
    }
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

/// Synchronizes core GPUI theme surface colors to the YouTube Music palette.
pub fn apply_ytm_surface_tokens(cx: &mut App) {
    Theme::update(cx, |theme| {
        let p = ytm_palette(theme);
        theme.colors.background = p.canvas;
        theme.colors.sidebar = p.sidebar;
        theme.colors.secondary = p.surface_elevated;
        theme.colors.muted = p.surface;
        theme.colors.border = p.divider;
        theme.colors.foreground = p.text_primary;
        theme.colors.muted_foreground = p.text_secondary;
    });
}

/// Applies the initial theme mode and configured accent color.
///
/// Must be called right after `gpui_kit::init(cx)` before creating windows.
pub fn configure_initial_theme(theme_cfg: &ThemeConfig, cx: &mut App) {
    apply_theme_mode(theme_cfg.mode, cx);
    let accent = if !theme_cfg.dynamic_accent {
        theme_cfg
            .custom_accent_rgb
            .map_or_else(pear_brand_accent, rgb_to_accent_hsla)
    } else {
        pear_brand_accent()
    };
    apply_accent_color(accent, cx);
}

/// Switches the global theme mode via `Theme::change` (updating `colors`, `tokens`, and `Base`).
pub fn apply_theme_mode(mode: ThemeMode, cx: &mut App) {
    match mode {
        ThemeMode::Dark => Theme::change(UiThemeMode::Dark, None, cx),
        ThemeMode::Light => Theme::change(UiThemeMode::Light, None, cx),
        ThemeMode::System => Theme::sync_system_appearance(None, cx),
    }
    apply_ytm_surface_tokens(cx);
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
