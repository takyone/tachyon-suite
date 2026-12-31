use std::collections::{HashMap, VecDeque};
use std::ffi::c_void;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::ptr;
use std::sync::{Mutex, OnceLock};
use std::time::Instant;

use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{ClassType, msg_send};
use objc2_app_kit::{
    NSApplicationActivationPolicy, NSBitmapImageRep, NSColorSpaceName, NSGraphicsContext, NSImage,
    NSRunningApplication, NSWorkspace,
};
use objc2_core_foundation::{CFString, CGPoint, CGRect, CGSize};
use objc2_foundation::{NSDictionary, NSMutableDictionary, NSNumber, NSString};
use tachyon_core::fs_safe::{ensure_private_dir, read_regular_file_capped};
use tachyon_core::paths::{TachyonApp, app_cache_dir};
use tachyon_core::process_names::{
    clean_browser_helper_display_name, is_tachyon_or_legacy_bundle_id,
};
use tachyon_core::tcc;

// === Public CoreAudio Process Discovery (zero permissions required) ===
type OSStatus = i32;
type AudioObjectID = u32;

const K_AUDIO_OBJECT_SYSTEM_OBJECT: AudioObjectID = 1;
const K_AUDIO_OBJECT_PROPERTY_SCOPE_GLOBAL: u32 = u32::from_be_bytes(*b"glob");
const K_AUDIO_OBJECT_PROPERTY_ELEMENT_MAIN: u32 = 0;
const K_AUDIO_HARDWARE_PROPERTY_PROCESS_OBJECT_LIST: u32 = u32::from_be_bytes(*b"prs#");
const K_AUDIO_PROCESS_PROPERTY_PID: u32 = u32::from_be_bytes(*b"ppid");
const K_AUDIO_PROCESS_PROPERTY_IS_RUNNING_OUTPUT: u32 = u32::from_be_bytes(*b"piro");

#[repr(C)]
#[derive(Copy, Clone)]
struct AudioObjectPropertyAddress {
    selector: u32,
    scope: u32,
    element: u32,
}

#[link(name = "CoreAudio", kind = "framework")]
unsafe extern "C" {
    fn AudioObjectGetPropertyDataSize(
        in_object_id: AudioObjectID,
        in_address: *const AudioObjectPropertyAddress,
        in_qualifier_data_size: u32,
        in_qualifier_data: *const c_void,
        out_data_size: *mut u32,
    ) -> OSStatus;

    fn AudioObjectGetPropertyData(
        in_object_id: AudioObjectID,
        in_address: *const AudioObjectPropertyAddress,
        in_qualifier_data_size: u32,
        in_qualifier_data: *const c_void,
        io_data_size: *mut u32,
        out_data: *mut c_void,
    ) -> OSStatus;
}

// === Optional Read-Only Accessibility Title/URL Lookup (never prompts!) ===
type AXUIElementRef = *mut c_void;
type CFTypeRef = *const c_void;
type CFArrayRef = *const c_void;
type AXError = i32;

const K_AX_VALUE_CG_SIZE_TYPE: u32 = 2;

#[link(name = "ApplicationServices", kind = "framework")]
unsafe extern "C" {
    fn AXUIElementCreateApplication(pid: i32) -> AXUIElementRef;
    fn AXUIElementCopyAttributeValue(
        element: AXUIElementRef,
        attribute: *const CFString,
        value: *mut CFTypeRef,
    ) -> AXError;
    fn AXUIElementCopyParameterizedAttributeValue(
        element: AXUIElementRef,
        parameterized_attribute: *const CFString,
        parameter: CFTypeRef,
        result: *mut CFTypeRef,
    ) -> AXError;
    fn AXUIElementPerformAction(element: AXUIElementRef, action: *const CFString) -> AXError;
    fn AXValueGetValue(value: CFTypeRef, the_type: u32, value_ptr: *mut c_void) -> bool;
}

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    fn CFRelease(cf: CFTypeRef);
    fn CFRetain(cf: CFTypeRef) -> CFTypeRef;
    fn CFGetTypeID(cf: CFTypeRef) -> usize;
    fn CFStringGetTypeID() -> usize;
    fn CFURLGetTypeID() -> usize;
    fn CFURLGetString(an_url: CFTypeRef) -> *const CFString;
    fn CFArrayGetTypeID() -> usize;
    fn CFArrayGetCount(the_array: CFArrayRef) -> isize;
    fn CFArrayGetValueAtIndex(the_array: CFArrayRef, idx: isize) -> CFTypeRef;
}

// === Native HID System Media Key Dispatch ===
type CGEventRef = *mut c_void;
const K_CG_HID_EVENT_TAP: u32 = 0;
const NX_KEYTYPE_PLAY: isize = 16;
const NX_KEYTYPE_NEXT: isize = 17;
const NX_KEYTYPE_PREVIOUS: isize = 18;

#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    fn CGEventPost(tap: u32, event: CGEventRef);
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MediaSource {
    None,
    AppleMusic,
    Spotify,
    WebApp,
    Safari,
    Chrome,
    CoreAudioApp,
}

#[derive(Debug, Clone)]
pub struct NowPlayingState {
    pub source: MediaSource,
    pub title: String,
    pub artist: String,
    pub album: String,
    pub app_name: String,
    pub bundle_id: String,
    pub pid: i32,
    pub is_playing: bool,
    pub elapsed_secs: f64,
    pub duration_secs: f64,
    pub artwork_key: String,
    pub artwork_bytes: Option<Vec<u8>>,
    pub accent_rgb: (f64, f64, f64),
    pub media_url: String,
}

impl Default for NowPlayingState {
    fn default() -> Self {
        Self {
            source: MediaSource::None,
            title: String::new(),
            artist: String::new(),
            album: String::new(),
            app_name: String::new(),
            bundle_id: String::new(),
            pid: 0,
            is_playing: false,
            elapsed_secs: 0.0,
            duration_secs: 0.0,
            artwork_key: String::new(),
            artwork_bytes: None,
            accent_rgb: (0.36, 0.88, 0.82),
            media_url: String::new(),
        }
    }
}

impl NowPlayingState {
    pub fn has_track(&self) -> bool {
        self.source != MediaSource::None && !self.title.is_empty()
    }

    pub fn subtitle(&self) -> String {
        if !self.artist.is_empty() && !self.album.is_empty() && self.album != self.artist {
            format!("{} — {}", self.artist, self.album)
        } else if !self.artist.is_empty() {
            self.artist.clone()
        } else if !self.app_name.is_empty() {
            self.app_name.clone()
        } else {
            String::new()
        }
    }

    pub fn list_subtitle(&self) -> String {
        if !self.artist.is_empty()
            && !self.app_name.is_empty()
            && !self.artist.eq_ignore_ascii_case(&self.app_name)
        {
            format!("{} · {}", self.artist, self.app_name)
        } else if !self.artist.is_empty() {
            self.artist.clone()
        } else {
            self.app_name.clone()
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlayingProcess {
    pub pid: i32,
    pub bundle_id: String,
    pub app_name: String,
    pub bundle_path: Option<String>,
}

#[derive(Debug, Clone)]
struct RunningAppInfo {
    pid: i32,
    bundle_id: String,
    localized_name: String,
    bundle_path: Option<String>,
    is_regular: bool,
    is_accessory: bool,
}

fn snapshot_running_apps() -> Vec<RunningAppInfo> {
    let apps = NSWorkspace::sharedWorkspace().runningApplications();
    let mut out = Vec::with_capacity(apps.len());
    for app in apps.iter() {
        let Some(bundle_id) = app.bundleIdentifier().map(|s| s.to_string()) else {
            continue;
        };
        let localized_name = app
            .localizedName()
            .map(|s| s.to_string())
            .unwrap_or_default();
        let bundle_path = if bundle_id.starts_with("com.apple.Safari.WebApp.") {
            app.bundleURL()
                .and_then(|u| u.path())
                .map(|p| p.to_string())
        } else {
            None
        };
        let policy = app.activationPolicy();
        out.push(RunningAppInfo {
            pid: app.processIdentifier(),
            bundle_id,
            localized_name,
            bundle_path,
            is_regular: policy == NSApplicationActivationPolicy::Regular,
            is_accessory: policy == NSApplicationActivationPolicy::Accessory,
        });
    }
    out
}

fn is_webkit_bundle(bundle_id: &str) -> bool {
    bundle_id.starts_with("com.apple.WebKit.")
}

fn is_webkit_boundary(ch: char) -> bool {
    matches!(ch, ' ' | 'の' | '(' | '（' | ':' | '—' | '–' | '-')
}

fn strip_webkit_suffix(name: &str) -> Option<String> {
    let trimmed = name.trim();
    let cleaned = clean_browser_helper_display_name(trimmed);
    if !cleaned.is_empty() && cleaned != trimmed {
        return Some(cleaned);
    }
    if let Some(prefix) = trimmed.strip_suffix(" Media") {
        let p = prefix.trim();
        if !p.is_empty() {
            return Some(p.to_string());
        }
    }
    None
}

fn extract_parenthesized_host(name: &str) -> Option<&str> {
    for (open, close) in [('（', '）'), ('(', ')')] {
        if let Some(rest) = name.strip_suffix(close) {
            if let Some(start) = rest.rfind(open) {
                let inner = rest[start + open.len_utf8()..].trim();
                if !inner.is_empty() {
                    return Some(inner);
                }
            }
        }
    }
    None
}

fn resolve_webkit_host_app<'a>(
    helper_name: &str,
    helper_bundle_id: &str,
    running_apps: &'a [RunningAppInfo],
) -> Option<&'a RunningAppInfo> {
    let is_wk = is_webkit_bundle(helper_bundle_id);
    let stripped = strip_webkit_suffix(helper_name);
    if !is_wk && stripped.is_none() {
        return None;
    }

    let find_exact = |candidate: &str| -> Option<&'a RunningAppInfo> {
        running_apps
            .iter()
            .filter(|a| {
                !is_webkit_bundle(&a.bundle_id)
                    && (a.is_regular || a.is_accessory)
                    && a.localized_name == candidate
            })
            .max_by_key(|a| a.is_regular)
    };

    if let Some(ref candidate) = stripped {
        if let Some(host) = find_exact(candidate) {
            return Some(host);
        }
        if let Some(inner) = extract_parenthesized_host(candidate) {
            if let Some(host) = find_exact(inner) {
                return Some(host);
            }
        }
    }

    if is_wk {
        let best_prefix = running_apps
            .iter()
            .filter(|a| {
                !is_webkit_bundle(&a.bundle_id)
                    && (a.is_regular || a.is_accessory)
                    && !a.localized_name.is_empty()
                    && helper_name.starts_with(&a.localized_name)
                    && helper_name[a.localized_name.len()..]
                        .chars()
                        .next()
                        .is_some_and(is_webkit_boundary)
            })
            .max_by_key(|a| (a.is_regular, a.localized_name.len()));
        if let Some(host) = best_prefix {
            return Some(host);
        }

        if helper_name.starts_with("Safari") {
            return running_apps
                .iter()
                .find(|a| a.bundle_id == "com.apple.Safari");
        }
    }

    None
}

pub fn source_priority(proc: &PlayingProcess) -> u8 {
    if matches!(
        proc.bundle_id.as_str(),
        "com.apple.Music" | "com.spotify.client"
    ) {
        return 0;
    }
    if is_music_oriented_app(proc) {
        return 1;
    }
    if proc.bundle_id.starts_with("com.apple.Safari.WebApp.") {
        return 2;
    }
    if matches!(
        proc.bundle_id.as_str(),
        "com.apple.Safari"
            | "com.google.Chrome"
            | "company.thebrowser.Browser"
            | "com.brave.Browser"
            | "org.mozilla.firefox"
    ) {
        return 3;
    }
    4
}

fn is_music_oriented_app(proc: &PlayingProcess) -> bool {
    let lower_name = proc.app_name.to_lowercase();
    if [
        "yt music",
        "youtube music",
        "spotify",
        "soundcloud",
        "tidal",
        "amazon music",
        "apple music",
        "deezer",
        "qobuz",
        "radiko",
        "swinsian",
        "plexamp",
        "iina",
        "vlc",
    ]
    .iter()
    .any(|kw| lower_name.contains(kw))
    {
        return true;
    }

    if let Some(url) = proc
        .bundle_path
        .as_deref()
        .and_then(read_webapp_manifest_start_url)
    {
        let u = url.to_lowercase();
        return u.contains("music.youtube.com")
            || u.contains("open.spotify.com")
            || u.contains("music.apple.com")
            || u.contains("soundcloud.com")
            || u.contains("tidal.com")
            || u.contains("music.amazon.");
    }
    false
}

fn read_webapp_manifest_start_url(bundle_path: &str) -> Option<String> {
    let plist_path = Path::new(bundle_path).join("Contents").join("Info.plist");
    let ns_path = NSString::from_str(plist_path.to_str()?);
    let dict: Option<Retained<NSDictionary<AnyObject, AnyObject>>> = unsafe {
        msg_send![
            NSDictionary::<AnyObject, AnyObject>::class(),
            dictionaryWithContentsOfFile: &*ns_path
        ]
    };
    let dict = dict?;
    let manifest_key = NSString::from_str("Manifest");
    let manifest_obj: Option<Retained<AnyObject>> =
        unsafe { msg_send![&*dict, objectForKey: &*manifest_key] };
    let manifest_obj = manifest_obj?;
    let is_dict: bool = unsafe {
        msg_send![&*manifest_obj, isKindOfClass: NSDictionary::<AnyObject, AnyObject>::class()]
    };
    if !is_dict {
        return None;
    }
    let url_key = NSString::from_str("start_url");
    let url_obj: Option<Retained<AnyObject>> =
        unsafe { msg_send![&*manifest_obj, objectForKey: &*url_key] };
    let url_obj = url_obj?;
    let is_str: bool = unsafe { msg_send![&*url_obj, isKindOfClass: NSString::class()] };
    if is_str {
        let s: &NSString = unsafe { &*(Retained::as_ptr(&url_obj) as *const NSString) };
        Some(s.to_string())
    } else {
        None
    }
}

#[derive(Debug, Default)]
struct AxWebAppInfo {
    window_title: Option<String>,
    web_title: Option<String>,
    web_url: Option<String>,
    bar_title: Option<String>,
    bar_artist: Option<String>,
    bar_album: Option<String>,
    bar_elapsed: f64,
    bar_duration: f64,
    /// Live playback state read from player bar button (`Some(true)` = Pause button shown = playing,
    /// `Some(false)` = Play button shown = paused).
    bar_is_playing: Option<bool>,
}

unsafe fn ax_copy_string_or_url(el: AXUIElementRef, attr: &CFString) -> Option<String> {
    let mut val: CFTypeRef = ptr::null();
    let err = unsafe { AXUIElementCopyAttributeValue(el, attr as *const CFString, &mut val) };
    if err != 0 || val.is_null() {
        return None;
    }
    let tid = unsafe { CFGetTypeID(val) };
    let out = if tid == unsafe { CFStringGetTypeID() } {
        let s = unsafe { &*(val as *const CFString) }.to_string();
        if s.trim().is_empty() { None } else { Some(s) }
    } else if tid == unsafe { CFURLGetTypeID() } {
        let s_ptr = unsafe { CFURLGetString(val) };
        if s_ptr.is_null() {
            None
        } else {
            let s = unsafe { &*s_ptr }.to_string();
            if s.trim().is_empty() { None } else { Some(s) }
        }
    } else {
        None
    };
    unsafe { CFRelease(val) };
    out
}

/// Execute WebKit's native `AXUIElementsForSearchPredicate` parameterized query directly inside
/// the target process (1 IPC round-trip instead of walking thousands of DOM nodes!).
/// Returns retained `AXUIElementRef`s that the caller must `CFRelease`.
unsafe fn ax_webkit_search_elements(
    web_area: AXUIElementRef,
    search_key: &str,
    direction: &str,
    limit: i64,
) -> Vec<AXUIElementRef> {
    let dict = NSMutableDictionary::<NSString, AnyObject>::new();
    unsafe {
        let k_key = NSString::from_str("AXSearchKey");
        let v_key = NSString::from_str(search_key);
        let _: () = msg_send![&dict, setObject: &*v_key, forKey: &*k_key];

        let k_dir = NSString::from_str("AXDirection");
        let v_dir = NSString::from_str(direction);
        let _: () = msg_send![&dict, setObject: &*v_dir, forKey: &*k_dir];

        let k_lim = NSString::from_str("AXResultsLimit");
        let v_lim = NSNumber::new_i64(limit);
        let _: () = msg_send![&dict, setObject: &*v_lim, forKey: &*k_lim];

        let k_imm = NSString::from_str("AXImmediateDescendantsOnly");
        let v_imm = NSNumber::new_bool(false);
        let _: () = msg_send![&dict, setObject: &*v_imm, forKey: &*k_imm];

        let attr = CFString::from_str("AXUIElementsForSearchPredicate");
        let mut res: CFTypeRef = ptr::null();
        let err = AXUIElementCopyParameterizedAttributeValue(
            web_area,
            &*attr as *const CFString,
            Retained::as_ptr(&dict) as CFTypeRef,
            &mut res,
        );
        if err != 0 || res.is_null() {
            return Vec::new();
        }
        let mut out = Vec::new();
        if CFGetTypeID(res) == CFArrayGetTypeID() {
            let count = CFArrayGetCount(res);
            for i in 0..count {
                let item = CFArrayGetValueAtIndex(res, i);
                if !item.is_null() {
                    out.push(CFRetain(item) as AXUIElementRef);
                }
            }
        }
        CFRelease(res);
        out
    }
}

/// Inspect element's own DOM ID/classes first, and ONLY walk AXParent (up to `max_hops`)
/// if needed — avoiding unnecessary cross-process IPC round-trips!
unsafe fn ax_ancestor_player_context(
    el: AXUIElementRef,
    max_hops: usize,
) -> (Option<String>, Vec<String>, bool) {
    let dom_id_key = CFString::from_str("AXDOMIdentifier");
    let dom_cls_key = CFString::from_str("AXDOMClassList");

    let mut combined_id = unsafe { ax_copy_string_or_url(el, &dom_id_key) };
    let mut combined_classes = unsafe { ax_copy_string_array(el, &dom_cls_key) };
    let mut in_bar = is_player_bar_container(combined_id.as_deref(), &combined_classes);

    // Fast path: element itself already has an unambiguous player button ID or class!
    if combined_id.as_deref() == Some("play-pause-button")
        || combined_classes.iter().any(|c| {
            matches!(
                c.as_str(),
                "ytp-play-button"
                    | "ytp-next-button"
                    | "ytp-prev-button"
                    | "play-pause-button"
                    | "next-button"
                    | "previous-button"
                    | "playControl"
            )
        })
    {
        return (combined_id, combined_classes, true);
    }

    let parent_key = CFString::from_str("AXParent");
    let mut cur = unsafe { CFRetain(el as CFTypeRef) as AXUIElementRef };
    for _ in 0..max_hops {
        let mut parent: CFTypeRef = ptr::null();
        let err = unsafe {
            AXUIElementCopyAttributeValue(cur, &*parent_key as *const CFString, &mut parent)
        };
        unsafe { CFRelease(cur as CFTypeRef) };
        if err != 0 || parent.is_null() {
            break;
        }
        let p_el = parent as AXUIElementRef;
        let p_id = unsafe { ax_copy_string_or_url(p_el, &dom_id_key) };
        let p_cls = unsafe { ax_copy_string_array(p_el, &dom_cls_key) };
        if p_id.as_deref() == Some("play-pause-button")
            || (combined_id.is_none() && p_id.is_some())
        {
            combined_id = p_id.clone();
        }
        if is_player_bar_container(p_id.as_deref(), &p_cls) {
            in_bar = true;
        }
        for c in p_cls {
            if !combined_classes.contains(&c) {
                combined_classes.push(c);
            }
        }
        cur = p_el;
        if in_bar && combined_id.as_deref() == Some("play-pause-button") {
            unsafe { CFRelease(cur as CFTypeRef) };
            return (combined_id, combined_classes, true);
        }
    }
    (combined_id, combined_classes, in_bar)
}

/// Fast single-IPC label read for a button element (checks AXDescription first;
/// only falls back to AXTitle / AXHelp if empty).
unsafe fn ax_fast_button_label(
    el: AXUIElementRef,
    desc_key: &CFString,
    title_key: &CFString,
    help_key: &CFString,
) -> Option<String> {
    unsafe {
        ax_copy_string_or_url(el, desc_key)
            .or_else(|| ax_copy_string_or_url(el, title_key))
            .or_else(|| ax_copy_string_or_url(el, help_key))
    }
}

/// Returns `false` ONLY when `AXSize` succeeds and reports an effectively collapsed/hidden
/// element (`width < 1.0 || height < 1.0`). When `AXSize` is unavailable, returns `true`.
unsafe fn ax_is_non_zero_size(el: AXUIElementRef) -> bool {
    let size_key = CFString::from_str("AXSize");
    let mut val: CFTypeRef = ptr::null();
    let err = unsafe { AXUIElementCopyAttributeValue(el, &*size_key as *const CFString, &mut val) };
    if err != 0 || val.is_null() {
        return true;
    }
    let mut sz = CGSize::new(0.0, 0.0);
    let ok = unsafe {
        AXValueGetValue(
            val,
            K_AX_VALUE_CG_SIZE_TYPE,
            &mut sz as *mut CGSize as *mut c_void,
        )
    };
    unsafe { CFRelease(val) };
    if ok {
        sz.width >= 1.0 && sz.height >= 1.0
    } else {
        true
    }
}

/// Extract visible text from a WebKit AX element (`AXHeading`, `AXLink`, `AXStaticText`, etc.),
/// checking `AXValue` / `AXTitle` / `AXDescription` first and descending up to `max_depth`
/// into immediate children if the container itself exposes no text directly.
unsafe fn ax_extract_element_text(el: AXUIElementRef, max_depth: u8) -> Option<String> {
    let val_key = CFString::from_str("AXValue");
    let title_key = CFString::from_str("AXTitle");
    let desc_key = CFString::from_str("AXDescription");
    if let Some(s) = unsafe {
        ax_copy_string_or_url(el, &val_key)
            .or_else(|| ax_copy_string_or_url(el, &title_key))
            .or_else(|| ax_copy_string_or_url(el, &desc_key))
    } {
        let trimmed = s.trim();
        if !trimmed.is_empty() {
            return Some(trimmed.to_string());
        }
    }
    if max_depth == 0 {
        return None;
    }
    let children_key = CFString::from_str("AXChildren");
    let mut kids: CFTypeRef = ptr::null();
    let err =
        unsafe { AXUIElementCopyAttributeValue(el, &*children_key as *const CFString, &mut kids) };
    if err != 0 || kids.is_null() {
        return None;
    }
    let mut parts: Vec<String> = Vec::new();
    if unsafe { CFGetTypeID(kids) == CFArrayGetTypeID() } {
        let count = unsafe { CFArrayGetCount(kids) }.min(8);
        for i in 0..count {
            let child = unsafe { CFArrayGetValueAtIndex(kids, i) };
            if !child.is_null() {
                if let Some(t) =
                    unsafe { ax_extract_element_text(child as AXUIElementRef, max_depth - 1) }
                {
                    if !parts.contains(&t) {
                        parts.push(t);
                    }
                }
            }
        }
    }
    unsafe { CFRelease(kids) };
    if parts.is_empty() {
        None
    } else {
        Some(parts.join(" ").trim().to_string())
    }
}

/// Fast play/pause state detection on an already-located `AXWebArea`.
/// Checks button label FIRST (1 IPC) and skips all unrelated buttons immediately -> ~10ms total!
unsafe fn ax_detect_playing_in_web_area(
    wa: AXUIElementRef,
    prefer_bottom_first: bool,
) -> Option<bool> {
    let desc_key = CFString::from_str("AXDescription");
    let title_key = CFString::from_str("AXTitle");
    let help_key = CFString::from_str("AXHelp");

    let passes: [(&str, i64); 2] = if prefer_bottom_first {
        [("AXDirectionPrevious", 65), ("AXDirectionNext", 30)]
    } else {
        [("AXDirectionNext", 35), ("AXDirectionPrevious", 65)]
    };

    let mut best_score = 0i32;
    let mut best_state: Option<bool> = None;

    for (dir, lim) in passes {
        let is_tail = dir == "AXDirectionPrevious";
        let btns = unsafe { ax_webkit_search_elements(wa, "AXButtonSearchKey", dir, lim) };
        for (idx, el) in btns.into_iter().enumerate() {
            if best_score < 115 {
                // 1 IPC label check filters out ~95% of unrelated page buttons immediately!
                if let Some(label) =
                    unsafe { ax_fast_button_label(el, &desc_key, &title_key, &help_key) }
                {
                    if let Some(st_playing) = classify_play_pause_label(&label) {
                        let (dom_id, dom_classes, in_bar) =
                            unsafe { ax_ancestor_player_context(el, 3) };
                        let mut score = score_transport_candidate(
                            TransportAction::Pause,
                            st_playing,
                            in_bar,
                            "AXButton",
                            dom_id.as_deref(),
                            &dom_classes,
                            &label,
                        );
                        // In YT Music / bottom-bar apps, player bar Play/Pause is always in the
                        // very first ~12 buttons from the end (`AXDirectionPrevious`).
                        if score > 0 && is_tail && idx < 14 {
                            score += 25;
                        }
                        if score > best_score {
                            best_score = score;
                            best_state = Some(st_playing);
                        }
                    }
                }
            }
            unsafe { CFRelease(el as CFTypeRef) };
        }
        if best_score >= 110 {
            break;
        }
    }

    if best_score >= 80 { best_state } else { None }
}

fn parse_clock_secs(s: &str) -> Option<f64> {
    let parts: Vec<&str> = s.trim().split(':').collect();
    match parts.as_slice() {
        [m, sec] => {
            let m: f64 = m.parse().ok()?;
            let sec: f64 = sec.parse().ok()?;
            Some(m * 60.0 + sec)
        }
        [h, m, sec] => {
            let h: f64 = h.parse().ok()?;
            let m: f64 = m.parse().ok()?;
            let sec: f64 = sec.parse().ok()?;
            Some(h * 3600.0 + m * 60.0 + sec)
        }
        _ => None,
    }
}

fn is_year_like(s: &str) -> bool {
    let t = s.trim().trim_end_matches('年');
    t.len() == 4 && t.chars().all(|c| c.is_ascii_digit())
}

/// Parse YT Music's bottom `<ytmusic-player-bar>` tail static texts (from `AXDirectionPrevious`),
/// anchored on the `"M:SS / M:SS"` duration clock:
/// e.g. `["2020年", " • ", "HELP EVER HURT NEVER", " • ", "藤井 風", "死ぬのがいいわ", "0:43 / 3:06"]`
/// -> `(title, artist, album, elapsed_secs, duration_secs)`.
pub fn parse_ytmusic_player_bar_texts(
    tail_texts: &[String],
) -> Option<(String, Option<String>, Option<String>, f64, f64)> {
    // Locate the first "M:SS / M:SS" timestamp in the bottom player bar
    let (clock_idx, elapsed, duration) = tail_texts.iter().enumerate().find_map(|(i, s)| {
        let (left, right) = s.split_once('/')?;
        let e = parse_clock_secs(left)?;
        let d = parse_clock_secs(right)?;
        if d > 0.0 { Some((i, e, d)) } else { None }
    })?;

    if clock_idx == 0 {
        return None;
    }

    // Collect meaningful non-separator tokens preceding the clock (reverse order -> DOM order!)
    let mut parts: Vec<String> = Vec::new();
    for s in tail_texts[..clock_idx].iter().rev() {
        let t = s.trim();
        if t.is_empty() || matches!(t, "•" | "・" | "·" | "-") {
            continue;
        }
        parts.push(t.to_string());
    }

    let title = parts.first()?.clone();
    let artist = parts.get(1).cloned().filter(|s| !is_year_like(s));
    let album = parts.get(2).cloned().filter(|s| !is_year_like(s));
    Some((title, artist, album, elapsed, duration))
}

/// Optional read-only AX lookup for Safari Web App window title, `AXWebArea` URL/Title,
/// and (when available) the player bar's live track title & artist (e.g. `ytmusic-player-bar`).
/// Uses WebKit's native `AXUIElementsForSearchPredicate` for ~2ms extraction!
fn try_read_ax_webapp_info(pid: i32) -> Option<AxWebAppInfo> {
    if !tcc::is_accessibility_trusted() {
        return None;
    }
    unsafe {
        let app_el = AXUIElementCreateApplication(pid);
        if app_el.is_null() {
            return None;
        }

        let focused_key = CFString::from_str("AXFocusedWindow");
        let main_key = CFString::from_str("AXMainWindow");
        let windows_key = CFString::from_str("AXWindows");
        let title_key = CFString::from_str("AXTitle");
        let value_key = CFString::from_str("AXValue");
        let role_key = CFString::from_str("AXRole");
        let url_key = CFString::from_str("AXURL");
        let children_key = CFString::from_str("AXChildren");

        // Locate primary window
        let mut root_win: AXUIElementRef = ptr::null_mut();
        for key in [&focused_key, &main_key] {
            let mut win: CFTypeRef = ptr::null();
            let err = AXUIElementCopyAttributeValue(app_el, &**key as *const CFString, &mut win);
            if err == 0 && !win.is_null() {
                root_win = win as AXUIElementRef;
                break;
            }
        }
        if root_win.is_null() {
            let mut arr: CFTypeRef = ptr::null();
            let err =
                AXUIElementCopyAttributeValue(app_el, &*windows_key as *const CFString, &mut arr);
            if err == 0 && !arr.is_null() {
                if CFGetTypeID(arr) == CFArrayGetTypeID() && CFArrayGetCount(arr) > 0 {
                    let first = CFArrayGetValueAtIndex(arr, 0);
                    if !first.is_null() {
                        root_win = CFRetain(first) as AXUIElementRef;
                    }
                }
                CFRelease(arr);
            }
        }
        CFRelease(app_el as CFTypeRef);

        if root_win.is_null() {
            return None;
        }

        let mut info = AxWebAppInfo::default();
        info.window_title = ax_copy_string_or_url(root_win, &title_key);

        // Locate AXWebArea via BFS (up to depth 12, 200 nodes)
        let mut queue: VecDeque<(AXUIElementRef, u8)> = VecDeque::new();
        queue.push_back((root_win, 0));
        let mut visited = 0usize;
        let mut web_area: Option<AXUIElementRef> = None;

        while let Some((el, depth)) = queue.pop_front() {
            visited += 1;
            let role = ax_copy_string_or_url(el, &role_key);
            if role.as_deref() == Some("AXWebArea") {
                info.web_title = ax_copy_string_or_url(el, &title_key);
                info.web_url = ax_copy_string_or_url(el, &url_key);
                web_area = Some(el);
                break;
            }

            if depth < 12 && visited < 200 {
                let mut kids: CFTypeRef = ptr::null();
                let err = AXUIElementCopyAttributeValue(
                    el,
                    &*children_key as *const CFString,
                    &mut kids,
                );
                if err == 0 && !kids.is_null() {
                    if CFGetTypeID(kids) == CFArrayGetTypeID() {
                        let count = CFArrayGetCount(kids).min(20);
                        for i in 0..count {
                            let child = CFArrayGetValueAtIndex(kids, i);
                            if !child.is_null() {
                                queue.push_back((CFRetain(child) as AXUIElementRef, depth + 1));
                            }
                        }
                    }
                    CFRelease(kids);
                }
            }
            CFRelease(el as CFTypeRef);
        }

        while let Some((el, _)) = queue.pop_front() {
            CFRelease(el as CFTypeRef);
        }

        // Fast native WebKit reverse search from the bottom of AXWebArea for <ytmusic-player-bar>
        // (anchored on the "M:SS / M:SS" clock -> works on Home, Artist, Library, EVERY page!)
        if let Some(wa) = web_area {
            let texts =
                ax_webkit_search_elements(wa, "AXStaticTextSearchKey", "AXDirectionPrevious", 14);
            let mut tail_vals = Vec::with_capacity(texts.len());
            for el in texts {
                let txt = ax_copy_string_or_url(el, &value_key)
                    .or_else(|| ax_copy_string_or_url(el, &title_key))
                    .unwrap_or_default();
                tail_vals.push(txt);
                CFRelease(el as CFTypeRef);
            }
            if let Some((t, a, al, elapsed, dur)) = parse_ytmusic_player_bar_texts(&tail_vals) {
                info.bar_title = Some(t);
                info.bar_artist = a;
                info.bar_album = al;
                info.bar_elapsed = elapsed;
                info.bar_duration = dur;
            }

            // Fast live playback state check (~8ms — short-circuits on label first!)
            info.bar_is_playing = ax_detect_playing_in_web_area(wa, true);

            CFRelease(wa as CFTypeRef);
        }

        if info.window_title.is_some()
            || info.web_title.is_some()
            || info.web_url.is_some()
            || info.bar_title.is_some()
            || info.bar_is_playing.is_some()
        {
            Some(info)
        } else {
            None
        }
    }
}

// === Cached Public Track Metadata & Square Album Cover Lookup ===
#[derive(Debug, Clone)]
struct MusicLookupResult {
    title: Option<String>,
    artist: Option<String>,
    album: Option<String>,
    artwork_url: Option<String>,
}

static MUSIC_META_CACHE: OnceLock<Mutex<HashMap<String, Option<MusicLookupResult>>>> =
    OnceLock::new();

pub fn percent_encode_query(input: &str) -> String {
    let mut out = String::with_capacity(input.len() * 2);
    for &b in input.as_bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char);
            }
            b' ' => out.push_str("%20"),
            _ => {
                out.push('%');
                let hi = b >> 4;
                let lo = b & 0x0f;
                out.push(if hi < 10 { (b'0' + hi) as char } else { (b'A' + hi - 10) as char });
                out.push(if lo < 10 { (b'0' + lo) as char } else { (b'A' + lo - 10) as char });
            }
        }
    }
    out
}

pub fn clean_topic_author(author: &str) -> String {
    let trimmed = author.trim();
    for suffix in [" - Topic", " - トピック", "VEVO"] {
        if let Some(base) = trimmed.strip_suffix(suffix) {
            let b = base.trim();
            if !b.is_empty() {
                return b.to_string();
            }
        }
    }
    trimmed.to_string()
}

fn fetch_youtube_oembed(yt_id: &str) -> Option<(String, String, String)> {
    let url = format!(
        "https://www.youtube.com/oembed?url=https://www.youtube.com/watch?v={yt_id}&format=json"
    );
    let bytes = fetch_https_bytes(&url)?;
    let val: serde_json::Value = serde_json::from_slice(&bytes).ok()?;
    let title = val.get("title")?.as_str()?.trim().to_string();
    let author = val
        .get("author_name")
        .and_then(|v| v.as_str())
        .map(clean_topic_author)
        .unwrap_or_default();
    let thumb = val
        .get("thumbnail_url")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    Some((title, author, thumb))
}

fn fetch_itunes_square_artwork(term: &str) -> Option<MusicLookupResult> {
    let trimmed = term.trim();
    if trimmed.is_empty() {
        return None;
    }
    let encoded = percent_encode_query(trimmed);
    let url = format!(
        "https://itunes.apple.com/search?term={encoded}&media=music&country=JP&limit=1"
    );
    let bytes = fetch_https_bytes(&url)?;
    let val: serde_json::Value = serde_json::from_slice(&bytes).ok()?;
    let first = val.get("results")?.as_array()?.first()?;
    let art_100 = first.get("artworkUrl100").and_then(|v| v.as_str())?;
    let art_300 = art_100.replace("100x100bb", "300x300bb");
    Some(MusicLookupResult {
        title: first
            .get("trackName")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string()),
        artist: first
            .get("artistName")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string()),
        album: first
            .get("collectionName")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string()),
        artwork_url: Some(art_300),
    })
}

fn lookup_music_metadata_cached(
    raw_title: &str,
    raw_artist: &str,
    yt_id: Option<&str>,
) -> Option<MusicLookupResult> {
    let cache_key = format!(
        "{}|{}|{}",
        raw_title.trim(),
        raw_artist.trim(),
        yt_id.unwrap_or("")
    );
    if cache_key == "||" {
        return None;
    }

    let cache = MUSIC_META_CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    if let Ok(guard) = cache.lock() {
        if let Some(hit) = guard.get(&cache_key) {
            return hit.clone();
        }
    }

    let mut best_title = raw_title.trim().to_string();
    let mut best_artist = raw_artist.trim().to_string();
    let mut fallback_thumb: Option<String> = yt_id.map(|id| {
        format!("https://i.ytimg.com/vi/{id}/hqdefault.jpg")
    });

    // 1. If we have a YouTube video ID (e.g. from AXWebArea AXURL), oEmbed gives exact track + artist
    if let Some(id) = yt_id {
        if let Some((oe_title, oe_author, oe_thumb)) = fetch_youtube_oembed(id) {
            if best_title.is_empty() || best_title.eq_ignore_ascii_case("YT Music") {
                best_title = oe_title;
            }
            if best_artist.is_empty()
                || best_artist.eq_ignore_ascii_case("YouTube Music")
                || best_artist.eq_ignore_ascii_case("YouTube")
            {
                best_artist = oe_author;
            }
            if !oe_thumb.is_empty() {
                fallback_thumb = Some(oe_thumb);
            }
        }
    }

    // 2. Fetch crisp square 300x300 official album artwork via Apple's public iTunes Search API
    let query = if !best_artist.is_empty()
        && !best_artist.eq_ignore_ascii_case("YouTube Music")
        && !best_artist.eq_ignore_ascii_case("YouTube")
        && !best_artist.eq_ignore_ascii_case("Web App")
    {
        format!("{best_title} {best_artist}")
    } else {
        best_title.clone()
    };

    let result = if let Some(mut itunes) = fetch_itunes_square_artwork(&query) {
        if !best_title.is_empty() {
            itunes.title = Some(best_title);
        }
        if !best_artist.is_empty()
            && !best_artist.eq_ignore_ascii_case("YouTube Music")
            && !best_artist.eq_ignore_ascii_case("YouTube")
            && itunes.artist.is_none()
        {
            itunes.artist = Some(best_artist);
        }
        Some(itunes)
    } else if fallback_thumb.is_some() || !best_title.is_empty() {
        Some(MusicLookupResult {
            title: (!best_title.is_empty()).then_some(best_title),
            artist: (!best_artist.is_empty()).then_some(best_artist),
            album: None,
            artwork_url: fallback_thumb,
        })
    } else {
        None
    };

    if let Some(ref found) = result {
        if let Ok(mut guard) = cache.lock() {
            if guard.len() > 128 {
                guard.clear();
            }
            guard.insert(cache_key, Some(found.clone()));
        }
    }
    result
}

/// Discover any app currently outputting audio via public CoreAudio `kAudioProcessPropertyIsRunningOutput`.
pub fn discover_playing_audio_apps() -> Vec<PlayingProcess> {
    let addr = AudioObjectPropertyAddress {
        selector: K_AUDIO_HARDWARE_PROPERTY_PROCESS_OBJECT_LIST,
        scope: K_AUDIO_OBJECT_PROPERTY_SCOPE_GLOBAL,
        element: K_AUDIO_OBJECT_PROPERTY_ELEMENT_MAIN,
    };

    let mut data_size: u32 = 0;
    let st = unsafe {
        AudioObjectGetPropertyDataSize(
            K_AUDIO_OBJECT_SYSTEM_OBJECT,
            &addr,
            0,
            ptr::null(),
            &mut data_size,
        )
    };
    if st != 0 || data_size == 0 {
        return Vec::new();
    }

    let count = data_size as usize / std::mem::size_of::<AudioObjectID>();
    let mut ids = vec![0u32; count];
    let st2 = unsafe {
        AudioObjectGetPropertyData(
            K_AUDIO_OBJECT_SYSTEM_OBJECT,
            &addr,
            0,
            ptr::null(),
            &mut data_size,
            ids.as_mut_ptr() as *mut c_void,
        )
    };
    if st2 != 0 {
        return Vec::new();
    }

    let mut playing_pids = Vec::new();
    let pid_addr = AudioObjectPropertyAddress {
        selector: K_AUDIO_PROCESS_PROPERTY_PID,
        scope: K_AUDIO_OBJECT_PROPERTY_SCOPE_GLOBAL,
        element: K_AUDIO_OBJECT_PROPERTY_ELEMENT_MAIN,
    };
    let run_addr = AudioObjectPropertyAddress {
        selector: K_AUDIO_PROCESS_PROPERTY_IS_RUNNING_OUTPUT,
        scope: K_AUDIO_OBJECT_PROPERTY_SCOPE_GLOBAL,
        element: K_AUDIO_OBJECT_PROPERTY_ELEMENT_MAIN,
    };

    for obj_id in ids {
        let mut is_running: u32 = 0;
        let mut sz = std::mem::size_of::<u32>() as u32;
        let ok = unsafe {
            AudioObjectGetPropertyData(
                obj_id,
                &run_addr,
                0,
                ptr::null(),
                &mut sz,
                &mut is_running as *mut u32 as *mut c_void,
            )
        };
        if ok != 0 || is_running == 0 {
            continue;
        }
        let mut pid: i32 = 0;
        let mut psz = std::mem::size_of::<i32>() as u32;
        let ok2 = unsafe {
            AudioObjectGetPropertyData(
                obj_id,
                &pid_addr,
                0,
                ptr::null(),
                &mut psz,
                &mut pid as *mut i32 as *mut c_void,
            )
        };
        if ok2 == 0 && pid > 0 {
            playing_pids.push(pid);
        }
    }

    if playing_pids.is_empty() {
        return Vec::new();
    }

    let mut out = Vec::new();
    let running_apps = snapshot_running_apps();

    for pid in playing_pids {
        let direct = running_apps.iter().find(|a| a.pid == pid);
        let (bid, name, resolved_pid, bundle_path) = if let Some(info) = direct {
            if let Some(host) =
                resolve_webkit_host_app(&info.localized_name, &info.bundle_id, &running_apps)
            {
                (
                    host.bundle_id.clone(),
                    host.localized_name.clone(),
                    host.pid,
                    host.bundle_path.clone(),
                )
            } else {
                (
                    info.bundle_id.clone(),
                    info.localized_name.clone(),
                    info.pid,
                    info.bundle_path.clone(),
                )
            }
        } else if let Some(app) = NSRunningApplication::runningApplicationWithProcessIdentifier(pid)
        {
            let b = app
                .bundleIdentifier()
                .map(|s| s.to_string())
                .unwrap_or_default();
            let n = app
                .localizedName()
                .map(|s| s.to_string())
                .unwrap_or_default();
            let bp = if b.starts_with("com.apple.Safari.WebApp.") {
                app.bundleURL()
                    .and_then(|u| u.path())
                    .map(|p| p.to_string())
            } else {
                None
            };
            if let Some(host) = resolve_webkit_host_app(&n, &b, &running_apps) {
                (
                    host.bundle_id.clone(),
                    host.localized_name.clone(),
                    host.pid,
                    host.bundle_path.clone(),
                )
            } else {
                let cleaned = clean_browser_helper_display_name(&n);
                let display_name = if cleaned.is_empty() { n } else { cleaned };
                (b, display_name, pid, bp)
            }
        } else {
            continue;
        };

        if !bid.is_empty()
            && !bid.starts_with("com.apple.audio")
            && !is_tachyon_or_legacy_bundle_id(&bid)
            && !out.iter().any(|p: &PlayingProcess| p.bundle_id == bid)
        {
            out.push(PlayingProcess {
                pid: resolved_pid,
                bundle_id: bid,
                app_name: name,
                bundle_path,
            });
        }
    }

    out.sort_by(|a, b| {
        source_priority(a)
            .cmp(&source_priority(b))
            .then_with(|| a.app_name.to_lowercase().cmp(&b.app_name.to_lowercase()))
    });
    out
}

/// Parse `com.apple.Music.playerInfo` or `com.spotify.client.PlaybackStateChanged` notification payload.
pub fn parse_distributed_media_notification(
    source: MediaSource,
    user_info: &NSDictionary<AnyObject, AnyObject>,
) -> Option<NowPlayingState> {
    let get_str = |k: &str| -> String {
        let key = NSString::from_str(k);
        let val: Option<Retained<AnyObject>> = unsafe { msg_send![user_info, objectForKey: &*key] };
        let Some(v) = val else { return String::new() };
        let is_str: bool = unsafe { msg_send![&*v, isKindOfClass: NSString::class()] };
        if is_str {
            let s: &NSString = unsafe { &*(Retained::as_ptr(&v) as *const NSString) };
            s.to_string()
        } else {
            String::new()
        }
    };
    let get_num = |k: &str| -> f64 {
        let key = NSString::from_str(k);
        let val: Option<Retained<AnyObject>> = unsafe { msg_send![user_info, objectForKey: &*key] };
        let Some(v) = val else { return 0.0 };
        let is_num: bool = unsafe { msg_send![&*v, isKindOfClass: NSNumber::class()] };
        if is_num {
            let n: &NSNumber = unsafe { &*(Retained::as_ptr(&v) as *const NSNumber) };
            n.doubleValue()
        } else {
            0.0
        }
    };

    let state_str = get_str("Player State");
    let is_playing = state_str.eq_ignore_ascii_case("Playing");
    let title = get_str("Name");
    if title.is_empty() && state_str.eq_ignore_ascii_case("Stopped") {
        return Some(NowPlayingState::default());
    }
    if title.is_empty() {
        return None;
    }

    let artist = get_str("Artist");
    let album = get_str("Album");
    let raw_dur = match source {
        MediaSource::AppleMusic => get_num("Total Time") / 1000.0,
        MediaSource::Spotify => {
            let d = get_num("Duration");
            if d > 10_000.0 { d / 1000.0 } else { d }
        }
        _ => 0.0,
    };

    let (app_name, bundle_id) = match source {
        MediaSource::AppleMusic => ("Music".to_string(), "com.apple.Music".to_string()),
        MediaSource::Spotify => ("Spotify".to_string(), "com.spotify.client".to_string()),
        _ => (String::new(), String::new()),
    };

    let artwork_key = format!("{:?}|{title}|{artist}|{album}", source);
    Some(NowPlayingState {
        source,
        title,
        artist,
        album,
        app_name,
        bundle_id,
        pid: 0,
        is_playing,
        elapsed_secs: 0.0,
        duration_secs: raw_dur.max(0.0),
        artwork_key,
        artwork_bytes: None,
        accent_rgb: (0.36, 0.88, 0.82),
        media_url: String::new(),
    })
}

/// Query ALL currently playing apps off the main thread so the Notch List View
/// displays real titles and album art for every simultaneous audio source.
/// Query ALL currently playing apps off the main thread so the Notch List View
/// displays real titles and album art for every simultaneous audio source.
pub fn poll_all_playing_background(
    playing_procs: &[PlayingProcess],
    prev_artwork_keys: &HashMap<String, String>,
) -> Vec<NowPlayingState> {
    let mut results = Vec::with_capacity(playing_procs.len());
    for proc in playing_procs {
        let prev_key = prev_artwork_keys
            .get(&proc.bundle_id)
            .map(|s| s.as_str())
            .unwrap_or("");
        if let Some(state) = poll_single_process(proc, prev_key) {
            results.push(state);
        }
    }
    results
}

fn poll_single_process(proc: &PlayingProcess, prev_artwork_key: &str) -> Option<NowPlayingState> {
    match proc.bundle_id.as_str() {
        "com.apple.Music" => query_apple_music(prev_artwork_key),
        "com.spotify.client" => query_spotify(prev_artwork_key),
        "com.apple.Safari" => match query_browser_media(MediaSource::Safari, proc.pid, prev_artwork_key) {
            BrowserPollResult::Active(st) => Some(st),
            BrowserPollResult::Silent => None,
            BrowserPollResult::Fallback => Some(fallback_audio_state(proc)),
        },
        "com.google.Chrome" => match query_browser_media(MediaSource::Chrome, proc.pid, prev_artwork_key) {
            BrowserPollResult::Active(st) => Some(st),
            BrowserPollResult::Silent => None,
            BrowserPollResult::Fallback => Some(fallback_audio_state(proc)),
        },
        bid if bid.starts_with("com.apple.Safari.WebApp.") => {
            Some(query_webapp_media(proc, prev_artwork_key))
        }
        _ => Some(fallback_audio_state(proc)),
    }
}

fn fallback_audio_state(proc: &PlayingProcess) -> NowPlayingState {
    NowPlayingState {
        source: MediaSource::CoreAudioApp,
        title: proc.app_name.clone(),
        artist: "Playing Audio".to_string(),
        album: String::new(),
        app_name: proc.app_name.clone(),
        bundle_id: proc.bundle_id.clone(),
        pid: proc.pid,
        is_playing: true,
        elapsed_secs: 0.0,
        duration_secs: 0.0,
        artwork_key: format!("app|{}", proc.bundle_id),
        artwork_bytes: None,
        accent_rgb: (0.36, 0.88, 0.82),
        media_url: String::new(),
    }
}

fn query_webapp_media(proc: &PlayingProcess, prev_artwork_key: &str) -> NowPlayingState {
    let start_url = proc
        .bundle_path
        .as_deref()
        .and_then(read_webapp_manifest_start_url)
        .unwrap_or_default();

    let default_subtitle = if start_url.contains("music.youtube.com") {
        "YouTube Music"
    } else if start_url.contains("youtube.com") {
        "YouTube"
    } else if start_url.contains("open.spotify.com") {
        "Spotify Web"
    } else if start_url.contains("music.apple.com") {
        "Apple Music"
    } else if start_url.contains("soundcloud.com") {
        "SoundCloud"
    } else {
        "Web App"
    };

    let ax_info = try_read_ax_webapp_info(proc.pid);
    let live_url = ax_info
        .as_ref()
        .and_then(|i| i.web_url.as_deref())
        .unwrap_or(&start_url);
    let yt_id = extract_youtube_video_id(live_url);

    let bar_title = ax_info.as_ref().and_then(|i| i.bar_title.as_deref());
    let bar_artist = ax_info.as_ref().and_then(|i| i.bar_artist.as_deref());
    let bar_album = ax_info.as_ref().and_then(|i| i.bar_album.as_deref());
    let bar_elapsed = ax_info.as_ref().map(|i| i.bar_elapsed).unwrap_or(0.0);
    let bar_duration = ax_info.as_ref().map(|i| i.bar_duration).unwrap_or(0.0);

    let raw_win_title = ax_info
        .as_ref()
        .and_then(|i| i.web_title.as_deref().or(i.window_title.as_deref()))
        .unwrap_or("");

    let (mut title, mut artist) = if let Some(bt) = bar_title {
        (
            bt.to_string(),
            bar_artist.unwrap_or(default_subtitle).to_string(),
        )
    } else if !raw_win_title.is_empty() {
        let (t, a) = clean_browser_media_title(raw_win_title, live_url, &proc.app_name);
        if t.is_empty()
            || t.eq_ignore_ascii_case("YouTube Music")
            || t.eq_ignore_ascii_case(&proc.app_name)
        {
            (String::new(), default_subtitle.to_string())
        } else {
            (t, a)
        }
    } else {
        (String::new(), default_subtitle.to_string())
    };

    let mut album = bar_album.unwrap_or("").to_string();
    let mut artwork_url: Option<String> = None;

    // Enrich with crisp square album artwork + artist/album when AX gave a track title or video ID
    if !title.is_empty() || yt_id.is_some() {
        if let Some(meta) = lookup_music_metadata_cached(&title, &artist, yt_id.as_deref()) {
            if let Some(t) = meta.title {
                if !t.is_empty() {
                    title = t;
                }
            }
            if let Some(a) = meta.artist {
                if !a.is_empty() && (artist == default_subtitle || artist.is_empty()) {
                    artist = a;
                }
            }
            if let Some(al) = meta.album {
                if album.is_empty() {
                    album = al;
                }
            }
            artwork_url = meta.artwork_url;
        }
    }

    if title.is_empty() {
        title = proc.app_name.clone();
    }

    let artwork_key = format!(
        "webapp|{}|{}|{}",
        proc.bundle_id,
        title,
        artwork_url.as_deref().unwrap_or("")
    );

    let artwork_bytes = if artwork_key != prev_artwork_key {
        artwork_url.as_deref().and_then(fetch_https_bytes)
    } else {
        None
    };

    let accent_rgb = if start_url.contains("music.youtube.com") || start_url.contains("youtube.com")
    {
        (1.0, 0.24, 0.28)
    } else if start_url.contains("spotify.com") {
        (0.18, 0.84, 0.45)
    } else {
        (0.36, 0.88, 0.82)
    };

    let ax_playing = ax_info.as_ref().and_then(|i| i.bar_is_playing);

    NowPlayingState {
        source: MediaSource::WebApp,
        title,
        artist,
        album,
        app_name: proc.app_name.clone(),
        bundle_id: proc.bundle_id.clone(),
        pid: proc.pid,
        is_playing: ax_playing.unwrap_or(true),
        elapsed_secs: bar_elapsed,
        duration_secs: bar_duration,
        artwork_key,
        artwork_bytes,
        accent_rgb,
        media_url: live_url.to_string(),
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
    let s = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if s.is_empty() { None } else { Some(s) }
}

pub fn query_apple_music(prev_artwork_key: &str) -> Option<NowPlayingState> {
    let script = r#"
tell application "Music"
    if player state is stopped then return ""
    set st to (player state as string)
    set tName to name of current track
    set tArtist to artist of current track
    set tAlbum to album of current track
    set tPos to player position
    set tDur to duration of current track
    return st & "\t" & tName & "\t" & tArtist & "\t" & tAlbum & "\t" & tPos & "\t" & tDur
end tell
"#;
    let raw = run_osascript(script)?;
    let parts: Vec<&str> = raw.split('\t').collect();
    if parts.len() < 6 {
        return None;
    }
    let is_playing = parts[0].eq_ignore_ascii_case("playing");
    let title = parts[1].to_string();
    let artist = parts[2].to_string();
    let album = parts[3].to_string();
    let elapsed_secs = parts[4].parse::<f64>().unwrap_or(0.0);
    let duration_secs = parts[5].parse::<f64>().unwrap_or(0.0);
    let artwork_key = format!("AppleMusic|{title}|{artist}|{album}");

    let artwork_bytes = if artwork_key != prev_artwork_key {
        fetch_apple_music_artwork()
    } else {
        None
    };

    Some(NowPlayingState {
        source: MediaSource::AppleMusic,
        title,
        artist,
        album,
        app_name: "Music".to_string(),
        bundle_id: "com.apple.Music".to_string(),
        pid: 0,
        is_playing,
        elapsed_secs,
        duration_secs,
        artwork_key,
        artwork_bytes,
        accent_rgb: (0.98, 0.34, 0.44),
        media_url: String::new(),
    })
}

fn apple_music_artwork_cache_path() -> PathBuf {
    app_cache_dir(TachyonApp::Notch).join("music-art.img")
}

fn fetch_apple_music_artwork() -> Option<Vec<u8>> {
    let art_path = apple_music_artwork_cache_path();
    let cache_dir = art_path.parent()?;
    ensure_private_dir(cache_dir).ok()?;
    if let Ok(meta) = std::fs::symlink_metadata(&art_path)
        && (meta.file_type().is_symlink() || !meta.file_type().is_file())
    {
        return None;
    }
    let escaped_path = art_path
        .to_string_lossy()
        .replace('\\', "\\\\")
        .replace('"', "\\\"");
    let script = format!(
        r#"
tell application "Music"
    if (count of artworks of current track) > 0 then
        set rawBytes to raw data of artwork 1 of current track
        set fp to open for access POSIX file "{escaped_path}" with write permission
        set eof fp to 0
        write rawBytes to fp
        close access fp
        return "ok"
    end if
end tell
"#
    );
    let _ = run_osascript(&script)?;
    let bytes = read_regular_file_capped(&art_path, 16 * 1024 * 1024).ok();
    let _ = std::fs::remove_file(&art_path);
    bytes.filter(|b| !b.is_empty())
}

pub fn query_spotify(prev_artwork_key: &str) -> Option<NowPlayingState> {
    let script = r#"
tell application "Spotify"
    if player state is stopped then return ""
    set st to (player state as string)
    set tName to name of current track
    set tArtist to artist of current track
    set tAlbum to album of current track
    set tPos to player position
    set tDur to (duration of current track) / 1000
    set tArt to artwork url of current track
    return st & "\t" & tName & "\t" & tArtist & "\t" & tAlbum & "\t" & tPos & "\t" & tDur & "\t" & tArt
end tell
"#;
    let raw = run_osascript(script)?;
    let parts: Vec<&str> = raw.split('\t').collect();
    if parts.len() < 7 {
        return None;
    }
    let is_playing = parts[0].eq_ignore_ascii_case("playing");
    let title = parts[1].to_string();
    let artist = parts[2].to_string();
    let album = parts[3].to_string();
    let elapsed_secs = parts[4].parse::<f64>().unwrap_or(0.0);
    let duration_secs = parts[5].parse::<f64>().unwrap_or(0.0);
    let art_url = parts[6];
    let artwork_key = format!("Spotify|{title}|{artist}|{album}");

    let artwork_bytes = if artwork_key != prev_artwork_key && art_url.starts_with("https://") {
        fetch_https_bytes(art_url)
    } else {
        None
    };

    Some(NowPlayingState {
        source: MediaSource::Spotify,
        title,
        artist,
        album,
        app_name: "Spotify".to_string(),
        bundle_id: "com.spotify.client".to_string(),
        pid: 0,
        is_playing,
        elapsed_secs,
        duration_secs,
        artwork_key,
        artwork_bytes,
        accent_rgb: (0.18, 0.84, 0.45),
        media_url: String::new(),
    })
}

fn is_media_url(url: &str) -> bool {
    [
        "youtube.com/watch",
        "youtube.com/shorts",
        "youtube.com/live",
        "music.youtube.com",
        "open.spotify.com",
        "music.apple.com",
        "soundcloud.com",
        "twitch.tv",
        "nicovideo.jp/watch",
        "netflix.com/watch",
        "abema.tv",
    ]
    .iter()
    .any(|m| url.contains(m))
}

fn is_youtube_host(url: &str) -> bool {
    let lower = url.to_lowercase();
    (lower.contains("youtube.com") || lower.contains("youtu.be"))
        && !lower.contains("music.youtube.com")
}

/// True when a YouTube tab title is a generic browse/navigation page (homepage, search,
/// subscriptions, etc.) rather than a specific video title.
pub fn is_generic_youtube_title(title: &str) -> bool {
    let mut t = title.trim();
    if t.starts_with('(') {
        if let Some(close) = t.find(") ") {
            if t[1..close].chars().all(|c| c.is_ascii_digit()) {
                t = t[close + 2..].trim();
            }
        }
    }
    if t.is_empty() || t.eq_ignore_ascii_case("YouTube") {
        return true;
    }
    let base = t.strip_suffix(" - YouTube").unwrap_or(t).trim();
    matches!(
        base.to_lowercase().as_str(),
        "" | "youtube"
            | "ホーム"
            | "home"
            | "登録チャンネル"
            | "subscriptions"
            | "履歴"
            | "history"
            | "ライブラリ"
            | "library"
            | "後で見る"
            | "watch later"
            | "高評価した動画"
            | "liked videos"
            | "ショート"
            | "shorts"
            | "プレイリスト"
            | "playlists"
    )
}

#[derive(Debug, Clone)]
struct CachedBrowserYtTrack {
    source: MediaSource,
    video_id: String,
    title: String,
    artist: String,
    raw_title: String,
    updated_at: Instant,
}

static RECENT_BROWSER_YT_TRACKS: OnceLock<Mutex<VecDeque<CachedBrowserYtTrack>>> = OnceLock::new();
static YT_OEMBED_CACHE: OnceLock<Mutex<HashMap<String, Option<(String, String)>>>> =
    OnceLock::new();

fn fetch_youtube_oembed_cached(yt_id: &str) -> Option<(String, String)> {
    let cache = YT_OEMBED_CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    if let Ok(guard) = cache.lock() {
        if let Some(hit) = guard.get(yt_id) {
            return hit.clone();
        }
    }
    let fetched = fetch_youtube_oembed(yt_id).map(|(t, a, _)| (t, a));
    if let Ok(mut guard) = cache.lock() {
        if guard.len() > 128 {
            guard.clear();
        }
        guard.insert(yt_id.to_string(), fetched.clone());
    }
    fetched
}

fn normalize_yt_title_for_match(raw: &str) -> String {
    let mut s = raw.trim();
    if s.starts_with('(') {
        if let Some(close) = s.find(") ") {
            if s[1..close].chars().all(|c| c.is_ascii_digit()) {
                s = s[close + 2..].trim();
            }
        }
    }
    s = s.strip_suffix(" - YouTube").unwrap_or(s).trim();
    loop {
        if let Some(stripped) = s.strip_suffix("...") {
            s = stripped.trim_end();
        } else if let Some(stripped) = s.strip_suffix('…') {
            s = stripped.trim_end();
        } else {
            break;
        }
    }
    let mut out = String::with_capacity(s.len());
    let mut prev_space = false;
    for ch in s.chars() {
        if ch.is_whitespace() {
            if !prev_space && !out.is_empty() {
                out.push(' ');
                prev_space = true;
            }
        } else {
            for lc in ch.to_lowercase() {
                out.push(lc);
            }
            prev_space = false;
        }
    }
    out.trim().to_string()
}

/// Fuzzy-match a potentially ellipsis-truncated YouTube Miniplayer title
/// (e.g. `"テリーのワンダーランド(DQM) BGM 【果てしな..."`) against a cached full title.
pub fn titles_match_fuzzy(mini_title: &str, cached_title: &str, cached_raw_title: &str) -> bool {
    let m = normalize_yt_title_for_match(mini_title);
    if m.is_empty() {
        return false;
    }
    let m_chars = m.chars().count();
    for candidate in [cached_title, cached_raw_title] {
        let c = normalize_yt_title_for_match(candidate);
        if c.is_empty() {
            continue;
        }
        if m == c {
            return true;
        }
        let c_chars = c.chars().count();
        let min_chars = m_chars.min(c_chars);
        if min_chars >= 6 && (c.starts_with(&m) || m.starts_with(&c)) {
            return true;
        }
        if min_chars >= 8 && (c.contains(&m) || m.contains(&c)) {
            return true;
        }
    }
    false
}

fn remember_browser_yt_track(
    source: MediaSource,
    video_id: &str,
    title: &str,
    artist: &str,
    raw_title: &str,
) {
    if video_id.len() != 11 || title.trim().is_empty() || is_generic_youtube_title(title) {
        return;
    }
    let cache = RECENT_BROWSER_YT_TRACKS.get_or_init(|| Mutex::new(VecDeque::new()));
    if let Ok(mut guard) = cache.lock() {
        guard.retain(|e| !(e.source == source && e.video_id == video_id));
        guard.push_front(CachedBrowserYtTrack {
            source,
            video_id: video_id.to_string(),
            title: title.to_string(),
            artist: artist.to_string(),
            raw_title: raw_title.to_string(),
            updated_at: Instant::now(),
        });
        while guard.len() > 24 {
            guard.pop_back();
        }
    }
}

fn find_recent_browser_yt_by_id(source: MediaSource, video_id: &str) -> Option<CachedBrowserYtTrack> {
    let cache = RECENT_BROWSER_YT_TRACKS.get_or_init(|| Mutex::new(VecDeque::new()));
    let mut guard = cache.lock().ok()?;
    let idx = guard
        .iter()
        .position(|e| e.source == source && e.video_id == video_id)?;
    let mut item = guard.remove(idx)?;
    item.updated_at = Instant::now();
    guard.push_front(item.clone());
    Some(item)
}

fn find_recent_browser_yt_by_title(
    source: MediaSource,
    mini_title: &str,
) -> Option<CachedBrowserYtTrack> {
    let cache = RECENT_BROWSER_YT_TRACKS.get_or_init(|| Mutex::new(VecDeque::new()));
    let mut guard = cache.lock().ok()?;
    let idx = guard.iter().position(|e| {
        e.source == source && titles_match_fuzzy(mini_title, &e.title, &e.raw_title)
    })?;
    let mut item = guard.remove(idx)?;
    item.updated_at = Instant::now();
    guard.push_front(item.clone());
    Some(item)
}

fn latest_recent_browser_yt_track(
    source: MediaSource,
    max_age_secs: u64,
) -> Option<CachedBrowserYtTrack> {
    let cache = RECENT_BROWSER_YT_TRACKS.get_or_init(|| Mutex::new(VecDeque::new()));
    let mut guard = cache.lock().ok()?;
    let idx = guard
        .iter()
        .position(|e| e.source == source && e.updated_at.elapsed().as_secs() <= max_age_secs)?;
    let mut item = guard.remove(idx)?;
    item.updated_at = Instant::now();
    guard.push_front(item.clone());
    Some(item)
}

pub fn clear_recent_browser_yt_cache(source: MediaSource) {
    if let Some(cache) = RECENT_BROWSER_YT_TRACKS.get() {
        if let Ok(mut guard) = cache.lock() {
            guard.retain(|e| e.source != source);
        }
    }
}

/// True when `url` points to a known web media player page (video / audio / stream).
pub fn is_media_tab_url(url: &str) -> bool {
    let low = url.trim().to_lowercase();
    if low.is_empty() || is_blank_or_start_page_url(&low) {
        return false;
    }
    if is_media_url(&low) {
        return true;
    }
    [
        "vimeo.com/",
        "tver.jp/",
        "radiko.jp/",
        "disneyplus.com/",
        "primevideo.com/",
        "amazon.co.jp/gp/video",
        "amazon.com/gp/video",
        "podcasts.apple.com/",
        "bilibili.com/video",
        "dailymotion.com/video",
        "bandcamp.com/",
        "mixcloud.com/",
        "tidal.com/",
        "deezer.com/",
        "music.amazon.",
    ]
    .iter()
    .any(|m| low.contains(m))
}

fn url_host_and_path(url: &str) -> Option<(String, String)> {
    let trimmed = url.trim();
    let rest = trimmed
        .strip_prefix("https://")
        .or_else(|| trimmed.strip_prefix("http://"))?;
    let without_frag = rest.split('#').next().unwrap_or(rest);
    let without_query = without_frag.split('?').next().unwrap_or(without_frag);
    let (host, path) = match without_query.find('/') {
        Some(idx) => (&without_query[..idx], &without_query[idx..]),
        None => (without_query, "/"),
    };
    let host_low = host.trim().to_lowercase();
    if host_low.is_empty() {
        return None;
    }
    let norm_path = path.trim_end_matches('/');
    let norm_path = if norm_path.is_empty() { "/" } else { norm_path };
    Some((host_low, norm_path.to_lowercase()))
}

fn extract_yt_id_from_artwork_key(artwork_key: &str) -> Option<&str> {
    let (_, id) = artwork_key.split_once("|yt|")?;
    let id = id.trim();
    if id.len() == 11 { Some(id) } else { None }
}

/// Pure matcher used to determine whether a Notch-paused browser media card still corresponds
/// to an open tab in that browser.
pub fn paused_browser_track_matches_open_urls(
    artwork_key: &str,
    media_url: &str,
    open_urls: &[String],
) -> bool {
    let non_blank: Vec<&str> = open_urls
        .iter()
        .map(|s| s.trim())
        .filter(|u| !is_blank_or_start_page_url(u))
        .collect();
    if non_blank.is_empty() {
        return false;
    }

    let expected_yt_id = extract_yt_id_from_artwork_key(artwork_key)
        .map(str::to_string)
        .or_else(|| extract_youtube_video_id(media_url));

    if let Some(ref vid) = expected_yt_id {
        if non_blank.iter().any(|u| u.contains(vid.as_str())) {
            return true;
        }
        // Embedded YouTube (e.g. Google Search) or YouTube Miniplayer on `www.youtube.com/`:
        // the tab's URL never carried `vid`, so keep it only while that host+path tab stays open.
        if !media_url.is_empty() && !is_media_url(&media_url.to_lowercase()) {
            if let Some(target_hp) = url_host_and_path(media_url) {
                return non_blank
                    .iter()
                    .any(|u| url_host_and_path(u).as_ref() == Some(&target_hp));
            }
        }
        return false;
    }

    if !media_url.is_empty() {
        if let Some((target_host, target_path)) = url_host_and_path(media_url) {
            return non_blank.iter().any(|u| {
                let Some((h, p)) = url_host_and_path(u) else {
                    return false;
                };
                if h == target_host && p == target_path {
                    return true;
                }
                h == target_host && is_media_tab_url(u)
            });
        }
    }

    non_blank.iter().any(|u| is_media_tab_url(u))
}

fn fetch_browser_open_tab_urls(source: MediaSource) -> Option<Vec<String>> {
    let script = match source {
        MediaSource::Safari => {
            r#"
if application "Safari" is not running then return "__NO_WINDOWS__"
tell application "Safari"
    if (count of windows) = 0 then return "__NO_WINDOWS__"
    set out to ""
    repeat with w in windows
        repeat with t in tabs of w
            try
                set u to URL of t
                if u is not missing value then
                    set out to out & u & linefeed
                end if
            end try
        end repeat
    end repeat
    if out is "" then return "__EMPTY__"
    return out
end tell
"#
        }
        MediaSource::Chrome => {
            r#"
if application "Google Chrome" is not running then return "__NO_WINDOWS__"
tell application "Google Chrome"
    if (count of windows) = 0 then return "__NO_WINDOWS__"
    set out to ""
    repeat with w in windows
        repeat with t in tabs of w
            try
                set u to URL of t
                if u is not missing value then
                    set out to out & u & linefeed
                end if
            end try
        end repeat
    end repeat
    if out is "" then return "__EMPTY__"
    return out
end tell
"#
        }
        _ => return None,
    };

    let raw = run_osascript(script)?;
    if raw == "__NO_WINDOWS__" || raw == "__EMPTY__" {
        return Some(Vec::new());
    }
    Some(
        raw.lines()
            .map(str::trim)
            .filter(|l| !l.is_empty())
            .map(str::to_string)
            .collect(),
    )
}

/// Checks whether a paused browser media entry still has its corresponding tab open.
/// Fails safe (`true`) if Automation permission is unavailable or AppleScript errors.
pub fn browser_paused_track_still_open(
    source: MediaSource,
    artwork_key: &str,
    media_url: &str,
) -> bool {
    let Some(open_urls) = fetch_browser_open_tab_urls(source) else {
        return true;
    };
    let still_open = paused_browser_track_matches_open_urls(artwork_key, media_url, &open_urls);
    if !still_open {
        clear_recent_browser_yt_cache(source);
    }
    still_open
}

/// Parse YouTube's accessible player clock (e.g. `"0 分 7 秒 / 5 分 7 秒"`,
/// `"1 時間 2 分 3 秒 / 1 時間 10 分 0 秒"`, `"0 Minutes 7 Seconds / 5 Minutes 7 Seconds"`,
/// or `"0:07 / 5:07"`) into `(elapsed_secs, duration_secs)`.
pub fn parse_youtube_time_label(label: &str) -> Option<(f64, f64)> {
    let (left, right) = label.split_once('/')?;
    let parse_side = |s: &str| -> Option<f64> {
        if let Some(secs) = parse_clock_secs(s) {
            return Some(secs);
        }
        let mut total = 0.0f64;
        let mut matched_any = false;
        let tokens: Vec<&str> = s.split_whitespace().collect();
        let mut i = 0;
        while i < tokens.len() {
            if let Ok(num) = tokens[i].parse::<f64>() {
                if let Some(&unit) = tokens.get(i + 1) {
                    let u = unit.to_lowercase();
                    if u.starts_with("時間") || u.starts_with("hour") {
                        total += num * 3600.0;
                        matched_any = true;
                        i += 2;
                        continue;
                    } else if u.starts_with("分") || u.starts_with("min") {
                        total += num * 60.0;
                        matched_any = true;
                        i += 2;
                        continue;
                    } else if u.starts_with("秒") || u.starts_with("sec") {
                        total += num;
                        matched_any = true;
                        i += 2;
                        continue;
                    }
                }
            }
            i += 1;
        }
        if matched_any { Some(total) } else { None }
    };
    let e = parse_side(left)?;
    let d = parse_side(right)?;
    if d > 0.0 { Some((e, d)) } else { None }
}

/// Classify a Safari toolbar/tab audio indicator button (`🔊`):
/// - `Some(true)`  => active audible tab speaker button ("このタブを消音" / "Mute This Tab" / etc.)
/// - `Some(false)` => explicitly muted speaker button ("消音を解除" / "Unmute This Tab")
/// - `None`        => unrelated Safari chrome button
pub fn classify_safari_audio_button(
    ax_id: Option<&str>,
    title: Option<&str>,
    desc: Option<&str>,
) -> Option<bool> {
    if let Some(id) = ax_id {
        if matches!(
            id,
            "AssistantButton"
                | "OneStepBookmarkingButton"
                | "ReloadButton"
                | "StopButton"
                | "ReaderButton"
                | "TranslateButton"
                | "AutoFillButton"
                | "ClearButton"
                | "SidebarButton"
                | "BackButton"
                | "ForwardButton"
                | "DownloadsButton"
                | "ShareButton"
                | "NewTabButton"
                | "TabOverviewButton"
                | "CloseTabButton"
        ) {
            return None;
        }
    }

    let combined = format!(
        "{} {} {}",
        ax_id.unwrap_or(""),
        title.unwrap_or(""),
        desc.unwrap_or("")
    )
    .to_lowercase();
    if combined.trim().is_empty() {
        return None;
    }

    for bad in ["音声で検索", "voice search", "検索", "microphone", "マイク"] {
        if combined.contains(bad) {
            return None;
        }
    }

    for unmute in [
        "消音を解除",
        "消音解除",
        "ミュートを解除",
        "ミュート解除",
        "unmute",
    ] {
        if combined.contains(unmute) {
            return Some(false);
        }
    }

    for audio in [
        "消音",
        "ミュート",
        "オーディオ",
        "サウンド",
        "mute",
        "audio",
        "sound",
        "speaker",
    ] {
        if combined.contains(audio) {
            return Some(true);
        }
    }
    None
}

fn is_blank_or_start_page_url(url: &str) -> bool {
    let low = url.trim().to_lowercase();
    low.is_empty()
        || low.starts_with("favorites://")
        || low.starts_with("topsites://")
        || low.starts_with("bookmarks://")
        || low.starts_with("about:")
        || low.starts_with("safari-resource:")
}

#[derive(Debug, Default)]
struct BrowserVisibleMedia {
    title: String,
    artist_override: Option<String>,
    url: String,
    video_id: Option<String>,
    is_playing: Option<bool>,
    elapsed_secs: f64,
    duration_secs: f64,
    is_youtube_miniplayer: bool,
}

#[derive(Debug, Default)]
struct SafariAxScan {
    visible_media: Option<BrowserVisibleMedia>,
    saw_chrome: bool,
    any_audio_indicator: bool,
    audible_tab_titles: Vec<String>,
}

enum BrowserPollResult {
    Active(NowPlayingState),
    /// Confirmed silent/muted/draining (e.g. blank New Tab or paused background tab with zero speaker icons)
    Silent,
    /// Could not inspect browser tabs; let caller fall back to generic app audio state
    Fallback,
}

fn query_browser_media(
    source: MediaSource,
    pid: i32,
    prev_artwork_key: &str,
) -> BrowserPollResult {
    let (app_name, bundle_id) = match source {
        MediaSource::Safari => ("Safari", "com.apple.Safari"),
        MediaSource::Chrome => ("Google Chrome", "com.google.Chrome"),
        _ => return BrowserPollResult::Fallback,
    };

    // ULTRA-FAST PATH (~10ms, ZERO osascript spawn!): inspect Safari's window chrome speaker
    // indicators (`🔊`) AND visible `AXWebArea` (media URLs, `<ytd-miniplayer>`, AND embedded videos
    // like Google Search's YouTube player!).
    let mut vis: Option<BrowserVisibleMedia> = None;
    let mut safari_scan = SafariAxScan::default();

    if source == MediaSource::Safari {
        safari_scan = ax_scan_safari_windows(pid);
        vis = safari_scan.visible_media.take();

        // If NO visible media/miniplayer was playing AND Safari's own toolbar/tab bar shows
        // ZERO audio speaker indicators (`🔊`), Safari is merely draining a paused stream,
        // loading a New Tab, or playing a muted preview -> do NOT wake up the Notch!
        if vis.is_none() && safari_scan.saw_chrome && !safari_scan.any_audio_indicator {
            return BrowserPollResult::Silent;
        }
    }

    // Fallback to AppleScript ONLY when an audible background tab needs to be identified
    // (or for Chrome / Safari without AX chrome access)
    if vis.is_none() {
        let prefer_yt_fallback = if source == MediaSource::Safari && safari_scan.saw_chrome {
            // Only prefer a generic `youtube.com` background tab if Safari's tab bar ACTUALLY
            // shows an audible YouTube tab (never hijack an audible Google/other tab!).
            safari_scan
                .audible_tab_titles
                .iter()
                .any(|t| t.to_lowercase().contains("youtube"))
                && latest_recent_browser_yt_track(source, 2700).is_some()
        } else {
            latest_recent_browser_yt_track(source, 2700).is_some()
        };

        let script = match source {
            MediaSource::Safari => {
                if prefer_yt_fallback {
                    r#"
tell application "Safari"
    if (count of windows) = 0 then return ""
    try
        set ft to current tab of front window
        set fu to URL of ft
        if fu contains "youtube.com/watch" or fu contains "youtube.com/shorts" or fu contains "youtube.com/live" or fu contains "music.youtube.com" or fu contains "open.spotify.com" or fu contains "music.apple.com" or fu contains "soundcloud.com" or fu contains "twitch.tv" or fu contains "nicovideo.jp/watch" or fu contains "netflix.com/watch" or fu contains "abema.tv" then
            return (name of ft) & "\t" & fu
        end if
    end try
    repeat with w in windows
        try
            set ct to current tab of w
            set cu to URL of ct
            if cu contains "youtube.com/watch" or cu contains "youtube.com/shorts" or cu contains "youtube.com/live" or cu contains "music.youtube.com" or cu contains "open.spotify.com" or cu contains "music.apple.com" or cu contains "soundcloud.com" or cu contains "twitch.tv" or cu contains "nicovideo.jp/watch" or cu contains "netflix.com/watch" or cu contains "abema.tv" then
                return (name of ct) & "\t" & cu
            end if
        end try
    end repeat
    repeat with w in windows
        repeat with t in tabs of w
            set u to URL of t
            if u contains "youtube.com/watch" or u contains "youtube.com/shorts" or u contains "youtube.com/live" or u contains "music.youtube.com" or u contains "open.spotify.com" or u contains "music.apple.com" or u contains "soundcloud.com" or u contains "twitch.tv" or u contains "nicovideo.jp/watch" or u contains "netflix.com/watch" or u contains "abema.tv" then
                return (name of t) & "\t" & u
            end if
        end repeat
    end repeat
    repeat with w in windows
        repeat with t in tabs of w
            set u to URL of t
            if u contains "youtube.com" then
                return (name of t) & "\t" & u
            end if
        end repeat
    end repeat
    set ct to current tab of front window
    return (name of ct) & "\t" & (URL of ct)
end tell
"#
                } else {
                    r#"
tell application "Safari"
    if (count of windows) = 0 then return ""
    try
        set ft to current tab of front window
        set fu to URL of ft
        if fu contains "youtube.com/watch" or fu contains "youtube.com/shorts" or fu contains "youtube.com/live" or fu contains "music.youtube.com" or fu contains "open.spotify.com" or fu contains "music.apple.com" or fu contains "soundcloud.com" or fu contains "twitch.tv" or fu contains "nicovideo.jp/watch" or fu contains "netflix.com/watch" or fu contains "abema.tv" then
            return (name of ft) & "\t" & fu
        end if
    end try
    repeat with w in windows
        try
            set ct to current tab of w
            set cu to URL of ct
            if cu contains "youtube.com/watch" or cu contains "youtube.com/shorts" or cu contains "youtube.com/live" or cu contains "music.youtube.com" or cu contains "open.spotify.com" or cu contains "music.apple.com" or cu contains "soundcloud.com" or cu contains "twitch.tv" or cu contains "nicovideo.jp/watch" or cu contains "netflix.com/watch" or cu contains "abema.tv" then
                return (name of ct) & "\t" & cu
            end if
        end try
    end repeat
    repeat with w in windows
        repeat with t in tabs of w
            set u to URL of t
            if u contains "youtube.com/watch" or u contains "youtube.com/shorts" or u contains "youtube.com/live" or u contains "music.youtube.com" or u contains "open.spotify.com" or u contains "music.apple.com" or u contains "soundcloud.com" or u contains "twitch.tv" or u contains "nicovideo.jp/watch" or u contains "netflix.com/watch" or u contains "abema.tv" then
                return (name of t) & "\t" & u
            end if
        end repeat
    end repeat
    set ct to current tab of front window
    return (name of ct) & "\t" & (URL of ct)
end tell
"#
                }
            }
            MediaSource::Chrome => {
                if prefer_yt_fallback {
                    r#"
tell application "Google Chrome"
    if (count of windows) = 0 then return ""
    repeat with w in windows
        repeat with t in tabs of w
            set u to URL of t
            if u contains "youtube.com/watch" or u contains "youtube.com/shorts" or u contains "youtube.com/live" or u contains "music.youtube.com" or u contains "open.spotify.com" or u contains "music.apple.com" or u contains "soundcloud.com" or u contains "twitch.tv" or u contains "nicovideo.jp/watch" or u contains "netflix.com/watch" or u contains "abema.tv" then
                return (title of t) & "\t" & u
            end if
        end repeat
    end repeat
    repeat with w in windows
        repeat with t in tabs of w
            set u to URL of t
            if u contains "youtube.com" then
                return (title of t) & "\t" & u
            end if
        end repeat
    end repeat
    set ct to active tab of front window
    return (title of ct) & "\t" & (URL of ct)
end tell
"#
                } else {
                    r#"
tell application "Google Chrome"
    if (count of windows) = 0 then return ""
    repeat with w in windows
        repeat with t in tabs of w
            set u to URL of t
            if u contains "youtube.com/watch" or u contains "youtube.com/shorts" or u contains "youtube.com/live" or u contains "music.youtube.com" or u contains "open.spotify.com" or u contains "music.apple.com" or u contains "soundcloud.com" or u contains "twitch.tv" or u contains "nicovideo.jp/watch" or u contains "netflix.com/watch" or u contains "abema.tv" then
                return (title of t) & "\t" & u
            end if
        end repeat
    end repeat
    set ct to active tab of front window
    return (title of ct) & "\t" & (URL of ct)
end tell
"#
                }
            }
            _ => return BrowserPollResult::Fallback,
        };

        let Some(raw) = run_osascript(script) else {
            return BrowserPollResult::Fallback;
        };
        let mut parts = raw.splitn(2, '\t');
        let mut tab_title = parts.next().unwrap_or("").trim().to_string();
        let mut tab_url = parts.next().unwrap_or("").trim().to_string();

        // If Safari explicitly flagged an audible tab title in its tab bar, prefer that title
        // over falling back to a blank Start Page (`favorites://`).
        if is_blank_or_start_page_url(&tab_url) {
            if let Some(aud_title) = safari_scan.audible_tab_titles.first() {
                tab_title = aud_title.clone();
                tab_url = String::new();
            } else {
                return BrowserPollResult::Silent;
            }
        }
        if tab_title.is_empty() {
            return BrowserPollResult::Fallback;
        }
        let ax_playing = ax_detect_playback_state(pid);
        let is_yt_mini = is_youtube_host(&tab_url) && extract_youtube_video_id(&tab_url).is_none();
        vis = Some(BrowserVisibleMedia {
            title: tab_title,
            artist_override: None,
            url: tab_url,
            video_id: None,
            is_playing: ax_playing,
            elapsed_secs: 0.0,
            duration_secs: 0.0,
            is_youtube_miniplayer: is_yt_mini,
        });
    }

    let Some(vis) = vis else {
        return BrowserPollResult::Fallback;
    };
    let mut tab_title = vis.title;
    let tab_url = vis.url;
    let ax_playing = vis.is_playing;
    let mut yt_id = vis.video_id.or_else(|| extract_youtube_video_id(&tab_url));

    let (mut clean_title, mut clean_artist) = if tab_title.is_empty() {
        (String::new(), "YouTube".to_string())
    } else {
        clean_browser_media_title(&tab_title, &tab_url, app_name)
    };
    if let Some(ref artist_ov) = vis.artist_override {
        if !artist_ov.trim().is_empty()
            && (clean_artist == "YouTube"
                || clean_artist == app_name
                || clean_artist.is_empty())
        {
            clean_artist = artist_ov.trim().to_string();
        }
    }

    // Enrich YouTube Miniplayer / embedded YouTube / generic YouTube browse pages
    // using recent watch cache (0ms!) and cached YouTube oEmbed when needed.
    if yt_id.is_some()
        && (clean_title.is_empty()
            || is_generic_youtube_title(&clean_title)
            || clean_artist == "YouTube"
            || clean_artist == app_name)
    {
        if let Some(ref id) = yt_id {
            if let Some(cached) = find_recent_browser_yt_by_id(source, id) {
                if clean_title.is_empty()
                    || is_generic_youtube_title(&clean_title)
                    || clean_title.ends_with("...")
                    || clean_title.ends_with('…')
                {
                    clean_title = cached.title;
                }
                if clean_artist == "YouTube" || clean_artist == app_name || clean_artist.is_empty()
                {
                    clean_artist = cached.artist;
                }
            } else if vis.is_youtube_miniplayer
                || !is_media_url(&tab_url)
                || clean_title.is_empty()
                || is_generic_youtube_title(&clean_title)
            {
                if let Some((oe_title, oe_author)) = fetch_youtube_oembed_cached(id) {
                    if !oe_title.is_empty()
                        && (clean_title.is_empty()
                            || is_generic_youtube_title(&clean_title)
                            || tab_url.contains("google.com/search"))
                    {
                        clean_title = oe_title;
                    }
                    if !oe_author.is_empty()
                        && (clean_artist == "YouTube"
                            || clean_artist == app_name
                            || clean_artist.is_empty())
                    {
                        clean_artist = oe_author;
                    }
                }
            }
        }
    } else if vis.is_youtube_miniplayer || (is_youtube_host(&tab_url) && yt_id.is_none()) {
        if !clean_title.is_empty() && !is_generic_youtube_title(&clean_title) {
            if let Some(cached) = find_recent_browser_yt_by_title(source, &tab_title)
                .or_else(|| find_recent_browser_yt_by_title(source, &clean_title))
            {
                yt_id = Some(cached.video_id);
                if clean_title.ends_with("...")
                    || clean_title.ends_with('…')
                    || cached.title.chars().count() > clean_title.chars().count()
                {
                    clean_title = cached.title;
                }
                if clean_artist == "YouTube" || clean_artist == app_name || clean_artist.is_empty()
                {
                    clean_artist = cached.artist;
                }
            }
        } else if let Some(cached) = latest_recent_browser_yt_track(source, 3600) {
            yt_id = Some(cached.video_id);
            clean_title = cached.title;
            if clean_artist == "YouTube" || clean_artist == app_name || clean_artist.is_empty() {
                clean_artist = cached.artist;
            }
            tab_title = cached.raw_title;
        }
    }

    if clean_title.is_empty() {
        clean_title = if is_youtube_host(&tab_url) {
            "YouTube".to_string()
        } else {
            app_name.to_string()
        };
    }

    let is_playing_now = ax_playing.unwrap_or(true);
    // Only record genuinely playing (or direct `/watch`) YouTube tracks so a paused preview
    // can never pollute `RECENT_BROWSER_YT_TRACKS`!
    if let Some(ref id) = yt_id {
        if is_playing_now || is_media_url(&tab_url) {
            remember_browser_yt_track(source, id, &clean_title, &clean_artist, &tab_title);
        }
    }

    let artwork_key = if let Some(ref id) = yt_id {
        format!("{:?}|yt|{id}", source)
    } else {
        format!("{:?}|{clean_title}|", source)
    };
    let artwork_bytes = if artwork_key != prev_artwork_key {
        yt_id.as_deref().and_then(|id| {
            let thumb = format!("https://i.ytimg.com/vi/{id}/hqdefault.jpg");
            fetch_https_bytes(&thumb)
        })
    } else {
        None
    };

    BrowserPollResult::Active(NowPlayingState {
        source,
        title: clean_title,
        artist: clean_artist,
        album: String::new(),
        app_name: app_name.to_string(),
        bundle_id: bundle_id.to_string(),
        pid,
        is_playing: is_playing_now,
        elapsed_secs: vis.elapsed_secs,
        duration_secs: vis.duration_secs,
        artwork_key,
        artwork_bytes,
        accent_rgb: (0.36, 0.88, 0.82),
        media_url: tab_url,
    })
}

/// Fast bounded-timeout HTTPS fetch (max 4s) so a slow network request can never
/// stall background media polling for 60s like synchronous `NSData::dataWithContentsOfURL`.
fn fetch_https_bytes(url_str: &str) -> Option<Vec<u8>> {
    if !url_str.starts_with("https://") {
        return None;
    }
    let out = Command::new("/usr/bin/curl")
        .args(["-fsSL", "--connect-timeout", "2", "--max-time", "4", url_str])
        .output()
        .ok()?;
    if !out.status.success() || out.stdout.is_empty() || out.stdout.len() > 8 * 1024 * 1024 {
        None
    } else {
        Some(out.stdout)
    }
}

pub fn clean_browser_media_title(tab_title: &str, url: &str, browser: &str) -> (String, String) {
    let mut t = tab_title.trim().to_string();
    // Strip notification count prefixes like "(2) "
    if t.starts_with('(') {
        if let Some(close) = t.find(") ") {
            if t[1..close].chars().all(|c| c.is_ascii_digit()) {
                t = t[close + 2..].trim().to_string();
            }
        }
    }

    let mut site = browser.to_string();
    for (suffix, label) in [
        (" - YouTube Music", "YouTube Music"),
        (" - YouTube", "YouTube"),
        (" • Spotify", "Spotify Web"),
        (" - Spotify", "Spotify Web"),
        (" - SoundCloud", "SoundCloud"),
        (" - Twitch", "Twitch"),
    ] {
        if let Some(stripped) = t.strip_suffix(suffix) {
            t = stripped.trim().to_string();
            site = label.to_string();
            break;
        }
    }
    if site == browser && url.contains("music.youtube.com") {
        site = "YouTube Music".to_string();
    } else if site == browser && url.contains("youtube.com") {
        site = "YouTube".to_string();
    }

    // Split "Artist - Track" if nicely formatted
    if let Some((left, right)) = t.split_once(" - ") {
        if !left.is_empty() && !right.is_empty() && left.len() <= 40 {
            return (right.trim().to_string(), left.trim().to_string());
        }
    }

    (t, site)
}

pub fn extract_youtube_video_id(url: &str) -> Option<String> {
    for marker in ["v=", "youtu.be/", "youtube.com/shorts/", "youtube.com/live/"] {
        if let Some(idx) = url.find(marker) {
            let rest = &url[idx + marker.len()..];
            let id: String = rest
                .chars()
                .take_while(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
                .collect();
            if id.len() == 11 {
                return Some(id);
            }
        }
    }
    None
}

/// Extract a tasteful vibrant accent color from album artwork (fast 8x8 downsample).
pub fn extract_accent_color(image: &NSImage) -> (f64, f64, f64) {
    let default = (0.36, 0.88, 0.82);
    let side = 8isize;
    let rep_opt = unsafe {
        NSBitmapImageRep::initWithBitmapDataPlanes_pixelsWide_pixelsHigh_bitsPerSample_samplesPerPixel_hasAlpha_isPlanar_colorSpaceName_bytesPerRow_bitsPerPixel(
            objc2::MainThreadMarker::new_unchecked().alloc(),
            ptr::null_mut(),
            side,
            side,
            8,
            4,
            true,
            false,
            &NSColorSpaceName::from_str("NSCalibratedRGBColorSpace"),
            0,
            0,
        )
    };
    let Some(rep) = rep_opt else { return default };
    let Some(ctx) = NSGraphicsContext::graphicsContextWithBitmapImageRep(&rep) else {
        return default;
    };

    let prev_ctx = NSGraphicsContext::currentContext();
    NSGraphicsContext::setCurrentContext(Some(&ctx));
    image.drawInRect_fromRect_operation_fraction(
        CGRect::new(
            CGPoint::new(0.0, 0.0),
            CGSize::new(side as f64, side as f64),
        ),
        CGRect::new(CGPoint::new(0.0, 0.0), CGSize::new(0.0, 0.0)),
        objc2_app_kit::NSCompositingOperation::Copy,
        1.0,
    );
    NSGraphicsContext::setCurrentContext(prev_ctx.as_deref());

    let mut best = default;
    let mut best_score = 0.0_f64;
    for y in 0..side {
        for x in 0..side {
            if let Some(c) = rep.colorAtX_y(x, y) {
                let r = c.redComponent();
                let g = c.greenComponent();
                let b = c.blueComponent();
                let max_c = r.max(g).max(b);
                let min_c = r.min(g).min(b);
                let sat = if max_c > 0.01 {
                    (max_c - min_c) / max_c
                } else {
                    0.0
                };
                let luma = 0.299 * r + 0.587 * g + 0.114 * b;
                if luma > 0.22 && luma < 0.92 {
                    let score = sat * 0.75 + luma * 0.25;
                    if score > best_score {
                        best_score = score;
                        let lift = (0.72 / max_c.max(0.35)).clamp(1.0, 1.35);
                        best = (
                            (r * lift).min(1.0),
                            (g * lift).min(1.0),
                            (b * lift).min(1.0),
                        );
                    }
                }
            }
        }
    }

    if best_score > 0.28 { best } else { default }
}

// === Per-Source Playback Transport Controls (Idempotent Play & Pause!) ===

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TransportAction {
    /// Explicitly start/resume playback (never pauses an already-playing source!).
    Play,
    /// Explicitly pause playback (never resumes an already-paused source!).
    Pause,
    Next,
    Previous,
}

impl TransportAction {
    fn is_play_or_pause(self) -> bool {
        matches!(self, TransportAction::Play | TransportAction::Pause)
    }
}

/// Classify a player button's accessible label into actual live playback state:
/// - `Some(true)`  => button says "一時停止" / "Pause" (source is CURRENTLY PLAYING)
/// - `Some(false)` => button says "再生" / "Play" / "Replay" (source is CURRENTLY PAUSED)
/// - `None`        => not a play/pause button label
pub fn classify_play_pause_label(label: &str) -> Option<bool> {
    let lower = label.trim().to_lowercase();
    for bad in [
        "自動再生",
        "autoplay",
        "すべて再生",
        "シャッフル",
        "shuffle",
        "プレイリスト",
        "再生リスト",
        "playlist",
        "再生速度",
        "playback",
        "ミニプレーヤー",
        "miniplayer",
        "play all",
        "next",
        "次",
        "前",
        "prev",
        "radio",
        "ラジオ",
        "queue",
        "キュー",
        "mix",
    ] {
        if lower.contains(bad) {
            return None;
        }
    }
    if lower == "一時停止"
        || lower == "pause"
        || lower.starts_with("一時停止 ")
        || lower.starts_with("一時停止(")
        || lower.starts_with("一時停止（")
        || lower.starts_with("pause ")
        || lower.starts_with("pause(")
        || lower.starts_with("pause（")
    {
        return Some(true);
    }
    if lower == "再生"
        || lower == "play"
        || lower == "もう一度見る"
        || lower == "replay"
        || lower.starts_with("再生 ")
        || lower.starts_with("再生(")
        || lower.starts_with("再生（")
        || lower.starts_with("play ")
        || lower.starts_with("play(")
        || lower.starts_with("play（")
    {
        return Some(false);
    }
    None
}

#[derive(Debug, Clone)]
pub struct TransportTarget {
    pub source: MediaSource,
    pub pid: i32,
    #[allow(dead_code)]
    pub bundle_id: String,
    pub is_playing: bool,
    pub simultaneous_sources: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AxPressOutcome {
    /// Found a high-confidence player button and invoked AXPress.
    /// Never fire a second fallback toggle even if WebKit returns kAXErrorCannotComplete (-25204).
    Pressed,
    /// No matching player button was found in any visible AX tree.
    NotFound,
}

/// Dispatch Play/Pause, Next, or Previous strictly to the selected audio source
/// (never letting a global media key pause the wrong app, and never double-toggling!).
pub fn send_transport(target: TransportTarget, action: TransportAction) {
    std::thread::spawn(move || {
        let handled = match target.source {
            MediaSource::AppleMusic => send_applescript_transport("Music", action),
            MediaSource::Spotify => send_applescript_transport("Spotify", action),
            MediaSource::WebApp => {
                ax_press_transport_button(target.pid, action, target.is_playing)
                    == AxPressOutcome::Pressed
            }
            MediaSource::Safari => {
                match ax_press_transport_button(target.pid, action, target.is_playing) {
                    AxPressOutcome::Pressed => true,
                    AxPressOutcome::NotFound => {
                        send_safari_js_transport(action)
                            || (focus_safari_media_tab() && {
                                std::thread::sleep(std::time::Duration::from_millis(120));
                                ax_press_transport_button(target.pid, action, target.is_playing)
                                    == AxPressOutcome::Pressed
                            })
                    }
                }
            }
            MediaSource::Chrome => {
                match ax_press_transport_button(target.pid, action, target.is_playing) {
                    AxPressOutcome::Pressed => true,
                    AxPressOutcome::NotFound => send_chrome_js_transport(action),
                }
            }
            MediaSource::CoreAudioApp => {
                target.pid > 0
                    && ax_press_transport_button(target.pid, action, target.is_playing)
                        == AxPressOutcome::Pressed
            }
            MediaSource::None => false,
        };

        // Only fall back to global HID media key when 0 or 1 source is active AND no targeted
        // button was found, so we never double-toggle or pause a different app.
        if !handled && target.simultaneous_sources <= 1 {
            let key = match action {
                TransportAction::Play | TransportAction::Pause => NX_KEYTYPE_PLAY,
                TransportAction::Next => NX_KEYTYPE_NEXT,
                TransportAction::Previous => NX_KEYTYPE_PREVIOUS,
            };
            post_system_media_key(key);
        }
    });
}

fn send_applescript_transport(app_name: &str, action: TransportAction) -> bool {
    let verb = match action {
        TransportAction::Play => "play",
        TransportAction::Pause => "pause",
        TransportAction::Next => "next track",
        TransportAction::Previous => "previous track",
    };
    let script = format!(r#"tell application "{app_name}" to {verb}"#);
    Command::new("/usr/bin/osascript")
        .arg("-e")
        .arg(&script)
        .output()
        .is_ok_and(|o| o.status.success())
}

fn js_transport_snippet(action: TransportAction) -> &'static str {
    match action {
        TransportAction::Play => {
            r#"(function(){var v=document.querySelector('video,audio');if(v){if(v.paused)v.play();return "ok";}var b=document.querySelector('ytmusic-player-bar #play-pause-button, .ytp-play-button, button[data-testid="control-button-playpause"], .playControl');if(b){b.click();return "ok";}return "";})()"#
        }
        TransportAction::Pause => {
            r#"(function(){var v=document.querySelector('video,audio');if(v){if(!v.paused)v.pause();return "ok";}var b=document.querySelector('ytmusic-player-bar #play-pause-button, .ytp-play-button, button[data-testid="control-button-playpause"], .playControl');if(b){b.click();return "ok";}return "";})()"#
        }
        TransportAction::Next => {
            r#"(function(){var b=document.querySelector('ytmusic-player-bar .next-button, .ytp-next-button, button[data-testid="control-button-skip-forward"], .skipControl__next');if(b){b.click();return "ok";}return "";})()"#
        }
        TransportAction::Previous => {
            r#"(function(){var b=document.querySelector('ytmusic-player-bar .previous-button, .ytp-prev-button, button[data-testid="control-button-skip-back"], .skipControl__previous');if(b){b.click();return "ok";}return "";})()"#
        }
    }
}

fn send_safari_js_transport(action: TransportAction) -> bool {
    let js = js_transport_snippet(action).replace('\\', "\\\\").replace('"', "\\\"");
    let script = format!(
        r#"
tell application "Safari"
    repeat with w in windows
        repeat with t in tabs of w
            set u to URL of t
            if u contains "youtube.com/watch" or u contains "youtube.com/shorts" or u contains "youtube.com/live" or u contains "music.youtube.com" or u contains "open.spotify.com" or u contains "music.apple.com" or u contains "soundcloud.com" or u contains "twitch.tv" or u contains "nicovideo.jp/watch" or u contains "netflix.com/watch" or u contains "abema.tv" then
                set r to do JavaScript "{js}" in t
                if r is "ok" then return "ok"
            end if
        end repeat
    end repeat
    repeat with w in windows
        repeat with t in tabs of w
            set u to URL of t
            if u contains "youtube.com" then
                set r to do JavaScript "{js}" in t
                if r is "ok" then return "ok"
            end if
        end repeat
    end repeat
    return ""
end tell
"#
    );
    run_osascript(&script).is_some_and(|s| s == "ok")
}

fn send_chrome_js_transport(action: TransportAction) -> bool {
    let js = js_transport_snippet(action).replace('\\', "\\\\").replace('"', "\\\"");
    let script = format!(
        r#"
tell application "Google Chrome"
    repeat with w in windows
        repeat with t in tabs of w
            set u to URL of t
            if u contains "youtube.com/watch" or u contains "youtube.com/shorts" or u contains "youtube.com/live" or u contains "music.youtube.com" or u contains "open.spotify.com" or u contains "music.apple.com" or u contains "soundcloud.com" or u contains "twitch.tv" or u contains "nicovideo.jp/watch" or u contains "netflix.com/watch" or u contains "abema.tv" then
                set r to execute t javascript "{js}"
                if r is "ok" then return "ok"
            end if
        end repeat
    end repeat
    repeat with w in windows
        repeat with t in tabs of w
            set u to URL of t
            if u contains "youtube.com" then
                set r to execute t javascript "{js}"
                if r is "ok" then return "ok"
            end if
        end repeat
    end repeat
    return ""
end tell
"#
    );
    run_osascript(&script).is_some_and(|s| s == "ok")
}

/// Switch Safari's background window tab to the playing media tab WITHOUT activating Safari,
/// so WebKit exposes its AXWebArea for `AXPress` even if it was a hidden background tab.
fn focus_safari_media_tab() -> bool {
    let script = r#"
tell application "Safari"
    repeat with w in windows
        repeat with t in tabs of w
            set u to URL of t
            if u contains "youtube.com/watch" or u contains "youtube.com/shorts" or u contains "youtube.com/live" or u contains "music.youtube.com" or u contains "open.spotify.com" or u contains "music.apple.com" or u contains "soundcloud.com" or u contains "twitch.tv" or u contains "nicovideo.jp/watch" or u contains "netflix.com/watch" or u contains "abema.tv" then
                set current tab of w to t
                return "ok"
            end if
        end repeat
    end repeat
    repeat with w in windows
        repeat with t in tabs of w
            set u to URL of t
            if u contains "youtube.com" then
                set current tab of w to t
                return "ok"
            end if
        end repeat
    end repeat
    return ""
end tell
"#;
    run_osascript(script).is_some_and(|s| s == "ok")
}

unsafe fn ax_copy_string_array(el: AXUIElementRef, attr: &CFString) -> Vec<String> {
    let mut val: CFTypeRef = ptr::null();
    let err = unsafe { AXUIElementCopyAttributeValue(el, attr as *const CFString, &mut val) };
    if err != 0 || val.is_null() {
        return Vec::new();
    }
    let mut out = Vec::new();
    if unsafe { CFGetTypeID(val) == CFArrayGetTypeID() } {
        let count = unsafe { CFArrayGetCount(val) }.min(24);
        for i in 0..count {
            let item = unsafe { CFArrayGetValueAtIndex(val, i) };
            if !item.is_null() && unsafe { CFGetTypeID(item) == CFStringGetTypeID() } {
                let s = unsafe { &*(item as *const CFString) }.to_string();
                if !s.is_empty() {
                    out.push(s);
                }
            }
        }
    }
    unsafe { CFRelease(val) };
    out
}

fn is_player_bar_container(dom_id: Option<&str>, dom_classes: &[String]) -> bool {
    if let Some(id) = dom_id {
        if matches!(
            id,
            "play-pause-button"
                | "left-controls"
                | "movie_player"
                | "player-bar-background"
                | "ytmusic-player-bar"
                | "miniplayer"
        ) {
            return true;
        }
    }
    dom_classes.iter().any(|c| {
        let lower = c.to_lowercase();
        lower.contains("ytmusic-player-bar")
            || lower.contains("left-controls-buttons")
            || lower == "ytp-chrome-controls"
            || lower == "ytp-left-controls"
            || lower == "playcontrols"
            || lower.contains("player-controls")
            || lower.contains("miniplayer")
    })
}

fn is_yt_miniplayer_marker(dom_id: Option<&str>, dom_classes: &[String]) -> bool {
    if let Some(id) = dom_id {
        let low = id.to_lowercase();
        if low.contains("miniplayer") || low == "info-bar" || low == "card-owner-name" {
            return true;
        }
    }
    dom_classes
        .iter()
        .any(|c| c.to_lowercase().contains("miniplayer"))
}

fn is_yt_feed_container(dom_id: Option<&str>, dom_classes: &[String]) -> bool {
    if let Some(id) = dom_id {
        if matches!(id, "contents" | "primary" | "page-manager") {
            return dom_classes.iter().any(|c| {
                let low = c.to_lowercase();
                low.contains("ytd-browse")
                    || low.contains("ytd-rich-grid")
                    || low.contains("ytd-search")
            });
        }
    }
    dom_classes.iter().any(|c| {
        let low = c.to_lowercase();
        low.contains("ytd-browse")
            || low.contains("ytd-rich-grid")
            || low.contains("ytd-rich-item")
            || low.contains("ytd-video-renderer")
            || low.contains("ytd-shelf-renderer")
            || low.contains("ytd-search")
    })
}

fn is_yt_player_chrome_control(dom_id: Option<&str>, dom_classes: &[String]) -> bool {
    if let Some(id) = dom_id {
        if id.starts_with("ytp-") {
            return true;
        }
    }
    dom_classes.iter().any(|c| {
        c.starts_with("ytp-chrome")
            || c.starts_with("ytp-time")
            || c.starts_with("ytp-tooltip")
            || c.starts_with("ytp-bezel")
            || c.starts_with("ytp-settings")
            || c.starts_with("ytp-volume")
            || c.starts_with("ytp-caption")
    })
}

pub fn is_yt_miniplayer_ui_noise(text: &str) -> bool {
    let t = text.trim();
    if t.is_empty() || matches!(t, "•" | "・" | "·" | "/" | "-" | "|") {
        return true;
    }
    if parse_clock_secs(t).is_some() {
        return true;
    }
    if let Some((l, r)) = t.split_once('/') {
        if parse_clock_secs(l).is_some() && parse_clock_secs(r).is_some() {
            return true;
        }
    }
    let low = t.to_lowercase();
    if matches!(
        low.as_str(),
        "ミニプレーヤー"
            | "miniplayer"
            | "展開"
            | "expand"
            | "閉じる"
            | "close"
            | "再生"
            | "play"
            | "一時停止"
            | "pause"
            | "ミュート"
            | "mute"
            | "ミュート解除"
            | "unmute"
            | "自動再生"
            | "autoplay"
            | "字幕"
            | "設定"
            | "youtube"
            | "ライブ"
            | "live"
    ) {
        return true;
    }
    if t.ends_with(" を再生") || low.starts_with("キーボード ショートカット") {
        return true;
    }
    false
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MiniplayerTextCandidate {
    pub text: String,
    pub is_title: bool,
    pub is_subtitle: bool,
}

/// Parse tail-ordered (`AXDirectionPrevious`) static text candidates inside `<ytd-miniplayer>`
/// into `(title, subtitle)`.
pub fn parse_yt_miniplayer_texts(
    tail_candidates: &[MiniplayerTextCandidate],
) -> (Option<String>, Option<String>) {
    let mut explicit_title: Option<String> = None;
    let mut explicit_subtitle: Option<String> = None;
    let mut fallback_in_dom_order: Vec<String> = Vec::new();

    for c in tail_candidates {
        let t = c.text.trim();
        if is_yt_miniplayer_ui_noise(t) {
            continue;
        }
        if c.is_title && explicit_title.is_none() {
            explicit_title = Some(t.to_string());
        } else if c.is_subtitle && explicit_subtitle.is_none() {
            explicit_subtitle = Some(t.to_string());
        }
    }

    // Reverse tail-order back into DOM order (title appears before subtitle inside #info-bar)
    for c in tail_candidates.iter().rev() {
        let t = c.text.trim();
        if is_yt_miniplayer_ui_noise(t) {
            continue;
        }
        if !fallback_in_dom_order.iter().any(|x| x == t) {
            fallback_in_dom_order.push(t.to_string());
        }
    }

    let title = explicit_title.or_else(|| fallback_in_dom_order.first().cloned());
    let subtitle = explicit_subtitle.or_else(|| {
        fallback_in_dom_order
            .into_iter()
            .find(|s| title.as_deref() != Some(s.as_str()))
    });
    (title, subtitle)
}

#[derive(Debug, Default)]
struct MiniplayerAncestorFlags {
    in_miniplayer: bool,
    in_movie_player: bool,
    in_feed: bool,
    in_chrome_controls: bool,
    in_playlist_queue_item: bool,
    is_title_el: bool,
    is_subtitle_el: bool,
    is_ytp_title_link: bool,
    is_info_bar_or_selected: bool,
}

unsafe fn ax_inspect_miniplayer_ancestry(
    el: AXUIElementRef,
    max_hops: usize,
) -> MiniplayerAncestorFlags {
    let dom_id_key = CFString::from_str("AXDOMIdentifier");
    let dom_cls_key = CFString::from_str("AXDOMClassList");
    let parent_key = CFString::from_str("AXParent");

    let mut flags = MiniplayerAncestorFlags::default();
    let mut cur = unsafe { CFRetain(el as CFTypeRef) as AXUIElementRef };

    for hop in 0..=max_hops {
        let id = unsafe { ax_copy_string_or_url(cur, &dom_id_key) };
        let cls = unsafe { ax_copy_string_array(cur, &dom_cls_key) };

        if is_yt_miniplayer_marker(id.as_deref(), &cls) {
            flags.in_miniplayer = true;
        }
        if id.as_deref() == Some("movie_player")
            || cls.iter().any(|c| c == "html5-video-player")
        {
            flags.in_movie_player = true;
        }
        if is_yt_feed_container(id.as_deref(), &cls) {
            flags.in_feed = true;
        }
        if is_yt_player_chrome_control(id.as_deref(), &cls) {
            flags.in_chrome_controls = true;
        }

        if let Some(ref i) = id {
            let low = i.to_lowercase();
            if low == "card-owner-name" || low == "owner-name" || low == "channel-name" {
                flags.is_subtitle_el = true;
            }
            if low == "info-bar" {
                flags.is_info_bar_or_selected = true;
            }
        }
        for c in &cls {
            let low = c.to_lowercase();
            if low.contains("playlist-panel-video-renderer")
                || low.contains("ytd-playlist-panel")
            {
                flags.in_playlist_queue_item = true;
            }
            if low == "ytp-title-link" || low == "ytp-youtube-button" {
                flags.is_ytp_title_link = true;
            }
            if low == "miniplayer-title"
                || (hop <= 2
                    && low.contains("title")
                    && !low.contains("subtitle")
                    && !low.contains("playlist"))
            {
                flags.is_title_el = true;
            }
            if low == "owner-name"
                || low.contains("subtitle")
                || low.contains("channel-name")
                || low.contains("playlist-name")
                || low.contains("owner")
            {
                flags.is_subtitle_el = true;
            }
            if low.contains("info-bar") || low == "selected" {
                flags.is_info_bar_or_selected = true;
            }
        }

        if flags.in_miniplayer
            && !flags.in_playlist_queue_item
            && (flags.is_title_el || flags.is_subtitle_el || flags.is_ytp_title_link)
        {
            unsafe { CFRelease(cur as CFTypeRef) };
            return flags;
        }
        if flags.in_feed && !flags.in_miniplayer && !flags.in_movie_player {
            unsafe { CFRelease(cur as CFTypeRef) };
            return flags;
        }

        if hop == max_hops {
            unsafe { CFRelease(cur as CFTypeRef) };
            break;
        }
        let mut parent: CFTypeRef = ptr::null();
        let err = unsafe {
            AXUIElementCopyAttributeValue(cur, &*parent_key as *const CFString, &mut parent)
        };
        unsafe { CFRelease(cur as CFTypeRef) };
        if err != 0 || parent.is_null() {
            break;
        }
        cur = parent as AXUIElementRef;
    }

    flags
}

#[derive(Debug, Default)]
struct YoutubeMiniplayerInfo {
    title: Option<String>,
    subtitle: Option<String>,
    video_id: Option<String>,
    is_playing: Option<bool>,
    elapsed_secs: f64,
    duration_secs: f64,
}

/// Inspect a YouTube non-watch page's `AXWebArea` (e.g. `https://www.youtube.com/`)
/// from the **TOP** (`AXDirectionNext`, where Safari's AX tree places `<ytd-miniplayer>` at indices 0..5!).
/// Strictly requires `in_miniplayer == true` so homepage feed cards & hover previews can NEVER false-match!
unsafe fn ax_read_youtube_miniplayer(wa: AXUIElementRef) -> Option<YoutubeMiniplayerInfo> {
    let url_key = CFString::from_str("AXURL");
    let val_key = CFString::from_str("AXValue");
    let title_key = CFString::from_str("AXTitle");
    let desc_key = CFString::from_str("AXDescription");
    let help_key = CFString::from_str("AXHelp");

    let mut info = YoutubeMiniplayerInfo::default();
    let mut found_mini_control = false;

    // 1. Check head buttons (`AXDirectionNext`, limit 12):
    // Live Safari 27 AX layout:
    //   NEXT_BTN[0] = "閉じる" (in_mini=true)
    //   NEXT_BTN[1] = "拡大（i）" (in_mini=true)
    //   NEXT_BTN[2] = "一時停止（k）" / "再生（k）" (in_mini=true)
    //   NEXT_BTN[3] = "0 分 7 秒 / 5 分 7 秒" (in_mp=true)
    let btns = unsafe { ax_webkit_search_elements(wa, "AXButtonSearchKey", "AXDirectionNext", 12) };
    for el in btns {
        if let Some(label) = unsafe { ax_fast_button_label(el, &desc_key, &title_key, &help_key) } {
            if info.is_playing.is_none() {
                if let Some(st) = classify_play_pause_label(&label) {
                    let flags = unsafe { ax_inspect_miniplayer_ancestry(el, 6) };
                    if flags.in_miniplayer && unsafe { ax_is_non_zero_size(el) } {
                        info.is_playing = Some(st);
                        found_mini_control = true;
                    }
                }
            }
            if info.duration_secs <= 0.0 && (label.contains('/') || label.contains("分")) {
                if let Some((e, d)) = parse_youtube_time_label(&label) {
                    let flags = unsafe { ax_inspect_miniplayer_ancestry(el, 5) };
                    if flags.in_miniplayer || flags.in_movie_player {
                        info.elapsed_secs = e;
                        info.duration_secs = d;
                    }
                }
            }
        }
        unsafe { CFRelease(el as CFTypeRef) };
    }

    // 2. Check head headings (`AXDirectionNext`, limit 6):
    // Live Safari 27 AX layout: NEXT_HDG[0] is `<h1 class="title meta style-scope ytd-miniplayer">`!
    let headings =
        unsafe { ax_webkit_search_elements(wa, "AXHeadingSearchKey", "AXDirectionNext", 6) };
    for el in headings {
        if info.title.is_none() {
            let flags = unsafe { ax_inspect_miniplayer_ancestry(el, 5) };
            if flags.in_miniplayer
                && !flags.in_playlist_queue_item
                && unsafe { ax_is_non_zero_size(el) }
            {
                found_mini_control = true;
                if let Some(u) = unsafe { ax_copy_string_or_url(el, &url_key) } {
                    info.video_id = extract_youtube_video_id(&u);
                }
                if let Some(t) = unsafe { ax_extract_element_text(el, 2) } {
                    if !is_yt_miniplayer_ui_noise(&t) {
                        info.title = Some(t);
                    }
                }
            }
        }
        unsafe { CFRelease(el as CFTypeRef) };
    }

    // Short-circuit immediately (~2ms!) if NO genuine `<ytd-miniplayer>` element exists at the top
    if !found_mini_control {
        return None;
    }

    // 3. Read exact miniplayer title & subtitle (`NEXT_TXT[0]` title, `NEXT_TXT[1]` Mix/channel)
    if info.title.is_none() || info.subtitle.is_none() {
        let texts =
            unsafe { ax_webkit_search_elements(wa, "AXStaticTextSearchKey", "AXDirectionNext", 12) };
        let mut cands: Vec<MiniplayerTextCandidate> = Vec::new();
        for el in texts {
            let raw = unsafe {
                ax_copy_string_or_url(el, &val_key)
                    .or_else(|| ax_copy_string_or_url(el, &title_key))
                    .unwrap_or_default()
            };
            if !is_yt_miniplayer_ui_noise(&raw) {
                let flags = unsafe { ax_inspect_miniplayer_ancestry(el, 6) };
                if flags.in_miniplayer
                    && !flags.in_chrome_controls
                    && !flags.in_playlist_queue_item
                    && unsafe { ax_is_non_zero_size(el) }
                {
                    cands.push(MiniplayerTextCandidate {
                        text: raw,
                        is_title: flags.is_title_el,
                        is_subtitle: flags.is_subtitle_el,
                    });
                }
            }
            unsafe { CFRelease(el as CFTypeRef) };
        }
        // `AXDirectionNext` returns elements in forward DOM order; reverse for `parse_yt_miniplayer_texts`
        cands.reverse();
        let (parsed_title, parsed_sub) = parse_yt_miniplayer_texts(&cands);
        if info.title.is_none() {
            info.title = parsed_title;
        }
        if info.subtitle.is_none() {
            info.subtitle = parsed_sub;
        }
    }

    // 4. Optional live `watch?v=` link STRICTLY inside `<ytd-miniplayer>` (NEVER homepage feed!)
    if info.video_id.is_none() {
        let links =
            unsafe { ax_webkit_search_elements(wa, "AXLinkSearchKey", "AXDirectionNext", 15) };
        let mut best_id: Option<(i32, String)> = None;
        for el in links {
            if let Some(u) = unsafe { ax_copy_string_or_url(el, &url_key) } {
                if let Some(vid) = extract_youtube_video_id(&u) {
                    let flags = unsafe { ax_inspect_miniplayer_ancestry(el, 6) };
                    if flags.is_ytp_title_link || flags.in_miniplayer {
                        let ltext = unsafe { ax_extract_element_text(el, 1) }
                            .filter(|t| !is_yt_miniplayer_ui_noise(t));
                        let score = if flags.is_ytp_title_link {
                            100
                        } else if let (Some(mt), Some(lt)) = (&info.title, &ltext) {
                            if titles_match_fuzzy(mt, lt, lt) { 90 } else { 0 }
                        } else if flags.is_info_bar_or_selected {
                            75
                        } else {
                            0
                        };
                        if score > best_id.as_ref().map(|b| b.0).unwrap_or(0) {
                            best_id = Some((score, vid));
                        }
                    }
                }
            }
            unsafe { CFRelease(el as CFTypeRef) };
        }
        info.video_id = best_id.map(|(_, vid)| vid);
    }

    if info.title.is_some() || info.video_id.is_some() || info.is_playing.is_some() {
        Some(info)
    } else {
        None
    }
}

/// Extract live `(elapsed_secs, duration_secs)` from a YouTube watch page's `.ytp-time-contents` button.
unsafe fn ax_read_youtube_watch_clock(wa: AXUIElementRef) -> (f64, f64) {
    let desc_key = CFString::from_str("AXDescription");
    let title_key = CFString::from_str("AXTitle");
    let btns = unsafe { ax_webkit_search_elements(wa, "AXButtonSearchKey", "AXDirectionNext", 22) };
    let mut clock = (0.0, 0.0);
    for el in btns {
        if clock.1 <= 0.0 {
            if let Some(lbl) = unsafe {
                ax_copy_string_or_url(el, &desc_key).or_else(|| ax_copy_string_or_url(el, &title_key))
            } {
                if lbl.contains('/') {
                    if let Some(parsed) = parse_youtube_time_label(&lbl) {
                        clock = parsed;
                    }
                }
            }
        }
        unsafe { CFRelease(el as CFTypeRef) };
    }
    clock
}

/// Inspect an audible non-media visible tab (e.g. Google Search embedded YouTube player,
/// X/Twitter, Reddit, blogs) so TachyonNotch tracks the ACTUALLY playing active tab
/// instead of falling back to a silent background YouTube tab!
unsafe fn ax_read_embedded_media_in_web_area(
    wa: AXUIElementRef,
    url: &str,
    win_title: &str,
) -> BrowserVisibleMedia {
    let url_key = CFString::from_str("AXURL");
    let title_key = CFString::from_str("AXTitle");
    let desc_key = CFString::from_str("AXDescription");

    let playing = unsafe { ax_detect_playing_in_web_area(wa, false) };
    let (elapsed_secs, duration_secs) = unsafe { ax_read_youtube_watch_clock(wa) };

    // Look for an embedded YouTube watch link (`.ytp-title-link` or top YouTube link on Google Video overlay)
    let mut video_id: Option<String> = None;
    let mut yt_link_title: Option<String> = None;
    let links = unsafe { ax_webkit_search_elements(wa, "AXLinkSearchKey", "AXDirectionNext", 30) };
    let mut best_score = 0i32;
    for el in links {
        if best_score < 100 {
            if let Some(u) = unsafe { ax_copy_string_or_url(el, &url_key) } {
                if let Some(vid) = extract_youtube_video_id(&u) {
                    let flags = unsafe { ax_inspect_miniplayer_ancestry(el, 4) };
                    let score = if flags.is_ytp_title_link {
                        100
                    } else if url.contains("google.com/search") {
                        80
                    } else {
                        50
                    };
                    if score > best_score {
                        best_score = score;
                        video_id = Some(vid);
                        yt_link_title = unsafe { ax_extract_element_text(el, 1) }
                            .filter(|t| !is_yt_miniplayer_ui_noise(t) && !is_generic_youtube_title(t));
                    }
                }
            }
        }
        unsafe { CFRelease(el as CFTypeRef) };
    }

    let mut page_title = yt_link_title
        .or_else(|| unsafe { ax_copy_string_or_url(wa, &title_key) })
        .or_else(|| unsafe { ax_copy_string_or_url(wa, &desc_key) })
        .unwrap_or_else(|| win_title.to_string());

    // On Google Search video viewer, the first heading is the actual video title
    if url.contains("google.com/search") && video_id.is_none() {
        let hdgs =
            unsafe { ax_webkit_search_elements(wa, "AXHeadingSearchKey", "AXDirectionNext", 6) };
        for el in hdgs {
            if let Some(h) = unsafe { ax_extract_element_text(el, 2) } {
                if !h.is_empty() && !is_yt_miniplayer_ui_noise(&h) && h != "検索結果" && h != "Google"
                {
                    page_title = h;
                    unsafe { CFRelease(el as CFTypeRef) };
                    break;
                }
            }
            unsafe { CFRelease(el as CFTypeRef) };
        }
    }

    BrowserVisibleMedia {
        title: page_title,
        artist_override: None,
        url: url.to_string(),
        video_id,
        is_playing: playing.or(Some(true)),
        elapsed_secs,
        duration_secs,
        is_youtube_miniplayer: false,
    }
}

#[derive(Debug, Default)]
struct SafariWindowChromeAudio {
    saw_chrome: bool,
    active_tab_audible: bool,
    audible_tab_titles: Vec<String>,
}

/// Fast (~1-2ms) Safari window chrome scan (`AXToolbar` + `AXTabGroup`, NEVER descending into `AXWebArea`)
/// to detect Safari's own speaker indicator buttons (`🔊`) on the active address bar and any background tabs.
unsafe fn ax_inspect_safari_window_chrome(win: AXUIElementRef) -> SafariWindowChromeAudio {
    let role_key = CFString::from_str("AXRole");
    let id_key = CFString::from_str("AXIdentifier");
    let title_key = CFString::from_str("AXTitle");
    let desc_key = CFString::from_str("AXDescription");
    let val_key = CFString::from_str("AXValue");
    let kids_key = CFString::from_str("AXChildren");

    let mut out = SafariWindowChromeAudio::default();
    // Stack carries (element, depth, in_toolbar, enclosing_tab_title, enclosing_tab_selected)
    let mut stack: Vec<(AXUIElementRef, u8, bool, Option<String>, bool)> =
        vec![(unsafe { CFRetain(win as CFTypeRef) as AXUIElementRef }, 0, false, None, false)];
    let mut visited = 0usize;

    while let Some((el, depth, in_toolbar, tab_title, tab_selected)) = stack.pop() {
        visited += 1;
        if visited > 180 {
            unsafe { CFRelease(el as CFTypeRef) };
            break;
        }
        let role = unsafe { ax_copy_string_or_url(el, &role_key) }.unwrap_or_default();
        if role == "AXWebArea" || role == "AXScrollArea" {
            unsafe { CFRelease(el as CFTypeRef) };
            continue;
        }

        let next_in_toolbar = in_toolbar || role == "AXToolbar";
        if role == "AXToolbar" || role == "AXTabGroup" {
            out.saw_chrome = true;
        }

        let mut next_tab_title = tab_title;
        let mut next_tab_selected = tab_selected;
        if role == "AXRadioButton" {
            let t = unsafe {
                ax_copy_string_or_url(el, &title_key).or_else(|| ax_copy_string_or_url(el, &desc_key))
            };
            if let Some(title) = t {
                next_tab_title = Some(title);
                // Check AXValue == 1 (selected tab)
                let mut v: CFTypeRef = ptr::null();
                let mut is_sel = false;
                if unsafe {
                    AXUIElementCopyAttributeValue(el, &*val_key as *const CFString, &mut v)
                } == 0
                    && !v.is_null()
                {
                    let obj = v as *const AnyObject;
                    let is_num: bool = unsafe { msg_send![obj, isKindOfClass: NSNumber::class()] };
                    if is_num {
                        let n: &NSNumber = unsafe { &*(v as *const NSNumber) };
                        is_sel = n.intValue() != 0;
                    }
                    unsafe { CFRelease(v) };
                }
                next_tab_selected = is_sel;
            }
        }

        if matches!(role.as_str(), "AXButton" | "AXCheckBox" | "AXMenuButton") {
            let aid = unsafe { ax_copy_string_or_url(el, &id_key) };
            let ttl = unsafe { ax_copy_string_or_url(el, &title_key) };
            let dsc = unsafe { ax_copy_string_or_url(el, &desc_key) };
            if classify_safari_audio_button(aid.as_deref(), ttl.as_deref(), dsc.as_deref())
                == Some(true)
            {
                if let Some(ref tt) = next_tab_title {
                    if !out.audible_tab_titles.contains(tt) {
                        out.audible_tab_titles.push(tt.clone());
                    }
                    if next_tab_selected {
                        out.active_tab_audible = true;
                    }
                } else if next_in_toolbar {
                    out.active_tab_audible = true;
                }
            }
        }

        if depth < 7 {
            let mut kids: CFTypeRef = ptr::null();
            if unsafe {
                AXUIElementCopyAttributeValue(el, &*kids_key as *const CFString, &mut kids)
            } == 0
                && !kids.is_null()
            {
                if unsafe { CFGetTypeID(kids) == CFArrayGetTypeID() } {
                    let cnt = unsafe { CFArrayGetCount(kids) }.min(32);
                    for i in (0..cnt).rev() {
                        let c = unsafe { CFArrayGetValueAtIndex(kids, i) };
                        if !c.is_null() {
                            stack.push((
                                unsafe { CFRetain(c) as AXUIElementRef },
                                depth + 1,
                                next_in_toolbar,
                                next_tab_title.clone(),
                                next_tab_selected,
                            ));
                        }
                    }
                }
                unsafe { CFRelease(kids) };
            }
        }
        unsafe { CFRelease(el as CFTypeRef) };
    }
    out
}

/// Score an accessible element as a match for the requested media transport action.
/// Returns `0` for non-matches; higher scores (`100` = exact player DOM control) win.
pub fn score_transport_candidate(
    action: TransportAction,
    is_playing: bool,
    in_player_bar: bool,
    role: &str,
    dom_id: Option<&str>,
    dom_classes: &[String],
    label: &str,
) -> i32 {
    let is_clickable_role = matches!(role, "AXButton" | "AXLink" | "AXMenuButton");
    if !is_clickable_role {
        return 0;
    }

    let id = dom_id.unwrap_or("");
    let lower = label.trim().to_lowercase();

    match action {
        TransportAction::Play | TransportAction::Pause => {
            // 1. Exact DOM player button match (100% unambiguous on YT Music, YouTube, Spotify Web, SoundCloud)
            if id == "play-pause-button"
                || dom_classes.iter().any(|c| {
                    c == "ytp-play-button"
                        || c == "play-pause-button"
                        || c == "playControl"
                        || c.contains("control-button-playpause")
                })
            {
                return 120;
            }

            let Some(btn_shows_playing) = classify_play_pause_label(label) else {
                return 0;
            };

            if btn_shows_playing {
                let mut score = if is_playing { 95 } else { 75 };
                if in_player_bar {
                    score += 20;
                }
                if lower.contains("(k)") || lower.contains("（k）") {
                    score += 15;
                }
                return score;
            } else {
                let mut score = if !is_playing { 85 } else { 55 };
                if in_player_bar {
                    score += 25;
                }
                if lower.contains("(k)") || lower.contains("（k）") {
                    score += 20;
                }
                return score;
            }
        }
        TransportAction::Next => {
            if dom_classes.iter().any(|c| {
                c == "ytp-next-button"
                    || c == "next-button"
                    || c == "skipControl__next"
                    || c.contains("skip-forward")
            }) {
                return 120;
            }
            for bad in ["次を再生", "play next", "リスト", "playlist", "queue"] {
                if lower.contains(bad) {
                    return 0;
                }
            }
            if lower == "次へ"
                || lower == "次の曲"
                || lower == "次のトラック"
                || lower == "次の動画"
                || lower == "next"
                || lower == "next song"
                || lower == "next track"
                || lower.starts_with("次へ ")
                || lower.starts_with("次へ(")
                || lower.starts_with("次へ（")
                || lower.starts_with("next ")
                || lower.starts_with("next(")
                || lower.starts_with("next（")
            {
                return if in_player_bar { 105 } else { 85 };
            }
            0
        }
        TransportAction::Previous => {
            if dom_classes.iter().any(|c| {
                c == "ytp-prev-button"
                    || c == "previous-button"
                    || c == "skipControl__previous"
                    || c.contains("skip-back")
            }) {
                return 120;
            }
            if lower == "前へ"
                || lower == "前の曲"
                || lower == "前のトラック"
                || lower == "前の動画"
                || lower == "もう一回見る"
                || lower == "previous"
                || lower == "previous song"
                || lower == "previous track"
                || lower.starts_with("前へ ")
                || lower.starts_with("前へ(")
                || lower.starts_with("前へ（")
                || lower.starts_with("previous ")
                || lower.starts_with("previous(")
                || lower.starts_with("previous（")
            {
                return if in_player_bar { 105 } else { 85 };
            }
            0
        }
    }
}

/// Scan Safari windows for:
/// 1. Window chrome audio speaker indicators (`🔊` in address bar & tab strip)
/// 2. Visible media tabs, active YouTube Miniplayer (`<ytd-miniplayer>`), and audible embedded videos
///    (e.g. Google Search embedded YouTube player, X, Reddit, etc.)
/// Prioritizes whichever window actually has an audible active tab (`🔊`) or live playing player!
fn ax_scan_safari_windows(pid: i32) -> SafariAxScan {
    let mut scan = SafariAxScan::default();
    if pid <= 0 || !tcc::is_accessibility_trusted() {
        return scan;
    }
    unsafe {
        let app_el = AXUIElementCreateApplication(pid);
        if app_el.is_null() {
            return scan;
        }
        let windows_key = CFString::from_str("AXWindows");
        let role_key = CFString::from_str("AXRole");
        let title_key = CFString::from_str("AXTitle");
        let url_key = CFString::from_str("AXURL");
        let children_key = CFString::from_str("AXChildren");

        let mut windows: Vec<AXUIElementRef> = Vec::new();
        let mut arr: CFTypeRef = ptr::null();
        if AXUIElementCopyAttributeValue(app_el, &*windows_key as *const CFString, &mut arr) == 0
            && !arr.is_null()
        {
            if CFGetTypeID(arr) == CFArrayGetTypeID() {
                let count = CFArrayGetCount(arr).min(4);
                for i in 0..count {
                    let w = CFArrayGetValueAtIndex(arr, i);
                    if !w.is_null() {
                        windows.push(CFRetain(w) as AXUIElementRef);
                    }
                }
            }
            CFRelease(arr);
        }
        CFRelease(app_el as CFTypeRef);

        let mut best_vis_score = 0i32;

        for win in windows {
            let chrome = ax_inspect_safari_window_chrome(win);
            if chrome.saw_chrome {
                scan.saw_chrome = true;
            }
            if chrome.active_tab_audible || !chrome.audible_tab_titles.is_empty() {
                scan.any_audio_indicator = true;
            }
            for t in &chrome.audible_tab_titles {
                if !scan.audible_tab_titles.contains(t) {
                    scan.audible_tab_titles.push(t.clone());
                }
            }

            let win_title = ax_copy_string_or_url(win, &title_key).unwrap_or_default();
            let mut q: VecDeque<(AXUIElementRef, u8)> = VecDeque::new();
            q.push_back((win, 0));
            let mut seen = 0usize;
            let mut web_area: Option<AXUIElementRef> = None;

            while let Some((el, depth)) = q.pop_front() {
                seen += 1;
                if ax_copy_string_or_url(el, &role_key).as_deref() == Some("AXWebArea") {
                    web_area = Some(el);
                    break;
                }
                if depth < 12 && seen < 140 {
                    let mut kids: CFTypeRef = ptr::null();
                    if AXUIElementCopyAttributeValue(
                        el,
                        &*children_key as *const CFString,
                        &mut kids,
                    ) == 0
                        && !kids.is_null()
                    {
                        if CFGetTypeID(kids) == CFArrayGetTypeID() {
                            let cnt = CFArrayGetCount(kids).min(20);
                            for i in 0..cnt {
                                let c = CFArrayGetValueAtIndex(kids, i);
                                if !c.is_null() {
                                    q.push_back((CFRetain(c) as AXUIElementRef, depth + 1));
                                }
                            }
                        }
                        CFRelease(kids);
                    }
                }
                CFRelease(el as CFTypeRef);
            }
            while let Some((el, _)) = q.pop_front() {
                CFRelease(el as CFTypeRef);
            }

            if let Some(wa) = web_area {
                let url = ax_copy_string_or_url(wa, &url_key).unwrap_or_default();
                let mut cand: Option<(i32, BrowserVisibleMedia)> = None;

                let bg_tab_audible = !chrome.active_tab_audible && !chrome.audible_tab_titles.is_empty();

                if is_media_url(&url) {
                    let title = ax_copy_string_or_url(wa, &title_key)
                        .filter(|t| !t.trim().is_empty())
                        .unwrap_or(win_title);
                    let playing = ax_detect_playing_in_web_area(wa, false);
                    let (elapsed_secs, duration_secs) = if url.contains("youtube.com") {
                        ax_read_youtube_watch_clock(wa)
                    } else {
                        (0.0, 0.0)
                    };
                    if !title.is_empty() && !(bg_tab_audible && playing == Some(false)) {
                        let score = if chrome.active_tab_audible || playing == Some(true) {
                            100
                        } else if playing == Some(false) {
                            40
                        } else {
                            60
                        };
                        cand = Some((
                            score,
                            BrowserVisibleMedia {
                                title,
                                artist_override: None,
                                url,
                                video_id: None,
                                is_playing: playing,
                                elapsed_secs,
                                duration_secs,
                                is_youtube_miniplayer: false,
                            },
                        ));
                    }
                } else if is_youtube_host(&url) {
                    if let Some(mini) = ax_read_youtube_miniplayer(wa) {
                        if !(bg_tab_audible && mini.is_playing == Some(false)) {
                            let score = if chrome.active_tab_audible || mini.is_playing == Some(true)
                            {
                                100
                            } else if mini.is_playing == Some(false) {
                                40
                            } else {
                                55
                            };
                            cand = Some((
                                score,
                                BrowserVisibleMedia {
                                    title: mini.title.unwrap_or_default(),
                                    artist_override: mini.subtitle,
                                    url,
                                    video_id: mini.video_id,
                                    is_playing: mini.is_playing,
                                    elapsed_secs: mini.elapsed_secs,
                                    duration_secs: mini.duration_secs,
                                    is_youtube_miniplayer: true,
                                },
                            ));
                        }
                    }
                } else if !is_blank_or_start_page_url(&url)
                    && (chrome.active_tab_audible
                        || (!bg_tab_audible && ax_detect_playing_in_web_area(wa, false) == Some(true)))
                {
                    // Active visible tab HAS Safari's speaker icon (`🔊`) or a live playing embedded
                    // player (e.g. Google Search embedded YouTube, X, Reddit, blogs) -> read IT
                    // instead of jumping to a silent background YouTube tab!
                    let embedded = ax_read_embedded_media_in_web_area(wa, &url, &win_title);
                    cand = Some((100, embedded));
                }

                if let Some((score, media)) = cand {
                    if score > best_vis_score {
                        best_vis_score = score;
                        scan.visible_media = Some(media);
                    }
                }
                CFRelease(wa as CFTypeRef);
            }
        }
        scan
    }
}

/// Quickly inspect the target browser/WebApp's visible `AXWebArea` to read whether its
/// player button currently shows Pause (`Some(true)` = playing) or Play (`Some(false)` = paused).
fn ax_detect_playback_state(pid: i32) -> Option<bool> {
    if pid <= 0 || !tcc::is_accessibility_trusted() {
        return None;
    }
    unsafe {
        let app_el = AXUIElementCreateApplication(pid);
        if app_el.is_null() {
            return None;
        }

        let windows_key = CFString::from_str("AXWindows");
        let role_key = CFString::from_str("AXRole");
        let children_key = CFString::from_str("AXChildren");

        let mut windows: Vec<AXUIElementRef> = Vec::new();
        let mut arr: CFTypeRef = ptr::null();
        if AXUIElementCopyAttributeValue(app_el, &*windows_key as *const CFString, &mut arr) == 0
            && !arr.is_null()
        {
            if CFGetTypeID(arr) == CFArrayGetTypeID() {
                let count = CFArrayGetCount(arr).min(4);
                for i in 0..count {
                    let w = CFArrayGetValueAtIndex(arr, i);
                    if !w.is_null() {
                        windows.push(CFRetain(w) as AXUIElementRef);
                    }
                }
            }
            CFRelease(arr);
        }
        CFRelease(app_el as CFTypeRef);

        let mut best_state: Option<bool> = None;
        for win in windows {
            if best_state.is_some() {
                CFRelease(win as CFTypeRef);
                continue;
            }
            let mut q: VecDeque<(AXUIElementRef, u8)> = VecDeque::new();
            q.push_back((win, 0));
            let mut seen = 0usize;
            let mut web_area: Option<AXUIElementRef> = None;

            while let Some((el, depth)) = q.pop_front() {
                seen += 1;
                if ax_copy_string_or_url(el, &role_key).as_deref() == Some("AXWebArea") {
                    web_area = Some(el);
                    break;
                }
                if depth < 12 && seen < 140 {
                    let mut kids: CFTypeRef = ptr::null();
                    if AXUIElementCopyAttributeValue(
                        el,
                        &*children_key as *const CFString,
                        &mut kids,
                    ) == 0
                        && !kids.is_null()
                    {
                        if CFGetTypeID(kids) == CFArrayGetTypeID() {
                            let cnt = CFArrayGetCount(kids).min(20);
                            for i in 0..cnt {
                                let c = CFArrayGetValueAtIndex(kids, i);
                                if !c.is_null() {
                                    q.push_back((CFRetain(c) as AXUIElementRef, depth + 1));
                                }
                            }
                        }
                        CFRelease(kids);
                    }
                }
                CFRelease(el as CFTypeRef);
            }
            while let Some((el, _)) = q.pop_front() {
                CFRelease(el as CFTypeRef);
            }

            if let Some(wa) = web_area {
                best_state = ax_detect_playing_in_web_area(wa, false);
                CFRelease(wa as CFTypeRef);
            }
        }
        best_state
    }
}

/// Locate the player's Play, Pause, Next, or Previous button inside the target PID's
/// Accessibility tree and trigger `AXPress` idempotently (never inverting Play vs Pause!).
fn ax_press_transport_button(pid: i32, action: TransportAction, is_playing: bool) -> AxPressOutcome {
    if pid <= 0 || !tcc::is_accessibility_trusted() {
        return AxPressOutcome::NotFound;
    }
    unsafe {
        let app_el = AXUIElementCreateApplication(pid);
        if app_el.is_null() {
            return AxPressOutcome::NotFound;
        }

        let windows_key = CFString::from_str("AXWindows");
        let role_key = CFString::from_str("AXRole");
        let desc_key = CFString::from_str("AXDescription");
        let title_key = CFString::from_str("AXTitle");
        let help_key = CFString::from_str("AXHelp");
        let dom_id_key = CFString::from_str("AXDOMIdentifier");
        let dom_cls_key = CFString::from_str("AXDOMClassList");
        let children_key = CFString::from_str("AXChildren");
        let press_action = CFString::from_str("AXPress");

        // Gather all windows of this app
        let mut windows: Vec<AXUIElementRef> = Vec::new();
        let mut arr: CFTypeRef = ptr::null();
        let err = AXUIElementCopyAttributeValue(app_el, &*windows_key as *const CFString, &mut arr);
        if err == 0 && !arr.is_null() {
            if CFGetTypeID(arr) == CFArrayGetTypeID() {
                let count = CFArrayGetCount(arr).min(6);
                for i in 0..count {
                    let w = CFArrayGetValueAtIndex(arr, i);
                    if !w.is_null() {
                        windows.push(CFRetain(w) as AXUIElementRef);
                    }
                }
            }
            CFRelease(arr);
        }
        CFRelease(app_el as CFTypeRef);

        if windows.is_empty() {
            return AxPressOutcome::NotFound;
        }

        // Phase 1: Find all AXWebArea roots (depth up to 12, 200 nodes) or fall back to windows
        let mut web_areas: Vec<AXUIElementRef> = Vec::new();
        let mut non_web_windows: Vec<AXUIElementRef> = Vec::new();

        for &win in &windows {
            let mut q: VecDeque<(AXUIElementRef, u8)> = VecDeque::new();
            q.push_back((CFRetain(win as CFTypeRef) as AXUIElementRef, 0));
            let mut seen = 0usize;
            let mut found_web = false;

            while let Some((el, depth)) = q.pop_front() {
                seen += 1;
                let role = ax_copy_string_or_url(el, &role_key);
                if role.as_deref() == Some("AXWebArea") {
                    web_areas.push(el);
                    found_web = true;
                    break;
                }
                if depth < 12 && seen < 200 {
                    let mut kids: CFTypeRef = ptr::null();
                    let ke = AXUIElementCopyAttributeValue(
                        el,
                        &*children_key as *const CFString,
                        &mut kids,
                    );
                    if ke == 0 && !kids.is_null() {
                        if CFGetTypeID(kids) == CFArrayGetTypeID() {
                            let cnt = CFArrayGetCount(kids).min(20);
                            for i in 0..cnt {
                                let c = CFArrayGetValueAtIndex(kids, i);
                                if !c.is_null() {
                                    q.push_back((CFRetain(c) as AXUIElementRef, depth + 1));
                                }
                            }
                        }
                        CFRelease(kids);
                    }
                }
                CFRelease(el as CFTypeRef);
            }
            while let Some((el, _)) = q.pop_front() {
                CFRelease(el as CFTypeRef);
            }
            if !found_web {
                non_web_windows.push(CFRetain(win as CFTypeRef) as AXUIElementRef);
            }
        }
        for win in windows {
            CFRelease(win as CFTypeRef);
        }

        let mut best_el: Option<AXUIElementRef> = None;
        let mut best_score: i32 = 0;

        let evaluate_candidate = |el: AXUIElementRef,
                                  assumed_role: &str,
                                  bonus_from_bottom: i32,
                                  best_el: &mut Option<AXUIElementRef>,
                                  best_score: &mut i32| {
            // Fast 1-IPC label pre-filter: rejects ~95% of unrelated page buttons before
            // touching AXDOMIdentifier / AXDOMClassList / AXParent!
            let label = ax_fast_button_label(el, &desc_key, &title_key, &help_key)
                .unwrap_or_default();
            if label.is_empty() {
                return;
            }
            if action.is_play_or_pause() && classify_play_pause_label(&label).is_none() {
                return;
            }
            if !action.is_play_or_pause() {
                let quick = score_transport_candidate(
                    action,
                    is_playing,
                    true,
                    assumed_role,
                    None,
                    &[],
                    &label,
                );
                if quick == 0 {
                    return;
                }
            }

            let (dom_id, dom_classes, in_bar) = ax_ancestor_player_context(el, 5);
            let mut score = score_transport_candidate(
                action,
                is_playing,
                in_bar,
                assumed_role,
                dom_id.as_deref(),
                &dom_classes,
                &label,
            );
            if score > 0 {
                score += bonus_from_bottom;
                if score > *best_score {
                    if let Some(old) =
                        best_el.replace(CFRetain(el as CFTypeRef) as AXUIElementRef)
                    {
                        CFRelease(old as CFTypeRef);
                    }
                    *best_score = score;
                }
            }
        };

        // Phase 2A (FAST PATH): Native WebKit `AXUIElementsForSearchPredicate`!
        // Searches BOTH from bottom upward (YT Music / Spotify / SoundCloud — player bar is indices 0..12!)
        // and top downward (YouTube — `.ytp-play-button` is around index 9!).
        for &wa in &web_areas {
            // 1. Bottom-up buttons (player bar & YouTube `<ytd-miniplayer>` sit at the end of the DOM!)
            let tail_btns =
                ax_webkit_search_elements(wa, "AXButtonSearchKey", "AXDirectionPrevious", 65);
            for (idx, el) in tail_btns.into_iter().enumerate() {
                if best_score < 125 {
                    let bonus = if idx < 12 { 25 } else { 5 };
                    evaluate_candidate(el, "AXButton", bonus, &mut best_el, &mut best_score);
                }
                CFRelease(el as CFTypeRef);
            }

            // 2. Top-down buttons (YouTube `.ytp-play-button` sits near index 9!)
            if best_score < 120 {
                let head_btns =
                    ax_webkit_search_elements(wa, "AXButtonSearchKey", "AXDirectionNext", 35);
                for el in head_btns {
                    if best_score < 120 {
                        evaluate_candidate(el, "AXButton", 0, &mut best_el, &mut best_score);
                    }
                    CFRelease(el as CFTypeRef);
                }
            }

            // 3. Links for Next/Previous (YouTube's `.ytp-next-button` is an `<a class="ytp-next-button">`!)
            if best_score < 120 && !action.is_play_or_pause() {
                for dir in ["AXDirectionNext", "AXDirectionPrevious"] {
                    let links = ax_webkit_search_elements(wa, "AXLinkSearchKey", dir, 45);
                    let bonus = if dir == "AXDirectionPrevious" { 5 } else { 0 };
                    for el in links {
                        if best_score < 120 {
                            evaluate_candidate(el, "AXLink", bonus, &mut best_el, &mut best_score);
                        }
                        CFRelease(el as CFTypeRef);
                    }
                    if best_score >= 120 {
                        break;
                    }
                }
            }

            if best_score >= 120 {
                break;
            }
        }

        // Phase 2B (Fallback): Priority BFS for non-WebKit apps or if predicate returned nothing
        let fallback_roots: Vec<AXUIElementRef> = if best_score == 0 {
            let mut v = web_areas;
            v.extend(non_web_windows);
            v
        } else {
            for wa in web_areas {
                CFRelease(wa as CFTypeRef);
            }
            for w in non_web_windows {
                CFRelease(w as CFTypeRef);
            }
            Vec::new()
        };

        for root in fallback_roots {
            let mut queue: VecDeque<(AXUIElementRef, u8, bool)> = VecDeque::new();
            queue.push_back((root, 0, false));
            let mut visited = 0usize;

            while let Some((el, depth, parent_in_bar)) = queue.pop_front() {
                visited += 1;
                if visited > 1200 {
                    CFRelease(el as CFTypeRef);
                    break;
                }

                let role = ax_copy_string_or_url(el, &role_key).unwrap_or_default();
                let dom_id = ax_copy_string_or_url(el, &dom_id_key);
                let dom_classes = ax_copy_string_array(el, &dom_cls_key);
                let in_bar = parent_in_bar || is_player_bar_container(dom_id.as_deref(), &dom_classes);

                if matches!(role.as_str(), "AXButton" | "AXLink" | "AXMenuButton") {
                    let desc = ax_copy_string_or_url(el, &desc_key);
                    let title = ax_copy_string_or_url(el, &title_key);
                    let help = ax_copy_string_or_url(el, &help_key);
                    let label = desc
                        .as_deref()
                        .or(title.as_deref())
                        .or(help.as_deref())
                        .unwrap_or("");
                    let score = score_transport_candidate(
                        action,
                        is_playing,
                        in_bar,
                        &role,
                        dom_id.as_deref(),
                        &dom_classes,
                        label,
                    );
                    if score > best_score {
                        if let Some(old) =
                            best_el.replace(CFRetain(el as CFTypeRef) as AXUIElementRef)
                        {
                            CFRelease(old as CFTypeRef);
                        }
                        best_score = score;
                        if best_score >= 120 {
                            CFRelease(el as CFTypeRef);
                            break;
                        }
                    }
                }

                let should_descend = depth < 16
                    && !matches!(
                        role.as_str(),
                        "AXStaticText" | "AXImage" | "AXTextField" | "AXTextArea"
                    );
                if should_descend {
                    let mut kids: CFTypeRef = ptr::null();
                    let ke = AXUIElementCopyAttributeValue(
                        el,
                        &*children_key as *const CFString,
                        &mut kids,
                    );
                    if ke == 0 && !kids.is_null() {
                        if CFGetTypeID(kids) == CFArrayGetTypeID() {
                            let cnt = CFArrayGetCount(kids).min(48);
                            for i in 0..cnt {
                                let c = CFArrayGetValueAtIndex(kids, i);
                                if !c.is_null() {
                                    let child = CFRetain(c) as AXUIElementRef;
                                    // Prioritize player-bar subtrees immediately at front of BFS!
                                    if in_bar {
                                        queue.push_front((child, depth + 1, true));
                                    } else {
                                        queue.push_back((child, depth + 1, false));
                                    }
                                }
                            }
                        }
                        CFRelease(kids);
                    }
                }

                CFRelease(el as CFTypeRef);
            }

            while let Some((el, _, _)) = queue.pop_front() {
                CFRelease(el as CFTypeRef);
            }
            if best_score >= 120 {
                break;
            }
        }

        if let Some(btn) = best_el {
            // IDEMPOTENCY GUARD: inspect the button's actual live label right before pressing!
            // If the user clicked Pause and YouTube is ALREADY paused (button says "再生"/"Play"),
            // DO NOT press it — avoiding Play/Pause inversion completely!
            if action.is_play_or_pause() {
                let desc = ax_copy_string_or_url(btn, &desc_key);
                let title = ax_copy_string_or_url(btn, &title_key);
                let help = ax_copy_string_or_url(btn, &help_key);
                let live_label = desc
                    .as_deref()
                    .or(title.as_deref())
                    .or(help.as_deref())
                    .unwrap_or("");
                if let Some(actually_playing) = classify_play_pause_label(live_label) {
                    let want_playing = action == TransportAction::Play;
                    if actually_playing == want_playing {
                        CFRelease(btn as CFTypeRef);
                        return AxPressOutcome::Pressed;
                    }
                }
            }

            let press_err = AXUIElementPerformAction(btn, &*press_action as *const CFString);
            // If a wrapper returned kAXErrorActionUnsupported (-25206), try its child button once.
            if press_err == -25206 {
                let mut kids: CFTypeRef = ptr::null();
                if AXUIElementCopyAttributeValue(btn, &*children_key as *const CFString, &mut kids)
                    == 0
                    && !kids.is_null()
                {
                    if CFGetTypeID(kids) == CFArrayGetTypeID() && CFArrayGetCount(kids) > 0 {
                        let first = CFArrayGetValueAtIndex(kids, 0);
                        if !first.is_null() {
                            let _ = AXUIElementPerformAction(
                                first as AXUIElementRef,
                                &*press_action as *const CFString,
                            );
                        }
                    }
                    CFRelease(kids);
                }
            }
            CFRelease(btn as CFTypeRef);
            // WebKit dispatches AXPress asynchronously to WebContent.xpc and frequently returns
            // kAXErrorCannotComplete (-25204) even though the button click succeeded. Always treat
            // a matched button press as handled so we NEVER double-toggle via fallback!
            return AxPressOutcome::Pressed;
        }
        AxPressOutcome::NotFound
    }
}

pub fn send_seek(source: MediaSource, secs: f64) {
    std::thread::spawn(move || match source {
        MediaSource::AppleMusic => {
            let _ = run_osascript(&format!(
                r#"tell application "Music" to set player position to {secs:.2}"#
            ));
        }
        MediaSource::Spotify => {
            let _ = run_osascript(&format!(
                r#"tell application "Spotify" to set player position to {secs:.2}"#
            ));
        }
        _ => {}
    });
}

fn post_system_media_key(key_type: isize) {
    for down in [true, false] {
        let flags = if down { 0xa00isize } else { 0xb00isize };
        let data1 = (key_type << 16) | flags;
        if let Some(ev) = objc2_app_kit::NSEvent::otherEventWithType_location_modifierFlags_timestamp_windowNumber_context_subtype_data1_data2(
            objc2_app_kit::NSEventType::SystemDefined,
            CGPoint::new(0.0, 0.0),
            objc2_app_kit::NSEventModifierFlags::from_bits_retain(flags as usize),
            0.0,
            0,
            None,
            8,
            data1,
            -1,
        ) {
            if let Some(cg) = ev.CGEvent() {
                let ptr = objc2::rc::Retained::as_ptr(&cg) as CGEventRef;
                unsafe { CGEventPost(K_CG_HID_EVENT_TAP, ptr) };
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_youtube_video_id_and_cleans_title() {
        assert_eq!(
            extract_youtube_video_id("https://www.youtube.com/watch?v=dQw4w9WgXcQ&list=RD123"),
            Some("dQw4w9WgXcQ".to_string())
        );
        assert_eq!(
            extract_youtube_video_id("https://youtu.be/abcdefghijk"),
            Some("abcdefghijk".to_string())
        );
        assert_eq!(
            extract_youtube_video_id("https://www.youtube.com/shorts/1234567890A?feature=share"),
            Some("1234567890A".to_string())
        );
        let (title, artist) = clean_browser_media_title(
            "(1) Yoasobi - Idol - YouTube",
            "https://www.youtube.com/watch?v=dQw4w9WgXcQ",
            "Safari",
        );
        assert_eq!(title, "Idol");
        assert_eq!(artist, "Yoasobi");
    }

    #[test]
    fn webkit_gpu_separates_yt_music_webapp_from_safari() {
        let apps = vec![
            RunningAppInfo {
                pid: 1213,
                bundle_id: "com.apple.Safari".to_string(),
                localized_name: "Safari".to_string(),
                bundle_path: Some("/System/Applications/Safari.app".to_string()),
                is_regular: true,
                is_accessory: false,
            },
            RunningAppInfo {
                pid: 7694,
                bundle_id: "com.apple.Safari.WebApp.56FC6019".to_string(),
                localized_name: "YT Music".to_string(),
                bundle_path: Some("/Users/demo/Applications/YT Music.app".to_string()),
                is_regular: true,
                is_accessory: false,
            },
        ];

        let ytm = resolve_webkit_host_app("YT Music Graphics and Media", "com.apple.WebKit.GPU", &apps);
        assert_eq!(
            ytm.map(|a| a.bundle_id.as_str()),
            Some("com.apple.Safari.WebApp.56FC6019")
        );

        let safari =
            resolve_webkit_host_app("Safari Graphics and Media", "com.apple.WebKit.GPU", &apps);
        assert_eq!(safari.map(|a| a.bundle_id.as_str()), Some("com.apple.Safari"));
    }

    #[test]
    fn music_webapp_takes_priority_over_safari_browser() {
        let safari = PlayingProcess {
            pid: 1213,
            bundle_id: "com.apple.Safari".to_string(),
            app_name: "Safari".to_string(),
            bundle_path: None,
        };
        let ytm = PlayingProcess {
            pid: 7694,
            bundle_id: "com.apple.Safari.WebApp.56FC6019".to_string(),
            app_name: "YT Music".to_string(),
            bundle_path: None,
        };
        assert!(source_priority(&ytm) < source_priority(&safari));
    }

    #[test]
    fn encodes_utf8_query_and_cleans_topic_suffix() {
        assert_eq!(percent_encode_query("A B"), "A%20B");
        assert_eq!(clean_topic_author("Fujii Kaze - Topic"), "Fujii Kaze");
        assert_eq!(clean_topic_author("米津玄師 - トピック"), "米津玄師");
    }

    #[test]
    fn transport_candidate_scoring_picks_player_buttons_only() {
        // YT Music player bar play-pause button
        let ytm_bar = score_transport_candidate(
            TransportAction::Pause,
            true,
            true,
            "AXButton",
            Some("play-pause-button"),
            &[],
            "一時停止",
        );
        // Unrelated autoplay / playlist / shuffle buttons must score 0
        assert_eq!(
            score_transport_candidate(
                TransportAction::Play,
                true,
                false,
                "AXButton",
                None,
                &[],
                "すべて再生"
            ),
            0
        );
        assert_eq!(
            score_transport_candidate(
                TransportAction::Play,
                true,
                false,
                "AXButton",
                None,
                &[],
                "自動再生はオンです"
            ),
            0
        );
        assert_eq!(
            score_transport_candidate(
                TransportAction::Next,
                true,
                false,
                "AXButton",
                None,
                &[],
                "次を再生"
            ),
            0
        );
        assert!(ytm_bar >= 120);

        // Live play/pause state classification (including full-width Japanese parentheses!)
        assert_eq!(classify_play_pause_label("一時停止 (k)"), Some(true));
        assert_eq!(classify_play_pause_label("一時停止（k）"), Some(true));
        assert_eq!(
            classify_play_pause_label("一時停止 キーボード ショートカット k"),
            Some(true)
        );
        assert_eq!(classify_play_pause_label("Pause"), Some(true));
        assert_eq!(classify_play_pause_label("再生 (k)"), Some(false));
        assert_eq!(classify_play_pause_label("再生（k）"), Some(false));
        assert_eq!(classify_play_pause_label("Play"), Some(false));
        assert_eq!(classify_play_pause_label("もう一度見る"), Some(false));
        assert_eq!(classify_play_pause_label("自動再生はオンです"), None);
        assert_eq!(classify_play_pause_label("HELP EVER HURT COVER を再生"), None);

        // YouTube player button & next button (Japanese full-width & keyboard shortcut variants)
        assert!(
            score_transport_candidate(
                TransportAction::Pause,
                true,
                true,
                "AXButton",
                None,
                &["ytp-play-button".to_string()],
                "一時停止（k）"
            ) >= 120
        );
        assert!(
            score_transport_candidate(
                TransportAction::Next,
                true,
                true,
                "AXButton",
                None,
                &["ytp-next-button".to_string()],
                "次へ キーボード ショートカット SHIFT+n"
            ) >= 120
        );

        // YT Music tail player bar texts anchored on M:SS / M:SS clock
        let sample_bar: Vec<String> = vec![
            "2020年",
            " • ",
            "HELP EVER HURT NEVER",
            " • ",
            "藤井 風",
            "死ぬのがいいわ",
            "0:43 / 3:06",
            "月間視聴者数: 2300万 人",
        ]
        .into_iter()
        .map(String::from)
        .collect();
        let parsed = parse_ytmusic_player_bar_texts(&sample_bar);
        assert_eq!(
            parsed,
            Some((
                "死ぬのがいいわ".to_string(),
                Some("藤井 風".to_string()),
                Some("HELP EVER HURT NEVER".to_string()),
                43.0,
                186.0
            ))
        );
    }

    #[test]
    fn youtube_miniplayer_parsing_and_fuzzy_track_retention() {
        // Generic YouTube navigation titles vs real video titles
        assert!(is_generic_youtube_title("YouTube"));
        assert!(is_generic_youtube_title("(3) YouTube"));
        assert!(is_generic_youtube_title("登録チャンネル - YouTube"));
        assert!(is_generic_youtube_title("Subscriptions - YouTube"));
        assert!(!is_generic_youtube_title(
            "テリーのワンダーランド(DQM) BGM 【果てしなき旅】 - YouTube"
        ));

        // Ellipsis-truncated miniplayer title matches full cached title
        assert!(titles_match_fuzzy(
            "テリーのワンダーランド(DQM) BGM 【果てしな...",
            "テリーのワンダーランド(DQM) BGM 【果てしなき旅】",
            "(1) テリーのワンダーランド(DQM) BGM 【果てしなき旅】 - YouTube"
        ));
        assert!(titles_match_fuzzy(
            "Yoasobi - Idol",
            "Idol",
            "Yoasobi - Idol - YouTube"
        ));
        assert!(!titles_match_fuzzy(
            "全く別の動画タイトル",
            "テリーのワンダーランド(DQM) BGM 【果てしなき旅】",
            "テリーのワンダーランド(DQM) BGM 【果てしなき旅】 - YouTube"
        ));

        // Tail-ordered `<ytd-miniplayer>` static text parsing (filters noise + extracts title & mix)
        let tail_cands = vec![
            MiniplayerTextCandidate {
                text: "展開".to_string(),
                is_title: false,
                is_subtitle: false,
            },
            MiniplayerTextCandidate {
                text: "ミックスリスト - テリワン(DQM) BGM 【果てしなき旅】".to_string(),
                is_title: false,
                is_subtitle: true,
            },
            MiniplayerTextCandidate {
                text: "テリーのワンダーランド(DQM) BGM 【果てしなき旅】".to_string(),
                is_title: true,
                is_subtitle: false,
            },
            MiniplayerTextCandidate {
                text: "1:24 / 12:30".to_string(),
                is_title: false,
                is_subtitle: false,
            },
        ];
        assert_eq!(
            parse_yt_miniplayer_texts(&tail_cands),
            (
                Some("テリーのワンダーランド(DQM) BGM 【果てしなき旅】".to_string()),
                Some("ミックスリスト - テリワン(DQM) BGM 【果てしなき旅】".to_string()),
            )
        );

        // Positional fallback when YouTube renames CSS classes
        let renamed_cands = vec![
            MiniplayerTextCandidate {
                text: "Channel Foo".to_string(),
                is_title: false,
                is_subtitle: false,
            },
            MiniplayerTextCandidate {
                text: "My Great Video".to_string(),
                is_title: false,
                is_subtitle: false,
            },
        ];
        assert_eq!(
            parse_yt_miniplayer_texts(&renamed_cands),
            (Some("My Great Video".to_string()), Some("Channel Foo".to_string()))
        );

        // Recent browser YouTube track cache recovers video ID from truncated miniplayer title
        remember_browser_yt_track(
            MediaSource::Safari,
            "AbCdEf12345",
            "テリーのワンダーランド(DQM) BGM 【果てしなき旅】",
            "YouTube",
            "テリーのワンダーランド(DQM) BGM 【果てしなき旅】 - YouTube",
        );
        let hit = find_recent_browser_yt_by_title(
            MediaSource::Safari,
            "テリーのワンダーランド(DQM) BGM 【果てしな...",
        );
        assert_eq!(hit.as_ref().map(|h| h.video_id.as_str()), Some("AbCdEf12345"));
        assert!(find_recent_browser_yt_by_title(
            MediaSource::Chrome,
            "テリーのワンダーランド(DQM) BGM 【果てしな...",
        )
        .is_none());
    }

    #[test]
    fn parses_youtube_clock_and_safari_audio_indicators() {
        assert_eq!(
            parse_youtube_time_label("0 分 7 秒 / 5 分 7 秒"),
            Some((7.0, 307.0))
        );
        assert_eq!(
            parse_youtube_time_label("1 時間 2 分 3 秒 / 1 時間 10 分 0 秒"),
            Some((3723.0, 4200.0))
        );
        assert_eq!(
            parse_youtube_time_label("0 Minutes 24 Seconds / 3 Minutes 14 Seconds"),
            Some((24.0, 194.0))
        );
        assert_eq!(parse_youtube_time_label("0:43 / 3:06"), Some((43.0, 186.0)));
        assert_eq!(parse_youtube_time_label("展開"), None);

        // Safari toolbar & tab bar speaker button classification
        assert_eq!(
            classify_safari_audio_button(None, Some("このタブを消音"), None),
            Some(true)
        );
        assert_eq!(
            classify_safari_audio_button(Some("MuteButton"), None, Some("Mute This Page")),
            Some(true)
        );
        assert_eq!(
            classify_safari_audio_button(None, None, Some("このタブの消音を解除")),
            Some(false)
        );
        assert_eq!(
            classify_safari_audio_button(None, None, Some("Unmute This Tab")),
            Some(false)
        );
        // Non-audio Safari buttons must never match
        assert_eq!(
            classify_safari_audio_button(Some("ReloadButton"), Some("このページを再読み込み"), None),
            None
        );
        assert_eq!(
            classify_safari_audio_button(Some("NewTabButton"), None, Some("新規タブ")),
            None
        );
        assert_eq!(
            classify_safari_audio_button(None, None, Some("音声で検索")),
            None
        );
    }

    #[test]
    fn paused_browser_track_evicts_when_tab_closed() {
        // Start page / empty tab list always reports closed
        assert!(!paused_browser_track_matches_open_urls(
            "Safari|yt|DK64Video11",
            "https://www.youtube.com/watch?v=DK64Video11",
            &[],
        ));
        assert!(!paused_browser_track_matches_open_urls(
            "Safari|yt|DK64Video11",
            "https://www.youtube.com/watch?v=DK64Video11",
            &["favorites://".to_string(), "https://www.google.com/".to_string()],
        ));
        // Closing video A while YouTube homepage or a different video B is open evicts video A
        assert!(!paused_browser_track_matches_open_urls(
            "Safari|yt|DK64Video11",
            "https://www.youtube.com/watch?v=DK64Video11",
            &[
                "https://www.youtube.com/".to_string(),
                "https://www.youtube.com/watch?v=OtherVid222".to_string(),
            ],
        ));
        // Still-open exact YouTube watch tab stays alive
        assert!(paused_browser_track_matches_open_urls(
            "Safari|yt|DK64Video11",
            "https://www.youtube.com/watch?v=DK64Video11",
            &[
                "https://www.google.com/".to_string(),
                "https://www.youtube.com/watch?v=DK64Video11&t=42s".to_string(),
            ],
        ));
        // Embedded YouTube on Google Search stays alive while that search tab is open, evicts on close
        assert!(paused_browser_track_matches_open_urls(
            "Safari|yt|EmbedVid123",
            "https://www.google.com/search?q=mac+browsers",
            &["https://www.google.com/search?q=mac+browsers&hl=ja".to_string()],
        ));
        assert!(!paused_browser_track_matches_open_urls(
            "Safari|yt|EmbedVid123",
            "https://www.google.com/search?q=mac+browsers",
            &["favorites://".to_string()],
        ));
        // Non-YouTube media site (Twitch / radiko / Spotify Web)
        assert!(paused_browser_track_matches_open_urls(
            "Safari|Stream|",
            "https://www.twitch.tv/somechannel",
            &["https://www.twitch.tv/somechannel".to_string()],
        ));
        assert!(!paused_browser_track_matches_open_urls(
            "Safari|Stream|",
            "https://www.twitch.tv/somechannel",
            &["https://github.com/takyone/tachyon-suite".to_string()],
        ));

        // Cache clearing only removes the closed browser's cached YouTube entries
        remember_browser_yt_track(
            MediaSource::Safari,
            "ClearTest01",
            "Closed Safari Video",
            "YouTube",
            "Closed Safari Video - YouTube",
        );
        remember_browser_yt_track(
            MediaSource::Chrome,
            "ClearTest02",
            "Open Chrome Video",
            "YouTube",
            "Open Chrome Video - YouTube",
        );
        clear_recent_browser_yt_cache(MediaSource::Safari);
        assert!(find_recent_browser_yt_by_id(MediaSource::Safari, "ClearTest01").is_none());
        assert!(find_recent_browser_yt_by_id(MediaSource::Chrome, "ClearTest02").is_some());
    }

    #[test]
    fn apple_music_artwork_uses_private_cache_dir_never_tmp() {
        let path = apple_music_artwork_cache_path();
        assert!(
            path.ends_with("Library/Caches/dev.takyone.tachyon-notch/music-art.img"),
            "unexpected artwork cache path: {}",
            path.display()
        );
        assert!(!path.starts_with("/tmp"));
        assert!(!path.starts_with("/private/tmp"));
    }
}
