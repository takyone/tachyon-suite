use std::collections::HashMap;
use std::ffi::c_void;
use std::ptr;
use std::sync::{Mutex, OnceLock};

use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{msg_send, ClassType, MainThreadMarker};
use objc2_app_kit::{
    NSApplicationActivationOptions, NSApplicationActivationPolicy, NSRunningApplication, NSScreen,
    NSWorkspace,
};
use objc2_core_foundation::{CFString, CGPoint, CGRect, CGSize};
use objc2_foundation::{NSDictionary, NSNumber, NSString};
use serde::{Deserialize, Serialize};

type AXUIElementRef = *mut c_void;
type CFTypeRef = *const c_void;
type CFArrayRef = *const c_void;
type AXError = i32;

const K_AX_VALUE_CG_POINT_TYPE: u32 = 1;
const K_AX_VALUE_CG_SIZE_TYPE: u32 = 2;

#[link(name = "ApplicationServices", kind = "framework")]
unsafe extern "C" {
    fn AXIsProcessTrusted() -> bool;
    fn AXIsProcessTrustedWithOptions(options: CFTypeRef) -> bool;
    fn AXUIElementCreateApplication(pid: i32) -> AXUIElementRef;
    fn AXUIElementCopyAttributeValue(
        element: AXUIElementRef,
        attribute: *const CFString,
        value: *mut CFTypeRef,
    ) -> AXError;
    fn AXUIElementSetAttributeValue(
        element: AXUIElementRef,
        attribute: *const CFString,
        value: CFTypeRef,
    ) -> AXError;
    fn AXUIElementPerformAction(element: AXUIElementRef, action: *const CFString) -> AXError;
    fn AXValueCreate(the_type: u32, value_ptr: *const c_void) -> CFTypeRef;
    fn AXValueGetValue(value: CFTypeRef, the_type: u32, value_ptr: *mut c_void) -> bool;
}

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    static kCFBooleanTrue: CFTypeRef;
    static kCFBooleanFalse: CFTypeRef;
    fn CFRelease(cf: CFTypeRef);
    fn CFRetain(cf: CFTypeRef) -> CFTypeRef;
    fn CFGetTypeID(cf: CFTypeRef) -> usize;
    fn CFBooleanGetTypeID() -> usize;
    fn CFBooleanGetValue(boolean: CFTypeRef) -> bool;
    fn CFStringGetTypeID() -> usize;
    fn CFArrayGetTypeID() -> usize;
    fn CFArrayGetCount(the_array: CFArrayRef) -> isize;
    fn CFArrayGetValueAtIndex(the_array: CFArrayRef, idx: isize) -> CFTypeRef;
}

#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    fn CGPreflightScreenCaptureAccess() -> bool;
}

pub fn is_accessibility_trusted() -> bool {
    unsafe { AXIsProcessTrusted() }
}

/// Non-intrusive check for macOS Screen Recording permission (does not trigger a prompt).
pub fn is_screen_recording_granted() -> bool {
    unsafe { CGPreflightScreenCaptureAccess() }
}

/// Ask macOS to display the official Accessibility permission prompt for FeatherHub.
pub fn prompt_accessibility_permission() -> bool {
    let key = NSString::from_str("AXTrustedCheckOptionPrompt");
    let val = NSNumber::new_bool(true);
    let dict: Retained<NSDictionary<NSString, AnyObject>> = unsafe {
        msg_send![
            NSDictionary::<NSString, AnyObject>::class(),
            dictionaryWithObject: &*val,
            forKey: &*key
        ]
    };
    unsafe { AXIsProcessTrustedWithOptions(Retained::as_ptr(&dict) as CFTypeRef) }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SnapAction {
    LeftHalf,
    RightHalf,
    TopHalf,
    BottomHalf,
    Maximize,
    Center,
    Restore,
    TopLeft,
    TopRight,
    BottomLeft,
    BottomRight,
    LeftTwoThirds,
    RightTwoThirds,
    LeftThird,
    CenterThird,
    RightThird,
    NextDisplay,
    PrevDisplay,
}

#[derive(Debug, Clone)]
pub struct WindowSnapCommand {
    pub action: SnapAction,
    pub id: &'static str,
    pub title: &'static str,
    pub subtitle: &'static str,
    pub shortcut: &'static str,
    pub keywords: &'static str,
}

pub fn all_snap_commands() -> &'static [WindowSnapCommand] {
    &[
        WindowSnapCommand {
            action: SnapAction::LeftHalf,
            id: "win:left",
            title: "Window: Left Half",
            subtitle: "画面の左半分に配置（連打で 50% → 67% → 33%）",
            shortcut: "⌃⌥←",
            keywords: "window snap tile left half hidari ひだり 左半分 分割 整列",
        },
        WindowSnapCommand {
            action: SnapAction::RightHalf,
            id: "win:right",
            title: "Window: Right Half",
            subtitle: "画面の右半分に配置（連打で 50% → 67% → 33%）",
            shortcut: "⌃⌥→",
            keywords: "window snap tile right half migi みぎ 右半分 分割 整列",
        },
        WindowSnapCommand {
            action: SnapAction::Maximize,
            id: "win:max",
            title: "Window: Maximize (No Fullscreen)",
            subtitle: "フルスクリーンにせずデスクトップ最大サイズに拡大",
            shortcut: "⌃⌥↩",
            keywords: "window maximize full max zoom saidaika さいだいか 最大化 拡大 フルスクリーンなし 整列",
        },
        WindowSnapCommand {
            action: SnapAction::TopHalf,
            id: "win:top",
            title: "Window: Top Half",
            subtitle: "画面の上半分に配置",
            shortcut: "⌃⌥↑",
            keywords: "window snap top half ue うえ 上半分 整列",
        },
        WindowSnapCommand {
            action: SnapAction::BottomHalf,
            id: "win:bottom",
            title: "Window: Bottom Half",
            subtitle: "画面の下半分に配置",
            shortcut: "⌃⌥↓",
            keywords: "window snap bottom half shita した 下半分 整列",
        },
        WindowSnapCommand {
            action: SnapAction::Center,
            id: "win:center",
            title: "Window: Center",
            subtitle: "画面中央に見やすいサイズで配置",
            shortcut: "⌃⌥C",
            keywords: "window center middle chuuou ちゅうおう 中央 整列",
        },
        WindowSnapCommand {
            action: SnapAction::Restore,
            id: "win:restore",
            title: "Window: Restore Previous Size",
            subtitle: "直前のウィンドウ位置・サイズに戻す",
            shortcut: "⌃⌥⌫",
            keywords: "window restore undo back modosu もどす 元に戻す 整列",
        },
        WindowSnapCommand {
            action: SnapAction::TopLeft,
            id: "win:top-left",
            title: "Window: Top Left Quarter",
            subtitle: "画面の左上 1/4 に配置",
            shortcut: "⌃⌥U",
            keywords: "window quarter top left hidariue ひだりうえ 左上 4分割 整列",
        },
        WindowSnapCommand {
            action: SnapAction::TopRight,
            id: "win:top-right",
            title: "Window: Top Right Quarter",
            subtitle: "画面の右上 1/4 に配置",
            shortcut: "⌃⌥I",
            keywords: "window quarter top right migiue みぎうえ 右上 4分割 整列",
        },
        WindowSnapCommand {
            action: SnapAction::BottomLeft,
            id: "win:bottom-left",
            title: "Window: Bottom Left Quarter",
            subtitle: "画面の左下 1/4 に配置",
            shortcut: "⌃⌥J",
            keywords: "window quarter bottom left hidarishita ひだりした 左下 4分割 整列",
        },
        WindowSnapCommand {
            action: SnapAction::BottomRight,
            id: "win:bottom-right",
            title: "Window: Bottom Right Quarter",
            subtitle: "画面の右下 1/4 に配置",
            shortcut: "⌃⌥K",
            keywords: "window quarter bottom right migishita みぎした 右下 4分割 整列",
        },
        WindowSnapCommand {
            action: SnapAction::LeftTwoThirds,
            id: "win:left-two-thirds",
            title: "Window: Left Two-Thirds",
            subtitle: "画面の左 2/3 に配置",
            shortcut: "",
            keywords: "window left two thirds 2/3 67 左 3分割 整列",
        },
        WindowSnapCommand {
            action: SnapAction::RightTwoThirds,
            id: "win:right-two-thirds",
            title: "Window: Right Two-Thirds",
            subtitle: "画面の右 2/3 に配置",
            shortcut: "",
            keywords: "window right two thirds 2/3 67 右 3分割 整列",
        },
        WindowSnapCommand {
            action: SnapAction::LeftThird,
            id: "win:left-third",
            title: "Window: Left Third",
            subtitle: "画面の左 1/3 に配置",
            shortcut: "",
            keywords: "window left third 1/3 33 左 3分割 整列",
        },
        WindowSnapCommand {
            action: SnapAction::CenterThird,
            id: "win:center-third",
            title: "Window: Center Third",
            subtitle: "画面の中央 1/3 に配置",
            shortcut: "",
            keywords: "window center third 1/3 33 中央 3分割 整列",
        },
        WindowSnapCommand {
            action: SnapAction::RightThird,
            id: "win:right-third",
            title: "Window: Right Third",
            subtitle: "画面の右 1/3 に配置",
            shortcut: "",
            keywords: "window right third 1/3 33 右 3分割 整列",
        },
        WindowSnapCommand {
            action: SnapAction::NextDisplay,
            id: "win:next-display",
            title: "Window: Move to Next Display",
            subtitle: "次のディスプレイへ移動",
            shortcut: "⌃⌥⌘→",
            keywords: "window display monitor screen next move モニター ディスプレイ 移動",
        },
        WindowSnapCommand {
            action: SnapAction::PrevDisplay,
            id: "win:prev-display",
            title: "Window: Move to Previous Display",
            subtitle: "前のディスプレイへ移動",
            shortcut: "⌃⌥⌘←",
            keywords: "window display monitor screen prev move モニター ディスプレイ 移動",
        },
    ]
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AxRect {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

/// Convert a Cocoa `visibleFrame` (bottom-left origin, `y` grows upward) into an Accessibility
/// `AxRect` (top-left origin of primary screen with height `primary_h`, `y` grows downward).
pub fn cocoa_visible_to_ax_rect(vis: CGRect, primary_h: f64) -> AxRect {
    AxRect {
        x: vis.origin.x,
        y: primary_h - (vis.origin.y + vis.size.height),
        w: vis.size.width,
        h: vis.size.height,
    }
}

/// Compute target AX rectangle for a given `SnapAction` inside the screen's AX visible bounds.
/// For `LeftHalf` / `RightHalf`, repeating on an already-snapped window cycles 50% -> 67% -> 33%.
pub fn compute_snap_rect(action: SnapAction, vis: AxRect, current: Option<AxRect>) -> AxRect {
    let near = |a: f64, b: f64| (a - b).abs() < 18.0;

    match action {
        SnapAction::LeftHalf => {
            let mut ratio = 0.5;
            if let Some(cur) = current {
                if near(cur.x, vis.x) && near(cur.h, vis.h) {
                    if near(cur.w, vis.w * 0.5) {
                        ratio = 2.0 / 3.0;
                    } else if near(cur.w, vis.w * (2.0 / 3.0)) {
                        ratio = 1.0 / 3.0;
                    }
                }
            }
            AxRect {
                x: vis.x,
                y: vis.y,
                w: (vis.w * ratio).round(),
                h: vis.h,
            }
        }
        SnapAction::RightHalf => {
            let mut ratio = 0.5;
            if let Some(cur) = current {
                let cur_right = cur.x + cur.w;
                let vis_right = vis.x + vis.w;
                if near(cur_right, vis_right) && near(cur.h, vis.h) {
                    if near(cur.w, vis.w * 0.5) {
                        ratio = 2.0 / 3.0;
                    } else if near(cur.w, vis.w * (2.0 / 3.0)) {
                        ratio = 1.0 / 3.0;
                    }
                }
            }
            let w = (vis.w * ratio).round();
            AxRect {
                x: vis.x + vis.w - w,
                y: vis.y,
                w,
                h: vis.h,
            }
        }
        SnapAction::TopHalf => AxRect {
            x: vis.x,
            y: vis.y,
            w: vis.w,
            h: (vis.h * 0.5).round(),
        },
        SnapAction::BottomHalf => {
            let h = (vis.h * 0.5).round();
            AxRect {
                x: vis.x,
                y: vis.y + vis.h - h,
                w: vis.w,
                h,
            }
        }
        SnapAction::Maximize => vis,
        SnapAction::Center => {
            let w = (vis.w * 0.72).round().max(640.0).min(vis.w);
            let h = (vis.h * 0.78).round().max(480.0).min(vis.h);
            AxRect {
                x: vis.x + ((vis.w - w) * 0.5).round(),
                y: vis.y + ((vis.h - h) * 0.5).round(),
                w,
                h,
            }
        }
        SnapAction::TopLeft => AxRect {
            x: vis.x,
            y: vis.y,
            w: (vis.w * 0.5).round(),
            h: (vis.h * 0.5).round(),
        },
        SnapAction::TopRight => {
            let w = (vis.w * 0.5).round();
            AxRect {
                x: vis.x + vis.w - w,
                y: vis.y,
                w,
                h: (vis.h * 0.5).round(),
            }
        }
        SnapAction::BottomLeft => {
            let h = (vis.h * 0.5).round();
            AxRect {
                x: vis.x,
                y: vis.y + vis.h - h,
                w: (vis.w * 0.5).round(),
                h,
            }
        }
        SnapAction::BottomRight => {
            let w = (vis.w * 0.5).round();
            let h = (vis.h * 0.5).round();
            AxRect {
                x: vis.x + vis.w - w,
                y: vis.y + vis.h - h,
                w,
                h,
            }
        }
        SnapAction::LeftTwoThirds => AxRect {
            x: vis.x,
            y: vis.y,
            w: (vis.w * (2.0 / 3.0)).round(),
            h: vis.h,
        },
        SnapAction::RightTwoThirds => {
            let w = (vis.w * (2.0 / 3.0)).round();
            AxRect {
                x: vis.x + vis.w - w,
                y: vis.y,
                w,
                h: vis.h,
            }
        }
        SnapAction::LeftThird => AxRect {
            x: vis.x,
            y: vis.y,
            w: (vis.w / 3.0).round(),
            h: vis.h,
        },
        SnapAction::CenterThird => {
            let w = (vis.w / 3.0).round();
            AxRect {
                x: vis.x + w,
                y: vis.y,
                w,
                h: vis.h,
            }
        }
        SnapAction::RightThird => {
            let w = (vis.w / 3.0).round();
            AxRect {
                x: vis.x + vis.w - w,
                y: vis.y,
                w,
                h: vis.h,
            }
        }
        SnapAction::Restore | SnapAction::NextDisplay | SnapAction::PrevDisplay => {
            current.unwrap_or(vis)
        }
    }
}

static SAVED_WINDOW_FRAMES: OnceLock<Mutex<HashMap<i32, AxRect>>> = OnceLock::new();

unsafe fn ax_copy_string(el: AXUIElementRef, attr: &CFString) -> Option<String> {
    let mut val: CFTypeRef = ptr::null();
    let err = unsafe { AXUIElementCopyAttributeValue(el, attr as *const CFString, &mut val) };
    if err != 0 || val.is_null() {
        return None;
    }
    let out = if unsafe { CFGetTypeID(val) == CFStringGetTypeID() } {
        let s = unsafe { &*(val as *const CFString) }.to_string();
        if s.trim().is_empty() { None } else { Some(s) }
    } else {
        None
    };
    unsafe { CFRelease(val) };
    out
}

unsafe fn ax_get_window_rect(win: AXUIElementRef) -> Option<AxRect> {
    let pos_key = CFString::from_str("AXPosition");
    let size_key = CFString::from_str("AXSize");
    let mut pos_val: CFTypeRef = ptr::null();
    let mut size_val: CFTypeRef = ptr::null();
    let e1 = unsafe { AXUIElementCopyAttributeValue(win, &*pos_key as *const CFString, &mut pos_val) };
    let e2 = unsafe { AXUIElementCopyAttributeValue(win, &*size_key as *const CFString, &mut size_val) };
    if e1 != 0 || e2 != 0 || pos_val.is_null() || size_val.is_null() {
        if !pos_val.is_null() {
            unsafe { CFRelease(pos_val) };
        }
        if !size_val.is_null() {
            unsafe { CFRelease(size_val) };
        }
        return None;
    }
    let mut pt = CGPoint::new(0.0, 0.0);
    let mut sz = CGSize::new(0.0, 0.0);
    let ok1 = unsafe {
        AXValueGetValue(pos_val, K_AX_VALUE_CG_POINT_TYPE, &mut pt as *mut CGPoint as *mut c_void)
    };
    let ok2 = unsafe {
        AXValueGetValue(size_val, K_AX_VALUE_CG_SIZE_TYPE, &mut sz as *mut CGSize as *mut c_void)
    };
    unsafe {
        CFRelease(pos_val);
        CFRelease(size_val);
    }
    if ok1 && ok2 {
        Some(AxRect {
            x: pt.x,
            y: pt.y,
            w: sz.width,
            h: sz.height,
        })
    } else {
        None
    }
}

unsafe fn ax_get_bool(el: AXUIElementRef, attr: &CFString) -> Option<bool> {
    let mut val: CFTypeRef = ptr::null();
    if unsafe { AXUIElementCopyAttributeValue(el, attr as *const CFString, &mut val) } != 0
        || val.is_null()
    {
        return None;
    }
    let out = if unsafe { CFGetTypeID(val) == CFBooleanGetTypeID() } {
        Some(unsafe { CFBooleanGetValue(val) })
    } else {
        None
    };
    unsafe { CFRelease(val) };
    out
}

unsafe fn ax_set_window_rect(app_el: AXUIElementRef, win: AXUIElementRef, rect: AxRect) -> bool {
    let enhanced_key = CFString::from_str("AXEnhancedUserInterface");
    let was_enhanced = unsafe { ax_get_bool(app_el, &enhanced_key) }.unwrap_or(false);
    if was_enhanced {
        let _ = unsafe {
            AXUIElementSetAttributeValue(
                app_el,
                &*enhanced_key as *const CFString,
                kCFBooleanFalse,
            )
        };
    }

    let pos_key = CFString::from_str("AXPosition");
    let size_key = CFString::from_str("AXSize");
    let pt = CGPoint::new(rect.x, rect.y);
    let sz = CGSize::new(rect.w.max(200.0), rect.h.max(120.0));

    let pos_val = unsafe {
        AXValueCreate(
            K_AX_VALUE_CG_POINT_TYPE,
            &pt as *const CGPoint as *const c_void,
        )
    };
    let size_val = unsafe {
        AXValueCreate(
            K_AX_VALUE_CG_SIZE_TYPE,
            &sz as *const CGSize as *const c_void,
        )
    };
    if pos_val.is_null() || size_val.is_null() {
        if !pos_val.is_null() {
            unsafe { CFRelease(pos_val) };
        }
        if !size_val.is_null() {
            unsafe { CFRelease(size_val) };
        }
        if was_enhanced {
            let _ = unsafe {
                AXUIElementSetAttributeValue(
                    app_el,
                    &*enhanced_key as *const CFString,
                    kCFBooleanTrue,
                )
            };
        }
        return false;
    }

    // Reliable macOS AX resize sequence: Size -> Position -> Size -> Position
    // (handles Electron/Chromium/Safari clamping and cross-display bounds!)
    let _ = unsafe { AXUIElementSetAttributeValue(win, &*size_key as *const CFString, size_val) };
    let e1 = unsafe { AXUIElementSetAttributeValue(win, &*pos_key as *const CFString, pos_val) };
    let e2 = unsafe { AXUIElementSetAttributeValue(win, &*size_key as *const CFString, size_val) };
    let _ = unsafe { AXUIElementSetAttributeValue(win, &*pos_key as *const CFString, pos_val) };

    unsafe {
        CFRelease(pos_val);
        CFRelease(size_val);
    }

    if was_enhanced {
        let _ = unsafe {
            AXUIElementSetAttributeValue(
                app_el,
                &*enhanced_key as *const CFString,
                kCFBooleanTrue,
            )
        };
    }
    e1 == 0 || e2 == 0
}

fn screen_ax_rects(mtm: MainThreadMarker) -> Vec<AxRect> {
    let screens = NSScreen::screens(mtm);
    let Some(primary) = screens.firstObject() else {
        return Vec::new();
    };
    let primary_h = primary.frame().size.height;
    let mut out = Vec::with_capacity(screens.len());
    for s in screens.iter() {
        out.push(cocoa_visible_to_ax_rect(s.visibleFrame(), primary_h));
    }
    out
}

fn pick_screen_index_for_rect(screens: &[AxRect], win: Option<AxRect>) -> usize {
    let Some(w) = win else { return 0 };
    let cx = w.x + w.w * 0.5;
    let cy = w.y + w.h * 0.5;
    for (i, s) in screens.iter().enumerate() {
        if cx >= s.x && cx <= s.x + s.w && cy >= s.y && cy <= s.y + s.h {
            return i;
        }
    }
    // Nearest center fallback
    screens
        .iter()
        .enumerate()
        .min_by(|(_, a), (_, b)| {
            let da = (cx - (a.x + a.w * 0.5)).hypot(cy - (a.y + a.h * 0.5));
            let db = (cx - (b.x + b.w * 0.5)).hypot(cy - (b.y + b.h * 0.5));
            da.partial_cmp(&db).unwrap_or(std::cmp::Ordering::Equal)
        })
        .map(|(i, _)| i)
        .unwrap_or(0)
}

/// Snap the focused window of `target_pid` (or current frontmost non-FeatherHub app if `None`).
pub fn snap_window(mtm: MainThreadMarker, action: SnapAction, target_pid: Option<i32>) -> Result<(), String> {
    if !is_accessibility_trusted() {
        prompt_accessibility_permission();
        return Err("Accessibility permission required".to_string());
    }
    let self_pid = std::process::id() as i32;
    let pid = target_pid
        .filter(|&p| p > 0 && p != self_pid)
        .or_else(|| {
            NSWorkspace::sharedWorkspace()
                .frontmostApplication()
                .map(|a| a.processIdentifier())
                .filter(|&p| p > 0 && p != self_pid)
        })
        .ok_or_else(|| "No active target window".to_string())?;

    let screens = screen_ax_rects(mtm);
    if screens.is_empty() {
        return Err("No displays found".to_string());
    }

    unsafe {
        let app_el = AXUIElementCreateApplication(pid);
        if app_el.is_null() {
            return Err("Could not access target app".to_string());
        }
        let focused_key = CFString::from_str("AXFocusedWindow");
        let main_key = CFString::from_str("AXMainWindow");
        let windows_key = CFString::from_str("AXWindows");

        let mut win: AXUIElementRef = ptr::null_mut();
        for key in [&focused_key, &main_key] {
            let mut val: CFTypeRef = ptr::null();
            if AXUIElementCopyAttributeValue(app_el, &**key as *const CFString, &mut val) == 0
                && !val.is_null()
            {
                win = val as AXUIElementRef;
                break;
            }
        }
        if win.is_null() {
            let mut arr: CFTypeRef = ptr::null();
            if AXUIElementCopyAttributeValue(app_el, &*windows_key as *const CFString, &mut arr) == 0
                && !arr.is_null()
            {
                if CFGetTypeID(arr) == CFArrayGetTypeID() && CFArrayGetCount(arr) > 0 {
                    let first = CFArrayGetValueAtIndex(arr, 0);
                    if !first.is_null() {
                        win = CFRetain(first) as AXUIElementRef;
                    }
                }
                CFRelease(arr);
            }
        }

        if win.is_null() {
            CFRelease(app_el as CFTypeRef);
            return Err("No resizable window found".to_string());
        }

        let current = ax_get_window_rect(win);
        let cur_idx = pick_screen_index_for_rect(&screens, current);
        let vis = screens[cur_idx];

        let cache = SAVED_WINDOW_FRAMES.get_or_init(|| Mutex::new(HashMap::new()));

        let target = match action {
            SnapAction::Restore => {
                let saved = cache.lock().ok().and_then(|mut m| m.remove(&pid));
                saved.unwrap_or_else(|| compute_snap_rect(SnapAction::Center, vis, current))
            }
            SnapAction::NextDisplay | SnapAction::PrevDisplay => {
                if screens.len() < 2 {
                    CFRelease(win as CFTypeRef);
                    CFRelease(app_el as CFTypeRef);
                    return Ok(());
                }
                let next_idx = if action == SnapAction::NextDisplay {
                    (cur_idx + 1) % screens.len()
                } else {
                    (cur_idx + screens.len() - 1) % screens.len()
                };
                let dst = screens[next_idx];
                if let Some(cur) = current {
                    let rw = (cur.w / vis.w.max(1.0)).clamp(0.25, 1.0);
                    let rh = (cur.h / vis.h.max(1.0)).clamp(0.25, 1.0);
                    let w = (dst.w * rw).round();
                    let h = (dst.h * rh).round();
                    AxRect {
                        x: dst.x + ((dst.w - w) * 0.5).round(),
                        y: dst.y + ((dst.h - h) * 0.5).round(),
                        w,
                        h,
                    }
                } else {
                    dst
                }
            }
            _ => {
                if let Some(cur) = current {
                    if let Ok(mut guard) = cache.lock() {
                        guard.entry(pid).or_insert(cur);
                    }
                }
                compute_snap_rect(action, vis, current)
            }
        };

        let ok = ax_set_window_rect(app_el, win, target);
        CFRelease(win as CFTypeRef);
        CFRelease(app_el as CFTypeRef);
        if ok {
            if let Some(app) = NSRunningApplication::runningApplicationWithProcessIdentifier(pid) {
                let _ = app.activateWithOptions(NSApplicationActivationOptions::ActivateAllWindows);
            }
            Ok(())
        } else {
            Err("Window rejected resize".to_string())
        }
    }
}

// === Running App Windows Enumeration & Direct Window Activation ===

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppWindowEntry {
    pub pid: i32,
    pub app_name: String,
    pub bundle_id: String,
    pub window_title: String,
    pub window_index: usize,
    #[serde(default)]
    pub is_frontmost: bool,
}

/// Enumerate titled windows across all running regular macOS apps via Accessibility (`AXWindows`).
pub fn list_running_app_windows() -> Vec<AppWindowEntry> {
    if !is_accessibility_trusted() {
        return Vec::new();
    }
    let self_pid = std::process::id() as i32;
    let workspace = NSWorkspace::sharedWorkspace();
    let frontmost_pid = workspace
        .frontmostApplication()
        .map(|a| a.processIdentifier())
        .unwrap_or(-1);
    let apps = workspace.runningApplications();
    let windows_key = CFString::from_str("AXWindows");
    let title_key = CFString::from_str("AXTitle");
    let subrole_key = CFString::from_str("AXSubrole");
    let mut out = Vec::new();

    for app in apps.iter() {
        if app.activationPolicy() != NSApplicationActivationPolicy::Regular {
            continue;
        }
        let pid = app.processIdentifier();
        if pid <= 0 || pid == self_pid {
            continue;
        }
        let app_name = app
            .localizedName()
            .map(|s| s.to_string())
            .unwrap_or_default();
        let bundle_id = app
            .bundleIdentifier()
            .map(|s| s.to_string())
            .unwrap_or_default();
        if app_name.is_empty() {
            continue;
        }

        unsafe {
            let app_el = AXUIElementCreateApplication(pid);
            if app_el.is_null() {
                continue;
            }
            let mut arr: CFTypeRef = ptr::null();
            if AXUIElementCopyAttributeValue(app_el, &*windows_key as *const CFString, &mut arr) == 0
                && !arr.is_null()
            {
                if CFGetTypeID(arr) == CFArrayGetTypeID() {
                    let count = CFArrayGetCount(arr).min(16);
                    for i in 0..count {
                        let w = CFArrayGetValueAtIndex(arr, i) as AXUIElementRef;
                        if w.is_null() {
                            continue;
                        }
                        let sub = ax_copy_string(w, &subrole_key).unwrap_or_default();
                        if !sub.is_empty() && sub != "AXStandardWindow" && sub != "AXDialog" {
                            continue;
                        }
                        if let Some(title) = ax_copy_string(w, &title_key) {
                            let trimmed = title.trim();
                            if !trimmed.is_empty() && trimmed != app_name {
                                let window_index = i as usize;
                                out.push(AppWindowEntry {
                                    pid,
                                    app_name: app_name.clone(),
                                    bundle_id: bundle_id.clone(),
                                    window_title: trimmed.to_string(),
                                    window_index,
                                    is_frontmost: pid == frontmost_pid && window_index == 0,
                                });
                            }
                        }
                    }
                }
                CFRelease(arr);
            }
            CFRelease(app_el as CFTypeRef);
        }
    }
    out
}

/// Focus a specific app window by PID + title/index (`AXRaise` + activate app).
pub fn activate_app_window(pid: i32, window_title: &str, window_index: usize) {
    if pid <= 0 {
        return;
    }
    if is_accessibility_trusted() {
        unsafe {
            let app_el = AXUIElementCreateApplication(pid);
            if !app_el.is_null() {
                let windows_key = CFString::from_str("AXWindows");
                let title_key = CFString::from_str("AXTitle");
                let raise_act = CFString::from_str("AXRaise");
                let mut arr: CFTypeRef = ptr::null();
                if AXUIElementCopyAttributeValue(app_el, &*windows_key as *const CFString, &mut arr)
                    == 0
                    && !arr.is_null()
                {
                    if CFGetTypeID(arr) == CFArrayGetTypeID() {
                        let count = CFArrayGetCount(arr);
                        let mut matched: Option<AXUIElementRef> = None;
                        for i in 0..count {
                            let w = CFArrayGetValueAtIndex(arr, i) as AXUIElementRef;
                            if !w.is_null()
                                && ax_copy_string(w, &title_key).as_deref() == Some(window_title)
                            {
                                matched = Some(w);
                                break;
                            }
                        }
                        if matched.is_none() && (window_index as isize) < count {
                            let w = CFArrayGetValueAtIndex(arr, window_index as isize) as AXUIElementRef;
                            if !w.is_null() {
                                matched = Some(w);
                            }
                        }
                        if let Some(w) = matched {
                            let _ = AXUIElementPerformAction(w, &*raise_act as *const CFString);
                        }
                    }
                    CFRelease(arr);
                }
                CFRelease(app_el as CFTypeRef);
            }
        }
    }
    if let Some(app) = NSRunningApplication::runningApplicationWithProcessIdentifier(pid) {
        let _ = app.activateWithOptions(NSApplicationActivationOptions::ActivateAllWindows);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn converts_cocoa_visible_frame_to_ax_top_left_coords() {
        // 1512x982 screen with 38pt top menu bar & 60pt bottom Dock
        let vis = CGRect::new(CGPoint::new(0.0, 60.0), CGSize::new(1512.0, 884.0));
        let ax = cocoa_visible_to_ax_rect(vis, 982.0);
        assert_eq!(ax.x, 0.0);
        assert_eq!(ax.y, 38.0);
        assert_eq!(ax.w, 1512.0);
        assert_eq!(ax.h, 884.0);
    }

    #[test]
    fn cycles_left_half_50_to_67_to_33() {
        let vis = AxRect { x: 0.0, y: 38.0, w: 1500.0, h: 900.0 };
        let r1 = compute_snap_rect(SnapAction::LeftHalf, vis, None);
        assert_eq!(r1.w, 750.0);
        let r2 = compute_snap_rect(SnapAction::LeftHalf, vis, Some(r1));
        assert_eq!(r2.w, 1000.0);
        let r3 = compute_snap_rect(SnapAction::LeftHalf, vis, Some(r2));
        assert_eq!(r3.w, 500.0);
        let r4 = compute_snap_rect(SnapAction::LeftHalf, vis, Some(r3));
        assert_eq!(r4.w, 750.0);
    }

    #[test]
    fn maximizes_without_fullscreen_and_computes_quarters() {
        let vis = AxRect { x: 0.0, y: 38.0, w: 1600.0, h: 900.0 };
        assert_eq!(compute_snap_rect(SnapAction::Maximize, vis, None), vis);
        let br = compute_snap_rect(SnapAction::BottomRight, vis, None);
        assert_eq!(br, AxRect { x: 800.0, y: 488.0, w: 800.0, h: 450.0 });
    }

    #[test]
    fn app_window_entry_serde_roundtrip_and_default_frontmost() {
        let entry = AppWindowEntry {
            pid: 4242,
            app_name: "Terminal".to_string(),
            bundle_id: "com.apple.Terminal".to_string(),
            window_title: "zsh — workspace".to_string(),
            window_index: 0,
            is_frontmost: true,
        };
        let json = serde_json::to_string(&entry).expect("serialize AppWindowEntry");
        let parsed: AppWindowEntry =
            serde_json::from_str(&json).expect("deserialize AppWindowEntry");
        assert_eq!(parsed.pid, 4242);
        assert_eq!(parsed.window_index, 0);
        assert!(parsed.is_frontmost);

        let legacy_json = r#"{"pid":100,"app_name":"Notes","bundle_id":"com.apple.Notes","window_title":"Inbox","window_index":1}"#;
        let legacy: AppWindowEntry =
            serde_json::from_str(legacy_json).expect("deserialize legacy AppWindowEntry");
        assert!(!legacy.is_frontmost);
    }
}
