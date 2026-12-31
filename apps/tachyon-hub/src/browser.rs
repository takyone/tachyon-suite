use std::collections::HashSet;
use std::ffi::c_void;
use std::process::Command;
use std::ptr;

use objc2_app_kit::NSWorkspace;
use objc2_core_foundation::CFString;
use serde::{Deserialize, Serialize};

type AXUIElementRef = *mut c_void;
type CFTypeRef = *const c_void;
type CFArrayRef = *const c_void;
type AXError = i32;

#[link(name = "ApplicationServices", kind = "framework")]
unsafe extern "C" {
    fn AXUIElementCreateApplication(pid: i32) -> AXUIElementRef;
    fn AXUIElementCopyAttributeValue(
        element: AXUIElementRef,
        attribute: *const CFString,
        value: *mut CFTypeRef,
    ) -> AXError;
}

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    fn CFRelease(cf: CFTypeRef);
    fn CFGetTypeID(cf: CFTypeRef) -> usize;
    fn CFStringGetTypeID() -> usize;
    fn CFArrayGetTypeID() -> usize;
    fn CFArrayGetCount(the_array: CFArrayRef) -> isize;
    fn CFArrayGetValueAtIndex(the_array: CFArrayRef, idx: isize) -> CFTypeRef;
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BrowserTab {
    pub browser: BrowserKind,
    pub window_index: usize,
    pub tab_index: usize,
    pub title: String,
    pub url: String,
    #[serde(default)]
    pub is_active: bool,
    #[serde(default)]
    pub is_private: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum BrowserKind {
    Safari,
    Chrome,
    Brave,
    Arc,
}

#[allow(dead_code)]
pub fn browser_kind_from_str(s: &str) -> Option<BrowserKind> {
    match s.trim().to_ascii_lowercase().as_str() {
        "safari" => Some(BrowserKind::Safari),
        "chrome" | "google chrome" => Some(BrowserKind::Chrome),
        "brave" | "brave browser" => Some(BrowserKind::Brave),
        "arc" => Some(BrowserKind::Arc),
        _ => None,
    }
}

impl BrowserKind {
    pub fn app_name(self) -> &'static str {
        match self {
            BrowserKind::Safari => "Safari",
            BrowserKind::Chrome => "Google Chrome",
            BrowserKind::Brave => "Brave Browser",
            BrowserKind::Arc => "Arc",
        }
    }

    pub fn bundle_id(self) -> &'static str {
        match self {
            BrowserKind::Safari => "com.apple.Safari",
            BrowserKind::Chrome => "com.google.Chrome",
            BrowserKind::Brave => "com.brave.Browser",
            BrowserKind::Arc => "company.thebrowser.Browser",
        }
    }

    pub fn badge(self) -> &'static str {
        match self {
            BrowserKind::Safari => "Safari Tab",
            BrowserKind::Chrome => "Chrome Tab",
            BrowserKind::Brave => "Brave Tab",
            BrowserKind::Arc => "Arc Tab",
        }
    }
}

fn run_osascript(script: &str) -> Option<String> {
    let out = Command::new("/usr/bin/osascript")
        .arg("-e")
        .arg(script)
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let s = String::from_utf8_lossy(&out.stdout).to_string();
    if s.trim().is_empty() { None } else { Some(s) }
}

pub fn running_browsers() -> Vec<BrowserKind> {
    let apps = NSWorkspace::sharedWorkspace().runningApplications();
    let mut found = Vec::new();
    for kind in [
        BrowserKind::Safari,
        BrowserKind::Chrome,
        BrowserKind::Brave,
        BrowserKind::Arc,
    ] {
        if apps
            .iter()
            .any(|a| a.bundleIdentifier().is_some_and(|b| b.to_string() == kind.bundle_id()))
        {
            found.push(kind);
        }
    }
    found
}

/// Check whether a Safari window/tab title or AX descriptor indicates Private Browsing.
pub fn is_safari_private_title(title: &str) -> bool {
    let trimmed = title.trim();
    if trimmed.is_empty() {
        return false;
    }
    let lower = trimmed.to_ascii_lowercase();
    lower == "private"
        || lower.contains("private browsing")
        || lower.contains("private window")
        || lower.contains("privatewindow")
        || lower.contains("private_browsing")
        || lower.contains("private-browsing")
        || trimmed.contains("プライベートブラウズ")
        || trimmed.contains("プライベート")
        || lower.ends_with(" — private")
        || lower.ends_with(" - private")
        || lower.ends_with(" (private)")
        || lower.ends_with("[private]")
        || lower.starts_with("private — ")
        || lower.starts_with("private - ")
        || lower.starts_with("private:")
}

unsafe fn ax_copy_string_browser(el: AXUIElementRef, attr: &CFString) -> Option<String> {
    let mut val: CFTypeRef = ptr::null();
    let err = unsafe { AXUIElementCopyAttributeValue(el, attr as *const CFString, &mut val) };
    if err != 0 || val.is_null() {
        return None;
    }
    let out = if unsafe { CFGetTypeID(val) == CFStringGetTypeID() } {
        let s = unsafe { &*(val as *const CFString) }.to_string();
        if s.trim().is_empty() { None } else { Some(s) }
    } else {
        None
    };
    unsafe { CFRelease(val) };
    out
}

/// Safely inspect Safari's Accessibility windows (only when Accessibility permission is granted)
/// to detect Private Browsing windows by `AXTitle`, `AXDescription`, or `AXIdentifier`.
/// Never crashes or prompts when Accessibility is not granted.
fn detect_safari_private_ax_windows() -> (HashSet<usize>, Vec<String>) {
    let mut private_indices = HashSet::new();
    let mut private_titles = Vec::new();
    if !crate::window_mgr::is_accessibility_trusted() {
        return (private_indices, private_titles);
    }

    let safari_pid = NSWorkspace::sharedWorkspace()
        .runningApplications()
        .iter()
        .find(|a| {
            a.bundleIdentifier()
                .is_some_and(|b| b.to_string() == BrowserKind::Safari.bundle_id())
        })
        .map(|a| a.processIdentifier())
        .unwrap_or(-1);
    if safari_pid <= 0 {
        return (private_indices, private_titles);
    }

    let windows_key = CFString::from_str("AXWindows");
    let title_key = CFString::from_str("AXTitle");
    let desc_key = CFString::from_str("AXDescription");
    let ident_key = CFString::from_str("AXIdentifier");
    let subrole_key = CFString::from_str("AXSubrole");

    unsafe {
        let app_el = AXUIElementCreateApplication(safari_pid);
        if app_el.is_null() {
            return (private_indices, private_titles);
        }
        let mut arr: CFTypeRef = ptr::null();
        if AXUIElementCopyAttributeValue(app_el, &*windows_key as *const CFString, &mut arr) == 0
            && !arr.is_null()
        {
            if CFGetTypeID(arr) == CFArrayGetTypeID() {
                let count = CFArrayGetCount(arr).min(32);
                let mut std_window_index: usize = 0;
                for i in 0..count {
                    let w = CFArrayGetValueAtIndex(arr, i) as AXUIElementRef;
                    if w.is_null() {
                        continue;
                    }
                    let sub = ax_copy_string_browser(w, &subrole_key).unwrap_or_default();
                    if !sub.is_empty() && sub != "AXStandardWindow" && sub != "AXDialog" {
                        continue;
                    }
                    std_window_index += 1;

                    let title = ax_copy_string_browser(w, &title_key).unwrap_or_default();
                    let desc = ax_copy_string_browser(w, &desc_key).unwrap_or_default();
                    let ident = ax_copy_string_browser(w, &ident_key).unwrap_or_default();
                    if is_safari_private_title(&title)
                        || is_safari_private_title(&desc)
                        || is_safari_private_title(&ident)
                    {
                        private_indices.insert(std_window_index);
                        if !title.is_empty() {
                            private_titles.push(title);
                        }
                    }
                }
            }
            CFRelease(arr);
        }
        CFRelease(app_el as CFTypeRef);
    }

    (private_indices, private_titles)
}

/// Mark Safari tabs as private when their window index or title matches detected Private Browsing hints.
fn apply_safari_private_hints(
    tabs: &mut [BrowserTab],
    private_window_indices: &HashSet<usize>,
    private_window_titles: &[String],
) {
    let mut private_windows = private_window_indices.clone();

    for tab in tabs.iter() {
        if tab.browser != BrowserKind::Safari {
            continue;
        }
        if tab.is_private
            || is_safari_private_title(&tab.title)
            || private_window_titles.iter().any(|wt| {
                !tab.title.is_empty()
                    && (wt.eq_ignore_ascii_case(&tab.title)
                        || wt.starts_with(&format!("{} —", tab.title))
                        || wt.starts_with(&format!("{} -", tab.title)))
            })
        {
            private_windows.insert(tab.window_index);
        }
    }

    for tab in tabs.iter_mut() {
        if tab.browser == BrowserKind::Safari
            && (private_windows.contains(&tab.window_index) || is_safari_private_title(&tab.title))
        {
            tab.is_private = true;
        }
    }
}

/// Parse tab-delimited AppleScript output in either:
/// - 5-column legacy format (`window_index\ttab_index\tis_active\ttitle\turl`, `is_private = false`), or
/// - 6-column format (`window_index\ttab_index\tis_active\tis_private\ttitle\turl`, where `is_private` is `0|1|true|false`).
/// Splits from the right on the final `\t` after the fixed prefix fields so titles containing embedded tabs stay intact.
pub fn parse_browser_tabs_output(kind: BrowserKind, raw: &str) -> Vec<BrowserTab> {
    let mut tabs = Vec::new();
    for line in raw.lines() {
        let mut parts = line.splitn(4, '\t');
        let Some(wi) = parts.next().and_then(|s| s.trim().parse::<usize>().ok()) else {
            continue;
        };
        let Some(ti) = parts.next().and_then(|s| s.trim().parse::<usize>().ok()) else {
            continue;
        };
        let Some(active_raw) = parts.next().map(str::trim) else {
            continue;
        };
        let is_active = match active_raw {
            "1" | "true" => true,
            "0" | "false" => false,
            _ => continue,
        };
        let rest = parts.next().unwrap_or("");
        let (is_private, title_and_url) = match rest.split_once('\t') {
            Some((maybe_priv, after_priv)) if after_priv.contains('\t') => {
                match maybe_priv.trim() {
                    "1" | "true" => (true, after_priv),
                    "0" | "false" => (false, after_priv),
                    _ => (false, rest),
                }
            }
            _ => (false, rest),
        };
        let (title_raw, url_raw) = match title_and_url.rsplit_once('\t') {
            Some((t, u)) => (t, u),
            None => (title_and_url, ""),
        };
        let title = title_raw.trim().to_string();
        let url = url_raw.trim().to_string();
        if title.is_empty() && url.is_empty() {
            continue;
        }
        tabs.push(BrowserTab {
            browser: kind,
            window_index: wi,
            tab_index: ti,
            title: if title.is_empty() { url.clone() } else { title },
            url,
            is_active,
            is_private,
        });
    }
    tabs
}

/// Fetch all open tabs from running browsers off the main thread (~50-100ms).
pub fn fetch_open_browser_tabs(kinds: &[BrowserKind]) -> Vec<BrowserTab> {
    let mut tabs = Vec::new();
    for &kind in kinds {
        let script = match kind {
            BrowserKind::Safari => r#"
tell application "Safari"
    set out to ""
    set wCount to count of windows
    repeat with wi from 1 to wCount
        try
            set w to window wi
            set priv to 0
            try
                set wName to name of w
                if wName is not missing value then
                    if wName is "Private" or wName contains "Private Browsing" or wName contains "Private Window" or wName contains " — Private" or wName contains " - Private" or wName contains "プライベート" then
                        set priv to 1
                    end if
                end if
            end try
            set activeIdx to -1
            if wi is 1 then
                try
                    set activeIdx to index of current tab of w
                end try
            end if
            set tCount to count of tabs of w
            repeat with ti from 1 to tCount
                try
                    set t to tab ti of w
                    set nm to name of t
                    set u to URL of t
                    if nm is missing value then set nm to ""
                    if u is missing value then set u to ""
                    set act to 0
                    if wi is 1 and ti is activeIdx then set act to 1
                    set out to out & wi & "\t" & ti & "\t" & act & "\t" & priv & "\t" & nm & "\t" & u & linefeed
                end try
            end repeat
        end try
    end repeat
    return out
end tell
"#
            .to_string(),
            BrowserKind::Chrome | BrowserKind::Brave => {
                let app = kind.app_name();
                format!(
                    r#"
tell application "{app}"
    set out to ""
    set wCount to count of windows
    repeat with wi from 1 to wCount
        try
            set w to window wi
            set priv to 0
            try
                if mode of w is "incognito" then set priv to 1
            end try
            set activeIdx to -1
            if wi is 1 then
                try
                    set activeIdx to active tab index of w
                end try
            end if
            set tCount to count of tabs of w
            repeat with ti from 1 to tCount
                try
                    set t to tab ti of w
                    set nm to title of t
                    set u to URL of t
                    if nm is missing value then set nm to ""
                    if u is missing value then set u to ""
                    set act to 0
                    if wi is 1 and ti is activeIdx then set act to 1
                    set out to out & wi & "\t" & ti & "\t" & act & "\t" & priv & "\t" & nm & "\t" & u & linefeed
                end try
            end repeat
        end try
    end repeat
    return out
end tell
"#
                )
            }
            BrowserKind::Arc => {
                let app = kind.app_name();
                format!(
                    r#"
tell application "{app}"
    set out to ""
    set wCount to count of windows
    repeat with wi from 1 to wCount
        try
            set w to window wi
            set priv to 0
            try
                if incognito of w is true then set priv to 1
            end try
            set activeIdx to -1
            if wi is 1 then
                try
                    set activeIdx to active tab index of w
                end try
            end if
            set tCount to count of tabs of w
            repeat with ti from 1 to tCount
                try
                    set t to tab ti of w
                    set nm to title of t
                    set u to URL of t
                    if nm is missing value then set nm to ""
                    if u is missing value then set u to ""
                    set act to 0
                    if wi is 1 and ti is activeIdx then set act to 1
                    set out to out & wi & "\t" & ti & "\t" & act & "\t" & priv & "\t" & nm & "\t" & u & linefeed
                end try
            end repeat
        end try
    end repeat
    return out
end tell
"#
                )
            }
        };

        if let Some(raw) = run_osascript(&script) {
            let mut parsed = parse_browser_tabs_output(kind, &raw);
            if kind == BrowserKind::Safari && !parsed.is_empty() {
                let (priv_indices, priv_titles) = detect_safari_private_ax_windows();
                apply_safari_private_hints(&mut parsed, &priv_indices, &priv_titles);
            }
            tabs.extend(parsed);
        }
    }
    tabs
}

/// Immediately focus a specific browser window and switch directly to `tab_index`.
#[allow(dead_code)]
pub fn activate_browser_tab(tab: &BrowserTab) {
    activate_browser_tab_by_index(tab.browser, tab.window_index, tab.tab_index);
}

/// Immediately focus a specific browser window and tab by `(browser, window_index, tab_index)`.
pub fn activate_browser_tab_by_index(browser: BrowserKind, window_index: usize, tab_index: usize) {
    let wi = window_index;
    let ti = tab_index;
    let script = match browser {
        BrowserKind::Safari => format!(
            r#"
tell application "Safari"
    activate
    try
        set current tab of window {wi} to tab {ti} of window {wi}
        set index of window {wi} to 1
    end try
end tell
"#
        ),
        BrowserKind::Chrome | BrowserKind::Brave | BrowserKind::Arc => {
            let app = browser.app_name();
            format!(
                r#"
tell application "{app}"
    activate
    try
        set active tab index of window {wi} to {ti}
        set index of window {wi} to 1
    end try
end tell
"#
            )
        }
    };
    std::thread::spawn(move || {
        let _ = run_osascript(&script);
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_active_and_idle_tabs_with_special_chars_and_empty_titles() {
        let raw = "\
1\t1\t0\tRust Programming Language\thttps://www.rust-lang.org
1\t2\t1\tQ4\tMetrics — 日本語 \"Live\" 🚀\thttps://example.com/metrics?a=1&b=2
1\t3\t0\t\thttps://example.com/untitled
1\t4\t0\tStart Page\t
1\t5\t0\t\t
2\t1\t0\tBackground Window Tab\thttps://news.ycombinator.com
bad\tline\tignored
1\t6\tinvalid\tShould Skip\thttps://skip.me
";
        let tabs = parse_browser_tabs_output(BrowserKind::Chrome, raw);
        assert_eq!(tabs.len(), 5);

        assert_eq!(tabs[0].browser, BrowserKind::Chrome);
        assert_eq!(tabs[0].window_index, 1);
        assert_eq!(tabs[0].tab_index, 1);
        assert!(!tabs[0].is_active);
        assert_eq!(tabs[0].title, "Rust Programming Language");
        assert_eq!(tabs[0].url, "https://www.rust-lang.org");

        assert_eq!(tabs[1].window_index, 1);
        assert_eq!(tabs[1].tab_index, 2);
        assert!(tabs[1].is_active);
        assert_eq!(tabs[1].title, "Q4\tMetrics — 日本語 \"Live\" 🚀");
        assert_eq!(tabs[1].url, "https://example.com/metrics?a=1&b=2");

        // Empty title falls back to URL
        assert_eq!(tabs[2].tab_index, 3);
        assert!(!tabs[2].is_active);
        assert_eq!(tabs[2].title, "https://example.com/untitled");
        assert_eq!(tabs[2].url, "https://example.com/untitled");

        // Empty URL preserves title
        assert_eq!(tabs[3].tab_index, 4);
        assert!(!tabs[3].is_active);
        assert_eq!(tabs[3].title, "Start Page");
        assert_eq!(tabs[3].url, "");

        // Secondary window tab stays idle
        assert_eq!(tabs[4].window_index, 2);
        assert_eq!(tabs[4].tab_index, 1);
        assert!(!tabs[4].is_active);
        assert_eq!(tabs[4].title, "Background Window Tab");
        assert_eq!(tabs[4].url, "https://news.ycombinator.com");
    }

    #[test]
    fn resolves_browser_kind_strings_and_roundtrips_serde() {
        assert_eq!(browser_kind_from_str("safari"), Some(BrowserKind::Safari));
        assert_eq!(browser_kind_from_str("Safari"), Some(BrowserKind::Safari));
        assert_eq!(browser_kind_from_str("chrome"), Some(BrowserKind::Chrome));
        assert_eq!(
            browser_kind_from_str("Google Chrome"),
            Some(BrowserKind::Chrome)
        );
        assert_eq!(browser_kind_from_str("brave"), Some(BrowserKind::Brave));
        assert_eq!(
            browser_kind_from_str("Brave Browser"),
            Some(BrowserKind::Brave)
        );
        assert_eq!(browser_kind_from_str("arc"), Some(BrowserKind::Arc));
        assert_eq!(browser_kind_from_str("  ARC  "), Some(BrowserKind::Arc));
        assert_eq!(browser_kind_from_str("firefox"), None);
        assert_eq!(browser_kind_from_str(""), None);

        let tab = BrowserTab {
            browser: BrowserKind::Safari,
            window_index: 1,
            tab_index: 2,
            title: "Docs".to_string(),
            url: "https://example.com".to_string(),
            is_active: true,
            is_private: true,
        };
        let json = serde_json::to_string(&tab).expect("serialize BrowserTab");
        let parsed: BrowserTab = serde_json::from_str(&json).expect("deserialize BrowserTab");
        assert_eq!(parsed.browser, BrowserKind::Safari);
        assert_eq!(parsed.window_index, 1);
        assert_eq!(parsed.tab_index, 2);
        assert!(parsed.is_active);
        assert!(parsed.is_private);

        // Legacy JSON without `is_private` defaults to `false`.
        let legacy_json = r#"{"browser":"Chrome","window_index":1,"tab_index":1,"title":"Home","url":"https://example.com","is_active":false}"#;
        let legacy: BrowserTab =
            serde_json::from_str(legacy_json).expect("deserialize legacy BrowserTab");
        assert!(!legacy.is_private);
    }

    #[test]
    fn parses_five_column_and_six_column_incognito_outputs() {
        let raw = "\
1\t1\t0\t0\tNormal Tab\thttps://example.com/normal
1\t2\t1\t1\tIncognito\tTab Title\thttps://secret.example.com/vault
2\t1\t0\ttrue\tPrivate Start\thttps://example.com/start
2\t2\t0\tfalse\tRegular Arc\thttps://example.com/arc
3\t1\t0\tLegacy Five Col\thttps://example.com/legacy
3\t2\t0\t1\t\thttps://example.com/untitled-private
3\t3\t0\t1\tPrivate Empty URL\t
3\t4\t0\t1\t\t
";
        let tabs = parse_browser_tabs_output(BrowserKind::Chrome, raw);
        assert_eq!(tabs.len(), 7);

        assert!(!tabs[0].is_private);
        assert_eq!(tabs[0].title, "Normal Tab");
        assert_eq!(tabs[0].url, "https://example.com/normal");

        assert!(tabs[1].is_active);
        assert!(tabs[1].is_private);
        assert_eq!(tabs[1].title, "Incognito\tTab Title");
        assert_eq!(tabs[1].url, "https://secret.example.com/vault");

        assert!(tabs[2].is_private);
        assert_eq!(tabs[2].title, "Private Start");

        assert!(!tabs[3].is_private);
        assert_eq!(tabs[3].title, "Regular Arc");

        assert!(!tabs[4].is_private);
        assert_eq!(tabs[4].title, "Legacy Five Col");
        assert_eq!(tabs[4].url, "https://example.com/legacy");

        assert!(tabs[5].is_private);
        assert_eq!(tabs[5].title, "https://example.com/untitled-private");

        assert!(tabs[6].is_private);
        assert_eq!(tabs[6].title, "Private Empty URL");
        assert_eq!(tabs[6].url, "");
    }

    #[test]
    fn safari_private_title_and_hint_detection_handles_en_and_ja() {
        for priv_title in [
            "Private",
            "Private Browsing",
            "プライベート",
            "プライベートブラウズ",
            "Start Page — Private",
            "Private — Apple",
            "ニュース — プライベート",
            "Safari Private Window",
        ] {
            assert!(
                is_safari_private_title(priv_title),
                "expected Safari private title match: {priv_title}"
            );
        }

        for normal_title in [
            "",
            "Rust Programming Language",
            "GitHub - Private Repo Settings",
            "Apple Support",
        ] {
            assert!(
                !is_safari_private_title(normal_title),
                "expected normal Safari title not to match private: {normal_title}"
            );
        }

        let mut tabs = vec![
            BrowserTab {
                browser: BrowserKind::Safari,
                window_index: 1,
                tab_index: 1,
                title: "Normal Docs".to_string(),
                url: "https://docs.rs".to_string(),
                is_active: true,
                is_private: false,
            },
            BrowserTab {
                browser: BrowserKind::Safari,
                window_index: 2,
                tab_index: 1,
                title: "Secret Page".to_string(),
                url: "https://example.com/secret".to_string(),
                is_active: false,
                is_private: false,
            },
            BrowserTab {
                browser: BrowserKind::Safari,
                window_index: 2,
                tab_index: 2,
                title: "Another Tab In Private Window".to_string(),
                url: "https://example.com/other".to_string(),
                is_active: false,
                is_private: false,
            },
            BrowserTab {
                browser: BrowserKind::Safari,
                window_index: 3,
                tab_index: 1,
                title: "プライベートブラウズ".to_string(),
                url: "".to_string(),
                is_active: false,
                is_private: false,
            },
        ];

        let priv_indices: HashSet<usize> = [2].into_iter().collect();
        apply_safari_private_hints(&mut tabs, &priv_indices, &[]);
        assert!(!tabs[0].is_private);
        assert!(tabs[1].is_private);
        assert!(tabs[2].is_private);
        assert!(tabs[3].is_private);
    }
}
