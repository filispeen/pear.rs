use gpui_kit::component::{Theme, ThemeMode as UiThemeMode};
use gpui_kit::{App, Hsla, hsla};
use pear_core::{ThemeConfig, ThemeMode};

/// Standard centered content column width matching desktop YouTube Music (`--ytmusic-content-width`).
pub const YTM_CONTENT_MAX_WIDTH_PX: f32 = 1280.0;

/// Default YouTube Music progress bar accent color (`#FF0033`).
#[must_use]
pub fn pear_brand_accent() -> Hsla {
    hsla(348.0 / 360.0, 1.0, 0.50, 1.0)
}

/// Semantic surface and ink palette matching the YouTube Music desktop web client.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct YtmPalette {
    /// Primary page canvas (`#030303` in dark mode, `#FFFFFF` in light mode).
    pub canvas: Hsla,
    /// Left navigation guide surface (`#030303` in dark mode, `#FFFFFF` in light mode).
    pub sidebar: Hsla,
    /// Bottom player bar surface (`#212121` in dark mode, `#FFFFFF` in light mode).
    pub player_bar: Hsla,
    /// Secondary card/panel surface (`#181818` in dark mode, `#F8F8F8` in light mode).
    pub surface: Hsla,
    /// Elevated control/menu surface (`#212121` in dark mode, `#FFFFFF` in light mode).
    pub surface_elevated: Hsla,
    /// Subtle hover/active fill (`rgba(255,255,255,0.10)` in dark mode).
    pub hover: Hsla,
    /// Stronger hover fill for guide entries, chips, and search (`rgba(255,255,255,0.20)` in dark mode).
    pub hover_strong: Hsla,
    /// Active/selected item fill (`rgba(255,255,255,0.15)` in dark mode).
    pub active: Hsla,
    /// Hairline divider (`rgba(255,255,255,0.10)` in dark mode).
    pub divider: Hsla,
    /// Stronger border for guide dividers and Bauhaus search box (`rgba(255,255,255,0.15)` in dark mode).
    pub border_strong: Hsla,
    /// Search bar background (`rgba(255,255,255,0.15)` in dark mode).
    pub search_bg: Hsla,
    /// Search bar border (`rgba(255,255,255,0.15)` in dark mode).
    pub search_border: Hsla,
    /// Unselected filter chip background (`rgba(255,255,255,0.10)` in dark mode).
    pub chip_bg: Hsla,
    /// Unselected filter chip hover background (`rgba(255,255,255,0.20)` in dark mode).
    pub chip_hover: Hsla,
    /// High-contrast pill background (`#FFFFFF` in dark mode, `#0F0F0F` in light mode).
    pub pill_bg: Hsla,
    /// High-contrast pill foreground (`#030303` in dark mode, `#FFFFFF` in light mode).
    pub pill_fg: Hsla,
    /// Primary ink (`#FFFFFF` in dark mode, `#0F0F0F` in light mode).
    pub text_primary: Hsla,
    /// Secondary ink (`#AAAAAA` in dark mode, `#606060` in light mode).
    pub text_secondary: Hsla,
    /// Muted ink (`#909090` in dark and light modes).
    pub text_muted: Hsla,
    /// Static YouTube Music brand red (`#FF0000`).
    pub brand_red: Hsla,
}

/// Returns the YouTube Music surface palette for dark or light mode.
#[must_use]
pub fn ytm_palette_for_mode(is_dark: bool) -> YtmPalette {
    let static_red = hsla(0.0, 1.0, 0.50, 1.0);
    if is_dark {
        YtmPalette {
            canvas: hsla(0.0, 0.0, 0.012, 1.0),
            sidebar: hsla(0.0, 0.0, 0.012, 1.0),
            player_bar: hsla(0.0, 0.0, 0.129, 1.0),
            surface: hsla(0.0, 0.0, 0.094, 1.0),
            surface_elevated: hsla(0.0, 0.0, 0.129, 1.0),
            hover: hsla(0.0, 0.0, 1.0, 0.10),
            hover_strong: hsla(0.0, 0.0, 1.0, 0.20),
            active: hsla(0.0, 0.0, 1.0, 0.15),
            divider: hsla(0.0, 0.0, 1.0, 0.10),
            border_strong: hsla(0.0, 0.0, 1.0, 0.15),
            search_bg: hsla(0.0, 0.0, 1.0, 0.15),
            search_border: hsla(0.0, 0.0, 1.0, 0.15),
            chip_bg: hsla(0.0, 0.0, 1.0, 0.10),
            chip_hover: hsla(0.0, 0.0, 1.0, 0.20),
            pill_bg: hsla(0.0, 0.0, 1.0, 1.0),
            pill_fg: hsla(0.0, 0.0, 0.012, 1.0),
            text_primary: hsla(0.0, 0.0, 1.0, 1.0),
            text_secondary: hsla(0.0, 0.0, 0.667, 1.0),
            text_muted: hsla(0.0, 0.0, 0.565, 1.0),
            brand_red: static_red,
        }
    } else {
        YtmPalette {
            canvas: hsla(0.0, 0.0, 1.0, 1.0),
            sidebar: hsla(0.0, 0.0, 1.0, 1.0),
            player_bar: hsla(0.0, 0.0, 1.0, 1.0),
            surface: hsla(0.0, 0.0, 0.973, 1.0),
            surface_elevated: hsla(0.0, 0.0, 1.0, 1.0),
            hover: hsla(0.0, 0.0, 0.0, 0.05),
            hover_strong: hsla(0.0, 0.0, 0.0, 0.10),
            active: hsla(0.0, 0.0, 0.0, 0.10),
            divider: hsla(0.0, 0.0, 0.0, 0.10),
            border_strong: hsla(0.0, 0.0, 0.0, 0.15),
            search_bg: hsla(0.0, 0.0, 0.0, 0.06),
            search_border: hsla(0.0, 0.0, 0.0, 0.15),
            chip_bg: hsla(0.0, 0.0, 0.0, 0.05),
            chip_hover: hsla(0.0, 0.0, 0.0, 0.10),
            pill_bg: hsla(0.0, 0.0, 0.059, 1.0),
            pill_fg: hsla(0.0, 0.0, 1.0, 1.0),
            text_primary: hsla(0.0, 0.0, 0.059, 1.0),
            text_secondary: hsla(0.0, 0.0, 0.376, 1.0),
            text_muted: hsla(0.0, 0.0, 0.565, 1.0),
            brand_red: static_red,
        }
    }
}

/// Returns the YouTube Music surface palette derived from the active GPUI theme mode.
#[must_use]
pub fn ytm_palette(theme: &Theme) -> YtmPalette {
    ytm_palette_for_mode(theme.mode.is_dark())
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

    #[test]
    fn ytm_palette_matches_dark_and_light_surface_tokens() {
        let dark = ytm_palette_for_mode(true);
        assert!((dark.canvas.l - 0.012).abs() < 1e-4);
        assert!((dark.surface.l - 0.094).abs() < 1e-4);
        assert!((dark.player_bar.l - 0.129).abs() < 1e-4);
        assert!((dark.hover.a - 0.10).abs() < 1e-4);
        assert!((dark.hover_strong.a - 0.20).abs() < 1e-4);
        assert!((dark.border_strong.a - 0.15).abs() < 1e-4);
        assert!((dark.brand_red.h - 0.0).abs() < 1e-4);

        let light = ytm_palette_for_mode(false);
        assert!((light.canvas.l - 1.0).abs() < 1e-4);
        assert!((light.surface.l - 0.973).abs() < 1e-4);
        assert!((light.text_primary.l - 0.059).abs() < 1e-4);
        assert!((light.hover.a - 0.05).abs() < 1e-4);
        assert!((light.hover_strong.a - 0.10).abs() < 1e-4);
    }
}
