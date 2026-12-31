use tachyon_i18n::{ResolvedLang, define_messages};

use crate::timer::{PomodoroPhase, TimerCompletionEvent};

define_messages! {
    /// Bilingual (`EN` / `JA`) UI copy for `TachyonNotch`.
    pub enum NotchMsg {
        // Top-level header tabs & header controls
        TabMedia => ("Media", "メディア"),
        TabFocus => ("Focus", "集中"),
        TabFocusTooltip => ("Timer, Pomodoro & Awake", "タイマー・ポモドーロ・スリープ防止"),
        TabShelf => ("Shelf", "トレイ"),
        TabBack => ("‹ Back", "‹ 戻る"),
        HeaderKeepAwakeToggle => ("Toggle Keep Awake (Caffeinate)", "スリープ防止を切替"),
        HeaderKeepAwakeOffTooltip => (
            "Keep Awake OFF (Caffeinate) — Click to toggle",
            "スリープ防止 OFF — クリックで切替"
        ),
        HeaderPinTooltip => ("Keep notch expanded", "ノッチを開いたまま固定"),
        HeaderOptionsDesc => ("Options", "オプション"),

        // Media tab (detail & multi-source list)
        NothingPlaying => ("Nothing Playing", "再生中のメディアはありません"),
        NothingPlayingSubtitle => (
            "Play in Music, Spotify, or Safari • Drop files anytime",
            "Music・Spotify・Safari で再生 • ファイルのドロップも可"
        ),
        ArtworkFocusTooltip => ("Click to bring app to front", "クリックでアプリを前面に表示"),
        RemovePausedTrack => ("Remove paused track", "一時停止中のトラックを削除"),
        RemovePausedApp => ("Remove paused app from list", "一時停止中のアプリをリストから削除"),
        EnableAxDetailHint => (
            "Enable Song Title & Cover Art (Accessibility)  →",
            "曲名とアートワークを有効化（アクセシビリティ） →"
        ),
        EnableAxListBanner => (
            "Grant Accessibility for YT Music Art & Per-App Pause  →",
            "YT Music アート・個別一時停止のためアクセシビリティを許可 →"
        ),
        TransportPrev => ("Previous", "前へ"),
        TransportPlayPause => ("Play / Pause", "再生 / 一時停止"),
        TransportNext => ("Next", "次へ"),
        VolumeMuteTooltip => ("Mute / Unmute", "ミュート切替"),
        VolumeMuteAppTooltip => ("Mute / Unmute app", "アプリのミュート切替"),
        VolumeDetailSliderTooltip => (
            "App volume (0–150%). Double-click for 100%.",
            "アプリ音量 (0–150%)・ダブルクリックで 100%"
        ),
        VolumeListSliderTooltip => (
            "Drag or scroll (0–150%). Double-click for 100%.",
            "ドラッグ／スクロールで調整 (0–150%)・ダブルクリックで 100%"
        ),
        VolumeMutedShort => ("Mute", "消音"),

        // Shelf & AirDrop tab
        ShelfEmptyPrompt => (
            "Drop files here to hold on Shelf\nDrag out anytime into any app",
            "ここにファイルをドロップして一時保管\nいつでも他アプリへドラッグできます"
        ),
        AirDropTitle => ("AirDrop", "AirDrop"),
        AirDropTooltip => (
            "Drop files here to AirDrop immediately, or click to AirDrop Shelf items",
            "ここにドロップしてすぐ AirDrop、またはクリックして保管ファイルを送信"
        ),
        ShelfTileTooltipHint => (
            "Drag out to drop anywhere • Click to reveal • Right-click to remove",
            "ドラッグして他アプリへ渡す • クリックで Finder 表示 • 右クリックで削除"
        ),

        // Focus tab (Timer / Pomodoro / Awake)
        SubTabTimer => ("Timer", "タイマー"),
        SubTabPomodoro => ("Pomodoro", "ポモドーロ"),
        SubTabAwake => ("Awake", "起動維持"),
        StatusRunning => ("Running", "実行中"),
        StatusPaused => ("Paused", "一時停止"),
        BtnStart => ("Start", "開始"),
        BtnPause => ("Pause", "一時停止"),
        BtnResume => ("Resume", "再開"),
        BtnStartBreak => ("Start Break", "休憩を開始"),
        BtnReset => ("Reset", "リセット"),
        BtnSkip => ("Skip", "スキップ"),
        BtnAutoAwake => ("Auto Awake", "集中中は維持"),
        AutoAwakeTooltip => (
            "Automatically keep Mac awake during Pomodoro Focus",
            "ポモドーロ集中中は自動でスリープを防止"
        ),
        PhaseFocus => ("Focus", "集中"),
        PhaseShortBreak => ("Short Break", "小休憩"),
        PhaseLongBreak => ("Long Break", "長休憩"),

        // Awake sub-pane & sleep policies
        AwakeOff => ("Awake Off", "スリープ防止 OFF"),
        AwakeActivePrefix => ("Awake", "起動維持"),
        AwakeFocusSource => ("Awake · Focus", "起動維持 · 集中"),
        BtnScreenOff => (" Screen Off", " 画面オフ"),
        ScreenOffEnabledTooltip => (
            "Keep Mac awake and turn off screen after hands settle",
            "Mac を起動したまま、操作が止まった後に画面をオフにします"
        ),
        ScreenOffDisabledTooltip => (
            "Enable 'Allow Display Sleep' first to turn off screen while awake",
            "先に「画面スリープ許可」を有効にしてください"
        ),
        OptAllowDisplaySleep => ("Allow Display Sleep", "画面スリープ許可"),
        OptAllowDisplaySleepTooltip => (
            "Allow display to dim/sleep while system stays awake",
            "システムを起動したまま画面の暗転・スリープを許可"
        ),
        OptLidClosedAc => ("Lid Closed (AC)", "閉蓋時も維持 (AC)"),
        OptLidClosedAcTooltip => (
            "Prevent sleep when lid is closed on AC power (IOKit, auto-released on quit)",
            "AC 電源接続時に画面を閉じてもスリープを防止（終了時に自動解除）"
        ),
        OptLowBattery => ("Stop < 20%", "20%以下で停止"),
        OptLowBatteryTooltip => (
            "Auto-stop Keep Awake on battery at or below 20%",
            "バッテリー駆動時に残量 20% 以下でスリープ防止を自動停止"
        ),
        OptDiskAwake => ("Disk Awake", "ディスク維持"),
        OptDiskAwakeTooltip => ("Prevent disk idle sleep", "ディスクのアイドルスリープを防止"),
        OptOnFocus => ("On Focus", "集中中は維持"),
        OptOnFocusTooltip => (
            "Automatically stay awake during Pomodoro Focus",
            "ポモドーロ集中セッション中は自動でスリープを防止"
        ),
        OptAppTrigger => ("App Trigger", "アプリ連動"),
        OptAppTriggerTooltip => (
            "Auto-enable Keep Awake while chosen apps are running (zero polling)",
            "選択したアプリの起動中は自動でスリープを防止（ポーリング不要）"
        ),
        PolicyDisplaySleep => ("Display Sleep", "画面スリープ可"),
        PolicyDisplayOn => ("Display On", "画面オン維持"),
        PolicyLidAcSuffix => ("Lid AC", "閉蓋AC"),
        TriggerMenuHeader => ("Keep Awake While Running", "起動中はスリープを防止"),
        TriggerMenuClear => ("Clear App Triggers", "アプリ連動をすべて解除"),

        // Options (`...`) context menu
        MenuAccessibilityGranted => (
            "✓ Accessibility (Web App Art / Miniplayer) — Granted",
            "✓ アクセシビリティ（Web アプリ・ミニプレーヤー）— 許可済み"
        ),
        MenuAccessibilityNeeded => (
            "⚠ Accessibility (Web App Art / Miniplayer) — Open Settings…",
            "⚠ アクセシビリティ（Web アプリ・ミニプレーヤー）— 設定を開く…"
        ),
        MenuAutomation => (
            "→ Automation (Music / Spotify / Browsers) — Open Settings…",
            "→ オートメーション（Music / Spotify / ブラウザ）— 設定を開く…"
        ),
        MenuNotifications => (
            "→ Notifications (Timer / Pomodoro Alerts) — Open Settings…",
            "→ 通知（タイマー・ポモドーロ）— 設定を開く…"
        ),
        MenuKeepAwakeTurnOff => (
            "✓ Keep Awake (Caffeinate) — Turn Off",
            "✓ スリープ防止 — オフにする"
        ),
        MenuKeepAwakeTurnOn => (
            "Keep Awake (Caffeinate) — Turn On",
            "スリープ防止 — オンにする"
        ),
        MenuSleepAwakeOptions => ("Sleep & Awake Options…", "スリープ・起動維持オプション…"),
        MenuScreenOffEnabled => (
            "Turn Off Screen Now (Keep Awake)",
            "今すぐ画面をオフ（起動維持）"
        ),
        MenuScreenOffDisabled => (
            "Turn Off Screen Now (Enable Allow Display Sleep first)",
            "今すぐ画面をオフ（先に画面スリープ許可を有効化）"
        ),
        MenuTimerPomodoro => ("Timer / Pomodoro…", "タイマー / ポモドーロ…"),
        MenuClearShelf => ("Clear Shelf", "トレイを空にする"),
        MenuAirDropShelf => ("AirDrop Shelf Files…", "トレイのファイルを AirDrop…"),
        MenuQuit => ("Quit TachyonNotch", "TachyonNotch を終了"),

        // Bottom keyboard shortcut hint bar
        HintMedia => (
            "Tab / ⇧Tab Tabs  ·  Space Play/Pause  ·  Esc Close",
            "Tab / ⇧Tab タブ  ·  Space 再生/停止  ·  Esc 閉じる"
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
            "設定したタイマーが完了しました。"
        ),
        NotifBreakNextFocusSubtitle => ("Next Focus Ready", "次の集中を開始できます"),
        NotifLowBatteryTitle => ("Keep Awake Paused", "スリープ防止を一時停止"),
        NotifAwakeEndedTitle => ("Keep Awake Ended", "スリープ防止が終了しました"),
        NotifAwakeEndedSubtitle => ("TachyonNotch", "TachyonNotch"),
        NotifAwakeEndedBody => (
            "Keep Awake was turned off because the scheduled duration elapsed.",
            "設定時間が経過したためスリープ防止を解除しました。"
        ),
    }
}

pub fn format_timer_finished_event(mins: u32, lang: ResolvedLang) -> TimerCompletionEvent {
    let subtitle = match lang {
        ResolvedLang::En => format!("{mins}m Countdown"),
        ResolvedLang::Ja => format!("{mins}分カウントダウン"),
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
            format!("集中セッション完了！ {break_mins}分の休憩を始められます。"),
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
            format!("休憩終了。次の集中セッション（{focus_mins}分）を始めましょう。"),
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
            format!("バッテリー残量が {pct}% 以下のためスリープ防止を自動解除しました。"),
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
        ResolvedLang::Ja => format!("停止 ({count})"),
    }
}

pub fn format_header_tab_media_count(count: usize, lang: ResolvedLang) -> String {
    match lang {
        ResolvedLang::En => format!("Media ({count})"),
        ResolvedLang::Ja => format!("再生 ({count})"),
    }
}

pub fn format_header_tab_shelf(count: usize, lang: ResolvedLang) -> String {
    if count > 0 {
        format!("{} ({count})", NotchMsg::TabShelf.text(lang))
    } else {
        NotchMsg::TabShelf.text(lang).to_string()
    }
}

pub fn format_list_paused_subtitle(app_name: &str, lang: ResolvedLang) -> String {
    format!("{} · {app_name}", NotchMsg::StatusPaused.text(lang))
}

pub fn format_trigger_apps_count(count: usize, lang: ResolvedLang) -> String {
    match lang {
        ResolvedLang::En => format!("Apps ({count})"),
        ResolvedLang::Ja => format!("連動 ({count})"),
    }
}

pub fn format_awake_header_on_tooltip(
    dur_desc: &str,
    summary: &str,
    lang: ResolvedLang,
) -> String {
    match lang {
        ResolvedLang::En => format!("Keep Awake ON ({dur_desc}) · {summary} — Click to toggle"),
        ResolvedLang::Ja => format!("スリープ防止 ON ({dur_desc}) · {summary} — クリックで切替"),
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
