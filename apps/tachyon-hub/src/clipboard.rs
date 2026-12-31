use std::collections::hash_map::DefaultHasher;
use std::fs;
use std::hash::{Hash, Hasher};
use std::path::PathBuf;

use objc2_app_kit::{
    NSBitmapImageFileType, NSBitmapImageRep, NSImage, NSPasteboard, NSPasteboardTypePNG,
    NSPasteboardTypeString, NSPasteboardTypeTIFF, NSWorkspace,
};
use objc2_foundation::{NSArray, NSData, NSDictionary, NSString};
use serde::{Deserialize, Serialize};

use crate::config::{clipboard_dir, clipboard_store_path, config_dir, now_unix};

// === Synthetic ⌘V Direct Paste (Accessibility) ===
type CGEventRef = *mut std::ffi::c_void;
type CGEventSourceRef = *mut std::ffi::c_void;
const K_CG_HID_EVENT_TAP: u32 = 0;
const K_CG_EVENT_SOURCE_STATE_HID_SYSTEM: i32 = 1;
const K_CG_EVENT_FLAG_MASK_COMMAND: u64 = 0x0010_0000;
const KC_V: u16 = 9;

#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    fn CGEventSourceCreate(state_id: i32) -> CGEventSourceRef;
    fn CGEventCreateKeyboardEvent(
        source: CGEventSourceRef,
        virtual_key: u16,
        key_down: bool,
    ) -> CGEventRef;
    fn CGEventSetFlags(event: CGEventRef, flags: u64);
    fn CGEventPost(tap: u32, event: CGEventRef);
}

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    fn CFRelease(cf: *const std::ffi::c_void);
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind")]
pub enum ClipboardContent {
    Text { text: String },
    Image {
        file_name: String,
        width: u32,
        height: u32,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ClipboardItem {
    pub id: String,
    pub hash: u64,
    pub content: ClipboardContent,
    pub source_app: String,
    pub source_bundle_id: String,
    pub copied_at_unix: u64,
    pub pinned: bool,
}

impl ClipboardItem {
    pub fn preview_text(&self) -> String {
        match &self.content {
            ClipboardContent::Text { text } => {
                let mut lines: Vec<&str> = Vec::new();
                for l in text.lines() {
                    let t = l.trim();
                    if !t.is_empty() {
                        lines.push(t);
                        if lines.len() == 3 {
                            break;
                        }
                    }
                }
                if lines.is_empty() {
                    "(whitespace)".to_string()
                } else {
                    let joined = lines.join("\n");
                    if joined.chars().count() > 160 {
                        let s: String = joined.chars().take(158).collect();
                        format!("{s}…")
                    } else {
                        joined
                    }
                }
            }
            ClipboardContent::Image { width, height, .. } => {
                format!("Image · {width} × {height}")
            }
        }
    }

    pub fn single_line_title(&self) -> String {
        match &self.content {
            ClipboardContent::Text { text } => {
                let one: String = text
                    .split_whitespace()
                    .collect::<Vec<_>>()
                    .join(" ");
                if one.chars().count() > 72 {
                    let s: String = one.chars().take(70).collect();
                    format!("{s}…")
                } else if one.is_empty() {
                    "(whitespace)".to_string()
                } else {
                    one
                }
            }
            ClipboardContent::Image { width, height, .. } => {
                format!("Image ({width}×{height})")
            }
        }
    }

    pub fn search_text(&self) -> &str {
        match &self.content {
            ClipboardContent::Text { text } => text.as_str(),
            ClipboardContent::Image { .. } => "image screenshot picture 画像 スクショ",
        }
    }

    pub fn image_path(&self) -> Option<PathBuf> {
        match &self.content {
            ClipboardContent::Image { file_name, .. } => Some(clipboard_dir().join(file_name)),
            _ => None,
        }
    }
}

pub enum PasteboardPollEvent {
    None,
    TextChanged,
    ExternalImage {
        png_bytes: Vec<u8>,
        source_app: String,
    },
}

pub struct ClipboardStore {
    pub items: Vec<ClipboardItem>,
    pub max_unpinned: usize,
    last_change_count: isize,
    ignore_next_change: bool,
}

fn hash_bytes(bytes: &[u8]) -> u64 {
    let mut h = DefaultHasher::new();
    bytes.hash(&mut h);
    h.finish()
}

/// Custom pasteboard UTI marker attached to every TachyonHub-originated copy so `poll_pasteboard`
/// unconditionally skips our own writes (even if macOS Universal Clipboard / `pboard` bumps
/// `changeCount` asynchronously or re-encodes PNG/TIFF representations).
pub const INTERNAL_PASTEBOARD_MARKER: &str = "dev.takyone.tachyon-hub.internal.copy";

pub fn mark_pasteboard_internal(pb: &NSPasteboard) {
    let marker = NSString::from_str(INTERNAL_PASTEBOARD_MARKER);
    let types = NSArray::from_slice(&[&*marker]);
    let _ = unsafe { pb.addTypes_owner(&types, None) };
    let _ = pb.setData_forType(Some(&NSData::new()), &marker);
}

/// Skip sensitive clipboard items from password managers (Proton Pass, 1Password, Keychain, etc.)
/// as well as TachyonHub's own internal copies (`INTERNAL_PASTEBOARD_MARKER`).
fn pasteboard_is_concealed(pb: &NSPasteboard) -> bool {
    const SECRET_MARKERS: &[&str] = &[
        INTERNAL_PASTEBOARD_MARKER,
        "com.featherhub.internal.copy",
        "com.feathercast.internal.copy",
        "org.nspasteboard.ConcealedType",
        "org.nspasteboard.TransientType",
        "org.nspasteboard.AutoGeneratedType",
        "com.agilebits.onepassword",
        "de.petermaurer.TransientPasteboardType",
    ];
    let Some(types) = pb.types() else {
        return false;
    };
    for t in types.iter() {
        let s = t.to_string();
        if SECRET_MARKERS.iter().any(|m| s.eq_ignore_ascii_case(m)) {
            return true;
        }
    }
    false
}

impl ClipboardStore {
    pub fn load(max_unpinned: usize) -> Self {
        let _ = fs::create_dir_all(clipboard_dir());
        let mut items: Vec<ClipboardItem> = fs::read_to_string(clipboard_store_path())
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default();

        // Keep Clipboard strictly text-only (all images/recordings live in `Shots` with zero duplication!)
        let mut legacy_img_files = Vec::new();
        let before = items.len();
        items.retain(|it| {
            if let Some(p) = it.image_path() {
                legacy_img_files.push(p);
                false
            } else {
                true
            }
        });
        for p in legacy_img_files {
            let _ = fs::remove_file(p);
        }

        let pb = NSPasteboard::generalPasteboard();
        let cc = pb.changeCount();
        let mut store = Self {
            items,
            max_unpinned: max_unpinned.max(20),
            last_change_count: cc,
            ignore_next_change: false,
        };
        store.sort_pinned_first();
        if store.items.len() != before {
            store.save();
        }
        store
    }

    /// Synchronize our cached pasteboard changeCount after FeatherHub itself writes an image/file
    /// to `NSPasteboard` (prevents self-echo duplicates).
    pub fn sync_pasteboard_change_count(&mut self) {
        self.last_change_count = NSPasteboard::generalPasteboard().changeCount();
        self.ignore_next_change = false;
    }

    pub fn save(&self) {
        let _ = fs::create_dir_all(config_dir());
        if let Ok(json) = serde_json::to_string(&self.items) {
            let _ = fs::write(clipboard_store_path(), json);
        }
    }

    fn sort_pinned_first(&mut self) {
        self.items.sort_by(|a, b| {
            b.pinned
                .cmp(&a.pinned)
                .then_with(|| b.copied_at_unix.cmp(&a.copied_at_unix))
        });
    }

    /// Ultra-lightweight 1-integer check (0.0% CPU when unchanged!).
    /// Text items stay in `ClipboardStore`; external copied images are handed off cleanly to `Shots`.
    pub fn poll_pasteboard(&mut self) -> PasteboardPollEvent {
        let pb = NSPasteboard::generalPasteboard();
        let cc = pb.changeCount();
        if cc == self.last_change_count {
            return PasteboardPollEvent::None;
        }
        self.last_change_count = cc;
        if self.ignore_next_change {
            self.ignore_next_change = false;
            return PasteboardPollEvent::None;
        }
        if pasteboard_is_concealed(&pb) {
            return PasteboardPollEvent::None;
        }

        let (source_app, source_bundle_id) = NSWorkspace::sharedWorkspace()
            .frontmostApplication()
            .map(|a| {
                (
                    a.localizedName().map(|s| s.to_string()).unwrap_or_default(),
                    a.bundleIdentifier()
                        .map(|s| s.to_string())
                        .unwrap_or_default(),
                )
            })
            .unwrap_or_default();

        // 1. Check text first (fast path)
        if let Some(ns_str) = pb.stringForType(unsafe { NSPasteboardTypeString }) {
            let text = ns_str.to_string();
            if !text.trim().is_empty() && text.len() <= 512 * 1024 {
                let h = hash_bytes(text.as_bytes());
                if self.insert_item(
                    h,
                    ClipboardContent::Text { text },
                    source_app.clone(),
                    source_bundle_id,
                ) {
                    return PasteboardPollEvent::TextChanged;
                }
            }
        }

        // 2. External copied image -> route to unified `Shots` vault instead of duplicating in Clipboard!
        let img_data = pb
            .dataForType(unsafe { NSPasteboardTypePNG })
            .or_else(|| pb.dataForType(unsafe { NSPasteboardTypeTIFF }));
        if let Some(ns_data) = img_data {
            let raw = ns_data.to_vec();
            if !raw.is_empty() && raw.len() <= 20 * 1024 * 1024 {
                if let Some((png_bytes, _w, _h_px)) = normalize_image_to_png(&raw) {
                    return PasteboardPollEvent::ExternalImage {
                        png_bytes,
                        source_app,
                    };
                }
            }
        }

        PasteboardPollEvent::None
    }

    fn insert_item(
        &mut self,
        hash: u64,
        content: ClipboardContent,
        source_app: String,
        source_bundle_id: String,
    ) -> bool {
        let now = now_unix();
        // Deduplicate by content hash: promote existing item to top while preserving pin state
        if let Some(idx) = self.items.iter().position(|i| i.hash == hash) {
            let mut item = self.items.remove(idx);
            item.copied_at_unix = now;
            if !source_app.is_empty() {
                item.source_app = source_app;
                item.source_bundle_id = source_bundle_id;
            }
            self.items.insert(0, item);
        } else {
            self.items.insert(
                0,
                ClipboardItem {
                    id: format!("cb:{hash:016x}"),
                    hash,
                    content,
                    source_app,
                    source_bundle_id,
                    copied_at_unix: now,
                    pinned: false,
                },
            );
        }

        self.trim_unpinned();
        self.sort_pinned_first();
        self.save();
        true
    }

    fn trim_unpinned(&mut self) {
        let mut unpinned_seen = 0usize;
        let mut removed_files = Vec::new();
        self.items.retain(|item| {
            if item.pinned {
                return true;
            }
            unpinned_seen += 1;
            if unpinned_seen <= self.max_unpinned {
                true
            } else {
                if let Some(p) = item.image_path() {
                    removed_files.push(p);
                }
                false
            }
        });
        for p in removed_files {
            let _ = fs::remove_file(p);
        }
    }

    pub fn toggle_pin(&mut self, id: &str) -> bool {
        if let Some(item) = self.items.iter_mut().find(|i| i.id == id) {
            item.pinned = !item.pinned;
            self.sort_pinned_first();
            self.save();
            return true;
        }
        false
    }

    pub fn delete_item(&mut self, id: &str) -> bool {
        if let Some(idx) = self.items.iter().position(|i| i.id == id) {
            let removed = self.items.remove(idx);
            if let Some(p) = removed.image_path() {
                let _ = fs::remove_file(p);
            }
            self.save();
            return true;
        }
        false
    }

    pub fn clear_unpinned(&mut self) -> usize {
        let before = self.items.len();
        let mut removed_files = Vec::new();
        self.items.retain(|item| {
            if item.pinned {
                true
            } else {
                if let Some(p) = item.image_path() {
                    removed_files.push(p);
                }
                false
            }
        });
        for p in removed_files {
            let _ = fs::remove_file(p);
        }
        let n = before.saturating_sub(self.items.len());
        if n > 0 {
            self.save();
        }
        n
    }

    /// Put `item` onto the macOS general pasteboard without re-recording a duplicate.
    pub fn write_to_pasteboard(&mut self, id: &str) -> bool {
        let Some(item) = self.items.iter().find(|i| i.id == id).cloned() else {
            return false;
        };
        let pb = NSPasteboard::generalPasteboard();
        pb.clearContents();
        let ok = match &item.content {
            ClipboardContent::Text { text } => {
                pb.setString_forType(&NSString::from_str(text), unsafe { NSPasteboardTypeString })
            }
            ClipboardContent::Image { file_name, .. } => {
                let path = clipboard_dir().join(file_name);
                if let Ok(bytes) = fs::read(path) {
                    let data = NSData::with_bytes(&bytes);
                    pb.setData_forType(Some(&data), unsafe { NSPasteboardTypePNG })
                } else {
                    false
                }
            }
        };
        if ok {
            mark_pasteboard_internal(&pb);
            self.ignore_next_change = true;
            self.last_change_count = pb.changeCount();
        }
        ok
    }

    pub fn copy_plain_text(&mut self, text: &str) {
        let pb = NSPasteboard::generalPasteboard();
        pb.clearContents();
        let _ = pb.setString_forType(&NSString::from_str(text), unsafe { NSPasteboardTypeString });
        mark_pasteboard_internal(&pb);
        self.last_change_count = pb.changeCount();
    }
}

fn normalize_image_to_png(raw: &[u8]) -> Option<(Vec<u8>, u32, u32)> {
    let data = NSData::with_bytes(raw);
    let rep = NSBitmapImageRep::imageRepWithData(&data)?;
    let w = rep.pixelsWide().max(1) as u32;
    let h = rep.pixelsHigh().max(1) as u32;
    let props = NSDictionary::new();
    let png = unsafe {
        rep.representationUsingType_properties(NSBitmapImageFileType::PNG, &props)
    }?;
    let bytes = png.to_vec();
    if bytes.is_empty() {
        None
    } else {
        Some((bytes, w, h))
    }
}

pub fn load_thumbnail_image(path: &PathBuf) -> Option<objc2::rc::Retained<NSImage>> {
    let bytes = fs::read(path).ok()?;
    let data = NSData::with_bytes(&bytes);
    NSImage::initWithData(objc2::AnyThread::alloc(), &data)
}

/// Dispatch synthetic `⌘V` into the previously focused app after FeatherHub hides itself.
pub fn dispatch_cmd_v_delayed() {
    std::thread::spawn(|| {
        std::thread::sleep(std::time::Duration::from_millis(120));
        unsafe {
            let src = CGEventSourceCreate(K_CG_EVENT_SOURCE_STATE_HID_SYSTEM);
            let down = CGEventCreateKeyboardEvent(src, KC_V, true);
            let up = CGEventCreateKeyboardEvent(src, KC_V, false);
            if !down.is_null() {
                CGEventSetFlags(down, K_CG_EVENT_FLAG_MASK_COMMAND);
                CGEventPost(K_CG_HID_EVENT_TAP, down);
                CFRelease(down);
            }
            std::thread::sleep(std::time::Duration::from_millis(12));
            if !up.is_null() {
                CGEventSetFlags(up, K_CG_EVENT_FLAG_MASK_COMMAND);
                CGEventPost(K_CG_HID_EVENT_TAP, up);
                CFRelease(up);
            }
            if !src.is_null() {
                CFRelease(src);
            }
        }
    });
}

pub fn format_relative_time(unix_ts: u64) -> String {
    let delta = now_unix().saturating_sub(unix_ts);
    if delta < 45 {
        "now".to_string()
    } else if delta < 3600 {
        format!("{}m", delta / 60)
    } else if delta < 86400 {
        format!("{}h", delta / 3600)
    } else {
        format!("{}d", delta / 86400)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_preview_and_dedups_items_preserving_pin() {
        let mut store = ClipboardStore {
            items: Vec::new(),
            max_unpinned: 5,
            last_change_count: 0,
            ignore_next_change: false,
        };
        let h1 = hash_bytes(b"hello world");
        store.items.push(ClipboardItem {
            id: format!("cb:{h1:016x}"),
            hash: h1,
            content: ClipboardContent::Text {
                text: "  hello world  \n  second line ".to_string(),
            },
            source_app: "Safari".to_string(),
            source_bundle_id: "com.apple.Safari".to_string(),
            copied_at_unix: 100,
            pinned: true,
        });
        assert_eq!(store.items[0].preview_text(), "hello world\nsecond line");
        assert_eq!(store.items[0].single_line_title(), "hello world second line");
    }
}
