//! Shared Obsidian Dark-Glass AppKit Design System and Component Library for Tachyon Suite.
//!
//! Provides unified design tokens, native AppKit primitives, volume slider,
//! permission status rows, segmented language picker, click-only support footer,
//! and offline local icon loader shared by `TachyonHub`, `TachyonNotch`,
//! `TachyonBar`, and `TachyonMixer`.

pub mod icons;
pub mod tokens;
pub mod widgets;

// Retained in workspace manifest for Wave 3 integration; crate-only markers avoid
// importing symbols from sibling Wave 2 crates while keeping `--locked` clean.
use block2 as _;
use objc2_core_graphics as _;
use tachyon_i18n as _;

pub use icons::{load_local_icon_image, rasterize_svg_to_cache, validate_local_icon_path};
pub use tokens::{
    RADIUS_CARD, RADIUS_CONTROL, RADIUS_PILL, RADIUS_WINDOW, accent_amber, accent_coral,
    accent_cyan, accent_green, accent_teal, bg_card, bg_card_elevated, bg_obsidian, border_accent,
    border_hairline, text_muted, text_primary, text_secondary,
};
pub use widgets::{
    FlippedView, KeyablePanel, LanguagePickerHandles, PillStyle, TachyonPillButton,
    TachyonVolumeSlider, build_language_picker, build_permission_row, build_support_footer_row,
    clamp_slider_ratio, make_card, make_divider, make_glass_backdrop, make_label,
};
