//! Unified macOS TCC permission checks and explicit-only System Settings deep links.

use std::process::{Command, Stdio};

/// macOS System Settings -> Privacy & Security panes used by Tachyon Suite apps.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PrivacyPane {
    Accessibility,
    ScreenRecording,
    Automation,
    FullDiskAccess,
}

impl PrivacyPane {
    /// Returns the static Apple System Settings URL for this privacy pane.
    pub const fn settings_url(self) -> &'static str {
        match self {
            Self::Accessibility => {
                "x-apple.systempreferences:com.apple.preference.security?Privacy_Accessibility"
            }
            Self::ScreenRecording => {
                "x-apple.systempreferences:com.apple.preference.security?Privacy_ScreenCapture"
            }
            Self::Automation => {
                "x-apple.systempreferences:com.apple.preference.security?Privacy_Automation"
            }
            Self::FullDiskAccess => {
                "x-apple.systempreferences:com.apple.preference.security?Privacy_AllFiles"
            }
        }
    }
}

#[cfg(target_os = "macos")]
mod macos_ffi {
    use std::ffi::c_void;
    use std::ptr;

    #[repr(C)]
    struct OpaqueCallbacks {
        _private: [u8; 0],
    }

    #[link(name = "ApplicationServices", kind = "framework")]
    unsafe extern "C" {
        static kAXTrustedCheckOptionPrompt: *const c_void;
        fn AXIsProcessTrusted() -> u8;
        fn AXIsProcessTrustedWithOptions(options: *const c_void) -> u8;
    }

    #[link(name = "CoreFoundation", kind = "framework")]
    unsafe extern "C" {
        static kCFBooleanTrue: *const c_void;
        static kCFTypeDictionaryKeyCallBacks: OpaqueCallbacks;
        static kCFTypeDictionaryValueCallBacks: OpaqueCallbacks;
        fn CFDictionaryCreate(
            allocator: *const c_void,
            keys: *const *const c_void,
            values: *const *const c_void,
            num_values: isize,
            key_callbacks: *const c_void,
            value_callbacks: *const c_void,
        ) -> *const c_void;
        fn CFRelease(cf: *const c_void);
    }

    #[link(name = "CoreGraphics", kind = "framework")]
    unsafe extern "C" {
        fn CGPreflightScreenCaptureAccess() -> bool;
        fn CGRequestScreenCaptureAccess() -> bool;
    }

    pub fn is_accessibility_trusted() -> bool {
        unsafe { AXIsProcessTrusted() != 0 }
    }

    pub fn prompt_accessibility() -> bool {
        unsafe {
            let keys = [kAXTrustedCheckOptionPrompt];
            let values = [kCFBooleanTrue];
            let dict = CFDictionaryCreate(
                ptr::null(),
                keys.as_ptr(),
                values.as_ptr(),
                1,
                (&raw const kCFTypeDictionaryKeyCallBacks).cast::<c_void>(),
                (&raw const kCFTypeDictionaryValueCallBacks).cast::<c_void>(),
            );
            if dict.is_null() {
                return AXIsProcessTrusted() != 0;
            }
            let trusted = AXIsProcessTrustedWithOptions(dict) != 0;
            CFRelease(dict);
            trusted
        }
    }

    pub fn is_screen_recording_granted() -> bool {
        unsafe { CGPreflightScreenCaptureAccess() }
    }

    pub fn request_screen_recording() -> bool {
        unsafe { CGRequestScreenCaptureAccess() }
    }
}

/// Non-intrusive check for macOS Accessibility trust (never triggers a prompt).
pub fn is_accessibility_trusted() -> bool {
    #[cfg(target_os = "macos")]
    {
        macos_ffi::is_accessibility_trusted()
    }
    #[cfg(not(target_os = "macos"))]
    {
        false
    }
}

/// Triggers the official macOS Accessibility prompt (`kAXTrustedCheckOptionPrompt = true`).
///
/// MUST ONLY be called in direct response to an explicit user click.
pub fn prompt_accessibility() -> bool {
    #[cfg(target_os = "macos")]
    {
        macos_ffi::prompt_accessibility()
    }
    #[cfg(not(target_os = "macos"))]
    {
        false
    }
}

/// Non-intrusive preflight check for macOS Screen Recording permission (never prompts).
pub fn is_screen_recording_granted() -> bool {
    #[cfg(target_os = "macos")]
    {
        macos_ffi::is_screen_recording_granted()
    }
    #[cfg(not(target_os = "macos"))]
    {
        false
    }
}

/// Requests macOS Screen Recording permission via `CGRequestScreenCaptureAccess`.
///
/// MUST ONLY be called in direct response to an explicit user click.
pub fn request_screen_recording() -> bool {
    #[cfg(target_os = "macos")]
    {
        macos_ffi::request_screen_recording()
    }
    #[cfg(not(target_os = "macos"))]
    {
        false
    }
}

/// Opens the specified macOS Privacy & Security System Settings pane via `/usr/bin/open`.
///
/// MUST ONLY be called in direct response to an explicit user click.
pub fn open_privacy_pane(pane: PrivacyPane) -> bool {
    Command::new("/usr/bin/open")
        .arg(pane.settings_url())
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn privacy_pane_urls_are_exact_apple_deep_links() {
        assert_eq!(
            PrivacyPane::Accessibility.settings_url(),
            "x-apple.systempreferences:com.apple.preference.security?Privacy_Accessibility"
        );
        assert_eq!(
            PrivacyPane::ScreenRecording.settings_url(),
            "x-apple.systempreferences:com.apple.preference.security?Privacy_ScreenCapture"
        );
        assert_eq!(
            PrivacyPane::Automation.settings_url(),
            "x-apple.systempreferences:com.apple.preference.security?Privacy_Automation"
        );
        assert_eq!(
            PrivacyPane::FullDiskAccess.settings_url(),
            "x-apple.systempreferences:com.apple.preference.security?Privacy_AllFiles"
        );
    }

    #[test]
    fn tcc_preflight_and_symbol_linking_work_without_prompting() {
        // Non-intrusive preflight checks never prompt.
        let _ax = is_accessibility_trusted();
        let _sr = is_screen_recording_granted();

        // Reference prompt functions as function pointers so the linker verifies all
        // ApplicationServices / CoreFoundation / CoreGraphics symbols without triggering UI.
        let prompt_ax_fn: fn() -> bool = prompt_accessibility;
        let request_sr_fn: fn() -> bool = request_screen_recording;
        let open_pane_fn: fn(PrivacyPane) -> bool = open_privacy_pane;
        assert_ne!(prompt_ax_fn as usize, 0);
        assert_ne!(request_sr_fn as usize, 0);
        assert_ne!(open_pane_fn as usize, 0);
    }
}
