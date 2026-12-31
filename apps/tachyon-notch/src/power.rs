use std::ffi::c_void;
use std::path::PathBuf;
use std::process::Command;

use objc2_core_foundation::CFString;
use serde::{Deserialize, Serialize};
use tachyon_core::fs_safe::{read_regular_file_capped, write_private_file_atomic};
use tachyon_core::paths::{TachyonApp, ensure_app_support_migrated};

use crate::i18n::NotchMsg;

type IOReturn = i32;
type IOPMAssertionID = u32;
type IOPMAssertionLevel = u32;
type CFTypeRef = *const c_void;
type CFArrayRef = *const c_void;
type CFDictionaryRef = *const c_void;

const K_IOPM_ASSERTION_LEVEL_ON: IOPMAssertionLevel = 255;
const K_CF_NUMBER_SINT32_TYPE: isize = 3;
pub const LOW_BATTERY_THRESHOLD_PCT: u32 = 20;

#[link(name = "IOKit", kind = "framework")]
unsafe extern "C" {
    fn IOPMAssertionCreateWithName(
        assertion_type: *const CFString,
        assertion_level: IOPMAssertionLevel,
        assertion_name: *const CFString,
        assertion_id: *mut IOPMAssertionID,
    ) -> IOReturn;
    fn IOPMAssertionRelease(assertion_id: IOPMAssertionID) -> IOReturn;
    fn IOPSCopyPowerSourcesInfo() -> CFTypeRef;
    fn IOPSCopyPowerSourcesList(blob: CFTypeRef) -> CFArrayRef;
    fn IOPSGetPowerSourceDescription(blob: CFTypeRef, ps: CFTypeRef) -> CFDictionaryRef;
}

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    fn CFRelease(cf: CFTypeRef);
    fn CFGetTypeID(cf: CFTypeRef) -> usize;
    fn CFStringGetTypeID() -> usize;
    fn CFNumberGetTypeID() -> usize;
    fn CFNumberGetValue(number: CFTypeRef, the_type: isize, value_ptr: *mut c_void) -> bool;
    fn CFArrayGetCount(the_array: CFArrayRef) -> isize;
    fn CFArrayGetValueAtIndex(the_array: CFArrayRef, idx: isize) -> CFTypeRef;
    fn CFDictionaryGetValue(the_dict: CFDictionaryRef, key: *const c_void) -> CFTypeRef;
}

#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    fn CGEventSourceSecondsSinceLastEventType(state_id: i32, event_type: u32) -> f64;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BatteryStatus {
    pub on_battery: bool,
    pub percent: u32,
}

/// Reads current MacBook battery state strictly via public IOKit Power Sources API
/// (zero permissions, zero subprocesses). Returns `None` on desktop Macs without a battery.
pub fn read_battery_status() -> Option<BatteryStatus> {
    unsafe {
        let blob = IOPSCopyPowerSourcesInfo();
        if blob.is_null() {
            return None;
        }
        let list = IOPSCopyPowerSourcesList(blob);
        if list.is_null() {
            CFRelease(blob);
            return None;
        }

        let count = CFArrayGetCount(list);
        let key_state = CFString::from_str("Power Source State");
        let key_cur = CFString::from_str("Current Capacity");
        let key_max = CFString::from_str("Max Capacity");
        let mut found: Option<BatteryStatus> = None;

        for i in 0..count {
            let ps = CFArrayGetValueAtIndex(list, i);
            if ps.is_null() {
                continue;
            }
            let dict = IOPSGetPowerSourceDescription(blob, ps);
            if dict.is_null() {
                continue;
            }

            let state_val =
                CFDictionaryGetValue(dict, &*key_state as *const CFString as *const c_void);
            let cur_val =
                CFDictionaryGetValue(dict, &*key_cur as *const CFString as *const c_void);
            let max_val =
                CFDictionaryGetValue(dict, &*key_max as *const CFString as *const c_void);

            if state_val.is_null() || cur_val.is_null() {
                continue;
            }
            if CFGetTypeID(state_val) != CFStringGetTypeID()
                || CFGetTypeID(cur_val) != CFNumberGetTypeID()
            {
                continue;
            }

            let state_str = (&*(state_val as *const CFString)).to_string();
            let mut cur_i: i32 = 0;
            if !CFNumberGetValue(
                cur_val,
                K_CF_NUMBER_SINT32_TYPE,
                &mut cur_i as *mut i32 as *mut c_void,
            ) {
                continue;
            }
            let mut max_i: i32 = 100;
            if !max_val.is_null() && CFGetTypeID(max_val) == CFNumberGetTypeID() {
                let _ = CFNumberGetValue(
                    max_val,
                    K_CF_NUMBER_SINT32_TYPE,
                    &mut max_i as *mut i32 as *mut c_void,
                );
            }
            let pct = if max_i > 0 {
                ((cur_i.max(0) as f64 / max_i as f64) * 100.0)
                    .round()
                    .clamp(0.0, 100.0) as u32
            } else {
                cur_i.clamp(0, 100) as u32
            };
            found = Some(BatteryStatus {
                on_battery: state_str == "Battery Power",
                percent: pct,
            });
            break;
        }

        CFRelease(list);
        CFRelease(blob);
        found
    }
}

pub fn should_auto_stop_for_battery(status: BatteryStatus, threshold_pct: u32) -> bool {
    status.on_battery && status.percent <= threshold_pct
}

/// Seconds elapsed since any mouse, trackpad, or keyboard input in the combined session.
/// Used to wait until residual mouse-up / trackpad lift-off has completely settled before
/// turning off the display so macOS doesn't immediately wake back onto the Lock Screen.
pub fn seconds_since_last_hid_input() -> f64 {
    // kCGEventSourceStateCombinedSessionState = 0, kCGAnyInputEventType = ~0u32
    unsafe { CGEventSourceSecondsSinceLastEventType(0, u32::MAX) }
}

/// Returns `true` only when the user has explicitly enabled "Allow Display Sleep",
/// ensuring the "Screen Off" action never overrides the user's display-sleep policy.
pub fn can_sleep_display_while_awake(allow_display_sleep: bool) -> bool {
    tachyon_policy::can_trigger_display_sleep(allow_display_sleep)
}

/// Immediately puts the display to sleep without requiring root privileges.
/// When paired with `PreventUserIdleSystemSleep` (and without `PreventUserIdleDisplaySleep`),
/// the Mac and running agents stay awake while the screen turns off.
pub fn sleep_display_now() {
    let _ = Command::new("/usr/bin/pmset")
        .arg("displaysleepnow")
        .spawn();
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TriggerApp {
    pub bundle_id: String,
    pub name: String,
}

/// Fine-grained macOS sleep-prevention policy backed strictly by public IOKit assertions
/// (zero root privileges, zero subprocesses, and automatic OS release when the app quits).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct SleepPolicy {
    /// When `true`, the display is allowed to dim/sleep normally while the system stays awake
    /// (`PreventUserIdleSystemSleep` only). When `false`, both display and system stay awake.
    pub allow_display_sleep: bool,
    /// When `true`, asserts `PreventSystemSleep` (same as `caffeinate -s`), keeping the system
    /// awake even when the MacBook lid is closed while connected to AC power.
    pub prevent_lid_close_sleep_ac: bool,
    /// When `true`, asserts `PreventDiskIdle` (same as `caffeinate -m`) to keep disks active.
    pub prevent_disk_sleep: bool,
    /// When `true`, automatically holds Keep Awake assertions while a Pomodoro Focus session runs.
    pub auto_awake_during_pomodoro: bool,
    /// When `true`, automatically turns off Keep Awake on battery power at or below 20%.
    pub stop_on_low_battery: bool,
    /// Apps whose running state automatically activates Keep Awake (event-driven via NSWorkspace).
    pub trigger_apps: Vec<TriggerApp>,
}

impl Default for SleepPolicy {
    fn default() -> Self {
        Self {
            allow_display_sleep: false,
            prevent_lid_close_sleep_ac: true,
            prevent_disk_sleep: false,
            auto_awake_during_pomodoro: false,
            stop_on_low_battery: true,
            trigger_apps: Vec::new(),
        }
    }
}

impl SleepPolicy {
    /// Returns the exact public IOKit `IOPMAssertionType` names required for this policy.
    pub fn required_assertion_names(&self) -> Vec<&'static str> {
        let mut names = vec!["PreventUserIdleSystemSleep"];
        if !self.allow_display_sleep {
            names.push("PreventUserIdleDisplaySleep");
        }
        if self.prevent_lid_close_sleep_ac {
            names.push("PreventSystemSleep");
        }
        if self.prevent_disk_sleep {
            names.push("PreventDiskIdle");
        }
        names
    }

    pub fn short_summary(&self) -> String {
        let disp = if self.allow_display_sleep {
            NotchMsg::PolicyDisplaySleep.t()
        } else {
            NotchMsg::PolicyDisplayOn.t()
        };
        if self.prevent_lid_close_sleep_ac {
            format!("{disp} · {}", NotchMsg::PolicyLidAcSuffix.t())
        } else {
            disp.to_string()
        }
    }

    fn store_path() -> PathBuf {
        ensure_app_support_migrated(TachyonApp::Notch).join("power.json")
    }

    pub fn load() -> Self {
        let p = Self::store_path();
        let Ok(raw) = read_regular_file_capped(&p, 256 * 1024) else {
            return Self::default();
        };
        serde_json::from_slice(&raw).unwrap_or_default()
    }

    pub fn save(&self) {
        let p = Self::store_path();
        if let Ok(mut json) = serde_json::to_string_pretty(self) {
            json.push('\n');
            let _ = write_private_file_atomic(&p, json.as_bytes());
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum CaffeinateDuration {
    Unlimited,
    Minutes(u32),
}

impl CaffeinateDuration {
    pub const PRESETS: [CaffeinateDuration; 5] = [
        CaffeinateDuration::Unlimited,
        CaffeinateDuration::Minutes(30),
        CaffeinateDuration::Minutes(60),
        CaffeinateDuration::Minutes(120),
        CaffeinateDuration::Minutes(240),
    ];

    pub fn label(&self) -> &'static str {
        match self {
            Self::Unlimited => "∞",
            Self::Minutes(15) => "15m",
            Self::Minutes(30) => "30m",
            Self::Minutes(60) => "1h",
            Self::Minutes(120) => "2h",
            Self::Minutes(240) => "4h",
            Self::Minutes(_) => "Custom",
        }
    }

    pub fn total_secs(&self) -> Option<u32> {
        match self {
            Self::Unlimited => None,
            Self::Minutes(m) => Some(m.saturating_mul(60)),
        }
    }
}

pub struct CaffeinateManager {
    manual_active: bool,
    pomodoro_linked: bool,
    app_triggered_name: Option<String>,
    /// Suppressed due to low battery until AC power returns or user manually re-enables.
    battery_suppressed: bool,
    duration: CaffeinateDuration,
    remaining_secs: Option<u32>,
    policy: SleepPolicy,
    held_ids: Vec<IOPMAssertionID>,
    #[cfg(test)]
    dry_run: bool,
}

impl CaffeinateManager {
    pub fn load() -> Self {
        Self {
            manual_active: false,
            pomodoro_linked: false,
            app_triggered_name: None,
            battery_suppressed: false,
            duration: CaffeinateDuration::Unlimited,
            remaining_secs: None,
            policy: SleepPolicy::load(),
            held_ids: Vec::new(),
            #[cfg(test)]
            dry_run: false,
        }
    }

    #[cfg(test)]
    pub fn new_for_test(policy: SleepPolicy) -> Self {
        Self {
            manual_active: false,
            pomodoro_linked: false,
            app_triggered_name: None,
            battery_suppressed: false,
            duration: CaffeinateDuration::Unlimited,
            remaining_secs: None,
            policy,
            held_ids: Vec::new(),
            dry_run: true,
        }
    }

    pub fn is_manual_active(&self) -> bool {
        self.manual_active
    }

    pub fn active_trigger_app_name(&self) -> Option<&str> {
        if self.battery_suppressed {
            None
        } else {
            self.app_triggered_name.as_deref()
        }
    }

    pub fn is_effectively_active(&self) -> bool {
        tachyon_policy::should_hold_awake_assertions(
            self.manual_active || self.app_triggered_name.is_some(),
            self.pomodoro_linked,
            self.battery_suppressed,
        )
    }

    pub fn duration(&self) -> CaffeinateDuration {
        self.duration
    }

    pub fn remaining_secs(&self) -> Option<u32> {
        if self.manual_active && !self.battery_suppressed {
            self.remaining_secs
        } else {
            None
        }
    }

    pub fn policy(&self) -> &SleepPolicy {
        &self.policy
    }

    pub fn toggle_manual(&mut self) -> bool {
        self.battery_suppressed = false;
        self.manual_active = !self.manual_active;
        self.remaining_secs = if self.manual_active {
            self.duration.total_secs()
        } else {
            None
        };
        self.sync_assertions();
        self.manual_active
    }

    /// Returns `true` when the current policy permits turning off the display while
    /// keeping the Mac awake (`policy.allow_display_sleep == true`).
    pub fn can_sleep_display_while_awake(&self) -> bool {
        can_sleep_display_while_awake(self.policy.allow_display_sleep)
    }

    /// Activates Keep Awake for an immediate screen-off action ONLY when the user has
    /// already enabled `policy.allow_display_sleep` (so `PreventUserIdleDisplaySleep` is
    /// not held and `pmset displaysleepnow` keeps the screen dark while the Mac stays awake).
    ///
    /// Returns `false` without mutating policy or activation state when
    /// `allow_display_sleep` is `false`.
    pub fn ensure_awake_for_display_sleep(&mut self) -> bool {
        if !self.can_sleep_display_while_awake() {
            return false;
        }
        self.battery_suppressed = false;
        self.manual_active = true;
        if self.remaining_secs.is_none() {
            self.remaining_secs = self.duration.total_secs();
        }
        self.sync_assertions();
        true
    }

    pub fn set_duration(&mut self, duration: CaffeinateDuration, activate_if_off: bool) {
        self.duration = duration;
        if activate_if_off {
            self.battery_suppressed = false;
            self.manual_active = true;
        }
        self.remaining_secs = if self.manual_active {
            duration.total_secs()
        } else {
            None
        };
        self.sync_assertions();
    }

    pub fn set_pomodoro_linked(&mut self, linked: bool) {
        let next = linked && self.policy.auto_awake_during_pomodoro;
        if self.pomodoro_linked != next {
            self.pomodoro_linked = next;
            self.sync_assertions();
        }
    }

    pub fn sync_running_triggers(&mut self, running_bundle_ids: &[String]) -> bool {
        let matched = self
            .policy
            .trigger_apps
            .iter()
            .find(|t| running_bundle_ids.iter().any(|b| b == &t.bundle_id))
            .map(|t| t.name.clone());
        let was_active = self.is_effectively_active();
        let changed = self.app_triggered_name != matched;
        self.app_triggered_name = matched;
        if changed || was_active != self.is_effectively_active() {
            self.sync_assertions();
            return true;
        }
        false
    }

    pub fn toggle_trigger_app(&mut self, bundle_id: &str, name: &str, persist: bool) -> bool {
        if let Some(pos) = self
            .policy
            .trigger_apps
            .iter()
            .position(|t| t.bundle_id == bundle_id)
        {
            self.policy.trigger_apps.remove(pos);
            if persist {
                self.policy.save();
            }
            false
        } else {
            self.policy.trigger_apps.push(TriggerApp {
                bundle_id: bundle_id.to_string(),
                name: name.to_string(),
            });
            if persist {
                self.policy.save();
            }
            true
        }
    }

    pub fn clear_trigger_apps(&mut self, persist: bool) {
        self.policy.trigger_apps.clear();
        self.app_triggered_name = None;
        if persist {
            self.policy.save();
        }
        self.sync_assertions();
    }

    pub fn update_policy(&mut self, policy: SleepPolicy, persist: bool) {
        self.policy = policy;
        if !self.policy.auto_awake_during_pomodoro {
            self.pomodoro_linked = false;
        }
        if !self.policy.stop_on_low_battery {
            self.battery_suppressed = false;
        }
        if persist {
            self.policy.save();
        }
        self.sync_assertions();
    }

    /// Evaluates low-battery protection against a `BatteryStatus` reading.
    /// Returns `Some(percent)` ONLY on the transition where Keep Awake was auto-stopped.
    pub fn apply_battery_status(&mut self, status: BatteryStatus) -> Option<u32> {
        if !status.on_battery || status.percent > LOW_BATTERY_THRESHOLD_PCT {
            if self.battery_suppressed {
                self.battery_suppressed = false;
                self.sync_assertions();
            }
            return None;
        }
        if !self.policy.stop_on_low_battery {
            return None;
        }
        if should_auto_stop_for_battery(status, LOW_BATTERY_THRESHOLD_PCT)
            && self.is_effectively_active()
        {
            self.manual_active = false;
            self.remaining_secs = None;
            self.battery_suppressed = true;
            self.sync_assertions();
            return Some(status.percent);
        }
        None
    }

    /// Advances timed Caffeinate by 1 second. Returns `true` when a timed Keep Awake session
    /// reaches 0 and automatically deactivates.
    pub fn tick_1s(&mut self) -> bool {
        if !self.manual_active || self.battery_suppressed {
            return false;
        }
        let Some(rem) = self.remaining_secs else {
            return false;
        };
        if rem <= 1 {
            self.manual_active = false;
            self.remaining_secs = None;
            self.sync_assertions();
            return true;
        }
        self.remaining_secs = Some(rem - 1);
        false
    }

    fn sync_assertions(&mut self) {
        self.release_all_assertions();
        if !self.is_effectively_active() {
            return;
        }
        #[cfg(test)]
        if self.dry_run {
            return;
        }

        let reason = CFString::from_str("TachyonNotch Keep Awake (user enabled)");
        for name in self.policy.required_assertion_names() {
            let ty = CFString::from_str(name);
            let mut id: IOPMAssertionID = 0;
            let rc = unsafe {
                IOPMAssertionCreateWithName(
                    &*ty as *const CFString,
                    K_IOPM_ASSERTION_LEVEL_ON,
                    &*reason as *const CFString,
                    &mut id,
                )
            };
            if rc == 0 && id != 0 {
                self.held_ids.push(id);
            }
        }
    }

    fn release_all_assertions(&mut self) {
        #[cfg(test)]
        if self.dry_run {
            self.held_ids.clear();
            return;
        }
        for id in self.held_ids.drain(..) {
            unsafe {
                let _ = IOPMAssertionRelease(id);
            }
        }
    }
}

impl Drop for CaffeinateManager {
    fn drop(&mut self) {
        self.release_all_assertions();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sleep_policy_maps_to_expected_iokit_assertions() {
        let default_pol = SleepPolicy::default();
        assert_eq!(
            default_pol.required_assertion_names(),
            vec![
                "PreventUserIdleSystemSleep",
                "PreventUserIdleDisplaySleep",
                "PreventSystemSleep",
            ]
        );

        let allow_screen = SleepPolicy {
            allow_display_sleep: true,
            prevent_lid_close_sleep_ac: true,
            prevent_disk_sleep: true,
            auto_awake_during_pomodoro: false,
            stop_on_low_battery: true,
            trigger_apps: Vec::new(),
        };
        assert_eq!(
            allow_screen.required_assertion_names(),
            vec![
                "PreventUserIdleSystemSleep",
                "PreventSystemSleep",
                "PreventDiskIdle",
            ]
        );

        let system_idle_only = SleepPolicy {
            allow_display_sleep: true,
            prevent_lid_close_sleep_ac: false,
            prevent_disk_sleep: false,
            auto_awake_during_pomodoro: false,
            stop_on_low_battery: false,
            trigger_apps: Vec::new(),
        };
        assert_eq!(
            system_idle_only.required_assertion_names(),
            vec!["PreventUserIdleSystemSleep"]
        );
    }

    #[test]
    fn caffeinate_unlimited_and_timed_countdown_lifecycle() {
        let mut mgr = CaffeinateManager::new_for_test(SleepPolicy::default());
        assert!(!mgr.is_effectively_active());
        assert_eq!(mgr.remaining_secs(), None);

        // Unlimited mode shows no remaining countdown
        assert!(mgr.toggle_manual());
        assert!(mgr.is_effectively_active());
        assert_eq!(mgr.remaining_secs(), None);
        assert!(!mgr.tick_1s());

        // Switching to a 30m timed duration sets 1800s and counts down cleanly
        mgr.set_duration(CaffeinateDuration::Minutes(30), true);
        assert_eq!(mgr.remaining_secs(), Some(1800));
        assert!(!mgr.tick_1s());
        assert_eq!(mgr.remaining_secs(), Some(1799));

        // 1-minute countdown expires cleanly on final tick
        mgr.set_duration(CaffeinateDuration::Minutes(1), true);
        for _ in 0..59 {
            assert!(!mgr.tick_1s());
        }
        assert_eq!(mgr.remaining_secs(), Some(1));
        assert!(mgr.tick_1s());
        assert!(!mgr.is_manual_active());
        assert!(!mgr.is_effectively_active());
        assert_eq!(mgr.remaining_secs(), None);
    }

    #[test]
    fn pomodoro_auto_awake_link_respects_policy_toggle() {
        let mut mgr = CaffeinateManager::new_for_test(SleepPolicy::default());
        mgr.set_pomodoro_linked(true);
        assert!(!mgr.is_effectively_active());

        let mut pol = mgr.policy().clone();
        pol.auto_awake_during_pomodoro = true;
        mgr.update_policy(pol, false);
        mgr.set_pomodoro_linked(true);
        assert!(mgr.is_effectively_active());
        assert!(!mgr.is_manual_active());

        // Turning off the policy immediately drops the Pomodoro link
        let mut pol2 = mgr.policy().clone();
        pol2.auto_awake_during_pomodoro = false;
        mgr.update_policy(pol2, false);
        assert!(!mgr.is_effectively_active());
    }

    #[test]
    fn low_battery_guard_and_app_triggers_work_together() {
        let mut mgr = CaffeinateManager::new_for_test(SleepPolicy::default());
        assert!(mgr.toggle_trigger_app("com.apple.Terminal", "Terminal", false));

        // Trigger app running -> automatically activates Keep Awake
        assert!(mgr.sync_running_triggers(&["com.apple.Terminal".to_string()]));
        assert!(mgr.is_effectively_active());
        assert_eq!(mgr.active_trigger_app_name(), Some("Terminal"));

        // On AC power even at 15%, never auto-stops
        assert_eq!(
            mgr.apply_battery_status(BatteryStatus {
                on_battery: false,
                percent: 15,
            }),
            None
        );
        assert!(mgr.is_effectively_active());

        // On battery at 20%, auto-stops and returns Some(20) once
        assert_eq!(
            mgr.apply_battery_status(BatteryStatus {
                on_battery: true,
                percent: 20,
            }),
            Some(20)
        );
        assert!(!mgr.is_effectively_active());
        // Does not repeatedly fire while suppressed
        assert_eq!(
            mgr.apply_battery_status(BatteryStatus {
                on_battery: true,
                percent: 19,
            }),
            None
        );

        // Plugging back into AC power lifts suppression and restores the running trigger app!
        assert_eq!(
            mgr.apply_battery_status(BatteryStatus {
                on_battery: false,
                percent: 20,
            }),
            None
        );
        assert!(mgr.is_effectively_active());

        // Quitting Terminal releases Keep Awake cleanly
        assert!(mgr.sync_running_triggers(&[]));
        assert!(!mgr.is_effectively_active());
    }

    #[test]
    fn screen_off_guard_requires_allow_display_sleep_without_mutating_policy() {
        assert!(!can_sleep_display_while_awake(false));
        assert!(can_sleep_display_while_awake(true));

        let mut mgr = CaffeinateManager::new_for_test(SleepPolicy::default());
        assert!(!mgr.policy().allow_display_sleep);
        assert!(!mgr.can_sleep_display_while_awake());

        // Attempting Screen Off while Allow Display Sleep is OFF must return false
        // without silently flipping allow_display_sleep or activating Keep Awake.
        assert!(!mgr.ensure_awake_for_display_sleep());
        assert!(!mgr.policy().allow_display_sleep);
        assert!(!mgr.is_manual_active());
        assert!(!mgr.is_effectively_active());

        // Even if Keep Awake is already active, Screen Off still refuses without mutating policy.
        assert!(mgr.toggle_manual());
        assert!(!mgr.ensure_awake_for_display_sleep());
        assert!(!mgr.policy().allow_display_sleep);
        assert!(!mgr.toggle_manual());

        // Once the user explicitly enables Allow Display Sleep, Screen Off activates Awake
        // with system-only idle sleep prevention and respects configured timed duration.
        let mut pol = mgr.policy().clone();
        pol.allow_display_sleep = true;
        mgr.update_policy(pol, false);
        mgr.set_duration(CaffeinateDuration::Minutes(30), false);
        assert!(mgr.can_sleep_display_while_awake());
        assert!(!mgr.is_effectively_active());

        assert!(mgr.ensure_awake_for_display_sleep());
        assert!(mgr.policy().allow_display_sleep);
        assert!(mgr.is_manual_active());
        assert!(mgr.is_effectively_active());
        assert_eq!(mgr.remaining_secs(), Some(1800));
        let assertions = mgr.policy().required_assertion_names();
        assert!(assertions.contains(&"PreventUserIdleSystemSleep"));
        assert!(!assertions.contains(&"PreventUserIdleDisplaySleep"));
    }
}
