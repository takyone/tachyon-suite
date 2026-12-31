use std::ffi::c_void;
use std::ptr;
use std::sync::Mutex;

use crate::config::FeatherHubConfig;
use crate::window_mgr::SnapAction;

// === Documented Carbon RegisterEventHotKey (zero polling, 0.0% idle CPU, no Input Monitoring!) ===
type OSStatus = i32;
type EventTargetRef = *mut c_void;
type EventHandlerCallRef = *mut c_void;
type EventRef = *mut c_void;
type EventHandlerRef = *mut c_void;
type EventHotKeyRef = *mut c_void;

const K_EVENT_CLASS_KEYBOARD: u32 = u32::from_be_bytes(*b"keyb");
const K_EVENT_HOT_KEY_PRESSED: u32 = 5;
const K_EVENT_PARAM_DIRECT_OBJECT: u32 = u32::from_be_bytes(*b"----");
const TYPE_EVENT_HOT_KEY_ID: u32 = u32::from_be_bytes(*b"hkid");

const HOTKEY_SIG: u32 = u32::from_be_bytes(*b"FCST");

pub const CMD_KEY: u32 = 1 << 8;
pub const SHIFT_KEY: u32 = 1 << 9;
pub const OPTION_KEY: u32 = 1 << 11;
pub const CONTROL_KEY: u32 = 1 << 12;

// macOS Virtual Key Codes (HIToolbox/Events.h)
const KC_SPACE: u32 = 49;
const KC_RETURN: u32 = 36;
const KC_DELETE: u32 = 51;
const KC_ESCAPE: u32 = 53;
const KC_V: u32 = 9;
const KC_C: u32 = 8;
const KC_S: u32 = 1;
const KC_T: u32 = 17;
const KC_2: u32 = 19;
const KC_3: u32 = 20;
const KC_4: u32 = 21;
const KC_5: u32 = 23;
const KC_U: u32 = 32;
const KC_I: u32 = 34;
const KC_J: u32 = 38;
const KC_K: u32 = 40;
const KC_LEFT: u32 = 123;
const KC_RIGHT: u32 = 124;
const KC_DOWN: u32 = 125;
const KC_UP: u32 = 126;

#[repr(C)]
#[derive(Copy, Clone)]
struct EventTypeSpec {
    event_class: u32,
    event_kind: u32,
}

#[repr(C)]
#[derive(Copy, Clone)]
struct EventHotKeyID {
    signature: u32,
    id: u32,
}

type EventHandlerUPP = unsafe extern "C" fn(
    in_handler_call_ref: EventHandlerCallRef,
    in_event: EventRef,
    in_user_data: *mut c_void,
) -> OSStatus;

#[link(name = "Carbon", kind = "framework")]
unsafe extern "C" {
    fn GetApplicationEventTarget() -> EventTargetRef;
    fn InstallEventHandler(
        in_target: EventTargetRef,
        in_handler: EventHandlerUPP,
        in_num_types: u32,
        in_list: *const EventTypeSpec,
        in_user_data: *mut c_void,
        out_ref: *mut EventHandlerRef,
    ) -> OSStatus;
    fn RegisterEventHotKey(
        in_hot_key_code: u32,
        in_hot_key_modifiers: u32,
        in_hot_key_id: EventHotKeyID,
        in_target: EventTargetRef,
        in_options: u32,
        out_ref: *mut EventHotKeyRef,
    ) -> OSStatus;
    fn UnregisterEventHotKey(in_hot_key: EventHotKeyRef) -> OSStatus;
    fn GetEventParameter(
        in_event: EventRef,
        in_name: u32,
        in_desired_type: u32,
        out_actual_type: *mut u32,
        in_buffer_size: u32,
        out_actual_size: *mut u32,
        out_data: *mut c_void,
    ) -> OSStatus;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HotkeyAction {
    ToggleLauncher,
    ToggleClipboard,
    ToggleTasks,
    CaptureArea,
    WindowSnap(SnapAction),
}

impl HotkeyAction {
    fn to_id(self) -> u32 {
        match self {
            HotkeyAction::ToggleLauncher => 1,
            HotkeyAction::ToggleClipboard => 2,
            HotkeyAction::ToggleTasks => 3,
            HotkeyAction::CaptureArea => 4,
            HotkeyAction::WindowSnap(SnapAction::LeftHalf) => 10,
            HotkeyAction::WindowSnap(SnapAction::RightHalf) => 11,
            HotkeyAction::WindowSnap(SnapAction::TopHalf) => 12,
            HotkeyAction::WindowSnap(SnapAction::BottomHalf) => 13,
            HotkeyAction::WindowSnap(SnapAction::Maximize) => 14,
            HotkeyAction::WindowSnap(SnapAction::Center) => 15,
            HotkeyAction::WindowSnap(SnapAction::Restore) => 16,
            HotkeyAction::WindowSnap(SnapAction::TopLeft) => 17,
            HotkeyAction::WindowSnap(SnapAction::TopRight) => 18,
            HotkeyAction::WindowSnap(SnapAction::BottomLeft) => 19,
            HotkeyAction::WindowSnap(SnapAction::BottomRight) => 20,
            HotkeyAction::WindowSnap(SnapAction::NextDisplay) => 21,
            HotkeyAction::WindowSnap(SnapAction::PrevDisplay) => 22,
            HotkeyAction::WindowSnap(SnapAction::LeftTwoThirds) => 23,
            HotkeyAction::WindowSnap(SnapAction::RightTwoThirds) => 24,
            HotkeyAction::WindowSnap(SnapAction::LeftThird) => 25,
            HotkeyAction::WindowSnap(SnapAction::CenterThird) => 26,
            HotkeyAction::WindowSnap(SnapAction::RightThird) => 27,
        }
    }

    fn from_id(id: u32) -> Option<Self> {
        Some(match id {
            1 => HotkeyAction::ToggleLauncher,
            2 => HotkeyAction::ToggleClipboard,
            3 => HotkeyAction::ToggleTasks,
            4 => HotkeyAction::CaptureArea,
            10 => HotkeyAction::WindowSnap(SnapAction::LeftHalf),
            11 => HotkeyAction::WindowSnap(SnapAction::RightHalf),
            12 => HotkeyAction::WindowSnap(SnapAction::TopHalf),
            13 => HotkeyAction::WindowSnap(SnapAction::BottomHalf),
            14 => HotkeyAction::WindowSnap(SnapAction::Maximize),
            15 => HotkeyAction::WindowSnap(SnapAction::Center),
            16 => HotkeyAction::WindowSnap(SnapAction::Restore),
            17 => HotkeyAction::WindowSnap(SnapAction::TopLeft),
            18 => HotkeyAction::WindowSnap(SnapAction::TopRight),
            19 => HotkeyAction::WindowSnap(SnapAction::BottomLeft),
            20 => HotkeyAction::WindowSnap(SnapAction::BottomRight),
            21 => HotkeyAction::WindowSnap(SnapAction::NextDisplay),
            22 => HotkeyAction::WindowSnap(SnapAction::PrevDisplay),
            _ => return None,
        })
    }
}

type HotkeyCallback = Box<dyn Fn(HotkeyAction) + Send + Sync + 'static>;

static CALLBACK: Mutex<Option<HotkeyCallback>> = Mutex::new(None);
static REGISTERED_REFS: Mutex<Vec<usize>> = Mutex::new(Vec::new());
static HANDLER_INSTALLED: Mutex<bool> = Mutex::new(false);

unsafe extern "C" fn carbon_hotkey_handler(
    _next: EventHandlerCallRef,
    event: EventRef,
    _user_data: *mut c_void,
) -> OSStatus {
    let mut hk_id = EventHotKeyID {
        signature: 0,
        id: 0,
    };
    let status = unsafe {
        GetEventParameter(
            event,
            K_EVENT_PARAM_DIRECT_OBJECT,
            TYPE_EVENT_HOT_KEY_ID,
            ptr::null_mut(),
            std::mem::size_of::<EventHotKeyID>() as u32,
            ptr::null_mut(),
            &mut hk_id as *mut EventHotKeyID as *mut c_void,
        )
    };
    if status == 0 && hk_id.signature == HOTKEY_SIG {
        if let Some(action) = HotkeyAction::from_id(hk_id.id) {
            if let Ok(guard) = CALLBACK.lock() {
                if let Some(ref cb) = *guard {
                    cb(action);
                }
            }
        }
    }
    0
}

pub fn parse_shortcut_spec(spec: &str, default_kc: u32, default_mods: u32) -> (u32, u32) {
    let low = spec.trim().to_lowercase();
    if low.is_empty() {
        return (default_kc, default_mods);
    }
    let mut mods = 0u32;
    let mut kc: Option<u32> = None;
    for part in low.split('+') {
        match part.trim() {
            "cmd" | "command" | "super" | "⌘" => mods |= CMD_KEY,
            "opt" | "option" | "alt" | "⌥" => mods |= OPTION_KEY,
            "ctrl" | "control" | "⌃" => mods |= CONTROL_KEY,
            "shift" | "⇧" => mods |= SHIFT_KEY,
            "space" => kc = Some(KC_SPACE),
            "v" => kc = Some(KC_V),
            "c" => kc = Some(KC_C),
            "s" => kc = Some(KC_S),
            "t" => kc = Some(KC_T),
            "2" => kc = Some(KC_2),
            "3" => kc = Some(KC_3),
            "4" => kc = Some(KC_4),
            "5" => kc = Some(KC_5),
            "escape" | "esc" => kc = Some(KC_ESCAPE),
            "return" | "enter" => kc = Some(KC_RETURN),
            _ => {}
        }
    }
    match kc {
        Some(code) if mods != 0 => (code, mods),
        _ => (default_kc, default_mods),
    }
}

pub fn install_and_register<F>(cfg: &FeatherHubConfig, callback: F)
where
    F: Fn(HotkeyAction) + Send + Sync + 'static,
{
    if let Ok(mut cb) = CALLBACK.lock() {
        *cb = Some(Box::new(callback));
    }

    if let Ok(mut installed) = HANDLER_INSTALLED.lock() {
        if !*installed {
            let spec = EventTypeSpec {
                event_class: K_EVENT_CLASS_KEYBOARD,
                event_kind: K_EVENT_HOT_KEY_PRESSED,
            };
            let mut handler_ref: EventHandlerRef = ptr::null_mut();
            unsafe {
                let target = GetApplicationEventTarget();
                InstallEventHandler(
                    target,
                    carbon_hotkey_handler,
                    1,
                    &spec,
                    ptr::null_mut(),
                    &mut handler_ref,
                );
            }
            *installed = true;
        }
    }

    reregister_hotkeys(cfg);
}

pub fn reregister_hotkeys(cfg: &FeatherHubConfig) {
    if let Ok(mut refs) = REGISTERED_REFS.lock() {
        for raw in refs.drain(..) {
            unsafe {
                UnregisterEventHotKey(raw as EventHotKeyRef);
            }
        }
    }

    let mut pairs: Vec<(u32, u32, HotkeyAction)> = Vec::new();
    let (l_kc, l_mods) = parse_shortcut_spec(&cfg.launcher_hotkey, KC_SPACE, OPTION_KEY);
    pairs.push((l_kc, l_mods, HotkeyAction::ToggleLauncher));

    let (c_kc, c_mods) = parse_shortcut_spec(&cfg.clipboard_hotkey, KC_V, CMD_KEY | SHIFT_KEY);
    pairs.push((c_kc, c_mods, HotkeyAction::ToggleClipboard));

    let (t_kc, t_mods) =
        parse_shortcut_spec(&cfg.task_manager_hotkey, KC_ESCAPE, CONTROL_KEY | SHIFT_KEY);
    pairs.push((t_kc, t_mods, HotkeyAction::ToggleTasks));

    let (s_kc, s_mods) =
        parse_shortcut_spec(&cfg.screenshot_hotkey, KC_2, CMD_KEY | SHIFT_KEY);
    pairs.push((s_kc, s_mods, HotkeyAction::CaptureArea));

    if cfg.enable_window_hotkeys {
        let co = CONTROL_KEY | OPTION_KEY;
        let coc = CONTROL_KEY | OPTION_KEY | CMD_KEY;
        pairs.extend([
            (KC_LEFT, co, HotkeyAction::WindowSnap(SnapAction::LeftHalf)),
            (KC_RIGHT, co, HotkeyAction::WindowSnap(SnapAction::RightHalf)),
            (KC_UP, co, HotkeyAction::WindowSnap(SnapAction::TopHalf)),
            (KC_DOWN, co, HotkeyAction::WindowSnap(SnapAction::BottomHalf)),
            (KC_RETURN, co, HotkeyAction::WindowSnap(SnapAction::Maximize)),
            (KC_C, co, HotkeyAction::WindowSnap(SnapAction::Center)),
            (KC_DELETE, co, HotkeyAction::WindowSnap(SnapAction::Restore)),
            (KC_U, co, HotkeyAction::WindowSnap(SnapAction::TopLeft)),
            (KC_I, co, HotkeyAction::WindowSnap(SnapAction::TopRight)),
            (KC_J, co, HotkeyAction::WindowSnap(SnapAction::BottomLeft)),
            (KC_K, co, HotkeyAction::WindowSnap(SnapAction::BottomRight)),
            (KC_RIGHT, coc, HotkeyAction::WindowSnap(SnapAction::NextDisplay)),
            (KC_LEFT, coc, HotkeyAction::WindowSnap(SnapAction::PrevDisplay)),
        ]);
    }

    let target = unsafe { GetApplicationEventTarget() };
    let mut new_refs = Vec::new();
    for (kc, mods, action) in pairs {
        let id = EventHotKeyID {
            signature: HOTKEY_SIG,
            id: action.to_id(),
        };
        let mut out_ref: EventHotKeyRef = ptr::null_mut();
        let st = unsafe { RegisterEventHotKey(kc, mods, id, target, 0, &mut out_ref) };
        if st == 0 && !out_ref.is_null() {
            new_refs.push(out_ref as usize);
        }
    }

    if let Ok(mut refs) = REGISTERED_REFS.lock() {
        *refs = new_refs;
    }
}

pub fn format_hotkey_label(spec: &str) -> String {
    let low = spec.trim().to_lowercase();
    let mut s = String::new();
    if low.contains("ctrl") || low.contains("control") {
        s.push('⌃');
    }
    if low.contains("opt") || low.contains("option") || low.contains("alt") {
        s.push('⌥');
    }
    if low.contains("shift") {
        s.push('⇧');
    }
    if low.contains("cmd") || low.contains("command") {
        s.push('⌘');
    }
    if let Some(last) = low.split('+').next_back() {
        match last.trim() {
            "space" => s.push_str("Space"),
            "escape" | "esc" => s.push('⎋'),
            "return" | "enter" => s.push('↩'),
            other => s.push_str(&other.to_uppercase()),
        }
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_and_formats_hotkey_specs() {
        assert_eq!(
            parse_shortcut_spec("option+space", KC_SPACE, CMD_KEY),
            (KC_SPACE, OPTION_KEY)
        );
        assert_eq!(
            parse_shortcut_spec("cmd+shift+v", KC_V, OPTION_KEY),
            (KC_V, CMD_KEY | SHIFT_KEY)
        );
        assert_eq!(
            parse_shortcut_spec("cmd+shift+2", KC_2, OPTION_KEY),
            (KC_2, CMD_KEY | SHIFT_KEY)
        );
        assert_eq!(
            parse_shortcut_spec("cmd+shift+s", KC_2, OPTION_KEY),
            (KC_S, CMD_KEY | SHIFT_KEY)
        );
        assert_eq!(format_hotkey_label("option+space"), "⌥Space");
        assert_eq!(format_hotkey_label("cmd+shift+v"), "⇧⌘V");
        assert_eq!(format_hotkey_label("cmd+shift+2"), "⇧⌘2");
        assert_eq!(format_hotkey_label("cmd+space"), "⌘Space");
        assert_eq!(format_hotkey_label("ctrl+shift+escape"), "⌃⇧⎋");
    }
}
