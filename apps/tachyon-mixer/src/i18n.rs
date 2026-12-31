use tachyon_i18n::{ResolvedLang, current_lang, define_messages};

define_messages! {
    /// Bilingual (`EN` / `JA`) UI copy for TachyonMixer.
    pub enum MixerMsg {
        SoundOutput => ("Sound Output", "サウンド出力"),
        DefaultOutput => ("Default Output", "デフォルト出力"),
        NoOutputDevice => ("No Output Device", "出力デバイスなし"),
        OptionsTooltip => ("Options", "オプション"),

        MasterVolume => ("Master Volume", "マスター音量"),
        MasterVolumeFixed => ("Master Volume (Fixed Output)", "マスター音量（固定出力）"),
        Fixed => ("Fixed", "固定"),
        Muted => ("Muted", "ミュート"),
        MuteSystemTooltip => ("Mute / Unmute System Output", "システム出力のミュートを切り替え"),
        MasterSliderTooltip => (
            "Adjust system Master Volume (0–100%). Drag or scroll.",
            "システム全体のマスター音量（0〜100%）をドラッグやスクロールで調整します。"
        ),

        Apps => ("Apps", "アプリ"),
        OtherApps => ("Other Apps", "その他のアプリ"),
        NoActiveAudio => ("No active audio", "再生中のオーディオなし"),
        NoAudioAppsDetected => (
            "No audio apps detected\nPlay audio in any app to control its volume",
            "オーディオアプリが見つかりません\n任意のアプリで音声を再生すると音量を調整できます"
        ),
        Recent => ("Recent", "最近"),
        PlayedRecentlyTooltip => ("Played audio recently", "最近音声を再生しました"),
        MuteToggleTooltip => ("Mute / Unmute", "ミュート / 解除"),
        ToggleMuteAccessibility => ("Toggle Mute", "ミュートを切り替え"),
        AppSliderTooltip => (
            "Drag or scroll to adjust (0–150%). Double-click for 100%.",
            "ドラッグやスクロールで音量を調整します（0〜150%）。ダブルクリックで 100% に戻ります。"
        ),

        Permissions => ("Permissions", "権限"),
        PermBanner => (
            "⚠ System Audio Permission — Open Settings →",
            "⚠ システムオーディオ録音の権限 — システム設定を開く →"
        ),
        PermMenuSilenced => (
            "⚠ System Audio Recording — Open Settings…",
            "⚠ システムオーディオ録音 — システム設定を開く…"
        ),
        PermMenuActive => (
            "✓ System Audio Recording — Active (Open Settings…)",
            "✓ システムオーディオ録音 — 有効（システム設定を開く…）"
        ),
        PermMenuIdle => (
            "→ System Audio Recording (Per-App Tap) — Open Settings…",
            "→ システムオーディオ録音（アプリ別音量）— システム設定を開く…"
        ),
        FooterPermRequired => ("Audio permission required", "システムオーディオ録音の権限が必要です"),

        FooterIdle => ("Idle · 0% overhead", "待機中 · 負荷 0%"),
        Reset => ("Reset", "リセット"),
        ResetAllMenu => ("Reset All Apps to 100%", "すべてのアプリを 100% にリセット"),
        ResetAllTooltip => ("Reset all apps to 100%", "すべてのアプリの音量を 100% にリセットします。"),

        Language => ("Language", "言語"),
        LanguageSystem => ("System", "システム"),
        LanguageEn => ("English", "English"),
        LanguageJa => ("日本語", "日本語"),

        Quit => ("Quit TachyonMixer", "TachyonMixer を終了"),
        StatusTooltipIdle => (
            "TachyonMixer · Idle (0% overhead)",
            "TachyonMixer · 待機中（負荷 0%）"
        ),
    }
}

pub fn footer_apps_adjusted(count: usize) -> String {
    footer_apps_adjusted_for(current_lang(), count)
}

pub fn footer_apps_adjusted_for(lang: ResolvedLang, count: usize) -> String {
    match lang {
        ResolvedLang::En => {
            if count == 1 {
                "1 app adjusted".to_string()
            } else {
                format!("{count} apps adjusted")
            }
        }
        ResolvedLang::Ja => format!("{count} アプリ調整中"),
    }
}

pub fn status_tooltip_active(count: usize) -> String {
    status_tooltip_active_for(current_lang(), count)
}

pub fn status_tooltip_active_for(lang: ResolvedLang, count: usize) -> String {
    match lang {
        ResolvedLang::En => {
            if count == 1 {
                "TachyonMixer · 1 app adjusted".to_string()
            } else {
                format!("TachyonMixer · {count} apps adjusted")
            }
        }
        ResolvedLang::Ja => format!("TachyonMixer · {count} アプリ調整中"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{AppVolumePref, MAX_VOLUME};
    use crate::dsp::GainState;

    #[test]
    fn mixer_msg_en_ja_coverage_and_policy_gain_clamping_parity() {
        assert!(!MixerMsg::ALL.is_empty());
        for &msg in MixerMsg::ALL {
            let en = msg.text(ResolvedLang::En);
            let ja = msg.text(ResolvedLang::Ja);
            assert!(!en.trim().is_empty(), "{msg:?} EN text must be non-empty");
            assert!(!ja.trim().is_empty(), "{msg:?} JA text must be non-empty");
            assert!(
                !en.contains("FeatherMixer") && !ja.contains("FeatherMixer"),
                "{msg:?} must use TachyonMixer branding"
            );
        }

        // Key popover headers and menu items
        assert_eq!(MixerMsg::MasterVolume.text(ResolvedLang::En), "Master Volume");
        assert_eq!(MixerMsg::MasterVolume.text(ResolvedLang::Ja), "マスター音量");
        assert_eq!(MixerMsg::Apps.text(ResolvedLang::En), "Apps");
        assert_eq!(MixerMsg::Apps.text(ResolvedLang::Ja), "アプリ");
        assert_eq!(MixerMsg::NoActiveAudio.text(ResolvedLang::En), "No active audio");
        assert_eq!(
            MixerMsg::NoActiveAudio.text(ResolvedLang::Ja),
            "再生中のオーディオなし"
        );
        assert_eq!(MixerMsg::Permissions.text(ResolvedLang::En), "Permissions");
        assert_eq!(MixerMsg::Permissions.text(ResolvedLang::Ja), "権限");
        assert_eq!(MixerMsg::Language.text(ResolvedLang::En), "Language");
        assert_eq!(MixerMsg::Language.text(ResolvedLang::Ja), "言語");
        assert_eq!(MixerMsg::Quit.text(ResolvedLang::En), "Quit TachyonMixer");
        assert_eq!(MixerMsg::Quit.text(ResolvedLang::Ja), "TachyonMixer を終了");

        assert_eq!(footer_apps_adjusted_for(ResolvedLang::En, 1), "1 app adjusted");
        assert_eq!(footer_apps_adjusted_for(ResolvedLang::En, 3), "3 apps adjusted");
        assert_eq!(footer_apps_adjusted_for(ResolvedLang::Ja, 2), "2 アプリ調整中");
        assert_eq!(
            status_tooltip_active_for(ResolvedLang::En, 1),
            "TachyonMixer · 1 app adjusted"
        );
        assert_eq!(
            status_tooltip_active_for(ResolvedLang::Ja, 2),
            "TachyonMixer · 2 アプリ調整中"
        );

        // Verify parity between tachyon_policy and AppVolumePref / GainState
        let max_gain = MAX_VOLUME as f64;
        let samples = [
            (-0.5_f32, false),
            (0.0, false),
            (0.75, false),
            (1.0, false),
            (1.5, false),
            (2.4, false),
            (f32::NAN, false),
            (f32::INFINITY, false),
            (f32::NEG_INFINITY, false),
            (0.8, true),
            (1.5, true),
            (f32::NAN, true),
        ];
        for (raw, muted) in samples {
            let expected_clamped = tachyon_policy::clamp_volume_scalar(raw as f64, max_gain) as f32;
            let expected_effective =
                tachyon_policy::effective_volume_gain(expected_clamped as f64, muted) as f32;

            let pref = AppVolumePref::clamped(raw, muted);
            assert_eq!(pref.volume, expected_clamped, "pref clamp mismatch for {raw}");
            assert_eq!(
                pref.effective_gain(),
                expected_effective,
                "pref effective mismatch for ({raw}, {muted})"
            );

            let state = GainState::new(raw, muted);
            assert_eq!(
                state.effective_target(),
                expected_effective,
                "GainState::new mismatch for ({raw}, {muted})"
            );
            state.set(raw, muted);
            assert_eq!(
                state.effective_target(),
                expected_effective,
                "GainState::set mismatch for ({raw}, {muted})"
            );
        }
    }
}
