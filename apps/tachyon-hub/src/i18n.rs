//! Bilingual (`EN` / `JA`) localization dictionary for TachyonHub.
//!
//! Powered by `tachyon-i18n` with compile-time verification that every UI string
//! provides crisp English and Japanese copy.

tachyon_i18n::define_messages! {
    pub enum HubMsg {
        // ====================================================================
        // Launcher Footer & Permissions Banner
        // ====================================================================
        AccessibilityWarningFooter => (
            "⚠ Accessibility not granted — click Permissions on the right (or search 'permissions')",
            "⚠ アクセシビリティ未許可 · 右の「権限」から設定を開けます（permissions でも検索可）"
        ),
        PermissionsBadgeOk => ("✓ Permissions", "✓ 権限"),

        // ====================================================================
        // Status Bar Menu
        // ====================================================================
        MenuOpenHub => ("Open TachyonHub", "TachyonHub を開く"),
        MenuClipboardDrawer => ("Clipboard & Shots Drawer", "クリップボード & スクリーンショット"),
        MenuShotsVault => ("Shots & Recordings Vault", "スクリーンショット & 録画"),
        MenuAutoDelPrefix => ("Auto-del", "自動削除"),
        MenuProcs => ("System Processes (Procs)", "プロセス管理 (Procs)"),
        MenuDiskExplorer => ("Disk & Storage Explorer", "ディスク容量エクスプローラー"),
        MenuSettings => ("Settings…  (⌘,)", "設定…  (⌘,)"),
        MenuMcpServing => (
            "MCP & Agent Settings…  (● Serving)",
            "MCP & エージェント設定…  (● 稼働中)"
        ),
        MenuMcpStopped => (
            "MCP & Agent Settings…  (○ Stopped)",
            "MCP & エージェント設定…  (○ 停止中)"
        ),
        MenuJobsManager => (
            "Jobs & Services Manager…  (⌘E)",
            "ジョブ & サービス管理…  (⌘E)"
        ),
        MenuGateway => (
            "MCP Gateway (Clients × Services)…",
            "MCP ゲートウェイ（クライアント × サービス）…"
        ),
        MenuInterceptMacOS => (
            "Intercept macOS ⌘⇧5 / ⌘⇧4 / ⌘⇧3 (Opt-in)",
            "macOS ⌘⇧5 / ⌘⇧4 / ⌘⇧3 を取り込む（任意）"
        ),
        MenuQuickCaptureArea => ("Quick Capture Area", "範囲スクリーンショット"),
        MenuScrollingCapture => ("Scrolling Screenshot Capture…", "スクロール撮影…"),
        MenuQuickCaptureFull => ("Quick Capture Full Screen", "全画面スクリーンショット"),
        MenuAnnotateClipboard => ("Annotate Clipboard Image", "クリップボード画像を注釈編集"),
        MenuSnapLeft => ("Snap: Left Half  (⌃⌥←)", "ウィンドウ整列: 左半分  (⌃⌥←)"),
        MenuSnapRight => ("Snap: Right Half  (⌃⌥→)", "ウィンドウ整列: 右半分  (⌃⌥→)"),
        MenuSnapMax => ("Snap: Maximize  (⌃⌥↩)", "ウィンドウ整列: 最大化  (⌃⌥↩)"),
        MenuSnapCenter => ("Snap: Center  (⌃⌥C)", "ウィンドウ整列: 中央  (⌃⌥C)"),
        MenuSnapRestore => ("Snap: Restore  (⌃⌥⌫)", "ウィンドウ整列: 元に戻す  (⌃⌥⌫)"),
        MenuSwitchToOptSpace => (
            "Switch Launcher Shortcut to ⌥Space",
            "ランチャー起動キーを ⌥Space に切り替え"
        ),
        MenuSwitchToCmdSpace => (
            "Switch Launcher Shortcut to ⌘Space",
            "ランチャー起動キーを ⌘Space に切り替え"
        ),
        MenuEditConfig => (
            "Edit Config JSON (Hotkeys / Local Embeddings)…",
            "設定 JSON を開く（ホットキー / ローカル埋め込み）…"
        ),
        MenuResetTabOrder => ("Reset Tab Order to Default", "タブ順を初期状態に戻す"),
        MenuReloadIndex => ("Reload Apps & Jobs", "アプリとジョブを再読み込み"),
        MenuPermAccessibilityGranted => (
            "✓ Accessibility (Snap / Auto-Paste / Scroll) — Granted",
            "✓ アクセシビリティ（整列 / 自動ペースト / スクロール）— 許可済み"
        ),
        MenuPermAccessibilityNeeded => (
            "⚠ Accessibility (Snap / Auto-Paste / Scroll) — Open Settings…",
            "⚠ アクセシビリティ（整列 / 自動ペースト / スクロール）— システム設定を開く…"
        ),
        MenuPermScreenGranted => (
            "✓ Screen Recording (Screenshots / Scroll) — Granted",
            "✓ 画面収録（スクリーンショット / スクロール撮影）— 許可済み"
        ),
        MenuPermScreenNeeded => (
            "⚠ Screen Recording (Screenshots / Scroll) — Open Settings…",
            "⚠ 画面収録（スクリーンショット / スクロール撮影）— システム設定を開く…"
        ),
        MenuPermAutomation => (
            "→ Automation (Browser Tabs) — Open Settings…",
            "→ オートメーション（ブラウザタブ）— システム設定を開く…"
        ),
        MenuQuitHub => ("Quit TachyonHub", "TachyonHub を終了"),

        // ====================================================================
        // Built-in Launcher Command Subtitles
        // ====================================================================
        CmdDiskExplorerSub => (
            "Largest-first folder tree, Spotlight file search, and safe Move to Trash",
            "容量の大きい順のフォルダー一覧・Spotlight ファイル検索・ゴミ箱へ移動"
        ),
        CmdShotsVaultSub => (
            "Browse, edit, OCR, compress MP4, and auto-expire temporary shots & recordings (⇧⌘V → Tab)",
            "一時保存のスクリーンショット・画面収録の一覧、注釈編集、OCR、MP4 圧縮、自動削除を管理 (⇧⌘V → Tab)"
        ),
        CmdToggleMacOSHandoffSub => (
            "Toggle opt-in handoff of macOS ⌘⇧5 / ⌘⇧4 / ⌘⇧3 captures into TachyonHub",
            "macOS 標準の ⌘⇧5 / ⌘⇧4 / ⌘⇧3（スクリーンショット・画面収録）の取り込みを切り替え"
        ),
        CmdScreenshotAreaSub => (
            "Capture a screen region and annotate with arrows, mosaic, blur, and offline OCR (⇧⌘2)",
            "画面の範囲を選んで撮影し、矢印・モザイク・ぼかし・オフライン OCR で注釈編集 (⇧⌘2)"
        ),
        CmdScreenshotScrollSub => (
            "Auto-scroll a selected region and stitch into a tall PNG with sticky-header handling",
            "選択範囲を自動スクロール撮影し、固定ヘッダー対応で縦長 PNG に結合"
        ),
        CmdScreenshotFullSub => (
            "Capture full display into the ephemeral annotation editor (no Desktop clutter)",
            "全画面を撮影して注釈エディターで開く（デスクトップには自動保存しません）"
        ),
        CmdScreenshotClipboardSub => (
            "Open the current clipboard image in the annotation editor for markup, OCR, and copy",
            "クリップボードの画像を注釈エディターで開いて編集・OCR・コピー"
        ),
        CmdTaskManagerSub => (
            "Monitor CPU/memory of running apps & processes and force quit — System Processes (⌃⇧⎋)",
            "起動中のアプリ・プロセスの CPU / メモリ監視と強制終了（Procs）(⌃⇧⎋)"
        ),
        CmdJobsManagerSub => (
            "Create, start, inspect logs, and test local Dev Server, MCP, Cron, and One-shot jobs (⌘E)",
            "ローカル開発サーバー・MCP・Cron・One-shot ジョブの作成、起動、ログ確認、HTTP / MCP テスト (⌘E)"
        ),
        CmdJobsManagerShortSub => (
            "Create, inspect logs, and test local Dev Server, MCP, Cron, and One-shot jobs",
            "開発サーバー・MCP・Cron・One-shot ジョブの作成、ログ確認、HTTP / MCP テスト"
        ),
        CmdGatewaySettingsSub => (
            "Manage per-client MCP allowlists, icons, setup commands, and Gateway ON/OFF (⌘G)",
            "AI クライアント別の MCP 許可設定、アイコン、接続コマンド、ゲートウェイの ON/OFF を管理 (⌘G)"
        ),
        CmdGatewaySettingsShortSub => (
            "Manage per-client MCP access permissions, icons, and setup commands",
            "AI クライアント別の MCP アクセス許可、アイコン、接続コマンドを管理"
        ),
        CmdClipboardDrawerSub => (
            "Open Clipboard history and ephemeral Shots vault",
            "クリップボード履歴と一時スクリーンショットを開く"
        ),
        CmdHubSettingsSub => (
            "Open TachyonHub multi-tab preferences (⌘, or the gear button at top right)",
            "TachyonHub の設定ウィンドウを開く（⌘, または右上の歯車ボタン）"
        ),
        CmdMcpSettingsSub => (
            "Configure MCP serving toggle, 1-click agent connections, privacy filters, and audit log",
            "MCP サーバーの ON/OFF、主要エージェント接続設定、秘匿フィルター、監査ログを開く"
        ),
        CmdOpenProvidersSub => (
            "Reveal ~/.config/tachyon-hub/providers in Finder (external JSON activity providers)",
            "~/.config/tachyon-hub/providers を Finder で開く（外部 JSON プロバイダーの配置先）"
        ),
        CmdReloadIndexSub => (
            "Rescan installed apps, registered jobs, and external activity providers",
            "インストール済みアプリ、登録ジョブ、外部プロバイダーを再読み込み"
        ),
        CmdOpenConfigSub => (
            "Open ~/.config/tachyon-hub/config.json in your default editor",
            "~/.config/tachyon-hub/config.json を既定のエディターで開く"
        ),
        PermAccessibilityGrantedSub => (
            "✓ Granted — ↩ Open Privacy & Security → Accessibility",
            "✓ 許可済み — ↩ プライバシーとセキュリティ → アクセシビリティを開く"
        ),
        PermAccessibilityNeededSub => (
            "⚠ Not Granted — ↩ Open Privacy & Security → Accessibility",
            "⚠ 未許可 — ↩ プライバシーとセキュリティ → アクセシビリティを開く"
        ),
        PermScreenGrantedSub => (
            "✓ Granted — ↩ Open Privacy & Security → Screen & System Audio Recording",
            "✓ 許可済み — ↩ プライバシーとセキュリティ → 画面収録とシステムオーディオ録音を開く"
        ),
        PermScreenNeededSub => (
            "⚠ Not Granted — ↩ Open Privacy & Security → Screen & System Audio Recording",
            "⚠ 未許可 — ↩ プライバシーとセキュリティ → 画面収録とシステムオーディオ録音を開く"
        ),
        PermAutomationSub => (
            "→ Optional — ↩ Open Privacy & Security → Automation",
            "→ 任意 — ↩ プライバシーとセキュリティ → オートメーションを開く"
        ),

        // ====================================================================
        // Window Snap Command Subtitles
        // ====================================================================
        SnapLeftHalfSub => (
            "Snap to left half (press repeatedly to cycle 50% → 67% → 33%)",
            "画面の左半分に配置（繰り返すと 50% → 67% → 33%）"
        ),
        SnapRightHalfSub => (
            "Snap to right half (press repeatedly to cycle 50% → 67% → 33%)",
            "画面の右半分に配置（繰り返すと 50% → 67% → 33%）"
        ),
        SnapMaximizeSub => (
            "Expand to full visible desktop without entering macOS fullscreen",
            "フルスクリーンにせずデスクトップ最大サイズに拡大"
        ),
        SnapTopHalfSub => ("Snap to top half of screen", "画面の上半分に配置"),
        SnapBottomHalfSub => ("Snap to bottom half of screen", "画面の下半分に配置"),
        SnapCenterSub => (
            "Center window at a comfortable readable size",
            "画面中央に見やすいサイズで配置"
        ),
        SnapRestoreSub => (
            "Restore previous window position and size",
            "直前のウィンドウ位置・サイズに戻す"
        ),
        SnapTopLeftSub => ("Snap to top-left quarter", "画面の左上 1/4 に配置"),
        SnapTopRightSub => ("Snap to top-right quarter", "画面の右上 1/4 に配置"),
        SnapBottomLeftSub => ("Snap to bottom-left quarter", "画面の左下 1/4 に配置"),
        SnapBottomRightSub => ("Snap to bottom-right quarter", "画面の右下 1/4 に配置"),
        SnapLeftTwoThirdsSub => ("Snap to left two-thirds", "画面の左 2/3 に配置"),
        SnapRightTwoThirdsSub => ("Snap to right two-thirds", "画面の右 2/3 に配置"),
        SnapLeftThirdSub => ("Snap to left third", "画面の左 1/3 に配置"),
        SnapCenterThirdSub => ("Snap to center third", "画面の中央 1/3 に配置"),
        SnapRightThirdSub => ("Snap to right third", "画面の右 1/3 に配置"),
        SnapNextDisplaySub => ("Move window to next display", "次のディスプレイへ移動"),
        SnapPrevDisplaySub => ("Move window to previous display", "前のディスプレイへ移動"),

        // ====================================================================
        // Settings Window & Tabs
        // ====================================================================
        SettingsWindowTitle => ("TachyonHub Settings", "TachyonHub 設定"),
        SettingsBrandSub => ("Preferences & Agent Hub", "設定 & エージェントハブ"),
        TabGeneral => ("General", "一般"),
        TabMcpAgent => ("MCP & Agent", "MCP & エージェント"),
        TabGateway => ("Clients & Gateway", "クライアント & ゲートウェイ"),
        TabClipboardShots => ("Clipboard & Shots", "クリップボード & スクショ"),
        TabPermissions => ("Permissions", "権限"),
        TabSearchAi => ("Search & AI", "検索 & AI"),

        // General Tab
        LanguageCardTitle => ("Language", "言語"),
        LanguageCardDesc => (
            "Shared across TachyonHub, TachyonNotch, TachyonBar, and TachyonMixer.",
            "TachyonHub・TachyonNotch・TachyonBar・TachyonMixer で共通の表示言語を設定します。"
        ),
        GenShortcutsTitle => (
            "Launcher & Window Shortcuts",
            "ランチャー & ウィンドウ整列のショートカット"
        ),
        GenHotkeyLabel => ("Launcher Activation Hotkey", "ランチャー起動ホットキー"),
        GenWindowHotkeysCheck => (
            "Enable Global Window Snapping Hotkeys (⌃⌥← / → / ↑ / ↓ / ↩ / C)",
            "ウィンドウ整列のグローバルショートカットを有効にする (⌃⌥← / → / ↑ / ↓ / ↩ / C)"
        ),
        GenTabOrderTitle => ("Launcher Top Domain Order", "ランチャー上部ドメイン順"),
        GenTabOrderDesc => (
            "Drag any domain tab left or right inside the Launcher (All · Services · Context · System).",
            "ランチャー内でドメインタブを左右にドラッグして並べ替えできます (All · Services · Context · System)。"
        ),
        GenResetTabOrderBtn => (
            "Reset Domain Order to Default",
            "ドメイン順を初期状態に戻す"
        ),
        GenScriptsConfigTitle => ("Scripts & Configuration", "スクリプト & 設定"),
        GenManageScriptsBtn => ("Manage Scripts…", "スクリプト管理…"),
        GenEditConfigBtn => ("Edit Config JSON", "設定 JSON を開く"),
        GenReloadBtn => ("Reload Apps & Scripts", "アプリとスクリプトを再読み込み"),

        // Permissions Tab
        PermsCardTitle => ("macOS System Permissions", "macOS システム権限"),
        PermsRefreshBtn => ("Refresh Status", "状態を更新"),
        PermsCardDesc => (
            "All permissions are optional — grant only what you use, then click Refresh Status.",
            "すべての権限は任意です。利用する機能だけ許可して「状態を更新」を押してください。"
        ),
        PermsOpenSettingsBtn => ("Open Settings…", "システム設定を開く…"),
        PermsOptional => ("Optional", "任意"),
        PermsGranted => ("✓ Granted", "✓ 許可済み"),
        PermsNotGranted => ("⚠ Not Granted", "⚠ 未許可"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tachyon_i18n::ResolvedLang;

    #[test]
    fn all_hub_messages_have_non_empty_en_and_ja_translations() {
        assert!(!HubMsg::ALL.is_empty());
        for &msg in HubMsg::ALL {
            let en = msg.text(ResolvedLang::En);
            let ja = msg.text(ResolvedLang::Ja);
            assert!(!en.trim().is_empty(), "empty EN copy for {msg:?}");
            assert!(!ja.trim().is_empty(), "empty JA copy for {msg:?}");
        }
        // Verify Accessibility warning footer has distinct clean EN & JA strings
        assert!(
            !HubMsg::AccessibilityWarningFooter
                .text(ResolvedLang::En)
                .contains("未許可")
        );
        assert!(
            HubMsg::AccessibilityWarningFooter
                .text(ResolvedLang::Ja)
                .contains("未許可")
        );
    }
}
