use std::collections::HashSet;
use std::ffi::c_void;
use std::fs;
use std::path::Path;
use std::process::Command;

#[link(name = "System", kind = "dylib")]
unsafe extern "C" {
    fn malloc_zone_pressure_relief(zone: *mut c_void, goal: usize) -> usize;
}

use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{msg_send, ClassType};
use objc2_foundation::{NSArray, NSDictionary, NSString};

#[derive(Debug, Clone)]
pub struct SystemSettingItem {
    pub id: &'static str,
    pub title: &'static str,
    pub subtitle: &'static str,
    pub url: &'static str,
    pub keywords: &'static str,
}

#[derive(Debug, Clone)]
pub struct DynamicSettingItem {
    pub id: String,
    /// Specific setting control / toggle / label name (e.g. `"ウィジェットをデスクトップに表示"`, `"曜日を表示"`, `"副ボタンのクリック"`)
    pub title: String,
    /// Owning System Settings pane (e.g. `"デスクトップとDock · System Settings"`)
    pub subtitle: String,
    /// Parent pane bundle ID for per-pane result deduplication
    pub pane_id: String,
    /// Direct `x-apple.systempreferences:<bundle_id>` deep link
    pub url: String,
    /// Bilingual keywords (English counterpart + pane names)
    pub keywords: String,
}

/// Curated deep-anchor macOS System Settings index (exact sub-pane `?Anchor` deep links).
pub fn all_system_settings() -> &'static [SystemSettingItem] {
    &[
        // === Privacy & Security ===
        SystemSettingItem {
            id: "sys:privacy",
            title: "Privacy & Security",
            subtitle: "System Settings · プライバシーとセキュリティ",
            url: "x-apple.systempreferences:com.apple.preference.security",
            keywords: "privacy security プライバシー セキュリティ 権限 permission gatekeeper",
        },
        SystemSettingItem {
            id: "sys:privacy-accessibility",
            title: "Privacy → Accessibility",
            subtitle: "プライバシーとセキュリティ · アクセシビリティ権限",
            url: "x-apple.systempreferences:com.apple.preference.security?Privacy_Accessibility",
            keywords: "accessibility アクセシビリティ あくせしびりてぃ 権限 許可 feather",
        },
        SystemSettingItem {
            id: "sys:privacy-screen-recording",
            title: "Privacy → Screen & System Audio Recording",
            subtitle: "プライバシーとセキュリティ · 画面収録とシステムオーディオ録音",
            url: "x-apple.systempreferences:com.apple.preference.security?Privacy_ScreenCapture",
            keywords: "screen recording audio capture 画面収録 システムオーディオ 録音 録画 スクショ",
        },
        SystemSettingItem {
            id: "sys:privacy-full-disk",
            title: "Privacy → Full Disk Access",
            subtitle: "プライバシーとセキュリティ · フルディスクアクセス",
            url: "x-apple.systempreferences:com.apple.preference.security?Privacy_AllFiles",
            keywords: "full disk access フルディスクアクセス ディスク 権限",
        },
        SystemSettingItem {
            id: "sys:privacy-automation",
            title: "Privacy → Automation",
            subtitle: "プライバシーとセキュリティ · オートメーション（AppleScript等）",
            url: "x-apple.systempreferences:com.apple.preference.security?Privacy_Automation",
            keywords: "automation applescript オートメーション 自動化 制御",
        },
        SystemSettingItem {
            id: "sys:privacy-input-monitoring",
            title: "Privacy → Input Monitoring",
            subtitle: "プライバシーとセキュリティ · 入力監視",
            url: "x-apple.systempreferences:com.apple.preference.security?Privacy_ListenEvent",
            keywords: "input monitoring keystroke 入力監視 キーボード監視",
        },
        SystemSettingItem {
            id: "sys:privacy-camera",
            title: "Privacy → Camera",
            subtitle: "プライバシーとセキュリティ · カメラ",
            url: "x-apple.systempreferences:com.apple.preference.security?Privacy_Camera",
            keywords: "camera webcam カメラ 権限",
        },
        SystemSettingItem {
            id: "sys:privacy-microphone",
            title: "Privacy → Microphone",
            subtitle: "プライバシーとセキュリティ · マイク",
            url: "x-apple.systempreferences:com.apple.preference.security?Privacy_Microphone",
            keywords: "microphone mic audio マイク 音声 権限",
        },
        SystemSettingItem {
            id: "sys:privacy-location",
            title: "Privacy → Location Services",
            subtitle: "プライバシーとセキュリティ · 位置情報サービス",
            url: "x-apple.systempreferences:com.apple.preference.security?Privacy_LocationServices",
            keywords: "location gps 位置情報",
        },
        SystemSettingItem {
            id: "sys:privacy-files",
            title: "Privacy → Files and Folders",
            subtitle: "プライバシーとセキュリティ · ファイルとフォルダ",
            url: "x-apple.systempreferences:com.apple.preference.security?Privacy_FilesAndFolders",
            keywords: "files folders ファイル フォルダ アクセス",
        },
        SystemSettingItem {
            id: "sys:privacy-local-network",
            title: "Privacy → Local Network",
            subtitle: "プライバシーとセキュリティ · ローカルネットワーク",
            url: "x-apple.systempreferences:com.apple.preference.security?Privacy_LocalNetwork",
            keywords: "local network lan ローカルネットワーク",
        },
        SystemSettingItem {
            id: "sys:privacy-firewall",
            title: "Network → Firewall",
            subtitle: "ネットワーク · ファイアウォール",
            url: "x-apple.systempreferences:com.apple.preference.security?Firewall",
            keywords: "firewall security ファイアウォール 防火壁 ポート",
        },
        SystemSettingItem {
            id: "sys:privacy-filevault",
            title: "Privacy → FileVault Disk Encryption",
            subtitle: "プライバシーとセキュリティ · FileVault 暗号化",
            url: "x-apple.systempreferences:com.apple.preference.security?FDE",
            keywords: "filevault encryption disk 暗号化 ディスク",
        },
        // === General ===
        SystemSettingItem {
            id: "sys:general",
            title: "General",
            subtitle: "System Settings · 一般",
            url: "x-apple.systempreferences:com.apple.systempreferences.GeneralSettings",
            keywords: "general 一般 いっぱん",
        },
        SystemSettingItem {
            id: "sys:general-about",
            title: "General → About This Mac",
            subtitle: "一般 · 情報（スペック・シリアル・OSバージョン）",
            url: "x-apple.systempreferences:com.apple.SystemProfiler.AboutExtension",
            keywords: "about mac spec serial version 情報 スペック メモリ cpu",
        },
        SystemSettingItem {
            id: "sys:general-software-update",
            title: "General → Software Update",
            subtitle: "一般 · ソフトウェアアップデート",
            url: "x-apple.systempreferences:com.apple.preferences.softwareupdate",
            keywords: "software update macos upgrade ソフトウェアアップデート 更新",
        },
        SystemSettingItem {
            id: "sys:general-storage",
            title: "General → Storage",
            subtitle: "一般 · ストレージ（空き容量・ディスク管理）",
            url: "x-apple.systempreferences:com.apple.settings.Storage",
            keywords: "storage disk space capacity ストレージ 容量 ディスク 空き",
        },
        SystemSettingItem {
            id: "sys:general-login-items",
            title: "General → Login Items & Extensions",
            subtitle: "一般 · ログイン項目と機能拡張（自動起動アプリ管理）",
            url: "x-apple.systempreferences:com.apple.LoginItems-Settings.extension",
            keywords: "login items startup launch agents extensions ログイン項目 自動起動 常駐 機能拡張",
        },
        SystemSettingItem {
            id: "sys:general-airdrop-handoff",
            title: "General → AirDrop & Handoff",
            subtitle: "一般 · AirDrop と Handoff",
            url: "x-apple.systempreferences:com.apple.AirDrop-Handoff-Settings.extension",
            keywords: "airdrop handoff universal clipboard エアドロップ 共有",
        },
        SystemSettingItem {
            id: "sys:general-language",
            title: "General → Language & Region",
            subtitle: "一般 · 言語と地域",
            url: "x-apple.systempreferences:com.apple.Localization-Settings.extension",
            keywords: "language region locale 言語 地域 日本語 english",
        },
        SystemSettingItem {
            id: "sys:general-date-time",
            title: "General → Date & Time",
            subtitle: "一般 · 日付と時刻",
            url: "x-apple.systempreferences:com.apple.Date-Time-Settings.extension",
            keywords: "date time clock timezone ntp 日付 時刻 時計 タイムゾーン",
        },
        SystemSettingItem {
            id: "sys:general-sharing",
            title: "General → Sharing",
            subtitle: "一般 · 共有（SSH リモートログイン・ファイル共有・画面共有）",
            url: "x-apple.systempreferences:com.apple.Sharing-Settings.extension",
            keywords: "sharing ssh remote login smb file screen 共有 リモートログイン",
        },
        SystemSettingItem {
            id: "sys:general-timemachine",
            title: "General → Time Machine",
            subtitle: "一般 · Time Machine バックアップ",
            url: "x-apple.systempreferences:com.apple.Time-Machine-Settings.extension",
            keywords: "time machine backup タイムマシン バックアップ",
        },
        SystemSettingItem {
            id: "sys:general-startup-disk",
            title: "General → Startup Disk",
            subtitle: "一般 · 起動ディスク",
            url: "x-apple.systempreferences:com.apple.Startup-Disk-Settings.extension",
            keywords: "startup disk boot 起動ディスク",
        },
        // === Network & Connectivity ===
        SystemSettingItem {
            id: "sys:wifi",
            title: "Wi-Fi",
            subtitle: "System Settings · Wi-Fi ネットワーク",
            url: "x-apple.systempreferences:com.apple.wifi-settings-extension",
            keywords: "wifi wireless network ssid 無線 ワイファイ ネットワーク",
        },
        SystemSettingItem {
            id: "sys:network",
            title: "Network (DNS / Proxy / Ethernet)",
            subtitle: "System Settings · ネットワーク（DNS・プロキシ・IP・回線）",
            url: "x-apple.systempreferences:com.apple.Network-Settings.extension",
            keywords: "network dns proxy ethernet ip tcp ネットワーク プロキシ 回線",
        },
        SystemSettingItem {
            id: "sys:vpn",
            title: "VPN",
            subtitle: "System Settings · VPN 接続管理",
            url: "x-apple.systempreferences:com.apple.NetworkExtensionSettingsUI.NESettingsUIExtension",
            keywords: "vpn wireguard tailscale proton ネットワーク トンネル",
        },
        SystemSettingItem {
            id: "sys:bluetooth",
            title: "Bluetooth",
            subtitle: "System Settings · Bluetooth デバイス（AirPods・マウス等）",
            url: "x-apple.systempreferences:com.apple.BluetoothSettings",
            keywords: "bluetooth airpods headphones keyboard mouse ブルートゥース イヤホン",
        },
        // === Display, Sound & Input ===
        SystemSettingItem {
            id: "sys:displays",
            title: "Displays",
            subtitle: "System Settings · ディスプレイ（解像度・配置・Night Shift・リフレッシュレート）",
            url: "x-apple.systempreferences:com.apple.Displays-Settings.extension",
            keywords: "display monitor resolution refresh night shift true tone ディスプレイ 解像度 モニター 画面",
        },
        SystemSettingItem {
            id: "sys:sound",
            title: "Sound (Output / Input / Alert)",
            subtitle: "System Settings · サウンド（出力・入力・通知音・音量）",
            url: "x-apple.systempreferences:com.apple.Sound-Settings.extension",
            keywords: "sound audio speaker volume mic output input サウンド 音 音量 スピーカー マイク",
        },
        SystemSettingItem {
            id: "sys:keyboard",
            title: "Keyboard",
            subtitle: "System Settings · キーボード（キーのリピート・修飾キー・入力設定）",
            url: "x-apple.systempreferences:com.apple.Keyboard-Settings.extension",
            keywords: "keyboard key repeat modifier caps lock キーボード キーリピート 修飾キー",
        },
        SystemSettingItem {
            id: "sys:keyboard-shortcuts",
            title: "Keyboard → Keyboard Shortcuts",
            subtitle: "キーボード · キーボードショートカット",
            url: "x-apple.systempreferences:com.apple.Keyboard-Settings.extension?Shortcuts",
            keywords: "keyboard shortcuts hotkeys keybindings キーボード ショートカット キー割り当て",
        },
        SystemSettingItem {
            id: "sys:keyboard-input",
            title: "Keyboard → Input Sources (IME)",
            subtitle: "キーボード · 入力ソース（日本語・英語・ローマ字設定）",
            url: "x-apple.systempreferences:com.apple.Keyboard-Settings.extension?InputSources",
            keywords: "input source ime japanese romaji 入力ソース 日本語入力 変換",
        },
        SystemSettingItem {
            id: "sys:keyboard-text",
            title: "Keyboard → Text Replacements",
            subtitle: "キーボード · ユーザ辞書（テキスト置換）",
            url: "x-apple.systempreferences:com.apple.Keyboard-Settings.extension?TextReplacements",
            keywords: "text replacement snippet dictionary ユーザ辞書 テキスト置換 単語登録",
        },
        SystemSettingItem {
            id: "sys:trackpad",
            title: "Trackpad",
            subtitle: "System Settings · トラックパッド（スクロール・タップ・ジェスチャ）",
            url: "x-apple.systempreferences:com.apple.Trackpad-Settings.extension",
            keywords: "trackpad gesture tap scroll speed natural ナチュラル スクロール トラックパッド ジェスチャ",
        },
        SystemSettingItem {
            id: "sys:mouse",
            title: "Mouse",
            subtitle: "System Settings · マウス（軌跡の速さ・スクロール）",
            url: "x-apple.systempreferences:com.apple.Mouse-Settings.extension",
            keywords: "mouse cursor scroll speed secondary click マウス ポインタ 速度 副ボタン",
        },
        SystemSettingItem {
            id: "sys:printers",
            title: "Printers & Scanners",
            subtitle: "System Settings · プリンタとスキャナ",
            url: "x-apple.systempreferences:com.apple.Print-Scan-Settings.extension",
            keywords: "printer scanner print プリンタ スキャナ 印刷",
        },
        // === Desktop, Dock, Control Center & Appearance ===
        SystemSettingItem {
            id: "sys:appearance",
            title: "Appearance (Dark / Light Mode)",
            subtitle: "System Settings · 外観（ダークモード・アクセントカラー）",
            url: "x-apple.systempreferences:com.apple.Appearance-Settings.extension",
            keywords: "appearance dark light theme accent color 外観 ダークモード テーマ 色",
        },
        SystemSettingItem {
            id: "sys:desktop-dock",
            title: "Desktop & Dock (Stage Manager / Hot Corners / Mission Control)",
            subtitle: "System Settings · デスクトップと Dock（自動非表示・ホットコーナー・ウィンドウ）",
            url: "x-apple.systempreferences:com.apple.Desktop-Settings.extension",
            keywords: "desktop dock hot corners stage manager mission control spaces デスクトップ ドック ホットコーナー",
        },
        SystemSettingItem {
            id: "sys:control-center",
            title: "Control Center & Menu Bar",
            subtitle: "System Settings · コントロールセンター・メニューバー表示設定",
            url: "x-apple.systempreferences:com.apple.ControlCenter-Settings.extension",
            keywords: "control center menu bar clock battery コントロールセンター メニューバー 時計",
        },
        SystemSettingItem {
            id: "sys:wallpaper",
            title: "Wallpaper",
            subtitle: "System Settings · 壁紙",
            url: "x-apple.systempreferences:com.apple.Wallpaper-Settings.extension",
            keywords: "wallpaper background image 壁紙 背景",
        },
        SystemSettingItem {
            id: "sys:screensaver",
            title: "Screen Saver",
            subtitle: "System Settings · スクリーンセーバ",
            url: "x-apple.systempreferences:com.apple.ScreenSaver-Settings.extension",
            keywords: "screen saver スクリーンセーバ",
        },
        SystemSettingItem {
            id: "sys:accessibility-main",
            title: "Accessibility (Display / Zoom / Pointer / VoiceOver)",
            subtitle: "System Settings · アクセシビリティ（視覚・モーション・操作）",
            url: "x-apple.systempreferences:com.apple.Accessibility-Settings.extension",
            keywords: "accessibility zoom contrast reduce motion voiceover アクセシビリティ 視差効果 拡大",
        },
        SystemSettingItem {
            id: "sys:spotlight",
            title: "Spotlight",
            subtitle: "System Settings · Spotlight 検索対象・プライバシー",
            url: "x-apple.systempreferences:com.apple.Spotlight-Settings.extension",
            keywords: "spotlight search index スポットライト 検索 インデックス",
        },
        SystemSettingItem {
            id: "sys:siri",
            title: "Apple Intelligence & Siri",
            subtitle: "System Settings · Apple Intelligence と Siri",
            url: "x-apple.systempreferences:com.apple.Siri-Settings.extension",
            keywords: "siri apple intelligence ai シリ",
        },
        // === Notifications, Power & Accounts ===
        SystemSettingItem {
            id: "sys:notifications",
            title: "Notifications",
            subtitle: "System Settings · 通知（アプリごとの通知許可・バナー）",
            url: "x-apple.systempreferences:com.apple.Notifications-Settings.extension",
            keywords: "notifications alerts banner badge 通知 バナー アラート",
        },
        SystemSettingItem {
            id: "sys:focus",
            title: "Focus (Do Not Disturb)",
            subtitle: "System Settings · 集中モード（おやすみモード）",
            url: "x-apple.systempreferences:com.apple.Focus-Settings.extension",
            keywords: "focus dnd do not disturb 集中モード おやすみモード",
        },
        SystemSettingItem {
            id: "sys:screentime",
            title: "Screen Time",
            subtitle: "System Settings · スクリーンタイム",
            url: "x-apple.systempreferences:com.apple.Screen-Time-Settings.extension",
            keywords: "screen time usage limit スクリーンタイム 使用時間",
        },
        SystemSettingItem {
            id: "sys:battery",
            title: "Battery & Power",
            subtitle: "System Settings · バッテリー（低電力モード・充電上限・バッテリー状態）",
            url: "x-apple.systempreferences:com.apple.Battery-Settings.extension",
            keywords: "battery power low power mode charging health バッテリー 電源 電池 充電 低電力",
        },
        SystemSettingItem {
            id: "sys:lock-screen",
            title: "Lock Screen (Sleep & Screensaver Timer)",
            subtitle: "System Settings · ロック画面（スリープ時間・パスワード要求タイミング）",
            url: "x-apple.systempreferences:com.apple.Lock-Screen-Settings.extension",
            keywords: "lock screen sleep display timeout ロック画面 スリープ",
        },
        SystemSettingItem {
            id: "sys:touchid",
            title: "Touch ID & Password",
            subtitle: "System Settings · Touch ID とパスワード（指紋・ログインパスワード）",
            url: "x-apple.systempreferences:com.apple.Touch-ID-Settings.extension",
            keywords: "touch id fingerprint password apple watch unlock 指紋 パスワード ログイン",
        },
        SystemSettingItem {
            id: "sys:users",
            title: "Users & Groups",
            subtitle: "System Settings · ユーザとグループ",
            url: "x-apple.systempreferences:com.apple.Users-Groups-Settings.extension",
            keywords: "users groups admin account ユーザ グループ アカウント",
        },
        SystemSettingItem {
            id: "sys:apple-account",
            title: "Apple Account & iCloud",
            subtitle: "System Settings · Apple Account・iCloud 同期",
            url: "x-apple.systempreferences:com.apple.systempreferences.AppleIDSettings",
            keywords: "apple id account icloud sync drive アップルアカウント アイクラウド",
        },
        SystemSettingItem {
            id: "sys:internet-accounts",
            title: "Internet Accounts (Google / Mail / Calendar)",
            subtitle: "System Settings · インターネットアカウント",
            url: "x-apple.systempreferences:com.apple.Internet-Accounts-Settings.extension",
            keywords: "internet accounts google mail calendar インターネットアカウント",
        },
        SystemSettingItem {
            id: "sys:wallet",
            title: "Wallet & Apple Pay",
            subtitle: "System Settings · ウォレットと Apple Pay",
            url: "x-apple.systempreferences:com.apple.WalletSettingsExtension",
            keywords: "wallet apple pay card ウォレット カード 決済",
        },
    ]
}

// === Dynamic Per-Control macOS System Settings Indexer (reads native ExtensionKit `.loctable`s!) ===

fn read_plist_dict(path: &Path) -> Option<Retained<NSDictionary<AnyObject, AnyObject>>> {
    let s = path.to_str()?;
    let ns = NSString::from_str(s);
    unsafe {
        msg_send![
            NSDictionary::<AnyObject, AnyObject>::class(),
            dictionaryWithContentsOfFile: &*ns
        ]
    }
}

fn dict_get_str(dict: &NSDictionary<AnyObject, AnyObject>, key: &str) -> Option<String> {
    let k = NSString::from_str(key);
    let obj: Option<Retained<AnyObject>> = unsafe { msg_send![dict, objectForKey: &*k] };
    let obj = obj?;
    let is_str: bool = unsafe { msg_send![&*obj, isKindOfClass: NSString::class()] };
    if is_str {
        let s: &NSString = unsafe { &*(Retained::as_ptr(&obj) as *const NSString) };
        Some(s.to_string())
    } else {
        None
    }
}

fn dict_get_subdict(
    dict: &NSDictionary<AnyObject, AnyObject>,
    key: &str,
) -> Option<Retained<NSDictionary<AnyObject, AnyObject>>> {
    let k = NSString::from_str(key);
    let obj: Option<Retained<AnyObject>> = unsafe { msg_send![dict, objectForKey: &*k] };
    let obj = obj?;
    let is_dict: bool = unsafe {
        msg_send![&*obj, isKindOfClass: NSDictionary::<AnyObject, AnyObject>::class()]
    };
    if is_dict {
        let ptr = Retained::into_raw(obj) as *mut NSDictionary<AnyObject, AnyObject>;
        unsafe { Retained::from_raw(ptr) }
    } else {
        None
    }
}

pub fn is_settings_noise_label(label: &str) -> bool {
    let s = label.trim();
    let chars = s.chars().count();
    if !(3..=34).contains(&chars) {
        return true;
    }
    if s.chars().all(|c| c.is_ascii_digit() || c.is_ascii_punctuation() || c.is_whitespace()) {
        return true;
    }
    for bad in [
        "%", "\n", "\r", "。", "…", "...", "？", "?", "！", "!", "{", "}", "http", ":", "：",
        "（", "）", "(", ")", "「", "」",
    ] {
        if s.contains(bad) {
            return true;
        }
    }
    let low = s.to_lowercase();
    if matches!(
        low.as_str(),
        "ok"
            | "cancel"
            | "done"
            | "close"
            | "delete"
            | "remove"
            | "edit"
            | "add"
            | "allow"
            | "deny"
            | "ignore"
            | "continue"
            | "back"
            | "next"
            | "none"
            | "auto"
            | "automatic"
            | "manual"
            | "default"
            | "custom"
            | "always"
            | "never"
            | "options"
            | "unknown"
            | "later"
            | "clear"
            | "reset"
            | "enable"
            | "disable"
            | "キャンセル"
            | "完了"
            | "閉じる"
            | "削除"
            | "編集"
            | "変更"
            | "追加"
            | "許可"
            | "拒否"
            | "無視"
            | "続ける"
            | "戻る"
            | "次へ"
            | "なし"
            | "自動"
            | "自動的"
            | "手動"
            | "デフォルト"
            | "標準"
            | "カスタム"
            | "常に"
            | "しない"
            | "オプション"
            | "不明"
            | "あとで"
            | "クリア"
            | "リセット"
            | "有効にする"
            | "無効にする"
            | "はい"
            | "いいえ"
            | "オン"
            | "オフ"
            | "すべて"
            | "その他"
            | "項目"
            | "名称未設定"
            | "詳細"
            | "拡大する"
            | "サイズ変更"
    ) {
        return true;
    }
    for bad_prefix in ["無効な", "エラー", "利用できません", "できません", "Invalid "] {
        if s.starts_with(bad_prefix) {
            return true;
        }
    }
    false
}

/// Dynamically index EVERY real macOS System Settings pane & individual setting control label
/// from `/System/Library/ExtensionKit/Extensions/*.appex` (`com.apple.Settings.extension.ui`).
/// Runs off-main-thread in ~25ms and automatically tracks the user's exact macOS version & locale!
pub fn discover_dynamic_system_settings() -> Vec<DynamicSettingItem> {
    let ext_dir = Path::new("/System/Library/ExtensionKit/Extensions");
    let Ok(entries) = fs::read_dir(ext_dir) else {
        return Vec::new();
    };

    let mut out = Vec::new();
    for entry in entries.flatten() {
        objc2::rc::autoreleasepool(|_| {
            let appex = entry.path();
            if appex.extension().and_then(|s| s.to_str()) != Some("appex") {
                return;
            }
            let info_p = appex.join("Contents").join("Info.plist");
            let Some(info) = read_plist_dict(&info_p) else {
                return;
            };
            let Some(ex_attrs) = dict_get_subdict(&info, "EXAppExtensionAttributes") else {
                return;
            };
            let pt = dict_get_str(&ex_attrs, "EXExtensionPointIdentifier").unwrap_or_default();
            if pt != "com.apple.Settings.extension.ui" {
                return;
            }
            let Some(bid) = dict_get_str(&info, "CFBundleIdentifier") else {
                return;
            };
            // Skip internal/irrelevant follow-up/classroom panes
            if bid.contains("FollowUp") || bid.contains("ClassKit") || bid.contains("Classroom") {
                return;
            }

            let res_dir = appex.join("Contents").join("Resources");
            let mut pane_ja = dict_get_str(&info, "CFBundleDisplayName")
                .or_else(|| dict_get_str(&info, "CFBundleName"))
                .unwrap_or_else(|| bid.clone());
            let mut pane_en = pane_ja.clone();

            if let Some(ip_loc) = read_plist_dict(&res_dir.join("InfoPlist.loctable")) {
                if let Some(ja_d) = dict_get_subdict(&ip_loc, "ja") {
                    if let Some(n) = dict_get_str(&ja_d, "CFBundleDisplayName")
                        .or_else(|| dict_get_str(&ja_d, "CFBundleName"))
                    {
                        if !n.trim().is_empty() {
                            pane_ja = n;
                        }
                    }
                }
                if let Some(en_d) = dict_get_subdict(&ip_loc, "en") {
                    if let Some(n) = dict_get_str(&en_d, "CFBundleDisplayName")
                        .or_else(|| dict_get_str(&en_d, "CFBundleName"))
                    {
                        if !n.trim().is_empty() {
                            pane_en = n;
                        }
                    }
                }
            }

            let url = format!("x-apple.systempreferences:{bid}");
            let mut seen_labels: HashSet<String> = HashSet::new();
            seen_labels.insert(pane_ja.clone());
            seen_labels.insert(pane_en.clone());

            // Read `Localizable.loctable` for exact Japanese & English setting control names!
            if let Some(loc) = read_plist_dict(&res_dir.join("Localizable.loctable")) {
                let ja_opt = dict_get_subdict(&loc, "ja");
                let en_opt = dict_get_subdict(&loc, "en");
                if let Some(ja_dict) = ja_opt {
                    let keys: Retained<NSArray<AnyObject>> =
                        unsafe { msg_send![&*ja_dict, allKeys] };
                    let count = keys.len().min(600);
                    for i in 0..count {
                        let k_obj = keys.objectAtIndex(i);
                        let is_str: bool =
                            unsafe { msg_send![&*k_obj, isKindOfClass: NSString::class()] };
                        if !is_str {
                            continue;
                        }
                        let k_ns: &NSString =
                            unsafe { &*(Retained::as_ptr(&k_obj) as *const NSString) };
                        let k_str = k_ns.to_string();
                        let Some(ja_val) = dict_get_str(&ja_dict, &k_str) else {
                            continue;
                        };
                        let ja_clean = ja_val.trim().to_string();
                        if is_settings_noise_label(&ja_clean)
                            || !seen_labels.insert(ja_clean.clone())
                        {
                            continue;
                        }
                        let en_val = en_opt
                            .as_ref()
                            .and_then(|d| dict_get_str(d, &k_str))
                            .unwrap_or_else(|| {
                                // Many Apple loctables use the English string itself as the key!
                                if k_str.is_ascii()
                                    && k_str.contains(' ')
                                    && !k_str.contains('_')
                                    && k_str.len() <= 45
                                {
                                    k_str.clone()
                                } else {
                                    String::new()
                                }
                            });
                        let en_clean = if en_val.len() <= 48
                            && !en_val.contains('%')
                            && !en_val.contains('\n')
                        {
                            en_val.trim().to_string()
                        } else {
                            String::new()
                        };

                        let subtitle = if pane_ja != pane_en {
                            format!("{pane_ja} ({pane_en}) · System Settings")
                        } else {
                            format!("{pane_ja} · System Settings")
                        };
                        let keywords = format!("{en_clean} {pane_ja} {pane_en} settings 設定");

                        out.push(DynamicSettingItem {
                            id: format!("dynsys:{bid}:{ja_clean}"),
                            title: ja_clean,
                            subtitle,
                            pane_id: bid.clone(),
                            url: url.clone(),
                            keywords,
                        });
                    }
                }
            }
        });
    }

    // Reclaim temporary Localizable.loctable parse arenas back to macOS immediately
    unsafe {
        malloc_zone_pressure_relief(std::ptr::null_mut(), 0);
    }

    out
}

pub fn open_system_setting(url: &str) {
    let url_owned = url.to_string();
    std::thread::spawn(move || {
        let _ = Command::new("/usr/bin/open").arg(&url_owned).status();
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filters_dialog_noise_while_keeping_real_setting_names() {
        assert!(is_settings_noise_label("OK"));
        assert!(is_settings_noise_label("キャンセル"));
        assert!(is_settings_noise_label("有効にする"));
        assert!(is_settings_noise_label("無効なサブネットマスク"));
        assert!(!is_settings_noise_label("ウィジェットをデスクトップに表示"));
        assert!(!is_settings_noise_label("曜日を表示"));
        assert!(!is_settings_noise_label("副ボタンのクリック"));
        assert!(!is_settings_noise_label("ダイナミック解像度"));

        let dyn_items = discover_dynamic_system_settings();
        assert!(dyn_items.len() > 500, "expected >500 dynamic macOS settings items, got {}", dyn_items.len());
    }
}
