use tachyon_i18n::{ResolvedLang, define_messages};

use crate::timer::{PomodoroPhase, TimerCompletionEvent};

define_messages! {
    /// Bilingual (`EN` / `JA`) UI copy for `TachyonNotch`.
    pub enum NotchMsg {
        // Top-level header tabs & header controls
        TabMedia => ("Media", "メディア"),
        TabFocus => ("Focus", "ツール"),
        TabFocusTooltip => ("Timer, Pomodoro & Awake", "タイマー・ポモドーロ・スリープ防止"),
        TabShelf => ("Shelf", "シェルフ"),
        TabBack => ("‹ Back", "‹ 戻る"),
        HeaderKeepAwakeToggle => ("Toggle Keep Awake (Caffeinate)", "スリープ防止を切り替え"),
        HeaderKeepAwakeOffTooltip => (
            "Keep Awake OFF (Caffeinate) — Click to toggle",
            "スリープ防止: オフ（クリックで切り替え）"
        ),
        HeaderPinTooltip => ("Keep notch expanded", "ノッチを開いたまま固定"),
        HeaderOptionsDesc => ("Options", "オプション"),

        // Media tab (detail & multi-source list)
        NothingPlaying => ("Nothing Playing", "再生中のメディアはありません"),
        NothingPlayingSubtitle => (
            "Play in Music, Spotify, or Safari • Drop files anytime",
            "Music・Spotify・Safari で再生 · ファイルのドロップ可"
        ),
        ArtworkFocusTooltip => ("Click to bring app to front", "クリックでアプリを前面に表示"),
        RemovePausedTrack => ("Remove paused track", "一時停止中のトラックを一覧から外す"),
        RemovePausedApp => ("Remove paused app from list", "一時停止中のアプリを一覧から外す"),
        EnableAxDetailHint => (
            "Enable Song Title & Cover Art (Accessibility)  →",
            "アクセシビリティ許可で曲名・アート表示 →"
        ),
        EnableAxListBanner => (
            "Grant Accessibility for YT Music Art & Per-App Pause  →",
            "YouTube Music のアート表示・個別操作にはアクセシビリティを許可 →"
        ),
        TransportPrev => ("Previous", "前へ"),
        TransportPlayPause => ("Play / Pause", "再生 / 一時停止"),
        TransportNext => ("Next", "次へ"),
        VolumeMuteTooltip => ("Mute / Unmute", "ミュート / 解除"),
        VolumeMuteAppTooltip => ("Mute / Unmute app", "このアプリのミュートを切り替え"),
        VolumeDetailSliderTooltip => (
            "App volume (0–150%). Double-click for 100%.",
            "アプリの音量（0〜150%）を調整します。ダブルクリックで 100% に戻ります。"
        ),
        VolumeListSliderTooltip => (
            "Drag or scroll (0–150%). Double-click for 100%.",
            "ドラッグやスクロールで音量を調整します（0〜150%）。ダブルクリックで 100% に戻ります。"
        ),
        VolumeMutedShort => ("Mute", "消音"),

        // Shelf & AirDrop tab
        ShelfEmptyPrompt => (
            "Drop files here to hold on Shelf\nDrag out anytime into any app",
            "ここにファイルをドロップして一時保管\nいつでもほかのアプリへドラッグできます"
        ),
        AirDropTitle => ("AirDrop", "AirDrop"),
        AirDropTooltip => (
            "Drop files here to AirDrop immediately, or click to AirDrop Shelf items",
            "ファイルをドロップしてすぐ AirDrop 送信、またはクリックしてシェルフのファイルを送信します。"
        ),
        ShelfTileTooltipHint => (
            "Drag out to drop anywhere • Click to reveal • Right-click to remove",
            "ほかのアプリへドラッグ · クリックで Finder に表示 · 右クリックでシェルフから外す"
        ),

        // Focus tab (Timer / Pomodoro / Awake)
        SubTabTimer => ("Timer", "タイマー"),
        SubTabPomodoro => ("Pomodoro", "ポモドーロ"),
        SubTabAwake => ("Awake", "スリープ防止"),
        StatusRunning => ("Running", "計測中"),
        StatusPaused => ("Paused", "一時停止中"),
        BtnStart => ("Start", "開始"),
        BtnPause => ("Pause", "一時停止"),
        BtnResume => ("Resume", "再開"),
        BtnStartBreak => ("Start Break", "休憩を開始"),
        BtnReset => ("Reset", "リセット"),
        BtnSkip => ("Skip", "スキップ"),
        BtnAutoAwake => ("Auto Awake", "自動スリープ防止"),
        AutoAwakeTooltip => (
            "Automatically keep Mac awake during Pomodoro Focus",
            "ポモドーロの作業中は自動でスリープを防ぎます。"
        ),
        PhaseFocus => ("Focus", "作業"),
        PhaseShortBreak => ("Short Break", "小休憩"),
        PhaseLongBreak => ("Long Break", "長休憩"),

        // Awake sub-pane & sleep policies
        AwakeOff => ("Awake Off", "スリープ防止 OFF"),
        AwakeActivePrefix => ("Awake", "スリープ防止"),
        AwakeFocusSource => ("Awake · Focus", "スリープ防止 · 作業"),
        BtnScreenOff => (" Screen Off", " 画面オフ"),
        ScreenOffEnabledTooltip => (
            "Keep Mac awake and turn off screen after hands settle",
            "Mac のスリープを防いだまま、操作が止まったあとで画面をオフにします。"
        ),
        ScreenOffDisabledTooltip => (
            "Enable 'Allow Display Sleep' first to turn off screen while awake",
            "先に「画面スリープを許可」を有効にしてください。"
        ),
        OptAllowDisplaySleep => ("Allow Display Sleep", "画面スリープを許可"),
        OptAllowDisplaySleepTooltip => (
            "Allow display to dim/sleep while system stays awake",
            "Mac 本体のスリープは防いだまま、画面の暗転とスリープだけを許可します。"
        ),
        OptLidClosedAc => ("Lid Closed (AC)", "閉じたまま稼働 (AC)"),
        OptLidClosedAcTooltip => (
            "Prevent sleep when lid is closed on AC power (IOKit, auto-released on quit)",
            "AC 電源接続時は、画面を閉じてもスリープを防ぎます（アプリ終了時に自動解除）。"
        ),
        OptLowBattery => ("Stop < 20%", "20%以下で停止"),
        OptLowBatteryTooltip => (
            "Auto-stop Keep Awake on battery at or below 20%",
            "バッテリー駆動時、残量が 20% 以下になるとスリープ防止を自動で停止します。"
        ),
        OptDiskAwake => ("Disk Awake", "ディスク停止防止"),
        OptDiskAwakeTooltip => ("Prevent disk idle sleep", "ディスクのアイドルスリープを防ぎます。"),
        OptOnFocus => ("On Focus", "ポモドーロ連動"),
        OptOnFocusTooltip => (
            "Automatically stay awake during Pomodoro Focus",
            "ポモドーロの作業中は自動でスリープを防ぎます。"
        ),
        OptAppTrigger => ("App Trigger", "アプリ連動"),
        OptAppTriggerTooltip => (
            "Auto-enable Keep Awake while chosen apps are running (zero polling)",
            "指定したアプリの起動中は自動でスリープを防ぎます。"
        ),
        PolicyDisplaySleep => ("Display Sleep", "画面スリープ可"),
        PolicyDisplayOn => ("Display On", "画面オン"),
        PolicyLidAcSuffix => ("Lid AC", "閉じたまま(AC)"),
        TriggerMenuHeader => ("Keep Awake While Running", "起動中はスリープを防止"),
        TriggerMenuClear => ("Clear App Triggers", "アプリ連動をすべて解除"),

        // Options (`...`) context menu
        MenuAccessibilityGranted => (
            "✓ Accessibility (Web App Art / Miniplayer) — Granted",
            "✓ アクセシビリティ（Web アプリ・ミニプレーヤー）— 許可済み"
        ),
        MenuAccessibilityNeeded => (
            "⚠ Accessibility (Web App Art / Miniplayer) — Open Settings…",
            "⚠ アクセシビリティ（Web アプリ・ミニプレーヤー）— システム設定を開く…"
        ),
        MenuAutomation => (
            "→ Automation (Music / Spotify / Browsers) — Open Settings…",
            "→ オートメーション（ミュージック / Spotify / ブラウザ）— システム設定を開く…"
        ),
        MenuNotifications => (
            "→ Notifications (Timer / Pomodoro Alerts) — Open Settings…",
            "→ 通知（タイマー・ポモドーロ）— システム設定を開く…"
        ),
        MenuKeepAwakeTurnOff => (
            "✓ Keep Awake (Caffeinate) — Turn Off",
            "✓ スリープ防止 — オフにする"
        ),
        MenuKeepAwakeTurnOn => (
            "Keep Awake (Caffeinate) — Turn On",
            "スリープ防止 — オンにする"
        ),
        MenuSleepAwakeOptions => ("Sleep & Awake Options…", "スリープ防止オプション…"),
        MenuScreenOffEnabled => (
            "Turn Off Screen Now (Keep Awake)",
            "今すぐ画面をオフ（本体はスリープ防止）"
        ),
        MenuScreenOffDisabled => (
            "Turn Off Screen Now (Enable Allow Display Sleep first)",
            "今すぐ画面をオフ（先に「画面スリープを許可」をオン）"
        ),
        MenuTimerPomodoro => ("Timer / Pomodoro…", "タイマー / ポモドーロ…"),
        MenuClearShelf => ("Clear Shelf", "シェルフを空にする"),
        MenuAirDropShelf => ("AirDrop Shelf Files…", "シェルフのファイルを AirDrop…"),
        MenuQuit => ("Quit TachyonNotch", "TachyonNotch を終了"),

        // Bottom keyboard shortcut hint bar
        HintMedia => (
            "Tab / ⇧Tab Tabs  ·  Space Play/Pause  ·  Esc Close",
            "Tab / ⇧Tab タブ  ·  Space 再生/一時停止  ·  Esc 閉じる"
        ),
        HintTimer => (
            "Tab / ⇧Tab Tabs  ·  ⌃Tab / ⌥Tab Sub  ·  Space Start  ·  R Reset",
            "Tab / ⇧Tab タブ  ·  ⌃Tab / ⌥Tab 切替  ·  Space 開始  ·  R リセット"
        ),
        HintPomodoro => (
            "Tab / ⇧Tab Tabs  ·  ⌃Tab / ⌥Tab Sub  ·  Space Start  ·  S Skip  ·  R Reset",
            "Tab / ⇧Tab タブ  ·  ⌃Tab / ⌥Tab 切替  ·  Space 開始  ·  S スキップ  ·  R リセット"
        ),
        HintAwake => (
            "Tab / ⇧Tab Tabs  ·  ⌃Tab / ⌥Tab Sub  ·  Space Toggle  ·  Esc Close",
            "Tab / ⇧Tab タブ  ·  ⌃Tab / ⌥Tab 切替  ·  Space 切替  ·  Esc 閉じる"
        ),
        HintShelf => (
            "Tab / ⇧Tab Tabs  ·  Esc Close",
            "Tab / ⇧Tab タブ  ·  Esc 閉じる"
        ),

        // Completion notifications
        NotifTimerFinishedTitle => ("Timer Finished", "タイマー終了"),
        NotifTimerFinishedBody => (
            "Your countdown timer has finished.",
            "設定したタイマーが終了しました。"
        ),
        NotifBreakNextFocusSubtitle => ("Next Focus Ready", "次の作業を始められます"),
        NotifLowBatteryTitle => ("Keep Awake Paused", "スリープ防止を一時停止しました"),
        NotifAwakeEndedTitle => ("Keep Awake Ended", "スリープ防止が終了しました"),
        NotifAwakeEndedSubtitle => ("TachyonNotch", "TachyonNotch"),
        NotifAwakeEndedBody => (
            "Keep Awake was turned off because the scheduled duration elapsed.",
            "設定時間が経過したため、スリープ防止を解除しました。"
        ),
    }
}

pub fn format_timer_finished_event(mins: u32, lang: ResolvedLang) -> TimerCompletionEvent {
    let subtitle = match lang {
        ResolvedLang::En => format!("{mins}m Countdown"),
        ResolvedLang::Ja => format!("{mins} 分タイマー"),
    };
    TimerCompletionEvent {
        title: NotchMsg::NotifTimerFinishedTitle.text(lang).to_string(),
        subtitle,
        body: NotchMsg::NotifTimerFinishedBody.text(lang).to_string(),
    }
}

pub fn format_pomodoro_complete_event(
    completed_count: u32,
    next_phase: PomodoroPhase,
    break_mins: u32,
    lang: ResolvedLang,
) -> TimerCompletionEvent {
    let (title, body) = match lang {
        ResolvedLang::En => (
            format!("Pomodoro #{completed_count} Complete"),
            format!("Focus session complete! Ready to start your {break_mins}m break."),
        ),
        ResolvedLang::Ja => (
            format!("ポモドーロ #{completed_count} 完了"),
            format!("作業セッションが完了しました。{break_mins} 分の休憩を始められます。"),
        ),
    };
    TimerCompletionEvent {
        title,
        subtitle: next_phase.label_for(lang).to_string(),
        body,
    }
}

pub fn format_break_finished_event(
    finished_phase: PomodoroPhase,
    focus_mins: u32,
    lang: ResolvedLang,
) -> TimerCompletionEvent {
    let finished_label = finished_phase.label_for(lang);
    let (title, body) = match lang {
        ResolvedLang::En => (
            format!("{finished_label} Finished"),
            format!("Break finished. Ready to start your next Focus ({focus_mins}m)."),
        ),
        ResolvedLang::Ja => (
            format!("{finished_label} 終了"),
            format!("休憩が終わりました。次の作業セッション（{focus_mins} 分）を始められます。"),
        ),
    };
    TimerCompletionEvent {
        title,
        subtitle: NotchMsg::NotifBreakNextFocusSubtitle.text(lang).to_string(),
        body,
    }
}

pub fn format_low_battery_paused_event(pct: u32, lang: ResolvedLang) -> TimerCompletionEvent {
    let (subtitle, body) = match lang {
        ResolvedLang::En => (
            format!("Battery at {pct}%"),
            format!(
                "Keep Awake was automatically paused because battery dropped to {pct}% or below."
            ),
        ),
        ResolvedLang::Ja => (
            format!("バッテリー残量 {pct}%"),
            format!("バッテリー残量が {pct}% 以下になったため、スリープ防止を自動で停止しました。"),
        ),
    };
    TimerCompletionEvent {
        title: NotchMsg::NotifLowBatteryTitle.text(lang).to_string(),
        subtitle,
        body,
    }
}

pub fn format_low_battery_badge(pct: u32, lang: ResolvedLang) -> String {
    match lang {
        ResolvedLang::En => format!("Battery {pct}%"),
        ResolvedLang::Ja => format!("残量 {pct}%"),
    }
}

pub fn format_awake_ended_event(lang: ResolvedLang) -> TimerCompletionEvent {
    TimerCompletionEvent {
        title: NotchMsg::NotifAwakeEndedTitle.text(lang).to_string(),
        subtitle: NotchMsg::NotifAwakeEndedSubtitle.text(lang).to_string(),
        body: NotchMsg::NotifAwakeEndedBody.text(lang).to_string(),
    }
}

pub fn format_header_tab_all(count: usize, lang: ResolvedLang) -> String {
    match lang {
        ResolvedLang::En => format!("‹ All ({count})"),
        ResolvedLang::Ja => format!("‹ 全{count}件"),
    }
}

pub fn format_header_tab_paused(count: usize, lang: ResolvedLang) -> String {
    match lang {
        ResolvedLang::En => format!("Paused ({count})"),
        ResolvedLang::Ja => format!("停止中 ({count})"),
    }
}

pub fn format_header_tab_media_count(count: usize, lang: ResolvedLang) -> String {
    match lang {
        ResolvedLang::En => format!("Media ({count})"),
        ResolvedLang::Ja => format!("再生 ({count})"),
    }
}

pub fn format_header_tab_shelf(count: usize, lang: ResolvedLang) -> String {
    match (lang, count) {
        (ResolvedLang::En, c) if c > 0 => format!("{} ({c})", NotchMsg::TabShelf.text(lang)),
        (ResolvedLang::Ja, c) if c > 0 => format!("保管 ({c})"),
        _ => NotchMsg::TabShelf.text(lang).to_string(),
    }
}

pub fn format_list_paused_subtitle(app_name: &str, lang: ResolvedLang) -> String {
    format!("{} · {app_name}", NotchMsg::StatusPaused.text(lang))
}

pub fn format_trigger_apps_count(count: usize, lang: ResolvedLang) -> String {
    match lang {
        ResolvedLang::En => format!("Apps ({count})"),
        ResolvedLang::Ja => format!("アプリ連動 ({count})"),
    }
}

pub fn format_awake_header_on_tooltip(
    dur_desc: &str,
    summary: &str,
    lang: ResolvedLang,
) -> String {
    match lang {
        ResolvedLang::En => format!("Keep Awake ON ({dur_desc}) · {summary} — Click to toggle"),
        ResolvedLang::Ja => format!("スリープ防止: オン（{dur_desc} · {summary} / クリックで切り替え）"),
    }
}

pub fn format_awake_remaining_desc(countdown: &str, lang: ResolvedLang) -> String {
    match lang {
        ResolvedLang::En => format!("{countdown} left"),
        ResolvedLang::Ja => format!("残り {countdown}"),
    }
}

pub fn format_awake_app_desc(app_name: &str, lang: ResolvedLang) -> String {
    match lang {
        ResolvedLang::En => format!("App: {app_name}"),
        ResolvedLang::Ja => format!("アプリ: {app_name}"),
    }
}

#[cfg(test)]
pub static I18N_TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[cfg(test)]
mod tests {
    use super::*;
    use crate::power::{self, CaffeinateManager, SleepPolicy};
    use crate::timer::{self, FocusTimerEngine};
    use crate::volume::{MAX_VOLUME, VolumePref};

    fn has_japanese_script(s: &str) -> bool {
        s.chars().any(|c| {
            matches!(
                c as u32,
                0x3040..=0x309F | 0x30A0..=0x30FF | 0x4E00..=0x9FFF
            )
        })
    }

    #[test]
    fn notch_msg_covers_en_and_ja_without_mixed_notifications() {
        assert!(!NotchMsg::ALL.is_empty());
        for &msg in NotchMsg::ALL {
            let en = msg.text(ResolvedLang::En);
            let ja = msg.text(ResolvedLang::Ja);
            assert!(!en.trim().is_empty(), "empty EN copy for {msg:?}");
            assert!(!ja.trim().is_empty(), "empty JA copy for {msg:?}");
            assert!(
                !has_japanese_script(en),
                "EN string must not contain Japanese script for {msg:?}: {en}"
            );
            assert!(
                !en.contains("FeatherNotch") && !ja.contains("FeatherNotch"),
                "legacy brand name leaked into {msg:?}"
            );
        }

        // Verify all 5 notification events produce clean pure EN and clean JA without mixed copy.
        let en_events = [
            format_timer_finished_event(15, ResolvedLang::En),
            format_pomodoro_complete_event(1, PomodoroPhase::ShortBreak, 5, ResolvedLang::En),
            format_break_finished_event(PomodoroPhase::ShortBreak, 25, ResolvedLang::En),
            format_low_battery_paused_event(20, ResolvedLang::En),
            format_awake_ended_event(ResolvedLang::En),
        ];
        for ev in &en_events {
            assert!(!has_japanese_script(&ev.title), "mixed EN title: {}", ev.title);
            assert!(
                !has_japanese_script(&ev.subtitle),
                "mixed EN subtitle: {}",
                ev.subtitle
            );
            assert!(!has_japanese_script(&ev.body), "mixed EN body: {}", ev.body);
        }

        let ja_events = [
            format_timer_finished_event(15, ResolvedLang::Ja),
            format_pomodoro_complete_event(1, PomodoroPhase::ShortBreak, 5, ResolvedLang::Ja),
            format_break_finished_event(PomodoroPhase::ShortBreak, 25, ResolvedLang::Ja),
            format_low_battery_paused_event(20, ResolvedLang::Ja),
            format_awake_ended_event(ResolvedLang::Ja),
        ];
        for ev in &ja_events {
            assert!(has_japanese_script(&ev.title), "missing JA title: {}", ev.title);
            assert!(has_japanese_script(&ev.body), "missing JA body: {}", ev.body);
        }
    }

    #[test]
    fn notch_guards_have_exact_parity_with_tachyon_policy() {
        // 1. Display sleep guard parity
        for allow in [false, true] {
            assert_eq!(
                power::can_sleep_display_while_awake(allow),
                tachyon_policy::can_trigger_display_sleep(allow)
            );
        }

        // 2. Low-battery awake assertion guard parity
        let pol = SleepPolicy {
            auto_awake_during_pomodoro: true,
            ..SleepPolicy::default()
        };
        let mut mgr = CaffeinateManager::new_for_test(pol);
        assert_eq!(
            mgr.is_effectively_active(),
            tachyon_policy::should_hold_awake_assertions(false, false, false)
        );
        mgr.toggle_manual();
        assert_eq!(
            mgr.is_effectively_active(),
            tachyon_policy::should_hold_awake_assertions(true, false, false)
        );
        let _ = mgr.apply_battery_status(power::BatteryStatus {
            on_battery: true,
            percent: 15,
        });
        assert_eq!(
            mgr.is_effectively_active(),
            tachyon_policy::should_hold_awake_assertions(true, true, true)
        );

        // 3. Compact status priority parity across all 8 boolean combinations
        for pomo_on in [false, true] {
            for timer_on in [false, true] {
                for awake_on in [false, true] {
                    let mut eng = FocusTimerEngine::default();
                    let mut caff = CaffeinateManager::new_for_test(SleepPolicy::default());
                    if pomo_on {
                        eng.toggle_pomodoro_start_pause();
                    }
                    if timer_on {
                        eng.toggle_timer_start_pause();
                    }
                    if awake_on {
                        caff.toggle_manual();
                    }
                    let expected =
                        tachyon_policy::resolve_compact_priority(pomo_on, timer_on, awake_on);
                    let resolved = timer::resolve_compact_status(&eng, &caff);
                    match expected {
                        tachyon_policy::CompactPriority::Pomodoro => {
                            assert_eq!(resolved.unwrap().icon_symbol, "flame.fill");
                        }
                        tachyon_policy::CompactPriority::Timer => {
                            assert_eq!(resolved.unwrap().icon_symbol, "timer");
                        }
                        tachyon_policy::CompactPriority::Awake => {
                            assert_eq!(resolved.unwrap().icon_symbol, "cup.and.saucer.fill");
                        }
                        tachyon_policy::CompactPriority::None => {
                            assert!(resolved.is_none());
                        }
                    }
                }
            }
        }

        // 4. Volume scalar clamping & mute effective gain parity (including NaN / Inf / negatives)
        for raw in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY, -0.5, 0.0, 0.75, 1.5, 3.0] {
            for muted in [false, true] {
                let pref = VolumePref::clamped(raw, muted);
                let expected_scalar = tachyon_policy::clamp_volume_scalar(raw as f64, MAX_VOLUME);
                assert_eq!(pref.volume, expected_scalar as f32);
                assert_eq!(
                    pref.effective_gain(),
                    tachyon_policy::effective_volume_gain(pref.volume as f64, muted)
                );
            }
        }
    }
}
