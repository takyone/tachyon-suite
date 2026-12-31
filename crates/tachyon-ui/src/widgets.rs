//! Shared native AppKit primitives and composite widgets for Tachyon Suite.
//!
//! Provides obsidian dark-glass controls reused across `TachyonHub`,
//! `TachyonNotch`, `TachyonBar`, and `TachyonMixer`:
//! - [`make_label`], [`make_card`], [`make_divider`], [`make_glass_backdrop`]
//! - [`FlippedView`], [`KeyablePanel`]
//! - [`PillStyle`], [`TachyonPillButton`]
//! - [`TachyonVolumeSlider`] + pure [`clamp_slider_ratio`]
//! - [`build_permission_row`]
//! - [`LanguagePickerHandles`], [`build_language_picker`]
//! - [`build_support_footer_row`]

use std::cell::{Cell, RefCell};

use objc2::rc::{Retained, Weak};
use objc2::runtime::{AnyObject, Sel};
use objc2::{define_class, msg_send, AnyThread, DefinedClass, MainThreadMarker, MainThreadOnly};
use objc2_app_kit::{
    NSAppearance, NSAppearanceCustomization, NSAppearanceNameDarkAqua, NSBackingStoreType,
    NSBezierPath, NSButton, NSColor, NSEvent, NSFocusRingType, NSFont, NSFontAttributeName,
    NSForegroundColorAttributeName, NSGraphicsContext, NSLineBreakMode, NSPanel, NSShadow,
    NSTextAlignment, NSTextField, NSTrackingArea, NSTrackingAreaOptions, NSView,
    NSVisualEffectBlendingMode, NSVisualEffectMaterial, NSVisualEffectState, NSVisualEffectView,
    NSWindowCollectionBehavior, NSWindowStyleMask,
};
use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use objc2_foundation::{
    NSAttributedString, NSAttributedStringKey, NSDictionary, NSObject, NSObjectProtocol, NSString,
};
use objc2_quartz_core::CATransaction;

use crate::tokens;

/// Default maximum gain supported by [`TachyonVolumeSlider`] (200% boost ceiling).
pub const DEFAULT_MAX_GAIN: f64 = 2.0;

const UNITY_SNAP_THRESHOLD: f64 = 0.025;

// ============================================================================
// Pure Math Helpers (100% Unit-Testable Without AppKit)
// ============================================================================

/// Clamps a raw slider drag ratio into `0.0..=1.0`, mapping `NaN` safely to `0.0`.
pub fn clamp_slider_ratio(raw: f64) -> f64 {
    if raw.is_nan() {
        0.0
    } else {
        raw.clamp(0.0, 1.0)
    }
}

/// Converts a local horizontal pointer coordinate and track width into a clamped `0.0..=1.0` ratio.
pub fn drag_x_to_ratio(x: f64, width: f64) -> f64 {
    if !x.is_finite() || !width.is_finite() || width <= 0.0 {
        return 0.0;
    }
    clamp_slider_ratio(x / width)
}

/// Converts a `0.0..=1.0` slider ratio to an audio gain in `0.0..=max_gain`,
/// applying an optional gentle magnetic detent around `1.0` (100% unity gain).
pub fn ratio_to_gain(ratio: f64, max_gain: f64, snap_to_unity: bool) -> f64 {
    let safe_max = if max_gain.is_finite() && max_gain > 0.0 {
        max_gain
    } else {
        1.0
    };
    let mut gain = clamp_slider_ratio(ratio) * safe_max;
    if snap_to_unity && safe_max > 1.05 && (gain - 1.0).abs() < UNITY_SNAP_THRESHOLD {
        gain = 1.0;
    }
    gain.clamp(0.0, safe_max)
}

fn sanitize_max_gain(max_gain: f64) -> f64 {
    if max_gain.is_finite() && max_gain >= 0.01 {
        max_gain
    } else {
        DEFAULT_MAX_GAIN
    }
}

fn clamp_gain(value: f64, max_gain: f64) -> f64 {
    let safe_max = sanitize_max_gain(max_gain);
    if value.is_nan() {
        0.0
    } else {
        value.clamp(0.0, safe_max)
    }
}

fn pill_width_for_label(label: &str, min_w: f64, max_w: f64) -> f64 {
    // Estimate horizontal advance cleanly for both ASCII and CJK glyphs.
    let units: f64 = label
        .chars()
        .map(|c| if c.is_ascii() { 6.8 } else { 11.5 })
        .sum();
    (units + 22.0).clamp(min_w, max_w)
}

// ============================================================================
// Basic AppKit Text, Card, Divider & Glass Backdrop Helpers
// ============================================================================

/// Creates a clean, non-editable, non-selectable, borderless, transparent AppKit label.
///
/// Configured to truncate gracefully on single-line heights while remaining ready
/// for multi-line wrapping whenever callers adjust `lineBreakMode`.
pub fn make_label(
    mtm: MainThreadMarker,
    text: &str,
    frame: CGRect,
    font: Retained<NSFont>,
    color: Retained<NSColor>,
) -> Retained<NSTextField> {
    let label = NSTextField::initWithFrame(mtm.alloc(), frame);
    label.setStringValue(&NSString::from_str(text));
    label.setBezeled(false);
    label.setBordered(false);
    label.setDrawsBackground(false);
    label.setEditable(false);
    label.setSelectable(false);
    label.setFont(Some(&font));
    label.setTextColor(Some(&color));
    label.setAlignment(NSTextAlignment::Left);
    label.setUsesSingleLineMode(false);
    label.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
    label
}

/// Builds an `NSAttributedString` pairing `text` with an explicit font and foreground color.
pub fn make_attributed_string(
    text: &str,
    font: &NSFont,
    color: &NSColor,
) -> Retained<NSAttributedString> {
    let ns_text = NSString::from_str(text);
    let keys: [&NSAttributedStringKey; 2] =
        unsafe { [NSFontAttributeName, NSForegroundColorAttributeName] };
    let font_obj: &AnyObject = unsafe { &*(font as *const NSFont as *const AnyObject) };
    let color_obj: &AnyObject = unsafe { &*(color as *const NSColor as *const AnyObject) };
    let vals: [&AnyObject; 2] = [font_obj, color_obj];
    let dict = NSDictionary::from_slices(&keys, &vals);
    unsafe {
        NSAttributedString::initWithString_attributes(AnyThread::alloc(), &ns_text, Some(&dict))
    }
}

/// Creates a frosted obsidian dark-glass `NSVisualEffectView` (`HUDWindow` material,
/// `BehindWindow` blending, `DarkAqua` appearance) with rounded corners and a subtle
/// hairline rim.
pub fn make_glass_backdrop(
    mtm: MainThreadMarker,
    frame: CGRect,
    corner_radius: f64,
) -> Retained<NSVisualEffectView> {
    let view = NSVisualEffectView::initWithFrame(mtm.alloc(), frame);
    view.setMaterial(NSVisualEffectMaterial::HUDWindow);
    view.setBlendingMode(NSVisualEffectBlendingMode::BehindWindow);
    view.setState(NSVisualEffectState::Active);
    view.setWantsLayer(true);

    if let Some(dark) = NSAppearance::appearanceNamed(unsafe { NSAppearanceNameDarkAqua }) {
        view.setAppearance(Some(&dark));
    }

    if let Some(layer) = view.layer() {
        layer.setCornerRadius(corner_radius.max(0.0));
        layer.setMasksToBounds(true);
        layer.setBorderWidth(0.75);
        let border = tokens::border_hairline().CGColor();
        layer.setBorderColor(Some(&border));
    }

    view
}

/// Creates a top-down flipped dark-glass card container using [`tokens::RADIUS_CARD`].
pub fn make_card(mtm: MainThreadMarker, frame: CGRect) -> Retained<FlippedView> {
    let card = FlippedView::new(mtm, frame);
    card.setWantsLayer(true);
    if let Some(layer) = card.layer() {
        layer.setCornerRadius(tokens::RADIUS_CARD);
        layer.setMasksToBounds(true);
        let bg = tokens::bg_card().CGColor();
        let border = tokens::border_hairline().CGColor();
        layer.setBackgroundColor(Some(&bg));
        layer.setBorderWidth(0.75);
        layer.setBorderColor(Some(&border));
    }
    card
}

/// Creates a subtle translucent hairline divider view.
pub fn make_divider(mtm: MainThreadMarker, frame: CGRect) -> Retained<NSView> {
    let divider = NSView::initWithFrame(mtm.alloc(), frame);
    divider.setWantsLayer(true);
    if let Some(layer) = divider.layer() {
        let color = tokens::srgb_color(tokens::RGB_BORDER_HAIRLINE, 0.10).CGColor();
        layer.setBackgroundColor(Some(&color));
    }
    divider
}

// ============================================================================
// FlippedView (Top-Down Coordinate Container)
// ============================================================================

pub struct FlippedViewIvars {}

define_class!(
    #[unsafe(super(NSView))]
    #[name = "TachyonFlippedView"]
    #[thread_kind = MainThreadOnly]
    #[ivars = FlippedViewIvars]
    pub struct FlippedView;

    unsafe impl NSObjectProtocol for FlippedView {}

    impl FlippedView {
        #[unsafe(method(isFlipped))]
        fn is_flipped(&self) -> bool {
            true
        }
    }
);

impl FlippedView {
    /// Creates a new top-down flipped `NSView` container for the given `frame`.
    pub fn new(mtm: MainThreadMarker, frame: CGRect) -> Retained<Self> {
        let this = mtm.alloc::<Self>().set_ivars(FlippedViewIvars {});
        unsafe { msg_send![super(this), initWithFrame: frame] }
    }
}

// ============================================================================
// KeyablePanel (Borderless / HUD Panel Accepting Key Focus Without Main Focus)
// ============================================================================

pub struct KeyablePanelIvars {}

define_class!(
    #[unsafe(super(NSPanel))]
    #[name = "TachyonKeyablePanel"]
    #[thread_kind = MainThreadOnly]
    #[ivars = KeyablePanelIvars]
    pub struct KeyablePanel;

    unsafe impl NSObjectProtocol for KeyablePanel {}

    impl KeyablePanel {
        #[unsafe(method(canBecomeKeyWindow))]
        fn can_become_key_window(&self) -> bool {
            true
        }

        #[unsafe(method(canBecomeMainWindow))]
        fn can_become_main_window(&self) -> bool {
            false
        }
    }
);

impl KeyablePanel {
    /// Creates a keyable `NSPanel` with an explicit `style_mask`.
    pub fn new(
        mtm: MainThreadMarker,
        content_rect: CGRect,
        style_mask: NSWindowStyleMask,
    ) -> Retained<Self> {
        let this = mtm.alloc::<Self>().set_ivars(KeyablePanelIvars {});
        unsafe {
            msg_send![
                super(this),
                initWithContentRect: content_rect,
                styleMask: style_mask,
                backing: NSBackingStoreType::Buffered,
                defer: false
            ]
        }
    }

    /// Creates a floating, borderless, non-activating obsidian HUD panel ready
    /// to host a [`make_glass_backdrop`] content view across all Spaces.
    pub fn new_floating_hud(mtm: MainThreadMarker, content_rect: CGRect) -> Retained<Self> {
        let mask = NSWindowStyleMask::Borderless | NSWindowStyleMask::NonactivatingPanel;
        let panel = Self::new(mtm, content_rect, mask);
        panel.setLevel(26);
        panel.setOpaque(false);
        panel.setBackgroundColor(Some(&NSColor::clearColor()));
        panel.setHasShadow(true);
        panel.setHidesOnDeactivate(false);
        panel.setCollectionBehavior(
            NSWindowCollectionBehavior::CanJoinAllSpaces
                | NSWindowCollectionBehavior::FullScreenAuxiliary
                | NSWindowCollectionBehavior::Transient,
        );
        panel
    }
}

// ============================================================================
// TachyonPillButton (Hover / Selected / Disabled Dark-Glass Pill Control)
// ============================================================================

/// Visual style variants for [`TachyonPillButton`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PillStyle {
    Neutral,
    Selected,
    Accent,
    Danger,
    Subtle,
}

pub struct TachyonPillButtonIvars {
    hovered: Cell<bool>,
    selected: Cell<bool>,
    style: Cell<PillStyle>,
    tag_str: RefCell<String>,
    title_text: RefCell<String>,
    font_size: Cell<f64>,
    font_weight: Cell<f64>,
}

define_class!(
    #[unsafe(super(NSButton))]
    #[name = "TachyonPillButton"]
    #[thread_kind = MainThreadOnly]
    #[ivars = TachyonPillButtonIvars]
    pub struct TachyonPillButton;

    unsafe impl NSObjectProtocol for TachyonPillButton {}

    impl TachyonPillButton {
        #[unsafe(method(acceptsFirstMouse:))]
        fn accepts_first_mouse(&self, _event: Option<&NSEvent>) -> bool {
            true
        }

        #[unsafe(method(hitTest:))]
        fn hit_test(&self, point: CGPoint) -> *mut NSView {
            if self.isHidden() {
                return std::ptr::null_mut();
            }
            let local = self.convertPoint_fromView(point, unsafe { self.superview() }.as_deref());
            let bounds = self.bounds();
            if local.x < bounds.origin.x
                || local.x > bounds.origin.x + bounds.size.width
                || local.y < bounds.origin.y
                || local.y > bounds.origin.y + bounds.size.height
            {
                return std::ptr::null_mut();
            }
            (self as *const Self as *const NSView) as *mut NSView
        }

        #[unsafe(method(mouseEntered:))]
        fn mouse_entered(&self, _event: &NSEvent) {
            if !self.isEnabled() {
                self.ivars().hovered.set(false);
                return;
            }
            self.ivars().hovered.set(true);
            self.refresh_style();
        }

        #[unsafe(method(mouseExited:))]
        fn mouse_exited(&self, _event: &NSEvent) {
            self.ivars().hovered.set(false);
            self.refresh_style();
        }

        #[unsafe(method(setEnabled:))]
        fn set_enabled_override(&self, enabled: bool) {
            let _: () = unsafe { msg_send![super(self), setEnabled: enabled] };
            if !enabled {
                self.ivars().hovered.set(false);
            }
            self.refresh_style();
        }
    }
);

impl TachyonPillButton {
    /// Creates a styled pill button using standard Tachyon corner radius and typography.
    pub fn new(
        mtm: MainThreadMarker,
        frame: CGRect,
        title: &str,
        style: PillStyle,
        target: &NSObject,
        action: Sel,
    ) -> Retained<Self> {
        Self::new_with_options(
            mtm,
            frame,
            title,
            style,
            tokens::RADIUS_PILL,
            11.5,
            0.22,
            Some(target),
            Some(action),
        )
    }

    /// Creates a styled pill button with custom corner radius, typography, and optional action.
    #[allow(clippy::too_many_arguments)]
    pub fn new_with_options(
        mtm: MainThreadMarker,
        frame: CGRect,
        title: &str,
        style: PillStyle,
        corner_radius: f64,
        font_size: f64,
        font_weight: f64,
        target: Option<&NSObject>,
        action: Option<Sel>,
    ) -> Retained<Self> {
        let this = mtm.alloc::<Self>().set_ivars(TachyonPillButtonIvars {
            hovered: Cell::new(false),
            selected: Cell::new(style == PillStyle::Selected),
            style: Cell::new(style),
            tag_str: RefCell::new(String::new()),
            title_text: RefCell::new(title.to_string()),
            font_size: Cell::new(font_size),
            font_weight: Cell::new(font_weight),
        });
        let button: Retained<Self> = unsafe { msg_send![super(this), initWithFrame: frame] };
        button.setBordered(false);
        button.setWantsLayer(true);
        button.setFocusRingType(NSFocusRingType::None);
        button.setAlignment(NSTextAlignment::Center);

        if let Some(layer) = button.layer() {
            layer.setCornerRadius(corner_radius.max(0.0));
            layer.setMasksToBounds(true);
        }

        unsafe {
            button.setTarget(target.map(|v| &**v));
            button.setAction(action);
        }

        let opts = NSTrackingAreaOptions::MouseEnteredAndExited
            | NSTrackingAreaOptions::ActiveAlways
            | NSTrackingAreaOptions::InVisibleRect;
        let area = unsafe {
            NSTrackingArea::initWithRect_options_owner_userInfo(
                mtm.alloc(),
                button.bounds(),
                opts,
                Some(&button),
                None,
            )
        };
        button.addTrackingArea(&area);
        button.refresh_style();
        button
    }

    /// Returns the currently assigned [`PillStyle`].
    pub fn style(&self) -> PillStyle {
        self.ivars().style.get()
    }

    /// Updates the visual [`PillStyle`] and immediately refreshes the layer.
    pub fn set_style(&self, style: PillStyle) {
        self.ivars().style.set(style);
        self.ivars().selected.set(style == PillStyle::Selected);
        self.refresh_style();
    }

    /// Returns whether this pill button is marked selected.
    pub fn is_selected(&self) -> bool {
        self.ivars().selected.get() || self.ivars().style.get() == PillStyle::Selected
    }

    /// Updates the selected visual state without losing the underlying style variant.
    pub fn set_selected(&self, selected: bool) {
        self.ivars().selected.set(selected);
        if !selected && self.ivars().style.get() == PillStyle::Selected {
            self.ivars().style.set(PillStyle::Neutral);
        }
        self.refresh_style();
    }

    /// Stores a string tag identifier on the button (e.g., `"system"`, `"en"`, `"ja"`).
    pub fn set_tag_str(&self, tag: impl Into<String>) {
        *self.ivars().tag_str.borrow_mut() = tag.into();
    }

    /// Retrieves the button's string tag identifier.
    pub fn tag_str(&self) -> String {
        self.ivars().tag_str.borrow().clone()
    }

    /// Updates the visible button title text and reapplies styled attributes.
    pub fn set_label(&self, title: &str) {
        *self.ivars().title_text.borrow_mut() = title.to_string();
        self.refresh_style();
    }

    /// Returns the current button title text.
    pub fn label(&self) -> String {
        self.ivars().title_text.borrow().clone()
    }

    fn refresh_style(&self) {
        let enabled = self.isEnabled();
        let hovered = enabled && self.ivars().hovered.get();
        let effective_style = if self.ivars().selected.get() {
            match self.ivars().style.get() {
                PillStyle::Accent => PillStyle::Accent,
                PillStyle::Danger => PillStyle::Danger,
                _ => PillStyle::Selected,
            }
        } else {
            self.ivars().style.get()
        };

        let title = self.ivars().title_text.borrow().clone();
        let font = NSFont::systemFontOfSize_weight(
            self.ivars().font_size.get(),
            self.ivars().font_weight.get(),
        );

        let (bg, bd, fg, border_w) = if !enabled {
            (
                tokens::srgb_color(tokens::RGB_BG_CARD, 0.58),
                tokens::srgb_color(tokens::RGB_BORDER_HAIRLINE, 0.08),
                tokens::text_muted(),
                0.75,
            )
        } else {
            match effective_style {
                PillStyle::Neutral => (
                    tokens::srgb_color(
                        tokens::RGB_BORDER_HAIRLINE,
                        if hovered { 0.14 } else { 0.07 },
                    ),
                    tokens::srgb_color(
                        tokens::RGB_BORDER_HAIRLINE,
                        if hovered { 0.24 } else { 0.14 },
                    ),
                    tokens::text_primary(),
                    0.85,
                ),
                PillStyle::Selected => (
                    tokens::srgb_color(
                        tokens::RGB_ACCENT_CYAN,
                        if hovered { 0.32 } else { 0.22 },
                    ),
                    tokens::srgb_color(
                        tokens::RGB_BORDER_ACCENT,
                        if hovered { 0.76 } else { 0.60 },
                    ),
                    tokens::srgb_color((0.94, 0.99, 1.0), 1.0),
                    0.9,
                ),
                PillStyle::Accent => (
                    tokens::srgb_color(
                        tokens::RGB_ACCENT_TEAL,
                        if hovered { 0.98 } else { 0.88 },
                    ),
                    tokens::srgb_color(tokens::RGB_ACCENT_CYAN, 0.65),
                    NSColor::whiteColor(),
                    0.9,
                ),
                PillStyle::Danger => (
                    tokens::srgb_color(
                        tokens::RGB_ACCENT_CORAL,
                        if hovered { 0.34 } else { 0.18 },
                    ),
                    tokens::srgb_color(tokens::RGB_ACCENT_CORAL, 0.52),
                    tokens::srgb_color((1.0, 0.82, 0.82), 0.96),
                    0.85,
                ),
                PillStyle::Subtle => (
                    if hovered {
                        tokens::srgb_color(tokens::RGB_BORDER_HAIRLINE, 0.09)
                    } else {
                        NSColor::clearColor()
                    },
                    if hovered {
                        tokens::srgb_color(tokens::RGB_BORDER_HAIRLINE, 0.12)
                    } else {
                        NSColor::clearColor()
                    },
                    if hovered {
                        tokens::text_primary()
                    } else {
                        tokens::text_secondary()
                    },
                    if hovered { 0.75 } else { 0.0 },
                ),
            }
        };

        self.setAttributedTitle(&make_attributed_string(&title, &font, &fg));
        if let Some(layer) = self.layer() {
            CATransaction::begin();
            CATransaction::setDisableActions(true);
            let bg_cg = bg.CGColor();
            let bd_cg = bd.CGColor();
            layer.setBackgroundColor(Some(&bg_cg));
            layer.setBorderWidth(border_w);
            layer.setBorderColor(Some(&bd_cg));
            CATransaction::commit();
        }
    }
}

// ============================================================================
// TachyonVolumeSlider (Shared Capsule Gain Slider for TachyonMixer & TachyonNotch)
// ============================================================================

pub struct TachyonVolumeSliderIvars {
    value: Cell<f64>,
    max_gain: Cell<f64>,
    show_detent: Cell<bool>,
    muted: Cell<bool>,
    dragging: Cell<bool>,
    hovered: Cell<bool>,
    last_is_final: Cell<bool>,
    slider_tag: Cell<isize>,
    tag_str: RefCell<String>,
    target: RefCell<Option<Weak<NSObject>>>,
    action: Cell<Option<Sel>>,
}

define_class!(
    #[unsafe(super(NSView))]
    #[name = "TachyonVolumeSlider"]
    #[thread_kind = MainThreadOnly]
    #[ivars = TachyonVolumeSliderIvars]
    pub struct TachyonVolumeSlider;

    unsafe impl NSObjectProtocol for TachyonVolumeSlider {}

    impl TachyonVolumeSlider {
        #[unsafe(method(acceptsFirstMouse:))]
        fn accepts_first_mouse(&self, _event: Option<&NSEvent>) -> bool {
            true
        }

        #[unsafe(method(mouseEntered:))]
        fn mouse_entered(&self, _event: &NSEvent) {
            self.ivars().hovered.set(true);
            self.setNeedsDisplay(true);
        }

        #[unsafe(method(mouseExited:))]
        fn mouse_exited(&self, _event: &NSEvent) {
            self.ivars().hovered.set(false);
            self.setNeedsDisplay(true);
        }

        #[unsafe(method(drawRect:))]
        fn draw_rect(&self, _dirty_rect: CGRect) {
            let bounds = self.bounds();
            let w = bounds.size.width;
            let h = bounds.size.height;
            if w <= 2.0 || h <= 2.0 {
                return;
            }

            let track_h = 20.0_f64.min((h - 2.0).max(6.0));
            let track_y = ((h - track_h) / 2.0).floor();
            let radius = track_h / 2.0;

            let track_rect =
                CGRect::new(CGPoint::new(0.5, track_y), CGSize::new(w - 1.0, track_h));
            let track_path =
                NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(track_rect, radius, radius);

            let active = self.ivars().hovered.get() || self.ivars().dragging.get();
            let muted = self.ivars().muted.get();
            let max_gain = sanitize_max_gain(self.ivars().max_gain.get());
            let val = clamp_gain(self.ivars().value.get(), max_gain);
            let ratio = clamp_slider_ratio(val / max_gain);

            // 1. Recessed translucent obsidian capsule track
            tokens::srgb_color(
                tokens::RGB_BORDER_HAIRLINE,
                if active { 0.16 } else { 0.10 },
            )
            .setFill();
            track_path.fill();

            tokens::srgb_color(
                tokens::RGB_BORDER_HAIRLINE,
                if active { 0.22 } else { 0.14 },
            )
            .setStroke();
            track_path.setLineWidth(0.6);
            track_path.stroke();

            let inner_w = (w - 1.0).max(track_h);
            let fill_w = if val > 0.002 {
                (inner_w * ratio).max(track_h)
            } else {
                track_h
            };

            // 2. Clipped luminous fill bar with muted dimming & amber boost tint
            if let Some(ctx) = NSGraphicsContext::currentContext() {
                ctx.saveGraphicsState();
                track_path.addClip();

                if val > 0.002 || muted {
                    let fill_rect =
                        CGRect::new(CGPoint::new(0.5, track_y), CGSize::new(fill_w, track_h));
                    let fill_path = NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(
                        fill_rect, radius, radius,
                    );
                    let fill_color = if muted {
                        tokens::srgb_color(tokens::RGB_TEXT_MUTED, 0.26)
                    } else if self.ivars().show_detent.get() && val > 1.005 {
                        tokens::srgb_color(tokens::RGB_ACCENT_AMBER, 0.92)
                    } else {
                        tokens::srgb_color(
                            tokens::RGB_BORDER_HAIRLINE,
                            if active { 0.96 } else { 0.88 },
                        )
                    };
                    fill_color.setFill();
                    fill_path.fill();
                }

                // 3. Subtle 100% unity detent tick when boost ceiling exceeds 1.0
                if self.ivars().show_detent.get() && max_gain > 1.05 {
                    let notch_x = 0.5 + (inner_w * (1.0 / max_gain)).round();
                    let notch_h = (track_h - 10.0).max(3.0);
                    let notch_y = track_y + ((track_h - notch_h) / 2.0);
                    let notch_rect =
                        CGRect::new(CGPoint::new(notch_x - 0.5, notch_y), CGSize::new(1.0, notch_h));
                    let covered = !muted && fill_w > (notch_x + 3.0);
                    let notch_color = if covered {
                        NSColor::colorWithCalibratedWhite_alpha(0.0, 0.24)
                    } else {
                        tokens::srgb_color(tokens::RGB_BORDER_HAIRLINE, 0.34)
                    };
                    notch_color.setFill();
                    NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(notch_rect, 0.5, 0.5)
                        .fill();
                }

                ctx.restoreGraphicsState();
            }

            // 4. Tactile circular thumb cap with soft drop shadow
            let inset = 1.0;
            let knob_d = (track_h - inset * 2.0).max(6.0);
            let min_kx = 0.5 + inset;
            let max_kx = (w - 0.5 - knob_d - inset).max(min_kx);
            let knob_x = (0.5 + fill_w - knob_d - inset).clamp(min_kx, max_kx);
            let knob_rect =
                CGRect::new(CGPoint::new(knob_x, track_y + inset), CGSize::new(knob_d, knob_d));
            let knob_path = NSBezierPath::bezierPathWithOvalInRect(knob_rect);

            if let Some(ctx) = NSGraphicsContext::currentContext() {
                ctx.saveGraphicsState();
                let shadow = NSShadow::new();
                shadow.setShadowOffset(CGSize::new(-0.5, -0.5));
                shadow.setShadowBlurRadius(2.8);
                shadow.setShadowColor(Some(&NSColor::colorWithCalibratedWhite_alpha(
                    0.0,
                    if muted { 0.14 } else { 0.28 },
                )));
                shadow.set();

                let knob_color = if muted {
                    NSColor::colorWithCalibratedWhite_alpha(0.88, 0.65)
                } else {
                    NSColor::colorWithCalibratedWhite_alpha(1.0, 0.99)
                };
                knob_color.setFill();
                knob_path.fill();
                ctx.restoreGraphicsState();
            }

            NSColor::colorWithCalibratedWhite_alpha(0.0, 0.10).setStroke();
            knob_path.setLineWidth(0.5);
            knob_path.stroke();
        }

        #[unsafe(method(mouseDown:))]
        fn mouse_down(&self, event: &NSEvent) {
            let max_gain = sanitize_max_gain(self.ivars().max_gain.get());
            if event.clickCount() >= 2 && self.ivars().show_detent.get() && max_gain >= 1.0 {
                self.ivars().value.set(1.0);
                self.ivars().muted.set(false);
                self.ivars().last_is_final.set(true);
                self.setNeedsDisplay(true);
                self.send_action();
                return;
            }
            self.ivars().dragging.set(true);
            self.update_from_event(event, false);
        }

        #[unsafe(method(mouseDragged:))]
        fn mouse_dragged(&self, event: &NSEvent) {
            if self.ivars().dragging.get() {
                self.update_from_event(event, false);
            }
        }

        #[unsafe(method(mouseUp:))]
        fn mouse_up(&self, event: &NSEvent) {
            if self.ivars().dragging.replace(false) {
                self.update_from_event(event, true);
            }
            self.setNeedsDisplay(true);
        }

        #[unsafe(method(scrollWheel:))]
        fn scroll_wheel(&self, event: &NSEvent) {
            let dy = event.scrollingDeltaY();
            let dx = event.scrollingDeltaX();
            let delta = if dx.abs() > dy.abs() { -dx } else { dy };
            if delta.abs() < 0.05 {
                return;
            }
            let step = if event.hasPreciseScrollingDeltas() {
                delta * 0.0045
            } else {
                delta * 0.04
            };
            let max_gain = sanitize_max_gain(self.ivars().max_gain.get());
            let mut next = clamp_gain(self.ivars().value.get() + step, max_gain);
            if self.ivars().show_detent.get() && max_gain > 1.05 && (next - 1.0).abs() < 0.015 {
                next = 1.0;
            }
            self.ivars().value.set(next);
            if next > 0.01 && self.ivars().muted.get() {
                self.ivars().muted.set(false);
            }
            self.ivars().last_is_final.set(true);
            self.setNeedsDisplay(true);
            self.send_action();
        }
    }
);

impl TachyonVolumeSlider {
    /// Creates a volume slider with explicit `initial` gain, `max_gain` ceiling, and `muted` state.
    pub fn new(
        mtm: MainThreadMarker,
        frame: CGRect,
        initial: f64,
        max_gain: f64,
        muted: bool,
    ) -> Retained<Self> {
        let safe_max = sanitize_max_gain(max_gain);
        let this = mtm.alloc::<Self>().set_ivars(TachyonVolumeSliderIvars {
            value: Cell::new(clamp_gain(initial, safe_max)),
            max_gain: Cell::new(safe_max),
            show_detent: Cell::new(safe_max > 1.05),
            muted: Cell::new(muted),
            dragging: Cell::new(false),
            hovered: Cell::new(false),
            last_is_final: Cell::new(true),
            slider_tag: Cell::new(0),
            tag_str: RefCell::new(String::new()),
            target: RefCell::new(None),
            action: Cell::new(None),
        });
        let slider: Retained<Self> = unsafe { msg_send![super(this), initWithFrame: frame] };

        let opts = NSTrackingAreaOptions::MouseEnteredAndExited
            | NSTrackingAreaOptions::ActiveAlways
            | NSTrackingAreaOptions::InVisibleRect;
        let area = unsafe {
            NSTrackingArea::initWithRect_options_owner_userInfo(
                mtm.alloc(),
                slider.bounds(),
                opts,
                Some(&slider),
                None,
            )
        };
        slider.addTrackingArea(&area);
        slider
    }

    /// Creates a volume slider initialized to unity gain (`1.0`) with [`DEFAULT_MAX_GAIN`] (`2.0`).
    pub fn new_default(mtm: MainThreadMarker, frame: CGRect) -> Retained<Self> {
        Self::new(mtm, frame, 1.0, DEFAULT_MAX_GAIN, false)
    }

    /// Returns the current gain value in `0.0..=max_gain`.
    pub fn value(&self) -> f64 {
        self.ivars().value.get()
    }

    /// Sets the current gain value (clamped to `0.0..=max_gain`) and redraws.
    pub fn set_value(&self, value: f64) {
        let max_gain = sanitize_max_gain(self.ivars().max_gain.get());
        self.ivars().value.set(clamp_gain(value, max_gain));
        self.setNeedsDisplay(true);
    }

    /// Returns the configured maximum gain ceiling.
    pub fn max_gain(&self) -> f64 {
        self.ivars().max_gain.get()
    }

    /// Updates the maximum gain ceiling, re-clamping the current gain if needed.
    pub fn set_max_gain(&self, max_gain: f64) {
        let safe_max = sanitize_max_gain(max_gain);
        self.ivars().max_gain.set(safe_max);
        let clamped = clamp_gain(self.ivars().value.get(), safe_max);
        self.ivars().value.set(clamped);
        self.setNeedsDisplay(true);
    }

    /// Controls whether the 100% unity detent tick and double-click snap are enabled.
    pub fn set_show_detent(&self, show: bool) {
        self.ivars().show_detent.set(show);
        self.setNeedsDisplay(true);
    }

    /// Returns whether the slider is visually muted.
    pub fn is_muted(&self) -> bool {
        self.ivars().muted.get()
    }

    /// Updates the muted dimming state and redraws.
    pub fn set_muted(&self, muted: bool) {
        self.ivars().muted.set(muted);
        self.setNeedsDisplay(true);
    }

    /// Returns `true` while the user is actively dragging the slider thumb.
    pub fn is_dragging(&self) -> bool {
        self.ivars().dragging.get()
    }

    /// Returns `true` when the latest callback represents a finalized commit
    /// (`mouseUp`, double-click reset, or trackpad scroll).
    pub fn is_final(&self) -> bool {
        self.ivars().last_is_final.get()
    }

    /// Assigns an integer tag for indexed row dispatch.
    pub fn set_slider_tag(&self, tag: isize) {
        self.ivars().slider_tag.set(tag);
    }

    /// Returns the integer tag assigned to this slider.
    pub fn slider_tag(&self) -> isize {
        self.ivars().slider_tag.get()
    }

    /// Assigns a string tag identifier (e.g., an audio app bundle key).
    pub fn set_tag_str(&self, tag: impl Into<String>) {
        *self.ivars().tag_str.borrow_mut() = tag.into();
    }

    /// Returns the string tag identifier assigned to this slider.
    pub fn tag_str(&self) -> String {
        self.ivars().tag_str.borrow().clone()
    }

    /// Configures the Objective-C `(target, action)` callback invoked on value changes.
    pub fn set_target_action(&self, target: &NSObject, action: Sel) {
        *self.ivars().target.borrow_mut() = Some(Weak::new(target));
        self.ivars().action.set(Some(action));
    }

    fn update_from_event(&self, event: &NSEvent, is_final: bool) {
        let loc = self.convertPoint_fromView(event.locationInWindow(), None);
        let ratio = drag_x_to_ratio(loc.x, self.bounds().size.width);
        let max_gain = sanitize_max_gain(self.ivars().max_gain.get());
        let val = ratio_to_gain(ratio, max_gain, self.ivars().show_detent.get());

        self.ivars().value.set(val);
        if val > 0.01 && self.ivars().muted.get() {
            self.ivars().muted.set(false);
        }
        self.ivars().last_is_final.set(is_final);
        self.setNeedsDisplay(true);
        self.send_action();
    }

    fn send_action(&self) {
        let target = self
            .ivars()
            .target
            .borrow()
            .as_ref()
            .and_then(|weak| weak.load());
        let (Some(target), Some(action)) = (target, self.ivars().action.get()) else {
            return;
        };
        unsafe {
            let _: () = msg_send![&*target, performSelector: action, withObject: self];
        }
    }
}

// ============================================================================
// Unified TCC Permission Status Row
// ============================================================================

/// Builds a crisp unified macOS TCC permission card row featuring:
/// - Green status dot when `granted` or warm amber dot when still needed
/// - Localized title, subtitle, and status label (passed as `&str`)
/// - One-click `Open Settings` pill wired to `(target, action)`
#[allow(clippy::too_many_arguments)]
pub fn build_permission_row(
    mtm: MainThreadMarker,
    frame: CGRect,
    title: &str,
    subtitle: &str,
    granted: bool,
    granted_label: &str,
    needed_label: &str,
    open_btn_label: &str,
    target: &NSObject,
    action: Sel,
) -> Retained<NSView> {
    let row = make_card(mtm, frame);
    let w = frame.size.width.max(260.0);
    let h = frame.size.height.max(52.0);

    // Status indicator dot (green when granted, amber when needed)
    let dot_size = 8.0;
    let dot = NSView::initWithFrame(
        mtm.alloc(),
        CGRect::new(CGPoint::new(14.0, 15.0), CGSize::new(dot_size, dot_size)),
    );
    dot.setWantsLayer(true);
    if let Some(layer) = dot.layer() {
        layer.setCornerRadius(dot_size / 2.0);
        layer.setMasksToBounds(true);
        let dot_color = if granted {
            tokens::accent_green()
        } else {
            tokens::accent_amber()
        }
        .CGColor();
        layer.setBackgroundColor(Some(&dot_color));
    }
    row.addSubview(&dot);

    // Right-hand "Open Settings" pill button
    let btn_w = pill_width_for_label(open_btn_label, 96.0, (w * 0.34).max(112.0));
    let btn_h = 26.0;
    let btn_x = (w - btn_w - 14.0).max(160.0);
    let btn_y = ((h - btn_h) / 2.0).max(6.0);
    let btn_style = if granted {
        PillStyle::Neutral
    } else {
        PillStyle::Selected
    };
    let open_btn = TachyonPillButton::new_with_options(
        mtm,
        CGRect::new(CGPoint::new(btn_x, btn_y), CGSize::new(btn_w, btn_h)),
        open_btn_label,
        btn_style,
        tokens::RADIUS_CONTROL,
        11.0,
        0.24,
        Some(target),
        Some(action),
    );
    open_btn.set_tag_str(title);
    row.addSubview(&open_btn);

    // Status label aligned to the left of the action pill
    let status_text = if granted { granted_label } else { needed_label };
    let status_color = if granted {
        tokens::accent_green()
    } else {
        tokens::accent_amber()
    };
    let status_w = pill_width_for_label(status_text, 64.0, 120.0);
    let status_x = (btn_x - status_w - 10.0).max(130.0);
    let status_lbl = make_label(
        mtm,
        status_text,
        CGRect::new(CGPoint::new(status_x, 11.0), CGSize::new(status_w, 16.0)),
        NSFont::systemFontOfSize_weight(11.0, 0.28),
        status_color,
    );
    status_lbl.setAlignment(NSTextAlignment::Right);
    status_lbl.setUsesSingleLineMode(true);
    row.addSubview(&status_lbl);

    // Title & subtitle
    let title_w = (status_x - 30.0 - 8.0).max(60.0);
    let title_lbl = make_label(
        mtm,
        title,
        CGRect::new(CGPoint::new(30.0, 10.0), CGSize::new(title_w, 17.0)),
        NSFont::systemFontOfSize_weight(12.5, 0.30),
        tokens::text_primary(),
    );
    title_lbl.setUsesSingleLineMode(true);
    row.addSubview(&title_lbl);

    let sub_w = (btn_x - 30.0 - 12.0).max(80.0);
    let sub_h = (h - 34.0).max(16.0);
    let sub_lbl = make_label(
        mtm,
        subtitle,
        CGRect::new(CGPoint::new(30.0, 30.0), CGSize::new(sub_w, sub_h)),
        NSFont::systemFontOfSize(10.5),
        tokens::text_secondary(),
    );
    if sub_h >= 28.0 {
        sub_lbl.setLineBreakMode(NSLineBreakMode::ByWordWrapping);
    }
    row.addSubview(&sub_lbl);

    Retained::into_super(row)
}

// ============================================================================
// Segmented Language Picker (`System | EN | 日本語`)
// ============================================================================

/// Container and segmented pill handles returned by [`build_language_picker`].
pub struct LanguagePickerHandles {
    pub container: Retained<NSView>,
    pub buttons: Vec<(&'static str, Retained<TachyonPillButton>)>,
}

impl LanguagePickerHandles {
    /// Updates the visual selection state across all language pills to match `selected_tag`.
    pub fn set_selected(&self, selected_tag: &str) {
        for (tag, btn) in &self.buttons {
            let active = tag.eq_ignore_ascii_case(selected_tag);
            btn.set_style(if active {
                PillStyle::Selected
            } else {
                PillStyle::Subtle
            });
        }
    }
}

/// Builds a 3-segment dark-glass language picker (`System | EN | 日本語`).
///
/// Each button receives its tag via [`TachyonPillButton::set_tag_str`] and fires
/// `(target, action)` on click.
pub fn build_language_picker(
    mtm: MainThreadMarker,
    frame: CGRect,
    heading: &str,
    labels: [(&'static str, &str); 3],
    selected_tag: &str,
    target: &NSObject,
    action: Sel,
) -> LanguagePickerHandles {
    let container = FlippedView::new(mtm, frame);
    let w = frame.size.width.max(180.0);
    let h = frame.size.height.max(30.0);

    let (track_rect, heading_rect) = if heading.is_empty() {
        (
            CGRect::new(CGPoint::new(0.0, 0.0), CGSize::new(w, h.min(34.0))),
            None,
        )
    } else if h >= 48.0 {
        let track_h = (h - 22.0).clamp(26.0, 34.0);
        (
            CGRect::new(CGPoint::new(0.0, 22.0), CGSize::new(w, track_h)),
            Some(CGRect::new(CGPoint::new(0.0, 0.0), CGSize::new(w, 16.0))),
        )
    } else {
        let heading_w = (w * 0.34).clamp(64.0, 140.0);
        let track_x = heading_w + 10.0;
        let track_w = (w - track_x).max(120.0);
        let track_h = h.clamp(26.0, 32.0);
        let track_y = ((h - track_h) / 2.0).max(0.0);
        (
            CGRect::new(CGPoint::new(track_x, track_y), CGSize::new(track_w, track_h)),
            Some(CGRect::new(
                CGPoint::new(0.0, ((h - 16.0) / 2.0).max(0.0)),
                CGSize::new(heading_w, 16.0),
            )),
        )
    };

    if let Some(h_rect) = heading_rect {
        let heading_lbl = make_label(
            mtm,
            heading,
            h_rect,
            NSFont::systemFontOfSize_weight(11.5, 0.25),
            tokens::text_secondary(),
        );
        heading_lbl.setUsesSingleLineMode(true);
        container.addSubview(&heading_lbl);
    }

    let track = FlippedView::new(mtm, track_rect);
    track.setWantsLayer(true);
    if let Some(layer) = track.layer() {
        layer.setCornerRadius(tokens::RADIUS_PILL);
        layer.setMasksToBounds(true);
        let bg = tokens::bg_card().CGColor();
        let border = tokens::border_hairline().CGColor();
        layer.setBackgroundColor(Some(&bg));
        layer.setBorderWidth(0.75);
        layer.setBorderColor(Some(&border));
    }

    let inset = 3.0;
    let gap = 4.0;
    let seg_count = labels.len() as f64;
    let seg_w = ((track_rect.size.width - inset * 2.0 - gap * (seg_count - 1.0)) / seg_count)
        .max(32.0);
    let seg_h = (track_rect.size.height - inset * 2.0).max(20.0);

    let mut buttons = Vec::with_capacity(labels.len());
    for (idx, (tag, text)) in labels.into_iter().enumerate() {
        let x = inset + idx as f64 * (seg_w + gap);
        let is_selected = tag.eq_ignore_ascii_case(selected_tag);
        let style = if is_selected {
            PillStyle::Selected
        } else {
            PillStyle::Subtle
        };
        let btn = TachyonPillButton::new_with_options(
            mtm,
            CGRect::new(CGPoint::new(x, inset), CGSize::new(seg_w, seg_h)),
            text,
            style,
            tokens::RADIUS_CONTROL,
            11.0,
            0.24,
            Some(target),
            Some(action),
        );
        btn.set_tag_str(tag);
        track.addSubview(&btn);
        buttons.push((tag, btn));
    }

    container.addSubview(&track);
    LanguagePickerHandles {
        container: Retained::into_super(container),
        buttons,
    }
}

// ============================================================================
// Subtle Click-Only Support Footer Row
// ============================================================================

/// Builds a quiet, zero-nag footer strip for Settings/About panes with
/// click-only GitHub and Sponsor pill links.
#[allow(clippy::too_many_arguments)]
pub fn build_support_footer_row(
    mtm: MainThreadMarker,
    frame: CGRect,
    note_text: &str,
    github_label: &str,
    sponsor_label: &str,
    target: &NSObject,
    github_action: Sel,
    sponsor_action: Sel,
) -> Retained<NSView> {
    let container = FlippedView::new(mtm, frame);
    let w = frame.size.width.max(240.0);
    let h = frame.size.height.max(32.0);

    container.addSubview(&make_divider(
        mtm,
        CGRect::new(CGPoint::new(0.0, 0.0), CGSize::new(w, 0.75)),
    ));

    let btn_h = 24.0;
    let btn_y = ((h - btn_h) / 2.0 + 1.0).max(4.0);
    let gap = 8.0;

    let sponsor_w = pill_width_for_label(sponsor_label, 72.0, 148.0);
    let github_w = pill_width_for_label(github_label, 72.0, 148.0);

    let sponsor_x = (w - sponsor_w).max(0.0);
    let github_x = (sponsor_x - gap - github_w).max(0.0);

    let github_btn = TachyonPillButton::new_with_options(
        mtm,
        CGRect::new(CGPoint::new(github_x, btn_y), CGSize::new(github_w, btn_h)),
        github_label,
        PillStyle::Subtle,
        tokens::RADIUS_CONTROL,
        11.0,
        0.20,
        Some(target),
        Some(github_action),
    );
    github_btn.set_tag_str("github");
    container.addSubview(&github_btn);

    let sponsor_btn = TachyonPillButton::new_with_options(
        mtm,
        CGRect::new(CGPoint::new(sponsor_x, btn_y), CGSize::new(sponsor_w, btn_h)),
        sponsor_label,
        PillStyle::Subtle,
        tokens::RADIUS_CONTROL,
        11.0,
        0.20,
        Some(target),
        Some(sponsor_action),
    );
    sponsor_btn.set_tag_str("sponsor");
    container.addSubview(&sponsor_btn);

    let note_w = (github_x - 12.0).max(40.0);
    let note_y = ((h - 15.0) / 2.0 + 1.0).max(6.0);
    let note_lbl = make_label(
        mtm,
        note_text,
        CGRect::new(CGPoint::new(0.0, note_y), CGSize::new(note_w, 15.0)),
        NSFont::systemFontOfSize(10.5),
        tokens::text_muted(),
    );
    note_lbl.setUsesSingleLineMode(true);
    container.addSubview(&note_lbl);

    Retained::into_super(container)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clamp_slider_ratio_handles_bounds_and_non_finite_values() {
        assert_eq!(clamp_slider_ratio(-10.0), 0.0);
        assert_eq!(clamp_slider_ratio(-0.0001), 0.0);
        assert_eq!(clamp_slider_ratio(0.0), 0.0);
        assert!((clamp_slider_ratio(0.25) - 0.25).abs() < 1e-12);
        assert!((clamp_slider_ratio(0.75) - 0.75).abs() < 1e-12);
        assert_eq!(clamp_slider_ratio(1.0), 1.0);
        assert_eq!(clamp_slider_ratio(1.0001), 1.0);
        assert_eq!(clamp_slider_ratio(42.0), 1.0);
        assert_eq!(clamp_slider_ratio(f64::NAN), 0.0);
        assert_eq!(clamp_slider_ratio(f64::NEG_INFINITY), 0.0);
        assert_eq!(clamp_slider_ratio(f64::INFINITY), 1.0);
    }

    #[test]
    fn drag_x_to_ratio_and_ratio_to_gain_clamp_and_snap_cleanly() {
        assert_eq!(drag_x_to_ratio(50.0, 0.0), 0.0);
        assert_eq!(drag_x_to_ratio(50.0, -10.0), 0.0);
        assert_eq!(drag_x_to_ratio(f64::NAN, 200.0), 0.0);
        assert_eq!(drag_x_to_ratio(-20.0, 200.0), 0.0);
        assert!((drag_x_to_ratio(100.0, 200.0) - 0.5).abs() < 1e-12);
        assert_eq!(drag_x_to_ratio(260.0, 200.0), 1.0);

        // Unity detent snap for 0..=2.0 gain range (50% = 1.0)
        assert_eq!(ratio_to_gain(0.505, 2.0, true), 1.0);
        assert_eq!(ratio_to_gain(0.495, 2.0, true), 1.0);
        assert!((ratio_to_gain(0.505, 2.0, false) - 1.01).abs() < 1e-12);

        // Full ceiling and NaN safety
        assert_eq!(ratio_to_gain(1.5, 2.0, true), 2.0);
        assert_eq!(ratio_to_gain(f64::NAN, 2.0, true), 0.0);
        assert_eq!(ratio_to_gain(0.5, 1.0, true), 0.5);
    }
}
