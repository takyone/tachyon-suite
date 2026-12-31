use tachyon_i18n::define_messages;

define_messages! {
    /// Bilingual (`EN` / `JA`) UI copy for TachyonBar.
    pub enum BarMsg {
        // Status bar tooltip
        StatusTooltip => (
            "TachyonBar: Click to toggle floating bar (Right-click for menu)",
            "TachyonBar: クリックでフローティングバーを表示・非表示（右クリックでメニュー）"
        ),

        // Context menu items
        MenuSelectApps => ("Select Apps to Hide…", "隠すアプリを選択…"),
        MenuHideAll => ("Hide All Menu Bar Apps", "メニューバーのアプリをすべて隠す"),
        MenuShowAll => ("Show All Hidden Apps", "非表示のアプリをすべて表示"),
        MenuAutoHideNew => (
            "Auto-Hide New Menu Bar Apps",
            "新しいメニューバーアプリを自動で隠す"
        ),
        MenuAutoClose => ("Auto-Close Bar", "バーを自動で閉じる"),
        AutoCloseOff => ("Off", "オフ"),
        AutoClose5s => ("After 5 seconds", "5秒後"),
        AutoClose10s => ("After 10 seconds", "10秒後"),
        AutoClose30s => ("After 30 seconds", "30秒後"),
        PermPlistGranted => (
            "✓ Menu Bar App List (controlcenter.plist) — Granted",
            "✓ メニューバーアプリ一覧（controlcenter.plist）— 許可済み"
        ),
        PermPlistNeeded => (
            "⚠ 1. Menu Bar App List — Select plist…",
            "⚠ 1. メニューバーアプリ一覧 — plist を選択…"
        ),
        PermAxGranted => (
            "✓ Accessibility (Drag / Hidden Click) — Granted",
            "✓ アクセシビリティ（ドラッグ / 非表示クリック）— 許可済み"
        ),
        PermAxNeeded => (
            "⚠ 2. Accessibility — Open Settings…",
            "⚠ 2. アクセシビリティ — システム設定を開く…"
        ),
        DragHint => (
            "⌘/⌥+drag down to hide • Drag up to show",
            "⌘/⌥+下にドラッグで隠す · 上にドラッグで戻す"
        ),
        QuitApp => ("Quit TachyonBar", "TachyonBar を終了"),

        // Floating bar & setup banners
        BannerGrantPlist => (
            "1. Grant Menu Bar App List Access (select plist)  →",
            "1. メニューバーアプリ一覧へのアクセスを許可（plist を選択） →"
        ),
        BannerGrantAx => (
            "2. Grant Accessibility (for ⌘/⌥+drag from menu bar)  →",
            "2. アクセシビリティを許可（⌘/⌥+ドラッグに必要） →"
        ),
        EmptyBarReady => (
            "⌘/⌥+drag here, or click ⚙ → Hide All / Select",
            "ここに ⌘/⌥+ドラッグ、または ⚙ から一括選択"
        ),
        EmptyBarSetup => (
            "Complete setup below to hide icons natively",
            "下のセットアップを完了するとアイコンを隠せます"
        ),
        GearA11yLabel => ("Settings & Bulk Actions", "設定と一括操作"),
        GearTooltip => ("Hide All / Select Apps / Settings", "すべて隠す / アプリ選択 / 設定"),
        TileTooltipAction => (
            "Click to open • Drag up to menu bar to show",
            "クリックで開く · メニューバーへ上にドラッグで戻す"
        ),

        // Bulk app picker
        BulkPickerHeader => ("Click apps to hide in bar", "バーに隠すアプリを選択"),
        BulkHideAll => ("Hide All", "すべて隠す"),
        BulkShowAll => ("Show All", "すべて表示"),
        BulkApply => ("Apply", "適用"),
        BulkEmpty => (
            "No third-party menu bar apps found.",
            "対象のメニューバーアプリが見つかりません。"
        ),

        // macOS Open Panel permission prompt
        OpenPanelTitle => (
            "Grant Access to macOS Menu Bar App List",
            "macOS メニューバーアプリ一覧へのアクセスを許可"
        ),
        OpenPanelMessage => (
            "Select “group.com.apple.controlcenter.plist” to let TachyonBar hide apps natively (the same switch as System Settings > Menu Bar).",
            "TachyonBar でメニューバーのアイコンを隠せるようにするため、“group.com.apple.controlcenter.plist” を選択してください（システム設定 > メニューバーと同じ設定項目です）。"
        ),
        OpenPanelPrompt => ("Grant Access", "アクセスを許可"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tachyon_core::paths::TachyonApp;
    use tachyon_i18n::{CommonMsg, ResolvedLang};

    #[test]
    fn bar_msg_has_complete_en_and_ja_coverage_with_tachyon_branding() {
        assert!(!BarMsg::ALL.is_empty());
        let legacy_name = TachyonApp::Bar.legacy_display_name().to_ascii_lowercase();

        for &msg in BarMsg::ALL {
            let en = msg.text(ResolvedLang::En);
            let ja = msg.text(ResolvedLang::Ja);
            assert!(!en.trim().is_empty(), "empty EN copy for {msg:?}");
            assert!(!ja.trim().is_empty(), "empty JA copy for {msg:?}");
            assert_ne!(en, ja, "expected localized JA copy for {msg:?}");
            assert!(
                !en.to_ascii_lowercase().contains(&legacy_name),
                "legacy brand found in EN copy for {msg:?}: {en}"
            );
            assert!(
                !ja.to_ascii_lowercase().contains(&legacy_name),
                "legacy brand found in JA copy for {msg:?}: {ja}"
            );
        }

        assert!(BarMsg::StatusTooltip.text(ResolvedLang::En).contains("TachyonBar"));
        assert!(BarMsg::StatusTooltip.text(ResolvedLang::Ja).contains("TachyonBar"));
        assert_eq!(BarMsg::QuitApp.text(ResolvedLang::En), "Quit TachyonBar");
        assert_eq!(BarMsg::QuitApp.text(ResolvedLang::Ja), "TachyonBar を終了");
        assert!(BarMsg::OpenPanelMessage.text(ResolvedLang::En).contains("TachyonBar"));
        assert!(BarMsg::OpenPanelMessage.text(ResolvedLang::Ja).contains("TachyonBar"));

        assert_eq!(CommonMsg::Language.text(ResolvedLang::En), "Language");
        assert_eq!(CommonMsg::Language.text(ResolvedLang::Ja), "言語");
    }
}
