use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use objc2::{msg_send, ClassType};
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2_foundation::{NSDictionary, NSString};

#[derive(Debug, Clone)]
pub struct AppEntry {
    pub name: String,
    pub path: String,
    pub bundle_id: String,
    pub keywords: String,
}

fn read_plist_info(bundle_path: &Path) -> (Option<String>, String) {
    let plist_path = bundle_path.join("Contents").join("Info.plist");
    let Some(path_str) = plist_path.to_str() else {
        return (None, String::new());
    };
    let ns_path = NSString::from_str(path_str);
    let dict: Option<Retained<NSDictionary<AnyObject, AnyObject>>> = unsafe {
        msg_send![
            NSDictionary::<AnyObject, AnyObject>::class(),
            dictionaryWithContentsOfFile: &*ns_path
        ]
    };
    let Some(dict) = dict else {
        return (None, String::new());
    };
    let get_str = |k: &str| -> Option<String> {
        let key = NSString::from_str(k);
        let obj: Option<Retained<AnyObject>> = unsafe { msg_send![&*dict, objectForKey: &*key] };
        let obj = obj?;
        let is_str: bool = unsafe { msg_send![&*obj, isKindOfClass: NSString::class()] };
        if is_str {
            let s: &NSString = unsafe { &*(Retained::as_ptr(&obj) as *const NSString) };
            let out = s.to_string();
            if out.trim().is_empty() { None } else { Some(out) }
        } else {
            None
        }
    };
    let display = get_str("CFBundleDisplayName").or_else(|| get_str("CFBundleName"));
    let bid = get_str("CFBundleIdentifier").unwrap_or_default();
    (display, bid)
}

fn bilingual_app_aliases(name: &str, bid: &str) -> &'static str {
    match bid {
        "com.apple.systempreferences" => "システム設定 環境設定 preferences settings settei",
        "com.apple.finder" => "ファインダー ファイル files",
        "com.apple.Safari" => "ブラウザ web browser",
        "com.apple.Terminal" => "ターミナル shell cli console",
        "com.apple.ActivityMonitor" => "アクティビティモニタ cpu memory タスクマネージャ",
        "com.apple.Notes" => "メモ メモ帳 memo notes",
        "com.apple.mail" => "メール mail",
        "com.apple.MobileSMS" => "メッセージ messages",
        "com.apple.iCal" => "カレンダー calendar",
        "com.apple.reminders" => "リマインダー todo",
        "com.apple.Preview" => "プレビュー pdf image",
        "com.apple.Music" => "ミュージック 音楽 music",
        "com.apple.Photos" => "写真 photos",
        "com.apple.calculator" => "計算機 電卓 calc",
        "com.apple.Passwords" => "パスワード 鍵 keychain",
        "com.apple.AppStore" => "アプリストア appstore",
        "com.apple.ScreenSharing" => "画面共有 vnc",
        _ => {
            if name.eq_ignore_ascii_case("YT Music") {
                "youtube music 音楽"
            } else {
                ""
            }
        }
    }
}

fn scan_dir_for_apps(dir: &Path, depth: u8, seen: &mut HashSet<String>, out: &mut Vec<AppEntry>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let Some(fname) = path.file_name().and_then(|s| s.to_str()) else {
            continue;
        };
        if fname.starts_with('.') {
            continue;
        }
        if fname.ends_with(".app") {
            let full = path.to_string_lossy().to_string();
            if !seen.insert(full.clone()) {
                continue;
            }
            let stem = fname.trim_end_matches(".app").to_string();
            let (plist_name, bid) = read_plist_info(&path);
            let display = plist_name.unwrap_or_else(|| stem.clone());
            let aliases = bilingual_app_aliases(&display, &bid);
            let mut kw = String::new();
            if display != stem {
                kw.push_str(&stem);
                kw.push(' ');
            }
            kw.push_str(aliases);
            out.push(AppEntry {
                name: display,
                path: full,
                bundle_id: bid,
                keywords: kw.trim().to_string(),
            });
        } else if depth > 0 && path.is_dir() && !path.is_symlink() {
            scan_dir_for_apps(&path, depth - 1, seen, out);
        }
    }
}

pub fn discover_installed_apps() -> Vec<AppEntry> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    let home = std::env::var("HOME").unwrap_or_default();

    let search_dirs: Vec<(PathBuf, u8)> = vec![
        (PathBuf::from("/Applications"), 1),
        (PathBuf::from("/System/Applications"), 1),
        (PathBuf::from("/System/Applications/Utilities"), 0),
        (PathBuf::from(&home).join("Applications"), 1),
    ];

    for (dir, depth) in search_dirs {
        scan_dir_for_apps(&dir, depth, &mut seen, &mut out);
    }

    // Include Finder explicitly
    let finder = Path::new("/System/Library/CoreServices/Finder.app");
    if finder.exists() {
        let full = finder.to_string_lossy().to_string();
        if seen.insert(full.clone()) {
            out.push(AppEntry {
                name: "Finder".to_string(),
                path: full,
                bundle_id: "com.apple.finder".to_string(),
                keywords: "ファインダー ファイル files".to_string(),
            });
        }
    }

    out.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
    out
}

pub fn launch_or_activate_app(path: &str) {
    let path_owned = path.to_string();
    std::thread::spawn(move || {
        let _ = Command::new("/usr/bin/open").arg(&path_owned).status();
    });
}
