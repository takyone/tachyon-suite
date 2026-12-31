//! Shared Obsidian Dark-Glass Design Tokens for Tachyon Suite.
//!
//! Pure RGB / RGBA constants and corner radii are kept separate from AppKit
//! `NSColor` constructors so they can be verified by pure unit tests and reused
//! across CoreGraphics / CALayer / AppKit drawing code in all four apps.

use objc2::rc::Retained;
use objc2_app_kit::NSColor;

// ============================================================================
// Corner Radius Hierarchy (WINDOW > CARD > PILL > CONTROL)
// ============================================================================

/// Outer floating panel and HUD window corner radius.
pub const RADIUS_WINDOW: f64 = 18.0;
/// Section card and grouped surface corner radius.
pub const RADIUS_CARD: f64 = 12.0;
/// Pill buttons, segmented pickers, and status chips corner radius.
pub const RADIUS_PILL: f64 = 10.0;
/// Compact controls, inputs, and inner button corner radius.
pub const RADIUS_CONTROL: f64 = 8.0;

// ============================================================================
// Pure RGB Tuples `(r, g, b)` in `0.0..=1.0` (sRGB)
// ============================================================================

pub const RGB_BG_OBSIDIAN: (f64, f64, f64) = (0.055, 0.062, 0.084);
pub const RGB_BG_CARD: (f64, f64, f64) = (0.105, 0.118, 0.150);
pub const RGB_BG_CARD_ELEVATED: (f64, f64, f64) = (0.145, 0.162, 0.205);

pub const RGB_BORDER_HAIRLINE: (f64, f64, f64) = (1.0, 1.0, 1.0);
pub const RGB_BORDER_ACCENT: (f64, f64, f64) = (0.38, 0.90, 0.96);

pub const RGB_TEXT_PRIMARY: (f64, f64, f64) = (0.96, 0.97, 0.99);
pub const RGB_TEXT_SECONDARY: (f64, f64, f64) = (0.84, 0.88, 0.93);
pub const RGB_TEXT_MUTED: (f64, f64, f64) = (0.76, 0.80, 0.86);

pub const RGB_ACCENT_CYAN: (f64, f64, f64) = (0.34, 0.86, 0.98);
pub const RGB_ACCENT_TEAL: (f64, f64, f64) = (0.26, 0.84, 0.78);
pub const RGB_ACCENT_AMBER: (f64, f64, f64) = (1.0, 0.76, 0.32);
pub const RGB_ACCENT_CORAL: (f64, f64, f64) = (0.96, 0.42, 0.42);
pub const RGB_ACCENT_GREEN: (f64, f64, f64) = (0.24, 0.86, 0.56);

// ============================================================================
// Pure RGBA Tuples `(r, g, b, a)` in `0.0..=1.0` (sRGB)
// ============================================================================

pub const RGBA_BG_OBSIDIAN: (f64, f64, f64, f64) =
    (RGB_BG_OBSIDIAN.0, RGB_BG_OBSIDIAN.1, RGB_BG_OBSIDIAN.2, 0.96);
pub const RGBA_BG_CARD: (f64, f64, f64, f64) =
    (RGB_BG_CARD.0, RGB_BG_CARD.1, RGB_BG_CARD.2, 0.94);
pub const RGBA_BG_CARD_ELEVATED: (f64, f64, f64, f64) = (
    RGB_BG_CARD_ELEVATED.0,
    RGB_BG_CARD_ELEVATED.1,
    RGB_BG_CARD_ELEVATED.2,
    0.95,
);

pub const RGBA_BORDER_HAIRLINE: (f64, f64, f64, f64) = (
    RGB_BORDER_HAIRLINE.0,
    RGB_BORDER_HAIRLINE.1,
    RGB_BORDER_HAIRLINE.2,
    0.14,
);
pub const RGBA_BORDER_ACCENT: (f64, f64, f64, f64) = (
    RGB_BORDER_ACCENT.0,
    RGB_BORDER_ACCENT.1,
    RGB_BORDER_ACCENT.2,
    0.58,
);

pub const RGBA_TEXT_PRIMARY: (f64, f64, f64, f64) = (
    RGB_TEXT_PRIMARY.0,
    RGB_TEXT_PRIMARY.1,
    RGB_TEXT_PRIMARY.2,
    0.96,
);
pub const RGBA_TEXT_SECONDARY: (f64, f64, f64, f64) = (
    RGB_TEXT_SECONDARY.0,
    RGB_TEXT_SECONDARY.1,
    RGB_TEXT_SECONDARY.2,
    0.72,
);
pub const RGBA_TEXT_MUTED: (f64, f64, f64, f64) =
    (RGB_TEXT_MUTED.0, RGB_TEXT_MUTED.1, RGB_TEXT_MUTED.2, 0.48);

pub const RGBA_ACCENT_CYAN: (f64, f64, f64, f64) =
    (RGB_ACCENT_CYAN.0, RGB_ACCENT_CYAN.1, RGB_ACCENT_CYAN.2, 0.98);
pub const RGBA_ACCENT_TEAL: (f64, f64, f64, f64) =
    (RGB_ACCENT_TEAL.0, RGB_ACCENT_TEAL.1, RGB_ACCENT_TEAL.2, 0.96);
pub const RGBA_ACCENT_AMBER: (f64, f64, f64, f64) = (
    RGB_ACCENT_AMBER.0,
    RGB_ACCENT_AMBER.1,
    RGB_ACCENT_AMBER.2,
    0.95,
);
pub const RGBA_ACCENT_CORAL: (f64, f64, f64, f64) = (
    RGB_ACCENT_CORAL.0,
    RGB_ACCENT_CORAL.1,
    RGB_ACCENT_CORAL.2,
    0.95,
);
pub const RGBA_ACCENT_GREEN: (f64, f64, f64, f64) = (
    RGB_ACCENT_GREEN.0,
    RGB_ACCENT_GREEN.1,
    RGB_ACCENT_GREEN.2,
    0.96,
);

/// Pure sRGB `(r, g, b)` channel tuple in `0.0..=1.0`.
pub type RgbTuple = (f64, f64, f64);

/// Pure sRGB `(r, g, b, a)` channel tuple in `0.0..=1.0`.
pub type RgbaTuple = (f64, f64, f64, f64);

/// Complete table of named RGBA design tokens for programmatic inspection and testing.
pub const ALL_COLOR_TOKENS: &[(&str, RgbaTuple)] = &[
    ("bg_obsidian", RGBA_BG_OBSIDIAN),
    ("bg_card", RGBA_BG_CARD),
    ("bg_card_elevated", RGBA_BG_CARD_ELEVATED),
    ("border_hairline", RGBA_BORDER_HAIRLINE),
    ("border_accent", RGBA_BORDER_ACCENT),
    ("text_primary", RGBA_TEXT_PRIMARY),
    ("text_secondary", RGBA_TEXT_SECONDARY),
    ("text_muted", RGBA_TEXT_MUTED),
    ("accent_cyan", RGBA_ACCENT_CYAN),
    ("accent_teal", RGBA_ACCENT_TEAL),
    ("accent_amber", RGBA_ACCENT_AMBER),
    ("accent_coral", RGBA_ACCENT_CORAL),
    ("accent_green", RGBA_ACCENT_GREEN),
];

/// Complete table of named RGB tuples for CoreGraphics and non-AppKit consumers.
pub const ALL_RGB_TOKENS: &[(&str, RgbTuple)] = &[
    ("bg_obsidian", RGB_BG_OBSIDIAN),
    ("bg_card", RGB_BG_CARD),
    ("bg_card_elevated", RGB_BG_CARD_ELEVATED),
    ("border_hairline", RGB_BORDER_HAIRLINE),
    ("border_accent", RGB_BORDER_ACCENT),
    ("text_primary", RGB_TEXT_PRIMARY),
    ("text_secondary", RGB_TEXT_SECONDARY),
    ("text_muted", RGB_TEXT_MUTED),
    ("accent_cyan", RGB_ACCENT_CYAN),
    ("accent_teal", RGB_ACCENT_TEAL),
    ("accent_amber", RGB_ACCENT_AMBER),
    ("accent_coral", RGB_ACCENT_CORAL),
    ("accent_green", RGB_ACCENT_GREEN),
];

// ============================================================================
// AppKit `NSColor` Constructors
// ============================================================================

/// Builds an sRGB `NSColor` from a pure RGB tuple and explicit alpha.
pub fn srgb_color(rgb: (f64, f64, f64), alpha: f64) -> Retained<NSColor> {
    NSColor::colorWithSRGBRed_green_blue_alpha(
        rgb.0.clamp(0.0, 1.0),
        rgb.1.clamp(0.0, 1.0),
        rgb.2.clamp(0.0, 1.0),
        alpha.clamp(0.0, 1.0),
    )
}

/// Builds an sRGB `NSColor` from a pure RGBA tuple.
pub fn rgba_color(rgba: (f64, f64, f64, f64)) -> Retained<NSColor> {
    srgb_color((rgba.0, rgba.1, rgba.2), rgba.3)
}

/// Deep obsidian base surface color for dark-glass panels and windows.
pub fn bg_obsidian() -> Retained<NSColor> {
    rgba_color(RGBA_BG_OBSIDIAN)
}

/// Standard grouped dark-glass card surface color.
pub fn bg_card() -> Retained<NSColor> {
    rgba_color(RGBA_BG_CARD)
}

/// Elevated dark-glass card / hover surface color.
pub fn bg_card_elevated() -> Retained<NSColor> {
    rgba_color(RGBA_BG_CARD_ELEVATED)
}

/// Subtle translucent white hairline border for cards and panels.
pub fn border_hairline() -> Retained<NSColor> {
    rgba_color(RGBA_BORDER_HAIRLINE)
}

/// Luminous cyan accent border for focused or active surfaces.
pub fn border_accent() -> Retained<NSColor> {
    rgba_color(RGBA_BORDER_ACCENT)
}

/// Primary high-contrast foreground text color.
pub fn text_primary() -> Retained<NSColor> {
    rgba_color(RGBA_TEXT_PRIMARY)
}

/// Secondary supporting text color.
pub fn text_secondary() -> Retained<NSColor> {
    rgba_color(RGBA_TEXT_SECONDARY)
}

/// Muted metadata, captions, and disabled text color.
pub fn text_muted() -> Retained<NSColor> {
    rgba_color(RGBA_TEXT_MUTED)
}

/// Primary Tachyon cyan accent color.
pub fn accent_cyan() -> Retained<NSColor> {
    rgba_color(RGBA_ACCENT_CYAN)
}

/// Secondary Tachyon teal accent color.
pub fn accent_teal() -> Retained<NSColor> {
    rgba_color(RGBA_ACCENT_TEAL)
}

/// Warm amber accent for attention states, boost gain, and pending permissions.
pub fn accent_amber() -> Retained<NSColor> {
    rgba_color(RGBA_ACCENT_AMBER)
}

/// Crisp coral accent for destructive actions and critical alerts.
pub fn accent_coral() -> Retained<NSColor> {
    rgba_color(RGBA_ACCENT_CORAL)
}

/// Vivid emerald green accent for granted permissions and active states.
pub fn accent_green() -> Retained<NSColor> {
    rgba_color(RGBA_ACCENT_GREEN)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn is_unit_channel(v: f64) -> bool {
        v.is_finite() && (0.0..=1.0).contains(&v)
    }

    #[test]
    fn all_color_tokens_have_valid_unit_channel_ranges() {
        assert_eq!(ALL_COLOR_TOKENS.len(), 13);
        assert_eq!(ALL_RGB_TOKENS.len(), 13);

        for &(name, (r, g, b, a)) in ALL_COLOR_TOKENS {
            assert!(is_unit_channel(r), "{name}.r out of range: {r}");
            assert!(is_unit_channel(g), "{name}.g out of range: {g}");
            assert!(is_unit_channel(b), "{name}.b out of range: {b}");
            assert!(is_unit_channel(a), "{name}.a out of range: {a}");
            assert!(a > 0.0, "{name}.a should be visible (> 0.0)");
        }

        for &(name, (r, g, b)) in ALL_RGB_TOKENS {
            assert!(is_unit_channel(r), "{name} rgb.r out of range: {r}");
            assert!(is_unit_channel(g), "{name} rgb.g out of range: {g}");
            assert!(is_unit_channel(b), "{name} rgb.b out of range: {b}");
        }
    }

    #[test]
    fn corner_radius_hierarchy_is_strictly_monotonic() {
        const {
            assert!(RADIUS_WINDOW > RADIUS_CARD);
            assert!(RADIUS_CARD > RADIUS_PILL);
            assert!(RADIUS_PILL > RADIUS_CONTROL);
            assert!(RADIUS_CONTROL > 0.0);
        }
        let radii = [RADIUS_WINDOW, RADIUS_CARD, RADIUS_PILL, RADIUS_CONTROL];
        assert_eq!(radii, [18.0, 12.0, 10.0, 8.0]);
        for pair in radii.windows(2) {
            assert!(pair[0] > pair[1]);
        }
    }

    #[test]
    fn surface_elevation_and_text_contrast_ordering() {
        let surface_r = [RGB_BG_OBSIDIAN.0, RGB_BG_CARD.0, RGB_BG_CARD_ELEVATED.0];
        for pair in surface_r.windows(2) {
            assert!(pair[1] > pair[0]);
        }

        let text_alphas = [RGBA_TEXT_PRIMARY.3, RGBA_TEXT_SECONDARY.3, RGBA_TEXT_MUTED.3];
        for pair in text_alphas.windows(2) {
            assert!(pair[0] > pair[1]);
        }
    }
}
