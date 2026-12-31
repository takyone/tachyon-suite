use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::ffi::c_void;
use std::ptr::NonNull;
use std::time::{Duration, Instant};

use block2::RcBlock;
use objc2::rc::{Retained, Weak};
use objc2::runtime::{AnyObject, Sel};
use objc2::{DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::{
    NSAnimationContext, NSApplication, NSApplicationActivationOptions,
    NSApplicationActivationPolicy, NSBezierPath, NSButton, NSColor, NSEvent, NSEventMask,
    NSEventModifierFlags, NSEventType, NSFont, NSImage, NSImageScaling, NSImageView,
    NSLineBreakMode, NSMenu, NSMenuItem, NSPanel, NSRunningApplication, NSScreen, NSScrollView,
    NSTextAlignment, NSTextField, NSTrackingArea, NSTrackingAreaOptions, NSView,
    NSWindowCollectionBehavior, NSWindowStyleMask, NSWorkspace,
};
use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use objc2_foundation::{
    NSData, NSDistributedNotificationCenter, NSNotification, NSObject, NSObjectProtocol, NSString,
    NSTimer, NSURL,
};
use objc2_quartz_core::{CAMediaTimingFunction, CATransaction};
use tachyon_core::ipc_contract::{
    LEGACY_MIXER_STATE_CHANGED_NOTIF, MIXER_STATE_CHANGED_NOTIF,
};
use tachyon_core::process_names::is_tachyon_or_legacy_bundle_id;
use tachyon_core::tcc::{self, PrivacyPane};
use tachyon_i18n::{
    self, CommonMsg, LanguagePref, ResolvedLang, SUITE_LANGUAGE_CHANGED_NOTIF,
};
use tachyon_ui::{KeyablePanel, TachyonVolumeSlider, make_label, tokens};

use crate::i18n::{
    NotchMsg, format_awake_app_desc, format_awake_ended_event, format_awake_header_on_tooltip,
    format_awake_remaining_desc, format_header_tab_all, format_header_tab_media_count,
    format_header_tab_paused, format_header_tab_shelf, format_list_paused_subtitle,
    format_low_battery_badge, format_low_battery_paused_event, format_trigger_apps_count,
};
use crate::media::{self, MediaSource, NowPlayingState, TransportAction, TransportTarget};
use crate::notch_view::NotchSurfaceView;
use crate::power::{self, CaffeinateDuration, CaffeinateManager};
use crate::shelf::{self, ShelfFileTile, ShelfStore};
use crate::timer::{
    self, CompactStatus, FocusTimerEngine, PomodoroPhase, PomodoroPreset, TimerRunState,
    TimerSubTab,
};
use crate::visualizer::AudioVisualizerView;
use crate::volume::{VolumeBridge, VolumePref, make_notch_volume_slider, sync_volume_slider};

#[link(name = "System", kind = "dylib")]
unsafe extern "C" {
    static _dispatch_main_q: c_void;
    fn dispatch_async_f(
        queue: *const c_void,
        context: *mut c_void,
        work: extern "C" fn(*mut c_void),
    );
}

struct SendWeakObj(Weak<NSObject>);
unsafe impl Send for SendWeakObj {}

struct MediaPollDelivery {
    controller: SendWeakObj,
    states: Vec<NowPlayingState>,
    dead_bundle_ids: Vec<String>,
}

extern "C" fn apply_media_poll_on_main(ctx: *mut c_void) {
    if ctx.is_null() {
        return;
    }
    let delivery = unsafe { Box::from_raw(ctx as *mut MediaPollDelivery) };
    let Some(obj) = delivery.controller.0.load() else {
        return;
    };
    let ctrl: &TachyonNotchController =
        unsafe { &*(Retained::as_ptr(&obj) as *const TachyonNotchController) };
    ctrl.apply_polled_media_states(delivery.states, delivery.dead_bundle_ids);
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum NotchTab {
    Media,
    Timer,
    Shelf,
}

impl NotchTab {
    fn next(self) -> Self {
        match self {
            Self::Media => Self::Timer,
            Self::Timer => Self::Shelf,
            Self::Shelf => Self::Media,
        }
    }

    fn prev(self) -> Self {
        match self {
            Self::Media => Self::Shelf,
            Self::Timer => Self::Media,
            Self::Shelf => Self::Timer,
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct HardwareNotchGeom {
    screen_top_y: f64,
    center_x: f64,
    width: f64,
    height: f64,
}

const EXPANDED_W: f64 = 468.0;
const EXPANDED_H: f64 = 208.0;
const COMPACT_WING_EACH: f64 = 34.0;
const EAR_CLOSED: f64 = 9.0;
const EAR_EXPANDED: f64 = 13.0;
const SHELF_AIRDROP_SPLIT_X: f64 = 318.0;
const LIST_CARD_H: f64 = 58.0;
const LIST_CARD_GAP: f64 = 8.0;

// === Minimal sleek dark-glass hover button ===
pub struct NotchBtnIvars {
    hovered: Cell<bool>,
    selected: Cell<bool>,
    subtle_bg: Cell<bool>,
    accent_rgb: Cell<Option<(f64, f64, f64)>>,
    app_key: RefCell<String>,
}

define_class!(
    #[unsafe(super(NSButton))]
    #[thread_kind = MainThreadOnly]
    #[ivars = NotchBtnIvars]
    pub struct NotchHoverButton;

    unsafe impl NSObjectProtocol for NotchHoverButton {}

    impl NotchHoverButton {
        #[unsafe(method(acceptsFirstMouse:))]
        fn accepts_first_mouse(&self, _event: Option<&NSEvent>) -> bool {
            self.isEnabled()
        }

        #[unsafe(method(mouseEntered:))]
        fn mouse_entered(&self, _event: &NSEvent) {
            if !self.isEnabled() {
                self.ivars().hovered.set(false);
                self.refresh();
                return;
            }
            self.ivars().hovered.set(true);
            self.refresh();
        }

        #[unsafe(method(mouseExited:))]
        fn mouse_exited(&self, _event: &NSEvent) {
            self.ivars().hovered.set(false);
            self.refresh();
        }

        #[unsafe(method(setEnabled:))]
        fn set_enabled(&self, enabled: bool) {
            let _: () = unsafe { msg_send![super(self), setEnabled: enabled] };
            if !enabled {
                self.ivars().hovered.set(false);
            }
            self.refresh();
        }
    }
);

impl NotchHoverButton {
    fn new(mtm: MainThreadMarker, frame: CGRect, radius: f64) -> Retained<Self> {
        let this = mtm.alloc::<Self>().set_ivars(NotchBtnIvars {
            hovered: Cell::new(false),
            selected: Cell::new(false),
            subtle_bg: Cell::new(false),
            accent_rgb: Cell::new(None),
            app_key: RefCell::new(String::new()),
        });
        let btn: Retained<Self> = unsafe { msg_send![super(this), initWithFrame: frame] };
        btn.setBordered(false);
        btn.setWantsLayer(true);
        btn.setImageScaling(NSImageScaling::ScaleProportionallyDown);
        if let Some(l) = btn.layer() {
            l.setCornerRadius(radius);
            l.setMasksToBounds(true);
        }
        let opts = NSTrackingAreaOptions::MouseEnteredAndExited
            | NSTrackingAreaOptions::ActiveAlways
            | NSTrackingAreaOptions::InVisibleRect;
        let area = unsafe {
            NSTrackingArea::initWithRect_options_owner_userInfo(
                mtm.alloc(),
                btn.bounds(),
                opts,
                Some(&btn),
                None,
            )
        };
        btn.addTrackingArea(&area);
        btn
    }

    fn set_selected(&self, sel: bool) {
        self.ivars().selected.set(sel);
        self.refresh();
    }

    fn set_accent_rgb(&self, rgb: Option<(f64, f64, f64)>) {
        self.ivars().accent_rgb.set(rgb);
        self.refresh();
    }

    fn set_subtle_bg(&self, on: bool) {
        self.ivars().subtle_bg.set(on);
        self.refresh();
    }

    fn set_app_key(&self, key: &str) {
        *self.ivars().app_key.borrow_mut() = key.to_string();
    }

    fn app_key(&self) -> String {
        self.ivars().app_key.borrow().clone()
    }

    fn refresh(&self) {
        if let Some(l) = self.layer() {
            CATransaction::begin();
            CATransaction::setDisableActions(true);
            if !self.isEnabled() {
                // Unmistakably dimmed disabled pill: ignore hover highlight and render recessed border.
                let bg = NSColor::colorWithCalibratedWhite_alpha(1.0, 0.025).CGColor();
                l.setBackgroundColor(Some(&bg));
                let border = NSColor::colorWithCalibratedWhite_alpha(1.0, 0.07).CGColor();
                l.setBorderWidth(0.6);
                l.setBorderColor(Some(&border));
                CATransaction::commit();
                return;
            }
            let sel = self.ivars().selected.get();
            let hov = self.ivars().hovered.get();
            if let Some((r, g, b)) = self.ivars().accent_rgb.get() {
                let alpha = if sel {
                    if hov { 0.34 } else { 0.24 }
                } else if hov {
                    0.16
                } else {
                    0.10
                };
                let bg = NSColor::colorWithSRGBRed_green_blue_alpha(r, g, b, alpha).CGColor();
                l.setBackgroundColor(Some(&bg));
                if sel {
                    let border =
                        NSColor::colorWithSRGBRed_green_blue_alpha(r, g, b, 0.52).CGColor();
                    l.setBorderWidth(0.8);
                    l.setBorderColor(Some(&border));
                } else {
                    l.setBorderWidth(0.0);
                    l.setBorderColor(None);
                }
            } else {
                l.setBorderWidth(0.0);
                l.setBorderColor(None);
                let alpha = if sel {
                    0.18
                } else if hov {
                    0.11
                } else if self.ivars().subtle_bg.get() {
                    0.06
                } else {
                    0.0
                };
                if alpha > 0.0 {
                    let bg = NSColor::colorWithCalibratedWhite_alpha(1.0, alpha).CGColor();
                    l.setBackgroundColor(Some(&bg));
                } else {
                    l.setBackgroundColor(None);
                }
            }
            CATransaction::commit();
        }
    }
}

// === Clickable dark-glass source card in Multi-Source List View ===
pub struct SourceCardIvars {
    hovered: Cell<bool>,
    bundle_id: RefCell<String>,
    target: RefCell<Option<Weak<NSObject>>>,
    action: Cell<Option<Sel>>,
}

define_class!(
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[ivars = SourceCardIvars]
    pub struct SourceListCardView;

    unsafe impl NSObjectProtocol for SourceListCardView {}

    impl SourceListCardView {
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

        #[unsafe(method(mouseDown:))]
        fn mouse_down(&self, _event: &NSEvent) {
            let target = self
                .ivars()
                .target
                .borrow()
                .as_ref()
                .and_then(|w| w.load());
            if let (Some(target), Some(action)) = (target, self.ivars().action.get()) {
                unsafe {
                    let _: () = msg_send![&*target, performSelector: action, withObject: self];
                }
            }
        }

        #[unsafe(method(drawRect:))]
        fn draw_rect(&self, _dirty: CGRect) {
            let b = self.bounds();
            let rect = CGRect::new(
                CGPoint::new(0.5, 0.5),
                CGSize::new(b.size.width - 1.0, b.size.height - 1.0),
            );
            let path = NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(rect, 13.0, 13.0);
            let hovered = self.ivars().hovered.get();
            NSColor::colorWithCalibratedWhite_alpha(1.0, if hovered { 0.11 } else { 0.06 })
                .setFill();
            path.fill();
            NSColor::colorWithCalibratedWhite_alpha(1.0, if hovered { 0.18 } else { 0.10 })
                .setStroke();
            path.setLineWidth(0.7);
            path.stroke();
        }
    }
);

impl SourceListCardView {
    fn new(
        mtm: MainThreadMarker,
        frame: CGRect,
        bundle_id: &str,
        target: &NSObject,
        action: Sel,
    ) -> Retained<Self> {
        let this = mtm.alloc::<Self>().set_ivars(SourceCardIvars {
            hovered: Cell::new(false),
            bundle_id: RefCell::new(bundle_id.to_string()),
            target: RefCell::new(Some(Weak::new(target))),
            action: Cell::new(Some(action)),
        });
        let view: Retained<Self> = unsafe { msg_send![super(this), initWithFrame: frame] };
        let opts = NSTrackingAreaOptions::MouseEnteredAndExited
            | NSTrackingAreaOptions::ActiveAlways
            | NSTrackingAreaOptions::InVisibleRect;
        let area = unsafe {
            NSTrackingArea::initWithRect_options_owner_userInfo(
                mtm.alloc(),
                view.bounds(),
                opts,
                Some(&view),
                None,
            )
        };
        view.addTrackingArea(&area);
        view
    }

    fn bundle_id(&self) -> String {
        self.ivars().bundle_id.borrow().clone()
    }
}

// === Interactive thin progress/scrub bar ===
pub struct ScrubBarIvars {
    progress: Cell<f64>,
    accent: Cell<(f64, f64, f64)>,
    controller: RefCell<Option<Weak<NSObject>>>,
    last_ratio: Cell<f64>,
}

define_class!(
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[ivars = ScrubBarIvars]
    pub struct ProgressScrubView;

    unsafe impl NSObjectProtocol for ProgressScrubView {}

    impl ProgressScrubView {
        #[unsafe(method(acceptsFirstMouse:))]
        fn accepts_first_mouse(&self, _event: Option<&NSEvent>) -> bool {
            true
        }

        #[unsafe(method(drawRect:))]
        fn draw_rect(&self, _dirty: CGRect) {
            let b = self.bounds();
            let track_h = 4.0;
            let y = (b.size.height - track_h) / 2.0;
            let track_rect = CGRect::new(CGPoint::new(0.0, y), CGSize::new(b.size.width, track_h));
            let track = NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(
                track_rect, 2.0, 2.0,
            );
            NSColor::colorWithCalibratedWhite_alpha(1.0, 0.16).setFill();
            track.fill();

            let ratio = self.ivars().progress.get().clamp(0.0, 1.0);
            let fw = b.size.width * ratio;
            if fw > 1.0 {
                let (r, g, bl) = self.ivars().accent.get();
                let fill_rect = CGRect::new(CGPoint::new(0.0, y), CGSize::new(fw, track_h));
                let fill = NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(
                    fill_rect, 2.0, 2.0,
                );
                NSColor::colorWithSRGBRed_green_blue_alpha(
                    0.55 + r * 0.45,
                    0.55 + g * 0.45,
                    0.55 + bl * 0.45,
                    0.95,
                )
                .setFill();
                fill.fill();
            }
        }

        #[unsafe(method(mouseDown:))]
        fn mouse_down(&self, event: &NSEvent) {
            let pt = self.convertPoint_fromView(event.locationInWindow(), None);
            let ratio = (pt.x / self.bounds().size.width.max(1.0)).clamp(0.0, 1.0);
            self.ivars().progress.set(ratio);
            self.ivars().last_ratio.set(ratio);
            self.setNeedsDisplay(true);
            if let Some(ctrl) = self.ivars().controller.borrow().as_ref().and_then(|w| w.load()) {
                unsafe {
                    let _: () = msg_send![&*ctrl, onScrubBarSeek: self];
                }
            }
        }
    }
);

impl ProgressScrubView {
    fn new(mtm: MainThreadMarker, frame: CGRect, controller: &NSObject) -> Retained<Self> {
        let this = mtm.alloc::<Self>().set_ivars(ScrubBarIvars {
            progress: Cell::new(0.0),
            accent: Cell::new((0.36, 0.88, 0.82)),
            controller: RefCell::new(Some(Weak::new(controller))),
            last_ratio: Cell::new(0.0),
        });
        unsafe { msg_send![super(this), initWithFrame: frame] }
    }

    fn set_progress(&self, ratio: f64, accent: (f64, f64, f64)) {
        self.ivars().progress.set(ratio.clamp(0.0, 1.0));
        self.ivars().accent.set(accent);
        self.setNeedsDisplay(true);
    }

    fn last_ratio(&self) -> f64 {
        self.ivars().last_ratio.get()
    }
}

struct ListRowVolumeWidgets {
    bundle_id: String,
    play_btn: Retained<NotchHoverButton>,
    mute_btn: Retained<NotchHoverButton>,
    slider: Retained<TachyonVolumeSlider>,
    pct_lbl: Retained<NSTextField>,
}

/// Unified slot in the Notch media list.
/// Preserves exact card order across Pause / Resume / polls, keeps Notch-paused apps
/// indefinitely (until resumed, dismissed via `×`, or quit), and guards CoreAudio's
/// startup/drain lag via `pending_transition` so cards never flicker or vanish!
#[derive(Debug, Clone)]
struct SourceEntry {
    state: NowPlayingState,
    pinned_by_notch: bool,
    pending_transition: Option<(bool, Instant)>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ListRenderSig {
    needs_ax_banner: bool,
    items: Vec<(String, String, String, String, bool)>,
}

pub struct NotchControllerIvars {
    panel: Retained<KeyablePanel>,
    surface: RefCell<Option<Retained<NotchSurfaceView>>>,

    // Compact closed-state widgets
    compact_art: RefCell<Option<Retained<NSImageView>>>,
    compact_viz: RefCell<Option<Retained<AudioVisualizerView>>>,
    compact_shelf_dot: RefCell<Option<Retained<NSTextField>>>,
    compact_mode_icon: RefCell<Option<Retained<NSImageView>>>,
    compact_time_lbl: RefCell<Option<Retained<NSTextField>>>,
    compact_caff_dot: RefCell<Option<Retained<NSImageView>>>,

    // Expanded header & footer hint
    expanded_root: RefCell<Option<Retained<NSView>>>,
    expanded_key_hint_lbl: RefCell<Option<Retained<NSTextField>>>,
    tab_media_btn: RefCell<Option<Retained<NotchHoverButton>>>,
    tab_timer_btn: RefCell<Option<Retained<NotchHoverButton>>>,
    tab_shelf_btn: RefCell<Option<Retained<NotchHoverButton>>>,
    caffeinate_btn: RefCell<Option<Retained<NotchHoverButton>>>,
    pin_btn: RefCell<Option<Retained<NotchHoverButton>>>,
    menu_btn: RefCell<Option<Retained<NotchHoverButton>>>,

    // Media tab containers (List View vs Detail Pane)
    media_container: RefCell<Option<Retained<NSView>>>,
    list_scroll: RefCell<Option<Retained<NSScrollView>>>,
    list_doc_view: RefCell<Option<Retained<NSView>>>,
    list_row_widgets: RefCell<Vec<ListRowVolumeWidgets>>,
    detail_container: RefCell<Option<Retained<NSView>>>,

    // Detail pane widgets
    art_btn: RefCell<Option<Retained<NotchHoverButton>>>,
    art_view: RefCell<Option<Retained<NSImageView>>>,
    detail_app_lbl: RefCell<Option<Retained<NSTextField>>>,
    title_lbl: RefCell<Option<Retained<NSTextField>>>,
    subtitle_lbl: RefCell<Option<Retained<NSTextField>>>,
    ax_hint_btn: RefCell<Option<Retained<NotchHoverButton>>>,
    scrub_bar: RefCell<Option<Retained<ProgressScrubView>>>,
    elapsed_lbl: RefCell<Option<Retained<NSTextField>>>,
    duration_lbl: RefCell<Option<Retained<NSTextField>>>,
    play_btn: RefCell<Option<Retained<NotchHoverButton>>>,
    expanded_viz: RefCell<Option<Retained<AudioVisualizerView>>>,
    detail_dismiss_btn: RefCell<Option<Retained<NotchHoverButton>>>,
    detail_mute_btn: RefCell<Option<Retained<NotchHoverButton>>>,
    detail_vol_slider: RefCell<Option<Retained<TachyonVolumeSlider>>>,
    detail_vol_lbl: RefCell<Option<Retained<NSTextField>>>,

    // Shelf tab views
    shelf_container: RefCell<Option<Retained<NSView>>>,
    shelf_drop_box: RefCell<Option<Retained<NSView>>>,
    shelf_empty_lbl: RefCell<Option<Retained<NSTextField>>>,
    airdrop_box: RefCell<Option<Retained<NSView>>>,
    airdrop_btn: RefCell<Option<Retained<NotchHoverButton>>>,

    // Timer / Pomodoro / Awake tab views
    timer_container: RefCell<Option<Retained<NSView>>>,
    sub_timer_btn: RefCell<Option<Retained<NotchHoverButton>>>,
    sub_pomo_btn: RefCell<Option<Retained<NotchHoverButton>>>,
    sub_awake_btn: RefCell<Option<Retained<NotchHoverButton>>>,
    timer_status_badge: RefCell<Option<Retained<NSTextField>>>,
    timer_subpane: RefCell<Option<Retained<NSView>>>,
    timer_clock_lbl: RefCell<Option<Retained<NSTextField>>>,
    timer_prog_fill: RefCell<Option<Retained<NSView>>>,
    timer_start_btn: RefCell<Option<Retained<NotchHoverButton>>>,
    timer_reset_btn: RefCell<Option<Retained<NotchHoverButton>>>,
    timer_preset_btns: RefCell<Vec<(u32, Retained<NotchHoverButton>)>>,
    pomo_subpane: RefCell<Option<Retained<NSView>>>,
    pomo_clock_lbl: RefCell<Option<Retained<NSTextField>>>,
    pomo_prog_fill: RefCell<Option<Retained<NSView>>>,
    pomo_phase_lbl: RefCell<Option<Retained<NSTextField>>>,
    pomo_start_btn: RefCell<Option<Retained<NotchHoverButton>>>,
    pomo_skip_btn: RefCell<Option<Retained<NotchHoverButton>>>,
    pomo_reset_btn: RefCell<Option<Retained<NotchHoverButton>>>,
    pomo_preset_25_btn: RefCell<Option<Retained<NotchHoverButton>>>,
    pomo_preset_50_btn: RefCell<Option<Retained<NotchHoverButton>>>,
    pomo_awake_chip_btn: RefCell<Option<Retained<NotchHoverButton>>>,
    awake_subpane: RefCell<Option<Retained<NSView>>>,
    awake_toggle_btn: RefCell<Option<Retained<NotchHoverButton>>>,
    awake_dur_btns: RefCell<Vec<(CaffeinateDuration, Retained<NotchHoverButton>)>>,
    sleep_disp_btn: RefCell<Option<Retained<NotchHoverButton>>>,
    opt_allow_display_btn: RefCell<Option<Retained<NotchHoverButton>>>,
    opt_lid_ac_btn: RefCell<Option<Retained<NotchHoverButton>>>,
    opt_low_batt_btn: RefCell<Option<Retained<NotchHoverButton>>>,
    opt_disk_btn: RefCell<Option<Retained<NotchHoverButton>>>,
    opt_pomo_awake_btn: RefCell<Option<Retained<NotchHoverButton>>>,
    opt_app_trigger_btn: RefCell<Option<Retained<NotchHoverButton>>>,
    trigger_menu_apps: RefCell<Vec<(String, String)>>,

    // State
    geom: Cell<HardwareNotchGeom>,
    expanded: Cell<bool>,
    pinned: Cell<bool>,
    active_tab: Cell<NotchTab>,
    timer_sub_tab: Cell<TimerSubTab>,
    timer_engine: RefCell<FocusTimerEngine>,
    caffeinate: RefCell<CaffeinateManager>,
    timer_notice: RefCell<Option<(String, Instant)>>,
    battery_check_tick: Cell<u32>,
    last_compact_wing_w: Cell<f64>,
    prev_frontmost_pid: Cell<i32>,
    sleep_disp_wait_ticks: Cell<u8>,
    sleep_disp_timer: RefCell<Option<Retained<NSTimer>>>,
    /// Unified, stable-ordered list of playing & Notch-paused media sources.
    sources: RefCell<Vec<SourceEntry>>,
    /// Per-app transport click debounce so accidental double taps don't double-toggle.
    last_transport_at: RefCell<HashMap<String, Instant>>,
    /// Cached render signature of List View cards so 2.5s polls never tear down cards mid-click!
    last_list_sig: RefCell<Option<ListRenderSig>>,
    /// Held last track when no sources remain (for empty/paused single-app fallback).
    last_track: RefCell<NowPlayingState>,
    /// When `Some(bundle_id)`, Detail Pane is pinned to that source (with `‹ All (N)` back button).
    detail_bundle_id: RefCell<Option<String>>,
    /// Decoded artwork images keyed by `artwork_key`.
    artwork_cache: RefCell<HashMap<String, Retained<NSImage>>>,
    /// Accent color keyed by `artwork_key`.
    accent_cache: RefCell<HashMap<String, (f64, f64, f64)>>,
    /// Per-app volume bridge synchronized with TachyonMixer.
    volume_bridge: RefCell<VolumeBridge>,
    shelf_store: RefCell<ShelfStore>,
    media_poll_in_flight: Cell<bool>,
    poll_again_after_flight: Cell<bool>,
    closed_browser_tick: Cell<u32>,

    // Timers & monitors
    hover_open_timer: RefCell<Option<Retained<NSTimer>>>,
    hover_close_timer: RefCell<Option<Retained<NSTimer>>>,
    media_poll_timer: RefCell<Option<Retained<NSTimer>>>,
    global_click_monitor: RefCell<Option<Retained<AnyObject>>>,
    local_key_monitor: RefCell<Option<Retained<AnyObject>>>,
}

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = NotchControllerIvars]
    pub struct TachyonNotchController;

    unsafe impl NSObjectProtocol for TachyonNotchController {}

    impl TachyonNotchController {
        // === Hover / Click / Drag on Notch Surface ===
        #[unsafe(method(onNotchMouseEntered:))]
        fn on_notch_mouse_entered(&self, _sender: Option<&NSObject>) {
            self.cancel_close_timer();
            if self.ivars().expanded.get() {
                return;
            }
            self.cancel_open_timer();
            let t = unsafe {
                NSTimer::scheduledTimerWithTimeInterval_target_selector_userInfo_repeats(
                    0.24,
                    self,
                    sel!(onHoverOpenTimerFired:),
                    None,
                    false,
                )
            };
            *self.ivars().hover_open_timer.borrow_mut() = Some(t);
        }

        #[unsafe(method(onNotchMouseExited:))]
        fn on_notch_mouse_exited(&self, _sender: Option<&NSObject>) {
            self.cancel_open_timer();
            if !self.ivars().expanded.get() || self.ivars().pinned.get() {
                return;
            }
            if self.any_volume_slider_dragging() {
                return;
            }
            if self
                .ivars()
                .surface
                .borrow()
                .as_ref()
                .is_some_and(|s| s.is_drag_hovered())
            {
                return;
            }
            self.schedule_close_timer(0.32);
        }

        #[unsafe(method(onHoverOpenTimerFired:))]
        fn on_hover_open_timer_fired(&self, _timer: Option<&NSTimer>) {
            let mtm = MainThreadMarker::from(self);
            self.ivars().hover_open_timer.borrow_mut().take();
            let mouse = NSEvent::mouseLocation();
            let frame = self.ivars().panel.frame();
            if !point_in_rect(mouse, frame) {
                return;
            }
            self.set_expanded(mtm, true, true);
        }

        #[unsafe(method(onHoverCloseTimerFired:))]
        fn on_hover_close_timer_fired(&self, _timer: Option<&NSTimer>) {
            let mtm = MainThreadMarker::from(self);
            self.ivars().hover_close_timer.borrow_mut().take();
            if self.ivars().pinned.get() || self.any_volume_slider_dragging() {
                return;
            }
            let mouse = NSEvent::mouseLocation();
            let frame = self.ivars().panel.frame();
            if point_in_rect(mouse, frame) {
                return;
            }
            self.set_expanded(mtm, false, true);
        }

        #[unsafe(method(onNotchClicked:))]
        fn on_notch_clicked(&self, _sender: Option<&NSObject>) {
            let mtm = MainThreadMarker::from(self);
            if !self.ivars().expanded.get() {
                self.set_expanded(mtm, true, true);
            }
        }

        #[unsafe(method(onNotchContextMenu:))]
        fn on_notch_context_menu(&self, _sender: Option<&NSObject>) {
            let mtm = MainThreadMarker::from(self);
            self.show_options_menu(mtm);
        }

        #[unsafe(method(onNotchDragEntered:))]
        fn on_notch_drag_entered(&self, _sender: Option<&NSObject>) {
            let mtm = MainThreadMarker::from(self);
            self.cancel_close_timer();
            self.cancel_open_timer();
            self.ivars().active_tab.set(NotchTab::Shelf);
            self.set_expanded(mtm, true, true);
            self.update_airdrop_highlight();
        }

        #[unsafe(method(onNotchDragUpdated:))]
        fn on_notch_drag_updated(&self, _sender: Option<&NSObject>) {
            self.update_airdrop_highlight();
        }

        #[unsafe(method(onNotchDragExited:))]
        fn on_notch_drag_exited(&self, _sender: Option<&NSObject>) {
            self.update_airdrop_highlight();
            if !self.ivars().pinned.get() {
                self.schedule_close_timer(0.45);
            }
        }

        #[unsafe(method(onNotchFilesDropped:))]
        fn on_notch_files_dropped(&self, _sender: Option<&NSObject>) {
            let mtm = MainThreadMarker::from(self);
            let (paths, is_airdrop) = self
                .ivars()
                .surface
                .borrow()
                .as_ref()
                .map(|s| s.take_dropped_files())
                .unwrap_or_default();

            self.update_airdrop_highlight();
            if paths.is_empty() {
                return;
            }

            if is_airdrop {
                let _ = shelf::trigger_airdrop(&paths);
            } else {
                self.ivars().shelf_store.borrow_mut().add_paths(&paths);
                self.ivars().active_tab.set(NotchTab::Shelf);
                self.refresh_shelf_ui(mtm);
                self.refresh_compact_ui();
            }
        }

        // === Tab & Header Actions ===
        #[unsafe(method(onTabMediaClicked:))]
        fn on_tab_media_clicked(&self, _sender: Option<&NSObject>) {
            let mtm = MainThreadMarker::from(self);
            // If already on Media tab inside a pinned Detail Pane with another source available,
            // clicking `‹ All` / `‹ Back` clears the pinned detail cleanly!
            let can_go_back = {
                let sources = self.visible_list_sources();
                let pinned = self.ivars().detail_bundle_id.borrow();
                pinned.is_some()
                    && (sources.len() >= 2
                        || sources.iter().any(|s| Some(&s.bundle_id) != pinned.as_ref()))
            };
            if self.ivars().active_tab.get() == NotchTab::Media && can_go_back {
                *self.ivars().detail_bundle_id.borrow_mut() = None;
                self.refresh_media_ui(mtm);
                return;
            }
            self.ivars().active_tab.set(NotchTab::Media);
            self.sync_tab_visibility(mtm);
        }

        #[unsafe(method(onTabTimerClicked:))]
        fn on_tab_timer_clicked(&self, _sender: Option<&NSObject>) {
            let mtm = MainThreadMarker::from(self);
            self.ivars().active_tab.set(NotchTab::Timer);
            self.sync_tab_visibility(mtm);
        }

        #[unsafe(method(onTabShelfClicked:))]
        fn on_tab_shelf_clicked(&self, _sender: Option<&NSObject>) {
            let mtm = MainThreadMarker::from(self);
            self.ivars().active_tab.set(NotchTab::Shelf);
            self.sync_tab_visibility(mtm);
        }

        #[unsafe(method(onCaffeinateHeaderClicked:))]
        fn on_caffeinate_header_clicked(&self, _sender: Option<&NSObject>) {
            let mtm = MainThreadMarker::from(self);
            let now_on = self.ivars().caffeinate.borrow_mut().toggle_manual();
            if now_on && self.ivars().caffeinate.borrow().remaining_secs().is_some() {
                timer::request_notification_permission_if_needed(mtm);
            }
            self.refresh_header_caffeinate_btn();
            self.refresh_timer_ui();
            self.refresh_compact_ui();
            self.sync_closed_frame_if_needed();
        }

        #[unsafe(method(onMenuOpenTimerClicked:))]
        fn on_menu_open_timer_clicked(&self, _sender: Option<&NSObject>) {
            let mtm = MainThreadMarker::from(self);
            self.ivars().active_tab.set(NotchTab::Timer);
            self.set_expanded(mtm, true, true);
        }

        #[unsafe(method(onMenuOpenAwakeClicked:))]
        fn on_menu_open_awake_clicked(&self, _sender: Option<&NSObject>) {
            let mtm = MainThreadMarker::from(self);
            self.ivars().active_tab.set(NotchTab::Timer);
            self.ivars().timer_sub_tab.set(TimerSubTab::Awake);
            self.set_expanded(mtm, true, true);
        }

        // === Timer / Pomodoro / Awake Controls ===
        #[unsafe(method(onTimerSubTabClicked:))]
        fn on_timer_sub_tab_clicked(&self, sender: Option<&NotchHoverButton>) {
            let Some(btn) = sender else { return };
            let next = match btn.app_key().as_str() {
                "pomo" => TimerSubTab::Pomodoro,
                "awake" => TimerSubTab::Awake,
                _ => TimerSubTab::Timer,
            };
            self.ivars().timer_sub_tab.set(next);
            self.refresh_timer_ui();
            self.refresh_key_hint();
        }

        #[unsafe(method(onTimerPresetClicked:))]
        fn on_timer_preset_clicked(&self, sender: Option<&NotchHoverButton>) {
            let Some(btn) = sender else { return };
            if let Ok(mins) = btn.app_key().parse::<u32>() {
                self.ivars().timer_engine.borrow_mut().set_timer_minutes(mins);
                *self.ivars().timer_notice.borrow_mut() = None;
                self.refresh_timer_ui();
                self.refresh_compact_ui();
                self.sync_closed_frame_if_needed();
            }
        }

        #[unsafe(method(onTimerAdjustClicked:))]
        fn on_timer_adjust_clicked(&self, sender: Option<&NotchHoverButton>) {
            let Some(btn) = sender else { return };
            if let Ok(delta) = btn.app_key().parse::<i32>() {
                self.ivars()
                    .timer_engine
                    .borrow_mut()
                    .adjust_timer_minutes(delta);
                self.refresh_timer_ui();
                self.refresh_compact_ui();
                self.sync_closed_frame_if_needed();
            }
        }

        #[unsafe(method(onTimerStartPauseClicked:))]
        fn on_timer_start_pause_clicked(&self, _sender: Option<&NSObject>) {
            let mtm = MainThreadMarker::from(self);
            let started = self
                .ivars()
                .timer_engine
                .borrow_mut()
                .toggle_timer_start_pause();
            if started {
                *self.ivars().timer_notice.borrow_mut() = None;
                timer::request_notification_permission_if_needed(mtm);
            }
            self.refresh_timer_ui();
            self.refresh_compact_ui();
            self.sync_closed_frame_if_needed();
        }

        #[unsafe(method(onTimerResetClicked:))]
        fn on_timer_reset_clicked(&self, _sender: Option<&NSObject>) {
            self.ivars().timer_engine.borrow_mut().reset_timer();
            *self.ivars().timer_notice.borrow_mut() = None;
            self.refresh_timer_ui();
            self.refresh_compact_ui();
            self.sync_closed_frame_if_needed();
        }

        #[unsafe(method(onPomoPresetClicked:))]
        fn on_pomo_preset_clicked(&self, sender: Option<&NotchHoverButton>) {
            let Some(btn) = sender else { return };
            let preset = if btn.app_key() == "50" {
                PomodoroPreset::Deep50_10
            } else {
                PomodoroPreset::Classic25_5
            };
            self.ivars()
                .timer_engine
                .borrow_mut()
                .set_pomodoro_preset(preset);
            self.sync_pomodoro_caffeinate_link();
            self.refresh_timer_ui();
            self.refresh_compact_ui();
            self.sync_closed_frame_if_needed();
        }

        #[unsafe(method(onPomoStartPauseClicked:))]
        fn on_pomo_start_pause_clicked(&self, _sender: Option<&NSObject>) {
            let mtm = MainThreadMarker::from(self);
            let started = self
                .ivars()
                .timer_engine
                .borrow_mut()
                .toggle_pomodoro_start_pause();
            if started {
                *self.ivars().timer_notice.borrow_mut() = None;
                timer::request_notification_permission_if_needed(mtm);
            }
            self.sync_pomodoro_caffeinate_link();
            self.refresh_header_caffeinate_btn();
            self.refresh_timer_ui();
            self.refresh_compact_ui();
            self.sync_closed_frame_if_needed();
        }

        #[unsafe(method(onPomoSkipClicked:))]
        fn on_pomo_skip_clicked(&self, _sender: Option<&NSObject>) {
            self.ivars().timer_engine.borrow_mut().skip_pomodoro_phase();
            self.sync_pomodoro_caffeinate_link();
            self.refresh_header_caffeinate_btn();
            self.refresh_timer_ui();
            self.refresh_compact_ui();
            self.sync_closed_frame_if_needed();
        }

        #[unsafe(method(onPomoResetClicked:))]
        fn on_pomo_reset_clicked(&self, _sender: Option<&NSObject>) {
            self.ivars().timer_engine.borrow_mut().reset_pomodoro();
            *self.ivars().timer_notice.borrow_mut() = None;
            self.sync_pomodoro_caffeinate_link();
            self.refresh_header_caffeinate_btn();
            self.refresh_timer_ui();
            self.refresh_compact_ui();
            self.sync_closed_frame_if_needed();
        }

        #[unsafe(method(onAwakeToggleClicked:))]
        fn on_awake_toggle_clicked(&self, _sender: Option<&NSObject>) {
            let mtm = MainThreadMarker::from(self);
            let now_on = self.ivars().caffeinate.borrow_mut().toggle_manual();
            if now_on && self.ivars().caffeinate.borrow().remaining_secs().is_some() {
                timer::request_notification_permission_if_needed(mtm);
            }
            self.refresh_header_caffeinate_btn();
            self.refresh_timer_ui();
            self.refresh_compact_ui();
            self.sync_closed_frame_if_needed();
        }

        #[unsafe(method(onSleepDisplayNowClicked:))]
        fn on_sleep_display_now_clicked(&self, _sender: Option<&NSObject>) {
            let mtm = MainThreadMarker::from(self);
            let allowed = self
                .ivars()
                .caffeinate
                .borrow_mut()
                .ensure_awake_for_display_sleep();
            if !allowed {
                return;
            }
            self.refresh_header_caffeinate_btn();
            self.refresh_timer_ui();
            self.refresh_compact_ui();
            self.ivars().pinned.set(false);
            self.set_expanded(mtm, false, false);
            self.schedule_display_off_after_idle();
        }

        #[unsafe(method(onSleepDisplayTimerFired:))]
        fn on_sleep_display_timer_fired(&self, _timer: Option<&NSTimer>) {
            if !self.ivars().caffeinate.borrow().can_sleep_display_while_awake() {
                self.cancel_sleep_display_timer();
                return;
            }
            let ticks = self.ivars().sleep_disp_wait_ticks.get().saturating_add(1);
            self.ivars().sleep_disp_wait_ticks.set(ticks);
            let idle_secs = power::seconds_since_last_hid_input();
            if idle_secs >= 0.85 {
                self.cancel_sleep_display_timer();
                power::sleep_display_now();
            } else if ticks >= 27 {
                // User kept actively moving mouse / typing for > 4.0s -> cancel cleanly
                self.cancel_sleep_display_timer();
            }
        }

        #[unsafe(method(onAwakeDurationClicked:))]
        fn on_awake_duration_clicked(&self, sender: Option<&NotchHoverButton>) {
            let mtm = MainThreadMarker::from(self);
            let Some(btn) = sender else { return };
            let dur = match btn.app_key().as_str() {
                "inf" => CaffeinateDuration::Unlimited,
                s => s
                    .parse::<u32>()
                    .map(CaffeinateDuration::Minutes)
                    .unwrap_or(CaffeinateDuration::Unlimited),
            };
            self.ivars().caffeinate.borrow_mut().set_duration(dur, true);
            if dur.total_secs().is_some() {
                timer::request_notification_permission_if_needed(mtm);
            }
            self.refresh_header_caffeinate_btn();
            self.refresh_timer_ui();
            self.refresh_compact_ui();
            self.sync_closed_frame_if_needed();
        }

        #[unsafe(method(onSleepOptClicked:))]
        fn on_sleep_opt_clicked(&self, sender: Option<&NotchHoverButton>) {
            let Some(btn) = sender else { return };
            let key = btn.app_key();
            let allow_disp = {
                let mut caff = self.ivars().caffeinate.borrow_mut();
                let mut pol = caff.policy().clone();
                match key.as_str() {
                    "display" => pol.allow_display_sleep = !pol.allow_display_sleep,
                    "lid" => pol.prevent_lid_close_sleep_ac = !pol.prevent_lid_close_sleep_ac,
                    "low_batt" => pol.stop_on_low_battery = !pol.stop_on_low_battery,
                    "disk" => pol.prevent_disk_sleep = !pol.prevent_disk_sleep,
                    "pomo_awake" => {
                        pol.auto_awake_during_pomodoro = !pol.auto_awake_during_pomodoro
                    }
                    _ => {}
                }
                let allow_disp = pol.allow_display_sleep;
                caff.update_policy(pol, true);
                allow_disp
            };
            if !allow_disp {
                self.cancel_sleep_display_timer();
            }
            self.sync_pomodoro_caffeinate_link();
            self.sync_app_trigger_state();
            self.refresh_header_caffeinate_btn();
            self.refresh_timer_ui();
            self.refresh_compact_ui();
            self.sync_closed_frame_if_needed();
        }

        #[unsafe(method(onAppTriggerMenuClicked:))]
        fn on_app_trigger_menu_clicked(&self, _sender: Option<&NSObject>) {
            let mtm = MainThreadMarker::from(self);
            self.show_app_trigger_menu(mtm);
        }

        #[unsafe(method(onToggleTriggerAppItem:))]
        fn on_toggle_trigger_app_item(&self, sender: Option<&NSMenuItem>) {
            let Some(item) = sender else { return };
            let idx = item.tag();
            if idx < 0 {
                return;
            }
            let target = self.ivars().trigger_menu_apps.borrow().get(idx as usize).cloned();
            if let Some((bid, name)) = target {
                self.ivars()
                    .caffeinate
                    .borrow_mut()
                    .toggle_trigger_app(&bid, &name, true);
                self.sync_app_trigger_state();
                self.refresh_header_caffeinate_btn();
                self.refresh_timer_ui();
                self.refresh_compact_ui();
                self.sync_closed_frame_if_needed();
            }
        }

        #[unsafe(method(onClearTriggerApps:))]
        fn on_clear_trigger_apps(&self, _sender: Option<&NSObject>) {
            self.ivars().caffeinate.borrow_mut().clear_trigger_apps(true);
            self.refresh_header_caffeinate_btn();
            self.refresh_timer_ui();
            self.refresh_compact_ui();
            self.sync_closed_frame_if_needed();
        }

        #[unsafe(method(onWorkspaceAppChanged:))]
        fn on_workspace_app_changed(&self, _note: &NSNotification) {
            if self.sync_app_trigger_state() {
                self.refresh_header_caffeinate_btn();
                if self.ivars().expanded.get() && self.ivars().active_tab.get() == NotchTab::Timer
                {
                    self.refresh_timer_ui();
                }
                self.refresh_compact_ui();
                self.sync_closed_frame_if_needed();
            }
        }

        #[unsafe(method(onOpenNotificationsClicked:))]
        fn on_open_notifications_clicked(&self, _sender: Option<&NSObject>) {
            let mtm = MainThreadMarker::from(self);
            self.set_expanded(mtm, false, true);
            if let Some(url) = NSURL::URLWithString(&NSString::from_str(
                "x-apple.systempreferences:com.apple.Notifications-Settings.extension",
            )) {
                NSWorkspace::sharedWorkspace().openURL(&url);
            }
        }

        #[unsafe(method(onPinToggleClicked:))]
        fn on_pin_toggle_clicked(&self, _sender: Option<&NSObject>) {
            let next = !self.ivars().pinned.get();
            self.ivars().pinned.set(next);
            if let Some(btn) = self.ivars().pin_btn.borrow().as_ref() {
                btn.set_selected(next);
            }
        }

        #[unsafe(method(onOptionsMenuClicked:))]
        fn on_options_menu_clicked(&self, _sender: Option<&NSObject>) {
            let mtm = MainThreadMarker::from(self);
            self.show_options_menu(mtm);
        }

        #[unsafe(method(onSelectSourceCard:))]
        fn on_select_source_card(&self, sender: Option<&SourceListCardView>) {
            let mtm = MainThreadMarker::from(self);
            let Some(card) = sender else { return };
            let bid = card.bundle_id();
            if bid.is_empty() {
                return;
            }
            *self.ivars().detail_bundle_id.borrow_mut() = Some(bid);
            self.refresh_media_ui(mtm);
            self.refresh_compact_ui();
        }

        #[unsafe(method(onArtworkClicked:))]
        fn on_artwork_clicked(&self, _sender: Option<&NSObject>) {
            let np = self.current_detail_state();
            if np.pid > 0 {
                if let Some(app) =
                    NSRunningApplication::runningApplicationWithProcessIdentifier(np.pid)
                {
                    let _ = app.activateWithOptions(
                        NSApplicationActivationOptions::ActivateAllWindows,
                    );
                }
            }
        }

        #[unsafe(method(onOpenAccessibilityClicked:))]
        fn on_open_accessibility_clicked(&self, _sender: Option<&NSObject>) {
            let mtm = MainThreadMarker::from(self);
            self.set_expanded(mtm, false, true);
            if !tcc::is_accessibility_trusted() {
                let _ = tcc::prompt_accessibility();
            }
            let _ = tcc::open_privacy_pane(PrivacyPane::Accessibility);
        }

        #[unsafe(method(onOpenAutomationClicked:))]
        fn on_open_automation_clicked(&self, _sender: Option<&NSObject>) {
            let mtm = MainThreadMarker::from(self);
            self.set_expanded(mtm, false, true);
            let _ = tcc::open_privacy_pane(PrivacyPane::Automation);
        }

        #[unsafe(method(onLanguagePrefSelected:))]
        fn on_language_pref_selected(&self, sender: Option<&NSMenuItem>) {
            let mtm = MainThreadMarker::from(self);
            let Some(item) = sender else { return };
            let pref = match item.tag() {
                1 => LanguagePref::En,
                2 => LanguagePref::Ja,
                _ => LanguagePref::System,
            };
            if tachyon_i18n::set_and_save_pref(pref).is_err() {
                let _ = tachyon_i18n::set_current_pref(pref);
                tachyon_i18n::broadcast_language_changed(pref);
            }
            self.refresh_localized_ui(mtm);
        }

        #[unsafe(method(onSuiteLanguageChangedNotification:))]
        fn on_suite_language_changed_notification(&self, _note: &NSNotification) {
            let mtm = MainThreadMarker::from(self);
            let _ = tachyon_i18n::init_from_disk();
            self.refresh_localized_ui(mtm);
        }

        // === Per-App Volume Actions (synchronized with TachyonMixer) ===
        #[unsafe(method(onVolumeSliderChanged:))]
        fn on_volume_slider_changed(&self, sender: Option<&TachyonVolumeSlider>) {
            let Some(slider) = sender else { return };
            let key = slider.tag_str();
            if key.is_empty() {
                return;
            }
            let vol = slider.value() as f32;
            let is_final = slider.is_final();
            let prev = self.ivars().volume_bridge.borrow().get(&key);
            let muted = if prev.muted && vol > 0.01 {
                false
            } else {
                prev.muted
            };
            let pref = VolumePref::clamped(vol, muted);
            self.ivars()
                .volume_bridge
                .borrow_mut()
                .set_volume(&key, pref, is_final);
            self.sync_volume_widgets_for_key(&key, pref);
        }

        #[unsafe(method(onVolumeMuteClicked:))]
        fn on_volume_mute_clicked(&self, sender: Option<&NotchHoverButton>) {
            let Some(btn) = sender else { return };
            let key = btn.app_key();
            if key.is_empty() {
                return;
            }
            let prev = self.ivars().volume_bridge.borrow().get(&key);
            let pref = VolumePref::clamped(prev.volume, !prev.muted);
            self.ivars()
                .volume_bridge
                .borrow_mut()
                .set_volume(&key, pref, true);
            self.sync_volume_widgets_for_key(&key, pref);
        }

        #[unsafe(method(onMixerStateChangedNotification:))]
        fn on_mixer_state_changed_notification(&self, note: &NSNotification) {
            let changed = self
                .ivars()
                .volume_bridge
                .borrow_mut()
                .apply_mixer_notification(note);
            if changed {
                self.sync_all_volume_widgets();
            }
        }

        // === List View Per-Row Playback Controls (Prev / Play-Pause / Next) ===
        #[unsafe(method(onListPrevClicked:))]
        fn on_list_prev_clicked(&self, sender: Option<&NotchHoverButton>) {
            let Some(btn) = sender else { return };
            let bid = btn.app_key();
            if let Some(target) = self.transport_target_for_bundle(&bid) {
                media::send_transport(target, TransportAction::Previous);
                self.schedule_post_transport_poll();
            }
        }

        #[unsafe(method(onListPlayPauseClicked:))]
        fn on_list_play_pause_clicked(&self, sender: Option<&NotchHoverButton>) {
            let mtm = MainThreadMarker::from(self);
            let Some(btn) = sender else { return };
            let bid = btn.app_key();
            self.toggle_play_pause_for_bundle(mtm, &bid);
        }

        #[unsafe(method(onListNextClicked:))]
        fn on_list_next_clicked(&self, sender: Option<&NotchHoverButton>) {
            let Some(btn) = sender else { return };
            let bid = btn.app_key();
            if let Some(target) = self.transport_target_for_bundle(&bid) {
                media::send_transport(target, TransportAction::Next);
                self.schedule_post_transport_poll();
            }
        }

        #[unsafe(method(onDismissPausedCard:))]
        fn on_dismiss_paused_card(&self, sender: Option<&NotchHoverButton>) {
            let mtm = MainThreadMarker::from(self);
            let Some(btn) = sender else { return };
            let bid = btn.app_key();
            let mut dismissed_browsers = Vec::new();
            self.ivars().sources.borrow_mut().retain(|e| {
                let keep = e.state.bundle_id != bid;
                if !keep && matches!(e.state.source, MediaSource::Safari | MediaSource::Chrome) {
                    dismissed_browsers.push(e.state.source);
                }
                keep
            });
            for src in dismissed_browsers {
                media::clear_recent_browser_yt_cache(src);
            }
            {
                let mut pinned = self.ivars().detail_bundle_id.borrow_mut();
                if pinned.as_deref() == Some(bid.as_str()) {
                    *pinned = None;
                }
            }
            self.sync_last_track_and_detail_pin();
            self.refresh_media_ui(mtm);
            self.refresh_compact_ui();
            self.sync_closed_frame_if_needed();
        }

        // === Media Transport Controls (Detail Pane — strictly per-source!) ===
        #[unsafe(method(onPrevClicked:))]
        fn on_prev_clicked(&self, _sender: Option<&NSObject>) {
            let target = self.current_transport_target();
            media::send_transport(target, TransportAction::Previous);
            self.schedule_post_transport_poll();
        }

        #[unsafe(method(onPlayPauseClicked:))]
        fn on_play_pause_clicked(&self, _sender: Option<&NSObject>) {
            let mtm = MainThreadMarker::from(self);
            let detail = self.current_detail_state();
            if detail.bundle_id.is_empty() && detail.source == MediaSource::None {
                return;
            }
            self.toggle_play_pause_for_bundle(mtm, &detail.bundle_id);
        }

        #[unsafe(method(onNextClicked:))]
        fn on_next_clicked(&self, _sender: Option<&NSObject>) {
            let target = self.current_transport_target();
            media::send_transport(target, TransportAction::Next);
            self.schedule_post_transport_poll();
        }

        #[unsafe(method(onPostTransportPollFired:))]
        fn on_post_transport_poll_fired(&self, _timer: Option<&NSTimer>) {
            self.trigger_background_media_poll(true);
        }

        #[unsafe(method(onScrubBarSeek:))]
        fn on_scrub_bar_seek(&self, sender: Option<&ProgressScrubView>) {
            let mtm = MainThreadMarker::from(self);
            let Some(bar) = sender else { return };
            let ratio = bar.last_ratio();
            let detail = self.current_detail_state();
            if detail.duration_secs <= 0.1 {
                return;
            }
            let target = detail.duration_secs * ratio;
            {
                for e in self.ivars().sources.borrow_mut().iter_mut() {
                    if e.state.bundle_id == detail.bundle_id {
                        e.state.elapsed_secs = target;
                    }
                }
                let mut lt = self.ivars().last_track.borrow_mut();
                if lt.bundle_id == detail.bundle_id {
                    lt.elapsed_secs = target;
                }
            }
            media::send_seek(detail.source, target);
            self.refresh_media_ui(mtm);
        }

        // === Shelf Actions ===
        #[unsafe(method(onShelfRemoveTile:))]
        fn on_shelf_remove_tile(&self, sender: Option<&ShelfFileTile>) {
            let mtm = MainThreadMarker::from(self);
            let Some(tile) = sender else { return };
            if self.ivars().shelf_store.borrow_mut().remove_at(tile.item_index()) {
                self.refresh_shelf_ui(mtm);
                self.refresh_compact_ui();
                if !self.ivars().expanded.get() {
                    self.apply_panel_frame(false, true);
                }
            }
        }

        #[unsafe(method(onAirDropShelfClicked:))]
        fn on_airdrop_shelf_clicked(&self, _sender: Option<&NSObject>) {
            let paths = self.ivars().shelf_store.borrow().all_existing_paths();
            if !paths.is_empty() {
                let _ = shelf::trigger_airdrop(&paths);
            }
        }

        #[unsafe(method(onClearShelfClicked:))]
        fn on_clear_shelf_clicked(&self, _sender: Option<&NSObject>) {
            let mtm = MainThreadMarker::from(self);
            self.ivars().shelf_store.borrow_mut().clear();
            self.refresh_shelf_ui(mtm);
            self.refresh_compact_ui();
            self.sync_closed_frame_if_needed();
        }

        #[unsafe(method(onCheckForUpdatesClicked:))]
        fn on_check_for_updates_clicked(&self, _sender: Option<&NSObject>) {
            let mtm = MainThreadMarker::from(self);
            tachyon_ui::present_update_check_dialog(
                mtm,
                tachyon_core::paths::TachyonApp::Notch,
                env!("CARGO_PKG_VERSION"),
            );
        }

        #[unsafe(method(onQuitClicked:))]
        fn on_quit_clicked(&self, _sender: Option<&NSObject>) {
            let mtm = MainThreadMarker::from(self);
            NSApplication::sharedApplication(mtm).terminate(None);
        }

        // === Distributed Notifications (Apple Music / Spotify instant push) ===
        #[unsafe(method(onAppleMusicNotification:))]
        fn on_apple_music_notification(&self, note: &NSNotification) {
            if let Some(info) = note.userInfo() {
                if let Some(st) = media::parse_distributed_media_notification(
                    MediaSource::AppleMusic,
                    &info,
                ) {
                    self.ingest_push_media_state(MediaSource::AppleMusic, st);
                }
            }
        }

        #[unsafe(method(onSpotifyNotification:))]
        fn on_spotify_notification(&self, note: &NSNotification) {
            if let Some(info) = note.userInfo() {
                if let Some(st) =
                    media::parse_distributed_media_notification(MediaSource::Spotify, &info)
                {
                    self.ingest_push_media_state(MediaSource::Spotify, st);
                }
            }
        }

        // === Light Background Media & Timer Tick (1.0s when active — 0.0% when silent/idle) ===
        #[unsafe(method(onMediaPollTimer:))]
        fn on_media_poll_timer(&self, _timer: Option<&NSTimer>) {
            let mtm = MainThreadMarker::from(self);
            for e in self.ivars().sources.borrow_mut().iter_mut() {
                if e.state.is_playing && e.state.duration_secs > 1.0 {
                    e.state.elapsed_secs = (e.state.elapsed_secs + 1.0).min(e.state.duration_secs);
                }
            }
            self.tick_timers_and_caffeinate(mtm);
            self.trigger_background_media_poll(false);
        }
    }
);

impl TachyonNotchController {
    pub fn new(mtm: MainThreadMarker) -> Retained<Self> {
        let geom = detect_hardware_notch(mtm);
        let init_rect = closed_rect_for(geom, 0.0);

        let mask = NSWindowStyleMask::Borderless | NSWindowStyleMask::NonactivatingPanel;
        let panel = KeyablePanel::new(mtm, init_rect, mask);
        panel.setLevel(27);
        panel.setOpaque(false);
        panel.setBackgroundColor(Some(&NSColor::clearColor()));
        panel.setHasShadow(false);
        panel.setHidesOnDeactivate(false);
        panel.setMovable(false);
        panel.setCollectionBehavior(
            NSWindowCollectionBehavior::CanJoinAllSpaces
                | NSWindowCollectionBehavior::Stationary
                | NSWindowCollectionBehavior::FullScreenAuxiliary
                | NSWindowCollectionBehavior::IgnoresCycle,
        );

        let shelf_store = ShelfStore::load();
        let volume_bridge = VolumeBridge::load();
        let caffeinate = CaffeinateManager::load();

        let this = mtm.alloc::<Self>().set_ivars(NotchControllerIvars {
            panel,
            surface: RefCell::new(None),
            compact_art: RefCell::new(None),
            compact_viz: RefCell::new(None),
            compact_shelf_dot: RefCell::new(None),
            compact_mode_icon: RefCell::new(None),
            compact_time_lbl: RefCell::new(None),
            compact_caff_dot: RefCell::new(None),
            expanded_root: RefCell::new(None),
            expanded_key_hint_lbl: RefCell::new(None),
            tab_media_btn: RefCell::new(None),
            tab_timer_btn: RefCell::new(None),
            tab_shelf_btn: RefCell::new(None),
            caffeinate_btn: RefCell::new(None),
            pin_btn: RefCell::new(None),
            menu_btn: RefCell::new(None),
            media_container: RefCell::new(None),
            list_scroll: RefCell::new(None),
            list_doc_view: RefCell::new(None),
            list_row_widgets: RefCell::new(Vec::new()),
            detail_container: RefCell::new(None),
            art_btn: RefCell::new(None),
            art_view: RefCell::new(None),
            detail_app_lbl: RefCell::new(None),
            title_lbl: RefCell::new(None),
            subtitle_lbl: RefCell::new(None),
            ax_hint_btn: RefCell::new(None),
            scrub_bar: RefCell::new(None),
            elapsed_lbl: RefCell::new(None),
            duration_lbl: RefCell::new(None),
            play_btn: RefCell::new(None),
            expanded_viz: RefCell::new(None),
            detail_dismiss_btn: RefCell::new(None),
            detail_mute_btn: RefCell::new(None),
            detail_vol_slider: RefCell::new(None),
            detail_vol_lbl: RefCell::new(None),
            shelf_container: RefCell::new(None),
            shelf_drop_box: RefCell::new(None),
            shelf_empty_lbl: RefCell::new(None),
            airdrop_box: RefCell::new(None),
            airdrop_btn: RefCell::new(None),
            timer_container: RefCell::new(None),
            sub_timer_btn: RefCell::new(None),
            sub_pomo_btn: RefCell::new(None),
            sub_awake_btn: RefCell::new(None),
            timer_status_badge: RefCell::new(None),
            timer_subpane: RefCell::new(None),
            timer_clock_lbl: RefCell::new(None),
            timer_prog_fill: RefCell::new(None),
            timer_start_btn: RefCell::new(None),
            timer_reset_btn: RefCell::new(None),
            timer_preset_btns: RefCell::new(Vec::new()),
            pomo_subpane: RefCell::new(None),
            pomo_clock_lbl: RefCell::new(None),
            pomo_prog_fill: RefCell::new(None),
            pomo_phase_lbl: RefCell::new(None),
            pomo_start_btn: RefCell::new(None),
            pomo_skip_btn: RefCell::new(None),
            pomo_reset_btn: RefCell::new(None),
            pomo_preset_25_btn: RefCell::new(None),
            pomo_preset_50_btn: RefCell::new(None),
            pomo_awake_chip_btn: RefCell::new(None),
            awake_subpane: RefCell::new(None),
            awake_toggle_btn: RefCell::new(None),
            awake_dur_btns: RefCell::new(Vec::new()),
            sleep_disp_btn: RefCell::new(None),
            opt_allow_display_btn: RefCell::new(None),
            opt_lid_ac_btn: RefCell::new(None),
            opt_low_batt_btn: RefCell::new(None),
            opt_disk_btn: RefCell::new(None),
            opt_pomo_awake_btn: RefCell::new(None),
            opt_app_trigger_btn: RefCell::new(None),
            trigger_menu_apps: RefCell::new(Vec::new()),
            geom: Cell::new(geom),
            expanded: Cell::new(false),
            pinned: Cell::new(false),
            active_tab: Cell::new(NotchTab::Media),
            timer_sub_tab: Cell::new(TimerSubTab::Pomodoro),
            timer_engine: RefCell::new(FocusTimerEngine::default()),
            caffeinate: RefCell::new(caffeinate),
            timer_notice: RefCell::new(None),
            battery_check_tick: Cell::new(0),
            last_compact_wing_w: Cell::new(0.0),
            prev_frontmost_pid: Cell::new(0),
            sleep_disp_wait_ticks: Cell::new(0),
            sleep_disp_timer: RefCell::new(None),
            sources: RefCell::new(Vec::new()),
            last_transport_at: RefCell::new(HashMap::new()),
            last_list_sig: RefCell::new(None),
            last_track: RefCell::new(NowPlayingState::default()),
            detail_bundle_id: RefCell::new(None),
            artwork_cache: RefCell::new(HashMap::new()),
            accent_cache: RefCell::new(HashMap::new()),
            volume_bridge: RefCell::new(volume_bridge),
            shelf_store: RefCell::new(shelf_store),
            media_poll_in_flight: Cell::new(false),
            poll_again_after_flight: Cell::new(false),
            closed_browser_tick: Cell::new(0),
            hover_open_timer: RefCell::new(None),
            hover_close_timer: RefCell::new(None),
            media_poll_timer: RefCell::new(None),
            global_click_monitor: RefCell::new(None),
            local_key_monitor: RefCell::new(None),
        });
        let controller: Retained<Self> = unsafe { msg_send![super(this), init] };

        controller.build_ui(mtm);
        controller.register_notifications();
        controller.sync_app_trigger_state();
        controller.refresh_header_caffeinate_btn();
        controller.refresh_timer_ui();
        controller.refresh_shelf_ui(mtm);
        controller.refresh_compact_ui();
        controller.apply_panel_frame(false, false);
        controller.ivars().panel.orderFrontRegardless();

        // Low-frequency 1.0s check (~15ms AX check when active, 0% when silent)
        let poll_timer = unsafe {
            NSTimer::scheduledTimerWithTimeInterval_target_selector_userInfo_repeats(
                1.0,
                &controller,
                sel!(onMediaPollTimer:),
                None,
                true,
            )
        };
        *controller.ivars().media_poll_timer.borrow_mut() = Some(poll_timer);
        controller.trigger_background_media_poll(true);

        controller
    }

    fn build_ui(&self, mtm: MainThreadMarker) {
        let geom = self.ivars().geom.get();
        let closed = closed_rect_for(geom, 0.0);
        let surface = NotchSurfaceView::new(
            mtm,
            CGRect::new(CGPoint::new(0.0, 0.0), closed.size),
            self,
        );
        surface.set_airdrop_split_x(SHELF_AIRDROP_SPLIT_X);

        // === Compact closed-notch wing elements ===
        let c_art = NSImageView::initWithFrame(
            mtm.alloc(),
            CGRect::new(CGPoint::new(14.0, 6.0), CGSize::new(20.0, 20.0)),
        );
        c_art.setWantsLayer(true);
        c_art.setImageScaling(NSImageScaling::ScaleProportionallyUpOrDown);
        if let Some(l) = c_art.layer() {
            l.setCornerRadius(5.0);
            l.setMasksToBounds(true);
        }
        c_art.setHidden(true);
        surface.addSubview(&c_art);
        *self.ivars().compact_art.borrow_mut() = Some(c_art);

        let c_viz = AudioVisualizerView::new(
            mtm,
            CGRect::new(
                CGPoint::new(closed.size.width - 34.0, 8.0),
                CGSize::new(18.0, 16.0),
            ),
        );
        c_viz.setHidden(true);
        surface.addSubview(&c_viz);
        *self.ivars().compact_viz.borrow_mut() = Some(c_viz);

        let c_dot = make_label(
            mtm,
            "",
            CGRect::new(
                CGPoint::new(closed.size.width - 36.0, 8.0),
                CGSize::new(22.0, 16.0),
            ),
            NSFont::monospacedDigitSystemFontOfSize_weight(10.0, 0.3),
            NSColor::colorWithSRGBRed_green_blue_alpha(0.45, 0.90, 1.0, 0.95),
        );
        c_dot.setAlignment(NSTextAlignment::Center);
        c_dot.setHidden(true);
        surface.addSubview(&c_dot);
        *self.ivars().compact_shelf_dot.borrow_mut() = Some(c_dot);

        // Unified compact mode icon (Pomodoro / Timer / Caffeinate) + countdown + secondary ☕
        let c_mode_icon = NSImageView::initWithFrame(
            mtm.alloc(),
            CGRect::new(CGPoint::new(16.0, 9.0), CGSize::new(14.0, 14.0)),
        );
        c_mode_icon.setImageScaling(NSImageScaling::ScaleProportionallyDown);
        c_mode_icon.setHidden(true);
        surface.addSubview(&c_mode_icon);
        *self.ivars().compact_mode_icon.borrow_mut() = Some(c_mode_icon);

        let c_time = make_label(
            mtm,
            "",
            CGRect::new(
                CGPoint::new(closed.size.width - 60.0, 8.0),
                CGSize::new(48.0, 16.0),
            ),
            NSFont::monospacedDigitSystemFontOfSize_weight(11.0, 0.35),
            NSColor::whiteColor(),
        );
        c_time.setAlignment(NSTextAlignment::Right);
        c_time.setUsesSingleLineMode(true);
        c_time.setHidden(true);
        surface.addSubview(&c_time);
        *self.ivars().compact_time_lbl.borrow_mut() = Some(c_time);

        let c_caff = NSImageView::initWithFrame(
            mtm.alloc(),
            CGRect::new(CGPoint::new(34.0, 10.0), CGSize::new(11.0, 11.0)),
        );
        c_caff.setImageScaling(NSImageScaling::ScaleProportionallyDown);
        if let Some(img) = NSImage::imageWithSystemSymbolName_accessibilityDescription(
            &NSString::from_str("cup.and.saucer.fill"),
            Some(&NSString::from_str("Keep Awake Active")),
        ) {
            img.setTemplate(true);
            c_caff.setImage(Some(&img));
        }
        c_caff.setContentTintColor(Some(&NSColor::colorWithSRGBRed_green_blue_alpha(
            1.0, 0.76, 0.28, 0.94,
        )));
        c_caff.setHidden(true);
        surface.addSubview(&c_caff);
        *self.ivars().compact_caff_dot.borrow_mut() = Some(c_caff);

        // === Expanded content container (468 x 208) ===
        let exp = NSView::initWithFrame(
            mtm.alloc(),
            CGRect::new(CGPoint::new(0.0, 0.0), CGSize::new(EXPANDED_W, EXPANDED_H)),
        );
        exp.setHidden(true);

        // Header flanking hardware camera notch (~180pt clear center zone: x = 144..324)
        let header_y = EXPANDED_H - 32.0;

        let tab_media = NotchHoverButton::new(
            mtm,
            CGRect::new(CGPoint::new(18.0, header_y + 2.0), CGSize::new(66.0, 22.0)),
            11.0,
        );
        tab_media.setTitle(&NSString::from_str(NotchMsg::TabMedia.t()));
        tab_media.setFont(Some(&NSFont::systemFontOfSize_weight(11.0, 0.25)));
        tab_media.setContentTintColor(Some(&NSColor::whiteColor()));
        tab_media.set_selected(true);
        unsafe {
            tab_media.setTarget(Some(self));
            tab_media.setAction(Some(sel!(onTabMediaClicked:)));
        }
        exp.addSubview(&tab_media);
        *self.ivars().tab_media_btn.borrow_mut() = Some(tab_media);

        let tab_timer = NotchHoverButton::new(
            mtm,
            CGRect::new(CGPoint::new(88.0, header_y + 2.0), CGSize::new(54.0, 22.0)),
            11.0,
        );
        tab_timer.setTitle(&NSString::from_str(NotchMsg::TabFocus.t()));
        tab_timer.setFont(Some(&NSFont::systemFontOfSize_weight(11.0, 0.25)));
        tab_timer.setContentTintColor(Some(&NSColor::colorWithCalibratedWhite_alpha(1.0, 0.65)));
        tab_timer.setToolTip(Some(&NSString::from_str(NotchMsg::TabFocusTooltip.t())));
        unsafe {
            tab_timer.setTarget(Some(self));
            tab_timer.setAction(Some(sel!(onTabTimerClicked:)));
        }
        exp.addSubview(&tab_timer);
        *self.ivars().tab_timer_btn.borrow_mut() = Some(tab_timer);

        let tab_shelf = NotchHoverButton::new(
            mtm,
            CGRect::new(
                CGPoint::new(EXPANDED_W - 144.0, header_y + 2.0),
                CGSize::new(52.0, 22.0),
            ),
            11.0,
        );
        tab_shelf.setTitle(&NSString::from_str(NotchMsg::TabShelf.t()));
        tab_shelf.setFont(Some(&NSFont::systemFontOfSize_weight(11.0, 0.25)));
        tab_shelf.setContentTintColor(Some(&NSColor::colorWithCalibratedWhite_alpha(1.0, 0.72)));
        unsafe {
            tab_shelf.setTarget(Some(self));
            tab_shelf.setAction(Some(sel!(onTabShelfClicked:)));
        }
        exp.addSubview(&tab_shelf);
        *self.ivars().tab_shelf_btn.borrow_mut() = Some(tab_shelf);

        let caff_btn = NotchHoverButton::new(
            mtm,
            CGRect::new(
                CGPoint::new(EXPANDED_W - 88.0, header_y + 2.0),
                CGSize::new(22.0, 22.0),
            ),
            11.0,
        );
        if let Some(img) = NSImage::imageWithSystemSymbolName_accessibilityDescription(
            &NSString::from_str("cup.and.saucer.fill"),
            Some(&NSString::from_str(NotchMsg::HeaderKeepAwakeToggle.t())),
        ) {
            img.setTemplate(true);
            caff_btn.setImage(Some(&img));
        }
        caff_btn.setContentTintColor(Some(&NSColor::colorWithCalibratedWhite_alpha(1.0, 0.58)));
        caff_btn.setToolTip(Some(&NSString::from_str(
            NotchMsg::HeaderKeepAwakeToggle.t(),
        )));
        unsafe {
            caff_btn.setTarget(Some(self));
            caff_btn.setAction(Some(sel!(onCaffeinateHeaderClicked:)));
        }
        exp.addSubview(&caff_btn);
        *self.ivars().caffeinate_btn.borrow_mut() = Some(caff_btn);

        let pin_btn = NotchHoverButton::new(
            mtm,
            CGRect::new(
                CGPoint::new(EXPANDED_W - 62.0, header_y + 2.0),
                CGSize::new(20.0, 22.0),
            ),
            10.0,
        );
        if let Some(img) = NSImage::imageWithSystemSymbolName_accessibilityDescription(
            &NSString::from_str("pin"),
            Some(&NSString::from_str(NotchMsg::HeaderPinTooltip.t())),
        ) {
            img.setTemplate(true);
            pin_btn.setImage(Some(&img));
        }
        pin_btn.setContentTintColor(Some(&NSColor::colorWithCalibratedWhite_alpha(1.0, 0.60)));
        pin_btn.setToolTip(Some(&NSString::from_str(NotchMsg::HeaderPinTooltip.t())));
        unsafe {
            pin_btn.setTarget(Some(self));
            pin_btn.setAction(Some(sel!(onPinToggleClicked:)));
        }
        exp.addSubview(&pin_btn);
        *self.ivars().pin_btn.borrow_mut() = Some(pin_btn);

        let menu_btn = NotchHoverButton::new(
            mtm,
            CGRect::new(
                CGPoint::new(EXPANDED_W - 38.0, header_y + 2.0),
                CGSize::new(20.0, 22.0),
            ),
            10.0,
        );
        if let Some(img) = NSImage::imageWithSystemSymbolName_accessibilityDescription(
            &NSString::from_str("ellipsis"),
            Some(&NSString::from_str(NotchMsg::HeaderOptionsDesc.t())),
        ) {
            img.setTemplate(true);
            menu_btn.setImage(Some(&img));
        }
        menu_btn.setContentTintColor(Some(&NSColor::colorWithCalibratedWhite_alpha(1.0, 0.65)));
        unsafe {
            menu_btn.setTarget(Some(self));
            menu_btn.setAction(Some(sel!(onOptionsMenuClicked:)));
        }
        exp.addSubview(&menu_btn);
        *self.ivars().menu_btn.borrow_mut() = Some(menu_btn);

        // === Body area (424 x 140) above subtle 16pt shortcut footer ===
        let body_frame = CGRect::new(
            CGPoint::new(22.0, 26.0),
            CGSize::new(EXPANDED_W - 44.0, 140.0),
        );
        let body_bounds = CGRect::new(CGPoint::new(0.0, 0.0), body_frame.size);

        // 1. Media Tab Container (holds both Overview List & Detail Pane)
        let media_box = NSView::initWithFrame(mtm.alloc(), body_frame);

        // 1a. Multi-Source Overview List View (scrollable dark-glass cards + inline volume sliders)
        let list_scroll = NSScrollView::initWithFrame(mtm.alloc(), body_bounds);
        list_scroll.setHasVerticalScroller(true);
        list_scroll.setAutohidesScrollers(true);
        list_scroll.setDrawsBackground(false);
        let list_doc = NSView::initWithFrame(mtm.alloc(), body_bounds);
        list_scroll.setDocumentView(Some(&list_doc));
        list_scroll.setHidden(true);
        media_box.addSubview(&list_scroll);
        *self.ivars().list_scroll.borrow_mut() = Some(list_scroll);
        *self.ivars().list_doc_view.borrow_mut() = Some(list_doc);

        // 1b. Single-Source Detail Pane (with artwork, transport, and inline volume bar)
        let detail_box = NSView::initWithFrame(mtm.alloc(), body_bounds);

        let art_frame = CGRect::new(CGPoint::new(4.0, 42.0), CGSize::new(88.0, 88.0));
        let art_view = NSImageView::initWithFrame(mtm.alloc(), art_frame);
        art_view.setWantsLayer(true);
        art_view.setImageScaling(NSImageScaling::ScaleProportionallyUpOrDown);
        if let Some(l) = art_view.layer() {
            l.setCornerRadius(15.0);
            l.setMasksToBounds(true);
            let bg = NSColor::colorWithCalibratedWhite_alpha(1.0, 0.08).CGColor();
            l.setBackgroundColor(Some(&bg));
        }
        detail_box.addSubview(&art_view);
        *self.ivars().art_view.borrow_mut() = Some(art_view);

        // Invisible hover button over artwork to focus/open the playing app on click
        let art_btn = NotchHoverButton::new(mtm, art_frame, 15.0);
        art_btn.setTitle(&NSString::from_str(""));
        art_btn.setToolTip(Some(&NSString::from_str(
            NotchMsg::ArtworkFocusTooltip.t(),
        )));
        unsafe {
            art_btn.setTarget(Some(self));
            art_btn.setAction(Some(sel!(onArtworkClicked:)));
        }
        detail_box.addSubview(&art_btn);
        *self.ivars().art_btn.borrow_mut() = Some(art_btn);

        let detail_app_lbl = make_label(
            mtm,
            "",
            CGRect::new(CGPoint::new(4.0, 14.0), CGSize::new(88.0, 16.0)),
            NSFont::systemFontOfSize_weight(10.5, 0.15),
            NSColor::colorWithCalibratedWhite_alpha(1.0, 0.48),
        );
        detail_app_lbl.setAlignment(NSTextAlignment::Center);
        detail_app_lbl.setUsesSingleLineMode(true);
        detail_app_lbl.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
        detail_box.addSubview(&detail_app_lbl);
        *self.ivars().detail_app_lbl.borrow_mut() = Some(detail_app_lbl);

        let right_x = 104.0;
        let right_w = body_frame.size.width - right_x - 4.0;

        let title_lbl = make_label(
            mtm,
            NotchMsg::NothingPlaying.t(),
            CGRect::new(CGPoint::new(right_x, 108.0), CGSize::new(right_w - 26.0, 21.0)),
            NSFont::systemFontOfSize_weight(14.0, 0.3),
            NSColor::whiteColor(),
        );
        title_lbl.setUsesSingleLineMode(true);
        title_lbl.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
        detail_box.addSubview(&title_lbl);
        *self.ivars().title_lbl.borrow_mut() = Some(title_lbl);

        let exp_viz = AudioVisualizerView::new(
            mtm,
            CGRect::new(
                CGPoint::new(body_frame.size.width - 24.0, 110.0),
                CGSize::new(18.0, 16.0),
            ),
        );
        detail_box.addSubview(&exp_viz);
        *self.ivars().expanded_viz.borrow_mut() = Some(exp_viz);

        let detail_dismiss = NotchHoverButton::new(
            mtm,
            CGRect::new(
                CGPoint::new(body_frame.size.width - 24.0, 109.0),
                CGSize::new(18.0, 18.0),
            ),
            9.0,
        );
        if let Some(img) = NSImage::imageWithSystemSymbolName_accessibilityDescription(
            &NSString::from_str("xmark"),
            Some(&NSString::from_str(NotchMsg::RemovePausedTrack.t())),
        ) {
            img.setTemplate(true);
            detail_dismiss.setImage(Some(&img));
        }
        detail_dismiss
            .setContentTintColor(Some(&NSColor::colorWithCalibratedWhite_alpha(1.0, 0.48)));
        detail_dismiss.setToolTip(Some(&NSString::from_str(NotchMsg::RemovePausedTrack.t())));
        detail_dismiss.setHidden(true);
        unsafe {
            detail_dismiss.setTarget(Some(self));
            detail_dismiss.setAction(Some(sel!(onDismissPausedCard:)));
        }
        detail_box.addSubview(&detail_dismiss);
        *self.ivars().detail_dismiss_btn.borrow_mut() = Some(detail_dismiss);

        let subtitle_lbl = make_label(
            mtm,
            NotchMsg::NothingPlayingSubtitle.t(),
            CGRect::new(CGPoint::new(right_x, 89.0), CGSize::new(right_w, 17.0)),
            NSFont::systemFontOfSize(11.5),
            NSColor::colorWithCalibratedWhite_alpha(1.0, 0.56),
        );
        subtitle_lbl.setUsesSingleLineMode(true);
        subtitle_lbl.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
        detail_box.addSubview(&subtitle_lbl);
        *self.ivars().subtitle_lbl.borrow_mut() = Some(subtitle_lbl);

        // One-click Accessibility hint (only shown for Safari WebApps when AX isn't granted yet)
        let ax_hint = NotchHoverButton::new(
            mtm,
            CGRect::new(CGPoint::new(right_x, 66.0), CGSize::new(244.0, 20.0)),
            tokens::RADIUS_CONTROL,
        );
        ax_hint.setTitle(&NSString::from_str(NotchMsg::EnableAxDetailHint.t()));
        ax_hint.setFont(Some(&NSFont::systemFontOfSize_weight(10.5, 0.15)));
        ax_hint.setContentTintColor(Some(&tokens::accent_amber()));
        ax_hint.set_selected(true);
        ax_hint.setHidden(true);
        unsafe {
            ax_hint.setTarget(Some(self));
            ax_hint.setAction(Some(sel!(onOpenAccessibilityClicked:)));
        }
        detail_box.addSubview(&ax_hint);
        *self.ivars().ax_hint_btn.borrow_mut() = Some(ax_hint);

        let scrub = ProgressScrubView::new(
            mtm,
            CGRect::new(CGPoint::new(right_x, 73.0), CGSize::new(right_w, 12.0)),
            self,
        );
        detail_box.addSubview(&scrub);
        *self.ivars().scrub_bar.borrow_mut() = Some(scrub);

        let elapsed_lbl = make_label(
            mtm,
            "",
            CGRect::new(CGPoint::new(right_x, 61.0), CGSize::new(44.0, 12.0)),
            NSFont::monospacedDigitSystemFontOfSize_weight(9.5, 0.0),
            NSColor::colorWithCalibratedWhite_alpha(1.0, 0.42),
        );
        detail_box.addSubview(&elapsed_lbl);
        *self.ivars().elapsed_lbl.borrow_mut() = Some(elapsed_lbl);

        let duration_lbl = make_label(
            mtm,
            "",
            CGRect::new(
                CGPoint::new(right_x + right_w - 44.0, 61.0),
                CGSize::new(44.0, 12.0),
            ),
            NSFont::monospacedDigitSystemFontOfSize_weight(9.5, 0.0),
            NSColor::colorWithCalibratedWhite_alpha(1.0, 0.42),
        );
        duration_lbl.setAlignment(NSTextAlignment::Right);
        detail_box.addSubview(&duration_lbl);
        *self.ivars().duration_lbl.borrow_mut() = Some(duration_lbl);

        // Centered tactile track controls (Prev / Play-Pause / Next — no rewind/ff clutter)
        let ctrl_cx = right_x + right_w / 2.0;
        let prev_btn = make_transport_btn(
            mtm,
            "backward.end.fill",
            CGRect::new(CGPoint::new(ctrl_cx - 64.0, 35.0), CGSize::new(34.0, 28.0)),
            self,
            sel!(onPrevClicked:),
        );
        let play_btn = make_transport_btn(
            mtm,
            "play.fill",
            CGRect::new(CGPoint::new(ctrl_cx - 19.0, 33.0), CGSize::new(38.0, 32.0)),
            self,
            sel!(onPlayPauseClicked:),
        );
        let next_btn = make_transport_btn(
            mtm,
            "forward.end.fill",
            CGRect::new(CGPoint::new(ctrl_cx + 30.0, 35.0), CGSize::new(34.0, 28.0)),
            self,
            sel!(onNextClicked:),
        );
        detail_box.addSubview(&prev_btn);
        detail_box.addSubview(&play_btn);
        detail_box.addSubview(&next_btn);
        *self.ivars().play_btn.borrow_mut() = Some(play_btn);

        // Inline per-app volume control row at bottom of Detail Pane
        let detail_mute = NotchHoverButton::new(
            mtm,
            CGRect::new(CGPoint::new(right_x - 2.0, 6.0), CGSize::new(24.0, 22.0)),
            6.0,
        );
        detail_mute.setToolTip(Some(&NSString::from_str(
            NotchMsg::VolumeMuteAppTooltip.t(),
        )));
        unsafe {
            detail_mute.setTarget(Some(self));
            detail_mute.setAction(Some(sel!(onVolumeMuteClicked:)));
        }
        detail_box.addSubview(&detail_mute);
        *self.ivars().detail_mute_btn.borrow_mut() = Some(detail_mute);

        let detail_slider = make_notch_volume_slider(
            mtm,
            CGRect::new(
                CGPoint::new(right_x + 26.0, 8.0),
                CGSize::new(right_w - 72.0, 18.0),
            ),
            "",
            VolumePref::default(),
            self,
            sel!(onVolumeSliderChanged:),
        );
        detail_slider.setToolTip(Some(&NSString::from_str(
            NotchMsg::VolumeDetailSliderTooltip.t(),
        )));
        detail_box.addSubview(&detail_slider);
        *self.ivars().detail_vol_slider.borrow_mut() = Some(detail_slider);

        let detail_vol_lbl = make_label(
            mtm,
            "100%",
            CGRect::new(
                CGPoint::new(right_x + right_w - 42.0, 9.0),
                CGSize::new(42.0, 16.0),
            ),
            NSFont::monospacedDigitSystemFontOfSize_weight(11.0, 0.1),
            NSColor::colorWithCalibratedWhite_alpha(1.0, 0.65),
        );
        detail_vol_lbl.setAlignment(NSTextAlignment::Right);
        detail_box.addSubview(&detail_vol_lbl);
        *self.ivars().detail_vol_lbl.borrow_mut() = Some(detail_vol_lbl);

        media_box.addSubview(&detail_box);
        *self.ivars().detail_container.borrow_mut() = Some(detail_box);

        exp.addSubview(&media_box);
        *self.ivars().media_container.borrow_mut() = Some(media_box);

        // 2. Shelf + AirDrop Tab Container
        let shelf_box = NSView::initWithFrame(mtm.alloc(), body_frame);
        shelf_box.setHidden(true);

        let drop_w = 286.0;
        let drop_h = body_frame.size.height - 8.0;
        let shelf_drop = NSView::initWithFrame(
            mtm.alloc(),
            CGRect::new(CGPoint::new(0.0, 4.0), CGSize::new(drop_w, drop_h)),
        );
        shelf_drop.setWantsLayer(true);
        if let Some(l) = shelf_drop.layer() {
            l.setCornerRadius(14.0);
            l.setMasksToBounds(true);
            let bg = NSColor::colorWithCalibratedWhite_alpha(1.0, 0.05).CGColor();
            l.setBackgroundColor(Some(&bg));
            l.setBorderWidth(0.75);
            let border = NSColor::colorWithCalibratedWhite_alpha(1.0, 0.12).CGColor();
            l.setBorderColor(Some(&border));
        }

        let shelf_empty = make_label(
            mtm,
            NotchMsg::ShelfEmptyPrompt.t(),
            CGRect::new(
                CGPoint::new(12.0, (drop_h - 32.0) / 2.0),
                CGSize::new(drop_w - 24.0, 32.0),
            ),
            NSFont::systemFontOfSize(11.0),
            tokens::text_muted(),
        );
        shelf_empty.setAlignment(NSTextAlignment::Center);
        shelf_empty.setLineBreakMode(NSLineBreakMode::ByWordWrapping);
        shelf_drop.addSubview(&shelf_empty);
        *self.ivars().shelf_empty_lbl.borrow_mut() = Some(shelf_empty);

        shelf_box.addSubview(&shelf_drop);
        *self.ivars().shelf_drop_box.borrow_mut() = Some(shelf_drop);

        let ad_x = drop_w + 10.0;
        let ad_w = body_frame.size.width - ad_x;
        let airdrop_box = NSView::initWithFrame(
            mtm.alloc(),
            CGRect::new(CGPoint::new(ad_x, 4.0), CGSize::new(ad_w, drop_h)),
        );
        airdrop_box.setWantsLayer(true);
        if let Some(l) = airdrop_box.layer() {
            l.setCornerRadius(14.0);
            l.setMasksToBounds(true);
            let bg = NSColor::colorWithSRGBRed_green_blue_alpha(0.10, 0.42, 0.72, 0.22).CGColor();
            l.setBackgroundColor(Some(&bg));
            l.setBorderWidth(0.8);
            let border =
                NSColor::colorWithSRGBRed_green_blue_alpha(0.32, 0.78, 1.0, 0.35).CGColor();
            l.setBorderColor(Some(&border));
        }

        let ad_btn = NotchHoverButton::new(
            mtm,
            CGRect::new(CGPoint::new(0.0, 0.0), CGSize::new(ad_w, drop_h)),
            14.0,
        );
        if let Some(img) = NSImage::imageWithSystemSymbolName_accessibilityDescription(
            &NSString::from_str("dot.radiowaves.left.and.right"),
            Some(&NSString::from_str("AirDrop")),
        ) {
            img.setTemplate(true);
            ad_btn.setImage(Some(&img));
            ad_btn.setImagePosition(objc2_app_kit::NSCellImagePosition::ImageAbove);
        }
        ad_btn.setTitle(&NSString::from_str(NotchMsg::AirDropTitle.t()));
        ad_btn.setFont(Some(&NSFont::systemFontOfSize_weight(11.5, 0.25)));
        ad_btn.setContentTintColor(Some(&NSColor::colorWithSRGBRed_green_blue_alpha(
            0.48, 0.86, 1.0, 0.96,
        )));
        ad_btn.setToolTip(Some(&NSString::from_str(NotchMsg::AirDropTooltip.t())));
        unsafe {
            ad_btn.setTarget(Some(self));
            ad_btn.setAction(Some(sel!(onAirDropShelfClicked:)));
        }
        airdrop_box.addSubview(&ad_btn);
        *self.ivars().airdrop_btn.borrow_mut() = Some(ad_btn);

        shelf_box.addSubview(&airdrop_box);
        *self.ivars().airdrop_box.borrow_mut() = Some(airdrop_box);

        exp.addSubview(&shelf_box);
        *self.ivars().shelf_container.borrow_mut() = Some(shelf_box);

        // 3. Unified Timer / Pomodoro / Awake (Caffeinate) Tab Container (424 x 140)
        let timer_box = NSView::initWithFrame(mtm.alloc(), body_frame);
        timer_box.setHidden(true);

        let sub_timer = make_subtab_btn(
            mtm,
            NotchMsg::SubTabTimer.t(),
            "timer",
            CGRect::new(CGPoint::new(0.0, 114.0), CGSize::new(68.0, 22.0)),
            self,
            sel!(onTimerSubTabClicked:),
        );
        let sub_pomo = make_subtab_btn(
            mtm,
            NotchMsg::SubTabPomodoro.t(),
            "pomo",
            CGRect::new(CGPoint::new(72.0, 114.0), CGSize::new(82.0, 22.0)),
            self,
            sel!(onTimerSubTabClicked:),
        );
        let sub_awake = make_subtab_btn(
            mtm,
            NotchMsg::SubTabAwake.t(),
            "awake",
            CGRect::new(CGPoint::new(158.0, 114.0), CGSize::new(68.0, 22.0)),
            self,
            sel!(onTimerSubTabClicked:),
        );
        timer_box.addSubview(&sub_timer);
        timer_box.addSubview(&sub_pomo);
        timer_box.addSubview(&sub_awake);
        *self.ivars().sub_timer_btn.borrow_mut() = Some(sub_timer);
        *self.ivars().sub_pomo_btn.borrow_mut() = Some(sub_pomo);
        *self.ivars().sub_awake_btn.borrow_mut() = Some(sub_awake);

        let status_badge = make_label(
            mtm,
            "",
            CGRect::new(CGPoint::new(232.0, 116.0), CGSize::new(192.0, 17.0)),
            NSFont::systemFontOfSize_weight(10.5, 0.2),
            NSColor::colorWithCalibratedWhite_alpha(1.0, 0.56),
        );
        status_badge.setAlignment(NSTextAlignment::Right);
        status_badge.setUsesSingleLineMode(true);
        status_badge.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
        timer_box.addSubview(&status_badge);
        *self.ivars().timer_status_badge.borrow_mut() = Some(status_badge);

        let subpane_frame = CGRect::new(CGPoint::new(0.0, 0.0), CGSize::new(424.0, 108.0));

        // 3a. Standard Countdown Timer Sub-Pane
        let t_pane = NSView::initWithFrame(mtm.alloc(), subpane_frame);
        let t_clock = make_label(
            mtm,
            "15:00",
            CGRect::new(CGPoint::new(0.0, 48.0), CGSize::new(186.0, 46.0)),
            NSFont::monospacedDigitSystemFontOfSize_weight(32.0, 0.35),
            NSColor::whiteColor(),
        );
        t_clock.setAlignment(NSTextAlignment::Center);
        t_pane.addSubview(&t_clock);
        *self.ivars().timer_clock_lbl.borrow_mut() = Some(t_clock);

        let t_track = NSView::initWithFrame(
            mtm.alloc(),
            CGRect::new(CGPoint::new(4.0, 36.0), CGSize::new(178.0, 4.0)),
        );
        t_track.setWantsLayer(true);
        if let Some(l) = t_track.layer() {
            l.setCornerRadius(2.0);
            l.setMasksToBounds(true);
            let bg = NSColor::colorWithCalibratedWhite_alpha(1.0, 0.14).CGColor();
            l.setBackgroundColor(Some(&bg));
        }
        let t_fill = NSView::initWithFrame(
            mtm.alloc(),
            CGRect::new(CGPoint::new(0.0, 0.0), CGSize::new(0.0, 4.0)),
        );
        t_fill.setWantsLayer(true);
        if let Some(l) = t_fill.layer() {
            l.setCornerRadius(2.0);
            let bg = NSColor::colorWithSRGBRed_green_blue_alpha(0.36, 0.88, 0.96, 0.95).CGColor();
            l.setBackgroundColor(Some(&bg));
        }
        t_track.addSubview(&t_fill);
        t_pane.addSubview(&t_track);
        *self.ivars().timer_prog_fill.borrow_mut() = Some(t_fill);

        for (idx, (lbl, key)) in [("-5m", "-5"), ("-1m", "-1"), ("+1m", "1"), ("+5m", "5")]
            .into_iter()
            .enumerate()
        {
            let adj = make_chip_btn(
                mtm,
                lbl,
                key,
                CGRect::new(
                    CGPoint::new(4.0 + idx as f64 * 45.0, 6.0),
                    CGSize::new(41.0, 22.0),
                ),
                self,
                sel!(onTimerAdjustClicked:),
            );
            t_pane.addSubview(&adj);
        }

        let mut t_presets = Vec::new();
        for (idx, mins) in [5u32, 10, 15, 25, 45].into_iter().enumerate() {
            let b = make_chip_btn(
                mtm,
                &format!("{mins}m"),
                &mins.to_string(),
                CGRect::new(
                    CGPoint::new(196.0 + idx as f64 * 46.0, 68.0),
                    CGSize::new(42.0, 24.0),
                ),
                self,
                sel!(onTimerPresetClicked:),
            );
            t_pane.addSubview(&b);
            t_presets.push((mins, b));
        }
        *self.ivars().timer_preset_btns.borrow_mut() = t_presets;

        let t_start = NotchHoverButton::new(
            mtm,
            CGRect::new(CGPoint::new(196.0, 16.0), CGSize::new(150.0, 36.0)),
            tokens::RADIUS_CARD,
        );
        t_start.setTitle(&NSString::from_str(NotchMsg::BtnStart.t()));
        t_start.setFont(Some(&NSFont::systemFontOfSize_weight(12.5, 0.3)));
        t_start.setContentTintColor(Some(&NSColor::whiteColor()));
        t_start.set_accent_rgb(Some(tokens::RGB_ACCENT_CYAN));
        t_start.set_selected(true);
        unsafe {
            t_start.setTarget(Some(self));
            t_start.setAction(Some(sel!(onTimerStartPauseClicked:)));
        }
        t_pane.addSubview(&t_start);
        *self.ivars().timer_start_btn.borrow_mut() = Some(t_start);

        let t_reset = make_chip_btn(
            mtm,
            NotchMsg::BtnReset.t(),
            "reset",
            CGRect::new(CGPoint::new(354.0, 16.0), CGSize::new(70.0, 36.0)),
            self,
            sel!(onTimerResetClicked:),
        );
        t_pane.addSubview(&t_reset);
        *self.ivars().timer_reset_btn.borrow_mut() = Some(t_reset);

        timer_box.addSubview(&t_pane);
        *self.ivars().timer_subpane.borrow_mut() = Some(t_pane);

        // 3b. Pomodoro Sub-Pane
        let p_pane = NSView::initWithFrame(mtm.alloc(), subpane_frame);
        let p_clock = make_label(
            mtm,
            "25:00",
            CGRect::new(CGPoint::new(0.0, 50.0), CGSize::new(186.0, 46.0)),
            NSFont::monospacedDigitSystemFontOfSize_weight(32.0, 0.35),
            NSColor::whiteColor(),
        );
        p_clock.setAlignment(NSTextAlignment::Center);
        p_pane.addSubview(&p_clock);
        *self.ivars().pomo_clock_lbl.borrow_mut() = Some(p_clock);

        let p_track = NSView::initWithFrame(
            mtm.alloc(),
            CGRect::new(CGPoint::new(4.0, 38.0), CGSize::new(178.0, 4.0)),
        );
        p_track.setWantsLayer(true);
        if let Some(l) = p_track.layer() {
            l.setCornerRadius(2.0);
            l.setMasksToBounds(true);
            let bg = NSColor::colorWithCalibratedWhite_alpha(1.0, 0.14).CGColor();
            l.setBackgroundColor(Some(&bg));
        }
        let p_fill = NSView::initWithFrame(
            mtm.alloc(),
            CGRect::new(CGPoint::new(0.0, 0.0), CGSize::new(0.0, 4.0)),
        );
        p_fill.setWantsLayer(true);
        if let Some(l) = p_fill.layer() {
            l.setCornerRadius(2.0);
            let bg = NSColor::colorWithSRGBRed_green_blue_alpha(1.0, 0.44, 0.36, 0.95).CGColor();
            l.setBackgroundColor(Some(&bg));
        }
        p_track.addSubview(&p_fill);
        p_pane.addSubview(&p_track);
        *self.ivars().pomo_prog_fill.borrow_mut() = Some(p_fill);

        let p_phase = make_label(
            mtm,
            "Focus  ○ ○ ○ ○",
            CGRect::new(CGPoint::new(4.0, 10.0), CGSize::new(180.0, 18.0)),
            NSFont::systemFontOfSize_weight(11.0, 0.2),
            NSColor::colorWithCalibratedWhite_alpha(1.0, 0.68),
        );
        p_phase.setAlignment(NSTextAlignment::Center);
        p_pane.addSubview(&p_phase);
        *self.ivars().pomo_phase_lbl.borrow_mut() = Some(p_phase);

        let p_25 = make_chip_btn(
            mtm,
            "25 / 5",
            "25",
            CGRect::new(CGPoint::new(196.0, 68.0), CGSize::new(56.0, 24.0)),
            self,
            sel!(onPomoPresetClicked:),
        );
        let p_50 = make_chip_btn(
            mtm,
            "50 / 10",
            "50",
            CGRect::new(CGPoint::new(256.0, 68.0), CGSize::new(62.0, 24.0)),
            self,
            sel!(onPomoPresetClicked:),
        );
        let p_awake_chip = make_chip_btn(
            mtm,
            NotchMsg::BtnAutoAwake.t(),
            "pomo_awake",
            CGRect::new(CGPoint::new(324.0, 68.0), CGSize::new(100.0, 24.0)),
            self,
            sel!(onSleepOptClicked:),
        );
        p_awake_chip.setToolTip(Some(&NSString::from_str(NotchMsg::AutoAwakeTooltip.t())));
        p_pane.addSubview(&p_25);
        p_pane.addSubview(&p_50);
        p_pane.addSubview(&p_awake_chip);
        *self.ivars().pomo_preset_25_btn.borrow_mut() = Some(p_25);
        *self.ivars().pomo_preset_50_btn.borrow_mut() = Some(p_50);
        *self.ivars().pomo_awake_chip_btn.borrow_mut() = Some(p_awake_chip);

        let p_start = NotchHoverButton::new(
            mtm,
            CGRect::new(CGPoint::new(196.0, 16.0), CGSize::new(124.0, 36.0)),
            tokens::RADIUS_CARD,
        );
        p_start.setTitle(&NSString::from_str(NotchMsg::BtnStart.t()));
        p_start.setFont(Some(&NSFont::systemFontOfSize_weight(12.5, 0.3)));
        p_start.setContentTintColor(Some(&NSColor::whiteColor()));
        p_start.set_accent_rgb(Some(tokens::RGB_ACCENT_CORAL));
        p_start.set_selected(true);
        unsafe {
            p_start.setTarget(Some(self));
            p_start.setAction(Some(sel!(onPomoStartPauseClicked:)));
        }
        p_pane.addSubview(&p_start);
        *self.ivars().pomo_start_btn.borrow_mut() = Some(p_start);

        let p_skip = make_chip_btn(
            mtm,
            NotchMsg::BtnSkip.t(),
            "skip",
            CGRect::new(CGPoint::new(326.0, 16.0), CGSize::new(46.0, 36.0)),
            self,
            sel!(onPomoSkipClicked:),
        );
        let p_reset = make_chip_btn(
            mtm,
            NotchMsg::BtnReset.t(),
            "reset",
            CGRect::new(CGPoint::new(376.0, 16.0), CGSize::new(48.0, 36.0)),
            self,
            sel!(onPomoResetClicked:),
        );
        p_pane.addSubview(&p_skip);
        p_pane.addSubview(&p_reset);
        *self.ivars().pomo_skip_btn.borrow_mut() = Some(p_skip);
        *self.ivars().pomo_reset_btn.borrow_mut() = Some(p_reset);

        timer_box.addSubview(&p_pane);
        *self.ivars().pomo_subpane.borrow_mut() = Some(p_pane);

        // 3c. Awake (Caffeinate + Fine-Grained Sleep Controls) Sub-Pane
        let a_pane = NSView::initWithFrame(mtm.alloc(), subpane_frame);

        let a_toggle = NotchHoverButton::new(
            mtm,
            CGRect::new(CGPoint::new(0.0, 72.0), CGSize::new(128.0, 30.0)),
            tokens::RADIUS_PILL,
        );
        a_toggle.setTitle(&NSString::from_str(NotchMsg::AwakeOff.t()));
        a_toggle.set_subtle_bg(true);
        a_toggle.setFont(Some(&NSFont::systemFontOfSize_weight(11.5, 0.3)));
        a_toggle.setContentTintColor(Some(&NSColor::whiteColor()));
        unsafe {
            a_toggle.setTarget(Some(self));
            a_toggle.setAction(Some(sel!(onAwakeToggleClicked:)));
        }
        a_pane.addSubview(&a_toggle);
        *self.ivars().awake_toggle_btn.borrow_mut() = Some(a_toggle);

        let mut a_durs = Vec::new();
        for (idx, dur) in CaffeinateDuration::PRESETS.into_iter().enumerate() {
            let key = match dur {
                CaffeinateDuration::Unlimited => "inf".to_string(),
                CaffeinateDuration::Minutes(m) => m.to_string(),
            };
            let b = make_chip_btn(
                mtm,
                dur.label(),
                &key,
                CGRect::new(
                    CGPoint::new(134.0 + idx as f64 * 41.0, 75.0),
                    CGSize::new(37.0, 24.0),
                ),
                self,
                sel!(onAwakeDurationClicked:),
            );
            a_pane.addSubview(&b);
            a_durs.push((dur, b));
        }
        *self.ivars().awake_dur_btns.borrow_mut() = a_durs;

        let sleep_disp_btn = NotchHoverButton::new(
            mtm,
            CGRect::new(CGPoint::new(342.0, 72.0), CGSize::new(82.0, 30.0)),
            tokens::RADIUS_PILL,
        );
        sleep_disp_btn.setTitle(&NSString::from_str(NotchMsg::BtnScreenOff.t()));
        sleep_disp_btn.set_subtle_bg(true);
        sleep_disp_btn.setFont(Some(&NSFont::systemFontOfSize_weight(10.5, 0.25)));
        if let Some(img) = NSImage::imageWithSystemSymbolName_accessibilityDescription(
            &NSString::from_str("moon.stars.fill"),
            Some(&NSString::from_str(NotchMsg::MenuScreenOffEnabled.t())),
        ) {
            img.setTemplate(true);
            sleep_disp_btn.setImage(Some(&img));
            sleep_disp_btn.setImagePosition(objc2_app_kit::NSCellImagePosition::ImageLeading);
            sleep_disp_btn.setImageHugsTitle(true);
        }
        sleep_disp_btn.setContentTintColor(Some(&NSColor::colorWithSRGBRed_green_blue_alpha(
            0.66, 0.84, 1.0, 0.94,
        )));
        sleep_disp_btn.setToolTip(Some(&NSString::from_str(
            NotchMsg::ScreenOffEnabledTooltip.t(),
        )));
        unsafe {
            sleep_disp_btn.setTarget(Some(self));
            sleep_disp_btn.setAction(Some(sel!(onSleepDisplayNowClicked:)));
        }
        a_pane.addSubview(&sleep_disp_btn);
        *self.ivars().sleep_disp_btn.borrow_mut() = Some(sleep_disp_btn);

        let opt_disp = make_opt_toggle_btn(
            mtm,
            "display",
            "moon.zzz",
            CGRect::new(CGPoint::new(0.0, 36.0), CGSize::new(164.0, 26.0)),
            NotchMsg::OptAllowDisplaySleepTooltip.t(),
            self,
        );
        let opt_lid = make_opt_toggle_btn(
            mtm,
            "lid",
            "laptopcomputer",
            CGRect::new(CGPoint::new(169.0, 36.0), CGSize::new(134.0, 26.0)),
            NotchMsg::OptLidClosedAcTooltip.t(),
            self,
        );
        let opt_batt = make_opt_toggle_btn(
            mtm,
            "low_batt",
            "battery.25",
            CGRect::new(CGPoint::new(308.0, 36.0), CGSize::new(116.0, 26.0)),
            NotchMsg::OptLowBatteryTooltip.t(),
            self,
        );
        let opt_disk = make_opt_toggle_btn(
            mtm,
            "disk",
            "internaldrive",
            CGRect::new(CGPoint::new(0.0, 4.0), CGSize::new(138.0, 26.0)),
            NotchMsg::OptDiskAwakeTooltip.t(),
            self,
        );
        let opt_pomo = make_opt_toggle_btn(
            mtm,
            "pomo_awake",
            "flame",
            CGRect::new(CGPoint::new(143.0, 4.0), CGSize::new(138.0, 26.0)),
            NotchMsg::OptOnFocusTooltip.t(),
            self,
        );
        let opt_app = make_opt_toggle_btn(
            mtm,
            "app_trigger",
            "bolt.fill",
            CGRect::new(CGPoint::new(286.0, 4.0), CGSize::new(138.0, 26.0)),
            NotchMsg::OptAppTriggerTooltip.t(),
            self,
        );
        unsafe {
            opt_app.setAction(Some(sel!(onAppTriggerMenuClicked:)));
        }
        a_pane.addSubview(&opt_disp);
        a_pane.addSubview(&opt_lid);
        a_pane.addSubview(&opt_batt);
        a_pane.addSubview(&opt_disk);
        a_pane.addSubview(&opt_pomo);
        a_pane.addSubview(&opt_app);
        *self.ivars().opt_allow_display_btn.borrow_mut() = Some(opt_disp);
        *self.ivars().opt_lid_ac_btn.borrow_mut() = Some(opt_lid);
        *self.ivars().opt_low_batt_btn.borrow_mut() = Some(opt_batt);
        *self.ivars().opt_disk_btn.borrow_mut() = Some(opt_disk);
        *self.ivars().opt_pomo_awake_btn.borrow_mut() = Some(opt_pomo);
        *self.ivars().opt_app_trigger_btn.borrow_mut() = Some(opt_app);

        timer_box.addSubview(&a_pane);
        *self.ivars().awake_subpane.borrow_mut() = Some(a_pane);

        exp.addSubview(&timer_box);
        *self.ivars().timer_container.borrow_mut() = Some(timer_box);

        // Subtle TachyonHub-style keyboard shortcut hint bar at the bottom of expanded Notch
        let key_hint = make_label(
            mtm,
            shortcut_hint_for_tab(NotchTab::Media, TimerSubTab::Pomodoro),
            CGRect::new(CGPoint::new(22.0, 7.0), CGSize::new(EXPANDED_W - 44.0, 14.0)),
            NSFont::systemFontOfSize(9.5),
            NSColor::colorWithCalibratedWhite_alpha(1.0, 0.34),
        );
        key_hint.setAlignment(NSTextAlignment::Center);
        key_hint.setUsesSingleLineMode(true);
        key_hint.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
        exp.addSubview(&key_hint);
        *self.ivars().expanded_key_hint_lbl.borrow_mut() = Some(key_hint);

        surface.addSubview(&exp);
        *self.ivars().expanded_root.borrow_mut() = Some(exp);

        self.ivars().panel.setContentView(Some(&surface));
        *self.ivars().surface.borrow_mut() = Some(surface);
    }

    fn register_notifications(&self) {
        let center = NSDistributedNotificationCenter::defaultCenter();
        unsafe {
            center.addObserver_selector_name_object(
                self,
                sel!(onAppleMusicNotification:),
                Some(&NSString::from_str("com.apple.Music.playerInfo")),
                None,
            );
            center.addObserver_selector_name_object(
                self,
                sel!(onSpotifyNotification:),
                Some(&NSString::from_str("com.spotify.client.PlaybackStateChanged")),
                None,
            );
            center.addObserver_selector_name_object(
                self,
                sel!(onMixerStateChangedNotification:),
                Some(&NSString::from_str(MIXER_STATE_CHANGED_NOTIF)),
                None,
            );
            center.addObserver_selector_name_object(
                self,
                sel!(onMixerStateChangedNotification:),
                Some(&NSString::from_str(LEGACY_MIXER_STATE_CHANGED_NOTIF)),
                None,
            );
            center.addObserver_selector_name_object(
                self,
                sel!(onSuiteLanguageChangedNotification:),
                Some(&NSString::from_str(SUITE_LANGUAGE_CHANGED_NOTIF)),
                None,
            );
            // Event-driven app launch/quit hooks for zero-polling App Trigger Keep Awake
            let ws_nc: Retained<AnyObject> =
                msg_send![&NSWorkspace::sharedWorkspace(), notificationCenter];
            let launch_name = NSString::from_str("NSWorkspaceDidLaunchApplicationNotification");
            let term_name = NSString::from_str("NSWorkspaceDidTerminateApplicationNotification");
            let nil_obj: *const AnyObject = std::ptr::null();
            let _: () = msg_send![
                &*ws_nc,
                addObserver: self,
                selector: sel!(onWorkspaceAppChanged:),
                name: &*launch_name,
                object: nil_obj
            ];
            let _: () = msg_send![
                &*ws_nc,
                addObserver: self,
                selector: sel!(onWorkspaceAppChanged:),
                name: &*term_name,
                object: nil_obj
            ];
        }
    }

    fn any_volume_slider_dragging(&self) -> bool {
        if self
            .ivars()
            .detail_vol_slider
            .borrow()
            .as_ref()
            .is_some_and(|s| s.is_dragging())
        {
            return true;
        }
        self.ivars()
            .list_row_widgets
            .borrow()
            .iter()
            .any(|r| r.slider.is_dragging())
    }

    fn current_detail_state(&self) -> NowPlayingState {
        let sources = self.ivars().sources.borrow();
        if let Some(ref pinned_bid) = *self.ivars().detail_bundle_id.borrow() {
            if let Some(found) = sources.iter().find(|e| e.state.bundle_id == *pinned_bid) {
                return found.state.clone();
            }
        }
        if let Some(first_live) = sources.iter().find(|e| e.state.is_playing) {
            return first_live.state.clone();
        }
        if let Some(first_any) = sources.first() {
            return first_any.state.clone();
        }
        self.ivars().last_track.borrow().clone()
    }

    /// Stable-ordered snapshot of all visible media sources (never reorders on pause/resume!).
    fn visible_list_sources(&self) -> Vec<NowPlayingState> {
        self.ivars()
            .sources
            .borrow()
            .iter()
            .map(|e| e.state.clone())
            .collect()
    }

    fn prune_terminated_sources(&self) {
        let mut evicted_browsers = Vec::new();
        self.ivars().sources.borrow_mut().retain(|e| {
            let alive = if e.state.pid > 0 {
                NSRunningApplication::runningApplicationWithProcessIdentifier(e.state.pid)
                    .is_some_and(|app| !app.isTerminated())
            } else if !e.state.bundle_id.is_empty() {
                !NSRunningApplication::runningApplicationsWithBundleIdentifier(
                    &NSString::from_str(&e.state.bundle_id),
                )
                .is_empty()
            } else {
                false
            };
            if !alive && matches!(e.state.source, MediaSource::Safari | MediaSource::Chrome) {
                evicted_browsers.push(e.state.source);
            }
            alive
        });
        for src in evicted_browsers {
            media::clear_recent_browser_yt_cache(src);
        }
    }

    fn sync_last_track_and_detail_pin(&self) {
        let sources = self.ivars().sources.borrow();
        let mut last_track = self.ivars().last_track.borrow_mut();
        let mut detail_pin = self.ivars().detail_bundle_id.borrow_mut();
        sync_last_track_from_sources(&sources, &mut last_track, &mut detail_pin);
    }

    fn transport_target_for_bundle(&self, bundle_id: &str) -> Option<TransportTarget> {
        let sources = self.ivars().sources.borrow();
        let state = sources
            .iter()
            .find(|e| e.state.bundle_id == bundle_id)
            .map(|e| e.state.clone())
            .or_else(|| {
                let lt = self.ivars().last_track.borrow();
                if lt.bundle_id == bundle_id {
                    Some(lt.clone())
                } else {
                    None
                }
            })?;
        let simultaneous = sources.len().max(1);
        Some(TransportTarget {
            source: state.source,
            pid: state.pid,
            bundle_id: state.bundle_id,
            is_playing: state.is_playing,
            simultaneous_sources: simultaneous,
        })
    }

    fn toggle_play_pause_for_bundle(&self, mtm: MainThreadMarker, bundle_id: &str) {
        // 350ms per-app debounce prevents accidental double-toggle
        {
            let mut map = self.ivars().last_transport_at.borrow_mut();
            let now = Instant::now();
            if let Some(prev) = map.get(bundle_id) {
                if now.duration_since(*prev) < Duration::from_millis(350) {
                    return;
                }
            }
            map.insert(bundle_id.to_string(), now);
        }

        let Some(target) = self.transport_target_for_bundle(bundle_id) else {
            return;
        };
        let next_playing = !target.is_playing;
        let now = Instant::now();

        // Mutate IN PLACE so card slot order NEVER shifts on pause or resume!
        {
            let mut sources = self.ivars().sources.borrow_mut();
            if let Some(entry) = sources.iter_mut().find(|e| e.state.bundle_id == bundle_id) {
                entry.state.is_playing = next_playing;
                // Keep pinned in list across pause & while awaiting resume confirmation!
                entry.pinned_by_notch = true;
                entry.pending_transition = Some((next_playing, now));
            } else if !bundle_id.is_empty() {
                let mut lt = self.ivars().last_track.borrow().clone();
                if lt.bundle_id == bundle_id {
                    lt.is_playing = next_playing;
                    sources.push(SourceEntry {
                        state: lt,
                        pinned_by_notch: true,
                        pending_transition: Some((next_playing, now)),
                    });
                }
            }
        }
        {
            let mut lt = self.ivars().last_track.borrow_mut();
            if lt.bundle_id == bundle_id {
                lt.is_playing = next_playing;
            }
        }

        for row in self.ivars().list_row_widgets.borrow().iter() {
            if row.bundle_id == bundle_id {
                style_list_play_button(&row.play_btn, next_playing);
            }
        }

        let action = if next_playing {
            TransportAction::Play
        } else {
            TransportAction::Pause
        };
        media::send_transport(target, action);
        self.refresh_media_ui(mtm);
        self.refresh_compact_ui();
        // Fast 0.45s verification poll now that AX runs in ~15ms!
        self.schedule_post_transport_poll_after(0.45);
    }

    fn current_transport_target(&self) -> TransportTarget {
        let detail = self.current_detail_state();
        self.transport_target_for_bundle(&detail.bundle_id)
            .unwrap_or(TransportTarget {
                source: detail.source,
                pid: detail.pid,
                bundle_id: detail.bundle_id,
                is_playing: detail.is_playing,
                simultaneous_sources: 1,
            })
    }

    fn schedule_post_transport_poll(&self) {
        self.schedule_post_transport_poll_after(0.6);
    }

    fn schedule_post_transport_poll_after(&self, secs: f64) {
        let _ = unsafe {
            NSTimer::scheduledTimerWithTimeInterval_target_selector_userInfo_repeats(
                secs,
                self,
                sel!(onPostTransportPollFired:),
                None,
                false,
            )
        };
    }

    fn image_for_state(&self, st: &NowPlayingState) -> Option<Retained<NSImage>> {
        if let Some(img) = self.ivars().artwork_cache.borrow().get(&st.artwork_key) {
            return Some(img.clone());
        }
        if st.pid > 0 {
            return NSRunningApplication::runningApplicationWithProcessIdentifier(st.pid)
                .and_then(|a| a.icon());
        }
        None
    }

    fn ingest_push_media_state(&self, push_source: MediaSource, state: NowPlayingState) {
        let mtm = MainThreadMarker::from(self);
        let target_bid: String = match push_source {
            MediaSource::AppleMusic => "com.apple.Music".to_string(),
            MediaSource::Spotify => "com.spotify.client".to_string(),
            _ => state.bundle_id.clone(),
        };

        if state.source == MediaSource::None || !state.has_track() {
            self.ivars()
                .sources
                .borrow_mut()
                .retain(|e| e.state.bundle_id != target_bid);
            self.sync_last_track_and_detail_pin();
            self.refresh_media_ui(mtm);
            self.refresh_compact_ui();
            if !self.ivars().expanded.get() {
                self.apply_panel_frame(false, true);
            }
            return;
        }

        let prev_has_art = self
            .ivars()
            .artwork_cache
            .borrow()
            .contains_key(&state.artwork_key);
        let needs_art = !prev_has_art && state.has_track() && state.is_playing;

        {
            let mut sources = self.ivars().sources.borrow_mut();
            if let Some(existing) = sources
                .iter_mut()
                .find(|e| e.state.bundle_id == state.bundle_id)
            {
                let keep_pinned = existing.pinned_by_notch;
                existing.state = state;
                existing.pending_transition = None;
                if existing.state.is_playing {
                    existing.pinned_by_notch = false;
                } else if !keep_pinned {
                    sources.retain(|e| e.state.bundle_id != target_bid);
                }
            } else if state.is_playing {
                sources.push(SourceEntry {
                    state,
                    pinned_by_notch: false,
                    pending_transition: None,
                });
            }
        }

        self.sync_last_track_and_detail_pin();
        self.refresh_media_ui(mtm);
        self.refresh_compact_ui();
        if !self.ivars().expanded.get() {
            self.apply_panel_frame(false, true);
        }
        if needs_art {
            self.trigger_background_media_poll(true);
        }
    }

    fn trigger_background_media_poll(&self, force: bool) {
        if self.ivars().media_poll_in_flight.replace(true) {
            if force {
                self.ivars().poll_again_after_flight.set(true);
            }
            return;
        }
        let playing_procs = media::discover_playing_audio_apps();

        let prev_keys: HashMap<String, String> = self
            .ivars()
            .sources
            .borrow()
            .iter()
            .map(|e| (e.state.bundle_id.clone(), e.state.artwork_key.clone()))
            .collect();

        let expanded = self.ivars().expanded.get();
        let check_paused_now = if force {
            true
        } else if expanded {
            let tick = self.ivars().closed_browser_tick.get().wrapping_add(1);
            self.ivars().closed_browser_tick.set(tick);
            tick % 2 == 0
        } else {
            false
        };

        let paused_browser_checks: Vec<(MediaSource, String, String, String)> = if check_paused_now
        {
            self.ivars()
                .sources
                .borrow()
                .iter()
                .filter(|e| {
                    !e.state.is_playing
                        && e.pending_transition.is_none()
                        && matches!(e.state.source, MediaSource::Safari | MediaSource::Chrome)
                        && !playing_procs
                            .iter()
                            .any(|p| p.bundle_id == e.state.bundle_id)
                })
                .map(|e| {
                    (
                        e.state.source,
                        e.state.bundle_id.clone(),
                        e.state.artwork_key.clone(),
                        e.state.media_url.clone(),
                    )
                })
                .collect()
        } else {
            Vec::new()
        };

        if playing_procs.is_empty() && paused_browser_checks.is_empty() {
            self.ivars().media_poll_in_flight.set(false);
            if !self.ivars().sources.borrow().is_empty()
                || self.ivars().last_track.borrow().has_track()
            {
                self.reconcile_polled_states(Vec::new(), Vec::new());
            }
            return;
        }

        // When closed & source set unchanged, run every 2nd tick (2.0s) so pausing outside Notch
        // still reflects on the closed Notch within ~1-2s while keeping CPU minimal;
        // when expanded, run every 1.0s (~15ms AX check) so external pauses sync almost instantly!
        let live_bids: Vec<String> = self
            .ivars()
            .sources
            .borrow()
            .iter()
            .filter(|e| e.state.is_playing)
            .map(|e| e.state.bundle_id.clone())
            .collect();
        let same_set = playing_procs.len() == live_bids.len()
            && playing_procs
                .iter()
                .all(|p| live_bids.contains(&p.bundle_id));
        if !force && !expanded && paused_browser_checks.is_empty() && same_set {
            let tick = self.ivars().closed_browser_tick.get().wrapping_add(1);
            self.ivars().closed_browser_tick.set(tick);
            if tick % 2 != 0 {
                self.ivars().media_poll_in_flight.set(false);
                return;
            }
        }

        let weak_ctrl = SendWeakObj(Weak::new(self));
        std::thread::spawn(move || {
            let states = media::poll_all_playing_background(&playing_procs, &prev_keys);
            let mut dead_bundle_ids = Vec::new();
            for (src, bid, art_key, media_url) in paused_browser_checks {
                if !media::browser_paused_track_still_open(src, &art_key, &media_url) {
                    dead_bundle_ids.push(bid);
                }
            }
            let delivery = Box::new(MediaPollDelivery {
                controller: weak_ctrl,
                states,
                dead_bundle_ids,
            });
            let ctx = Box::into_raw(delivery) as *mut c_void;
            unsafe {
                dispatch_async_f(
                    &_dispatch_main_q as *const c_void,
                    ctx,
                    apply_media_poll_on_main,
                );
            }
        });
    }

    fn apply_polled_media_states(
        &self,
        mut states: Vec<NowPlayingState>,
        dead_bundle_ids: Vec<String>,
    ) {
        self.ivars().media_poll_in_flight.set(false);

        // Decode any new artwork bytes on main thread and cache images + accents
        if !states.is_empty() {
            let mut art_cache = self.ivars().artwork_cache.borrow_mut();
            let mut acc_cache = self.ivars().accent_cache.borrow_mut();
            if art_cache.len() > 32 {
                art_cache.clear();
                acc_cache.clear();
            }

            for st in &mut states {
                if let Some(ref bytes) = st.artwork_bytes {
                    let ns_data = NSData::with_bytes(bytes);
                    if let Some(img) = NSImage::initWithData(objc2::AnyThread::alloc(), &ns_data) {
                        let accent = media::extract_accent_color(&img);
                        st.accent_rgb = accent;
                        art_cache.insert(st.artwork_key.clone(), img);
                        acc_cache.insert(st.artwork_key.clone(), accent);
                    }
                    st.artwork_bytes = None;
                } else if let Some(&cached_accent) = acc_cache.get(&st.artwork_key) {
                    st.accent_rgb = cached_accent;
                } else if st.pid > 0 {
                    if let Some(icon) =
                        NSRunningApplication::runningApplicationWithProcessIdentifier(st.pid)
                            .and_then(|a| a.icon())
                    {
                        let accent = media::extract_accent_color(&icon);
                        st.accent_rgb = accent;
                        art_cache.insert(st.artwork_key.clone(), icon);
                        acc_cache.insert(st.artwork_key.clone(), accent);
                    }
                }
            }
        }

        self.reconcile_polled_states(states, dead_bundle_ids);

        if self.ivars().poll_again_after_flight.replace(false) {
            self.trigger_background_media_poll(true);
        }
    }

    /// Reconcile CoreAudio polled live states into our stable-ordered `sources` list
    /// while respecting the 3.0s Play/Pause transition grace window (zero row jumping,
    /// zero premature deletion on Play, zero flicker while CoreAudio drains on Pause!).
    fn reconcile_polled_states(
        &self,
        polled: Vec<NowPlayingState>,
        dead_bundle_ids: Vec<String>,
    ) {
        let mtm = MainThreadMarker::from(self);
        const TRANSITION_GRACE: Duration = Duration::from_secs(3);

        {
            let mut sources = self.ivars().sources.borrow_mut();
            reconcile_source_entries(&mut sources, polled, &dead_bundle_ids, TRANSITION_GRACE);
        }

        self.prune_terminated_sources();
        self.sync_last_track_and_detail_pin();

        if !self.any_volume_slider_dragging() {
            self.refresh_media_ui(mtm);
        }
        self.refresh_compact_ui();
        self.sync_closed_frame_if_needed();
    }

    fn sync_pomodoro_caffeinate_link(&self) {
        let focus_running = self.ivars().timer_engine.borrow().is_pomodoro_focus_running();
        self.ivars()
            .caffeinate
            .borrow_mut()
            .set_pomodoro_linked(focus_running);
    }

    fn sync_app_trigger_state(&self) -> bool {
        let has_triggers = !self.ivars().caffeinate.borrow().policy().trigger_apps.is_empty();
        if !has_triggers {
            return self.ivars().caffeinate.borrow_mut().sync_running_triggers(&[]);
        }
        let running_bids: Vec<String> = NSWorkspace::sharedWorkspace()
            .runningApplications()
            .iter()
            .filter(|a| !a.isTerminated())
            .filter_map(|a| a.bundleIdentifier().map(|s| s.to_string()))
            .collect();
        self.ivars()
            .caffeinate
            .borrow_mut()
            .sync_running_triggers(&running_bids)
    }

    fn show_app_trigger_menu(&self, mtm: MainThreadMarker) {
        let menu = NSMenu::new(mtm);
        let configured = self.ivars().caffeinate.borrow().policy().trigger_apps.clone();

        // Collect all running Regular apps + any currently configured trigger apps
        let mut entries: Vec<(String, String)> = Vec::new();
        for app in NSWorkspace::sharedWorkspace().runningApplications().iter() {
            if app.activationPolicy() != NSApplicationActivationPolicy::Regular || app.isTerminated()
            {
                continue;
            }
            let Some(bid) = app.bundleIdentifier().map(|s| s.to_string()) else {
                continue;
            };
            if is_tachyon_or_legacy_bundle_id(&bid) {
                continue;
            }
            let name = app
                .localizedName()
                .map(|s| s.to_string())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| bid.clone());
            if !entries.iter().any(|(b, _)| b == &bid) {
                entries.push((bid, name));
            }
        }
        for t in &configured {
            if !entries.iter().any(|(b, _)| b == &t.bundle_id) {
                entries.push((t.bundle_id.clone(), t.name.clone()));
            }
        }
        entries.sort_by(|a, b| a.1.to_lowercase().cmp(&b.1.to_lowercase()));

        let hdr = unsafe {
            NSMenuItem::initWithTitle_action_keyEquivalent(
                mtm.alloc(),
                &NSString::from_str(NotchMsg::TriggerMenuHeader.t()),
                None,
                &NSString::from_str(""),
            )
        };
        hdr.setEnabled(false);
        menu.addItem(&hdr);

        for (idx, (bid, name)) in entries.iter().enumerate() {
            let checked = configured.iter().any(|t| &t.bundle_id == bid);
            let label = if checked {
                format!("✓ {name}")
            } else {
                format!("   {name}")
            };
            let mi = unsafe {
                NSMenuItem::initWithTitle_action_keyEquivalent(
                    mtm.alloc(),
                    &NSString::from_str(&label),
                    Some(sel!(onToggleTriggerAppItem:)),
                    &NSString::from_str(""),
                )
            };
            mi.setTag(idx as isize);
            unsafe { mi.setTarget(Some(self)) };
            menu.addItem(&mi);
        }

        if !configured.is_empty() {
            menu.addItem(&NSMenuItem::separatorItem(mtm));
            let clear_mi = unsafe {
                NSMenuItem::initWithTitle_action_keyEquivalent(
                    mtm.alloc(),
                    &NSString::from_str(NotchMsg::TriggerMenuClear.t()),
                    Some(sel!(onClearTriggerApps:)),
                    &NSString::from_str(""),
                )
            };
            unsafe { clear_mi.setTarget(Some(self)) };
            menu.addItem(&clear_mi);
        }

        *self.ivars().trigger_menu_apps.borrow_mut() = entries;

        if let Some(btn) = self.ivars().opt_app_trigger_btn.borrow().as_ref() {
            let _ = menu.popUpMenuPositioningItem_atLocation_inView(
                None,
                CGPoint::new(0.0, -4.0),
                Some(btn),
            );
        }
    }

    fn tick_timers_and_caffeinate(&self, mtm: MainThreadMarker) {
        let timer_was_running = self.ivars().timer_engine.borrow().any_running();
        let caff_had_countdown = self.ivars().caffeinate.borrow().remaining_secs().is_some();
        let caff_active_or_guard = {
            let caff = self.ivars().caffeinate.borrow();
            caff.policy().stop_on_low_battery
                && (caff.is_effectively_active() || !caff.policy().trigger_apps.is_empty())
        };

        // Check low-battery safety guard once every 30s (only while Awake/triggers are in use!)
        let mut battery_stopped_pct: Option<u32> = None;
        if caff_active_or_guard {
            let tick = self.ivars().battery_check_tick.get().wrapping_add(1);
            self.ivars().battery_check_tick.set(tick);
            if tick % 30 == 1 {
                if let Some(batt) = power::read_battery_status() {
                    battery_stopped_pct = self
                        .ivars()
                        .caffeinate
                        .borrow_mut()
                        .apply_battery_status(batt);
                }
            }
        }

        // Clear stale 15-second completion banner automatically
        let expired_notice = self
            .ivars()
            .timer_notice
            .borrow()
            .as_ref()
            .is_some_and(|(_, ts)| ts.elapsed() > Duration::from_secs(15));
        if expired_notice {
            *self.ivars().timer_notice.borrow_mut() = None;
            if self.ivars().expanded.get() && self.ivars().active_tab.get() == NotchTab::Timer {
                self.refresh_timer_ui();
            }
        }

        if let Some(pct) = battery_stopped_pct {
            let lang = tachyon_i18n::current_lang();
            let ev = format_low_battery_paused_event(pct, lang);
            timer::send_timer_notification(mtm, &ev);
            *self.ivars().timer_notice.borrow_mut() =
                Some((format_low_battery_badge(pct, lang), Instant::now()));
            self.refresh_header_caffeinate_btn();
            if self.ivars().expanded.get() && self.ivars().active_tab.get() == NotchTab::Timer {
                self.refresh_timer_ui();
            }
            self.refresh_compact_ui();
            self.sync_closed_frame_if_needed();
        }

        if !timer_was_running && !caff_had_countdown {
            return;
        }

        let events = self.ivars().timer_engine.borrow_mut().tick_1s();
        let caff_expired = self.ivars().caffeinate.borrow_mut().tick_1s();

        if !events.is_empty() {
            self.sync_pomodoro_caffeinate_link();
            for ev in &events {
                timer::send_timer_notification(mtm, ev);
                *self.ivars().timer_notice.borrow_mut() = Some((ev.title.clone(), Instant::now()));
            }
        }
        if caff_expired {
            let ev = format_awake_ended_event(tachyon_i18n::current_lang());
            timer::send_timer_notification(mtm, &ev);
            *self.ivars().timer_notice.borrow_mut() = Some((ev.title, Instant::now()));
        }

        self.refresh_header_caffeinate_btn();
        if self.ivars().expanded.get() && self.ivars().active_tab.get() == NotchTab::Timer {
            self.refresh_timer_ui();
        }
        self.refresh_compact_ui();
        self.sync_closed_frame_if_needed();
    }

    fn compact_status(&self) -> Option<CompactStatus> {
        let engine = self.ivars().timer_engine.borrow();
        let caff = self.ivars().caffeinate.borrow();
        timer::resolve_compact_status(&engine, &caff)
    }

    fn is_compact_media_playing(&self) -> bool {
        let playing_any = self
            .ivars()
            .sources
            .borrow()
            .iter()
            .any(|e| e.state.is_playing);
        playing_any && self.current_detail_state().has_track()
    }

    fn compact_wing_width(&self) -> f64 {
        let playing = self.is_compact_media_playing();
        let shelf_non_empty = !self.ivars().shelf_store.borrow().items.is_empty();
        let status = self.compact_status();
        compute_compact_wing_width(playing, shelf_non_empty, status.as_ref())
    }

    fn sync_closed_frame_if_needed(&self) {
        if self.ivars().expanded.get() {
            return;
        }
        let geom = self.ivars().geom.get();
        let next_w = self.compact_wing_width();
        let prev_w = self.ivars().last_compact_wing_w.get();
        let target_panel_w = closed_rect_for(geom, next_w).size.width;
        let actual_panel_w = self.ivars().panel.frame().size.width;
        if (next_w - prev_w).abs() > 0.5 || (target_panel_w - actual_panel_w).abs() > 0.5 {
            self.apply_panel_frame(false, true);
        }
    }

    fn remember_frontmost_app(&self) {
        let self_pid = std::process::id() as i32;
        if let Some(app) = NSWorkspace::sharedWorkspace().frontmostApplication() {
            let pid = app.processIdentifier();
            if pid > 0 && pid != self_pid {
                self.ivars().prev_frontmost_pid.set(pid);
            }
        }
    }

    fn restore_frontmost_app(&self) {
        let pid = self.ivars().prev_frontmost_pid.replace(0);
        if pid > 0 {
            if let Some(app) = NSRunningApplication::runningApplicationWithProcessIdentifier(pid) {
                if !app.isTerminated() {
                    #[allow(deprecated)]
                    let _ = app.activateWithOptions(
                        NSApplicationActivationOptions::ActivateIgnoringOtherApps,
                    );
                }
            }
        }
    }

    fn schedule_display_off_after_idle(&self) {
        self.cancel_sleep_display_timer();
        self.ivars().sleep_disp_wait_ticks.set(0);
        let t = unsafe {
            NSTimer::scheduledTimerWithTimeInterval_target_selector_userInfo_repeats(
                0.15,
                self,
                sel!(onSleepDisplayTimerFired:),
                None,
                true,
            )
        };
        *self.ivars().sleep_disp_timer.borrow_mut() = Some(t);
    }

    fn cancel_sleep_display_timer(&self) {
        if let Some(t) = self.ivars().sleep_disp_timer.borrow_mut().take() {
            t.invalidate();
        }
    }

    fn set_expanded(&self, mtm: MainThreadMarker, expanded: bool, animate: bool) {
        let prev = self.ivars().expanded.replace(expanded);
        self.cancel_open_timer();
        if !expanded {
            self.cancel_close_timer();
            self.stop_dismiss_monitors();
        } else {
            if !prev {
                self.remember_frontmost_app();
            }
            self.ivars().volume_bridge.borrow_mut().reload_from_disk();
            self.start_dismiss_monitors();
            // When nothing is playing in Media and Timer/Pomodoro/Awake is active,
            // open straight to the relevant Timer sub-tab for zero wasted clicks!
            if self.ivars().active_tab.get() == NotchTab::Media
                && self.ivars().sources.borrow().is_empty()
            {
                if let Some(st) = self.compact_status() {
                    self.ivars().active_tab.set(NotchTab::Timer);
                    let sub = match st.icon_symbol {
                        "flame.fill" | "leaf.fill" => TimerSubTab::Pomodoro,
                        "timer" => TimerSubTab::Timer,
                        _ => TimerSubTab::Awake,
                    };
                    self.ivars().timer_sub_tab.set(sub);
                }
            }
        }

        if let Some(exp) = self.ivars().expanded_root.borrow().as_ref() {
            exp.setHidden(!expanded);
        }
        if expanded {
            self.sync_tab_visibility(mtm);
            self.refresh_header_caffeinate_btn();
            self.refresh_media_ui(mtm);
            self.refresh_timer_ui();
            self.refresh_shelf_ui(mtm);
            self.trigger_background_media_poll(true);
            // Make Notch key while expanded so keyboard shortcuts (Tab / ←→ / ⌃Tab / Space / Esc)
            // work immediately and swallow keys cleanly without leaking to background apps.
            let cur_app = NSRunningApplication::currentApplication();
            #[allow(deprecated)]
            let _ = cur_app
                .activateWithOptions(NSApplicationActivationOptions::ActivateIgnoringOtherApps);
            NSApplication::sharedApplication(mtm).activate();
            self.ivars().panel.makeKeyAndOrderFront(None);
        } else if prev {
            self.ivars().panel.orderFrontRegardless();
            self.restore_frontmost_app();
        }
        self.refresh_compact_ui();
        self.ivars().panel.setHasShadow(expanded);

        if prev != expanded || !animate {
            self.apply_panel_frame(expanded, animate);
        }
    }

    fn apply_panel_frame(&self, expanded: bool, animate: bool) {
        let geom = self.ivars().geom.get();
        let wing_each = self.compact_wing_width();
        self.ivars().last_compact_wing_w.set(wing_each);
        let target_rect = if expanded {
            CGRect::new(
                CGPoint::new(
                    geom.center_x - EXPANDED_W / 2.0,
                    geom.screen_top_y - EXPANDED_H,
                ),
                CGSize::new(EXPANDED_W, EXPANDED_H),
            )
        } else {
            closed_rect_for(geom, wing_each)
        };

        if let Some(surface) = self.ivars().surface.borrow().as_ref() {
            surface.set_visual_state(
                expanded,
                if expanded { EAR_EXPANDED } else { EAR_CLOSED },
                if expanded { 22.0 } else { 11.5 },
            );
        }

        if animate {
            let panel = self.ivars().panel.clone();
            let surface_opt = self.ivars().surface.borrow().clone();
            let block = RcBlock::new(move |ctx: NonNull<NSAnimationContext>| {
                let ctx_ref = unsafe { ctx.as_ref() };
                ctx_ref.setDuration(if expanded { 0.24 } else { 0.19 });
                ctx_ref.setAllowsImplicitAnimation(true);
                let timing = CAMediaTimingFunction::functionWithControlPoints(
                    0.22, 1.0, 0.36, 1.0,
                );
                ctx_ref.setTimingFunction(Some(&timing));
                let animator: Retained<NSPanel> = unsafe { msg_send![&*panel, animator] };
                animator.setFrame_display(target_rect, true);
            });
            let done = RcBlock::new(move || {
                if let Some(ref s) = surface_opt {
                    s.setFrame(CGRect::new(CGPoint::new(0.0, 0.0), target_rect.size));
                    s.setNeedsDisplay(true);
                }
            });
            NSAnimationContext::runAnimationGroup_completionHandler(&block, Some(&done));
        } else {
            self.ivars().panel.setFrame_display(target_rect, true);
            if let Some(surface) = self.ivars().surface.borrow().as_ref() {
                surface.setFrame(CGRect::new(CGPoint::new(0.0, 0.0), target_rect.size));
                surface.setNeedsDisplay(true);
            }
        }

        if !expanded {
            self.layout_compact_wings(target_rect.size.width, geom.height);
        }
    }

    fn layout_compact_wings(&self, w: f64, h: f64) {
        let playing = self.is_compact_media_playing();
        let status = self.compact_status();
        let frames = compute_compact_wing_frames(w, h, playing, status.as_ref());

        if let Some(art) = self.ivars().compact_art.borrow().as_ref() {
            art.setFrame(frames.art);
        }
        if let Some(viz) = self.ivars().compact_viz.borrow().as_ref() {
            viz.setFrame(frames.viz);
        }
        if let Some(dot) = self.ivars().compact_shelf_dot.borrow().as_ref() {
            dot.setFrame(frames.shelf_dot);
        }
        if let Some(icon) = self.ivars().compact_mode_icon.borrow().as_ref() {
            icon.setFrame(frames.mode_icon);
        }
        if let Some(lbl) = self.ivars().compact_time_lbl.borrow().as_ref() {
            lbl.setFrame(frames.time_lbl);
        }
        if let Some(caff) = self.ivars().compact_caff_dot.borrow().as_ref() {
            caff.setFrame(frames.caff_dot);
        }
    }

    fn refresh_compact_ui(&self) {
        let expanded = self.ivars().expanded.get();
        let np = self.current_detail_state();
        let playing = self.is_compact_media_playing();
        let shelf_count = self.ivars().shelf_store.borrow().items.len();
        let status = self.compact_status();
        let has_time = status.as_ref().is_some_and(|s| s.time_text.is_some());

        if !expanded {
            let geom = self.ivars().geom.get();
            let wing = self.compact_wing_width();
            let w = closed_rect_for(geom, wing).size.width;
            self.layout_compact_wings(w, geom.height);
        }

        if let Some(art) = self.ivars().compact_art.borrow().as_ref() {
            art.setHidden(expanded || !playing);
            if playing {
                let img = self.image_for_state(&np);
                art.setImage(img.as_deref());
            }
        }
        if let Some(viz) = self.ivars().compact_viz.borrow().as_ref() {
            let show_viz = !expanded && playing && !has_time;
            viz.set_accent(np.accent_rgb);
            viz.setHidden(!show_viz);
            viz.set_animating(show_viz);
        }
        if let Some(icon) = self.ivars().compact_mode_icon.borrow().as_ref() {
            if let Some(ref st) = status {
                icon.setHidden(expanded);
                if !expanded {
                    if let Some(img) = NSImage::imageWithSystemSymbolName_accessibilityDescription(
                        &NSString::from_str(st.icon_symbol),
                        None,
                    ) {
                        img.setTemplate(true);
                        icon.setImage(Some(&img));
                    }
                    let (r, g, b) = st.accent_rgb;
                    let a = if st.paused { 0.58 } else { 0.96 };
                    icon.setContentTintColor(Some(&NSColor::colorWithSRGBRed_green_blue_alpha(
                        r, g, b, a,
                    )));
                }
            } else {
                icon.setHidden(true);
            }
        }
        if let Some(lbl) = self.ivars().compact_time_lbl.borrow().as_ref() {
            if let Some(ref st) = status {
                if let Some(ref text) = st.time_text {
                    lbl.setHidden(expanded);
                    if !expanded {
                        lbl.setStringValue(&NSString::from_str(text));
                        let (r, g, b) = st.accent_rgb;
                        let a = if st.paused { 0.58 } else { 0.96 };
                        lbl.setTextColor(Some(&NSColor::colorWithSRGBRed_green_blue_alpha(
                            r, g, b, a,
                        )));
                    }
                } else {
                    // Unlimited Caffeinate: icon only, NEVER show time text!
                    lbl.setHidden(true);
                }
            } else {
                lbl.setHidden(true);
            }
        }
        if let Some(caff) = self.ivars().compact_caff_dot.borrow().as_ref() {
            let show_caff = !expanded && status.as_ref().is_some_and(|s| s.secondary_caffeinate);
            caff.setHidden(!show_caff);
        }
        if let Some(dot) = self.ivars().compact_shelf_dot.borrow().as_ref() {
            let show_dot = !expanded && !playing && !has_time && shelf_count > 0;
            dot.setHidden(!show_dot);
            if show_dot {
                dot.setStringValue(&NSString::from_str(&format!("{shelf_count}")));
            }
        }
        if let Some(surface) = self.ivars().surface.borrow().as_ref() {
            let accent = if playing {
                np.accent_rgb
            } else if let Some(ref st) = status {
                st.accent_rgb
            } else {
                np.accent_rgb
            };
            surface.set_accent(accent);
        }
    }

    fn refresh_localized_ui(&self, mtm: MainThreadMarker) {
        if let Some(btn) = self.ivars().tab_timer_btn.borrow().as_ref() {
            btn.setToolTip(Some(&NSString::from_str(NotchMsg::TabFocusTooltip.t())));
        }
        if let Some(btn) = self.ivars().pin_btn.borrow().as_ref() {
            btn.setToolTip(Some(&NSString::from_str(NotchMsg::HeaderPinTooltip.t())));
        }
        if let Some(btn) = self.ivars().art_btn.borrow().as_ref() {
            btn.setToolTip(Some(&NSString::from_str(
                NotchMsg::ArtworkFocusTooltip.t(),
            )));
        }
        if let Some(btn) = self.ivars().detail_dismiss_btn.borrow().as_ref() {
            btn.setToolTip(Some(&NSString::from_str(NotchMsg::RemovePausedTrack.t())));
        }
        if let Some(btn) = self.ivars().ax_hint_btn.borrow().as_ref() {
            btn.setTitle(&NSString::from_str(NotchMsg::EnableAxDetailHint.t()));
        }
        if let Some(btn) = self.ivars().detail_mute_btn.borrow().as_ref() {
            btn.setToolTip(Some(&NSString::from_str(
                NotchMsg::VolumeMuteAppTooltip.t(),
            )));
        }
        if let Some(slider) = self.ivars().detail_vol_slider.borrow().as_ref() {
            slider.setToolTip(Some(&NSString::from_str(
                NotchMsg::VolumeDetailSliderTooltip.t(),
            )));
        }
        if let Some(lbl) = self.ivars().shelf_empty_lbl.borrow().as_ref() {
            lbl.setStringValue(&NSString::from_str(NotchMsg::ShelfEmptyPrompt.t()));
        }
        if let Some(btn) = self.ivars().airdrop_btn.borrow().as_ref() {
            btn.setTitle(&NSString::from_str(NotchMsg::AirDropTitle.t()));
            btn.setToolTip(Some(&NSString::from_str(NotchMsg::AirDropTooltip.t())));
        }
        if let Some(btn) = self.ivars().sub_timer_btn.borrow().as_ref() {
            btn.setTitle(&NSString::from_str(NotchMsg::SubTabTimer.t()));
        }
        if let Some(btn) = self.ivars().sub_pomo_btn.borrow().as_ref() {
            btn.setTitle(&NSString::from_str(NotchMsg::SubTabPomodoro.t()));
        }
        if let Some(btn) = self.ivars().sub_awake_btn.borrow().as_ref() {
            btn.setTitle(&NSString::from_str(NotchMsg::SubTabAwake.t()));
        }
        if let Some(btn) = self.ivars().timer_reset_btn.borrow().as_ref() {
            btn.setTitle(&NSString::from_str(NotchMsg::BtnReset.t()));
        }
        if let Some(btn) = self.ivars().pomo_skip_btn.borrow().as_ref() {
            btn.setTitle(&NSString::from_str(NotchMsg::BtnSkip.t()));
        }
        if let Some(btn) = self.ivars().pomo_reset_btn.borrow().as_ref() {
            btn.setTitle(&NSString::from_str(NotchMsg::BtnReset.t()));
        }
        if let Some(btn) = self.ivars().pomo_awake_chip_btn.borrow().as_ref() {
            btn.setToolTip(Some(&NSString::from_str(NotchMsg::AutoAwakeTooltip.t())));
        }
        if let Some(btn) = self.ivars().sleep_disp_btn.borrow().as_ref() {
            btn.setTitle(&NSString::from_str(NotchMsg::BtnScreenOff.t()));
        }
        if let Some(btn) = self.ivars().opt_allow_display_btn.borrow().as_ref() {
            btn.setToolTip(Some(&NSString::from_str(
                NotchMsg::OptAllowDisplaySleepTooltip.t(),
            )));
        }
        if let Some(btn) = self.ivars().opt_lid_ac_btn.borrow().as_ref() {
            btn.setToolTip(Some(&NSString::from_str(
                NotchMsg::OptLidClosedAcTooltip.t(),
            )));
        }
        if let Some(btn) = self.ivars().opt_low_batt_btn.borrow().as_ref() {
            btn.setToolTip(Some(&NSString::from_str(
                NotchMsg::OptLowBatteryTooltip.t(),
            )));
        }
        if let Some(btn) = self.ivars().opt_disk_btn.borrow().as_ref() {
            btn.setToolTip(Some(&NSString::from_str(
                NotchMsg::OptDiskAwakeTooltip.t(),
            )));
        }
        if let Some(btn) = self.ivars().opt_pomo_awake_btn.borrow().as_ref() {
            btn.setToolTip(Some(&NSString::from_str(NotchMsg::OptOnFocusTooltip.t())));
        }
        if let Some(btn) = self.ivars().opt_app_trigger_btn.borrow().as_ref() {
            btn.setToolTip(Some(&NSString::from_str(
                NotchMsg::OptAppTriggerTooltip.t(),
            )));
        }

        // Force multi-source list cards to rebuild with updated localized labels & tooltips.
        *self.ivars().last_list_sig.borrow_mut() = None;
        self.refresh_header_caffeinate_btn();
        self.refresh_timer_ui();
        self.refresh_media_ui(mtm);
        self.refresh_shelf_ui(mtm);
        self.refresh_key_hint();
        self.sync_all_volume_widgets();
    }

    fn refresh_header_caffeinate_btn(&self) {
        let caff = self.ivars().caffeinate.borrow();
        let active = caff.is_effectively_active();
        let lang = tachyon_i18n::current_lang();
        if let Some(btn) = self.ivars().caffeinate_btn.borrow().as_ref() {
            btn.set_selected(active);
            if active {
                btn.set_accent_rgb(Some(tokens::RGB_ACCENT_AMBER));
                btn.setContentTintColor(Some(&tokens::accent_amber()));
                let dur_desc = match caff.remaining_secs() {
                    Some(s) => format_awake_remaining_desc(&timer::format_countdown(s), lang),
                    None if caff.is_manual_active() => "∞".to_string(),
                    None if caff.active_trigger_app_name().is_some() => format_awake_app_desc(
                        caff.active_trigger_app_name().unwrap_or_default(),
                        lang,
                    ),
                    None => NotchMsg::PhaseFocus.text(lang).to_string(),
                };
                btn.setToolTip(Some(&NSString::from_str(&format_awake_header_on_tooltip(
                    &dur_desc,
                    &caff.policy().short_summary(),
                    lang,
                ))));
            } else {
                btn.set_accent_rgb(None);
                btn.setContentTintColor(Some(&NSColor::colorWithCalibratedWhite_alpha(1.0, 0.58)));
                btn.setToolTip(Some(&NSString::from_str(
                    NotchMsg::HeaderKeepAwakeOffTooltip.text(lang),
                )));
            }
        }
    }

    fn refresh_timer_ui(&self) {
        let sub = self.ivars().timer_sub_tab.get();
        let eng = self.ivars().timer_engine.borrow();
        let caff = self.ivars().caffeinate.borrow();
        let notice = self.ivars().timer_notice.borrow().clone();
        let lang = tachyon_i18n::current_lang();

        // Update header `Focus` tab label when actively running
        if let Some(tab) = self.ivars().tab_timer_btn.borrow().as_ref() {
            let title = if eng.pomo_state == TimerRunState::Running {
                timer::format_countdown(eng.pomo_remaining_secs)
            } else if eng.timer_state == TimerRunState::Running {
                timer::format_countdown(eng.timer_remaining_secs)
            } else {
                NotchMsg::TabFocus.text(lang).to_string()
            };
            tab.setTitle(&NSString::from_str(&title));
        }

        // Sub-tab pills
        for (btn_opt, tab_kind, rgb) in [
            (
                self.ivars().sub_timer_btn.borrow(),
                TimerSubTab::Timer,
                tokens::RGB_ACCENT_CYAN,
            ),
            (
                self.ivars().sub_pomo_btn.borrow(),
                TimerSubTab::Pomodoro,
                eng.pomo_phase.accent_rgb(),
            ),
            (
                self.ivars().sub_awake_btn.borrow(),
                TimerSubTab::Awake,
                tokens::RGB_ACCENT_AMBER,
            ),
        ] {
            if let Some(b) = btn_opt.as_ref() {
                let sel = sub == tab_kind;
                b.set_selected(sel);
                b.set_accent_rgb(if sel { Some(rgb) } else { None });
                let tint = if sel {
                    NSColor::whiteColor()
                } else {
                    NSColor::colorWithCalibratedWhite_alpha(1.0, 0.56)
                };
                b.setContentTintColor(Some(&tint));
            }
        }

        // Right-aligned live status / completion badge
        if let Some(badge) = self.ivars().timer_status_badge.borrow().as_ref() {
            if let Some((ref msg, _)) = notice {
                badge.setStringValue(&NSString::from_str(&format!("✓ {msg}")));
                badge.setTextColor(Some(&tokens::accent_green()));
            } else {
                let (txt, color) = match sub {
                    TimerSubTab::Timer => match eng.timer_state {
                        TimerRunState::Running => (
                            NotchMsg::StatusRunning.text(lang).to_string(),
                            tokens::accent_cyan(),
                        ),
                        TimerRunState::Paused => (
                            NotchMsg::StatusPaused.text(lang).to_string(),
                            NSColor::colorWithCalibratedWhite_alpha(1.0, 0.52),
                        ),
                        TimerRunState::Idle => (
                            String::new(),
                            NSColor::colorWithCalibratedWhite_alpha(1.0, 0.44),
                        ),
                    },
                    TimerSubTab::Pomodoro => {
                        let (r, g, b) = eng.pomo_phase.accent_rgb();
                        let state_str = match eng.pomo_state {
                            TimerRunState::Running => eng.pomo_phase.label_for(lang).to_string(),
                            TimerRunState::Paused => format!(
                                "{} · {}",
                                eng.pomo_phase.label_for(lang),
                                NotchMsg::StatusPaused.text(lang)
                            ),
                            TimerRunState::Idle => String::new(),
                        };
                        (
                            state_str,
                            NSColor::colorWithSRGBRed_green_blue_alpha(r, g, b, 0.92),
                        )
                    }
                    TimerSubTab::Awake => {
                        if caff.is_effectively_active() {
                            (caff.policy().short_summary(), tokens::accent_amber())
                        } else {
                            (
                                String::new(),
                                NSColor::colorWithCalibratedWhite_alpha(1.0, 0.44),
                            )
                        }
                    }
                };
                badge.setStringValue(&NSString::from_str(&txt));
                badge.setTextColor(Some(&color));
            }
        }

        // Sub-pane visibility
        if let Some(p) = self.ivars().timer_subpane.borrow().as_ref() {
            p.setHidden(sub != TimerSubTab::Timer);
        }
        if let Some(p) = self.ivars().pomo_subpane.borrow().as_ref() {
            p.setHidden(sub != TimerSubTab::Pomodoro);
        }
        if let Some(p) = self.ivars().awake_subpane.borrow().as_ref() {
            p.setHidden(sub != TimerSubTab::Awake);
        }

        // Refresh Timer sub-pane
        if let Some(lbl) = self.ivars().timer_clock_lbl.borrow().as_ref() {
            lbl.setStringValue(&NSString::from_str(&timer::format_countdown(
                eng.timer_remaining_secs,
            )));
        }
        if let Some(fill) = self.ivars().timer_prog_fill.borrow().as_ref() {
            let w = (178.0 * eng.timer_progress()).clamp(0.0, 178.0);
            fill.setFrame(CGRect::new(CGPoint::new(0.0, 0.0), CGSize::new(w, 4.0)));
        }
        if let Some(btn) = self.ivars().timer_start_btn.borrow().as_ref() {
            let title = match eng.timer_state {
                TimerRunState::Running => NotchMsg::BtnPause.text(lang),
                TimerRunState::Paused => NotchMsg::BtnResume.text(lang),
                TimerRunState::Idle => NotchMsg::BtnStart.text(lang),
            };
            btn.setTitle(&NSString::from_str(title));
        }
        for (mins, btn) in self.ivars().timer_preset_btns.borrow().iter() {
            let active = eng.timer_total_secs == mins * 60;
            btn.set_selected(active);
            btn.set_accent_rgb(if active {
                Some(tokens::RGB_ACCENT_CYAN)
            } else {
                None
            });
        }

        // Refresh Pomodoro sub-pane
        let (pr, pg, pb) = eng.pomo_phase.accent_rgb();
        if let Some(lbl) = self.ivars().pomo_clock_lbl.borrow().as_ref() {
            lbl.setStringValue(&NSString::from_str(&timer::format_countdown(
                eng.pomo_remaining_secs,
            )));
        }
        if let Some(fill) = self.ivars().pomo_prog_fill.borrow().as_ref() {
            let w = (178.0 * eng.pomo_progress()).clamp(0.0, 178.0);
            fill.setFrame(CGRect::new(CGPoint::new(0.0, 0.0), CGSize::new(w, 4.0)));
            if let Some(l) = fill.layer() {
                let bg = NSColor::colorWithSRGBRed_green_blue_alpha(pr, pg, pb, 0.95).CGColor();
                l.setBackgroundColor(Some(&bg));
            }
        }
        if let Some(lbl) = self.ivars().pomo_phase_lbl.borrow().as_ref() {
            let cycle_pos = (eng.pomo_completed_focus % 4) as usize;
            let mut dots = String::new();
            for i in 0..4 {
                if i > 0 {
                    dots.push(' ');
                }
                dots.push(if i < cycle_pos { '●' } else { '○' });
            }
            lbl.setStringValue(&NSString::from_str(&format!(
                "{}  {}  ({})",
                eng.pomo_phase.label_for(lang),
                dots,
                eng.pomo_completed_focus
            )));
        }
        if let Some(btn) = self.ivars().pomo_start_btn.borrow().as_ref() {
            let title = match eng.pomo_state {
                TimerRunState::Running => NotchMsg::BtnPause.text(lang),
                TimerRunState::Paused => NotchMsg::BtnResume.text(lang),
                TimerRunState::Idle => match eng.pomo_phase {
                    PomodoroPhase::Focus => NotchMsg::BtnStart.text(lang),
                    PomodoroPhase::ShortBreak | PomodoroPhase::LongBreak => {
                        NotchMsg::BtnStartBreak.text(lang)
                    }
                },
            };
            btn.setTitle(&NSString::from_str(title));
            btn.set_accent_rgb(Some((pr, pg, pb)));
        }
        if let Some(b25) = self.ivars().pomo_preset_25_btn.borrow().as_ref() {
            let sel = eng.pomo_preset == PomodoroPreset::Classic25_5;
            b25.set_selected(sel);
            b25.set_accent_rgb(if sel { Some((pr, pg, pb)) } else { None });
        }
        if let Some(b50) = self.ivars().pomo_preset_50_btn.borrow().as_ref() {
            let sel = eng.pomo_preset == PomodoroPreset::Deep50_10;
            b50.set_selected(sel);
            b50.set_accent_rgb(if sel { Some((pr, pg, pb)) } else { None });
        }
        let pol = caff.policy();
        if let Some(chip) = self.ivars().pomo_awake_chip_btn.borrow().as_ref() {
            let on = pol.auto_awake_during_pomodoro;
            chip.set_selected(on);
            chip.set_accent_rgb(if on {
                Some(tokens::RGB_ACCENT_AMBER)
            } else {
                None
            });
            chip.setTitle(&NSString::from_str(NotchMsg::BtnAutoAwake.text(lang)));
            let tint = if on {
                tokens::accent_amber()
            } else {
                NSColor::colorWithCalibratedWhite_alpha(1.0, 0.58)
            };
            chip.setContentTintColor(Some(&tint));
        }

        // Refresh Awake (Caffeinate) sub-pane
        if let Some(btn) = self.ivars().awake_toggle_btn.borrow().as_ref() {
            let on = caff.is_effectively_active();
            btn.set_selected(on);
            if on {
                btn.set_accent_rgb(Some(tokens::RGB_ACCENT_AMBER));
                let prefix = NotchMsg::AwakeActivePrefix.text(lang);
                let title = match caff.remaining_secs() {
                    Some(s) => format!("{prefix} · {}", timer::format_countdown(s)),
                    None if caff.is_manual_active() => format!("{prefix} · ∞"),
                    None if caff.active_trigger_app_name().is_some() => {
                        let name = caff.active_trigger_app_name().unwrap_or("App");
                        let short: String = name.chars().take(10).collect();
                        format!("{prefix} · {short}")
                    }
                    None => NotchMsg::AwakeFocusSource.text(lang).to_string(),
                };
                btn.setTitle(&NSString::from_str(&title));
                btn.setContentTintColor(Some(&tokens::accent_amber()));
            } else {
                btn.set_accent_rgb(None);
                btn.setTitle(&NSString::from_str(NotchMsg::AwakeOff.text(lang)));
                btn.setContentTintColor(Some(&NSColor::colorWithCalibratedWhite_alpha(1.0, 0.68)));
            }
        }
        for (dur, btn) in self.ivars().awake_dur_btns.borrow().iter() {
            let sel = caff.duration() == *dur;
            btn.set_selected(sel);
            btn.set_accent_rgb(if sel {
                Some(tokens::RGB_ACCENT_AMBER)
            } else {
                None
            });
        }

        if let Some(btn) = self.ivars().sleep_disp_btn.borrow().as_ref() {
            let allow_disp = caff.can_sleep_display_while_awake();
            if btn.isEnabled() != allow_disp {
                btn.setEnabled(allow_disp);
            }
            if allow_disp {
                btn.set_accent_rgb(Some((0.42, 0.72, 1.0)));
                btn.setContentTintColor(Some(&NSColor::colorWithSRGBRed_green_blue_alpha(
                    0.66, 0.84, 1.0, 0.94,
                )));
                btn.setToolTip(Some(&NSString::from_str(
                    NotchMsg::ScreenOffEnabledTooltip.text(lang),
                )));
            } else {
                btn.set_accent_rgb(None);
                btn.setContentTintColor(Some(&NSColor::colorWithCalibratedWhite_alpha(1.0, 0.30)));
                btn.setToolTip(Some(&NSString::from_str(
                    NotchMsg::ScreenOffDisabledTooltip.text(lang),
                )));
            }
        }

        style_sleep_opt_btn(
            self.ivars().opt_allow_display_btn.borrow().as_deref(),
            pol.allow_display_sleep,
            NotchMsg::OptAllowDisplaySleep.text(lang),
        );
        if let Some(btn) = self.ivars().opt_allow_display_btn.borrow().as_ref() {
            let sym = if pol.allow_display_sleep {
                "moon.zzz.fill"
            } else {
                "moon.zzz"
            };
            if let Some(img) = NSImage::imageWithSystemSymbolName_accessibilityDescription(
                &NSString::from_str(sym),
                None,
            ) {
                img.setTemplate(true);
                btn.setImage(Some(&img));
            }
        }
        style_sleep_opt_btn(
            self.ivars().opt_lid_ac_btn.borrow().as_deref(),
            pol.prevent_lid_close_sleep_ac,
            NotchMsg::OptLidClosedAc.text(lang),
        );
        style_sleep_opt_btn(
            self.ivars().opt_low_batt_btn.borrow().as_deref(),
            pol.stop_on_low_battery,
            NotchMsg::OptLowBattery.text(lang),
        );
        style_sleep_opt_btn(
            self.ivars().opt_disk_btn.borrow().as_deref(),
            pol.prevent_disk_sleep,
            NotchMsg::OptDiskAwake.text(lang),
        );
        style_sleep_opt_btn(
            self.ivars().opt_pomo_awake_btn.borrow().as_deref(),
            pol.auto_awake_during_pomodoro,
            NotchMsg::OptOnFocus.text(lang),
        );
        let trig_count = pol.trigger_apps.len();
        let trig_label = if let Some(active_name) = caff.active_trigger_app_name() {
            let short: String = active_name.chars().take(10).collect();
            short
        } else if trig_count > 0 {
            format_trigger_apps_count(trig_count, lang)
        } else {
            NotchMsg::OptAppTrigger.text(lang).to_string()
        };
        style_sleep_opt_btn(
            self.ivars().opt_app_trigger_btn.borrow().as_deref(),
            trig_count > 0,
            &trig_label,
        );
    }

    fn sync_volume_widgets_for_key(&self, app_key: &str, pref: VolumePref) {
        if let Some(slider) = self.ivars().detail_vol_slider.borrow().as_ref() {
            if slider.tag_str() == app_key {
                sync_volume_slider(slider, pref);
                if let Some(btn) = self.ivars().detail_mute_btn.borrow().as_ref() {
                    style_volume_mute_button(btn, pref);
                }
                if let Some(lbl) = self.ivars().detail_vol_lbl.borrow().as_ref() {
                    style_volume_percent_label(lbl, pref);
                }
            }
        }
        for row in self.ivars().list_row_widgets.borrow().iter() {
            if row.bundle_id == app_key {
                sync_volume_slider(&row.slider, pref);
                style_volume_mute_button(&row.mute_btn, pref);
                style_volume_percent_label(&row.pct_lbl, pref);
            }
        }
    }

    fn sync_all_volume_widgets(&self) {
        let bridge = self.ivars().volume_bridge.borrow();
        if let Some(slider) = self.ivars().detail_vol_slider.borrow().as_ref() {
            let key = slider.tag_str();
            if !key.is_empty() {
                let pref = bridge.get(&key);
                sync_volume_slider(slider, pref);
                if let Some(btn) = self.ivars().detail_mute_btn.borrow().as_ref() {
                    style_volume_mute_button(btn, pref);
                }
                if let Some(lbl) = self.ivars().detail_vol_lbl.borrow().as_ref() {
                    style_volume_percent_label(lbl, pref);
                }
            }
        }
        for row in self.ivars().list_row_widgets.borrow().iter() {
            let pref = bridge.get(&row.bundle_id);
            sync_volume_slider(&row.slider, pref);
            style_volume_mute_button(&row.mute_btn, pref);
            style_volume_percent_label(&row.pct_lbl, pref);
        }
    }

    fn refresh_media_ui(&self, mtm: MainThreadMarker) {
        let expanded = self.ivars().expanded.get();
        let media_visible = expanded && self.ivars().active_tab.get() == NotchTab::Media;
        let sources = self.visible_list_sources();
        let show_list = sources.len() >= 2 && self.ivars().detail_bundle_id.borrow().is_none();
        let lang = tachyon_i18n::current_lang();

        // Update top-left tab pill (`‹ All (N)` / `‹ Back` when drilled into Detail Pane)
        if let Some(btn) = self.ivars().tab_media_btn.borrow().as_ref() {
            let pinned = self.ivars().detail_bundle_id.borrow();
            let live_count = sources.iter().filter(|s| s.is_playing).count();
            let title = if pinned.is_some() && sources.len() >= 2 {
                format_header_tab_all(sources.len(), lang)
            } else if pinned.is_some()
                && sources.iter().any(|s| Some(&s.bundle_id) != pinned.as_ref())
            {
                NotchMsg::TabBack.text(lang).to_string()
            } else if sources.len() >= 2 {
                if live_count == 0 {
                    format_header_tab_paused(sources.len(), lang)
                } else {
                    format_header_tab_media_count(sources.len(), lang)
                }
            } else {
                NotchMsg::TabMedia.text(lang).to_string()
            };
            btn.setTitle(&NSString::from_str(&title));
        }

        if let Some(list_sv) = self.ivars().list_scroll.borrow().as_ref() {
            list_sv.setHidden(!show_list);
        }
        if let Some(detail) = self.ivars().detail_container.borrow().as_ref() {
            detail.setHidden(show_list);
        }

        if show_list {
            if let Some(viz) = self.ivars().expanded_viz.borrow().as_ref() {
                viz.set_animating(false);
            }
            self.rebuild_source_list_cards_if_changed(mtm, &sources);
            return;
        }
        *self.ivars().last_list_sig.borrow_mut() = None;

        // === Detail Pane ===
        let np = self.current_detail_state();
        if let Some(lbl) = self.ivars().title_lbl.borrow().as_ref() {
            let t = if np.has_track() {
                np.title.as_str()
            } else {
                NotchMsg::NothingPlaying.text(lang)
            };
            lbl.setStringValue(&NSString::from_str(t));
        }
        if let Some(sub) = self.ivars().subtitle_lbl.borrow().as_ref() {
            let s = if np.has_track() {
                np.subtitle()
            } else {
                NotchMsg::NothingPlayingSubtitle.text(lang).to_string()
            };
            sub.setStringValue(&NSString::from_str(&s));
        }
        if let Some(app_lbl) = self.ivars().detail_app_lbl.borrow().as_ref() {
            let text = if np.has_track() {
                np.app_name.as_str()
            } else {
                ""
            };
            app_lbl.setStringValue(&NSString::from_str(text));
        }
        if let Some(art) = self.ivars().art_view.borrow().as_ref() {
            if let Some(img) = self.image_for_state(&np) {
                art.setImage(Some(&img));
            } else if let Some(sym) = NSImage::imageWithSystemSymbolName_accessibilityDescription(
                &NSString::from_str("music.note"),
                None,
            ) {
                sym.setTemplate(true);
                art.setImage(Some(&sym));
                art.setContentTintColor(Some(&NSColor::colorWithCalibratedWhite_alpha(1.0, 0.35)));
            }
        }
        if let Some(btn) = self.ivars().play_btn.borrow().as_ref() {
            let sym = if np.is_playing {
                "pause.fill"
            } else {
                "play.fill"
            };
            if let Some(img) = NSImage::imageWithSystemSymbolName_accessibilityDescription(
                &NSString::from_str(sym),
                None,
            ) {
                img.setTemplate(true);
                btn.setImage(Some(&img));
            }
        }
        if let Some(viz) = self.ivars().expanded_viz.borrow().as_ref() {
            viz.set_accent(np.accent_rgb);
            viz.setHidden(!np.has_track() || !np.is_playing);
            viz.set_animating(media_visible && np.is_playing);
        }
        if let Some(dismiss_btn) = self.ivars().detail_dismiss_btn.borrow().as_ref() {
            let show_dismiss = np.has_track() && !np.is_playing && !np.bundle_id.is_empty();
            dismiss_btn.setHidden(!show_dismiss);
            if show_dismiss {
                dismiss_btn.set_app_key(&np.bundle_id);
            }
        }

        let has_dur = np.duration_secs > 1.0;
        let show_ax_hint =
            np.source == MediaSource::WebApp && !has_dur && !tcc::is_accessibility_trusted();
        if let Some(hint) = self.ivars().ax_hint_btn.borrow().as_ref() {
            hint.setHidden(!show_ax_hint);
        }
        if let Some(bar) = self.ivars().scrub_bar.borrow().as_ref() {
            bar.setHidden(!has_dur);
            if has_dur {
                bar.set_progress(np.elapsed_secs / np.duration_secs, np.accent_rgb);
            }
        }
        if let Some(el) = self.ivars().elapsed_lbl.borrow().as_ref() {
            el.setHidden(!has_dur);
            if has_dur {
                el.setStringValue(&NSString::from_str(&fmt_time(np.elapsed_secs)));
            }
        }
        if let Some(du) = self.ivars().duration_lbl.borrow().as_ref() {
            du.setHidden(!has_dur);
            if has_dur {
                du.setStringValue(&NSString::from_str(&fmt_time(np.duration_secs)));
            }
        }

        // Inline per-app volume controls for the active app in Detail Pane
        let has_vol_target = np.has_track() && !np.bundle_id.is_empty();
        let pref = if has_vol_target {
            self.ivars().volume_bridge.borrow().get(&np.bundle_id)
        } else {
            VolumePref::default()
        };
        if let Some(btn) = self.ivars().detail_mute_btn.borrow().as_ref() {
            btn.setHidden(!has_vol_target);
            if has_vol_target {
                btn.set_app_key(&np.bundle_id);
                style_volume_mute_button(btn, pref);
            }
        }
        if let Some(slider) = self.ivars().detail_vol_slider.borrow().as_ref() {
            slider.setHidden(!has_vol_target);
            if has_vol_target {
                slider.set_tag_str(&np.bundle_id);
                sync_volume_slider(slider, pref);
            }
        }
        if let Some(lbl) = self.ivars().detail_vol_lbl.borrow().as_ref() {
            lbl.setHidden(!has_vol_target);
            if has_vol_target {
                style_volume_percent_label(lbl, pref);
            }
        }
    }

    fn rebuild_source_list_cards_if_changed(
        &self,
        mtm: MainThreadMarker,
        sources: &[NowPlayingState],
    ) {
        let needs_ax_banner = !tcc::is_accessibility_trusted()
            && sources.iter().any(|s| {
                matches!(
                    s.source,
                    MediaSource::WebApp | MediaSource::Safari | MediaSource::Chrome
                )
            });
        let sig = ListRenderSig {
            needs_ax_banner,
            items: sources
                .iter()
                .map(|s| {
                    (
                        s.bundle_id.clone(),
                        s.title.clone(),
                        s.list_subtitle(),
                        s.artwork_key.clone(),
                        s.is_playing,
                    )
                })
                .collect(),
        };
        if self.ivars().last_list_sig.borrow().as_ref() == Some(&sig) {
            // Identical cards -> keep existing subviews intact so 2.5s polls never interrupt clicks!
            self.sync_all_volume_widgets();
            return;
        }
        *self.ivars().last_list_sig.borrow_mut() = Some(sig);

        let Some(doc) = self.ivars().list_doc_view.borrow().clone() else {
            return;
        };
        let Some(scroll) = self.ivars().list_scroll.borrow().clone() else {
            return;
        };

        for v in doc.subviews().iter() {
            v.removeFromSuperview();
        }
        self.ivars().list_row_widgets.borrow_mut().clear();

        let view_w = scroll.bounds().size.width;
        let view_h = scroll.bounds().size.height;
        let pad_y = 4.0;
        let banner_h = if needs_ax_banner { 26.0 } else { 0.0 };
        let total_h = (sources.len() as f64 * LIST_CARD_H
            + sources.len().saturating_sub(1) as f64 * LIST_CARD_GAP
            + pad_y * 2.0
            + banner_h)
            .max(view_h);
        doc.setFrame(CGRect::new(
            CGPoint::new(0.0, 0.0),
            CGSize::new(view_w, total_h),
        ));

        let mut new_widgets = Vec::with_capacity(sources.len());
        let bridge = self.ivars().volume_bridge.borrow();

        for (idx, st) in sources.iter().enumerate() {
            let y = total_h - pad_y - LIST_CARD_H - idx as f64 * (LIST_CARD_H + LIST_CARD_GAP);
            let card = SourceListCardView::new(
                mtm,
                CGRect::new(CGPoint::new(0.0, y), CGSize::new(view_w, LIST_CARD_H)),
                &st.bundle_id,
                self,
                sel!(onSelectSourceCard:),
            );

            // 38x38 rounded artwork / app icon
            let art = NSImageView::initWithFrame(
                mtm.alloc(),
                CGRect::new(CGPoint::new(10.0, 10.0), CGSize::new(38.0, 38.0)),
            );
            art.setWantsLayer(true);
            art.setImageScaling(NSImageScaling::ScaleProportionallyUpOrDown);
            if let Some(l) = art.layer() {
                l.setCornerRadius(9.0);
                l.setMasksToBounds(true);
            }
            if let Some(img) = self.image_for_state(st) {
                art.setImage(Some(&img));
            }
            card.addSubview(&art);

            // Title + Artist · App (generous 172pt width on left)
            let title_color = if st.is_playing {
                NSColor::whiteColor()
            } else {
                NSColor::colorWithCalibratedWhite_alpha(1.0, 0.62)
            };
            let title_lbl = make_label(
                mtm,
                &st.title,
                CGRect::new(CGPoint::new(56.0, 31.0), CGSize::new(172.0, 18.0)),
                NSFont::systemFontOfSize_weight(12.5, 0.25),
                title_color,
            );
            title_lbl.setUsesSingleLineMode(true);
            title_lbl.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
            card.addSubview(&title_lbl);

            let sub_text = if st.is_playing {
                st.list_subtitle()
            } else {
                format_list_paused_subtitle(&st.app_name, tachyon_i18n::current_lang())
            };
            let sub_lbl = make_label(
                mtm,
                &sub_text,
                CGRect::new(CGPoint::new(56.0, 12.0), CGSize::new(172.0, 15.0)),
                NSFont::systemFontOfSize(10.5),
                NSColor::colorWithCalibratedWhite_alpha(1.0, 0.52),
            );
            sub_lbl.setUsesSingleLineMode(true);
            sub_lbl.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
            card.addSubview(&sub_lbl);

            // Right top row: Prev · Play/Pause · Next track buttons directly in the List View!
            let list_prev = NotchHoverButton::new(
                mtm,
                CGRect::new(CGPoint::new(266.0, 31.0), CGSize::new(24.0, 22.0)),
                11.0,
            );
            list_prev.set_app_key(&st.bundle_id);
            if let Some(img) = NSImage::imageWithSystemSymbolName_accessibilityDescription(
                &NSString::from_str("backward.end.fill"),
                Some(&NSString::from_str(NotchMsg::TransportPrev.t())),
            ) {
                img.setTemplate(true);
                list_prev.setImage(Some(&img));
            }
            list_prev.setContentTintColor(Some(&NSColor::colorWithCalibratedWhite_alpha(1.0, 0.78)));
            list_prev.setToolTip(Some(&NSString::from_str(NotchMsg::TransportPrev.t())));
            unsafe {
                list_prev.setTarget(Some(self));
                list_prev.setAction(Some(sel!(onListPrevClicked:)));
            }
            card.addSubview(&list_prev);

            let list_play = NotchHoverButton::new(
                mtm,
                CGRect::new(CGPoint::new(303.0, 30.0), CGSize::new(30.0, 24.0)),
                12.0,
            );
            list_play.set_app_key(&st.bundle_id);
            list_play.set_selected(true);
            style_list_play_button(&list_play, st.is_playing);
            list_play.setToolTip(Some(&NSString::from_str(NotchMsg::TransportPlayPause.t())));
            unsafe {
                list_play.setTarget(Some(self));
                list_play.setAction(Some(sel!(onListPlayPauseClicked:)));
            }
            card.addSubview(&list_play);

            let list_next = NotchHoverButton::new(
                mtm,
                CGRect::new(CGPoint::new(346.0, 31.0), CGSize::new(24.0, 22.0)),
                11.0,
            );
            list_next.set_app_key(&st.bundle_id);
            if let Some(img) = NSImage::imageWithSystemSymbolName_accessibilityDescription(
                &NSString::from_str("forward.end.fill"),
                Some(&NSString::from_str(NotchMsg::TransportNext.t())),
            ) {
                img.setTemplate(true);
                list_next.setImage(Some(&img));
            }
            list_next.setContentTintColor(Some(&NSColor::colorWithCalibratedWhite_alpha(1.0, 0.78)));
            list_next.setToolTip(Some(&NSString::from_str(NotchMsg::TransportNext.t())));
            unsafe {
                list_next.setTarget(Some(self));
                list_next.setAction(Some(sel!(onListNextClicked:)));
            }
            card.addSubview(&list_next);

            // Right bottom row: compact per-app volume slider
            let pref = bridge.get(&st.bundle_id);
            let mute_btn = NotchHoverButton::new(
                mtm,
                CGRect::new(CGPoint::new(234.0, 7.0), CGSize::new(20.0, 18.0)),
                5.0,
            );
            mute_btn.set_app_key(&st.bundle_id);
            style_volume_mute_button(&mute_btn, pref);
            mute_btn.setToolTip(Some(&NSString::from_str(NotchMsg::VolumeMuteTooltip.t())));
            unsafe {
                mute_btn.setTarget(Some(self));
                mute_btn.setAction(Some(sel!(onVolumeMuteClicked:)));
            }
            card.addSubview(&mute_btn);

            let slider = make_notch_volume_slider(
                mtm,
                CGRect::new(CGPoint::new(256.0, 8.0), CGSize::new(106.0, 16.0)),
                &st.bundle_id,
                pref,
                self,
                sel!(onVolumeSliderChanged:),
            );
            slider.setToolTip(Some(&NSString::from_str(
                NotchMsg::VolumeListSliderTooltip.t(),
            )));
            card.addSubview(&slider);

            let pct_lbl = make_label(
                mtm,
                "100%",
                CGRect::new(CGPoint::new(364.0, 8.5), CGSize::new(36.0, 15.0)),
                NSFont::monospacedDigitSystemFontOfSize_weight(10.0, 0.1),
                NSColor::colorWithCalibratedWhite_alpha(1.0, 0.62),
            );
            pct_lbl.setAlignment(NSTextAlignment::Right);
            style_volume_percent_label(&pct_lbl, pref);
            card.addSubview(&pct_lbl);

            // Far right: subtle `×` dismiss button on Notch-paused cards, or `›` chevron on playing cards
            if !st.is_playing {
                let dismiss_btn = NotchHoverButton::new(
                    mtm,
                    CGRect::new(CGPoint::new(view_w - 24.0, 32.0), CGSize::new(18.0, 18.0)),
                    9.0,
                );
                dismiss_btn.set_app_key(&st.bundle_id);
                if let Some(img) = NSImage::imageWithSystemSymbolName_accessibilityDescription(
                    &NSString::from_str("xmark"),
                    Some(&NSString::from_str(NotchMsg::RemovePausedApp.t())),
                ) {
                    img.setTemplate(true);
                    dismiss_btn.setImage(Some(&img));
                }
                dismiss_btn
                    .setContentTintColor(Some(&NSColor::colorWithCalibratedWhite_alpha(1.0, 0.45)));
                dismiss_btn.setToolTip(Some(&NSString::from_str(NotchMsg::RemovePausedApp.t())));
                unsafe {
                    dismiss_btn.setTarget(Some(self));
                    dismiss_btn.setAction(Some(sel!(onDismissPausedCard:)));
                }
                card.addSubview(&dismiss_btn);
            }

            let chev_y = if st.is_playing { 22.0 } else { 10.0 };
            let chev = NSImageView::initWithFrame(
                mtm.alloc(),
                CGRect::new(CGPoint::new(view_w - 20.0, chev_y), CGSize::new(12.0, 14.0)),
            );
            if let Some(img) = NSImage::imageWithSystemSymbolName_accessibilityDescription(
                &NSString::from_str("chevron.right"),
                None,
            ) {
                img.setTemplate(true);
                chev.setImage(Some(&img));
            }
            chev.setContentTintColor(Some(&NSColor::colorWithCalibratedWhite_alpha(1.0, 0.36)));
            card.addSubview(&chev);

            doc.addSubview(&card);
            new_widgets.push(ListRowVolumeWidgets {
                bundle_id: st.bundle_id.clone(),
                play_btn: list_play,
                mute_btn,
                slider,
                pct_lbl,
            });
        }

        // If Accessibility isn't granted yet, surface a sleek one-click pill right in List View too!
        if needs_ax_banner {
            let banner = NotchHoverButton::new(
                mtm,
                CGRect::new(CGPoint::new(0.0, 2.0), CGSize::new(view_w, 22.0)),
                tokens::RADIUS_CONTROL,
            );
            banner.setTitle(&NSString::from_str(NotchMsg::EnableAxListBanner.t()));
            banner.setFont(Some(&NSFont::systemFontOfSize_weight(10.5, 0.2)));
            banner.setContentTintColor(Some(&tokens::accent_amber()));
            banner.set_selected(true);
            unsafe {
                banner.setTarget(Some(self));
                banner.setAction(Some(sel!(onOpenAccessibilityClicked:)));
            }
            doc.addSubview(&banner);
        }

        drop(bridge);
        *self.ivars().list_row_widgets.borrow_mut() = new_widgets;
        scroll
            .contentView()
            .scrollToPoint(CGPoint::new(0.0, total_h - view_h));
    }

    fn refresh_shelf_ui(&self, mtm: MainThreadMarker) {
        let items = self.ivars().shelf_store.borrow().items.clone();
        let count = items.len();

        if let Some(tab) = self.ivars().tab_shelf_btn.borrow().as_ref() {
            let title = format_header_tab_shelf(count, tachyon_i18n::current_lang());
            tab.setTitle(&NSString::from_str(&title));
        }

        let drop_box_opt = self.ivars().shelf_drop_box.borrow().clone();
        let empty_lbl_opt = self.ivars().shelf_empty_lbl.borrow().clone();
        let Some(drop_box) = drop_box_opt else { return };

        for v in drop_box.subviews().iter() {
            if empty_lbl_opt
                .as_ref()
                .is_some_and(|e| Retained::as_ptr(e) as *const NSView == Retained::as_ptr(&v))
            {
                continue;
            }
            v.removeFromSuperview();
        }

        if let Some(ref el) = empty_lbl_opt {
            el.setHidden(count > 0);
        }

        let tile_w = 64.0;
        let tile_h = 84.0;
        let gap = 7.0;
        let pad_x = 8.0;
        let y = (drop_box.bounds().size.height - tile_h) / 2.0;

        for (idx, item) in items.iter().take(4).enumerate() {
            let x = pad_x + idx as f64 * (tile_w + gap);
            let tile = ShelfFileTile::new(
                mtm,
                CGRect::new(CGPoint::new(x, y), CGSize::new(tile_w, tile_h)),
                idx,
                item,
                self,
            );
            drop_box.addSubview(&tile);
        }
    }

    fn sync_tab_visibility(&self, mtm: MainThreadMarker) {
        let tab = self.ivars().active_tab.get();
        if let Some(m) = self.ivars().media_container.borrow().as_ref() {
            m.setHidden(tab != NotchTab::Media);
        }
        if let Some(t) = self.ivars().timer_container.borrow().as_ref() {
            t.setHidden(tab != NotchTab::Timer);
        }
        if let Some(s) = self.ivars().shelf_container.borrow().as_ref() {
            s.setHidden(tab != NotchTab::Shelf);
        }
        if let Some(btn) = self.ivars().tab_media_btn.borrow().as_ref() {
            btn.set_selected(tab == NotchTab::Media);
            let c = if tab == NotchTab::Media {
                NSColor::whiteColor()
            } else {
                NSColor::colorWithCalibratedWhite_alpha(1.0, 0.65)
            };
            btn.setContentTintColor(Some(&c));
        }
        if let Some(btn) = self.ivars().tab_timer_btn.borrow().as_ref() {
            btn.set_selected(tab == NotchTab::Timer);
            let c = if tab == NotchTab::Timer {
                NSColor::whiteColor()
            } else {
                NSColor::colorWithCalibratedWhite_alpha(1.0, 0.65)
            };
            btn.setContentTintColor(Some(&c));
        }
        if let Some(btn) = self.ivars().tab_shelf_btn.borrow().as_ref() {
            btn.set_selected(tab == NotchTab::Shelf);
            let c = if tab == NotchTab::Shelf {
                NSColor::whiteColor()
            } else {
                NSColor::colorWithCalibratedWhite_alpha(1.0, 0.65)
            };
            btn.setContentTintColor(Some(&c));
        }
        self.refresh_key_hint();
        match tab {
            NotchTab::Shelf => self.refresh_shelf_ui(mtm),
            NotchTab::Timer => self.refresh_timer_ui(),
            NotchTab::Media => self.refresh_media_ui(mtm),
        }
    }

    fn refresh_key_hint(&self) {
        if let Some(lbl) = self.ivars().expanded_key_hint_lbl.borrow().as_ref() {
            let hint = shortcut_hint_for_tab(
                self.ivars().active_tab.get(),
                self.ivars().timer_sub_tab.get(),
            );
            lbl.setStringValue(&NSString::from_str(hint));
        }
    }

    fn update_airdrop_highlight(&self) {
        let over_ad = self
            .ivars()
            .surface
            .borrow()
            .as_ref()
            .is_some_and(|s| s.is_airdrop_hovered());
        let over_any = self
            .ivars()
            .surface
            .borrow()
            .as_ref()
            .is_some_and(|s| s.is_drag_hovered());

        if let Some(ad) = self.ivars().airdrop_box.borrow().as_ref() {
            if let Some(l) = ad.layer() {
                CATransaction::begin();
                CATransaction::setDisableActions(true);
                let (bg, border, bw) = if over_ad {
                    (
                        NSColor::colorWithSRGBRed_green_blue_alpha(0.16, 0.60, 0.96, 0.42)
                            .CGColor(),
                        NSColor::colorWithSRGBRed_green_blue_alpha(0.45, 0.90, 1.0, 0.95)
                            .CGColor(),
                        1.6,
                    )
                } else {
                    (
                        NSColor::colorWithSRGBRed_green_blue_alpha(0.10, 0.42, 0.72, 0.22)
                            .CGColor(),
                        NSColor::colorWithSRGBRed_green_blue_alpha(0.32, 0.78, 1.0, 0.35)
                            .CGColor(),
                        0.8,
                    )
                };
                l.setBackgroundColor(Some(&bg));
                l.setBorderColor(Some(&border));
                l.setBorderWidth(bw);
                CATransaction::commit();
            }
        }

        if let Some(sb) = self.ivars().shelf_drop_box.borrow().as_ref() {
            if let Some(l) = sb.layer() {
                CATransaction::begin();
                CATransaction::setDisableActions(true);
                let active_shelf = over_any && !over_ad;
                let (bg, border, bw) = if active_shelf {
                    (
                        NSColor::colorWithSRGBRed_green_blue_alpha(0.18, 0.78, 0.68, 0.22)
                            .CGColor(),
                        NSColor::colorWithSRGBRed_green_blue_alpha(0.36, 0.92, 0.80, 0.85)
                            .CGColor(),
                        1.4,
                    )
                } else {
                    (
                        NSColor::colorWithCalibratedWhite_alpha(1.0, 0.05).CGColor(),
                        NSColor::colorWithCalibratedWhite_alpha(1.0, 0.12).CGColor(),
                        0.75,
                    )
                };
                l.setBackgroundColor(Some(&bg));
                l.setBorderColor(Some(&border));
                l.setBorderWidth(bw);
                CATransaction::commit();
            }
        }
    }

    fn show_options_menu(&self, mtm: MainThreadMarker) {
        let menu = NSMenu::new(mtm);
        menu.setAutoenablesItems(false);
        let lang = tachyon_i18n::current_lang();

        let perm_hdr = unsafe {
            NSMenuItem::initWithTitle_action_keyEquivalent(
                mtm.alloc(),
                &NSString::from_str(CommonMsg::Permissions.text(lang)),
                None,
                &NSString::from_str(""),
            )
        };
        perm_hdr.setEnabled(false);
        menu.addItem(&perm_hdr);

        let ax_ok = tcc::is_accessibility_trusted();
        let ax_mi = unsafe {
            NSMenuItem::initWithTitle_action_keyEquivalent(
                mtm.alloc(),
                &NSString::from_str(if ax_ok {
                    NotchMsg::MenuAccessibilityGranted.text(lang)
                } else {
                    NotchMsg::MenuAccessibilityNeeded.text(lang)
                }),
                Some(sel!(onOpenAccessibilityClicked:)),
                &NSString::from_str(""),
            )
        };
        unsafe { ax_mi.setTarget(Some(self)) };
        menu.addItem(&ax_mi);

        let auto_mi = unsafe {
            NSMenuItem::initWithTitle_action_keyEquivalent(
                mtm.alloc(),
                &NSString::from_str(NotchMsg::MenuAutomation.text(lang)),
                Some(sel!(onOpenAutomationClicked:)),
                &NSString::from_str(""),
            )
        };
        unsafe { auto_mi.setTarget(Some(self)) };
        menu.addItem(&auto_mi);

        let notif_mi = unsafe {
            NSMenuItem::initWithTitle_action_keyEquivalent(
                mtm.alloc(),
                &NSString::from_str(NotchMsg::MenuNotifications.text(lang)),
                Some(sel!(onOpenNotificationsClicked:)),
                &NSString::from_str(""),
            )
        };
        unsafe { notif_mi.setTarget(Some(self)) };
        menu.addItem(&notif_mi);

        menu.addItem(&NSMenuItem::separatorItem(mtm));

        let caff_on = self.ivars().caffeinate.borrow().is_effectively_active();
        let caff_mi = unsafe {
            NSMenuItem::initWithTitle_action_keyEquivalent(
                mtm.alloc(),
                &NSString::from_str(if caff_on {
                    NotchMsg::MenuKeepAwakeTurnOff.text(lang)
                } else {
                    NotchMsg::MenuKeepAwakeTurnOn.text(lang)
                }),
                Some(sel!(onCaffeinateHeaderClicked:)),
                &NSString::from_str(""),
            )
        };
        unsafe { caff_mi.setTarget(Some(self)) };
        menu.addItem(&caff_mi);

        let awake_mi = unsafe {
            NSMenuItem::initWithTitle_action_keyEquivalent(
                mtm.alloc(),
                &NSString::from_str(NotchMsg::MenuSleepAwakeOptions.text(lang)),
                Some(sel!(onMenuOpenAwakeClicked:)),
                &NSString::from_str(""),
            )
        };
        unsafe { awake_mi.setTarget(Some(self)) };
        menu.addItem(&awake_mi);

        let allow_disp = self
            .ivars()
            .caffeinate
            .borrow()
            .can_sleep_display_while_awake();
        let sleep_disp_mi = unsafe {
            NSMenuItem::initWithTitle_action_keyEquivalent(
                mtm.alloc(),
                &NSString::from_str(if allow_disp {
                    NotchMsg::MenuScreenOffEnabled.text(lang)
                } else {
                    NotchMsg::MenuScreenOffDisabled.text(lang)
                }),
                if allow_disp {
                    Some(sel!(onSleepDisplayNowClicked:))
                } else {
                    None
                },
                &NSString::from_str(""),
            )
        };
        if allow_disp {
            unsafe { sleep_disp_mi.setTarget(Some(self)) };
        }
        sleep_disp_mi.setEnabled(allow_disp);
        menu.addItem(&sleep_disp_mi);

        let timer_mi = unsafe {
            NSMenuItem::initWithTitle_action_keyEquivalent(
                mtm.alloc(),
                &NSString::from_str(NotchMsg::MenuTimerPomodoro.text(lang)),
                Some(sel!(onMenuOpenTimerClicked:)),
                &NSString::from_str(""),
            )
        };
        unsafe { timer_mi.setTarget(Some(self)) };
        menu.addItem(&timer_mi);

        menu.addItem(&NSMenuItem::separatorItem(mtm));

        let clear_mi = unsafe {
            NSMenuItem::initWithTitle_action_keyEquivalent(
                mtm.alloc(),
                &NSString::from_str(NotchMsg::MenuClearShelf.text(lang)),
                Some(sel!(onClearShelfClicked:)),
                &NSString::from_str(""),
            )
        };
        unsafe { clear_mi.setTarget(Some(self)) };
        menu.addItem(&clear_mi);

        let ad_mi = unsafe {
            NSMenuItem::initWithTitle_action_keyEquivalent(
                mtm.alloc(),
                &NSString::from_str(NotchMsg::MenuAirDropShelf.text(lang)),
                Some(sel!(onAirDropShelfClicked:)),
                &NSString::from_str(""),
            )
        };
        unsafe { ad_mi.setTarget(Some(self)) };
        menu.addItem(&ad_mi);

        menu.addItem(&NSMenuItem::separatorItem(mtm));

        // Bilingual Language submenu (System / English / 日本語) with native checkmarks
        let lang_parent = unsafe {
            NSMenuItem::initWithTitle_action_keyEquivalent(
                mtm.alloc(),
                &NSString::from_str(CommonMsg::Language.text(lang)),
                None,
                &NSString::from_str(""),
            )
        };
        let lang_submenu = NSMenu::new(mtm);
        lang_submenu.setAutoenablesItems(false);
        let cur_pref = tachyon_i18n::current_pref();
        for (pref, title, tag) in [
            (
                LanguagePref::System,
                CommonMsg::LanguageSystem.text(lang),
                0isize,
            ),
            (LanguagePref::En, CommonMsg::LanguageEn.text(lang), 1isize),
            (LanguagePref::Ja, CommonMsg::LanguageJa.text(lang), 2isize),
        ] {
            let item = unsafe {
                NSMenuItem::initWithTitle_action_keyEquivalent(
                    mtm.alloc(),
                    &NSString::from_str(title),
                    Some(sel!(onLanguagePrefSelected:)),
                    &NSString::from_str(""),
                )
            };
            item.setTag(tag);
            item.setState(if cur_pref == pref { 1 } else { 0 });
            unsafe { item.setTarget(Some(self)) };
            lang_submenu.addItem(&item);
        }
        lang_parent.setSubmenu(Some(&lang_submenu));
        menu.addItem(&lang_parent);

        menu.addItem(&NSMenuItem::separatorItem(mtm));

        let upd_mi = unsafe {
            NSMenuItem::initWithTitle_action_keyEquivalent(
                mtm.alloc(),
                &NSString::from_str(CommonMsg::CheckForUpdates.text(lang)),
                Some(sel!(onCheckForUpdatesClicked:)),
                &NSString::from_str(""),
            )
        };
        unsafe { upd_mi.setTarget(Some(self)) };
        menu.addItem(&upd_mi);

        let quit_mi = unsafe {
            NSMenuItem::initWithTitle_action_keyEquivalent(
                mtm.alloc(),
                &NSString::from_str(NotchMsg::MenuQuit.text(lang)),
                Some(sel!(onQuitClicked:)),
                &NSString::from_str("q"),
            )
        };
        unsafe { quit_mi.setTarget(Some(self)) };
        menu.addItem(&quit_mi);

        if let Some(btn) = self.ivars().menu_btn.borrow().as_ref() {
            let _ = menu.popUpMenuPositioningItem_atLocation_inView(
                None,
                CGPoint::new(0.0, -4.0),
                Some(btn),
            );
        }
    }

    fn start_dismiss_monitors(&self) {
        self.stop_dismiss_monitors();

        let weak_g = Weak::new(self);
        let global_block = RcBlock::new(move |_ev: NonNull<NSEvent>| {
            let Some(ctrl) = weak_g.load() else { return };
            if !ctrl.ivars().expanded.get() || ctrl.ivars().pinned.get() {
                return;
            }
            let pt = NSEvent::mouseLocation();
            if !point_in_rect(pt, ctrl.ivars().panel.frame()) {
                let mtm = MainThreadMarker::from(&*ctrl);
                ctrl.set_expanded(mtm, false, true);
            }
        });
        let click_mask = NSEventMask::LeftMouseDown | NSEventMask::RightMouseDown;
        let g = NSEvent::addGlobalMonitorForEventsMatchingMask_handler(click_mask, &global_block);
        *self.ivars().global_click_monitor.borrow_mut() = g;

        let weak_l = Weak::new(self);
        let local_block = RcBlock::new(move |ev_ptr: NonNull<NSEvent>| -> *mut NSEvent {
            let ev = unsafe { ev_ptr.as_ref() };
            if ev.r#type() != NSEventType::KeyDown {
                return ev_ptr.as_ptr();
            }
            let Some(ctrl) = weak_l.load() else {
                return ev_ptr.as_ptr();
            };
            if !ctrl.ivars().expanded.get() {
                return ev_ptr.as_ptr();
            }
            let mtm = MainThreadMarker::from(&*ctrl);
            let kc = ev.keyCode();
            let flags = ev.modifierFlags();
            let cmd = flags.contains(NSEventModifierFlags::Command);
            let shift = flags.contains(NSEventModifierFlags::Shift);
            let opt = flags.contains(NSEventModifierFlags::Option);
            let ctrl_key = flags.contains(NSEventModifierFlags::Control);
            let ch_ign = ev
                .charactersIgnoringModifiers()
                .map(|s| s.to_string().to_ascii_lowercase())
                .unwrap_or_default();

            let Some(action) = match_notch_key_action(
                ctrl.ivars().active_tab.get(),
                ctrl.ivars().timer_sub_tab.get(),
                kc,
                cmd,
                shift,
                opt,
                ctrl_key,
                &ch_ign,
            ) else {
                return ev_ptr.as_ptr();
            };

            match action {
                NotchKeyAction::Close => {
                    ctrl.ivars().pinned.set(false);
                    ctrl.set_expanded(mtm, false, true);
                }
                NotchKeyAction::SelectTab(tab) => {
                    ctrl.ivars().active_tab.set(tab);
                    ctrl.sync_tab_visibility(mtm);
                }
                NotchKeyAction::SelectFocusSubTab(sub) => {
                    ctrl.ivars().active_tab.set(NotchTab::Timer);
                    ctrl.ivars().timer_sub_tab.set(sub);
                    ctrl.sync_tab_visibility(mtm);
                }
                NotchKeyAction::PrimarySpace => match ctrl.ivars().active_tab.get() {
                    NotchTab::Media => {
                        let detail = ctrl.current_detail_state();
                        if !detail.bundle_id.is_empty() || detail.source != MediaSource::None {
                            ctrl.toggle_play_pause_for_bundle(mtm, &detail.bundle_id);
                        }
                    }
                    NotchTab::Timer => match ctrl.ivars().timer_sub_tab.get() {
                        TimerSubTab::Timer => ctrl
                            .on_timer_start_pause_clicked(sel!(onTimerStartPauseClicked:), None),
                        TimerSubTab::Pomodoro => {
                            ctrl.on_pomo_start_pause_clicked(sel!(onPomoStartPauseClicked:), None)
                        }
                        TimerSubTab::Awake => {
                            ctrl.on_awake_toggle_clicked(sel!(onAwakeToggleClicked:), None)
                        }
                    },
                    NotchTab::Shelf => {}
                },
                NotchKeyAction::ResetFocus => match ctrl.ivars().timer_sub_tab.get() {
                    TimerSubTab::Timer => {
                        ctrl.on_timer_reset_clicked(sel!(onTimerResetClicked:), None)
                    }
                    TimerSubTab::Pomodoro => {
                        ctrl.on_pomo_reset_clicked(sel!(onPomoResetClicked:), None)
                    }
                    TimerSubTab::Awake => {}
                },
                NotchKeyAction::SkipPomodoro => {
                    ctrl.on_pomo_skip_clicked(sel!(onPomoSkipClicked:), None);
                }
            }
            std::ptr::null_mut()
        });
        let l = unsafe {
            NSEvent::addLocalMonitorForEventsMatchingMask_handler(
                NSEventMask::KeyDown,
                &local_block,
            )
        };
        *self.ivars().local_key_monitor.borrow_mut() = l;
    }

    fn stop_dismiss_monitors(&self) {
        if let Some(m) = self.ivars().global_click_monitor.borrow_mut().take() {
            unsafe { NSEvent::removeMonitor(&m) };
        }
        if let Some(m) = self.ivars().local_key_monitor.borrow_mut().take() {
            unsafe { NSEvent::removeMonitor(&m) };
        }
    }

    fn cancel_open_timer(&self) {
        if let Some(t) = self.ivars().hover_open_timer.borrow_mut().take() {
            t.invalidate();
        }
    }

    fn cancel_close_timer(&self) {
        if let Some(t) = self.ivars().hover_close_timer.borrow_mut().take() {
            t.invalidate();
        }
    }

    fn schedule_close_timer(&self, delay: f64) {
        self.cancel_close_timer();
        let t = unsafe {
            NSTimer::scheduledTimerWithTimeInterval_target_selector_userInfo_repeats(
                delay,
                self,
                sel!(onHoverCloseTimerFired:),
                None,
                false,
            )
        };
        *self.ivars().hover_close_timer.borrow_mut() = Some(t);
    }
}

fn style_list_play_button(btn: &NotchHoverButton, is_playing: bool) {
    let sym = if is_playing { "pause.fill" } else { "play.fill" };
    if let Some(img) = NSImage::imageWithSystemSymbolName_accessibilityDescription(
        &NSString::from_str(sym),
        Some(&NSString::from_str("Play / Pause")),
    ) {
        img.setTemplate(true);
        btn.setImage(Some(&img));
        btn.setTitle(&NSString::from_str(""));
    }
    btn.setContentTintColor(Some(&NSColor::whiteColor()));
}

fn style_volume_mute_button(btn: &NotchHoverButton, pref: VolumePref) {
    let eff = pref.effective_gain();
    let sym = if eff < 0.005 {
        "speaker.slash.fill"
    } else if eff < 0.45 {
        "speaker.wave.1.fill"
    } else if eff <= 1.02 {
        "speaker.wave.2.fill"
    } else {
        "speaker.wave.3.fill"
    };
    if let Some(img) = NSImage::imageWithSystemSymbolName_accessibilityDescription(
        &NSString::from_str(sym),
        Some(&NSString::from_str(NotchMsg::VolumeMuteTooltip.t())),
    ) {
        img.setTemplate(true);
        btn.setImage(Some(&img));
        btn.setTitle(&NSString::from_str(""));
    }
    let tint = if pref.muted {
        tokens::accent_coral()
    } else if eff > 1.01 {
        tokens::accent_amber()
    } else {
        NSColor::colorWithCalibratedWhite_alpha(1.0, 0.65)
    };
    btn.setContentTintColor(Some(&tint));
}

fn style_volume_percent_label(lbl: &NSTextField, pref: VolumePref) {
    let eff = pref.effective_gain();
    let pct = (eff * 100.0).round() as i32;
    let text = if pref.muted {
        NotchMsg::VolumeMutedShort.t().to_string()
    } else {
        format!("{pct}%")
    };
    lbl.setStringValue(&NSString::from_str(&text));
    let color = if pref.muted {
        tokens::accent_coral()
    } else if pct > 100 {
        tokens::accent_amber()
    } else if pct < 100 {
        NSColor::whiteColor()
    } else {
        NSColor::colorWithCalibratedWhite_alpha(1.0, 0.56)
    };
    lbl.setTextColor(Some(&color));
}

fn detect_hardware_notch(mtm: MainThreadMarker) -> HardwareNotchGeom {
    let screen = NSScreen::screens(mtm)
        .firstObject()
        .or_else(|| NSScreen::mainScreen(mtm));
    if let Some(s) = screen {
        let frame = s.frame();
        let top_y = frame.origin.y + frame.size.height;
        let safe_top = s.safeAreaInsets().top;
        if safe_top > 0.0 {
            let aux_l = s.auxiliaryTopLeftArea();
            let aux_r = s.auxiliaryTopRightArea();
            if aux_l.size.width > 0.0 && aux_r.size.width > 0.0 {
                let left_max_x = aux_l.origin.x + aux_l.size.width;
                let notch_w = (aux_r.origin.x - left_max_x).max(160.0);
                let center_x = left_max_x + notch_w / 2.0;
                return HardwareNotchGeom {
                    screen_top_y: top_y,
                    center_x,
                    width: notch_w,
                    height: safe_top,
                };
            }
        }
        return HardwareNotchGeom {
            screen_top_y: top_y,
            center_x: frame.origin.x + frame.size.width / 2.0,
            width: 180.0,
            height: 30.0,
        };
    }
    HardwareNotchGeom {
        screen_top_y: 956.0,
        center_x: 735.0,
        width: 179.0,
        height: 32.0,
    }
}

fn compute_compact_wing_width(
    playing: bool,
    shelf_non_empty: bool,
    status: Option<&CompactStatus>,
) -> f64 {
    if let Some(st) = status {
        if let Some(ref text) = st.time_text {
            let is_long = text.len() >= 7; // e.g. "1:29:42"
            if playing {
                return if is_long { 88.0 } else { 76.0 };
            }
            return if is_long { 74.0 } else { 62.0 };
        }
        // Unlimited Caffeinate (icon only, no countdown time)
        if playing {
            return 48.0;
        }
        return COMPACT_WING_EACH;
    }
    if playing || shelf_non_empty {
        COMPACT_WING_EACH
    } else {
        0.0
    }
}

#[derive(Debug, Clone, Copy)]
struct CompactWingFrames {
    art: CGRect,
    viz: CGRect,
    shelf_dot: CGRect,
    mode_icon: CGRect,
    time_lbl: CGRect,
    caff_dot: CGRect,
}

fn compute_compact_wing_frames(
    w: f64,
    h: f64,
    playing: bool,
    status: Option<&CompactStatus>,
) -> CompactWingFrames {
    const INNER_MARGIN: f64 = EAR_CLOSED + 5.0; // 14.0pt inside outer ear edge
    let has_time = status.as_ref().is_some_and(|s| s.time_text.is_some());
    let icon_only_status = status.is_some() && !has_time;
    let time_w = if status
        .as_ref()
        .and_then(|s| s.time_text.as_ref())
        .is_some_and(|t| t.len() >= 7)
    {
        56.0
    } else {
        44.0
    };

    let art = CGRect::new(
        CGPoint::new(INNER_MARGIN, (h - 20.0) / 2.0),
        CGSize::new(20.0, 20.0),
    );
    let viz_x = if playing && icon_only_status {
        w - INNER_MARGIN - 12.0 - 4.0 - 18.0 // [viz 18pt] [gap 4pt] [☕ 12pt] [margin 14pt]
    } else {
        w - INNER_MARGIN - 18.0
    };
    let viz = CGRect::new(CGPoint::new(viz_x, (h - 16.0) / 2.0), CGSize::new(18.0, 16.0));
    let shelf_dot = CGRect::new(
        CGPoint::new(w - INNER_MARGIN - 22.0, (h - 16.0) / 2.0),
        CGSize::new(22.0, 16.0),
    );
    let mode_icon = if playing && has_time {
        CGRect::new(
            CGPoint::new(w - INNER_MARGIN - time_w - 3.0 - 12.0, (h - 12.0) / 2.0),
            CGSize::new(12.0, 12.0),
        )
    } else if playing && icon_only_status {
        CGRect::new(
            CGPoint::new(w - INNER_MARGIN - 12.0, (h - 12.0) / 2.0),
            CGSize::new(12.0, 12.0),
        )
    } else {
        CGRect::new(CGPoint::new(INNER_MARGIN + 2.0, (h - 14.0) / 2.0), CGSize::new(14.0, 14.0))
    };
    let time_lbl = CGRect::new(
        CGPoint::new(w - INNER_MARGIN - time_w, (h - 16.0) / 2.0),
        CGSize::new(time_w, 16.0),
    );
    let caff_dot = CGRect::new(
        CGPoint::new(if playing { 38.0 } else { 34.0 }, (h - 11.0) / 2.0),
        CGSize::new(11.0, 11.0),
    );
    CompactWingFrames {
        art,
        viz,
        shelf_dot,
        mode_icon,
        time_lbl,
        caff_dot,
    }
}

fn closed_rect_for(geom: HardwareNotchGeom, wing_each: f64) -> CGRect {
    let extra = if wing_each > 0.0 {
        wing_each * 2.0
    } else {
        0.0
    };
    let w = geom.width + EAR_CLOSED * 2.0 + extra;
    let h = geom.height;
    CGRect::new(
        CGPoint::new(geom.center_x - w / 2.0, geom.screen_top_y - h),
        CGSize::new(w, h),
    )
}

fn make_subtab_btn(
    mtm: MainThreadMarker,
    title: &str,
    key: &str,
    frame: CGRect,
    target: &NSObject,
    action: objc2::runtime::Sel,
) -> Retained<NotchHoverButton> {
    let btn = NotchHoverButton::new(mtm, frame, 10.0);
    btn.setTitle(&NSString::from_str(title));
    btn.set_app_key(key);
    btn.setFont(Some(&NSFont::systemFontOfSize_weight(11.0, 0.25)));
    btn.setContentTintColor(Some(&NSColor::colorWithCalibratedWhite_alpha(1.0, 0.65)));
    unsafe {
        btn.setTarget(Some(target));
        btn.setAction(Some(action));
    }
    btn
}

fn make_chip_btn(
    mtm: MainThreadMarker,
    title: &str,
    key: &str,
    frame: CGRect,
    target: &NSObject,
    action: objc2::runtime::Sel,
) -> Retained<NotchHoverButton> {
    let btn = NotchHoverButton::new(mtm, frame, 8.0);
    btn.setTitle(&NSString::from_str(title));
    btn.set_app_key(key);
    btn.setFont(Some(&NSFont::systemFontOfSize_weight(10.5, 0.22)));
    btn.setContentTintColor(Some(&NSColor::colorWithCalibratedWhite_alpha(1.0, 0.84)));
    btn.set_subtle_bg(true);
    unsafe {
        btn.setTarget(Some(target));
        btn.setAction(Some(action));
    }
    btn
}

fn make_opt_toggle_btn(
    mtm: MainThreadMarker,
    key: &str,
    symbol: &str,
    frame: CGRect,
    tooltip: &str,
    target: &NSObject,
) -> Retained<NotchHoverButton> {
    let btn = NotchHoverButton::new(mtm, frame, 9.0);
    btn.set_app_key(key);
    btn.set_subtle_bg(true);
    btn.setFont(Some(&NSFont::systemFontOfSize_weight(10.5, 0.22)));
    btn.setToolTip(Some(&NSString::from_str(tooltip)));
    if let Some(img) = NSImage::imageWithSystemSymbolName_accessibilityDescription(
        &NSString::from_str(symbol),
        None,
    ) {
        img.setTemplate(true);
        btn.setImage(Some(&img));
        btn.setImagePosition(objc2_app_kit::NSCellImagePosition::ImageLeading);
        btn.setImageHugsTitle(true);
    }
    unsafe {
        btn.setTarget(Some(target));
        btn.setAction(Some(sel!(onSleepOptClicked:)));
    }
    btn
}

fn style_sleep_opt_btn(btn: Option<&NotchHoverButton>, enabled: bool, label: &str) {
    let Some(b) = btn else { return };
    b.setTitle(&NSString::from_str(&format!(" {label}")));
    b.set_selected(enabled);
    if enabled {
        b.set_accent_rgb(Some((1.0, 0.76, 0.28)));
        b.setContentTintColor(Some(&NSColor::colorWithSRGBRed_green_blue_alpha(
            1.0, 0.88, 0.56, 0.96,
        )));
    } else {
        b.set_accent_rgb(None);
        b.setContentTintColor(Some(&NSColor::colorWithCalibratedWhite_alpha(1.0, 0.52)));
    }
}

fn make_transport_btn(
    mtm: MainThreadMarker,
    symbol: &str,
    frame: CGRect,
    target: &NSObject,
    action: objc2::runtime::Sel,
) -> Retained<NotchHoverButton> {
    let btn = NotchHoverButton::new(mtm, frame, frame.size.height / 2.0);
    if let Some(img) = NSImage::imageWithSystemSymbolName_accessibilityDescription(
        &NSString::from_str(symbol),
        None,
    ) {
        img.setTemplate(true);
        btn.setImage(Some(&img));
    }
    btn.setContentTintColor(Some(&NSColor::whiteColor()));
    unsafe {
        btn.setTarget(Some(target));
        btn.setAction(Some(action));
    }
    btn
}

fn fmt_time(secs: f64) -> String {
    let s = secs.max(0.0).round() as u64;
    format!("{}:{:02}", s / 60, s % 60)
}

fn point_in_rect(pt: CGPoint, rect: CGRect) -> bool {
    pt.x >= rect.origin.x
        && pt.x <= rect.origin.x + rect.size.width
        && pt.y >= rect.origin.y
        && pt.y <= rect.origin.y + rect.size.height
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum NotchKeyAction {
    Close,
    SelectTab(NotchTab),
    SelectFocusSubTab(TimerSubTab),
    PrimarySpace,
    ResetFocus,
    SkipPomodoro,
}

fn next_focus_sub_tab(cur: TimerSubTab, forward: bool) -> TimerSubTab {
    match (cur, forward) {
        (TimerSubTab::Timer, true) | (TimerSubTab::Awake, false) => TimerSubTab::Pomodoro,
        (TimerSubTab::Pomodoro, true) | (TimerSubTab::Timer, false) => TimerSubTab::Awake,
        (TimerSubTab::Awake, true) | (TimerSubTab::Pomodoro, false) => TimerSubTab::Timer,
    }
}

fn shortcut_hint_for_tab_lang(
    tab: NotchTab,
    sub_tab: TimerSubTab,
    lang: ResolvedLang,
) -> &'static str {
    match tab {
        NotchTab::Media => NotchMsg::HintMedia.text(lang),
        NotchTab::Timer => match sub_tab {
            TimerSubTab::Timer => NotchMsg::HintTimer.text(lang),
            TimerSubTab::Pomodoro => NotchMsg::HintPomodoro.text(lang),
            TimerSubTab::Awake => NotchMsg::HintAwake.text(lang),
        },
        NotchTab::Shelf => NotchMsg::HintShelf.text(lang),
    }
}

fn shortcut_hint_for_tab(tab: NotchTab, sub_tab: TimerSubTab) -> &'static str {
    shortcut_hint_for_tab_lang(tab, sub_tab, tachyon_i18n::current_lang())
}

fn match_notch_key_action(
    tab: NotchTab,
    sub_tab: TimerSubTab,
    kc: u16,
    cmd: bool,
    shift: bool,
    opt: bool,
    ctrl_key: bool,
    ch_ign: &str,
) -> Option<NotchKeyAction> {
    if kc == 53 {
        return Some(NotchKeyAction::Close);
    }

    // ⌘1 / ⌘2 / ⌘3: direct top-level tab jump (Media / Focus / Shelf)
    if cmd && !opt && !ctrl_key && !shift {
        match kc {
            18 => return Some(NotchKeyAction::SelectTab(NotchTab::Media)),
            19 => return Some(NotchKeyAction::SelectTab(NotchTab::Timer)),
            20 => return Some(NotchKeyAction::SelectTab(NotchTab::Shelf)),
            _ => {}
        }
    }

    // Inside Focus tab: ⌃Tab / ⌥Tab / ⌘⇧[ / ⌘⇧] / ↑↓ cycle Timer ↔ Pomodoro ↔ Awake;
    // plain 1 / 2 / 3 jump directly to Timer / Pomodoro / Awake!
    if tab == NotchTab::Timer {
        if kc == 48 && !cmd && (ctrl_key || opt) {
            return Some(NotchKeyAction::SelectFocusSubTab(next_focus_sub_tab(
                sub_tab, !shift,
            )));
        }
        if cmd && shift && !opt && !ctrl_key && matches!(ch_ign, "[" | "]" | "{" | "}") {
            let fwd = matches!(ch_ign, "]" | "}");
            return Some(NotchKeyAction::SelectFocusSubTab(next_focus_sub_tab(
                sub_tab, fwd,
            )));
        }
        if !cmd && !opt && !ctrl_key && !shift {
            match kc {
                125 => {
                    return Some(NotchKeyAction::SelectFocusSubTab(next_focus_sub_tab(
                        sub_tab, true,
                    )));
                }
                126 => {
                    return Some(NotchKeyAction::SelectFocusSubTab(next_focus_sub_tab(
                        sub_tab, false,
                    )));
                }
                18 => return Some(NotchKeyAction::SelectFocusSubTab(TimerSubTab::Timer)),
                19 => return Some(NotchKeyAction::SelectFocusSubTab(TimerSubTab::Pomodoro)),
                20 => return Some(NotchKeyAction::SelectFocusSubTab(TimerSubTab::Awake)),
                _ => {}
            }
        }
    }

    // Top-level tab switching: Tab / ⇧Tab, ← / →, ⌘[ / ⌘]
    if kc == 48 && !cmd && !opt && !ctrl_key {
        return Some(NotchKeyAction::SelectTab(if shift {
            tab.prev()
        } else {
            tab.next()
        }));
    }
    if cmd && !opt && !ctrl_key && !shift && (ch_ign == "[" || ch_ign == "]") {
        return Some(NotchKeyAction::SelectTab(if ch_ign == "]" {
            tab.next()
        } else {
            tab.prev()
        }));
    }
    if !cmd && !opt && !ctrl_key && !shift {
        match kc {
            124 => return Some(NotchKeyAction::SelectTab(tab.next())),
            123 => return Some(NotchKeyAction::SelectTab(tab.prev())),
            49 => return Some(NotchKeyAction::PrimarySpace),
            15 if tab == NotchTab::Timer => return Some(NotchKeyAction::ResetFocus),
            1 if tab == NotchTab::Timer && sub_tab == TimerSubTab::Pomodoro => {
                return Some(NotchKeyAction::SkipPomodoro);
            }
            _ => {}
        }
    }

    None
}

fn reconcile_source_entries(
    sources: &mut Vec<SourceEntry>,
    polled: Vec<NowPlayingState>,
    dead_bundle_ids: &[String],
    transition_grace: Duration,
) {
    let mut polled_by_bid: HashMap<String, NowPlayingState> = polled
        .iter()
        .map(|s| (s.bundle_id.clone(), s.clone()))
        .collect();

    // 1. Update existing entries IN PLACE (preserving exact card order!)
    for entry in sources.iter_mut() {
        let bid = entry.state.bundle_id.clone();
        if let Some(live) = polled_by_bid.remove(&bid) {
            // `live.is_playing` reflects true DOM/AX playback state (false when paused
            // on YouTube's own page even while WebKit keeps CoreAudio output warm).
            let real_playing = live.is_playing;
            entry.state = live;
            if let Some((desired, ts)) = entry.pending_transition {
                if real_playing == desired {
                    // Confirmed in desired state!
                    entry.state.is_playing = real_playing;
                    entry.pending_transition = None;
                    if real_playing {
                        entry.pinned_by_notch = false;
                    }
                } else if ts.elapsed() < transition_grace {
                    // Still settling (CoreAudio draining or WebKit starting) -> hold desired UI
                    entry.state.is_playing = desired;
                } else {
                    // Grace window expired -> sync honestly to true player state
                    entry.state.is_playing = real_playing;
                    entry.pending_transition = None;
                    if real_playing {
                        entry.pinned_by_notch = false;
                    } else {
                        entry.pinned_by_notch = true;
                    }
                }
            } else {
                entry.state.is_playing = real_playing;
                if real_playing {
                    entry.pinned_by_notch = false;
                }
                // External pause or closing a tab while WebKit drains audio must NOT set
                // `pinned_by_notch = true`; only explicit Notch pauses pin cards.
            }
        } else {
            // Not currently outputting audio in CoreAudio
            if let Some((desired, ts)) = entry.pending_transition {
                if desired && ts.elapsed() < transition_grace {
                    // Still warming up CoreAudio after Play -> stay playing & DO NOT delete!
                    entry.state.is_playing = true;
                } else if desired {
                    // Grace passed and playback didn't start -> revert gracefully to paused card
                    entry.state.is_playing = false;
                    entry.pending_transition = None;
                    entry.pinned_by_notch = true;
                } else {
                    // Pause confirmed by CoreAudio!
                    entry.state.is_playing = false;
                    entry.pending_transition = None;
                }
            } else {
                entry.state.is_playing = false;
                // Evict paused browser cards whose media tab was confirmed closed
                if dead_bundle_ids.iter().any(|dead| dead == &bid) {
                    entry.pinned_by_notch = false;
                }
            }
        }
    }

    // 2. Remove entries that stopped externally or whose tab/app closed
    sources.retain(|e| e.state.is_playing || e.pinned_by_notch || e.pending_transition.is_some());

    // 3. Append any brand-new ACTUALLY PLAYING sources at the end (never add already-paused tabs)
    for st in polled {
        if st.is_playing && polled_by_bid.contains_key(&st.bundle_id) {
            sources.push(SourceEntry {
                state: st,
                pinned_by_notch: false,
                pending_transition: None,
            });
        }
    }
}

fn sync_last_track_from_sources(
    sources: &[SourceEntry],
    last_track: &mut NowPlayingState,
    detail_bundle_id: &mut Option<String>,
) {
    if let Some(first_live) = sources.iter().find(|e| e.state.is_playing) {
        *last_track = first_live.state.clone();
    } else if let Some(first_any) = sources.first() {
        *last_track = first_any.state.clone();
    } else {
        *last_track = NowPlayingState::default();
    }

    if let Some(ref bid) = *detail_bundle_id {
        if !sources.iter().any(|e| e.state.bundle_id == *bid) || sources.len() <= 1 {
            *detail_bundle_id = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_safari(playing: bool) -> NowPlayingState {
        NowPlayingState {
            source: MediaSource::Safari,
            title: "#5【ドンキーコング64】".to_string(),
            artist: "YouTube".to_string(),
            album: String::new(),
            app_name: "Safari".to_string(),
            bundle_id: "com.apple.Safari".to_string(),
            pid: 4242,
            is_playing: playing,
            elapsed_secs: 10.0,
            duration_secs: 1200.0,
            artwork_key: "Safari|yt|DK64Video11".to_string(),
            artwork_bytes: None,
            accent_rgb: (0.36, 0.88, 0.82),
            media_url: "https://www.youtube.com/watch?v=DK64Video11".to_string(),
        }
    }

    #[test]
    fn external_pause_or_tab_close_evicts_and_clears_last_track() {
        let mut sources = vec![SourceEntry {
            state: sample_safari(true),
            pinned_by_notch: false,
            pending_transition: None,
        }];
        let mut last_track = sample_safari(true);
        let mut detail_pin = Some("com.apple.Safari".to_string());

        // Even if WebKit still drains CoreAudio while reporting `is_playing == false`,
        // it must NOT get pinned and must be evicted immediately.
        reconcile_source_entries(
            &mut sources,
            vec![sample_safari(false)],
            &[],
            Duration::from_secs(3),
        );
        sync_last_track_from_sources(&sources, &mut last_track, &mut detail_pin);

        assert!(sources.is_empty());
        assert!(!last_track.has_track());
        assert!(detail_pin.is_none());
    }

    #[test]
    fn notch_paused_card_stays_while_tab_open_and_evicts_when_tab_closed() {
        let mut sources = vec![SourceEntry {
            state: sample_safari(false),
            pinned_by_notch: true,
            pending_transition: None,
        }];
        let mut last_track = sample_safari(false);
        let mut detail_pin = None;

        // While tab is still open (not in dead_bundle_ids), Notch-paused card stays.
        reconcile_source_entries(&mut sources, Vec::new(), &[], Duration::from_secs(3));
        sync_last_track_from_sources(&sources, &mut last_track, &mut detail_pin);
        assert_eq!(sources.len(), 1);
        assert!(last_track.has_track());

        // Once tab is confirmed closed, dead_bundle_ids evicts the Notch-paused card cleanly.
        reconcile_source_entries(
            &mut sources,
            Vec::new(),
            &["com.apple.Safari".to_string()],
            Duration::from_secs(3),
        );
        sync_last_track_from_sources(&sources, &mut last_track, &mut detail_pin);
        assert!(sources.is_empty());
        assert!(!last_track.has_track());
    }

    #[test]
    fn pending_resume_transition_is_not_evicted_by_stale_dead_bundle_id() {
        let mut sources = vec![SourceEntry {
            state: sample_safari(true),
            pinned_by_notch: true,
            pending_transition: Some((true, Instant::now())),
        }];

        reconcile_source_entries(
            &mut sources,
            Vec::new(),
            &["com.apple.Safari".to_string()],
            Duration::from_secs(3),
        );
        assert_eq!(sources.len(), 1);
        assert!(sources[0].state.is_playing);
    }

    #[test]
    fn compact_wing_width_scales_cleanly_for_modes_and_unlimited_caffeinate() {
        assert_eq!(compute_compact_wing_width(false, false, None), 0.0);
        assert_eq!(
            compute_compact_wing_width(true, false, None),
            COMPACT_WING_EACH
        );

        let unlimited = CompactStatus {
            icon_symbol: "cup.and.saucer.fill",
            accent_rgb: (1.0, 0.76, 0.28),
            time_text: None,
            paused: false,
            secondary_caffeinate: false,
        };
        // Unlimited Caffeinate is icon-only -> stays compact 34pt (48pt alongside media)
        assert_eq!(
            compute_compact_wing_width(false, false, Some(&unlimited)),
            COMPACT_WING_EACH
        );
        assert_eq!(compute_compact_wing_width(true, false, Some(&unlimited)), 48.0);

        let pomo = CompactStatus {
            icon_symbol: "flame.fill",
            accent_rgb: (1.0, 0.44, 0.36),
            time_text: Some("24:13".to_string()),
            paused: false,
            secondary_caffeinate: true,
        };
        assert_eq!(compute_compact_wing_width(false, false, Some(&pomo)), 62.0);
        assert_eq!(compute_compact_wing_width(true, false, Some(&pomo)), 76.0);

        let long_caff = CompactStatus {
            icon_symbol: "cup.and.saucer.fill",
            accent_rgb: (1.0, 0.76, 0.28),
            time_text: Some("1:59:42".to_string()),
            paused: false,
            secondary_caffeinate: false,
        };
        assert_eq!(
            compute_compact_wing_width(false, false, Some(&long_caff)),
            74.0
        );
        assert_eq!(
            compute_compact_wing_width(true, false, Some(&long_caff)),
            88.0
        );

        // Verify ZERO overflow outside black notch silhouette and ZERO camera-notch overlap
        // across every compact combination on a real 179x32 MacBook notch!
        let geom = HardwareNotchGeom {
            screen_top_y: 956.0,
            center_x: 735.0,
            width: 179.0,
            height: 32.0,
        };
        let cases: [(bool, bool, Option<&CompactStatus>); 7] = [
            (true, false, None),
            (false, true, None),
            (false, false, Some(&unlimited)),
            (true, false, Some(&unlimited)),
            (false, false, Some(&pomo)),
            (true, false, Some(&pomo)),
            (true, false, Some(&long_caff)),
        ];
        for (playing, shelf_non_empty, st) in cases {
            let wing = compute_compact_wing_width(playing, shelf_non_empty, st);
            let rect = closed_rect_for(geom, wing);
            let w = rect.size.width;
            let f = compute_compact_wing_frames(w, geom.height, playing, st);
            let body_left = EAR_CLOSED + 4.0;
            let body_right = w - EAR_CLOSED - 4.0;
            let cam_left = EAR_CLOSED + wing;
            let cam_right = cam_left + geom.width;
            let has_time = st.is_some_and(|s| s.time_text.is_some());

            if playing {
                assert!(f.art.origin.x >= body_left && f.art.origin.x + f.art.size.width <= cam_left);
                if !has_time {
                    assert!(
                        f.viz.origin.x >= cam_right && f.viz.origin.x + f.viz.size.width <= body_right,
                        "viz overflowed notch body: viz={:?}, cam_right={cam_right}, body_right={body_right}",
                        f.viz
                    );
                }
            }
            if let Some(s) = st {
                if playing && !has_time {
                    // [viz] [mode_icon] both strictly inside right wing with positive gap!
                    assert!(f.viz.origin.x + f.viz.size.width + 2.0 <= f.mode_icon.origin.x);
                    assert!(f.mode_icon.origin.x + f.mode_icon.size.width <= body_right);
                } else if playing && has_time {
                    assert!(f.mode_icon.origin.x >= cam_right);
                    assert!(f.mode_icon.origin.x + f.mode_icon.size.width + 2.0 <= f.time_lbl.origin.x);
                    assert!(f.time_lbl.origin.x + f.time_lbl.size.width <= body_right);
                } else {
                    assert!(f.mode_icon.origin.x >= body_left && f.mode_icon.origin.x + f.mode_icon.size.width <= cam_left);
                    if has_time {
                        assert!(f.time_lbl.origin.x >= cam_right && f.time_lbl.origin.x + f.time_lbl.size.width <= body_right);
                    }
                    if s.secondary_caffeinate {
                        assert!(f.caff_dot.origin.x + f.caff_dot.size.width <= cam_left);
                    }
                }
            } else if shelf_non_empty && !playing {
                assert!(f.shelf_dot.origin.x >= cam_right && f.shelf_dot.origin.x + f.shelf_dot.size.width <= body_right);
            }
        }
    }

    #[test]
    fn expanded_notch_keyboard_shortcuts_navigate_tabs_and_focus_subtabs() {
        // Tab / ⇧Tab and ← / → cycle top-level Media ↔ Focus ↔ Shelf
        assert_eq!(
            match_notch_key_action(NotchTab::Media, TimerSubTab::Pomodoro, 48, false, false, false, false, "\t"),
            Some(NotchKeyAction::SelectTab(NotchTab::Timer))
        );
        assert_eq!(
            match_notch_key_action(NotchTab::Media, TimerSubTab::Pomodoro, 48, false, true, false, false, "\t"),
            Some(NotchKeyAction::SelectTab(NotchTab::Shelf))
        );
        assert_eq!(
            match_notch_key_action(NotchTab::Timer, TimerSubTab::Pomodoro, 124, false, false, false, false, ""),
            Some(NotchKeyAction::SelectTab(NotchTab::Shelf))
        );
        // ⌃Tab / ↑↓ / 1-3 navigate Focus sub-tabs (Timer / Pomodoro / Awake)
        assert_eq!(
            match_notch_key_action(NotchTab::Timer, TimerSubTab::Pomodoro, 48, false, false, false, true, "\t"),
            Some(NotchKeyAction::SelectFocusSubTab(TimerSubTab::Awake))
        );
        assert_eq!(
            match_notch_key_action(NotchTab::Timer, TimerSubTab::Pomodoro, 18, false, false, false, false, "1"),
            Some(NotchKeyAction::SelectFocusSubTab(TimerSubTab::Timer))
        );
        // Space triggers primary action, Esc closes
        assert_eq!(
            match_notch_key_action(NotchTab::Timer, TimerSubTab::Awake, 49, false, false, false, false, " "),
            Some(NotchKeyAction::PrimarySpace)
        );
        assert_eq!(
            match_notch_key_action(NotchTab::Shelf, TimerSubTab::Timer, 53, false, false, false, false, ""),
            Some(NotchKeyAction::Close)
        );
        // Subtle shortcut hints match active top tab & Focus sub-tab (both EN & JA)
        let _lock = crate::i18n::I18N_TEST_LOCK.lock().unwrap();
        tachyon_i18n::set_current_pref(LanguagePref::En);
        assert!(shortcut_hint_for_tab(NotchTab::Media, TimerSubTab::Timer).contains("Tab / ⇧Tab"));
        assert!(
            shortcut_hint_for_tab(NotchTab::Timer, TimerSubTab::Awake).contains("⌃Tab / ⌥Tab")
        );
        assert!(
            shortcut_hint_for_tab(NotchTab::Timer, TimerSubTab::Pomodoro).contains("S Skip")
        );
        assert!(shortcut_hint_for_tab(NotchTab::Shelf, TimerSubTab::Timer).contains("Esc Close"));

        assert!(
            shortcut_hint_for_tab_lang(NotchTab::Timer, TimerSubTab::Pomodoro, ResolvedLang::Ja)
                .contains("S スキップ")
        );
        assert!(
            shortcut_hint_for_tab_lang(NotchTab::Shelf, TimerSubTab::Timer, ResolvedLang::Ja)
                .contains("Esc 閉じる")
        );
    }
}
