use std::ffi::c_void;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering};

use block2::RcBlock;
use objc2::rc::Retained;
use objc2::runtime::{AnyClass, AnyObject};
use objc2::{MainThreadMarker, MainThreadOnly, define_class, msg_send};
use objc2_foundation::{NSObject, NSObjectProtocol, NSString};
use tachyon_i18n::ResolvedLang;
use tachyon_policy::CompactPriority;
use tachyon_ui::tokens;

use crate::i18n::{
    NotchMsg, format_break_finished_event, format_pomodoro_complete_event,
    format_timer_finished_event,
};
use crate::power::CaffeinateManager;

#[link(name = "UserNotifications", kind = "framework")]
unsafe extern "C" {}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TimerSubTab {
    Timer,
    Pomodoro,
    Awake,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TimerRunState {
    Idle,
    Running,
    Paused,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PomodoroPreset {
    Classic25_5,
    Deep50_10,
}

impl PomodoroPreset {
    pub fn focus_secs(&self) -> u32 {
        match self {
            Self::Classic25_5 => 25 * 60,
            Self::Deep50_10 => 50 * 60,
        }
    }

    pub fn short_break_secs(&self) -> u32 {
        match self {
            Self::Classic25_5 => 5 * 60,
            Self::Deep50_10 => 10 * 60,
        }
    }

    pub fn long_break_secs(&self) -> u32 {
        match self {
            Self::Classic25_5 => 15 * 60,
            Self::Deep50_10 => 20 * 60,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PomodoroPhase {
    Focus,
    ShortBreak,
    LongBreak,
}

impl PomodoroPhase {
    pub fn label_for(&self, lang: ResolvedLang) -> &'static str {
        match self {
            Self::Focus => NotchMsg::PhaseFocus.text(lang),
            Self::ShortBreak => NotchMsg::PhaseShortBreak.text(lang),
            Self::LongBreak => NotchMsg::PhaseLongBreak.text(lang),
        }
    }

    pub fn icon_symbol(&self) -> &'static str {
        match self {
            Self::Focus => "flame.fill",
            Self::ShortBreak | Self::LongBreak => "leaf.fill",
        }
    }

    pub fn accent_rgb(&self) -> (f64, f64, f64) {
        match self {
            Self::Focus => tokens::RGB_ACCENT_CORAL,
            Self::ShortBreak | Self::LongBreak => tokens::RGB_ACCENT_GREEN,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TimerCompletionEvent {
    pub title: String,
    pub subtitle: String,
    pub body: String,
}

#[derive(Debug, Clone)]
pub struct FocusTimerEngine {
    // Standard Countdown Timer
    pub timer_total_secs: u32,
    pub timer_remaining_secs: u32,
    pub timer_state: TimerRunState,

    // Pomodoro Session
    pub pomo_preset: PomodoroPreset,
    pub pomo_phase: PomodoroPhase,
    pub pomo_completed_focus: u32,
    pub pomo_total_secs: u32,
    pub pomo_remaining_secs: u32,
    pub pomo_state: TimerRunState,
}

impl Default for FocusTimerEngine {
    fn default() -> Self {
        let preset = PomodoroPreset::Classic25_5;
        let focus = preset.focus_secs();
        Self {
            timer_total_secs: 15 * 60,
            timer_remaining_secs: 15 * 60,
            timer_state: TimerRunState::Idle,
            pomo_preset: preset,
            pomo_phase: PomodoroPhase::Focus,
            pomo_completed_focus: 0,
            pomo_total_secs: focus,
            pomo_remaining_secs: focus,
            pomo_state: TimerRunState::Idle,
        }
    }
}

impl FocusTimerEngine {
    pub fn timer_is_active_for_compact(&self) -> bool {
        match self.timer_state {
            TimerRunState::Running => self.timer_remaining_secs > 0,
            TimerRunState::Paused => {
                self.timer_remaining_secs > 0 && self.timer_remaining_secs < self.timer_total_secs
            }
            TimerRunState::Idle => false,
        }
    }

    pub fn pomo_is_active_for_compact(&self) -> bool {
        match self.pomo_state {
            TimerRunState::Running => self.pomo_remaining_secs > 0,
            TimerRunState::Paused => {
                self.pomo_remaining_secs > 0 && self.pomo_remaining_secs < self.pomo_total_secs
            }
            TimerRunState::Idle => false,
        }
    }

    pub fn is_pomodoro_focus_running(&self) -> bool {
        self.pomo_state == TimerRunState::Running && self.pomo_phase == PomodoroPhase::Focus
    }

    pub fn any_running(&self) -> bool {
        self.timer_state == TimerRunState::Running || self.pomo_state == TimerRunState::Running
    }

    // === Standard Timer Controls ===
    pub fn set_timer_minutes(&mut self, minutes: u32) {
        let secs = minutes.clamp(1, 360) * 60;
        self.timer_total_secs = secs;
        self.timer_remaining_secs = secs;
        self.timer_state = TimerRunState::Idle;
    }

    pub fn adjust_timer_minutes(&mut self, delta_mins: i32) {
        let cur_secs = match self.timer_state {
            TimerRunState::Idle => self.timer_total_secs as i64,
            TimerRunState::Running | TimerRunState::Paused => self.timer_remaining_secs as i64,
        };
        let next_secs = (cur_secs + delta_mins as i64 * 60).clamp(60, 360 * 60) as u32;
        self.timer_remaining_secs = next_secs;
        if self.timer_state == TimerRunState::Idle || next_secs > self.timer_total_secs {
            self.timer_total_secs = next_secs;
        }
    }

    pub fn toggle_timer_start_pause(&mut self) -> bool {
        match self.timer_state {
            TimerRunState::Running => {
                self.timer_state = TimerRunState::Paused;
                false
            }
            TimerRunState::Idle | TimerRunState::Paused => {
                if self.timer_remaining_secs == 0 {
                    self.timer_remaining_secs = self.timer_total_secs.max(60);
                }
                self.timer_state = TimerRunState::Running;
                true
            }
        }
    }

    pub fn reset_timer(&mut self) {
        self.timer_remaining_secs = self.timer_total_secs;
        self.timer_state = TimerRunState::Idle;
    }

    pub fn timer_progress(&self) -> f64 {
        if self.timer_total_secs == 0 {
            return 0.0;
        }
        let elapsed = self.timer_total_secs.saturating_sub(self.timer_remaining_secs);
        (elapsed as f64 / self.timer_total_secs as f64).clamp(0.0, 1.0)
    }

    // === Pomodoro Controls ===
    pub fn set_pomodoro_preset(&mut self, preset: PomodoroPreset) {
        self.pomo_preset = preset;
        let secs = self.phase_duration_secs(self.pomo_phase);
        self.pomo_total_secs = secs;
        self.pomo_remaining_secs = secs;
        self.pomo_state = TimerRunState::Idle;
    }

    pub fn toggle_pomodoro_start_pause(&mut self) -> bool {
        match self.pomo_state {
            TimerRunState::Running => {
                self.pomo_state = TimerRunState::Paused;
                false
            }
            TimerRunState::Idle | TimerRunState::Paused => {
                if self.pomo_remaining_secs == 0 {
                    let secs = self.phase_duration_secs(self.pomo_phase);
                    self.pomo_total_secs = secs;
                    self.pomo_remaining_secs = secs;
                }
                self.pomo_state = TimerRunState::Running;
                true
            }
        }
    }

    pub fn skip_pomodoro_phase(&mut self) {
        let next = match self.pomo_phase {
            PomodoroPhase::Focus => {
                self.pomo_completed_focus = self.pomo_completed_focus.saturating_add(1);
                if self.pomo_completed_focus % 4 == 0 {
                    PomodoroPhase::LongBreak
                } else {
                    PomodoroPhase::ShortBreak
                }
            }
            PomodoroPhase::ShortBreak | PomodoroPhase::LongBreak => PomodoroPhase::Focus,
        };
        self.pomo_phase = next;
        let secs = self.phase_duration_secs(next);
        self.pomo_total_secs = secs;
        self.pomo_remaining_secs = secs;
        self.pomo_state = TimerRunState::Idle;
    }

    pub fn reset_pomodoro(&mut self) {
        self.pomo_phase = PomodoroPhase::Focus;
        self.pomo_completed_focus = 0;
        let secs = self.pomo_preset.focus_secs();
        self.pomo_total_secs = secs;
        self.pomo_remaining_secs = secs;
        self.pomo_state = TimerRunState::Idle;
    }

    pub fn pomo_progress(&self) -> f64 {
        if self.pomo_total_secs == 0 {
            return 0.0;
        }
        let elapsed = self.pomo_total_secs.saturating_sub(self.pomo_remaining_secs);
        (elapsed as f64 / self.pomo_total_secs as f64).clamp(0.0, 1.0)
    }

    fn phase_duration_secs(&self, phase: PomodoroPhase) -> u32 {
        match phase {
            PomodoroPhase::Focus => self.pomo_preset.focus_secs(),
            PomodoroPhase::ShortBreak => self.pomo_preset.short_break_secs(),
            PomodoroPhase::LongBreak => self.pomo_preset.long_break_secs(),
        }
    }

    /// Advances running timers by 1 second and returns any completion notifications
    /// localized for the active Tachyon Suite language.
    pub fn tick_1s(&mut self) -> Vec<TimerCompletionEvent> {
        self.tick_1s_for_lang(tachyon_i18n::current_lang())
    }

    /// Advances running timers by 1 second and formats completion notifications for `lang`.
    pub fn tick_1s_for_lang(&mut self, lang: ResolvedLang) -> Vec<TimerCompletionEvent> {
        let mut events = Vec::new();

        if self.timer_state == TimerRunState::Running {
            if self.timer_remaining_secs <= 1 {
                let mins = self.timer_total_secs / 60;
                self.timer_remaining_secs = self.timer_total_secs;
                self.timer_state = TimerRunState::Idle;
                events.push(format_timer_finished_event(mins, lang));
            } else {
                self.timer_remaining_secs -= 1;
            }
        }

        if self.pomo_state == TimerRunState::Running {
            if self.pomo_remaining_secs <= 1 {
                match self.pomo_phase {
                    PomodoroPhase::Focus => {
                        self.pomo_completed_focus = self.pomo_completed_focus.saturating_add(1);
                        let is_long = self.pomo_completed_focus % 4 == 0;
                        let next_phase = if is_long {
                            PomodoroPhase::LongBreak
                        } else {
                            PomodoroPhase::ShortBreak
                        };
                        let break_mins = self.phase_duration_secs(next_phase) / 60;
                        self.pomo_phase = next_phase;
                        let next_secs = self.phase_duration_secs(next_phase);
                        self.pomo_total_secs = next_secs;
                        self.pomo_remaining_secs = next_secs;
                        self.pomo_state = TimerRunState::Idle;
                        events.push(format_pomodoro_complete_event(
                            self.pomo_completed_focus,
                            next_phase,
                            break_mins,
                            lang,
                        ));
                    }
                    PomodoroPhase::ShortBreak | PomodoroPhase::LongBreak => {
                        let finished_phase = self.pomo_phase;
                        self.pomo_phase = PomodoroPhase::Focus;
                        let next_secs = self.pomo_preset.focus_secs();
                        self.pomo_total_secs = next_secs;
                        self.pomo_remaining_secs = next_secs;
                        self.pomo_state = TimerRunState::Idle;
                        events.push(format_break_finished_event(
                            finished_phase,
                            next_secs / 60,
                            lang,
                        ));
                    }
                }
            } else {
                self.pomo_remaining_secs -= 1;
            }
        }

        events
    }
}

pub fn format_countdown(secs: u32) -> String {
    let h = secs / 3600;
    let m = (secs % 3600) / 60;
    let s = secs % 60;
    if h > 0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m:02}:{s:02}")
    }
}

/// Unified closed-Notch status indicator shared across Pomodoro, Timer, and Caffeinate.
/// Priority: Pomodoro > Standard Timer > Timed Caffeinate > Unlimited Caffeinate (icon only).
#[derive(Debug, Clone, PartialEq)]
pub struct CompactStatus {
    pub icon_symbol: &'static str,
    pub accent_rgb: (f64, f64, f64),
    /// Countdown string (e.g. `"24:13"`), or `None` for unlimited Caffeinate (`∞` = icon only!).
    pub time_text: Option<String>,
    pub paused: bool,
    /// True when Pomodoro or Timer took priority while Caffeinate is ALSO active.
    pub secondary_caffeinate: bool,
}

pub fn resolve_compact_status(
    timer: &FocusTimerEngine,
    caffeinate: &CaffeinateManager,
) -> Option<CompactStatus> {
    let awake_on = caffeinate.is_effectively_active();

    match tachyon_policy::resolve_compact_priority(
        timer.pomo_is_active_for_compact(),
        timer.timer_is_active_for_compact(),
        awake_on,
    ) {
        CompactPriority::Pomodoro => Some(CompactStatus {
            icon_symbol: timer.pomo_phase.icon_symbol(),
            accent_rgb: timer.pomo_phase.accent_rgb(),
            time_text: Some(format_countdown(timer.pomo_remaining_secs)),
            paused: timer.pomo_state == TimerRunState::Paused,
            secondary_caffeinate: awake_on,
        }),
        CompactPriority::Timer => Some(CompactStatus {
            icon_symbol: "timer",
            accent_rgb: tokens::RGB_ACCENT_CYAN,
            time_text: Some(format_countdown(timer.timer_remaining_secs)),
            paused: timer.timer_state == TimerRunState::Paused,
            secondary_caffeinate: awake_on,
        }),
        CompactPriority::Awake => Some(CompactStatus {
            icon_symbol: "cup.and.saucer.fill",
            accent_rgb: tokens::RGB_ACCENT_AMBER,
            time_text: caffeinate.remaining_secs().map(format_countdown),
            paused: false,
            secondary_caffeinate: false,
        }),
        CompactPriority::None => None,
    }
}

// === Native macOS UserNotifications + Foreground Banner Delegate ===

static NOTIF_DELEGATE_INSTALLED: AtomicBool = AtomicBool::new(false);
static NOTIF_PERMISSION_REQUESTED: AtomicBool = AtomicBool::new(false);
static NOTIF_AUTHORIZED: AtomicBool = AtomicBool::new(false);
static NOTIF_DELEGATE_HOLDER: OnceLock<usize> = OnceLock::new();

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    struct TachyonNotchNotificationDelegate;

    unsafe impl NSObjectProtocol for TachyonNotchNotificationDelegate {}

    impl TachyonNotchNotificationDelegate {
        // UNUserNotificationCenterDelegate: show banner + sound even while TachyonNotch is visible!
        #[unsafe(method(userNotificationCenter:willPresentNotification:withCompletionHandler:))]
        fn will_present_notification(
            &self,
            _center: *mut AnyObject,
            _notification: *mut AnyObject,
            completion_handler: *mut c_void,
        ) {
            if completion_handler.is_null() {
                return;
            }
            // UNNotificationPresentationOptionBanner (1<<4) | List (1<<3) | Sound (1<<1) = 0x1A
            const OPTIONS: usize = (1 << 4) | (1 << 3) | (1 << 1);
            unsafe {
                let block = &*(completion_handler as *const block2::Block<dyn Fn(usize)>);
                block.call((OPTIONS,));
            }
        }
    }
);

fn is_running_inside_app_bundle() -> bool {
    let Some(cls) = AnyClass::get(c"NSBundle") else {
        return false;
    };
    let bundle: Option<Retained<AnyObject>> = unsafe { msg_send![cls, mainBundle] };
    let Some(bundle) = bundle else {
        return false;
    };
    let bid: Option<Retained<NSString>> = unsafe { msg_send![&*bundle, bundleIdentifier] };
    let path: Option<Retained<NSString>> = unsafe { msg_send![&*bundle, bundlePath] };
    bid.is_some_and(|s| !s.to_string().is_empty())
        && path.is_some_and(|p| p.to_string().ends_with(".app"))
}

fn current_notification_center() -> Option<Retained<AnyObject>> {
    if !is_running_inside_app_bundle() {
        return None;
    }
    let cls = AnyClass::get(c"UNUserNotificationCenter")?;
    unsafe { msg_send![cls, currentNotificationCenter] }
}

pub fn ensure_notification_delegate(mtm: MainThreadMarker) {
    if NOTIF_DELEGATE_INSTALLED.swap(true, Ordering::SeqCst) {
        return;
    }
    let Some(center) = current_notification_center() else {
        return;
    };
    let delegate: Retained<TachyonNotchNotificationDelegate> =
        unsafe { msg_send![mtm.alloc::<TachyonNotchNotificationDelegate>(), init] };
    unsafe {
        let _: () = msg_send![&*center, setDelegate: &*delegate];
    }
    // Keep the delegate retained for the lifetime of the app
    let raw = Retained::into_raw(delegate) as usize;
    let _ = NOTIF_DELEGATE_HOLDER.set(raw);
}

/// Lazily asks macOS notification permission the first time the user starts a timer.
pub fn request_notification_permission_if_needed(mtm: MainThreadMarker) {
    ensure_notification_delegate(mtm);
    if NOTIF_PERMISSION_REQUESTED.swap(true, Ordering::SeqCst) {
        return;
    }
    let Some(center) = current_notification_center() else {
        return;
    };
    // UNAuthorizationOptionAlert (1<<2) | Sound (1<<1) = 6
    const AUTH_OPTIONS: usize = (1 << 2) | (1 << 1);
    let completion = RcBlock::new(move |granted: objc2::runtime::Bool, _err: *mut AnyObject| {
        NOTIF_AUTHORIZED.store(granted.as_bool(), Ordering::SeqCst);
    });
    unsafe {
        let _: () = msg_send![
            &*center,
            requestAuthorizationWithOptions: AUTH_OPTIONS,
            completionHandler: &*completion
        ];
    }
}

pub fn play_chime_sound() {
    let Some(cls) = AnyClass::get(c"NSSound") else {
        return;
    };
    let name = NSString::from_str("Glass");
    let sound: Option<Retained<AnyObject>> = unsafe { msg_send![cls, soundNamed: &*name] };
    if let Some(s) = sound {
        let _: objc2::runtime::Bool = unsafe { msg_send![&*s, play] };
    }
}

pub fn send_timer_notification(mtm: MainThreadMarker, event: &TimerCompletionEvent) {
    ensure_notification_delegate(mtm);
    let Some(center) = current_notification_center() else {
        play_chime_sound();
        return;
    };
    let (Some(content_cls), Some(req_cls), Some(sound_cls)) = (
        AnyClass::get(c"UNMutableNotificationContent"),
        AnyClass::get(c"UNNotificationRequest"),
        AnyClass::get(c"UNNotificationSound"),
    ) else {
        play_chime_sound();
        return;
    };

    unsafe {
        let content: Retained<AnyObject> = msg_send![content_cls, new];
        let t = NSString::from_str(&event.title);
        let st = NSString::from_str(&event.subtitle);
        let b = NSString::from_str(&event.body);
        let _: () = msg_send![&*content, setTitle: &*t];
        let _: () = msg_send![&*content, setSubtitle: &*st];
        let _: () = msg_send![&*content, setBody: &*b];
        let def_sound: Option<Retained<AnyObject>> = msg_send![sound_cls, defaultSound];
        if let Some(snd) = def_sound {
            let _: () = msg_send![&*content, setSound: &*snd];
        }

        let ts = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis())
            .unwrap_or(0);
        let req_id = NSString::from_str(&format!("tachyon-notch-timer-{ts}"));
        let nil_trigger: *mut AnyObject = std::ptr::null_mut();
        let req: Option<Retained<AnyObject>> = msg_send![
            req_cls,
            requestWithIdentifier: &*req_id,
            content: &*content,
            trigger: nil_trigger
        ];
        if let Some(req) = req {
            let completion = RcBlock::new(move |err: *mut AnyObject| {
                if !err.is_null() {
                    play_chime_sound();
                }
            });
            let _: () = msg_send![
                &*center,
                addNotificationRequest: &*req,
                withCompletionHandler: &*completion
            ];
        }
    }

    // If user hasn't granted OS notifications yet, still play an audible cue so they don't miss it!
    if !NOTIF_AUTHORIZED.load(Ordering::SeqCst) {
        play_chime_sound();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::power::{CaffeinateDuration, SleepPolicy};

    #[test]
    fn compact_status_priority_favors_pomodoro_and_hides_time_for_unlimited_caffeinate() {
        let mut engine = FocusTimerEngine::default();
        let mut caff = CaffeinateManager::new_for_test(SleepPolicy::default());

        // Nothing active -> None
        assert!(resolve_compact_status(&engine, &caff).is_none());

        // Unlimited Caffeinate -> icon only (`time_text == None`)!
        caff.toggle_manual();
        let st = resolve_compact_status(&engine, &caff).expect("unlimited caffeinate");
        assert_eq!(st.icon_symbol, "cup.and.saucer.fill");
        assert_eq!(st.time_text, None);
        assert!(!st.secondary_caffeinate);

        // Timed Caffeinate -> icon + countdown string
        caff.set_duration(CaffeinateDuration::Minutes(30), true);
        let st = resolve_compact_status(&engine, &caff).expect("timed caffeinate");
        assert_eq!(st.icon_symbol, "cup.and.saucer.fill");
        assert_eq!(st.time_text.as_deref(), Some("30:00"));
        assert!(!st.secondary_caffeinate);

        // Standard Timer overrides Caffeinate and sets `secondary_caffeinate = true`
        engine.set_timer_minutes(10);
        engine.toggle_timer_start_pause();
        let st = resolve_compact_status(&engine, &caff).expect("timer over caffeinate");
        assert_eq!(st.icon_symbol, "timer");
        assert_eq!(st.time_text.as_deref(), Some("10:00"));
        assert!(st.secondary_caffeinate);

        // Pomodoro overrides both Timer and Caffeinate!
        engine.toggle_pomodoro_start_pause();
        let st = resolve_compact_status(&engine, &caff).expect("pomodoro top priority");
        assert_eq!(st.icon_symbol, "flame.fill");
        assert_eq!(st.time_text.as_deref(), Some("25:00"));
        assert!(st.secondary_caffeinate);

        // Break phase switches icon to leaf.fill
        engine.skip_pomodoro_phase();
        engine.toggle_pomodoro_start_pause();
        let st = resolve_compact_status(&engine, &caff).expect("pomodoro break");
        assert_eq!(st.icon_symbol, "leaf.fill");
        assert_eq!(st.time_text.as_deref(), Some("05:00"));
        assert!(st.secondary_caffeinate);
    }

    #[test]
    fn pomodoro_and_timer_completion_emit_notifications() {
        let mut engine = FocusTimerEngine::default();
        engine.set_timer_minutes(1);
        engine.timer_remaining_secs = 2;
        engine.toggle_timer_start_pause();
        assert!(engine.tick_1s_for_lang(ResolvedLang::En).is_empty());
        let evs = engine.tick_1s_for_lang(ResolvedLang::En);
        assert_eq!(evs.len(), 1);
        assert_eq!(evs[0].title, "Timer Finished");
        assert_eq!(evs[0].body, "Your countdown timer has finished.");
        assert_eq!(engine.timer_state, TimerRunState::Idle);

        // Japanese timer notification is unified Japanese
        engine.set_timer_minutes(5);
        engine.timer_remaining_secs = 1;
        engine.toggle_timer_start_pause();
        let ja_evs = engine.tick_1s_for_lang(ResolvedLang::Ja);
        assert_eq!(ja_evs.len(), 1);
        assert_eq!(ja_evs[0].title, "タイマー終了");
        assert_eq!(ja_evs[0].body, "設定したタイマーが完了しました。");

        // Pomodoro Focus -> ShortBreak -> Focus -> ... -> 4th Focus -> LongBreak
        engine.pomo_remaining_secs = 1;
        engine.toggle_pomodoro_start_pause();
        let evs = engine.tick_1s_for_lang(ResolvedLang::En);
        assert_eq!(evs.len(), 1);
        assert!(evs[0].title.contains("Pomodoro #1"));
        assert_eq!(engine.pomo_phase, PomodoroPhase::ShortBreak);
        assert_eq!(engine.pomo_state, TimerRunState::Idle);

        engine.pomo_completed_focus = 3;
        engine.pomo_phase = PomodoroPhase::Focus;
        engine.pomo_remaining_secs = 1;
        engine.toggle_pomodoro_start_pause();
        let evs = engine.tick_1s_for_lang(ResolvedLang::Ja);
        assert_eq!(evs.len(), 1);
        assert!(evs[0].title.contains("ポモドーロ #4"));
        assert_eq!(engine.pomo_phase, PomodoroPhase::LongBreak);
        assert_eq!(engine.pomo_remaining_secs, 15 * 60);
    }

    #[test]
    fn format_countdown_handles_minutes_and_hours() {
        assert_eq!(format_countdown(5), "00:05");
        assert_eq!(format_countdown(24 * 60 + 13), "24:13");
        assert_eq!(format_countdown(3600 + 29 * 60 + 42), "1:29:42");
    }
}
