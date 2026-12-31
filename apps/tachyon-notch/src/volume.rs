use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::time::{Duration, Instant};

use objc2::rc::{Retained, Weak};
use objc2::runtime::{AnyObject, Bool, Sel};
use objc2::{define_class, msg_send, ClassType, DefinedClass, MainThreadMarker, MainThreadOnly};
use objc2_app_kit::{
    NSBezierPath, NSColor, NSEvent, NSGraphicsContext, NSShadow, NSTrackingArea,
    NSTrackingAreaOptions, NSView, NSWorkspace,
};
use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use objc2_foundation::{
    NSDistributedNotificationCenter, NSMutableDictionary, NSNotification, NSNumber, NSObject,
    NSObjectProtocol, NSString,
};
use serde::Deserialize;

const MAX_VOLUME: f64 = 1.5;
const SNAP_THRESHOLD: f64 = 0.028;

#[derive(Debug, Clone, Copy, Deserialize, PartialEq)]
pub struct VolumePref {
    pub volume: f32,
    pub muted: bool,
}

impl Default for VolumePref {
    fn default() -> Self {
        Self {
            volume: 1.0,
            muted: false,
        }
    }
}

impl VolumePref {
    pub fn clamped(volume: f32, muted: bool) -> Self {
        Self {
            volume: volume.clamp(0.0, 1.5),
            muted,
        }
    }

    pub fn needs_tap(&self) -> bool {
        self.muted || (self.volume - 1.0).abs() >= 0.005
    }
}

#[derive(Debug, Default, Deserialize)]
struct SharedMixerConfig {
    #[serde(default)]
    apps: HashMap<String, VolumePref>,
}

/// Shared per-app volume bridge synchronized with FeatherMixer via config.json +
/// NSDistributedNotificationCenter so only FeatherMixer owns Core Audio Process Taps
/// (zero double-audio, zero extra audio permissions, instant two-way sync).
pub struct VolumeBridge {
    prefs: HashMap<String, VolumePref>,
    last_post_at: Option<Instant>,
    launched_mixer_at: Option<Instant>,
}

impl VolumeBridge {
    pub fn load() -> Self {
        let mut bridge = Self {
            prefs: HashMap::new(),
            last_post_at: None,
            launched_mixer_at: None,
        };
        bridge.reload_from_disk();
        bridge
    }

    fn config_path() -> Option<PathBuf> {
        let home = std::env::var_os("HOME")?;
        Some(
            PathBuf::from(home)
                .join("Library")
                .join("Application Support")
                .join("FeatherMixer")
                .join("config.json"),
        )
    }

    pub fn reload_from_disk(&mut self) {
        let Some(path) = Self::config_path() else {
            return;
        };
        let Ok(raw) = fs::read_to_string(path) else {
            return;
        };
        if let Ok(cfg) = serde_json::from_str::<SharedMixerConfig>(&raw) {
            self.prefs = cfg.apps;
        }
    }

    pub fn get(&self, app_key: &str) -> VolumePref {
        self.prefs.get(app_key).copied().unwrap_or_default()
    }

    /// Apply a remote state update broadcasted by FeatherMixer.
    pub fn apply_mixer_notification(&mut self, note: &NSNotification) -> bool {
        let Some(info) = note.userInfo() else {
            return false;
        };
        unsafe {
            let reset_k = NSString::from_str("resetAll");
            let reset_obj: Option<Retained<AnyObject>> =
                msg_send![&*info, objectForKey: &*reset_k];
            if let Some(v) = reset_obj {
                let is_num: bool = msg_send![&*v, isKindOfClass: NSNumber::class()];
                if is_num {
                    let n: &NSNumber = &*(Retained::as_ptr(&v) as *const NSNumber);
                    if n.boolValue() {
                        self.prefs.clear();
                        return true;
                    }
                }
            }

            let key_k = NSString::from_str("key");
            let key_obj: Option<Retained<AnyObject>> = msg_send![&*info, objectForKey: &*key_k];
            let Some(k_val) = key_obj else { return false };
            let is_str: bool = msg_send![&*k_val, isKindOfClass: NSString::class()];
            if !is_str {
                return false;
            }
            let app_key = (&*(Retained::as_ptr(&k_val) as *const NSString)).to_string();

            let vol_k = NSString::from_str("volume");
            let vol = {
                let obj: Option<Retained<AnyObject>> = msg_send![&*info, objectForKey: &*vol_k];
                obj.and_then(|v| {
                    let is_num: bool = msg_send![&*v, isKindOfClass: NSNumber::class()];
                    if is_num {
                        Some((&*(Retained::as_ptr(&v) as *const NSNumber)).floatValue())
                    } else {
                        None
                    }
                })
                .unwrap_or(1.0)
            };

            let mute_k = NSString::from_str("muted");
            let muted = {
                let obj: Option<Retained<AnyObject>> = msg_send![&*info, objectForKey: &*mute_k];
                obj.and_then(|v| {
                    let is_num: bool = msg_send![&*v, isKindOfClass: NSNumber::class()];
                    if is_num {
                        Some((&*(Retained::as_ptr(&v) as *const NSNumber)).boolValue())
                    } else {
                        None
                    }
                })
                .unwrap_or(false)
            };

            let pref = VolumePref::clamped(vol, muted);
            if pref.needs_tap() {
                self.prefs.insert(app_key, pref);
            } else {
                self.prefs.remove(&app_key);
            }
            true
        }
    }

    /// Update local volume state and push it to FeatherMixer in real time.
    pub fn set_volume(&mut self, app_key: &str, pref: VolumePref, save: bool) {
        let pref = VolumePref::clamped(pref.volume, pref.muted);
        if pref.needs_tap() {
            self.prefs.insert(app_key.to_string(), pref);
        } else {
            self.prefs.remove(app_key);
        }

        // Throttle rapid drag IPC to ~40Hz; always send immediately on commit/mute/scroll.
        let now = Instant::now();
        if !save {
            if let Some(prev) = self.last_post_at {
                if now.duration_since(prev) < Duration::from_millis(25) {
                    return;
                }
            }
        }
        self.last_post_at = Some(now);

        if pref.needs_tap() {
            self.ensure_feather_mixer_running();
        }
        Self::post_set_volume(app_key, pref, save);
    }

    fn ensure_feather_mixer_running(&mut self) {
        let now = Instant::now();
        if let Some(prev) = self.launched_mixer_at {
            if now.duration_since(prev) < Duration::from_secs(5) {
                return;
            }
        }
        let running = NSWorkspace::sharedWorkspace()
            .runningApplications()
            .iter()
            .any(|a| {
                a.bundleIdentifier()
                    .is_some_and(|b| b.to_string() == "com.takyone.feather-mixer")
            });
        if !running && PathBuf::from("/Applications/FeatherMixer.app").exists() {
            self.launched_mixer_at = Some(now);
            let _ = Command::new("/usr/bin/open")
                .args(["-g", "/Applications/FeatherMixer.app"])
                .spawn();
        }
    }

    fn post_set_volume(app_key: &str, pref: VolumePref, save: bool) {
        let dict = NSMutableDictionary::<NSString, AnyObject>::new();
        unsafe {
            let k_key = NSString::from_str("key");
            let v_key = NSString::from_str(app_key);
            let _: () = msg_send![&dict, setObject: &*v_key, forKey: &*k_key];

            let k_vol = NSString::from_str("volume");
            let v_vol = NSNumber::new_f32(pref.volume);
            let _: () = msg_send![&dict, setObject: &*v_vol, forKey: &*k_vol];

            let k_mute = NSString::from_str("muted");
            let v_mute = NSNumber::new_bool(pref.muted);
            let _: () = msg_send![&dict, setObject: &*v_mute, forKey: &*k_mute];

            let k_save = NSString::from_str("save");
            let v_save = NSNumber::new_bool(save);
            let _: () = msg_send![&dict, setObject: &*v_save, forKey: &*k_save];

            let center = NSDistributedNotificationCenter::defaultCenter();
            let name = NSString::from_str("com.takyone.feather-mixer.setVolume");
            let obj = NSString::from_str("feather-notch");
            let _: () = msg_send![
                &center,
                postNotificationName: &*name,
                object: &*obj,
                userInfo: &*dict,
                deliverImmediately: Bool::YES
            ];
        }
    }
}

// === Sleek Obsidian-Notch Tactile Capsule Volume Slider ===
pub struct NotchSliderIvars {
    value: Cell<f64>,
    muted: Cell<bool>,
    dragging: Cell<bool>,
    hovered: Cell<bool>,
    last_is_final: Cell<bool>,
    app_key: RefCell<String>,
    target: RefCell<Option<Weak<NSObject>>>,
    action: Cell<Option<Sel>>,
}

define_class!(
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[ivars = NotchSliderIvars]
    pub struct NotchVolumeSlider;

    unsafe impl NSObjectProtocol for NotchVolumeSlider {}

    impl NotchVolumeSlider {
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
        fn draw_rect(&self, _dirty: CGRect) {
            let b = self.bounds();
            let w = b.size.width;
            let h = b.size.height;
            let track_h = 16.0_f64.min(h - 2.0);
            let track_y = ((h - track_h) / 2.0).floor();
            let radius = track_h / 2.0;

            let track_rect =
                CGRect::new(CGPoint::new(0.5, track_y), CGSize::new(w - 1.0, track_h));
            let track_path =
                NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(track_rect, radius, radius);

            let active = self.ivars().hovered.get() || self.ivars().dragging.get();
            NSColor::colorWithCalibratedWhite_alpha(1.0, if active { 0.16 } else { 0.11 }).setFill();
            track_path.fill();
            NSColor::colorWithCalibratedWhite_alpha(1.0, if active { 0.22 } else { 0.14 })
                .setStroke();
            track_path.setLineWidth(0.6);
            track_path.stroke();

            let val = self.ivars().value.get().clamp(0.0, MAX_VOLUME);
            let muted = self.ivars().muted.get();
            let ratio = val / MAX_VOLUME;
            let inner_w = (w - 1.0).max(track_h);
            let fill_w = if val > 0.002 {
                (inner_w * ratio).max(track_h)
            } else {
                track_h
            };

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
                        NSColor::colorWithCalibratedWhite_alpha(1.0, 0.22)
                    } else if val > 1.005 {
                        NSColor::colorWithSRGBRed_green_blue_alpha(1.0, 0.76, 0.34, 0.94)
                    } else {
                        NSColor::colorWithCalibratedWhite_alpha(
                            1.0,
                            if active { 0.95 } else { 0.86 },
                        )
                    };
                    fill_color.setFill();
                    fill_path.fill();
                }

                // 100% zero-overhead detent tick at 66.7%
                let notch_x = 0.5 + (inner_w * (1.0 / MAX_VOLUME)).round();
                let notch_rect = CGRect::new(
                    CGPoint::new(notch_x - 0.5, track_y + 4.5),
                    CGSize::new(1.0, (track_h - 9.0).max(3.0)),
                );
                let covered = !muted && fill_w > (notch_x + 3.0);
                let notch_c = if covered {
                    NSColor::colorWithCalibratedWhite_alpha(0.0, 0.25)
                } else {
                    NSColor::colorWithCalibratedWhite_alpha(1.0, 0.35)
                };
                notch_c.setFill();
                NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(notch_rect, 0.5, 0.5).fill();

                ctx.restoreGraphicsState();
            }

            // Crisp tactile circular thumb
            let inset = 1.0;
            let kd = (track_h - inset * 2.0).max(6.0);
            let kx = (0.5 + fill_w - kd - inset)
                .clamp(0.5 + inset, (w - 0.5 - kd - inset).max(0.5 + inset));
            let knob_rect = CGRect::new(CGPoint::new(kx, track_y + inset), CGSize::new(kd, kd));
            let knob_path = NSBezierPath::bezierPathWithOvalInRect(knob_rect);

            if let Some(ctx) = NSGraphicsContext::currentContext() {
                ctx.saveGraphicsState();
                let shadow = NSShadow::new();
                shadow.setShadowOffset(CGSize::new(-0.5, -0.5));
                shadow.setShadowBlurRadius(2.5);
                shadow.setShadowColor(Some(&NSColor::colorWithCalibratedWhite_alpha(0.0, 0.32)));
                shadow.set();
                let kc = if muted {
                    NSColor::colorWithCalibratedWhite_alpha(0.88, 0.65)
                } else {
                    NSColor::colorWithCalibratedWhite_alpha(1.0, 0.98)
                };
                kc.setFill();
                knob_path.fill();
                ctx.restoreGraphicsState();
            }
        }

        #[unsafe(method(mouseDown:))]
        fn mouse_down(&self, event: &NSEvent) {
            if event.clickCount() >= 2 {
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
            let mut next = (self.ivars().value.get() + step).clamp(0.0, MAX_VOLUME);
            if (next - 1.0).abs() < 0.015 {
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

impl NotchVolumeSlider {
    pub fn new(
        mtm: MainThreadMarker,
        frame: CGRect,
        app_key: &str,
        pref: VolumePref,
        target: &NSObject,
        action: Sel,
    ) -> Retained<Self> {
        let this = mtm.alloc::<Self>().set_ivars(NotchSliderIvars {
            value: Cell::new((pref.volume as f64).clamp(0.0, MAX_VOLUME)),
            muted: Cell::new(pref.muted),
            dragging: Cell::new(false),
            hovered: Cell::new(false),
            last_is_final: Cell::new(true),
            app_key: RefCell::new(app_key.to_string()),
            target: RefCell::new(Some(Weak::new(target))),
            action: Cell::new(Some(action)),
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

    pub fn app_key(&self) -> String {
        self.ivars().app_key.borrow().clone()
    }

    pub fn set_app_key(&self, key: &str) {
        *self.ivars().app_key.borrow_mut() = key.to_string();
    }

    pub fn value(&self) -> f32 {
        self.ivars().value.get() as f32
    }

    pub fn is_final(&self) -> bool {
        self.ivars().last_is_final.get()
    }

    pub fn is_dragging(&self) -> bool {
        self.ivars().dragging.get()
    }

    pub fn sync_pref(&self, pref: VolumePref) {
        if self.ivars().dragging.get() {
            return;
        }
        self.ivars()
            .value
            .set((pref.volume as f64).clamp(0.0, MAX_VOLUME));
        self.ivars().muted.set(pref.muted);
        self.setNeedsDisplay(true);
    }

    fn update_from_event(&self, event: &NSEvent, is_final: bool) {
        let loc = self.convertPoint_fromView(event.locationInWindow(), None);
        let w = self.bounds().size.width.max(1.0);
        let mut val = (loc.x / w).clamp(0.0, 1.0) * MAX_VOLUME;
        if (val - 1.0).abs() < SNAP_THRESHOLD {
            val = 1.0;
        }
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
            .and_then(|w| w.load());
        let Some(target) = target else { return };
        let Some(action) = self.ivars().action.get() else {
            return;
        };
        unsafe {
            let _: () = msg_send![&*target, performSelector: action, withObject: self];
        }
    }
}
