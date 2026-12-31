use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::ffi::c_void;
use std::ptr::NonNull;
use std::time::Instant;

use block2::RcBlock;
use objc2::rc::{Retained, Weak};
use objc2::runtime::{AnyObject, Sel};
use objc2::{ClassType, DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::{
    NSApplication, NSBezierPath, NSButton, NSColor, NSControlStateValueOff, NSControlStateValueOn,
    NSEvent, NSEventMask, NSEventModifierFlags, NSEventType, NSFont, NSImage, NSImageScaling,
    NSImageView, NSLineBreakMode, NSLineCapStyle, NSMenu, NSMenuItem, NSRunningApplication,
    NSScreen, NSScrollView, NSSquareStatusItemLength, NSStatusBar, NSStatusItem, NSTextAlignment,
    NSTextField, NSTrackingArea, NSTrackingAreaOptions, NSView, NSVisualEffectView,
};
use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use objc2_foundation::{
    NSDistributedNotificationCenter, NSMutableDictionary, NSNotification, NSNumber, NSObject,
    NSObjectProtocol, NSString, NSTimer,
};
use objc2_quartz_core::CATransaction;
use tachyon_core::ipc_contract::{
    LEGACY_MIXER_SET_VOLUME_NOTIF, LEGACY_MIXER_STATE_CHANGED_NOTIF, MIXER_SET_VOLUME_NOTIF,
    MIXER_STATE_CHANGED_NOTIF, SUITE_LANGUAGE_CHANGED_NOTIF,
};
use tachyon_core::paths::TachyonApp;
use tachyon_core::tcc::{PrivacyPane, open_privacy_pane};
use tachyon_i18n::{
    LanguagePref, broadcast_language_changed, current_pref, init_from_disk, set_and_save_pref,
    set_current_pref,
};
use tachyon_policy::clamp_volume_scalar;
use tachyon_ui::{
    KeyablePanel, PillStyle, TachyonPillButton, TachyonVolumeSlider, make_divider,
    make_glass_backdrop, make_label, tokens,
};

use crate::config::{AppVolumePref, MAX_VOLUME};
use crate::coreaudio;
use crate::i18n::{MixerMsg, footer_apps_adjusted, status_tooltip_active};
use crate::process::AudioApp;
use crate::tap_engine::TapEngine;

const PANEL_WIDTH: f64 = 324.0;
const HEADER_HEIGHT: f64 = 46.0;
const MASTER_SECTION_HEIGHT: f64 = 52.0;
const PERM_BANNER_HEIGHT: f64 = 32.0;
const FOOTER_HEIGHT: f64 = 34.0;
const APPS_HEADER_HEIGHT: f64 = 22.0;
const ROW_HEIGHT: f64 = 58.0;
const ROW_PAD_Y: f64 = 6.0;
const TOGGLE_ROW_HEIGHT: f64 = 30.0;
const NO_ACTIVE_HEIGHT: f64 = 40.0;
const MAX_BODY_HEIGHT: f64 =
    APPS_HEADER_HEIGHT + 5.0 * ROW_HEIGHT + TOGGLE_ROW_HEIGHT + ROW_PAD_Y * 2.0;
const EMPTY_BODY_HEIGHT: f64 = 88.0;

// === Zero-polling GCD main-queue bridge for CoreAudio push notifications ===
unsafe extern "C" {
    static mut _dispatch_main_q: c_void;
    fn dispatch_async_f(
        queue: *mut c_void,
        context: *mut c_void,
        work: unsafe extern "C" fn(*mut c_void),
    );
}

thread_local! {
    static CONTROLLER_WEAK: RefCell<Option<Weak<TachyonMixerController>>> = const { RefCell::new(None) };
}

fn schedule_coreaudio_wakeup() {
    unsafe {
        let main_q = std::ptr::addr_of_mut!(_dispatch_main_q);
        dispatch_async_f(main_q, std::ptr::null_mut(), on_coreaudio_wakeup_main);
    }
}

unsafe extern "C" fn on_coreaudio_wakeup_main(_ctx: *mut c_void) {
    let ctrl = CONTROLLER_WEAK.with(|slot| slot.borrow().as_ref().and_then(|w| w.load()));
    if let Some(ctrl) = ctrl {
        ctrl.handle_coreaudio_wakeup();
    }
}

// === Quiet obsidian icon hover button (for SF Symbol mute & menu controls) ===
pub struct IconHoverIvars {
    hovered: Cell<bool>,
}

define_class!(
    #[unsafe(super(NSButton))]
    #[name = "TachyonMixerIconHoverButton"]
    #[thread_kind = MainThreadOnly]
    #[ivars = IconHoverIvars]
    pub struct IconHoverButton;

    unsafe impl NSObjectProtocol for IconHoverButton {}

    impl IconHoverButton {
        #[unsafe(method(acceptsFirstMouse:))]
        fn accepts_first_mouse(&self, _event: Option<&NSEvent>) -> bool {
            true
        }

        #[unsafe(method(mouseEntered:))]
        fn mouse_entered(&self, _event: &NSEvent) {
            self.ivars().hovered.set(true);
            self.refresh();
        }

        #[unsafe(method(mouseExited:))]
        fn mouse_exited(&self, _event: &NSEvent) {
            self.ivars().hovered.set(false);
            self.refresh();
        }
    }
);

impl IconHoverButton {
    fn new(mtm: MainThreadMarker, frame: CGRect, radius: f64) -> Retained<Self> {
        let this = mtm.alloc::<Self>().set_ivars(IconHoverIvars {
            hovered: Cell::new(false),
        });
        let btn: Retained<Self> = unsafe { msg_send![super(this), initWithFrame: frame] };
        btn.setBordered(false);
        btn.setWantsLayer(true);
        btn.setImageScaling(NSImageScaling::ScaleProportionallyDown);
        if let Some(layer) = btn.layer() {
            layer.setCornerRadius(radius);
            layer.setMasksToBounds(true);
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

    fn refresh(&self) {
        if let Some(layer) = self.layer() {
            CATransaction::begin();
            CATransaction::setDisableActions(true);
            if self.ivars().hovered.get() {
                let bg = tokens::srgb_color(tokens::RGB_BORDER_HAIRLINE, 0.11).CGColor();
                layer.setBackgroundColor(Some(&bg));
            } else {
                layer.setBackgroundColor(None);
            }
            CATransaction::commit();
        }
    }
}

// === Sleek macOS disclosure row for collapsible "Other Apps" drawer ===
pub struct DisclosureRowIvars {
    hovered: Cell<bool>,
    expanded: Cell<bool>,
    target: RefCell<Option<Weak<NSObject>>>,
    action: Cell<Option<Sel>>,
}

define_class!(
    #[unsafe(super(NSView))]
    #[name = "TachyonMixerDisclosureRowView"]
    #[thread_kind = MainThreadOnly]
    #[ivars = DisclosureRowIvars]
    pub struct DisclosureRowView;

    unsafe impl NSObjectProtocol for DisclosureRowView {}

    impl DisclosureRowView {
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
            let bounds = self.bounds();
            if self.ivars().hovered.get() {
                let bg_path = NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(
                    bounds,
                    tokens::RADIUS_CONTROL,
                    tokens::RADIUS_CONTROL,
                );
                tokens::srgb_color(tokens::RGB_BORDER_HAIRLINE, 0.08).setFill();
                bg_path.fill();
            }

            // Crisp vector disclosure chevron (right when collapsed, down when expanded)
            let cx = 14.0;
            let cy = bounds.size.height / 2.0;
            let chev = NSBezierPath::bezierPath();
            if self.ivars().expanded.get() {
                chev.moveToPoint(CGPoint::new(cx - 3.6, cy + 1.8));
                chev.lineToPoint(CGPoint::new(cx, cy - 2.0));
                chev.lineToPoint(CGPoint::new(cx + 3.6, cy + 1.8));
            } else {
                chev.moveToPoint(CGPoint::new(cx - 1.8, cy + 3.6));
                chev.lineToPoint(CGPoint::new(cx + 2.0, cy));
                chev.lineToPoint(CGPoint::new(cx - 1.8, cy - 3.6));
            }
            chev.setLineWidth(1.45);
            chev.setLineCapStyle(NSLineCapStyle::Round);
            tokens::text_secondary().setStroke();
            chev.stroke();
        }
    }
);

impl DisclosureRowView {
    fn new(
        mtm: MainThreadMarker,
        frame: CGRect,
        title: &str,
        count: usize,
        expanded: bool,
        target: &NSObject,
        action: Sel,
    ) -> Retained<Self> {
        let this = mtm.alloc::<Self>().set_ivars(DisclosureRowIvars {
            hovered: Cell::new(false),
            expanded: Cell::new(expanded),
            target: RefCell::new(Some(Weak::new(target))),
            action: Cell::new(Some(action)),
        });
        let view: Retained<Self> = unsafe { msg_send![super(this), initWithFrame: frame] };

        let w = frame.size.width;
        let h = frame.size.height;
        let title_lbl = make_label(
            mtm,
            title,
            CGRect::new(
                CGPoint::new(26.0, (h - 15.0) / 2.0),
                CGSize::new(w - 72.0, 15.0),
            ),
            NSFont::systemFontOfSize_weight(11.5, 0.15),
            tokens::text_secondary(),
        );
        title_lbl.setUsesSingleLineMode(true);
        view.addSubview(&title_lbl);

        let count_lbl = make_label(
            mtm,
            &count.to_string(),
            CGRect::new(
                CGPoint::new(w - 40.0, (h - 15.0) / 2.0),
                CGSize::new(28.0, 15.0),
            ),
            NSFont::monospacedDigitSystemFontOfSize_weight(11.0, 0.1),
            tokens::text_muted(),
        );
        count_lbl.setAlignment(NSTextAlignment::Right);
        view.addSubview(&count_lbl);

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
}

// === Subtle hoverable row container for per-app sliders ===
pub struct HoverRowIvars {
    hovered: Cell<bool>,
}

define_class!(
    #[unsafe(super(NSView))]
    #[name = "TachyonMixerHoverRowView"]
    #[thread_kind = MainThreadOnly]
    #[ivars = HoverRowIvars]
    pub struct HoverRowView;

    unsafe impl NSObjectProtocol for HoverRowView {}

    impl HoverRowView {
        #[unsafe(method(mouseEntered:))]
        fn mouse_entered(&self, _event: &NSEvent) {
            self.ivars().hovered.set(true);
            self.refresh();
        }

        #[unsafe(method(mouseExited:))]
        fn mouse_exited(&self, _event: &NSEvent) {
            self.ivars().hovered.set(false);
            self.refresh();
        }
    }
);

impl HoverRowView {
    fn new(mtm: MainThreadMarker, frame: CGRect) -> Retained<Self> {
        let this = mtm.alloc::<Self>().set_ivars(HoverRowIvars {
            hovered: Cell::new(false),
        });
        let view: Retained<Self> = unsafe { msg_send![super(this), initWithFrame: frame] };
        view.setWantsLayer(true);
        if let Some(layer) = view.layer() {
            layer.setCornerRadius(tokens::RADIUS_PILL);
            layer.setMasksToBounds(true);
        }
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

    fn refresh(&self) {
        if let Some(layer) = self.layer() {
            CATransaction::begin();
            CATransaction::setDisableActions(true);
            if self.ivars().hovered.get() {
                let bg = tokens::srgb_color(tokens::RGB_BORDER_HAIRLINE, 0.065).CGColor();
                layer.setBackgroundColor(Some(&bg));
            } else {
                layer.setBackgroundColor(None);
            }
            CATransaction::commit();
        }
    }
}

struct RowWidgets {
    app_key: String,
    percent_label: Retained<NSTextField>,
    mute_button: Retained<IconHoverButton>,
    slider: Retained<TachyonVolumeSlider>,
}

pub struct MixerControllerIvars {
    status_item: Retained<NSStatusItem>,
    panel: Retained<KeyablePanel>,
    effect_view: Retained<NSVisualEffectView>,
    device_icon: Retained<NSImageView>,
    device_label: Retained<NSTextField>,
    header_divider: Retained<NSView>,
    master_section: Retained<NSView>,
    master_title: Retained<NSTextField>,
    master_percent: Retained<NSTextField>,
    master_mute_btn: Retained<IconHoverButton>,
    master_slider: Retained<TachyonVolumeSlider>,
    master_divider: Retained<NSView>,
    perm_banner: Retained<TachyonPillButton>,
    scroll_view: Retained<NSScrollView>,
    rows_container: Retained<NSView>,
    footer_divider: Retained<NSView>,
    footer_status: Retained<NSTextField>,
    reset_btn: Retained<TachyonPillButton>,
    more_btn: Retained<IconHoverButton>,
    row_widgets: RefCell<Vec<RowWidgets>>,
    engine: RefCell<TapEngine>,
    is_open: Cell<bool>,
    show_other_apps: Cell<bool>,
    session_pinned_keys: RefCell<HashSet<String>>,
    ui_timer: RefCell<Option<Retained<NSTimer>>>,
    global_click_monitor: RefCell<Option<Retained<AnyObject>>>,
    local_key_monitor: RefCell<Option<Retained<AnyObject>>>,
}

define_class!(
    #[unsafe(super(NSObject))]
    #[name = "TachyonMixerController"]
    #[thread_kind = MainThreadOnly]
    #[ivars = MixerControllerIvars]
    pub struct TachyonMixerController;

    unsafe impl NSObjectProtocol for TachyonMixerController {}

    impl TachyonMixerController {
        #[unsafe(method(onStatusButtonClicked:))]
        fn on_status_button_clicked(&self, _sender: Option<&NSObject>) {
            let mtm = MainThreadMarker::from(self);
            let app = NSApplication::sharedApplication(mtm);
            let is_right_click = app.currentEvent().is_some_and(|ev| {
                let ty = ev.r#type();
                let mods = ev.modifierFlags();
                ty == NSEventType::RightMouseUp
                    || ty == NSEventType::RightMouseDown
                    || mods.contains(NSEventModifierFlags::Control)
            });

            if is_right_click {
                self.close_panel();
                self.show_more_menu(mtm);
                return;
            }

            if self.ivars().is_open.get() {
                self.close_panel();
            } else {
                self.open_panel(mtm);
            }
        }

        #[unsafe(method(onMasterSliderChanged:))]
        fn on_master_slider_changed(&self, sender: Option<&TachyonVolumeSlider>) {
            let Some(slider) = sender else { return };
            let vol = clamp_volume_scalar(slider.value(), 1.0) as f32;
            let cur = coreaudio::get_default_master_volume();
            let muted = if cur.muted && vol > 0.01 {
                coreaudio::set_default_master_mute(false);
                false
            } else {
                cur.muted
            };
            let _ = coreaudio::set_default_master_volume(vol);
            Self::style_master_controls(
                &self.ivars().master_percent,
                &self.ivars().master_mute_btn,
                &self.ivars().master_slider,
                vol,
                muted,
                true,
                false,
            );
        }

        #[unsafe(method(onMasterMuteClicked:))]
        fn on_master_mute_clicked(&self, _sender: Option<&NSButton>) {
            let cur = coreaudio::get_default_master_volume();
            let next_muted = !cur.muted;
            let _ = coreaudio::set_default_master_mute(next_muted);
            Self::style_master_controls(
                &self.ivars().master_percent,
                &self.ivars().master_mute_btn,
                &self.ivars().master_slider,
                cur.volume,
                next_muted,
                cur.controllable,
                true,
            );
        }

        #[unsafe(method(onSliderChanged:))]
        fn on_slider_changed(&self, sender: Option<&TachyonVolumeSlider>) {
            let mtm = MainThreadMarker::from(self);
            let Some(slider) = sender else { return };
            let idx = slider.slider_tag() as usize;
            let vol = clamp_volume_scalar(slider.value(), MAX_VOLUME as f64) as f32;
            let should_save = slider.is_final();

            let (app_key, muted) = {
                let rows = self.ivars().row_widgets.borrow();
                let Some(row) = rows.get(idx) else { return };
                let prev = self.ivars().engine.borrow().config.get(&row.app_key);
                let muted = if prev.muted && vol > 0.01 {
                    false
                } else {
                    prev.muted
                };
                Self::style_percent_label(&row.percent_label, vol, muted);
                Self::style_mute_button(&row.mute_button, vol, muted);
                row.slider.set_muted(muted);
                (row.app_key.clone(), muted)
            };

            // Keep touched row pinned in place until panel closes (never vanish mid-drag at 100%).
            self.ivars()
                .session_pinned_keys
                .borrow_mut()
                .insert(app_key.clone());

            self.ivars().engine.borrow_mut().set_app_pref_with_save(
                &app_key,
                AppVolumePref::clamped(vol, muted),
                should_save,
            );
            self.broadcast_volume_state(&app_key, vol, muted);
            self.update_header_and_footer();
            self.update_status_icon(mtm);
        }

        #[unsafe(method(onMuteClicked:))]
        fn on_mute_clicked(&self, sender: Option<&NSButton>) {
            let mtm = MainThreadMarker::from(self);
            let Some(btn) = sender else { return };
            let idx = btn.tag() as usize;

            let (app_key, new_pref) = {
                let rows = self.ivars().row_widgets.borrow();
                let Some(row) = rows.get(idx) else { return };
                let prev = self.ivars().engine.borrow().config.get(&row.app_key);
                let next = AppVolumePref::clamped(prev.volume, !prev.muted);
                Self::style_percent_label(&row.percent_label, next.volume, next.muted);
                Self::style_mute_button(&row.mute_button, next.volume, next.muted);
                row.slider.set_muted(next.muted);
                (row.app_key.clone(), next)
            };

            self.ivars()
                .session_pinned_keys
                .borrow_mut()
                .insert(app_key.clone());

            self.ivars()
                .engine
                .borrow_mut()
                .set_app_pref(&app_key, new_pref);
            self.broadcast_volume_state(&app_key, new_pref.volume, new_pref.muted);
            self.update_header_and_footer();
            self.update_status_icon(mtm);
        }

        #[unsafe(method(onToggleOtherAppsClicked:))]
        fn on_toggle_other_apps_clicked(&self, _sender: Option<&NSObject>) {
            let mtm = MainThreadMarker::from(self);
            let next = !self.ivars().show_other_apps.get();
            self.ivars().show_other_apps.set(next);
            self.rebuild_rows_and_layout(mtm);
        }

        #[unsafe(method(onOpenAudioPermClicked:))]
        fn on_open_audio_perm_clicked(&self, _sender: Option<&NSObject>) {
            self.close_panel();
            let _ = open_privacy_pane(PrivacyPane::ScreenRecording);
        }

        #[unsafe(method(onExternalMediaNotification:))]
        fn on_external_media_notification(&self, _note: Option<&NSNotification>) {
            let mtm = MainThreadMarker::from(self);
            let changed = match self.ivars().engine.try_borrow_mut() {
                Ok(mut eng) => eng.check_live_audio_changes(),
                Err(_) => return,
            };
            self.update_status_icon(mtm);
            if changed && self.ivars().is_open.get() && !self.any_slider_dragging() {
                self.rebuild_rows_and_layout(mtm);
            }
        }

        #[unsafe(method(onResetAllClicked:))]
        fn on_reset_all_clicked(&self, _sender: Option<&NSObject>) {
            let mtm = MainThreadMarker::from(self);
            self.ivars().session_pinned_keys.borrow_mut().clear();
            self.ivars().engine.borrow_mut().reset_all();
            self.broadcast_reset_all();
            self.rebuild_rows_and_layout(mtm);
            self.update_status_icon(mtm);
        }

        /// Remote per-app volume command from companion Tachyon/legacy apps (e.g. TachyonNotch)
        /// so only TachyonMixer owns Core Audio Process Taps (zero double-audio!).
        #[unsafe(method(onRemoteSetVolume:))]
        fn on_remote_set_volume(&self, note: &NSNotification) {
            let mtm = MainThreadMarker::from(self);
            let Some(info) = note.userInfo() else { return };
            let key_ns = NSString::from_str("key");
            let vol_ns = NSString::from_str("volume");
            let mute_ns = NSString::from_str("muted");
            let save_ns = NSString::from_str("save");

            let app_key: Option<String> = unsafe {
                let obj: Option<Retained<AnyObject>> = msg_send![&*info, objectForKey: &*key_ns];
                obj.and_then(|v| {
                    let is_str: bool = msg_send![&*v, isKindOfClass: NSString::class()];
                    if is_str {
                        let s: &NSString = &*(Retained::as_ptr(&v) as *const NSString);
                        Some(s.to_string())
                    } else {
                        None
                    }
                })
            };
            let Some(app_key) = app_key else { return };

            let volume: f32 = unsafe {
                let obj: Option<Retained<AnyObject>> = msg_send![&*info, objectForKey: &*vol_ns];
                obj.and_then(|v| {
                    let is_num: bool = msg_send![&*v, isKindOfClass: NSNumber::class()];
                    if is_num {
                        let n: &NSNumber = &*(Retained::as_ptr(&v) as *const NSNumber);
                        Some(n.floatValue())
                    } else {
                        None
                    }
                })
                .unwrap_or(1.0)
            };
            let muted: bool = unsafe {
                let obj: Option<Retained<AnyObject>> = msg_send![&*info, objectForKey: &*mute_ns];
                obj.and_then(|v| {
                    let is_num: bool = msg_send![&*v, isKindOfClass: NSNumber::class()];
                    if is_num {
                        let n: &NSNumber = &*(Retained::as_ptr(&v) as *const NSNumber);
                        Some(n.boolValue())
                    } else {
                        None
                    }
                })
                .unwrap_or(false)
            };
            let save: bool = unsafe {
                let obj: Option<Retained<AnyObject>> = msg_send![&*info, objectForKey: &*save_ns];
                obj.and_then(|v| {
                    let is_num: bool = msg_send![&*v, isKindOfClass: NSNumber::class()];
                    if is_num {
                        let n: &NSNumber = &*(Retained::as_ptr(&v) as *const NSNumber);
                        Some(n.boolValue())
                    } else {
                        None
                    }
                })
                .unwrap_or(true)
            };

            let pref = AppVolumePref::clamped(volume, muted);
            self.ivars()
                .engine
                .borrow_mut()
                .set_app_pref_with_save(&app_key, pref, save);
            self.update_status_icon(mtm);
            if self.ivars().is_open.get() && !self.any_slider_dragging() {
                self.rebuild_rows_and_layout(mtm);
            }
        }

        #[unsafe(method(onLanguageSystemClicked:))]
        fn on_language_system_clicked(&self, _sender: Option<&NSObject>) {
            let mtm = MainThreadMarker::from(self);
            self.apply_language_pref(mtm, LanguagePref::System);
        }

        #[unsafe(method(onLanguageEnClicked:))]
        fn on_language_en_clicked(&self, _sender: Option<&NSObject>) {
            let mtm = MainThreadMarker::from(self);
            self.apply_language_pref(mtm, LanguagePref::En);
        }

        #[unsafe(method(onLanguageJaClicked:))]
        fn on_language_ja_clicked(&self, _sender: Option<&NSObject>) {
            let mtm = MainThreadMarker::from(self);
            self.apply_language_pref(mtm, LanguagePref::Ja);
        }

        #[unsafe(method(onSuiteLanguageChanged:))]
        fn on_suite_language_changed(&self, note: Option<&NSNotification>) {
            let mtm = MainThreadMarker::from(self);
            let tag = note.and_then(|n| {
                n.object().and_then(|obj| unsafe {
                    let is_str: bool = msg_send![&*obj, isKindOfClass: NSString::class()];
                    if is_str {
                        let s: &NSString = &*(Retained::as_ptr(&obj) as *const NSString);
                        Some(s.to_string())
                    } else {
                        None
                    }
                })
            });

            if let Some(tag) = tag {
                let pref = LanguagePref::from_tag(&tag);
                if current_pref() != pref {
                    set_current_pref(pref);
                }
            } else {
                init_from_disk();
            }
            self.refresh_localized_ui(mtm);
        }

        #[unsafe(method(onMoreMenuClicked:))]
        fn on_more_menu_clicked(&self, _sender: Option<&NSObject>) {
            let mtm = MainThreadMarker::from(self);
            self.show_more_menu(mtm);
        }

        #[unsafe(method(onCheckForUpdatesClicked:))]
        fn on_check_for_updates_clicked(&self, _sender: Option<&NSObject>) {
            let mtm = MainThreadMarker::from(self);
            self.close_panel();
            tachyon_ui::present_update_check_dialog(
                mtm,
                tachyon_core::paths::TachyonApp::Mixer,
                env!("CARGO_PKG_VERSION"),
            );
        }

        #[unsafe(method(onQuitClicked:))]
        fn on_quit_clicked(&self, _sender: Option<&NSObject>) {
            let mtm = MainThreadMarker::from(self);
            self.close_panel();
            self.stop_ui_timer();
            self.ivars().engine.borrow_mut().reset_all();
            NSApplication::sharedApplication(mtm).terminate(None);
        }

        #[unsafe(method(onUiTimerTick:))]
        fn on_ui_timer_tick(&self, _timer: Option<&NSTimer>) {
            let mtm = MainThreadMarker::from(self);
            if !self.ivars().is_open.get() {
                self.stop_ui_timer();
                return;
            }

            let (changed, expired) = {
                let mut eng = self.ivars().engine.borrow_mut();
                let delta = eng.poll_coreaudio_events();
                let live_changed = if delta.apps_changed {
                    true
                } else {
                    eng.check_live_audio_changes()
                };
                let e = eng.prune_expired_recent();
                (live_changed, e)
            };

            if (changed || expired) && !self.any_slider_dragging() {
                self.rebuild_rows_and_layout(mtm);
            } else {
                self.update_header_and_footer();
            }
            self.update_status_icon(mtm);
        }
    }
);

impl TachyonMixerController {
    pub fn new(mtm: MainThreadMarker) -> Retained<Self> {
        let engine = TapEngine::new_with_wakeup(Some(schedule_coreaudio_wakeup));
        let status_bar = NSStatusBar::systemStatusBar();
        let status_item = status_bar.statusItemWithLength(NSSquareStatusItemLength);
        status_item.setAutosaveName(Some(&NSString::from_str("TachyonMixerStatus")));

        let init_h = HEADER_HEIGHT + MASTER_SECTION_HEIGHT + EMPTY_BODY_HEIGHT + FOOTER_HEIGHT;
        let init_rect = CGRect::new(CGPoint::new(0.0, 0.0), CGSize::new(PANEL_WIDTH, init_h));
        let panel = KeyablePanel::new_floating_hud(mtm, init_rect);
        let effect_view = make_glass_backdrop(mtm, init_rect, tokens::RADIUS_WINDOW);
        panel.setContentView(Some(&effect_view));

        // === Header widgets ===
        let device_icon = NSImageView::initWithFrame(
            mtm.alloc(),
            CGRect::new(CGPoint::new(15.0, init_h - 30.0), CGSize::new(16.0, 16.0)),
        );
        device_icon.setImageScaling(NSImageScaling::ScaleProportionallyDown);
        device_icon.setContentTintColor(Some(&tokens::text_secondary()));
        effect_view.addSubview(&device_icon);

        let device_label = make_label(
            mtm,
            MixerMsg::SoundOutput.t(),
            CGRect::new(
                CGPoint::new(37.0, init_h - 32.0),
                CGSize::new(PANEL_WIDTH - 76.0, 19.0),
            ),
            NSFont::systemFontOfSize_weight(13.0, 0.25),
            tokens::text_primary(),
        );
        device_label.setUsesSingleLineMode(true);
        device_label.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
        effect_view.addSubview(&device_label);

        let more_btn = IconHoverButton::new(
            mtm,
            CGRect::new(
                CGPoint::new(PANEL_WIDTH - 36.0, init_h - 35.0),
                CGSize::new(26.0, 26.0),
            ),
            7.0,
        );
        if let Some(img) = NSImage::imageWithSystemSymbolName_accessibilityDescription(
            &NSString::from_str("ellipsis"),
            Some(&NSString::from_str(MixerMsg::OptionsTooltip.t())),
        ) {
            img.setTemplate(true);
            more_btn.setImage(Some(&img));
        }
        more_btn.setContentTintColor(Some(&tokens::text_secondary()));
        more_btn.setToolTip(Some(&NSString::from_str(MixerMsg::OptionsTooltip.t())));
        effect_view.addSubview(&more_btn);

        let header_divider = make_divider(
            mtm,
            CGRect::new(
                CGPoint::new(14.0, init_h - HEADER_HEIGHT),
                CGSize::new(PANEL_WIDTH - 28.0, 0.75),
            ),
        );
        effect_view.addSubview(&header_divider);

        // === System Master Output Volume section (0–100%, direct CoreAudio device control) ===
        let master_y = init_h - HEADER_HEIGHT - MASTER_SECTION_HEIGHT;
        let master_section = NSView::initWithFrame(
            mtm.alloc(),
            CGRect::new(
                CGPoint::new(0.0, master_y),
                CGSize::new(PANEL_WIDTH, MASTER_SECTION_HEIGHT),
            ),
        );
        let master_title = make_label(
            mtm,
            MixerMsg::MasterVolume.t(),
            CGRect::new(
                CGPoint::new(15.0, MASTER_SECTION_HEIGHT - 20.0),
                CGSize::new(PANEL_WIDTH - 91.0, 15.0),
            ),
            NSFont::systemFontOfSize_weight(11.0, 0.22),
            tokens::text_secondary(),
        );
        master_title.setUsesSingleLineMode(true);
        master_section.addSubview(&master_title);

        let master_percent = make_label(
            mtm,
            "100%",
            CGRect::new(
                CGPoint::new(PANEL_WIDTH - 71.0, MASTER_SECTION_HEIGHT - 20.0),
                CGSize::new(56.0, 15.0),
            ),
            NSFont::monospacedDigitSystemFontOfSize_weight(11.5, 0.15),
            tokens::text_primary(),
        );
        master_percent.setAlignment(NSTextAlignment::Right);
        master_percent.setUsesSingleLineMode(true);
        master_section.addSubview(&master_percent);

        let master_mute_btn = IconHoverButton::new(
            mtm,
            CGRect::new(CGPoint::new(12.0, 7.0), CGSize::new(24.0, 22.0)),
            6.0,
        );
        master_mute_btn.setToolTip(Some(&NSString::from_str(MixerMsg::MuteSystemTooltip.t())));
        master_section.addSubview(&master_mute_btn);

        let master_state = coreaudio::get_default_master_volume();
        let master_slider = TachyonVolumeSlider::new(
            mtm,
            CGRect::new(
                CGPoint::new(40.0, 7.0),
                CGSize::new(PANEL_WIDTH - 54.0, 22.0),
            ),
            master_state.volume as f64,
            1.0,
            master_state.muted,
        );
        master_slider.set_show_detent(false);
        master_slider.setToolTip(Some(&NSString::from_str(MixerMsg::MasterSliderTooltip.t())));
        master_section.addSubview(&master_slider);
        effect_view.addSubview(&master_section);

        let master_divider = make_divider(
            mtm,
            CGRect::new(
                CGPoint::new(14.0, master_y),
                CGSize::new(PANEL_WIDTH - 28.0, 0.75),
            ),
        );
        effect_view.addSubview(&master_divider);

        // Optional audio permission banner (hidden unless a tap looks silenced)
        let perm_banner = TachyonPillButton::new_with_options(
            mtm,
            CGRect::new(
                CGPoint::new(12.0, master_y - PERM_BANNER_HEIGHT),
                CGSize::new(PANEL_WIDTH - 24.0, 26.0),
            ),
            MixerMsg::PermBanner.t(),
            PillStyle::Danger,
            tokens::RADIUS_CONTROL,
            10.5,
            0.22,
            None,
            None,
        );
        perm_banner.setHidden(true);
        effect_view.addSubview(&perm_banner);

        // Scrollable app list
        let scroll_view = NSScrollView::initWithFrame(
            mtm.alloc(),
            CGRect::new(
                CGPoint::new(0.0, FOOTER_HEIGHT),
                CGSize::new(PANEL_WIDTH, EMPTY_BODY_HEIGHT),
            ),
        );
        scroll_view.setHasVerticalScroller(true);
        scroll_view.setAutohidesScrollers(true);
        scroll_view.setDrawsBackground(false);

        let rows_container = NSView::initWithFrame(
            mtm.alloc(),
            CGRect::new(
                CGPoint::new(0.0, 0.0),
                CGSize::new(PANEL_WIDTH, EMPTY_BODY_HEIGHT),
            ),
        );
        scroll_view.setDocumentView(Some(&rows_container));
        effect_view.addSubview(&scroll_view);

        // Quiet micro-footer (generous margin inside bottom 18pt corners)
        let footer_divider = make_divider(
            mtm,
            CGRect::new(
                CGPoint::new(14.0, FOOTER_HEIGHT),
                CGSize::new(PANEL_WIDTH - 28.0, 0.75),
            ),
        );
        effect_view.addSubview(&footer_divider);

        let footer_status = make_label(
            mtm,
            MixerMsg::FooterIdle.t(),
            CGRect::new(CGPoint::new(15.0, 9.5), CGSize::new(PANEL_WIDTH - 102.0, 15.0)),
            NSFont::systemFontOfSize(10.5),
            tokens::text_muted(),
        );
        footer_status.setUsesSingleLineMode(true);
        effect_view.addSubview(&footer_status);

        let reset_btn = TachyonPillButton::new_with_options(
            mtm,
            CGRect::new(
                CGPoint::new(PANEL_WIDTH - 80.0, 6.0),
                CGSize::new(68.0, 22.0),
            ),
            MixerMsg::Reset.t(),
            PillStyle::Subtle,
            tokens::RADIUS_CONTROL,
            11.0,
            0.20,
            None,
            None,
        );
        reset_btn.setToolTip(Some(&NSString::from_str(MixerMsg::ResetAllTooltip.t())));
        effect_view.addSubview(&reset_btn);

        let this = mtm.alloc::<Self>().set_ivars(MixerControllerIvars {
            status_item,
            panel,
            effect_view,
            device_icon,
            device_label,
            header_divider,
            master_section,
            master_title,
            master_percent,
            master_mute_btn,
            master_slider,
            master_divider,
            perm_banner,
            scroll_view,
            rows_container,
            footer_divider,
            footer_status,
            reset_btn,
            more_btn,
            row_widgets: RefCell::new(Vec::new()),
            engine: RefCell::new(engine),
            is_open: Cell::new(false),
            show_other_apps: Cell::new(false),
            session_pinned_keys: RefCell::new(HashSet::new()),
            ui_timer: RefCell::new(None),
            global_click_monitor: RefCell::new(None),
            local_key_monitor: RefCell::new(None),
        });
        let controller: Retained<Self> = unsafe { msg_send![super(this), init] };

        CONTROLLER_WEAK.with(|slot| {
            *slot.borrow_mut() = Some(Weak::new(&controller));
        });
        // Clear any wakeup flag that could have fired during init before CONTROLLER_WEAK was set.
        controller.ivars().engine.borrow().clear_wakeup_flag();

        unsafe {
            controller.ivars().more_btn.setTarget(Some(&controller));
            controller
                .ivars()
                .more_btn
                .setAction(Some(sel!(onMoreMenuClicked:)));

            controller.ivars().reset_btn.setTarget(Some(&controller));
            controller
                .ivars()
                .reset_btn
                .setAction(Some(sel!(onResetAllClicked:)));

            controller.ivars().perm_banner.setTarget(Some(&controller));
            controller
                .ivars()
                .perm_banner
                .setAction(Some(sel!(onOpenAudioPermClicked:)));

            controller
                .ivars()
                .master_mute_btn
                .setTarget(Some(&controller));
            controller
                .ivars()
                .master_mute_btn
                .setAction(Some(sel!(onMasterMuteClicked:)));
        }
        controller
            .ivars()
            .master_slider
            .set_target_action(&controller, sel!(onMasterSliderChanged:));

        if let Some(btn) = controller.ivars().status_item.button(mtm) {
            unsafe {
                btn.setTarget(Some(&controller));
                btn.setAction(Some(sel!(onStatusButtonClicked:)));
                let mask = NSEventMask::LeftMouseUp | NSEventMask::RightMouseUp;
                btn.sendActionOn(mask);
            }
        }

        controller.update_status_icon(mtm);
        controller.update_header_and_footer();

        // Listen for canonical + legacy remote volume commands, suite language changes,
        // and zero-CPU media playback notifications.
        let center = NSDistributedNotificationCenter::defaultCenter();
        unsafe {
            center.addObserver_selector_name_object(
                &controller,
                sel!(onRemoteSetVolume:),
                Some(&NSString::from_str(MIXER_SET_VOLUME_NOTIF)),
                None,
            );
            center.addObserver_selector_name_object(
                &controller,
                sel!(onRemoteSetVolume:),
                Some(&NSString::from_str(LEGACY_MIXER_SET_VOLUME_NOTIF)),
                None,
            );
            center.addObserver_selector_name_object(
                &controller,
                sel!(onSuiteLanguageChanged:),
                Some(&NSString::from_str(SUITE_LANGUAGE_CHANGED_NOTIF)),
                None,
            );
            center.addObserver_selector_name_object(
                &controller,
                sel!(onExternalMediaNotification:),
                Some(&NSString::from_str("com.apple.Music.playerInfo")),
                None,
            );
            center.addObserver_selector_name_object(
                &controller,
                sel!(onExternalMediaNotification:),
                Some(&NSString::from_str("com.spotify.client.PlaybackStateChanged")),
                None,
            );
        }

        // Pure event-driven CoreAudio push when closed -> zero polling timers!
        controller
    }

    fn apply_language_pref(&self, mtm: MainThreadMarker, pref: LanguagePref) {
        if set_and_save_pref(pref).is_err() {
            set_current_pref(pref);
            broadcast_language_changed(pref);
        }
        self.refresh_localized_ui(mtm);
    }

    fn refresh_localized_ui(&self, mtm: MainThreadMarker) {
        self.ivars()
            .more_btn
            .setToolTip(Some(&NSString::from_str(MixerMsg::OptionsTooltip.t())));
        self.ivars()
            .master_mute_btn
            .setToolTip(Some(&NSString::from_str(MixerMsg::MuteSystemTooltip.t())));
        self.ivars()
            .master_slider
            .setToolTip(Some(&NSString::from_str(MixerMsg::MasterSliderTooltip.t())));
        self.ivars().perm_banner.set_label(MixerMsg::PermBanner.t());
        self.ivars().reset_btn.set_label(MixerMsg::Reset.t());
        self.ivars()
            .reset_btn
            .setToolTip(Some(&NSString::from_str(MixerMsg::ResetAllTooltip.t())));

        self.update_status_icon(mtm);
        if self.ivars().is_open.get() {
            self.rebuild_rows_and_layout(mtm);
        } else {
            self.update_header_and_footer();
        }
    }

    fn post_mixer_state_notification(&self, dict: &NSMutableDictionary<NSString, AnyObject>) {
        let center = NSDistributedNotificationCenter::defaultCenter();
        let canonical_name = NSString::from_str(MIXER_STATE_CHANGED_NOTIF);
        let canonical_obj = NSString::from_str(TachyonApp::Mixer.bundle_id());
        let legacy_name = NSString::from_str(LEGACY_MIXER_STATE_CHANGED_NOTIF);
        let legacy_obj = NSString::from_str("feather-mixer");
        unsafe {
            let _: () = msg_send![
                &center,
                postNotificationName: &*canonical_name,
                object: &*canonical_obj,
                userInfo: dict,
                deliverImmediately: objc2::runtime::Bool::YES
            ];
            let _: () = msg_send![
                &center,
                postNotificationName: &*legacy_name,
                object: &*legacy_obj,
                userInfo: dict,
                deliverImmediately: objc2::runtime::Bool::YES
            ];
        }
    }

    fn broadcast_volume_state(&self, app_key: &str, volume: f32, muted: bool) {
        let dict = NSMutableDictionary::<NSString, AnyObject>::new();
        unsafe {
            let k_key = NSString::from_str("key");
            let v_key = NSString::from_str(app_key);
            let _: () = msg_send![&dict, setObject: &*v_key, forKey: &*k_key];

            let k_vol = NSString::from_str("volume");
            let v_vol = NSNumber::new_f32(volume);
            let _: () = msg_send![&dict, setObject: &*v_vol, forKey: &*k_vol];

            let k_mute = NSString::from_str("muted");
            let v_mute = NSNumber::new_bool(muted);
            let _: () = msg_send![&dict, setObject: &*v_mute, forKey: &*k_mute];
        }
        self.post_mixer_state_notification(&dict);
    }

    fn broadcast_reset_all(&self) {
        let dict = NSMutableDictionary::<NSString, AnyObject>::new();
        unsafe {
            let k_reset = NSString::from_str("resetAll");
            let v_reset = NSNumber::new_bool(true);
            let _: () = msg_send![&dict, setObject: &*v_reset, forKey: &*k_reset];
        }
        self.post_mixer_state_notification(&dict);
    }

    fn handle_coreaudio_wakeup(&self) {
        let mtm = MainThreadMarker::from(self);
        let delta = match self.ivars().engine.try_borrow_mut() {
            Ok(mut eng) => eng.poll_coreaudio_events(),
            Err(_) => {
                // Re-dispatch on the next runloop turn so no CoreAudio push event is ever dropped.
                schedule_coreaudio_wakeup();
                return;
            }
        };
        if !delta.apps_changed && !delta.master_changed {
            return;
        }
        self.update_status_icon(mtm);
        if self.ivars().is_open.get() {
            if delta.apps_changed && !self.any_slider_dragging() {
                self.rebuild_rows_and_layout(mtm);
            } else if delta.master_changed {
                self.update_header_and_footer();
            }
        }
    }

    fn any_slider_dragging(&self) -> bool {
        self.ivars().master_slider.is_dragging()
            || self
                .ivars()
                .row_widgets
                .borrow()
                .iter()
                .any(|r| r.slider.is_dragging())
    }

    fn open_panel(&self, mtm: MainThreadMarker) {
        self.ivars().show_other_apps.set(false);
        self.ivars().session_pinned_keys.borrow_mut().clear();
        self.ivars().engine.borrow_mut().refresh_apps_and_sync_taps();
        self.rebuild_rows_and_layout(mtm);
        self.update_status_icon(mtm);
        self.ivars().is_open.set(true);
        self.ivars().panel.orderFrontRegardless();
        self.start_dismiss_monitors();
        self.start_ui_timer();
    }

    fn close_panel(&self) {
        self.ivars().is_open.set(false);
        self.ivars().show_other_apps.set(false);
        self.ivars().session_pinned_keys.borrow_mut().clear();
        self.stop_dismiss_monitors();
        self.stop_ui_timer();
        self.ivars().panel.orderOut(None);
    }

    fn start_dismiss_monitors(&self) {
        self.stop_dismiss_monitors();

        let weak_g = Weak::new(self);
        let global_block = RcBlock::new(move |_ev: NonNull<NSEvent>| {
            let Some(ctrl) = weak_g.load() else { return };
            if !ctrl.ivars().is_open.get() {
                return;
            }
            let mtm = MainThreadMarker::from(&*ctrl);
            let pt = NSEvent::mouseLocation();
            let panel_rect = ctrl.ivars().panel.frame();
            let toggle_rect = ctrl.status_button_screen_rect(mtm);
            if !point_in_rect(pt, panel_rect) && !point_in_rect(pt, toggle_rect) {
                ctrl.close_panel();
            }
        });
        let click_mask = NSEventMask::LeftMouseDown | NSEventMask::RightMouseDown;
        let g_mon =
            NSEvent::addGlobalMonitorForEventsMatchingMask_handler(click_mask, &global_block);
        *self.ivars().global_click_monitor.borrow_mut() = g_mon;

        let weak_l = Weak::new(self);
        let local_block = RcBlock::new(move |ev_ptr: NonNull<NSEvent>| -> *mut NSEvent {
            let ev = unsafe { ev_ptr.as_ref() };
            if ev.r#type() == NSEventType::KeyDown
                && ev.keyCode() == 53
                && let Some(ctrl) = weak_l.load()
                && ctrl.ivars().is_open.get()
            {
                ctrl.close_panel();
                return std::ptr::null_mut();
            }
            ev_ptr.as_ptr()
        });
        let l_mon = unsafe {
            NSEvent::addLocalMonitorForEventsMatchingMask_handler(
                NSEventMask::KeyDown,
                &local_block,
            )
        };
        *self.ivars().local_key_monitor.borrow_mut() = l_mon;
    }

    fn stop_dismiss_monitors(&self) {
        if let Some(mon) = self.ivars().global_click_monitor.borrow_mut().take() {
            unsafe { NSEvent::removeMonitor(&mon) };
        }
        if let Some(mon) = self.ivars().local_key_monitor.borrow_mut().take() {
            unsafe { NSEvent::removeMonitor(&mon) };
        }
    }

    fn status_button_screen_rect(&self, mtm: MainThreadMarker) -> CGRect {
        if let Some(btn) = self.ivars().status_item.button(mtm)
            && let Some(win) = btn.window()
        {
            let in_win = btn.convertRect_toView(btn.bounds(), None);
            return win.convertRectToScreen(in_win);
        }
        CGRect::new(CGPoint::new(1120.0, 860.0), CGSize::new(24.0, 24.0))
    }

    fn position_panel(&self, mtm: MainThreadMarker, panel_h: f64) {
        let anchor = self.status_button_screen_rect(mtm);
        let screen_frame = NSScreen::mainScreen(mtm)
            .map(|s| s.visibleFrame())
            .unwrap_or_else(|| CGRect::new(CGPoint::new(0.0, 0.0), CGSize::new(1440.0, 900.0)));

        let desired_x = anchor.origin.x + (anchor.size.width / 2.0) - (PANEL_WIDTH / 2.0);
        let min_x = screen_frame.origin.x + 10.0;
        let max_x = screen_frame.origin.x + screen_frame.size.width - PANEL_WIDTH - 10.0;
        let final_x = desired_x.clamp(min_x, max_x.max(min_x));
        let final_y = (anchor.origin.y - panel_h - 6.0)
            .min(screen_frame.origin.y + screen_frame.size.height - panel_h - 6.0);

        self.ivars().panel.setFrame_display(
            CGRect::new(
                CGPoint::new(final_x, final_y),
                CGSize::new(PANEL_WIDTH, panel_h),
            ),
            true,
        );
        self.ivars().effect_view.setFrame(CGRect::new(
            CGPoint::new(0.0, 0.0),
            CGSize::new(PANEL_WIDTH, panel_h),
        ));
    }

    fn show_more_menu(&self, mtm: MainThreadMarker) {
        let menu = NSMenu::new(mtm);

        let reset_mi = unsafe {
            NSMenuItem::initWithTitle_action_keyEquivalent(
                mtm.alloc(),
                &NSString::from_str(MixerMsg::ResetAllMenu.t()),
                Some(sel!(onResetAllClicked:)),
                &NSString::from_str(""),
            )
        };
        unsafe { reset_mi.setTarget(Some(self)) };
        menu.addItem(&reset_mi);

        menu.addItem(&NSMenuItem::separatorItem(mtm));

        // Bilingual Language (言語) submenu
        let lang_mi = unsafe {
            NSMenuItem::initWithTitle_action_keyEquivalent(
                mtm.alloc(),
                &NSString::from_str(MixerMsg::Language.t()),
                None,
                &NSString::from_str(""),
            )
        };
        let lang_submenu = NSMenu::new(mtm);
        let active_pref = current_pref();
        let lang_options = [
            (
                LanguagePref::System,
                MixerMsg::LanguageSystem.t(),
                sel!(onLanguageSystemClicked:),
            ),
            (
                LanguagePref::En,
                MixerMsg::LanguageEn.t(),
                sel!(onLanguageEnClicked:),
            ),
            (
                LanguagePref::Ja,
                MixerMsg::LanguageJa.t(),
                sel!(onLanguageJaClicked:),
            ),
        ];
        for (pref, title, action) in lang_options {
            let mi = unsafe {
                NSMenuItem::initWithTitle_action_keyEquivalent(
                    mtm.alloc(),
                    &NSString::from_str(title),
                    Some(action),
                    &NSString::from_str(""),
                )
            };
            unsafe { mi.setTarget(Some(self)) };
            mi.setState(if active_pref == pref {
                NSControlStateValueOn
            } else {
                NSControlStateValueOff
            });
            lang_submenu.addItem(&mi);
        }
        lang_mi.setSubmenu(Some(&lang_submenu));
        menu.addItem(&lang_mi);

        menu.addItem(&NSMenuItem::separatorItem(mtm));

        let perm_hdr = unsafe {
            NSMenuItem::initWithTitle_action_keyEquivalent(
                mtm.alloc(),
                &NSString::from_str(MixerMsg::Permissions.t()),
                None,
                &NSString::from_str(""),
            )
        };
        perm_hdr.setEnabled(false);
        menu.addItem(&perm_hdr);

        let silenced = self.ivars().engine.borrow().any_tap_looks_silenced();
        let active = self.ivars().engine.borrow().active_tap_count();
        let perm_title = if silenced {
            MixerMsg::PermMenuSilenced.t()
        } else if active > 0 {
            MixerMsg::PermMenuActive.t()
        } else {
            MixerMsg::PermMenuIdle.t()
        };
        let perm_mi = unsafe {
            NSMenuItem::initWithTitle_action_keyEquivalent(
                mtm.alloc(),
                &NSString::from_str(perm_title),
                Some(sel!(onOpenAudioPermClicked:)),
                &NSString::from_str(""),
            )
        };
        unsafe { perm_mi.setTarget(Some(self)) };
        menu.addItem(&perm_mi);

        menu.addItem(&NSMenuItem::separatorItem(mtm));

        let upd_mi = unsafe {
            NSMenuItem::initWithTitle_action_keyEquivalent(
                mtm.alloc(),
                &NSString::from_str(tachyon_i18n::CommonMsg::CheckForUpdates.t()),
                Some(sel!(onCheckForUpdatesClicked:)),
                &NSString::from_str(""),
            )
        };
        unsafe { upd_mi.setTarget(Some(self)) };
        menu.addItem(&upd_mi);

        let quit_mi = unsafe {
            NSMenuItem::initWithTitle_action_keyEquivalent(
                mtm.alloc(),
                &NSString::from_str(MixerMsg::Quit.t()),
                Some(sel!(onQuitClicked:)),
                &NSString::from_str("q"),
            )
        };
        unsafe { quit_mi.setTarget(Some(self)) };
        menu.addItem(&quit_mi);

        if self.ivars().is_open.get() {
            let btn = &self.ivars().more_btn;
            let _ = menu.popUpMenuPositioningItem_atLocation_inView(
                None,
                CGPoint::new(0.0, -4.0),
                Some(btn),
            );
        } else {
            self.ivars().status_item.setMenu(Some(&menu));
            if let Some(btn) = self.ivars().status_item.button(mtm) {
                unsafe { btn.performClick(None) };
            }
            self.ivars().status_item.setMenu(None);
        }
    }

    fn start_ui_timer(&self) {
        if self.ivars().ui_timer.borrow().is_some() {
            return;
        }
        let timer = unsafe {
            NSTimer::scheduledTimerWithTimeInterval_target_selector_userInfo_repeats(
                0.8,
                self,
                sel!(onUiTimerTick:),
                None,
                true,
            )
        };
        *self.ivars().ui_timer.borrow_mut() = Some(timer);
    }

    fn stop_ui_timer(&self) {
        if let Some(timer) = self.ivars().ui_timer.borrow_mut().take() {
            timer.invalidate();
        }
    }

    fn update_status_icon(&self, mtm: MainThreadMarker) {
        let active = self.ivars().engine.borrow().active_tap_count();
        if let Some(btn) = self.ivars().status_item.button(mtm) {
            let img = make_mixer_menubar_icon(active > 0);
            btn.setImage(Some(&img));
            btn.setTitle(&NSString::from_str(""));
            let tip = if active > 0 {
                status_tooltip_active(active)
            } else {
                MixerMsg::StatusTooltipIdle.t().to_string()
            };
            btn.setToolTip(Some(&NSString::from_str(&tip)));
        }
    }

    fn update_header_and_footer(&self) {
        let eng = self.ivars().engine.borrow();
        let out_name = eng.current_output_device_name();
        let active = eng.active_tap_count();
        let silenced = eng.any_tap_looks_silenced();

        // Pick native Apple SF Symbol matching current output hardware
        let lower = out_name.to_lowercase();
        let dev_sym = if lower.contains("airpods max") {
            "airpodsmax"
        } else if lower.contains("airpods pro") {
            "airpodspro"
        } else if lower.contains("airpods") {
            "airpods"
        } else if lower.contains("headphone") || lower.contains("ear") || lower.contains("beats") {
            "headphones"
        } else if lower.contains("display") || lower.contains("hdmi") || lower.contains("tv") {
            "display"
        } else if lower.contains("macbook") || lower.contains("built-in") || lower.contains("speaker")
        {
            "laptopcomputer"
        } else {
            "hifispeaker"
        };
        if let Some(img) = NSImage::imageWithSystemSymbolName_accessibilityDescription(
            &NSString::from_str(dev_sym),
            None,
        ) {
            img.setTemplate(true);
            self.ivars().device_icon.setImage(Some(&img));
        }

        let header_text = if let Some(ref err) = eng.last_error {
            format!("{out_name} · {err}")
        } else {
            out_name
        };
        self.ivars()
            .device_label
            .setStringValue(&NSString::from_str(&header_text));

        self.ivars().perm_banner.setHidden(!silenced);

        let footer_text = if silenced {
            MixerMsg::FooterPermRequired.t().to_string()
        } else if active == 0 {
            MixerMsg::FooterIdle.t().to_string()
        } else {
            footer_apps_adjusted(active)
        };
        self.ivars()
            .footer_status
            .setStringValue(&NSString::from_str(&footer_text));

        let reset_btn = &self.ivars().reset_btn;
        reset_btn.setEnabled(active > 0);
        reset_btn.set_style(if active > 0 {
            PillStyle::Neutral
        } else {
            PillStyle::Subtle
        });

        // Sync system Master Output Volume (direct hardware/CoreAudio query, zero overhead)
        if !self.ivars().master_slider.is_dragging() {
            let m = coreaudio::get_default_master_volume();
            Self::style_master_controls(
                &self.ivars().master_percent,
                &self.ivars().master_mute_btn,
                &self.ivars().master_slider,
                m.volume,
                m.muted,
                m.controllable,
                true,
            );
            let title = if m.controllable {
                MixerMsg::MasterVolume.t()
            } else {
                MixerMsg::MasterVolumeFixed.t()
            };
            self.ivars()
                .master_title
                .setStringValue(&NSString::from_str(title));
        }
    }

    fn style_master_controls(
        lbl: &NSTextField,
        mute_btn: &IconHoverButton,
        slider: &TachyonVolumeSlider,
        volume: f32,
        muted: bool,
        controllable: bool,
        sync_slider_value: bool,
    ) {
        let clamped = clamp_volume_scalar(volume as f64, 1.0);
        if sync_slider_value {
            slider.set_value(clamped);
        }
        slider.set_muted(muted);
        let pct = (clamped * 100.0).round() as i32;
        let text = if !controllable {
            MixerMsg::Fixed.t().to_string()
        } else if muted {
            MixerMsg::Muted.t().to_string()
        } else {
            format!("{pct}%")
        };
        lbl.setStringValue(&NSString::from_str(&text));
        let color = if muted {
            tokens::accent_coral()
        } else if !controllable {
            tokens::text_muted()
        } else {
            tokens::text_primary()
        };
        lbl.setTextColor(Some(&color));
        Self::style_mute_button(mute_btn, clamped as f32, muted);
    }

    fn style_mute_button(btn: &IconHoverButton, volume: f32, muted: bool) {
        let sym = if muted || volume < 0.005 {
            "speaker.slash.fill"
        } else if volume < 0.45 {
            "speaker.wave.1.fill"
        } else if volume <= 1.02 {
            "speaker.wave.2.fill"
        } else {
            "speaker.wave.3.fill"
        };
        if let Some(img) = NSImage::imageWithSystemSymbolName_accessibilityDescription(
            &NSString::from_str(sym),
            Some(&NSString::from_str(MixerMsg::ToggleMuteAccessibility.t())),
        ) {
            img.setTemplate(true);
            btn.setImage(Some(&img));
            btn.setTitle(&NSString::from_str(""));
        }
        let tint = if muted {
            tokens::accent_coral()
        } else if volume > 1.01 {
            tokens::accent_amber()
        } else {
            tokens::text_secondary()
        };
        btn.setContentTintColor(Some(&tint));
    }

    fn style_percent_label(lbl: &NSTextField, volume: f32, muted: bool) {
        let clamped = clamp_volume_scalar(volume as f64, MAX_VOLUME as f64);
        let pct = (clamped * 100.0).round() as i32;
        let text = if muted {
            MixerMsg::Muted.t().to_string()
        } else {
            format!("{pct}%")
        };
        lbl.setStringValue(&NSString::from_str(&text));

        let color = if muted {
            tokens::accent_coral()
        } else if pct > 100 {
            tokens::accent_amber()
        } else if pct < 100 {
            tokens::text_primary()
        } else {
            tokens::text_secondary()
        };
        lbl.setTextColor(Some(&color));
    }

    #[allow(clippy::too_many_arguments)]
    fn append_app_row(
        &self,
        mtm: MainThreadMarker,
        container: &NSView,
        y_row: f64,
        idx: usize,
        app: AudioApp,
        pref: AppVolumePref,
        is_recent: bool,
        dimmed_name: bool,
        draw_separator: bool,
    ) -> RowWidgets {
        let row_w = PANEL_WIDTH - 16.0;
        let row = HoverRowView::new(
            mtm,
            CGRect::new(CGPoint::new(8.0, y_row), CGSize::new(row_w, ROW_HEIGHT)),
        );

        // App icon (20x20 crisp native size)
        let icon_view = NSImageView::initWithFrame(
            mtm.alloc(),
            CGRect::new(CGPoint::new(8.0, ROW_HEIGHT - 25.0), CGSize::new(20.0, 20.0)),
        );
        icon_view.setImageScaling(NSImageScaling::ScaleProportionallyUpOrDown);
        if let Some(running) =
            NSRunningApplication::runningApplicationWithProcessIdentifier(app.pid)
            && let Some(icon) = running.icon()
        {
            icon_view.setImage(Some(&icon));
        }
        row.addSubview(&icon_view);

        // Subtle status dot: green for playing now, warm amber for recently played (60s catch)
        let name_x = if app.is_playing || is_recent {
            let dot = NSView::initWithFrame(
                mtm.alloc(),
                CGRect::new(CGPoint::new(34.0, ROW_HEIGHT - 18.0), CGSize::new(5.0, 5.0)),
            );
            dot.setWantsLayer(true);
            if let Some(l) = dot.layer() {
                l.setCornerRadius(2.5);
                let color = if app.is_playing {
                    tokens::accent_green().CGColor()
                } else {
                    tokens::accent_amber().CGColor()
                };
                l.setBackgroundColor(Some(&color));
            }
            if is_recent && !app.is_playing {
                dot.setToolTip(Some(&NSString::from_str(
                    MixerMsg::PlayedRecentlyTooltip.t(),
                )));
            }
            row.addSubview(&dot);
            43.0
        } else {
            34.0
        };

        // Right-side reservation (generous room for EN/JA "Muted" / "ミュート" & "Recent" / "最近")
        let show_recent_tag = is_recent && !app.is_playing;
        let right_reserve = if show_recent_tag { 112.0 } else { 66.0 };

        // App name
        let name_color = if dimmed_name {
            tokens::text_secondary()
        } else {
            tokens::text_primary()
        };
        let name_lbl = make_label(
            mtm,
            &app.name,
            CGRect::new(
                CGPoint::new(name_x, ROW_HEIGHT - 24.0),
                CGSize::new((row_w - name_x - right_reserve).max(40.0), 17.0),
            ),
            NSFont::systemFontOfSize_weight(12.5, 0.2),
            name_color,
        );
        name_lbl.setUsesSingleLineMode(true);
        name_lbl.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
        row.addSubview(&name_lbl);

        if show_recent_tag {
            let recent_lbl = make_label(
                mtm,
                MixerMsg::Recent.t(),
                CGRect::new(
                    CGPoint::new(row_w - 110.0, ROW_HEIGHT - 22.5),
                    CGSize::new(46.0, 14.0),
                ),
                NSFont::systemFontOfSize(10.0),
                tokens::text_muted(),
            );
            recent_lbl.setAlignment(NSTextAlignment::Right);
            recent_lbl.setUsesSingleLineMode(true);
            row.addSubview(&recent_lbl);
        }

        // Clean tabular right-aligned percentage / muted label
        let pct_lbl = make_label(
            mtm,
            "100%",
            CGRect::new(
                CGPoint::new(row_w - 62.0, ROW_HEIGHT - 23.0),
                CGSize::new(56.0, 16.0),
            ),
            NSFont::monospacedDigitSystemFontOfSize_weight(11.5, 0.1),
            tokens::text_secondary(),
        );
        pct_lbl.setAlignment(NSTextAlignment::Right);
        pct_lbl.setUsesSingleLineMode(true);
        Self::style_percent_label(&pct_lbl, pref.volume, pref.muted);
        row.addSubview(&pct_lbl);

        // Dynamic mute button beside the capsule volume slider
        let mute_btn = IconHoverButton::new(
            mtm,
            CGRect::new(CGPoint::new(6.0, 7.0), CGSize::new(24.0, 22.0)),
            6.0,
        );
        mute_btn.setTag(idx as isize);
        Self::style_mute_button(&mute_btn, pref.volume, pref.muted);
        mute_btn.setToolTip(Some(&NSString::from_str(MixerMsg::MuteToggleTooltip.t())));
        unsafe {
            mute_btn.setTarget(Some(self));
            mute_btn.setAction(Some(sel!(onMuteClicked:)));
        }
        row.addSubview(&mute_btn);

        // Shared obsidian capsule volume slider (0–150% with 100% unity detent)
        let slider = TachyonVolumeSlider::new(
            mtm,
            CGRect::new(CGPoint::new(34.0, 7.0), CGSize::new(row_w - 42.0, 22.0)),
            pref.volume as f64,
            MAX_VOLUME as f64,
            pref.muted,
        );
        slider.set_slider_tag(idx as isize);
        slider.set_target_action(self, sel!(onSliderChanged:));
        slider.setToolTip(Some(&NSString::from_str(MixerMsg::AppSliderTooltip.t())));
        row.addSubview(&slider);

        container.addSubview(&row);

        if draw_separator {
            let sep = make_divider(
                mtm,
                CGRect::new(
                    CGPoint::new(20.0, y_row),
                    CGSize::new(PANEL_WIDTH - 40.0, 0.5),
                ),
            );
            container.addSubview(&sep);
        }

        RowWidgets {
            app_key: app.key,
            percent_label: pct_lbl,
            mute_button: mute_btn,
            slider,
        }
    }

    fn rebuild_rows_and_layout(&self, mtm: MainThreadMarker) {
        self.update_header_and_footer();

        struct PrimaryEntry {
            app: AudioApp,
            pref: AppVolumePref,
            is_recent: bool,
            last_played: Option<Instant>,
        }

        let show_other = self.ivars().show_other_apps.get();
        let pinned = self.ivars().session_pinned_keys.borrow().clone();

        let (mut primary_entries, mut other_entries, silenced) = {
            let eng = self.ivars().engine.borrow();
            let mut primary = Vec::new();
            let mut other = Vec::new();

            for app in &eng.apps {
                let pref = eng.config.get(&app.key);
                let is_customized = pref.needs_tap();
                let is_recent = !app.is_playing && eng.is_recently_played(&app.key);
                let is_pinned = pinned.contains(&app.key);

                if app.is_playing || is_customized || is_recent || is_pinned {
                    primary.push(PrimaryEntry {
                        last_played: eng.last_played_at(&app.key),
                        app: app.clone(),
                        pref,
                        is_recent,
                    });
                } else {
                    other.push((app.clone(), pref));
                }
            }

            (primary, other, eng.any_tap_looks_silenced())
        };

        // Sort primary: Playing -> Recently played (newest first) -> Customized -> Name
        primary_entries.sort_by(|a, b| {
            b.app
                .is_playing
                .cmp(&a.app.is_playing)
                .then_with(|| b.is_recent.cmp(&a.is_recent))
                .then_with(|| b.last_played.cmp(&a.last_played))
                .then_with(|| b.pref.needs_tap().cmp(&a.pref.needs_tap()))
                .then_with(|| {
                    a.app
                        .name
                        .to_lowercase()
                        .cmp(&b.app.name.to_lowercase())
                })
        });
        other_entries.sort_by_key(|a| a.0.name.to_lowercase());

        let all_empty = primary_entries.is_empty() && other_entries.is_empty();
        let has_other = !other_entries.is_empty();
        let top_h = if all_empty {
            EMPTY_BODY_HEIGHT - APPS_HEADER_HEIGHT - ROW_PAD_Y * 2.0
        } else if primary_entries.is_empty() {
            NO_ACTIVE_HEIGHT
        } else {
            primary_entries.len() as f64 * ROW_HEIGHT
        };
        let toggle_block_h = if has_other {
            TOGGLE_ROW_HEIGHT + 6.0
        } else {
            0.0
        };
        let other_rows_h = if has_other && show_other {
            other_entries.len() as f64 * ROW_HEIGHT
        } else {
            0.0
        };
        let content_h = if all_empty {
            EMPTY_BODY_HEIGHT
        } else {
            ROW_PAD_Y * 2.0 + APPS_HEADER_HEIGHT + top_h + toggle_block_h + other_rows_h
        };
        let body_h = content_h.min(MAX_BODY_HEIGHT);

        let perm_h = if silenced { PERM_BANNER_HEIGHT } else { 0.0 };
        let panel_h = HEADER_HEIGHT + MASTER_SECTION_HEIGHT + perm_h + body_h + FOOTER_HEIGHT;
        self.position_panel(mtm, panel_h);

        // Reposition chrome for new dynamic height
        self.ivars().device_icon.setFrame(CGRect::new(
            CGPoint::new(15.0, panel_h - 30.0),
            CGSize::new(16.0, 16.0),
        ));
        self.ivars().device_label.setFrame(CGRect::new(
            CGPoint::new(37.0, panel_h - 32.0),
            CGSize::new(PANEL_WIDTH - 76.0, 19.0),
        ));
        self.ivars().more_btn.setFrame(CGRect::new(
            CGPoint::new(PANEL_WIDTH - 36.0, panel_h - 35.0),
            CGSize::new(26.0, 26.0),
        ));
        self.ivars().header_divider.setFrame(CGRect::new(
            CGPoint::new(14.0, panel_h - HEADER_HEIGHT),
            CGSize::new(PANEL_WIDTH - 28.0, 0.75),
        ));
        let master_y = panel_h - HEADER_HEIGHT - MASTER_SECTION_HEIGHT;
        self.ivars().master_section.setFrame(CGRect::new(
            CGPoint::new(0.0, master_y),
            CGSize::new(PANEL_WIDTH, MASTER_SECTION_HEIGHT),
        ));
        self.ivars().master_divider.setFrame(CGRect::new(
            CGPoint::new(14.0, master_y),
            CGSize::new(PANEL_WIDTH - 28.0, 0.75),
        ));
        self.ivars().perm_banner.setFrame(CGRect::new(
            CGPoint::new(12.0, master_y - PERM_BANNER_HEIGHT + 3.0),
            CGSize::new(PANEL_WIDTH - 24.0, 26.0),
        ));
        self.ivars().scroll_view.setFrame(CGRect::new(
            CGPoint::new(0.0, FOOTER_HEIGHT),
            CGSize::new(PANEL_WIDTH, body_h),
        ));
        self.ivars().footer_divider.setFrame(CGRect::new(
            CGPoint::new(14.0, FOOTER_HEIGHT),
            CGSize::new(PANEL_WIDTH - 28.0, 0.75),
        ));

        let container = &self.ivars().rows_container;
        for v in container.subviews().iter() {
            v.removeFromSuperview();
        }
        self.ivars().row_widgets.borrow_mut().clear();

        let doc_h = content_h.max(body_h);
        container.setFrame(CGRect::new(
            CGPoint::new(0.0, 0.0),
            CGSize::new(PANEL_WIDTH, doc_h),
        ));

        let mut cursor_y = doc_h - ROW_PAD_Y;

        // Section header: Apps / アプリ
        cursor_y -= APPS_HEADER_HEIGHT;
        let apps_hdr = make_label(
            mtm,
            MixerMsg::Apps.t(),
            CGRect::new(
                CGPoint::new(15.0, cursor_y + 4.0),
                CGSize::new(PANEL_WIDTH - 30.0, 15.0),
            ),
            NSFont::systemFontOfSize_weight(11.0, 0.22),
            tokens::text_secondary(),
        );
        apps_hdr.setUsesSingleLineMode(true);
        container.addSubview(&apps_hdr);

        if all_empty {
            let empty_lbl = make_label(
                mtm,
                MixerMsg::NoAudioAppsDetected.t(),
                CGRect::new(
                    CGPoint::new(20.0, ((cursor_y - 36.0) / 2.0).max(8.0)),
                    CGSize::new(PANEL_WIDTH - 40.0, 36.0),
                ),
                NSFont::systemFontOfSize(11.5),
                tokens::text_secondary(),
            );
            empty_lbl.setAlignment(NSTextAlignment::Center);
            empty_lbl.setLineBreakMode(NSLineBreakMode::ByWordWrapping);
            container.addSubview(&empty_lbl);
            return;
        }

        let mut new_widgets = Vec::with_capacity(primary_entries.len() + other_entries.len());

        // 1. Primary section: currently playing, recently played (60s), or customized (!= 100% / muted)
        if primary_entries.is_empty() {
            cursor_y -= NO_ACTIVE_HEIGHT;
            let quiet_lbl = make_label(
                mtm,
                MixerMsg::NoActiveAudio.t(),
                CGRect::new(
                    CGPoint::new(20.0, cursor_y + (NO_ACTIVE_HEIGHT - 16.0) / 2.0),
                    CGSize::new(PANEL_WIDTH - 40.0, 16.0),
                ),
                NSFont::systemFontOfSize(12.0),
                tokens::text_secondary(),
            );
            quiet_lbl.setAlignment(NSTextAlignment::Center);
            container.addSubview(&quiet_lbl);
        } else {
            let primary_count = primary_entries.len();
            for (i, entry) in primary_entries.into_iter().enumerate() {
                cursor_y -= ROW_HEIGHT;
                let idx = new_widgets.len();
                let draw_sep = i + 1 < primary_count;
                let widget = self.append_app_row(
                    mtm,
                    container,
                    cursor_y,
                    idx,
                    entry.app,
                    entry.pref,
                    entry.is_recent,
                    false,
                    draw_sep,
                );
                new_widgets.push(widget);
            }
        }

        // 2. Collapsible "Other Apps" drawer (for proactively controlling silent 100% apps anytime)
        if has_other {
            let sep = make_divider(
                mtm,
                CGRect::new(
                    CGPoint::new(14.0, cursor_y - 2.0),
                    CGSize::new(PANEL_WIDTH - 28.0, 0.5),
                ),
            );
            container.addSubview(&sep);

            cursor_y -= TOGGLE_ROW_HEIGHT + 6.0;
            let toggle = DisclosureRowView::new(
                mtm,
                CGRect::new(
                    CGPoint::new(8.0, cursor_y + 1.0),
                    CGSize::new(PANEL_WIDTH - 16.0, TOGGLE_ROW_HEIGHT),
                ),
                MixerMsg::OtherApps.t(),
                other_entries.len(),
                show_other,
                self,
                sel!(onToggleOtherAppsClicked:),
            );
            container.addSubview(&toggle);

            if show_other {
                let other_count = other_entries.len();
                for (i, (app, pref)) in other_entries.into_iter().enumerate() {
                    cursor_y -= ROW_HEIGHT;
                    let idx = new_widgets.len();
                    let draw_sep = i + 1 < other_count;
                    let widget = self.append_app_row(
                        mtm,
                        container,
                        cursor_y,
                        idx,
                        app,
                        pref,
                        false,
                        true,
                        draw_sep,
                    );
                    new_widgets.push(widget);
                }
            }
        }

        *self.ivars().row_widgets.borrow_mut() = new_widgets;

        let top_point = CGPoint::new(0.0, doc_h - body_h);
        self.ivars()
            .scroll_view
            .contentView()
            .scrollToPoint(top_point);
    }
}

/// Custom Retina-crisp macOS template vector icon for TachyonMixer:
/// 3 minimalist studio faders — hollow knobs when idle (0% overhead), solid knobs when shaping audio.
fn make_mixer_menubar_icon(active: bool) -> Retained<NSImage> {
    let size = CGSize::new(18.0, 18.0);
    let handler = RcBlock::new(move |_dst: CGRect| -> objc2::runtime::Bool {
        let cols: [(f64, f64); 3] = [(3.6, 12.8), (9.0, 5.2), (14.4, 10.2)];
        let top_y = 15.2;
        let bot_y = 2.8;
        let knob_r = 1.95;
        let gap = 0.85;

        for (cx, ky) in cols {
            let up_start = ky + knob_r + gap;
            if up_start + 0.8 < top_y {
                let up = NSBezierPath::bezierPath();
                up.moveToPoint(CGPoint::new(cx, up_start));
                up.lineToPoint(CGPoint::new(cx, top_y));
                up.setLineWidth(1.45);
                up.setLineCapStyle(NSLineCapStyle::Round);
                NSColor::blackColor()
                    .colorWithAlphaComponent(if active { 0.45 } else { 0.65 })
                    .setStroke();
                up.stroke();
            }

            let lo_end = ky - knob_r - gap;
            if lo_end - 0.8 > bot_y {
                let lo = NSBezierPath::bezierPath();
                lo.moveToPoint(CGPoint::new(cx, bot_y));
                lo.lineToPoint(CGPoint::new(cx, lo_end));
                lo.setLineWidth(if active { 1.85 } else { 1.45 });
                lo.setLineCapStyle(NSLineCapStyle::Round);
                NSColor::blackColor().setStroke();
                lo.stroke();
            }

            let knob_rect = CGRect::new(
                CGPoint::new(cx - knob_r, ky - knob_r),
                CGSize::new(knob_r * 2.0, knob_r * 2.0),
            );
            let kp = NSBezierPath::bezierPathWithOvalInRect(knob_rect);
            if active {
                NSColor::blackColor().setFill();
                kp.fill();
            } else {
                NSColor::blackColor().setStroke();
                kp.setLineWidth(1.45);
                kp.stroke();
            }
        }

        objc2::runtime::Bool::YES
    });

    let img = NSImage::imageWithSize_flipped_drawingHandler(size, false, &handler);
    img.setTemplate(true);
    img
}

fn point_in_rect(pt: CGPoint, rect: CGRect) -> bool {
    pt.x >= rect.origin.x
        && pt.x <= rect.origin.x + rect.size.width
        && pt.y >= rect.origin.y
        && pt.y <= rect.origin.y + rect.size.height
}
