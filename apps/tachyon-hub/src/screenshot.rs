use std::cell::{Cell, RefCell};
use std::collections::hash_map::DefaultHasher;
use std::collections::HashSet;
use std::ffi::c_void;
use std::fs;
use std::hash::{Hash, Hasher};
use std::path::PathBuf;
use std::process::Command;
use std::ptr::NonNull;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::config::{config_dir, format_retention_label, now_unix, shots_dir, shots_store_path};
use crate::recording::{self, VideoMeta};

use block2::RcBlock;
use objc2::rc::{Retained, Weak};
use objc2::runtime::{AnyClass, AnyObject, ProtocolObject, Sel};
use objc2::{define_class, msg_send, sel, AnyThread, DefinedClass, MainThreadMarker, MainThreadOnly};
use objc2_app_kit::{
    NSAppearance, NSAppearanceCustomization, NSAppearanceNameDarkAqua, NSApplication,
    NSApplicationActivationOptions, NSAttributedStringNSStringDrawing, NSBackingStoreType,
    NSBezierPath, NSBitmapImageFileType, NSBitmapImageRep, NSButton, NSCalibratedRGBColorSpace,
    NSCellImagePosition, NSColor, NSCompositingOperation, NSControlTextDidChangeNotification,
    NSEvent, NSEventMask, NSEventModifierFlags, NSEventType, NSFocusRingType, NSFont,
    NSFontAttributeName, NSForegroundColorAttributeName, NSGraphicsContext, NSImage,
    NSImageInterpolation, NSLineBreakMode, NSLineCapStyle, NSLineJoinStyle, NSModalResponseOK,
    NSPasteboard, NSPasteboardItem, NSPasteboardTypePNG, NSPasteboardTypeString,
    NSPasteboardTypeTIFF, NSPasteboardWriting, NSRunningApplication, NSSavePanel, NSScreen,
    NSTextAlignment, NSTextField, NSTrackingArea, NSTrackingAreaOptions, NSView, NSWindingRule,
    NSWindow, NSWindowCollectionBehavior, NSWindowDidResizeNotification, NSWindowStyleMask,
    NSWindowWillCloseNotification,
};
use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use objc2_foundation::{
    NSArray, NSAttributedString, NSAttributedStringKey, NSData, NSDictionary, NSNotification,
    NSNotificationCenter, NSObject, NSObjectProtocol, NSRange, NSString, NSURL,
};
use objc2_quartz_core::CATransaction;

#[link(name = "Vision", kind = "framework")]
unsafe extern "C" {}

#[link(name = "System", kind = "dylib")]
unsafe extern "C" {
    static _dispatch_main_q: c_void;
    fn dispatch_async_f(
        queue: *const c_void,
        context: *mut c_void,
        work: extern "C" fn(*mut c_void),
    );
}

// ============================================================================
// Public Contract
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CaptureKind {
    Area,
    FullScreen,
    Clipboard,
}

static TEMP_CAPTURE_SEQ: AtomicU64 = AtomicU64::new(1);

struct TempFileGuard {
    path: PathBuf,
}

impl TempFileGuard {
    fn new(path: PathBuf) -> Self {
        Self { path }
    }
}

impl Drop for TempFileGuard {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

fn unique_temp_capture_path() -> PathBuf {
    let pid = std::process::id();
    let seq = TEMP_CAPTURE_SEQ.fetch_add(1, Ordering::Relaxed);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    std::env::temp_dir().join(format!("tachyonhub_shot_{pid}_{seq}_{nanos}.png"))
}

fn is_valid_png_signature(bytes: &[u8]) -> bool {
    const PNG_SIG: [u8; 8] = [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
    bytes.len() >= PNG_SIG.len() && bytes[..8] == PNG_SIG
}

/// Captures a screenshot using macOS `/usr/sbin/screencapture` (`-i -x` for Area, `-x` for FullScreen)
/// into a unique temporary file under `std::env::temp_dir()`, reads the PNG bytes into memory,
/// and IMMEDIATELY removes the temp file before returning (never saves to Desktop by default).
/// Returns `None` if cancelled (Esc) or capture produced no file.
pub fn capture_screen_png_bytes(kind: CaptureKind) -> Option<Vec<u8>> {
    if kind == CaptureKind::Clipboard {
        return capture_clipboard_png_bytes();
    }

    let tmp_path = unique_temp_capture_path();
    let _guard = TempFileGuard::new(tmp_path.clone());

    let mut cmd = Command::new("/usr/sbin/screencapture");
    match kind {
        CaptureKind::Area => {
            cmd.args(["-i", "-x", "-t", "png"]);
        }
        CaptureKind::FullScreen => {
            cmd.args(["-x", "-t", "png"]);
        }
        CaptureKind::Clipboard => unreachable!(),
    }
    cmd.arg(&tmp_path);

    let status = cmd.status().ok()?;
    if !status.success() {
        return None;
    }

    let bytes = fs::read(&tmp_path).ok()?;
    // Remove immediately before returning (also backed by `_guard` on Drop).
    let _ = fs::remove_file(&tmp_path);

    if bytes.is_empty() || !is_valid_png_signature(&bytes) {
        return None;
    }
    Some(bytes)
}

/// Reads a PNG or TIFF image from `NSPasteboard::generalPasteboard()` and returns normalized PNG bytes.
pub fn capture_clipboard_png_bytes() -> Option<Vec<u8>> {
    const MAX_CLIPBOARD_IMAGE_BYTES: usize = 64 * 1024 * 1024;
    let pb = NSPasteboard::generalPasteboard();
    let raw_data = pb
        .dataForType(unsafe { NSPasteboardTypePNG })
        .or_else(|| pb.dataForType(unsafe { NSPasteboardTypeTIFF }))?;
    let raw = raw_data.to_vec();
    if raw.is_empty() || raw.len() > MAX_CLIPBOARD_IMAGE_BYTES {
        return None;
    }
    normalize_raw_image_to_png(&raw)
}

fn normalize_raw_image_to_png(raw: &[u8]) -> Option<Vec<u8>> {
    let data = NSData::with_bytes(raw);
    let rep = NSBitmapImageRep::imageRepWithData(&data)?;
    if rep.pixelsWide() <= 0 || rep.pixelsHigh() <= 0 {
        return None;
    }
    let props = NSDictionary::new();
    let png = unsafe {
        rep.representationUsingType_properties(NSBitmapImageFileType::PNG, &props)
    }?;
    let bytes = png.to_vec();
    if bytes.is_empty() || !is_valid_png_signature(&bytes) {
        None
    } else {
        Some(bytes)
    }
}

/// Individual selectable OCR span (ASCII word/space or single Japanese/CJK character)
/// with exact bounding box in original-image pixel coordinates (origin top-left).
#[derive(Debug, Clone, PartialEq)]
struct OcrToken {
    text: String,
    rect: ImgRect,
}

#[derive(Debug, Clone, PartialEq)]
struct OcrLine {
    text: String,
    rect: ImgRect,
    tokens: Vec<OcrToken>,
}

#[derive(Debug, Clone, Default, PartialEq)]
struct OcrLayout {
    lines: Vec<OcrLine>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct OcrSelection {
    start: (usize, usize),
    end: (usize, usize),
}

impl OcrSelection {
    fn normalized(self) -> ((usize, usize), (usize, usize)) {
        if self.start <= self.end {
            (self.start, self.end)
        } else {
            (self.end, self.start)
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum OcrStatus {
    Idle,
    Scanning,
    Ready(usize),
    Empty,
}

fn is_cjk_or_wide_char(ch: char) -> bool {
    let cp = ch as u32;
    matches!(
        cp,
        0x3000..=0x30FF // CJK symbols, Hiragana, Katakana
        | 0x31F0..=0x31FF
        | 0x3400..=0x4DBF // CJK Extension A
        | 0x4E00..=0x9FFF // CJK Unified Ideographs
        | 0xF900..=0xFAFF
        | 0xFF00..=0xFFEF // Fullwidth forms
        | 0xAC00..=0xD7AF // Hangul
    )
}

/// Splits an OCR line into selectable tokens with exact UTF-16 `(location, length)` ranges:
/// - CJK / Japanese characters are split per character for precise partial selection.
/// - ASCII/Latin words are grouped by contiguous non-whitespace word runs.
fn split_ocr_tokens(line: &str) -> Vec<(String, usize, usize)> {
    let mut out: Vec<(String, usize, usize)> = Vec::new();
    let mut utf16_pos = 0usize;
    let mut cur_word = String::new();
    let mut cur_start = 0usize;
    let mut cur_utf16_len = 0usize;

    let flush_word = |out: &mut Vec<(String, usize, usize)>,
                      cur_word: &mut String,
                      cur_start: usize,
                      cur_utf16_len: &mut usize| {
        if !cur_word.is_empty() {
            out.push((std::mem::take(cur_word), cur_start, *cur_utf16_len));
            *cur_utf16_len = 0;
        }
    };

    for ch in line.chars() {
        let len16 = ch.len_utf16();
        if ch.is_whitespace() || is_cjk_or_wide_char(ch) {
            flush_word(&mut out, &mut cur_word, cur_start, &mut cur_utf16_len);
            out.push((ch.to_string(), utf16_pos, len16));
        } else {
            if cur_word.is_empty() {
                cur_start = utf16_pos;
            }
            cur_word.push(ch);
            cur_utf16_len += len16;
        }
        utf16_pos += len16;
    }
    flush_word(&mut out, &mut cur_word, cur_start, &mut cur_utf16_len);
    out
}

fn vision_norm_to_img_rect(bb: CGRect, img_w: f64, img_h: f64, crop: PixelRect) -> ImgRect {
    let x = bb.origin.x.clamp(0.0, 1.0) * img_w + crop.x as f64;
    let y = (1.0 - (bb.origin.y + bb.size.height).clamp(0.0, 1.0)) * img_h + crop.y as f64;
    let w = (bb.size.width.clamp(0.0, 1.0) * img_w).max(1.0);
    let h = (bb.size.height.clamp(0.0, 1.0) * img_h).max(1.0);
    ImgRect { x, y, w, h }
}

fn union_img_rects(a: ImgRect, b: ImgRect) -> ImgRect {
    let x1 = a.x.min(b.x);
    let y1 = a.y.min(b.y);
    let x2 = (a.x + a.w).max(b.x + b.w);
    let y2 = (a.y + a.h).max(b.y + b.h);
    ImgRect {
        x: x1,
        y: y1,
        w: (x2 - x1).max(1.0),
        h: (y2 - y1).max(1.0),
    }
}

fn rects_intersect(a: ImgRect, b: ImgRect) -> bool {
    a.x < b.x + b.w && a.x + a.w > b.x && a.y < b.y + b.h && a.y + a.h > b.y
}

impl OcrLayout {
    fn full_text(&self) -> String {
        self.lines
            .iter()
            .map(|l| l.text.as_str())
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn select_all(&self) -> Option<OcrSelection> {
        let first_line = self.lines.iter().position(|l| !l.tokens.is_empty())?;
        let last_line = self.lines.iter().rposition(|l| !l.tokens.is_empty())?;
        let last_tok = self.lines[last_line].tokens.len().checked_sub(1)?;
        Some(OcrSelection {
            start: (first_line, 0),
            end: (last_line, last_tok),
        })
    }

    fn select_line(&self, line_idx: usize) -> Option<OcrSelection> {
        let line = self.lines.get(line_idx)?;
        let last_tok = line.tokens.len().checked_sub(1)?;
        Some(OcrSelection {
            start: (line_idx, 0),
            end: (line_idx, last_tok),
        })
    }

    /// Finds the OCR `(line_idx, tok_idx)` under `abs_pt` (exact hit with forgiving padding,
    /// falling back to the nearest token on a close line during drag selection).
    fn hit_test_token(&self, abs_pt: ImgPt, allow_nearest: bool) -> Option<(usize, usize)> {
        if self.lines.is_empty() {
            return None;
        }
        // Pass 1: Direct line & token containment with gentle padding
        for (li, line) in self.lines.iter().enumerate() {
            let pad_y = (line.rect.h * 0.28).clamp(3.0, 10.0);
            let pad_x = 4.0;
            if abs_pt.x >= line.rect.x - pad_x
                && abs_pt.x <= line.rect.x + line.rect.w + pad_x
                && abs_pt.y >= line.rect.y - pad_y
                && abs_pt.y <= line.rect.y + line.rect.h + pad_y
            {
                if line.tokens.is_empty() {
                    continue;
                }
                let best_ti = line
                    .tokens
                    .iter()
                    .enumerate()
                    .min_by(|(_, a), (_, b)| {
                        let da = (abs_pt.x - (a.rect.x + a.rect.w * 0.5)).abs();
                        let db = (abs_pt.x - (b.rect.x + b.rect.w * 0.5)).abs();
                        da.total_cmp(&db)
                    })
                    .map(|(idx, _)| idx)?;
                return Some((li, best_ti));
            }
        }
        if !allow_nearest {
            return None;
        }

        // Pass 2: Nearest token when dragging smoothly across line gaps
        let mut best: Option<((usize, usize), f64)> = None;
        for (li, line) in self.lines.iter().enumerate() {
            let cy = line.rect.y + line.rect.h * 0.5;
            let dy = (abs_pt.y - cy).abs();
            for (ti, tok) in line.tokens.iter().enumerate() {
                let cx = tok.rect.x + tok.rect.w * 0.5;
                let dx = (abs_pt.x - cx).abs();
                // Weight vertical distance higher so horizontal drags stay on the intended line
                let dist = dy * 2.4 + dx;
                if best.map(|(_, bd)| dist < bd).unwrap_or(true) {
                    best = Some(((li, ti), dist));
                }
            }
        }
        best.map(|(idx, _)| idx)
    }

    fn selected_text(&self, sel: OcrSelection) -> String {
        let ((l1, t1), (l2, t2)) = sel.normalized();
        let mut line_strs: Vec<String> = Vec::new();
        for li in l1..=l2.min(self.lines.len().saturating_sub(1)) {
            let line = &self.lines[li];
            if line.tokens.is_empty() {
                continue;
            }
            let start_t = if li == l1 { t1 } else { 0 };
            let end_t = if li == l2 {
                t2.min(line.tokens.len().saturating_sub(1))
            } else {
                line.tokens.len().saturating_sub(1)
            };
            if start_t > end_t {
                continue;
            }
            let mut s = String::new();
            for tok in &line.tokens[start_t..=end_t] {
                s.push_str(&tok.text);
            }
            let trimmed = s.trim();
            if !trimmed.is_empty() {
                line_strs.push(trimmed.to_string());
            }
        }
        line_strs.join("\n")
    }

    /// Merges selected tokens on each line into crisp, gap-free fluorescent marker rectangles.
    fn selected_line_rects(&self, sel: OcrSelection) -> Vec<ImgRect> {
        let ((l1, t1), (l2, t2)) = sel.normalized();
        let mut out = Vec::new();
        for li in l1..=l2.min(self.lines.len().saturating_sub(1)) {
            let line = &self.lines[li];
            if line.tokens.is_empty() {
                continue;
            }
            let start_t = if li == l1 { t1 } else { 0 };
            let end_t = if li == l2 {
                t2.min(line.tokens.len().saturating_sub(1))
            } else {
                line.tokens.len().saturating_sub(1)
            };
            if start_t > end_t {
                continue;
            }
            let mut merged: Option<ImgRect> = None;
            for tok in &line.tokens[start_t..=end_t] {
                merged = Some(match merged {
                    Some(cur) => union_img_rects(cur, tok.rect),
                    None => tok.rect,
                });
            }
            if let Some(mut r) = merged {
                let pad_x = (r.h * 0.10).clamp(1.5, 4.0);
                let pad_y = (r.h * 0.08).clamp(1.0, 3.0);
                r.x = (r.x - pad_x).max(0.0);
                r.y = (r.y - pad_y).max(0.0);
                r.w += pad_x * 2.0;
                r.h += pad_y * 2.0;
                out.push(r);
            }
        }
        out
    }

    /// Snaps a Highlighter drag path (`points` in current cropped canvas coords) cleanly onto
    /// any intersected OCR text tokens, producing crisp per-line fluorescent highlight bands.
    fn intersecting_highlight_rects(&self, points: &[ImgPt], crop: PixelRect) -> Vec<ImgRect> {
        if points.is_empty() || self.lines.is_empty() {
            return Vec::new();
        }
        let ox = crop.x as f64;
        let oy = crop.y as f64;
        let mut min_x = f64::INFINITY;
        let mut min_y = f64::INFINITY;
        let mut max_x = f64::NEG_INFINITY;
        let mut max_y = f64::NEG_INFINITY;
        for p in points {
            let ax = p.x + ox;
            let ay = p.y + oy;
            min_x = min_x.min(ax);
            min_y = min_y.min(ay);
            max_x = max_x.max(ax);
            max_y = max_y.max(ay);
        }
        let drag_box = ImgRect {
            x: min_x - 3.0,
            y: min_y - 3.0,
            w: (max_x - min_x + 6.0).max(6.0),
            h: (max_y - min_y + 6.0).max(6.0),
        };

        let mut out = Vec::new();
        for line in &self.lines {
            if !rects_intersect(line.rect, drag_box) {
                continue;
            }
            let mut merged: Option<ImgRect> = None;
            for tok in &line.tokens {
                if tok.text.trim().is_empty() {
                    continue;
                }
                // Check if any stroke segment/point comes close to this token
                let hit = points.iter().any(|p| {
                    let ax = p.x + ox;
                    let ay = p.y + oy;
                    let pad_y = (tok.rect.h * 0.35).clamp(4.0, 14.0);
                    ax >= tok.rect.x - 4.0
                        && ax <= tok.rect.x + tok.rect.w + 4.0
                        && ay >= tok.rect.y - pad_y
                        && ay <= tok.rect.y + tok.rect.h + pad_y
                }) || (points.len() >= 2 && rects_intersect(tok.rect, drag_box));
                if hit {
                    merged = Some(match merged {
                        Some(cur) => union_img_rects(cur, tok.rect),
                        None => tok.rect,
                    });
                }
            }
            if let Some(mut r) = merged {
                let pad_x = (r.h * 0.10).clamp(1.5, 4.0);
                let pad_y = (r.h * 0.08).clamp(1.0, 3.0);
                r.x = (r.x - pad_x).max(0.0);
                r.y = (r.y - pad_y).max(0.0);
                r.w += pad_x * 2.0;
                r.h += pad_y * 2.0;
                out.push(r);
            }
        }
        out
    }
}

/// Offline Apple Vision OCR (`VNRecognizeTextRequest`) returning structured text lines AND
/// per-word / per-character bounding boxes in top-left image pixel coordinates for live
/// partial selection and fluorescent highlighting.
fn ocr_png_bytes_with_layout(
    png_bytes: &[u8],
    img_w: u32,
    img_h: u32,
    crop: PixelRect,
) -> Result<OcrLayout, String> {
    if png_bytes.is_empty() || img_w == 0 || img_h == 0 {
        return Err("No text detected".to_string());
    }

    let fw = img_w as f64;
    let fh = img_h as f64;

    objc2::rc::autoreleasepool(|_| {
        let Some(handler_cls) = AnyClass::get(c"VNImageRequestHandler") else {
            return Err("Vision framework unavailable".to_string());
        };
        let Some(req_cls) = AnyClass::get(c"VNRecognizeTextRequest") else {
            return Err("Vision text request unavailable".to_string());
        };

        let data = NSData::with_bytes(png_bytes);
        let empty_opts = NSDictionary::<NSString, AnyObject>::new();

        let handler_alloc: *mut AnyObject = unsafe { msg_send![handler_cls, alloc] };
        let handler_ptr: *mut AnyObject = unsafe {
            msg_send![handler_alloc, initWithData: &*data, options: &*empty_opts]
        };
        let Some(handler) = (unsafe { Retained::from_raw(handler_ptr) }) else {
            return Err("Failed to initialize Vision image handler".to_string());
        };

        let req_alloc: *mut AnyObject = unsafe { msg_send![req_cls, alloc] };
        let req_ptr: *mut AnyObject = unsafe { msg_send![req_alloc, init] };
        let Some(req) = (unsafe { Retained::from_raw(req_ptr) }) else {
            return Err("Failed to initialize Vision OCR request".to_string());
        };

        unsafe {
            // 0 == VNRequestTextRecognitionLevelAccurate
            let _: () = msg_send![&*req, setRecognitionLevel: 0isize];
            let _: () = msg_send![&*req, setUsesLanguageCorrection: true];

            let lang_ja = NSString::from_str("ja-JP");
            let lang_en = NSString::from_str("en-US");
            let langs = NSArray::from_slice(&[&*lang_ja, &*lang_en]);
            let _: () = msg_send![&*req, setRecognitionLanguages: &*langs];

            let supports_auto: bool =
                msg_send![&*req, respondsToSelector: sel!(setAutomaticallyDetectsLanguage:)];
            if supports_auto {
                let _: () = msg_send![&*req, setAutomaticallyDetectsLanguage: true];
            }
        }

        let requests = NSArray::from_slice(&[&*req]);
        let mut err_ptr: *mut AnyObject = std::ptr::null_mut();
        let ok: bool = unsafe {
            msg_send![&*handler, performRequests: &*requests, error: &mut err_ptr]
        };
        if !ok {
            let msg = if !err_ptr.is_null() {
                let desc: Option<Retained<NSString>> =
                    unsafe { msg_send![err_ptr, localizedDescription] };
                desc.map(|s| s.to_string())
                    .unwrap_or_else(|| "Vision OCR failed".to_string())
            } else {
                "Vision OCR failed".to_string()
            };
            return Err(msg);
        }

        let results: Option<Retained<NSArray<AnyObject>>> =
            unsafe { msg_send![&*req, results] };
        let mut lines: Vec<OcrLine> = Vec::new();
        if let Some(obs_arr) = results {
            for i in 0..obs_arr.len() {
                let obs = obs_arr.objectAtIndex(i);
                let obs_bb: CGRect = unsafe { msg_send![&*obs, boundingBox] };
                let line_rect = vision_norm_to_img_rect(obs_bb, fw, fh, crop);

                let candidates: Option<Retained<NSArray<AnyObject>>> =
                    unsafe { msg_send![&*obs, topCandidates: 1usize] };
                let Some(cands) = candidates else { continue };
                if cands.is_empty() {
                    continue;
                }
                let best = cands.objectAtIndex(0);
                let Some(ns_str): Option<Retained<NSString>> =
                    (unsafe { msg_send![&*best, string] })
                else {
                    continue;
                };
                let text = ns_str.to_string();
                if text.trim().is_empty() {
                    continue;
                }

                let total_utf16 = text.encode_utf16().count().max(1);
                let raw_tokens = split_ocr_tokens(&text);
                let mut tokens = Vec::with_capacity(raw_tokens.len());
                for (tok_text, loc, len) in raw_tokens {
                    let range = NSRange::new(loc, len);
                    let mut box_err: *mut AnyObject = std::ptr::null_mut();
                    let rect_obs: Option<Retained<AnyObject>> = unsafe {
                        msg_send![&*best, boundingBoxForRange: range, error: &mut box_err]
                    };
                    let tok_rect = if let Some(ro) = rect_obs {
                        let bb: CGRect = unsafe { msg_send![&*ro, boundingBox] };
                        if bb.size.width > 0.0001 && bb.size.height > 0.0001 {
                            vision_norm_to_img_rect(bb, fw, fh, crop)
                        } else {
                            let frac_x = loc as f64 / total_utf16 as f64;
                            let frac_w = len as f64 / total_utf16 as f64;
                            ImgRect {
                                x: line_rect.x + line_rect.w * frac_x,
                                y: line_rect.y,
                                w: (line_rect.w * frac_w).max(2.0),
                                h: line_rect.h,
                            }
                        }
                    } else {
                        let frac_x = loc as f64 / total_utf16 as f64;
                        let frac_w = len as f64 / total_utf16 as f64;
                        ImgRect {
                            x: line_rect.x + line_rect.w * frac_x,
                            y: line_rect.y,
                            w: (line_rect.w * frac_w).max(2.0),
                            h: line_rect.h,
                        }
                    };
                    tokens.push(OcrToken {
                        text: tok_text,
                        rect: tok_rect,
                    });
                }

                lines.push(OcrLine {
                    text,
                    rect: line_rect,
                    tokens,
                });
            }
        }

        // Natural reading order: top-to-bottom, left-to-right within the same visual row.
        lines.sort_by(|a, b| {
            let cy_a = a.rect.y + a.rect.h * 0.5;
            let cy_b = b.rect.y + b.rect.h * 0.5;
            let row_tol = a.rect.h.min(b.rect.h) * 0.55;
            if (cy_a - cy_b).abs() <= row_tol {
                a.rect.x.total_cmp(&b.rect.x)
            } else {
                cy_a.total_cmp(&cy_b)
            }
        });

        if lines.is_empty() {
            Err("No text detected".to_string())
        } else {
            Ok(OcrLayout { lines })
        }
    })
}

/// Offline 1-click OCR using Apple's native `Vision.framework` (`VNRecognizeTextRequest`).
/// Runs completely locally, prioritizes Japanese (`ja-JP`) & English (`en-US`), and allocates/frees
/// all Vision objects strictly inside a one-shot `autoreleasepool` (0.0% idle CPU).
pub fn ocr_png_bytes(png_bytes: &[u8]) -> Result<String, String> {
    let layout = ocr_png_bytes_with_layout(
        png_bytes,
        1000,
        1000,
        PixelRect {
            x: 0,
            y: 0,
            w: 1000,
            h: 1000,
        },
    )?;
    Ok(layout.full_text())
}

// ============================================================================
// Auto-Expiring Ephemeral Screenshot Vault (`ScreenshotStore`)
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum MediaKind {
    #[default]
    Image,
    Video,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ShotItem {
    pub id: String,
    pub file_name: String,
    #[serde(default)]
    pub media_kind: MediaKind,
    #[serde(default)]
    pub thumb_file_name: Option<String>,
    #[serde(default)]
    pub duration_secs: Option<f64>,
    #[serde(default)]
    pub file_size_bytes: u64,
    #[serde(default)]
    pub content_hash: u64,
    #[serde(default)]
    pub pixel_hash_v2: bool,
    pub width: u32,
    pub height: u32,
    pub capture_kind: String,
    pub source_app: String,
    pub created_at_unix: u64,
    pub pinned: bool,
    pub edited: bool,
}

impl ShotItem {
    pub fn file_path(&self) -> PathBuf {
        shots_dir().join(&self.file_name)
    }

    pub fn thumb_path(&self) -> PathBuf {
        if let Some(ref tf) = self.thumb_file_name {
            shots_dir().join(tf)
        } else {
            self.file_path()
        }
    }

    pub fn is_video(&self) -> bool {
        self.media_kind == MediaKind::Video
    }

    pub fn search_haystack(&self) -> String {
        format!(
            "{} {} {}x{} {} {} {}",
            self.source_app,
            self.capture_kind,
            self.width,
            self.height,
            if self.is_video() {
                "video recording movie mov mp4 収録 動画 録画"
            } else {
                "image screenshot png スクショ 画像"
            },
            if self.pinned { "pinned kept ピン" } else { "" },
            if self.edited { "edited annotated trimmed 編集" } else { "" }
        )
    }
}

fn fingerprint_from_rgba(width: u32, height: u32, rgba: &[u8]) -> u64 {
    let mut h = DefaultHasher::new();
    width.hash(&mut h);
    height.hash(&mut h);
    let total_px = (rgba.len() / 4).max(1);
    let step_px = (total_px / 65_536).max(1);
    if step_px == 1 {
        rgba.hash(&mut h);
    } else {
        let mut idx = 0usize;
        while idx < total_px {
            let off = idx * 4;
            if off + 4 <= rgba.len() {
                rgba[off..off + 4].hash(&mut h);
            }
            idx += step_px;
        }
    }
    h.finish().max(1)
}

/// Decodes PNG bytes once into normalized RGBA pixels and computes a deterministic pixel
/// fingerprint `(fingerprint, width, height)` immune to PNG metadata / zlib compression differences
/// (e.g., macOS `screencapture` PNG vs AppKit `NSBitmapImageRep` re-encoded PNG).
fn fingerprint_and_dims(png_bytes: &[u8]) -> Option<(u64, u32, u32)> {
    objc2::rc::autoreleasepool(|_| {
        if let Some(decoded) = decode_png_to_rgba(png_bytes) {
            let fp = fingerprint_from_rgba(decoded.width, decoded.height, &decoded.rgba);
            return Some((fp, decoded.width, decoded.height));
        }
        let data = NSData::with_bytes(png_bytes);
        let rep = NSBitmapImageRep::imageRepWithData(&data)?;
        let width = rep.pixelsWide().max(1) as u32;
        let height = rep.pixelsHigh().max(1) as u32;
        let mut h = DefaultHasher::new();
        width.hash(&mut h);
        height.hash(&mut h);
        png_bytes.hash(&mut h);
        Some((h.finish().max(1), width, height))
    })
}

fn compute_image_fingerprint(png_bytes: &[u8]) -> u64 {
    fingerprint_and_dims(png_bytes)
        .map(|(fp, _, _)| fp)
        .unwrap_or_else(|| {
            let mut h = DefaultHasher::new();
            png_bytes.hash(&mut h);
            h.finish().max(1)
        })
}

pub struct ScreenshotStore {
    pub items: Vec<ShotItem>,
    pub retention_hours: u32,
    pub max_unpinned: usize,
}

impl ScreenshotStore {
    pub fn load(retention_hours: u32, max_unpinned: usize) -> Self {
        let _ = fs::create_dir_all(shots_dir());
        let items: Vec<ShotItem> = fs::read_to_string(shots_store_path())
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default();
        let mut store = Self {
            items,
            retention_hours: retention_hours.max(1),
            max_unpinned: max_unpinned.max(20),
        };
        // Drop entries whose file vanished externally
        let dir = shots_dir();
        let before_exist = store.items.len();
        store.items.retain(|it| dir.join(&it.file_name).is_file());
        let mut changed = store.items.len() != before_exist;

        // One-time migration: compute pixel fingerprints for legacy items (`!pixel_hash_v2` or 0)
        for it in &mut store.items {
            if !it.is_video() && (!it.pixel_hash_v2 || it.content_hash == 0) {
                if let Ok(bytes) = fs::read(dir.join(&it.file_name)) {
                    it.content_hash = compute_image_fingerprint(&bytes);
                    it.pixel_hash_v2 = true;
                    changed = true;
                }
            }
        }

        store.sort_pinned_first();
        if store.deduplicate_images(true) > 0 {
            changed = true;
        }
        let _ = store.purge_expired();
        if changed {
            store.save();
        }
        store.cleanup_orphan_files();
        store
    }

    /// Collapse any duplicate pixel-identical image items (keeping pinned/newest first).
    fn deduplicate_images(&mut self, unlink_files: bool) -> usize {
        let mut seen: HashSet<u64> = HashSet::new();
        let mut removed_paths = Vec::new();
        let before = self.items.len();
        self.items.retain(|it| {
            if it.is_video() || it.content_hash == 0 {
                return true;
            }
            if seen.insert(it.content_hash) {
                true
            } else {
                removed_paths.push(it.file_path());
                false
            }
        });
        let removed = before.saturating_sub(self.items.len());
        if unlink_files {
            for p in removed_paths {
                let _ = fs::remove_file(p);
            }
        }
        removed
    }

    pub fn save(&self) {
        let _ = fs::create_dir_all(config_dir());
        if let Ok(json) = serde_json::to_string(&self.items) {
            let _ = fs::write(shots_store_path(), json);
        }
    }

    fn sort_pinned_first(&mut self) {
        self.items.sort_by(|a, b| {
            b.pinned
                .cmp(&a.pinned)
                .then_with(|| b.created_at_unix.cmp(&a.created_at_unix))
        });
    }

    fn cleanup_orphan_files(&self) {
        let mut known: HashSet<&str> = HashSet::with_capacity(self.items.len() * 2);
        for it in &self.items {
            known.insert(it.file_name.as_str());
            if let Some(ref tf) = it.thumb_file_name {
                known.insert(tf.as_str());
            }
        }
        if let Ok(entries) = fs::read_dir(shots_dir()) {
            for ent in entries.flatten() {
                if let Some(name) = ent.file_name().to_str() {
                    let is_media = name.ends_with(".png")
                        || name.ends_with(".mov")
                        || name.ends_with(".mp4")
                        || name.ends_with(".m4v");
                    if is_media && !known.contains(name) {
                        let _ = fs::remove_file(ent.path());
                    }
                }
            }
        }
    }

    /// Lazily purge unpinned screenshots/recordings older than `retention_days` or exceeding `max_unpinned`.
    /// Zero background CPU — runs only on launch, drawer open, retention change, or capture.
    pub fn purge_expired(&mut self) -> usize {
        self.purge_expired_at(now_unix(), true)
    }

    fn purge_expired_at(&mut self, now: u64, persist_and_unlink: bool) -> usize {
        let max_age_secs = (self.retention_hours.max(1) as u64).saturating_mul(3600);
        let mut unpinned_seen = 0usize;
        let mut removed_paths = Vec::new();
        let before = self.items.len();

        self.items.retain(|item| {
            let age = now.saturating_sub(item.created_at_unix);
            let rank = if item.pinned {
                0
            } else {
                unpinned_seen += 1;
                unpinned_seen
            };
            if crate::policy::should_keep_shot_on_purge(
                item.pinned,
                age,
                max_age_secs,
                rank,
                self.max_unpinned,
            ) {
                true
            } else {
                removed_paths.push(item.file_path());
                if let Some(ref tf) = item.thumb_file_name {
                    removed_paths.push(shots_dir().join(tf));
                }
                false
            }
        });

        let purged = before.saturating_sub(self.items.len());
        if persist_and_unlink && purged > 0 {
            for p in removed_paths {
                let _ = fs::remove_file(p);
            }
            self.save();
        }
        purged
    }

    pub fn set_retention_hours(&mut self, hours: u32) -> usize {
        self.retention_hours = hours.max(1);
        self.purge_expired()
    }

    pub fn add_shot(
        &mut self,
        png_bytes: &[u8],
        kind: CaptureKind,
        source_app: String,
    ) -> Option<ShotItem> {
        if png_bytes.is_empty() || !is_valid_png_signature(png_bytes) {
            return None;
        }
        let now = now_unix();
        let (chash, width, height) = fingerprint_and_dims(png_bytes)?;

        // Deduplicate visually identical images (even across different PNG encoders) by promoting to top
        if let Some(idx) = self
            .items
            .iter()
            .position(|i| !i.is_video() && i.content_hash == chash && chash != 0)
        {
            let mut existing = self.items.remove(idx);
            existing.created_at_unix = now;
            if !source_app.is_empty() {
                existing.source_app = source_app;
            }
            self.items.insert(0, existing.clone());
            self.sort_pinned_first();
            self.save();
            return Some(existing);
        }

        let seq = TEMP_CAPTURE_SEQ.fetch_add(1, Ordering::Relaxed);
        let id = format!("shot:{now}:{seq}");
        let file_name = format!("shot_{now}_{seq}.png");

        let _ = fs::create_dir_all(shots_dir());
        let path = shots_dir().join(&file_name);
        fs::write(&path, png_bytes).ok()?;

        let capture_kind = match kind {
            CaptureKind::Area => "Area",
            CaptureKind::FullScreen => "Full Screen",
            CaptureKind::Clipboard => "Copied",
        }
        .to_string();

        let item = ShotItem {
            id,
            file_name,
            media_kind: MediaKind::Image,
            thumb_file_name: None,
            duration_secs: None,
            file_size_bytes: png_bytes.len() as u64,
            content_hash: chash,
            pixel_hash_v2: true,
            width,
            height,
            capture_kind,
            source_app,
            created_at_unix: now,
            pinned: false,
            edited: false,
        };
        self.items.insert(0, item.clone());
        self.sort_pinned_first();
        let _ = self.purge_expired();
        self.save();
        Some(item)
    }

    /// Ingest a screenshot dropped by macOS native `⌘⇧5` / `⌘⇧4` / `⌘⇧3` into the Inbox.
    /// Removes the inbox file after moving/normalizing into the auto-expiring vault.
    pub fn ingest_image_from_inbox(
        &mut self,
        inbox_path: &std::path::Path,
        source_app: String,
    ) -> Option<(ShotItem, Vec<u8>)> {
        let raw = fs::read(inbox_path).ok()?;
        let png_bytes = if is_valid_png_signature(&raw) {
            raw
        } else {
            normalize_raw_image_to_png(&raw)?
        };
        let _ = fs::remove_file(inbox_path);
        let item = self.add_shot(&png_bytes, CaptureKind::Area, source_app)?;
        Some((item, png_bytes))
    }

    /// Ingest a screen recording (`.mov`/`.mp4`) dropped by macOS native `⌘⇧5` into the Vault.
    pub fn ingest_video_from_inbox(
        &mut self,
        inbox_path: &std::path::Path,
        source_app: String,
    ) -> Option<(ShotItem, VideoMeta)> {
        let ext = inbox_path
            .extension()
            .and_then(|e| e.to_str())
            .map(|s| s.to_ascii_lowercase())
            .unwrap_or_else(|| "mov".to_string());
        let now = now_unix();
        let seq = TEMP_CAPTURE_SEQ.fetch_add(1, Ordering::Relaxed);
        let id = format!("rec:{now}:{seq}");
        let file_name = format!("rec_{now}_{seq}.{ext}");
        let thumb_name = format!("thumb_rec_{now}_{seq}.png");

        let _ = fs::create_dir_all(shots_dir());
        let dst_path = shots_dir().join(&file_name);
        let thumb_path = shots_dir().join(&thumb_name);

        if fs::rename(inbox_path, &dst_path).is_err() {
            fs::copy(inbox_path, &dst_path).ok()?;
            let _ = fs::remove_file(inbox_path);
        }

        let meta = recording::probe_and_thumbnail_video(&dst_path, &thumb_path);
        let item = ShotItem {
            id,
            file_name,
            media_kind: MediaKind::Video,
            thumb_file_name: thumb_path.is_file().then_some(thumb_name),
            duration_secs: Some(meta.duration_secs),
            file_size_bytes: meta.file_size_bytes,
            content_hash: 0,
            pixel_hash_v2: true,
            width: meta.width,
            height: meta.height,
            capture_kind: "Recording".to_string(),
            source_app,
            created_at_unix: now,
            pinned: false,
            edited: false,
        };
        self.items.insert(0, item.clone());
        self.sort_pinned_first();
        let _ = self.purge_expired();
        self.save();
        Some((item, meta))
    }

    pub fn replace_video_file(&mut self, id: &str, new_path: PathBuf, meta: VideoMeta) -> bool {
        let Some(item) = self.items.iter_mut().find(|i| i.id == id) else {
            return false;
        };
        let old_path = item.file_path();
        let Some(new_fname) = new_path.file_name().and_then(|n| n.to_str()) else {
            return false;
        };
        let final_path = shots_dir().join(new_fname);
        if new_path != final_path {
            if fs::rename(&new_path, &final_path).is_err() {
                if fs::copy(&new_path, &final_path).is_err() {
                    return false;
                }
                let _ = fs::remove_file(&new_path);
            }
        }
        if old_path != final_path {
            let _ = fs::remove_file(old_path);
        }
        let thumb_name = item
            .thumb_file_name
            .clone()
            .unwrap_or_else(|| format!("thumb_{new_fname}.png"));
        let thumb_path = shots_dir().join(&thumb_name);
        let _ = recording::probe_and_thumbnail_video(&final_path, &thumb_path);

        item.file_name = new_fname.to_string();
        item.thumb_file_name = thumb_path.is_file().then_some(thumb_name);
        item.width = meta.width;
        item.height = meta.height;
        item.duration_secs = Some(meta.duration_secs);
        item.file_size_bytes = meta.file_size_bytes;
        item.edited = true;
        self.save();
        true
    }

    pub fn update_shot_png(&mut self, id: &str, png_bytes: &[u8], width: u32, height: u32) -> bool {
        let Some(item) = self.items.iter_mut().find(|i| i.id == id) else {
            return false;
        };
        let path = item.file_path();
        if fs::write(&path, png_bytes).is_err() {
            return false;
        }
        item.width = width.max(1);
        item.height = height.max(1);
        item.file_size_bytes = png_bytes.len() as u64;
        item.content_hash = compute_image_fingerprint(png_bytes);
        item.pixel_hash_v2 = true;
        item.edited = true;
        self.save();
        true
    }

    pub fn toggle_pin(&mut self, id: &str) -> bool {
        if let Some(item) = self.items.iter_mut().find(|i| i.id == id) {
            item.pinned = !item.pinned;
            let now_pinned = item.pinned;
            self.sort_pinned_first();
            self.save();
            return now_pinned;
        }
        false
    }

    pub fn delete_shot(&mut self, id: &str) -> bool {
        if let Some(idx) = self.items.iter().position(|i| i.id == id) {
            let removed = self.items.remove(idx);
            let _ = fs::remove_file(removed.file_path());
            if let Some(ref tf) = removed.thumb_file_name {
                let _ = fs::remove_file(shots_dir().join(tf));
            }
            self.save();
            return true;
        }
        false
    }

    pub fn clear_unpinned(&mut self) -> usize {
        let before = self.items.len();
        let mut removed = Vec::new();
        self.items.retain(|it| {
            if it.pinned {
                true
            } else {
                removed.push(it.file_path());
                if let Some(ref tf) = it.thumb_file_name {
                    removed.push(shots_dir().join(tf));
                }
                false
            }
        });
        for p in removed {
            let _ = fs::remove_file(p);
        }
        let n = before.saturating_sub(self.items.len());
        if n > 0 {
            self.save();
        }
        n
    }

    pub fn read_shot_png(&self, id: &str) -> Option<Vec<u8>> {
        let item = self.items.iter().find(|i| i.id == id)?;
        if item.is_video() {
            return None;
        }
        let bytes = fs::read(item.file_path()).ok()?;
        if is_valid_png_signature(&bytes) {
            Some(bytes)
        } else {
            None
        }
    }

    pub fn write_shot_to_pasteboard(&self, id: &str) -> bool {
        let Some(item) = self.items.iter().find(|i| i.id == id) else {
            return false;
        };
        if item.is_video() {
            return recording::write_video_file_to_pasteboard(&item.file_path());
        }
        let Some(bytes) = self.read_shot_png(id) else {
            return false;
        };
        let data = NSData::with_bytes(&bytes);
        if let Some(rep) = NSBitmapImageRep::imageRepWithData(&data) {
            return write_bitmap_to_pasteboard(&rep);
        }
        let pb = NSPasteboard::generalPasteboard();
        pb.clearContents();
        let ok = pb.setData_forType(Some(&data), unsafe { NSPasteboardTypePNG });
        if ok {
            crate::clipboard::mark_pasteboard_internal(&pb);
        }
        ok
    }
}

/// Format remaining auto-deletion countdown for a vault shot (`(label, is_expiring_soon)`).
pub fn format_expiry_label(item: &ShotItem, retention_hours: u32, now: u64) -> (String, bool) {
    if item.pinned {
        return ("📌 Kept".to_string(), false);
    }
    let ttl = (retention_hours.max(1) as u64).saturating_mul(3600);
    let age = now.saturating_sub(item.created_at_unix);
    let rem = ttl.saturating_sub(age);
    let warn_threshold = if retention_hours <= 24 { 3 * 3600 } else { 24 * 3600 };
    let soon = rem < warn_threshold;
    if rem < 3600 {
        let mins = (rem / 60).max(1);
        (format!("{mins}m left"), true)
    } else if rem < 86_400 {
        let hrs = (rem / 3600).max(1);
        (format!("{hrs}h left"), soon)
    } else {
        let days = (rem + 43_200) / 86_400;
        (format!("{}d left", days.max(1)), soon)
    }
}

pub fn load_shot_thumbnail(path: &PathBuf) -> Option<Retained<NSImage>> {
    let bytes = fs::read(path).ok()?;
    let data = NSData::with_bytes(&bytes);
    NSImage::initWithData(AnyThread::alloc(), &data)
}

/// Open macOS native Save dialog to permanently export a screenshot PNG (returns saved filename).
pub fn save_png_with_dialog(mtm: MainThreadMarker, png_bytes: &[u8]) -> Option<String> {
    if png_bytes.is_empty() {
        return None;
    }
    let now_secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    let default_name = default_save_filename_for_unix(now_secs);
    let desktop = default_desktop_dir();

    let panel = NSSavePanel::savePanel(mtm);
    panel.setTitle(Some(&NSString::from_str("Save Screenshot")));
    panel.setCanCreateDirectories(true);
    panel.setNameFieldStringValue(&NSString::from_str(&default_name));
    let dir_url = NSURL::fileURLWithPath(&NSString::from_str(&desktop.to_string_lossy()));
    panel.setDirectoryURL(Some(&dir_url));

    if panel.runModal() == NSModalResponseOK {
        if let Some(path_ns) = panel.URL().and_then(|u| u.path()) {
            let path = PathBuf::from(path_ns.to_string());
            if fs::write(&path, png_bytes).is_ok() {
                return Some(
                    path.file_name()
                        .map(|n| n.to_string_lossy().to_string())
                        .unwrap_or_else(|| "PNG".to_string()),
                );
            }
        }
    }
    None
}

// ============================================================================
// Pure Geometry, Pixelation, Crop & Naming Math
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq)]
struct ImgPt {
    x: f64,
    y: f64,
}

impl ImgPt {
    fn new(x: f64, y: f64) -> Self {
        Self { x, y }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct ImgRect {
    x: f64,
    y: f64,
    w: f64,
    h: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct PixelRect {
    x: u32,
    y: u32,
    w: u32,
    h: u32,
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct ArrowGeometry {
    shaft_start: ImgPt,
    shaft_end: ImgPt,
    tip: ImgPt,
    left: ImgPt,
    right: ImgPt,
}

fn normalize_img_rect(a: ImgPt, b: ImgPt) -> ImgRect {
    let x = a.x.min(b.x);
    let y = a.y.min(b.y);
    let w = (a.x - b.x).abs();
    let h = (a.y - b.y).abs();
    ImgRect { x, y, w, h }
}

fn clamp_crop_rect(rect: ImgRect, img_w: u32, img_h: u32, min_side: u32) -> Option<PixelRect> {
    if img_w == 0 || img_h == 0 {
        return None;
    }
    let max_w = img_w as f64;
    let max_h = img_h as f64;
    let x0 = rect.x.clamp(0.0, max_w).floor() as u32;
    let y0 = rect.y.clamp(0.0, max_h).floor() as u32;
    let x1 = (rect.x + rect.w.max(0.0)).clamp(0.0, max_w).ceil() as u32;
    let y1 = (rect.y + rect.h.max(0.0)).clamp(0.0, max_h).ceil() as u32;
    let w = x1.saturating_sub(x0);
    let h = y1.saturating_sub(y0);
    let req = min_side.max(1);
    if w < req || h < req {
        return None;
    }
    Some(PixelRect {
        x: x0,
        y: y0,
        w: w.min(img_w - x0),
        h: h.min(img_h - y0),
    })
}

fn crop_rgba_buffer(src: &[u8], src_w: u32, src_h: u32, crop: PixelRect) -> Vec<u8> {
    let expected = (src_w as usize)
        .saturating_mul(src_h as usize)
        .saturating_mul(4);
    if src.len() < expected || crop.w == 0 || crop.h == 0 {
        return Vec::new();
    }
    let cx = crop.x.min(src_w);
    let cy = crop.y.min(src_h);
    let cw = crop.w.min(src_w.saturating_sub(cx));
    let ch = crop.h.min(src_h.saturating_sub(cy));
    if cw == 0 || ch == 0 {
        return Vec::new();
    }

    let src_stride = (src_w as usize) * 4;
    let dst_stride = (cw as usize) * 4;
    let mut out = vec![0u8; dst_stride * (ch as usize)];
    for row in 0..(ch as usize) {
        let sy = (cy as usize) + row;
        let s_off = sy * src_stride + (cx as usize) * 4;
        let d_off = row * dst_stride;
        out[d_off..d_off + dst_stride].copy_from_slice(&src[s_off..s_off + dst_stride]);
    }
    out
}

fn average_block_rgba(
    rgba: &[u8],
    img_w: u32,
    img_h: u32,
    bx: u32,
    by: u32,
    bw: u32,
    bh: u32,
) -> [u8; 4] {
    if img_w == 0 || img_h == 0 || bw == 0 || bh == 0 {
        return [0, 0, 0, 255];
    }
    let x0 = bx.min(img_w);
    let y0 = by.min(img_h);
    let x1 = bx.saturating_add(bw).min(img_w);
    let y1 = by.saturating_add(bh).min(img_h);
    if x0 >= x1 || y0 >= y1 {
        return [0, 0, 0, 255];
    }

    let stride = (img_w as usize) * 4;
    let mut sr: u64 = 0;
    let mut sg: u64 = 0;
    let mut sb: u64 = 0;
    let mut sa: u64 = 0;
    let mut count: u64 = 0;

    for y in y0..y1 {
        let row_off = (y as usize) * stride;
        for x in x0..x1 {
            let off = row_off + (x as usize) * 4;
            if off + 3 < rgba.len() {
                sr += rgba[off] as u64;
                sg += rgba[off + 1] as u64;
                sb += rgba[off + 2] as u64;
                sa += rgba[off + 3] as u64;
                count += 1;
            }
        }
    }
    if count == 0 {
        return [0, 0, 0, 255];
    }
    [
        ((sr + count / 2) / count) as u8,
        ((sg + count / 2) / count) as u8,
        ((sb + count / 2) / count) as u8,
        ((sa + count / 2) / count) as u8,
    ]
}

fn pixelate_rgba_region(
    rgba: &mut [u8],
    img_w: u32,
    img_h: u32,
    region: PixelRect,
    block_size: u32,
) {
    if img_w == 0 || img_h == 0 || region.w == 0 || region.h == 0 {
        return;
    }
    let expected = (img_w as usize)
        .saturating_mul(img_h as usize)
        .saturating_mul(4);
    if rgba.len() < expected {
        return;
    }

    let x_start = region.x.min(img_w);
    let y_start = region.y.min(img_h);
    let x_end = region.x.saturating_add(region.w).min(img_w);
    let y_end = region.y.saturating_add(region.h).min(img_h);
    if x_start >= x_end || y_start >= y_end {
        return;
    }

    let step = block_size.max(2);
    let stride = (img_w as usize) * 4;

    let mut by = y_start;
    while by < y_end {
        let bh = step.min(y_end - by);
        let mut bx = x_start;
        while bx < x_end {
            let bw = step.min(x_end - bx);
            let avg = average_block_rgba(rgba, img_w, img_h, bx, by, bw, bh);
            for y in by..(by + bh) {
                let row_off = (y as usize) * stride;
                for x in bx..(bx + bw) {
                    let off = row_off + (x as usize) * 4;
                    rgba[off] = avg[0];
                    rgba[off + 1] = avg[1];
                    rgba[off + 2] = avg[2];
                    rgba[off + 3] = avg[3];
                }
            }
            bx = bx.saturating_add(step);
        }
        by = by.saturating_add(step);
    }
}

/// Irreversibly fills `region` with an opaque solid RGBA color (alpha forced to 255).
fn redact_rgba_region(
    rgba: &mut [u8],
    img_w: u32,
    img_h: u32,
    region: PixelRect,
    fill_rgba: [u8; 4],
) {
    if img_w == 0 || img_h == 0 || region.w == 0 || region.h == 0 {
        return;
    }
    let expected = (img_w as usize)
        .saturating_mul(img_h as usize)
        .saturating_mul(4);
    if rgba.len() < expected {
        return;
    }

    let x_start = region.x.min(img_w);
    let y_start = region.y.min(img_h);
    let x_end = region.x.saturating_add(region.w).min(img_w);
    let y_end = region.y.saturating_add(region.h).min(img_h);
    if x_start >= x_end || y_start >= y_end {
        return;
    }

    let opaque = [fill_rgba[0], fill_rgba[1], fill_rgba[2], 255u8];
    let stride = (img_w as usize) * 4;
    for y in y_start..y_end {
        let row_off = (y as usize) * stride;
        for x in x_start..x_end {
            let off = row_off + (x as usize) * 4;
            rgba[off..off + 4].copy_from_slice(&opaque);
        }
    }
}

fn compute_arrow_geometry(start: ImgPt, end: ImgPt, stroke_width: f64) -> Option<ArrowGeometry> {
    let dx = end.x - start.x;
    let dy = end.y - start.y;
    let len = dx.hypot(dy);
    if !len.is_finite() || len < 2.0 {
        return None;
    }

    let ux = dx / len;
    let uy = dy / len;
    let px = -uy;
    let py = ux;

    let sw = stroke_width.max(1.0);
    let head_len = (sw * 4.2).min(len * 0.52).max((sw * 2.0).min(len * 0.72));
    let head_half_w = head_len * 0.42;

    // Terminate the shaft slightly inside the filled arrowhead so rounded caps never poke out.
    let shaft_trim = (head_len * 0.72).min(len * 0.85);
    let shaft_end = ImgPt::new(end.x - ux * shaft_trim, end.y - uy * shaft_trim);
    let base_cx = end.x - ux * head_len;
    let base_cy = end.y - uy * head_len;

    let left = ImgPt::new(base_cx + px * head_half_w, base_cy + py * head_half_w);
    let right = ImgPt::new(base_cx - px * head_half_w, base_cy - py * head_half_w);

    Some(ArrowGeometry {
        shaft_start: start,
        shaft_end,
        tip: end,
        left,
        right,
    })
}

fn compute_aspect_fit_rect(
    bounds_w: f64,
    bounds_h: f64,
    img_w: f64,
    img_h: f64,
    padding: f64,
) -> CGRect {
    if img_w <= 0.0 || img_h <= 0.0 || bounds_w <= 0.0 || bounds_h <= 0.0 {
        return CGRect::new(CGPoint::new(0.0, 0.0), CGSize::new(0.0, 0.0));
    }
    let avail_w = (bounds_w - padding * 2.0).max(16.0);
    let avail_h = (bounds_h - padding * 2.0).max(16.0);
    let scale = (avail_w / img_w).min(avail_h / img_h);
    let draw_w = (img_w * scale).max(1.0);
    let draw_h = (img_h * scale).max(1.0);
    let ox = ((bounds_w - draw_w) * 0.5).round();
    let oy = ((bounds_h - draw_h) * 0.5).round();
    CGRect::new(CGPoint::new(ox, oy), CGSize::new(draw_w, draw_h))
}

fn view_to_image_pt(view_pt: CGPoint, image_rect: CGRect, img_w: f64, img_h: f64) -> ImgPt {
    if image_rect.size.width <= 0.0 || image_rect.size.height <= 0.0 {
        return ImgPt::new(0.0, 0.0);
    }
    let nx = ((view_pt.x - image_rect.origin.x) / image_rect.size.width).clamp(0.0, 1.0);
    let ny = ((view_pt.y - image_rect.origin.y) / image_rect.size.height).clamp(0.0, 1.0);
    ImgPt::new(nx * img_w, ny * img_h)
}

fn default_save_filename_for_unix(secs: i64) -> String {
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    let t = secs as libc::time_t;
    let ok = unsafe { !libc::localtime_r(&t, &mut tm).is_null() };
    if ok {
        format!(
            "FeatherShot_{:04}{:02}{:02}_{:02}{:02}{:02}.png",
            tm.tm_year + 1900,
            tm.tm_mon + 1,
            tm.tm_mday,
            tm.tm_hour,
            tm.tm_min,
            tm.tm_sec
        )
    } else {
        format!("FeatherShot_{}.png", secs.max(0))
    }
}

fn default_desktop_dir() -> PathBuf {
    let home = std::env::var("HOME").unwrap_or_else(|_| "/tmp".to_string());
    let desktop = PathBuf::from(&home).join("Desktop");
    if desktop.is_dir() {
        desktop
    } else {
        PathBuf::from(home)
    }
}

// ============================================================================
// Tool, Swatch & Edit Operations
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ToolKind {
    Arrow,
    Rect,
    Highlight,
    Mosaic,
    Text,
    Crop,
    Step,
    Spotlight,
    Redact,
    OcrSelect,
}

impl ToolKind {
    const ALL: [ToolKind; 10] = [
        ToolKind::Arrow,
        ToolKind::Rect,
        ToolKind::Highlight,
        ToolKind::Mosaic,
        ToolKind::Text,
        ToolKind::Crop,
        ToolKind::Step,
        ToolKind::Spotlight,
        ToolKind::Redact,
        ToolKind::OcrSelect,
    ];

    const TOOLBAR_GROUP_DRAW: [ToolKind; 4] = [
        ToolKind::Arrow,
        ToolKind::Rect,
        ToolKind::Highlight,
        ToolKind::Spotlight,
    ];

    const TOOLBAR_GROUP_PRIVACY: [ToolKind; 2] = [ToolKind::Mosaic, ToolKind::Redact];

    const TOOLBAR_GROUP_ANNOTATE: [ToolKind; 3] =
        [ToolKind::Text, ToolKind::Step, ToolKind::Crop];

    fn index(self) -> usize {
        match self {
            ToolKind::Arrow => 0,
            ToolKind::Rect => 1,
            ToolKind::Highlight => 2,
            ToolKind::Mosaic => 3,
            ToolKind::Text => 4,
            ToolKind::Crop => 5,
            ToolKind::Step => 6,
            ToolKind::Spotlight => 7,
            ToolKind::Redact => 8,
            ToolKind::OcrSelect => 9,
        }
    }

    fn from_index(idx: usize) -> Option<Self> {
        Self::ALL.get(idx).copied()
    }

    fn symbol(self) -> &'static str {
        match self {
            ToolKind::Arrow => "arrow.up.right",
            ToolKind::Rect => "rectangle",
            ToolKind::Highlight => "highlighter",
            ToolKind::Mosaic => "square.grid.3x3.fill",
            ToolKind::Text => "textformat",
            ToolKind::Crop => "crop",
            ToolKind::Step => "1.circle",
            ToolKind::Spotlight => "viewfinder",
            ToolKind::Redact => "rectangle.fill",
            ToolKind::OcrSelect => "text.cursor",
        }
    }

    fn tooltip(self) -> &'static str {
        match self {
            ToolKind::Arrow => "Arrow (1 / A)",
            ToolKind::Rect => "Rectangle (2 / R)",
            ToolKind::Highlight => "Highlighter (3 / H) — snaps to OCR text when ready",
            ToolKind::Mosaic => "Mosaic Blur (4 / B)",
            ToolKind::Text => "Text Note (5 / T)",
            ToolKind::Crop => "Crop (6 / C)",
            ToolKind::Step => "Step Badge ①②③ (7 / N)",
            ToolKind::Spotlight => "Spotlight (8 / L) — dim outside selection",
            ToolKind::Redact => "Redact Solid Mask (9 / K)",
            ToolKind::OcrSelect => "Select OCR Text (O / ⌘O) — drag for partial copy or highlight",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StrokeSize {
    Small,
    Medium,
    Large,
}

impl StrokeSize {
    fn label(self) -> &'static str {
        match self {
            StrokeSize::Small => "S",
            StrokeSize::Medium => "M",
            StrokeSize::Large => "L",
        }
    }

    fn next(self) -> Self {
        match self {
            StrokeSize::Small => StrokeSize::Medium,
            StrokeSize::Medium => StrokeSize::Large,
            StrokeSize::Large => StrokeSize::Small,
        }
    }

    fn prev(self) -> Self {
        match self {
            StrokeSize::Small => StrokeSize::Large,
            StrokeSize::Medium => StrokeSize::Small,
            StrokeSize::Large => StrokeSize::Medium,
        }
    }

    fn multiplier(self) -> f64 {
        match self {
            StrokeSize::Small => 0.72,
            StrokeSize::Medium => 1.0,
            StrokeSize::Large => 1.45,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SwatchColor {
    CoralRed,
    AmberYellow,
    Cyan,
    White,
    Obsidian,
}

impl SwatchColor {
    const ALL: [SwatchColor; 5] = [
        SwatchColor::CoralRed,
        SwatchColor::AmberYellow,
        SwatchColor::Cyan,
        SwatchColor::White,
        SwatchColor::Obsidian,
    ];

    fn rgb(self) -> (f64, f64, f64) {
        match self {
            SwatchColor::CoralRed => (0.98, 0.34, 0.38),
            SwatchColor::AmberYellow => (1.00, 0.78, 0.24),
            SwatchColor::Cyan => (0.24, 0.85, 0.94),
            SwatchColor::White => (0.97, 0.98, 1.00),
            SwatchColor::Obsidian => (0.075, 0.085, 0.115),
        }
    }

    fn rgba_u8(self) -> [u8; 4] {
        let (r, g, b) = self.rgb();
        [
            (r * 255.0).round().clamp(0.0, 255.0) as u8,
            (g * 255.0).round().clamp(0.0, 255.0) as u8,
            (b * 255.0).round().clamp(0.0, 255.0) as u8,
            255,
        ]
    }

    fn name(self) -> &'static str {
        match self {
            SwatchColor::CoralRed => "Coral Red",
            SwatchColor::AmberYellow => "Amber Yellow",
            SwatchColor::Cyan => "Cyan",
            SwatchColor::White => "White",
            SwatchColor::Obsidian => "Obsidian Ink",
        }
    }

    fn ns_color(self, alpha: f64) -> Retained<NSColor> {
        let (r, g, b) = self.rgb();
        NSColor::colorWithSRGBRed_green_blue_alpha(r, g, b, alpha)
    }
}

#[derive(Debug, Clone)]
enum EditOp {
    Arrow {
        start: ImgPt,
        end: ImgPt,
        color: SwatchColor,
        stroke_width: f64,
    },
    Rect {
        rect: ImgRect,
        color: SwatchColor,
        stroke_width: f64,
        corner_radius: f64,
    },
    Highlight {
        points: Vec<ImgPt>,
        color: SwatchColor,
        stroke_width: f64,
    },
    /// Crisp fluorescent highlighter bands snapped cleanly onto OCR text lines.
    HighlightBoxes {
        rects: Vec<ImgRect>,
        color: SwatchColor,
    },
    Spotlight {
        rect: ImgRect,
    },
    Mosaic {
        rect: ImgRect,
        block_size: u32,
    },
    Redact {
        rect: ImgRect,
        color: SwatchColor,
    },
    Text {
        anchor: ImgPt,
        text: String,
        color: SwatchColor,
        font_size: f64,
        unit: f64,
    },
    Step {
        center: ImgPt,
        number: u32,
        color: SwatchColor,
        radius: f64,
    },
    Crop {
        rect: PixelRect,
    },
}

enum ActiveDrag {
    Arrow { start: ImgPt, end: ImgPt },
    Rect { start: ImgPt, end: ImgPt },
    Highlight { points: Vec<ImgPt> },
    OcrSelect { anchor: (usize, usize) },
    Spotlight { start: ImgPt, end: ImgPt },
    Mosaic { start: ImgPt, end: ImgPt },
    Redact { start: ImgPt, end: ImgPt },
    Crop { start: ImgPt, end: ImgPt },
}

// ============================================================================
// Bitmap Decoding / Encoding & Shared Drawing Pipeline
// ============================================================================

struct DecodedImage {
    rgba: Vec<u8>,
    width: u32,
    height: u32,
    dpi_scale: f64,
}

fn decode_png_to_rgba(png_bytes: &[u8]) -> Option<DecodedImage> {
    let data = NSData::with_bytes(png_bytes);
    let src_rep = NSBitmapImageRep::imageRepWithData(&data)?;
    let w = src_rep.pixelsWide();
    let h = src_rep.pixelsHigh();
    if w <= 0 || h <= 0 {
        return None;
    }
    let width = w as u32;
    let height = h as u32;

    let src_pt_w = src_rep.size().width;
    let dpi_scale = if src_pt_w > 0.5 && (width as f64 / src_pt_w) >= 1.25 {
        (width as f64 / src_pt_w).clamp(1.0, 4.0)
    } else {
        1.0
    };

    let row_bytes = (width as usize).checked_mul(4)?;
    let dst_rep = unsafe {
        NSBitmapImageRep::initWithBitmapDataPlanes_pixelsWide_pixelsHigh_bitsPerSample_samplesPerPixel_hasAlpha_isPlanar_colorSpaceName_bytesPerRow_bitsPerPixel(
            AnyThread::alloc(),
            std::ptr::null_mut(),
            width as isize,
            height as isize,
            8,
            4,
            true,
            false,
            NSCalibratedRGBColorSpace,
            row_bytes as isize,
            32,
        )
    }?;
    dst_rep.setSize(CGSize::new(width as f64, height as f64));

    let ctx = NSGraphicsContext::graphicsContextWithBitmapImageRep(&dst_rep)?;
    NSGraphicsContext::saveGraphicsState_class();
    NSGraphicsContext::setCurrentContext(Some(&ctx));
    ctx.setShouldAntialias(true);
    ctx.setImageInterpolation(NSImageInterpolation::High);
    let _ = src_rep.drawInRect(CGRect::new(
        CGPoint::new(0.0, 0.0),
        CGSize::new(width as f64, height as f64),
    ));
    ctx.flushGraphics();
    NSGraphicsContext::restoreGraphicsState_class();

    let src_ptr = dst_rep.bitmapData();
    if src_ptr.is_null() {
        return None;
    }
    let src_stride = dst_rep.bytesPerRow() as usize;
    let copy_len = row_bytes.min(src_stride);
    let mut rgba = vec![0u8; row_bytes.checked_mul(height as usize)?];
    unsafe {
        for y in 0..(height as usize) {
            std::ptr::copy_nonoverlapping(
                src_ptr.add(y * src_stride),
                rgba.as_mut_ptr().add(y * row_bytes),
                copy_len,
            );
        }
    }

    Some(DecodedImage {
        rgba,
        width,
        height,
        dpi_scale,
    })
}

fn rgba_to_bitmap_rep(
    rgba: &[u8],
    width: u32,
    height: u32,
    point_size: CGSize,
) -> Option<Retained<NSBitmapImageRep>> {
    if width == 0 || height == 0 {
        return None;
    }
    let row_bytes = (width as usize).checked_mul(4)?;
    let needed = row_bytes.checked_mul(height as usize)?;
    if rgba.len() < needed {
        return None;
    }
    let rep = unsafe {
        NSBitmapImageRep::initWithBitmapDataPlanes_pixelsWide_pixelsHigh_bitsPerSample_samplesPerPixel_hasAlpha_isPlanar_colorSpaceName_bytesPerRow_bitsPerPixel(
            AnyThread::alloc(),
            std::ptr::null_mut(),
            width as isize,
            height as isize,
            8,
            4,
            true,
            false,
            NSCalibratedRGBColorSpace,
            row_bytes as isize,
            32,
        )
    }?;
    let dst_ptr = rep.bitmapData();
    if dst_ptr.is_null() {
        return None;
    }
    let dst_stride = rep.bytesPerRow() as usize;
    let copy_len = row_bytes.min(dst_stride);
    unsafe {
        for y in 0..(height as usize) {
            std::ptr::copy_nonoverlapping(
                rgba.as_ptr().add(y * row_bytes),
                dst_ptr.add(y * dst_stride),
                copy_len,
            );
        }
    }
    rep.setSize(point_size);
    Some(rep)
}

fn bitmap_rep_to_image(rep: &NSBitmapImageRep) -> Retained<NSImage> {
    let sz = rep.size();
    let img = NSImage::initWithSize(AnyThread::alloc(), sz);
    img.addRepresentation(rep);
    img
}

fn make_attributed_string(
    text: &str,
    font: &NSFont,
    color: &NSColor,
) -> Retained<NSAttributedString> {
    let ns_text = NSString::from_str(text);
    let keys: [&NSAttributedStringKey; 2] =
        unsafe { [NSFontAttributeName, NSForegroundColorAttributeName] };
    let font_obj: &AnyObject = unsafe { &*(font as *const NSFont as *const AnyObject) };
    let color_obj: &AnyObject = unsafe { &*(color as *const NSColor as *const AnyObject) };
    let vals: [&AnyObject; 2] = [font_obj, color_obj];
    let dict = NSDictionary::from_slices(&keys, &vals);
    unsafe {
        NSAttributedString::initWithString_attributes(AnyThread::alloc(), &ns_text, Some(&dict))
    }
}

#[derive(Clone, Copy)]
struct DrawTransform {
    ox: f64,
    oy: f64,
    scale: f64,
    img_w: f64,
    img_h: f64,
    flipped: bool,
}

impl DrawTransform {
    fn pt(&self, ix: f64, iy: f64) -> CGPoint {
        let x = self.ox + ix * self.scale;
        let y = if self.flipped {
            self.oy + iy * self.scale
        } else {
            self.oy + (self.img_h - iy) * self.scale
        };
        CGPoint::new(x, y)
    }

    fn rect(&self, ix: f64, iy: f64, iw: f64, ih: f64) -> CGRect {
        let x = self.ox + ix * self.scale;
        let w = iw * self.scale;
        let h = ih * self.scale;
        let y = if self.flipped {
            self.oy + iy * self.scale
        } else {
            self.oy + (self.img_h - iy - ih) * self.scale
        };
        CGRect::new(CGPoint::new(x, y), CGSize::new(w, h))
    }
}

/// Applies a crisp dark drop shadow to the active `NSGraphicsContext` so annotations stay legible
/// over both bright white documents and dark UIs. Must be wrapped in `saveGraphicsState_class` /
/// `restoreGraphicsState_class`.
fn apply_annotation_drop_shadow(blur_px: f64, offset_y_px: f64, alpha: f64) {
    let Some(cls) = AnyClass::get(c"NSShadow") else {
        return;
    };
    let alloc: *mut AnyObject = unsafe { msg_send![cls, alloc] };
    let ptr: *mut AnyObject = unsafe { msg_send![alloc, init] };
    let Some(shadow) = (unsafe { Retained::from_raw(ptr) }) else {
        return;
    };
    let color = NSColor::colorWithSRGBRed_green_blue_alpha(0.0, 0.0, 0.0, alpha);
    unsafe {
        let _: () = msg_send![&*shadow, setShadowOffset: CGSize::new(0.0, -offset_y_px.abs())];
        let _: () = msg_send![&*shadow, setShadowBlurRadius: blur_px.max(1.0)];
        let _: () = msg_send![&*shadow, setShadowColor: &*color];
        let _: () = msg_send![&*shadow, set];
    }
}

fn draw_arrow_shape(start: ImgPt, end: ImgPt, color: SwatchColor, stroke_width: f64, xf: &DrawTransform) {
    let Some(geom) = compute_arrow_geometry(start, end, stroke_width) else {
        return;
    };

    let p_start = xf.pt(geom.shaft_start.x, geom.shaft_start.y);
    let p_end = xf.pt(geom.shaft_end.x, geom.shaft_end.y);
    let p_tip = xf.pt(geom.tip.x, geom.tip.y);
    let p_left = xf.pt(geom.left.x, geom.left.y);
    let p_right = xf.pt(geom.right.x, geom.right.y);
    let lw = (stroke_width * xf.scale).max(1.2);

    NSGraphicsContext::saveGraphicsState_class();
    apply_annotation_drop_shadow(
        (5.5 * xf.scale).clamp(2.5, 11.0),
        (2.0 * xf.scale).clamp(1.0, 4.0),
        0.52,
    );

    // Subtle dark contrast halo so even White/Yellow arrows pop on bright pages
    let shadow_shaft = NSBezierPath::bezierPath();
    shadow_shaft.moveToPoint(p_start);
    shadow_shaft.lineToPoint(p_end);
    shadow_shaft.setLineCapStyle(NSLineCapStyle::Round);
    shadow_shaft.setLineWidth(lw + 2.0 * xf.scale.min(1.2));
    NSColor::colorWithSRGBRed_green_blue_alpha(0.0, 0.0, 0.0, 0.28).setStroke();
    shadow_shaft.stroke();

    let shaft = NSBezierPath::bezierPath();
    shaft.moveToPoint(p_start);
    shaft.lineToPoint(p_end);
    shaft.setLineCapStyle(NSLineCapStyle::Round);
    shaft.setLineWidth(lw);
    color.ns_color(1.0).setStroke();
    shaft.stroke();

    let head = NSBezierPath::bezierPath();
    head.moveToPoint(p_tip);
    head.lineToPoint(p_left);
    head.lineToPoint(p_right);
    head.closePath();
    head.setLineJoinStyle(NSLineJoinStyle::Miter);
    NSColor::colorWithSRGBRed_green_blue_alpha(0.0, 0.0, 0.0, 0.26).setStroke();
    head.setLineWidth((1.4 * xf.scale).max(0.8));
    head.stroke();
    color.ns_color(1.0).setFill();
    head.fill();

    NSGraphicsContext::restoreGraphicsState_class();
}

fn draw_rect_shape(
    rect: ImgRect,
    color: SwatchColor,
    stroke_width: f64,
    corner_radius: f64,
    xf: &DrawTransform,
) {
    if rect.w < 1.0 || rect.h < 1.0 {
        return;
    }
    let dst = xf.rect(rect.x, rect.y, rect.w, rect.h);
    let r = (corner_radius * xf.scale).min(dst.size.width * 0.4).min(dst.size.height * 0.4);
    let lw = (stroke_width * xf.scale).max(1.2);
    let path = NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(dst, r, r);

    NSGraphicsContext::saveGraphicsState_class();
    apply_annotation_drop_shadow(
        (5.5 * xf.scale).clamp(2.5, 10.0),
        (2.0 * xf.scale).clamp(1.0, 4.0),
        0.48,
    );

    NSColor::colorWithSRGBRed_green_blue_alpha(0.0, 0.0, 0.0, 0.26).setStroke();
    path.setLineWidth(lw + 2.0 * xf.scale.min(1.2));
    path.stroke();

    color.ns_color(1.0).setStroke();
    path.setLineWidth(lw);
    path.stroke();

    NSGraphicsContext::restoreGraphicsState_class();
}

fn draw_spotlight_shape(rect: ImgRect, xf: &DrawTransform) {
    let x0 = rect.x.clamp(0.0, xf.img_w);
    let y0 = rect.y.clamp(0.0, xf.img_h);
    let x1 = (rect.x + rect.w.max(0.0)).clamp(0.0, xf.img_w);
    let y1 = (rect.y + rect.h.max(0.0)).clamp(0.0, xf.img_h);
    let cw = x1 - x0;
    let ch = y1 - y0;
    if cw < 2.0 || ch < 2.0 || xf.img_w <= 0.0 || xf.img_h <= 0.0 {
        return;
    }

    let full_dst = xf.rect(0.0, 0.0, xf.img_w, xf.img_h);
    let cut_dst = xf.rect(x0, y0, cw, ch);
    let r = (10.0 * xf.scale)
        .min(cut_dst.size.width * 0.28)
        .min(cut_dst.size.height * 0.28)
        .max(2.0);

    // Smooth 56% dark scrim across entire image EXCEPT rounded spotlight cutout (EvenOdd winding)
    let scrim = NSBezierPath::bezierPathWithRect(full_dst);
    scrim.appendBezierPathWithRoundedRect_xRadius_yRadius(cut_dst, r, r);
    scrim.setWindingRule(NSWindingRule::EvenOdd);
    NSColor::colorWithSRGBRed_green_blue_alpha(0.02, 0.03, 0.05, 0.56).setFill();
    scrim.fill();

    // Subtle crisp white/cyan highlight rim around the spotlight cutout
    let rim = NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(cut_dst, r, r);
    NSColor::colorWithSRGBRed_green_blue_alpha(0.32, 0.88, 0.96, 0.30).setStroke();
    rim.setLineWidth((3.2 * xf.scale).clamp(2.0, 5.0));
    rim.stroke();

    NSColor::colorWithSRGBRed_green_blue_alpha(0.92, 0.98, 1.0, 0.86).setStroke();
    rim.setLineWidth((1.35 * xf.scale).clamp(1.0, 2.4));
    rim.stroke();
}

fn draw_redact_shape(rect: ImgRect, color: SwatchColor, xf: &DrawTransform) {
    if rect.w < 1.0 || rect.h < 1.0 {
        return;
    }
    let dst = xf.rect(rect.x, rect.y, rect.w, rect.h);
    let path = NSBezierPath::bezierPathWithRect(dst);
    color.ns_color(1.0).setFill();
    path.fill();
}

fn resolve_fluorescent_swatch(swatch: SwatchColor) -> SwatchColor {
    match swatch {
        SwatchColor::Obsidian | SwatchColor::White => SwatchColor::AmberYellow,
        other => other,
    }
}

fn draw_highlight_boxes(rects: &[ImgRect], color: SwatchColor, xf: &DrawTransform) {
    let fill_color = match color {
        SwatchColor::AmberYellow => {
            NSColor::colorWithSRGBRed_green_blue_alpha(1.0, 0.93, 0.14, 0.44)
        }
        other => other.ns_color(0.38),
    };
    fill_color.setFill();
    for rect in rects {
        if rect.w < 1.0 || rect.h < 1.0 {
            continue;
        }
        let dst = xf.rect(rect.x, rect.y, rect.w, rect.h);
        let r = (3.5 * xf.scale).clamp(2.0, dst.size.height * 0.35);
        let path = NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(dst, r, r);
        path.fill();
    }
}

fn draw_highlight_shape(
    points: &[ImgPt],
    color: SwatchColor,
    stroke_width: f64,
    xf: &DrawTransform,
) {
    if points.is_empty() {
        return;
    }
    let path = NSBezierPath::bezierPath();
    let first = xf.pt(points[0].x, points[0].y);
    path.moveToPoint(first);
    if points.len() == 1 {
        path.lineToPoint(CGPoint::new(first.x + 0.5, first.y));
    } else {
        for pt in &points[1..] {
            path.lineToPoint(xf.pt(pt.x, pt.y));
        }
    }
    path.setLineCapStyle(NSLineCapStyle::Round);
    path.setLineJoinStyle(NSLineJoinStyle::Round);
    path.setLineWidth((stroke_width * xf.scale).max(4.0));
    color.ns_color(0.36).setStroke();
    path.stroke();
}

fn draw_text_pill(
    anchor: ImgPt,
    text: &str,
    color: SwatchColor,
    font_size: f64,
    unit: f64,
    xf: &DrawTransform,
) {
    if text.trim().is_empty() {
        return;
    }
    let font_pt = (font_size * xf.scale).max(8.0);
    let font = NSFont::systemFontOfSize_weight(font_pt, 0.28);
    let fg = match color {
        SwatchColor::Obsidian => NSColor::colorWithSRGBRed_green_blue_alpha(0.06, 0.07, 0.10, 1.0),
        _ => color.ns_color(1.0),
    };
    let attr = make_attributed_string(text, &font, &fg);
    let text_sz = attr.size();

    let pad_x = (10.0 * unit * xf.scale).max(5.0);
    let pad_y = (5.0 * unit * xf.scale).max(3.0);
    let pill_w_img = (text_sz.width + pad_x * 2.0) / xf.scale.max(1e-6);
    let pill_h_img = (text_sz.height + pad_y * 2.0) / xf.scale.max(1e-6);

    let pill_rect = xf.rect(
        anchor.x,
        anchor.y - pill_h_img * 0.5,
        pill_w_img,
        pill_h_img,
    );
    let cr = (7.0 * unit * xf.scale).clamp(4.0, pill_rect.size.height * 0.45);
    let bg_path = NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(pill_rect, cr, cr);

    NSGraphicsContext::saveGraphicsState_class();
    apply_annotation_drop_shadow(
        (7.0 * xf.scale).clamp(3.0, 14.0),
        (2.5 * xf.scale).clamp(1.0, 5.0),
        0.52,
    );
    if color == SwatchColor::Obsidian {
        NSColor::colorWithSRGBRed_green_blue_alpha(0.96, 0.97, 0.99, 0.92).setFill();
    } else {
        NSColor::colorWithSRGBRed_green_blue_alpha(0.055, 0.064, 0.092, 0.88).setFill();
    }
    bg_path.fill();
    NSGraphicsContext::restoreGraphicsState_class();

    if color == SwatchColor::Obsidian {
        NSColor::colorWithSRGBRed_green_blue_alpha(0.08, 0.10, 0.14, 0.32).setStroke();
    } else {
        color.ns_color(0.45).setStroke();
    }
    bg_path.setLineWidth((1.1 * xf.scale).max(0.8));
    bg_path.stroke();

    let text_rect = CGRect::new(
        CGPoint::new(
            pill_rect.origin.x + pad_x,
            pill_rect.origin.y + (pill_rect.size.height - text_sz.height) * 0.5,
        ),
        CGSize::new(text_sz.width + 2.0, text_sz.height + 1.0),
    );
    attr.drawInRect(text_rect);
}

fn draw_step_badge(
    center: ImgPt,
    number: u32,
    color: SwatchColor,
    radius: f64,
    xf: &DrawTransform,
) {
    let pt = xf.pt(center.x, center.y);
    let r = (radius * xf.scale).clamp(8.0, 48.0);
    let rect = CGRect::new(CGPoint::new(pt.x - r, pt.y - r), CGSize::new(r * 2.0, r * 2.0));

    let circle = NSBezierPath::bezierPathWithOvalInRect(rect);

    NSGraphicsContext::saveGraphicsState_class();
    apply_annotation_drop_shadow(
        (6.0 * xf.scale).clamp(3.0, 12.0),
        (2.2 * xf.scale).clamp(1.0, 4.5),
        0.54,
    );
    color.ns_color(1.0).setFill();
    circle.fill();
    NSGraphicsContext::restoreGraphicsState_class();

    NSColor::colorWithCalibratedWhite_alpha(1.0, 0.92).setStroke();
    circle.setLineWidth((1.5 * xf.scale).clamp(1.0, 2.5));
    circle.stroke();

    let label = number.to_string();
    let font_pt = (r * 1.15).clamp(9.0, 32.0);
    let font = NSFont::monospacedDigitSystemFontOfSize_weight(font_pt, 0.45);
    let fg = match color {
        SwatchColor::White | SwatchColor::AmberYellow => {
            NSColor::colorWithSRGBRed_green_blue_alpha(0.06, 0.07, 0.10, 1.0)
        }
        _ => NSColor::whiteColor(),
    };
    let attr = make_attributed_string(&label, &font, &fg);
    let tsz = attr.size();
    attr.drawInRect(CGRect::new(
        CGPoint::new(pt.x - tsz.width * 0.5, pt.y - tsz.height * 0.5),
        CGSize::new(tsz.width + 1.0, tsz.height + 1.0),
    ));
}

fn draw_edit_op(op: &EditOp, crop: PixelRect, xf: &DrawTransform) {
    let cx = crop.x as f64;
    let cy = crop.y as f64;
    match op {
        EditOp::Arrow {
            start,
            end,
            color,
            stroke_width,
        } => {
            draw_arrow_shape(
                ImgPt::new(start.x - cx, start.y - cy),
                ImgPt::new(end.x - cx, end.y - cy),
                *color,
                *stroke_width,
                xf,
            );
        }
        EditOp::Rect {
            rect,
            color,
            stroke_width,
            corner_radius,
        } => {
            draw_rect_shape(
                ImgRect {
                    x: rect.x - cx,
                    y: rect.y - cy,
                    w: rect.w,
                    h: rect.h,
                },
                *color,
                *stroke_width,
                *corner_radius,
                xf,
            );
        }
        EditOp::Highlight {
            points,
            color,
            stroke_width,
        } => {
            let shifted: Vec<ImgPt> = points
                .iter()
                .map(|p| ImgPt::new(p.x - cx, p.y - cy))
                .collect();
            draw_highlight_shape(&shifted, *color, *stroke_width, xf);
        }
        EditOp::HighlightBoxes { rects, color } => {
            let shifted: Vec<ImgRect> = rects
                .iter()
                .map(|r| ImgRect {
                    x: r.x - cx,
                    y: r.y - cy,
                    w: r.w,
                    h: r.h,
                })
                .collect();
            draw_highlight_boxes(&shifted, *color, xf);
        }
        EditOp::Spotlight { rect } => {
            draw_spotlight_shape(
                ImgRect {
                    x: rect.x - cx,
                    y: rect.y - cy,
                    w: rect.w,
                    h: rect.h,
                },
                xf,
            );
        }
        EditOp::Redact { rect, color } => {
            draw_redact_shape(
                ImgRect {
                    x: rect.x - cx,
                    y: rect.y - cy,
                    w: rect.w,
                    h: rect.h,
                },
                *color,
                xf,
            );
        }
        EditOp::Text {
            anchor,
            text,
            color,
            font_size,
            unit,
        } => {
            draw_text_pill(
                ImgPt::new(anchor.x - cx, anchor.y - cy),
                text,
                *color,
                *font_size,
                *unit,
                xf,
            );
        }
        EditOp::Step {
            center,
            number,
            color,
            radius,
        } => {
            draw_step_badge(
                ImgPt::new(center.x - cx, center.y - cy),
                *number,
                *color,
                *radius,
                xf,
            );
        }
        EditOp::Mosaic { .. } | EditOp::Crop { .. } => {}
    }
}

// ============================================================================
// Document State (Mutable Crop / Mosaic / Annotation Stack)
// ============================================================================

struct CanvasDocument {
    orig_rgba: Vec<u8>,
    orig_w: u32,
    orig_h: u32,
    dpi_scale: f64,

    ops: Vec<EditOp>,

    // Cached current cropped & mosaicked pixel buffer + NSImage for fast 60fps canvas redraws
    rendered_rgba: Vec<u8>,
    rendered_w: u32,
    rendered_h: u32,
    preview_image: Option<Retained<NSImage>>,
}

impl CanvasDocument {
    fn empty() -> Self {
        Self {
            orig_rgba: Vec::new(),
            orig_w: 0,
            orig_h: 0,
            dpi_scale: 1.0,
            ops: Vec::new(),
            rendered_rgba: Vec::new(),
            rendered_w: 0,
            rendered_h: 0,
            preview_image: None,
        }
    }

    fn clear_memory(&mut self) {
        self.orig_rgba = Vec::new();
        self.orig_w = 0;
        self.orig_h = 0;
        self.dpi_scale = 1.0;
        self.ops = Vec::new();
        self.rendered_rgba = Vec::new();
        self.rendered_w = 0;
        self.rendered_h = 0;
        self.preview_image = None;
    }

    fn load(&mut self, decoded: DecodedImage) {
        self.orig_rgba = decoded.rgba;
        self.orig_w = decoded.width;
        self.orig_h = decoded.height;
        self.dpi_scale = decoded.dpi_scale;
        self.ops.clear();
        self.rebuild_raster_cache();
    }

    fn has_image(&self) -> bool {
        self.orig_w > 0 && self.orig_h > 0 && !self.orig_rgba.is_empty()
    }

    fn visual_unit(&self) -> f64 {
        self.dpi_scale.clamp(1.0, 3.0)
    }

    fn current_crop(&self) -> PixelRect {
        for op in self.ops.iter().rev() {
            if let EditOp::Crop { rect } = op {
                return *rect;
            }
        }
        PixelRect {
            x: 0,
            y: 0,
            w: self.orig_w,
            h: self.orig_h,
        }
    }

    fn rebuild_raster_cache(&mut self) {
        if !self.has_image() {
            self.rendered_rgba.clear();
            self.rendered_w = 0;
            self.rendered_h = 0;
            self.preview_image = None;
            return;
        }
        let crop = self.current_crop();
        let mut buf = crop_rgba_buffer(&self.orig_rgba, self.orig_w, self.orig_h, crop);
        let cw = crop.w;
        let ch = crop.h;

        for op in &self.ops {
            match op {
                EditOp::Mosaic { rect, block_size } => {
                    let local = ImgRect {
                        x: rect.x - crop.x as f64,
                        y: rect.y - crop.y as f64,
                        w: rect.w,
                        h: rect.h,
                    };
                    if let Some(clamped) = clamp_crop_rect(local, cw, ch, 1) {
                        pixelate_rgba_region(&mut buf, cw, ch, clamped, *block_size);
                    }
                }
                EditOp::Redact { rect, color } => {
                    let local = ImgRect {
                        x: rect.x - crop.x as f64,
                        y: rect.y - crop.y as f64,
                        w: rect.w,
                        h: rect.h,
                    };
                    if let Some(clamped) = clamp_crop_rect(local, cw, ch, 1) {
                        redact_rgba_region(&mut buf, cw, ch, clamped, color.rgba_u8());
                    }
                }
                _ => {}
            }
        }

        let scale = self.dpi_scale.clamp(1.0, 4.0);
        let pt_sz = CGSize::new(cw as f64 / scale, ch as f64 / scale);
        self.preview_image = rgba_to_bitmap_rep(&buf, cw, ch, pt_sz).map(|rep| bitmap_rep_to_image(&rep));
        self.rendered_rgba = buf;
        self.rendered_w = cw;
        self.rendered_h = ch;
    }

    fn bake_bitmap_rep(&self) -> Option<Retained<NSBitmapImageRep>> {
        if !self.has_image() || self.rendered_w == 0 || self.rendered_h == 0 {
            return None;
        }
        let w = self.rendered_w;
        let h = self.rendered_h;
        let crop = self.current_crop();

        // Point size = (w, h) while drawing so 1 drawing unit == 1 native pixel.
        let rep = rgba_to_bitmap_rep(&self.rendered_rgba, w, h, CGSize::new(w as f64, h as f64))?;
        let ctx = NSGraphicsContext::graphicsContextWithBitmapImageRep(&rep)?;

        NSGraphicsContext::saveGraphicsState_class();
        NSGraphicsContext::setCurrentContext(Some(&ctx));
        ctx.setShouldAntialias(true);
        ctx.setImageInterpolation(NSImageInterpolation::High);

        NSBezierPath::bezierPathWithRect(CGRect::new(
            CGPoint::new(0.0, 0.0),
            CGSize::new(w as f64, h as f64),
        ))
        .addClip();

        let xf = DrawTransform {
            ox: 0.0,
            oy: 0.0,
            scale: 1.0,
            img_w: w as f64,
            img_h: h as f64,
            flipped: false,
        };
        for op in &self.ops {
            draw_edit_op(op, crop, &xf);
        }

        ctx.flushGraphics();
        NSGraphicsContext::restoreGraphicsState_class();

        // Restore Retina logical point size so PNG/TIFF carry accurate DPI metadata.
        let scale = self.dpi_scale.clamp(1.0, 4.0);
        rep.setSize(CGSize::new(w as f64 / scale, h as f64 / scale));
        Some(rep)
    }

    fn bake_bitmap_rep_scaled(&self, downscale_1x: bool) -> Option<Retained<NSBitmapImageRep>> {
        let full = self.bake_bitmap_rep()?;
        if !downscale_1x {
            return Some(full);
        }
        let scale = self.dpi_scale.clamp(1.0, 4.0);
        let factor = if scale >= 1.25 { scale } else { 2.0 };
        let dst_w = ((full.pixelsWide() as f64 / factor).round() as u32).max(1);
        let dst_h = ((full.pixelsHigh() as f64 / factor).round() as u32).max(1);
        if dst_w >= full.pixelsWide() as u32 || dst_h >= full.pixelsHigh() as u32 {
            return Some(full);
        }
        let row_bytes = (dst_w as usize).checked_mul(4)?;
        let out_rep = unsafe {
            NSBitmapImageRep::initWithBitmapDataPlanes_pixelsWide_pixelsHigh_bitsPerSample_samplesPerPixel_hasAlpha_isPlanar_colorSpaceName_bytesPerRow_bitsPerPixel(
                AnyThread::alloc(),
                std::ptr::null_mut(),
                dst_w as isize,
                dst_h as isize,
                8,
                4,
                true,
                false,
                NSCalibratedRGBColorSpace,
                row_bytes as isize,
                32,
            )
        }?;
        out_rep.setSize(CGSize::new(dst_w as f64, dst_h as f64));
        let ctx = NSGraphicsContext::graphicsContextWithBitmapImageRep(&out_rep)?;
        NSGraphicsContext::saveGraphicsState_class();
        NSGraphicsContext::setCurrentContext(Some(&ctx));
        ctx.setShouldAntialias(true);
        ctx.setImageInterpolation(NSImageInterpolation::High);
        let _ = full.drawInRect(CGRect::new(
            CGPoint::new(0.0, 0.0),
            CGSize::new(dst_w as f64, dst_h as f64),
        ));
        ctx.flushGraphics();
        NSGraphicsContext::restoreGraphicsState_class();
        Some(out_rep)
    }

    fn bake_png_bytes_scaled(&self, downscale_1x: bool) -> Option<Vec<u8>> {
        let rep = self.bake_bitmap_rep_scaled(downscale_1x)?;
        let props = NSDictionary::new();
        let data = unsafe {
            rep.representationUsingType_properties(NSBitmapImageFileType::PNG, &props)
        }?;
        let bytes = data.to_vec();
        if bytes.is_empty() {
            None
        } else {
            Some(bytes)
        }
    }

    fn output_dimensions(&self, downscale_1x: bool) -> (u32, u32) {
        if !downscale_1x {
            return (self.rendered_w, self.rendered_h);
        }
        let scale = self.dpi_scale.clamp(1.0, 4.0);
        let factor = if scale >= 1.25 { scale } else { 2.0 };
        (
            ((self.rendered_w as f64 / factor).round() as u32).max(1),
            ((self.rendered_h as f64 / factor).round() as u32).max(1),
        )
    }
}

fn write_bitmap_to_pasteboard(rep: &NSBitmapImageRep) -> bool {
    let props = NSDictionary::new();
    let Some(png_data) = (unsafe {
        rep.representationUsingType_properties(NSBitmapImageFileType::PNG, &props)
    }) else {
        return false;
    };
    let tiff_data = rep.TIFFRepresentation();

    let pb = NSPasteboard::generalPasteboard();
    pb.clearContents();

    let item = NSPasteboardItem::new();
    let _ = item.setData_forType(&png_data, unsafe { NSPasteboardTypePNG });
    if let Some(ref tiff) = tiff_data {
        let _ = item.setData_forType(tiff, unsafe { NSPasteboardTypeTIFF });
    }
    let marker = NSString::from_str(crate::clipboard::INTERNAL_PASTEBOARD_MARKER);
    let _ = item.setData_forType(&NSData::new(), &marker);
    let obj_ref: &ProtocolObject<dyn NSPasteboardWriting> = ProtocolObject::from_ref(&*item);
    let arr = NSArray::from_slice(&[obj_ref]);
    if pb.writeObjects(&arr) {
        return true;
    }

    // Fallback if writeObjects fails on any OS edge case
    let mut ok = pb.setData_forType(Some(&png_data), unsafe { NSPasteboardTypePNG });
    if let Some(ref tiff) = tiff_data {
        ok = pb.setData_forType(Some(tiff), unsafe { NSPasteboardTypeTIFF }) || ok;
    }
    if ok {
        crate::clipboard::mark_pasteboard_internal(&pb);
    }
    ok
}

// ============================================================================
// Custom Hover Pill Button & Color Swatch Button
// ============================================================================

struct ShotPillIvars {
    hovered: Cell<bool>,
    selected: Cell<bool>,
    primary: Cell<bool>,
    danger: Cell<bool>,
    success: Cell<bool>,
    tag_id: Cell<usize>,
}

define_class!(
    #[unsafe(super(NSButton))]
    #[thread_kind = MainThreadOnly]
    #[ivars = ShotPillIvars]
    struct ShotPillButton;

    unsafe impl NSObjectProtocol for ShotPillButton {}

    impl ShotPillButton {
        #[unsafe(method(acceptsFirstMouse:))]
        fn accepts_first_mouse(&self, _ev: Option<&NSEvent>) -> bool {
            true
        }

        #[unsafe(method(mouseEntered:))]
        fn mouse_entered(&self, _ev: &NSEvent) {
            self.ivars().hovered.set(true);
            self.refresh_style();
        }

        #[unsafe(method(mouseExited:))]
        fn mouse_exited(&self, _ev: &NSEvent) {
            self.ivars().hovered.set(false);
            self.refresh_style();
        }
    }
);

impl ShotPillButton {
    fn new(
        mtm: MainThreadMarker,
        frame: CGRect,
        title: &str,
        tooltip: &str,
        tag_id: usize,
        primary: bool,
        target: &NSObject,
        action: Sel,
    ) -> Retained<Self> {
        let this = mtm.alloc::<Self>().set_ivars(ShotPillIvars {
            hovered: Cell::new(false),
            selected: Cell::new(false),
            primary: Cell::new(primary),
            danger: Cell::new(false),
            success: Cell::new(false),
            tag_id: Cell::new(tag_id),
        });
        let btn: Retained<Self> = unsafe { msg_send![super(this), initWithFrame: frame] };
        btn.setBordered(false);
        btn.setWantsLayer(true);
        btn.setFocusRingType(NSFocusRingType::None);
        btn.setToolTip(Some(&NSString::from_str(tooltip)));
        if let Some(l) = btn.layer() {
            l.setCornerRadius(8.0);
            l.setMasksToBounds(true);
        }
        let font = if primary {
            NSFont::systemFontOfSize_weight(11.5, 0.32)
        } else {
            NSFont::systemFontOfSize_weight(11.5, 0.20)
        };
        let fg = if primary {
            NSColor::whiteColor()
        } else {
            NSColor::colorWithCalibratedWhite_alpha(0.95, 0.90)
        };
        btn.setAttributedTitle(&make_attributed_string(title, &font, &fg));
        unsafe {
            btn.setTarget(Some(target));
            btn.setAction(Some(action));
        }

        let opts = NSTrackingAreaOptions::MouseEnteredAndExited
            | NSTrackingAreaOptions::ActiveAlways
            | NSTrackingAreaOptions::InVisibleRect;
        let area = unsafe {
            NSTrackingArea::initWithRect_options_owner_userInfo(
                mtm.alloc(),
                btn.bounds(),
                opts,
                Some(&btn),
                None,
            )
        };
        btn.addTrackingArea(&area);
        btn.refresh_style();
        btn
    }

    fn new_icon(
        mtm: MainThreadMarker,
        frame: CGRect,
        symbol: &str,
        tooltip: &str,
        tag_id: usize,
        tint: Option<Retained<NSColor>>,
        target: &NSObject,
        action: Sel,
    ) -> Retained<Self> {
        let btn = Self::new(mtm, frame, "", tooltip, tag_id, false, target, action);
        if let Some(img) = NSImage::imageWithSystemSymbolName_accessibilityDescription(
            &NSString::from_str(symbol),
            None,
        ) {
            img.setTemplate(true);
            btn.setImage(Some(&img));
        }
        let c = tint.unwrap_or_else(|| NSColor::colorWithCalibratedWhite_alpha(0.95, 0.88));
        btn.setContentTintColor(Some(&c));
        btn
    }

    fn new_icon_title(
        mtm: MainThreadMarker,
        frame: CGRect,
        symbol: &str,
        title: &str,
        tooltip: &str,
        tag_id: usize,
        tint: Option<Retained<NSColor>>,
        target: &NSObject,
        action: Sel,
    ) -> Retained<Self> {
        let btn = Self::new(mtm, frame, title, tooltip, tag_id, false, target, action);
        if let Some(img) = NSImage::imageWithSystemSymbolName_accessibilityDescription(
            &NSString::from_str(symbol),
            None,
        ) {
            img.setTemplate(true);
            btn.setImage(Some(&img));
            btn.setImagePosition(NSCellImagePosition::ImageLeading);
            btn.setImageHugsTitle(true);
        }
        let c = tint.unwrap_or_else(|| NSColor::colorWithCalibratedWhite_alpha(0.95, 0.90));
        btn.setContentTintColor(Some(&c));
        btn
    }

    fn tag_id(&self) -> usize {
        self.ivars().tag_id.get()
    }

    fn set_selected(&self, sel: bool) {
        self.ivars().selected.set(sel);
        self.refresh_style();
    }

    fn set_danger(&self, danger: bool) {
        self.ivars().danger.set(danger);
        self.refresh_style();
    }

    fn set_success(&self, success: bool) {
        self.ivars().success.set(success);
        self.refresh_style();
    }

    fn set_symbol(&self, symbol: &str) {
        if let Some(img) = NSImage::imageWithSystemSymbolName_accessibilityDescription(
            &NSString::from_str(symbol),
            None,
        ) {
            img.setTemplate(true);
            self.setImage(Some(&img));
        }
    }

    fn set_label_text(&self, title: &str) {
        let font = NSFont::systemFontOfSize_weight(11.5, 0.25);
        let fg = if self.ivars().success.get() {
            NSColor::colorWithSRGBRed_green_blue_alpha(0.42, 0.96, 0.72, 0.98)
        } else {
            NSColor::colorWithCalibratedWhite_alpha(0.95, 0.90)
        };
        self.setAttributedTitle(&make_attributed_string(title, &font, &fg));
    }

    fn refresh_style(&self) {
        let Some(l) = self.layer() else { return };
        CATransaction::begin();
        CATransaction::setDisableActions(true);
        if self.ivars().danger.get() {
            let alpha = if self.ivars().hovered.get() { 0.34 } else { 0.14 };
            let bg = NSColor::colorWithSRGBRed_green_blue_alpha(0.95, 0.28, 0.30, alpha).CGColor();
            let bd = NSColor::colorWithSRGBRed_green_blue_alpha(1.0, 0.44, 0.44, 0.35).CGColor();
            l.setBackgroundColor(Some(&bg));
            l.setBorderWidth(0.75);
            l.setBorderColor(Some(&bd));
        } else if self.ivars().success.get() {
            let alpha = if self.ivars().selected.get() {
                0.30
            } else if self.ivars().hovered.get() {
                0.24
            } else {
                0.16
            };
            let bg = NSColor::colorWithSRGBRed_green_blue_alpha(0.18, 0.82, 0.56, alpha).CGColor();
            let bd_a = if self.ivars().selected.get() { 0.78 } else { 0.52 };
            let bd = NSColor::colorWithSRGBRed_green_blue_alpha(0.36, 0.95, 0.70, bd_a).CGColor();
            l.setBackgroundColor(Some(&bg));
            l.setBorderWidth(if self.ivars().selected.get() { 1.1 } else { 0.85 });
            l.setBorderColor(Some(&bd));
        } else if self.ivars().primary.get() {
            let bg = if self.ivars().hovered.get() {
                NSColor::colorWithSRGBRed_green_blue_alpha(0.20, 0.76, 0.86, 1.0).CGColor()
            } else {
                NSColor::colorWithSRGBRed_green_blue_alpha(0.14, 0.65, 0.76, 0.95).CGColor()
            };
            let bd = NSColor::colorWithSRGBRed_green_blue_alpha(0.45, 0.94, 0.98, 0.45).CGColor();
            l.setBackgroundColor(Some(&bg));
            l.setBorderWidth(0.9);
            l.setBorderColor(Some(&bd));
        } else if self.ivars().selected.get() {
            let bg = NSColor::colorWithSRGBRed_green_blue_alpha(0.24, 0.80, 0.86, 0.24).CGColor();
            let bd = NSColor::colorWithSRGBRed_green_blue_alpha(0.38, 0.92, 0.96, 0.56).CGColor();
            l.setBackgroundColor(Some(&bg));
            l.setBorderWidth(0.9);
            l.setBorderColor(Some(&bd));
        } else if self.ivars().hovered.get() {
            let bg = NSColor::colorWithCalibratedWhite_alpha(1.0, 0.12).CGColor();
            let bd = NSColor::colorWithCalibratedWhite_alpha(1.0, 0.14).CGColor();
            l.setBackgroundColor(Some(&bg));
            l.setBorderWidth(0.7);
            l.setBorderColor(Some(&bd));
        } else {
            let bg = NSColor::colorWithCalibratedWhite_alpha(1.0, 0.045).CGColor();
            let bd = NSColor::colorWithCalibratedWhite_alpha(1.0, 0.08).CGColor();
            l.setBackgroundColor(Some(&bg));
            l.setBorderWidth(0.6);
            l.setBorderColor(Some(&bd));
        }
        CATransaction::commit();
    }
}

struct ShotSwatchIvars {
    color: SwatchColor,
    selected: Cell<bool>,
    hovered: Cell<bool>,
    target: RefCell<Option<Weak<NSObject>>>,
    action: Cell<Option<Sel>>,
}

define_class!(
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[ivars = ShotSwatchIvars]
    struct ShotSwatchButton;

    unsafe impl NSObjectProtocol for ShotSwatchButton {}

    impl ShotSwatchButton {
        #[unsafe(method(acceptsFirstMouse:))]
        fn accepts_first_mouse(&self, _ev: Option<&NSEvent>) -> bool {
            true
        }

        #[unsafe(method(mouseEntered:))]
        fn mouse_entered(&self, _ev: &NSEvent) {
            self.ivars().hovered.set(true);
            self.setNeedsDisplay(true);
        }

        #[unsafe(method(mouseExited:))]
        fn mouse_exited(&self, _ev: &NSEvent) {
            self.ivars().hovered.set(false);
            self.setNeedsDisplay(true);
        }

        #[unsafe(method(mouseDown:))]
        fn mouse_down(&self, _ev: &NSEvent) {
            let target = self
                .ivars()
                .target
                .borrow()
                .as_ref()
                .and_then(|w| w.load());
            if let (Some(t), Some(a)) = (target, self.ivars().action.get()) {
                unsafe {
                    let _: () = msg_send![&*t, performSelector: a, withObject: self];
                }
            }
        }

        #[unsafe(method(drawRect:))]
        fn draw_rect(&self, _dirty: CGRect) {
            let b = self.bounds();
            let cx = b.size.width * 0.5;
            let cy = b.size.height * 0.5;

            if self.ivars().selected.get() {
                let ring = NSBezierPath::bezierPathWithOvalInRect(CGRect::new(
                    CGPoint::new(cx - 9.0, cy - 9.0),
                    CGSize::new(18.0, 18.0),
                ));
                NSColor::colorWithCalibratedWhite_alpha(1.0, 0.92).setStroke();
                ring.setLineWidth(1.6);
                ring.stroke();
            } else if self.ivars().hovered.get() {
                let ring = NSBezierPath::bezierPathWithOvalInRect(CGRect::new(
                    CGPoint::new(cx - 9.0, cy - 9.0),
                    CGSize::new(18.0, 18.0),
                ));
                NSColor::colorWithCalibratedWhite_alpha(1.0, 0.36).setStroke();
                ring.setLineWidth(1.2);
                ring.stroke();
            }

            let dot = NSBezierPath::bezierPathWithOvalInRect(CGRect::new(
                CGPoint::new(cx - 6.0, cy - 6.0),
                CGSize::new(12.0, 12.0),
            ));
            self.ivars().color.ns_color(1.0).setFill();
            dot.fill();
            NSColor::colorWithCalibratedWhite_alpha(1.0, 0.28).setStroke();
            dot.setLineWidth(0.8);
            dot.stroke();
        }
    }
);

impl ShotSwatchButton {
    fn new(
        mtm: MainThreadMarker,
        frame: CGRect,
        color: SwatchColor,
        selected: bool,
        target: &NSObject,
        action: Sel,
    ) -> Retained<Self> {
        let this = mtm.alloc::<Self>().set_ivars(ShotSwatchIvars {
            color,
            selected: Cell::new(selected),
            hovered: Cell::new(false),
            target: RefCell::new(Some(Weak::new(target))),
            action: Cell::new(Some(action)),
        });
        let v: Retained<Self> = unsafe { msg_send![super(this), initWithFrame: frame] };
        v.setToolTip(Some(&NSString::from_str(color.name())));
        let opts = NSTrackingAreaOptions::MouseEnteredAndExited
            | NSTrackingAreaOptions::ActiveAlways
            | NSTrackingAreaOptions::InVisibleRect;
        let area = unsafe {
            NSTrackingArea::initWithRect_options_owner_userInfo(
                mtm.alloc(),
                v.bounds(),
                opts,
                Some(&v),
                None,
            )
        };
        v.addTrackingArea(&area);
        v
    }

    fn color(&self) -> SwatchColor {
        self.ivars().color
    }

    fn set_selected(&self, sel: bool) {
        self.ivars().selected.set(sel);
        self.setNeedsDisplay(true);
    }
}

// ============================================================================
// Interactive Retina Annotation Canvas (`ScreenshotCanvasView`)
// ============================================================================

const CANVAS_PADDING: f64 = 18.0;

struct CanvasIvars {
    doc: RefCell<CanvasDocument>,
    tool: Cell<ToolKind>,
    swatch: Cell<SwatchColor>,
    stroke_size: Cell<StrokeSize>,
    drag: RefCell<Option<ActiveDrag>>,

    ocr_layout: RefCell<Option<OcrLayout>>,
    ocr_selection: Cell<Option<OcrSelection>>,
    ocr_bar: RefCell<Option<Retained<NSView>>>,

    inline_text_box: RefCell<Option<Retained<NSView>>>,
    inline_text: RefCell<Option<Retained<NSTextField>>>,
    text_active: Cell<bool>,
    text_anchor_img: Cell<ImgPt>,

    on_changed_target: RefCell<Option<Weak<NSObject>>>,
    on_changed_sel: Cell<Option<Sel>>,
}

define_class!(
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[ivars = CanvasIvars]
    struct ScreenshotCanvasView;

    unsafe impl NSObjectProtocol for ScreenshotCanvasView {}

    impl ScreenshotCanvasView {
        #[unsafe(method(isFlipped))]
        fn is_flipped(&self) -> bool {
            true
        }

        #[unsafe(method(acceptsFirstResponder))]
        fn accepts_first_responder(&self) -> bool {
            true
        }

        #[unsafe(method(acceptsFirstMouse:))]
        fn accepts_first_mouse(&self, _ev: Option<&NSEvent>) -> bool {
            true
        }

        #[unsafe(method(onInlineTextChanged:))]
        fn on_inline_text_changed(&self, _notif: Option<&NSNotification>) {
            self.resize_inline_text_to_fit();
        }

        #[unsafe(method(mouseDown:))]
        fn mouse_down(&self, ev: &NSEvent) {
            if !self.ivars().doc.borrow().has_image() {
                return;
            }
            let view_pt = self.convertPoint_fromView(ev.locationInWindow(), None);
            let img_rect = self.image_draw_rect();
            if img_rect.size.width <= 0.0 || img_rect.size.height <= 0.0 {
                return;
            }

            // If user clicked outside the active inline text field, commit current text first.
            if self.ivars().text_active.get() {
                let _ = self.commit_inline_text();
            }

            let inside_img = view_pt.x >= img_rect.origin.x
                && view_pt.x <= img_rect.origin.x + img_rect.size.width
                && view_pt.y >= img_rect.origin.y
                && view_pt.y <= img_rect.origin.y + img_rect.size.height;
            if !inside_img {
                return;
            }

            let (w, h) = {
                let doc = self.ivars().doc.borrow();
                (doc.rendered_w as f64, doc.rendered_h as f64)
            };
            let img_pt = view_to_image_pt(view_pt, img_rect, w, h);

            match self.ivars().tool.get() {
                ToolKind::Text => {
                    self.begin_inline_text(view_pt, img_pt);
                }
                ToolKind::Step => {
                    self.commit_step_badge(img_pt);
                }
                ToolKind::Arrow => {
                    *self.ivars().drag.borrow_mut() = Some(ActiveDrag::Arrow {
                        start: img_pt,
                        end: img_pt,
                    });
                    self.setNeedsDisplay(true);
                }
                ToolKind::Rect => {
                    *self.ivars().drag.borrow_mut() = Some(ActiveDrag::Rect {
                        start: img_pt,
                        end: img_pt,
                    });
                    self.setNeedsDisplay(true);
                }
                ToolKind::Highlight => {
                    *self.ivars().drag.borrow_mut() = Some(ActiveDrag::Highlight {
                        points: vec![img_pt],
                    });
                    self.setNeedsDisplay(true);
                }
                ToolKind::Spotlight => {
                    *self.ivars().drag.borrow_mut() = Some(ActiveDrag::Spotlight {
                        start: img_pt,
                        end: img_pt,
                    });
                    self.setNeedsDisplay(true);
                }
                ToolKind::Mosaic => {
                    *self.ivars().drag.borrow_mut() = Some(ActiveDrag::Mosaic {
                        start: img_pt,
                        end: img_pt,
                    });
                    self.setNeedsDisplay(true);
                }
                ToolKind::Redact => {
                    *self.ivars().drag.borrow_mut() = Some(ActiveDrag::Redact {
                        start: img_pt,
                        end: img_pt,
                    });
                    self.setNeedsDisplay(true);
                }
                ToolKind::Crop => {
                    *self.ivars().drag.borrow_mut() = Some(ActiveDrag::Crop {
                        start: img_pt,
                        end: img_pt,
                    });
                    self.setNeedsDisplay(true);
                }
                ToolKind::OcrSelect => {
                    let crop = self.ivars().doc.borrow().current_crop();
                    let abs_pt = ImgPt::new(img_pt.x + crop.x as f64, img_pt.y + crop.y as f64);
                    let hit = self
                        .ivars()
                        .ocr_layout
                        .borrow()
                        .as_ref()
                        .and_then(|lay| lay.hit_test_token(abs_pt, false));
                    if let Some((li, ti)) = hit {
                        if ev.clickCount() >= 2 {
                            let line_sel = self
                                .ivars()
                                .ocr_layout
                                .borrow()
                                .as_ref()
                                .and_then(|lay| lay.select_line(li));
                            self.ivars().ocr_selection.set(line_sel);
                            *self.ivars().drag.borrow_mut() = None;
                        } else {
                            self.ivars().ocr_selection.set(Some(OcrSelection {
                                start: (li, ti),
                                end: (li, ti),
                            }));
                            *self.ivars().drag.borrow_mut() =
                                Some(ActiveDrag::OcrSelect { anchor: (li, ti) });
                        }
                    } else {
                        self.ivars().ocr_selection.set(None);
                        *self.ivars().drag.borrow_mut() = None;
                    }
                    self.position_ocr_floating_bar();
                    self.setNeedsDisplay(true);
                    self.notify_changed();
                }
            }
        }

        #[unsafe(method(mouseDragged:))]
        fn mouse_dragged(&self, ev: &NSEvent) {
            if self.ivars().drag.borrow().is_none() {
                return;
            }
            let view_pt = self.convertPoint_fromView(ev.locationInWindow(), None);
            let img_rect = self.image_draw_rect();
            let (w, h, crop) = {
                let doc = self.ivars().doc.borrow();
                (doc.rendered_w as f64, doc.rendered_h as f64, doc.current_crop())
            };
            let img_pt = view_to_image_pt(view_pt, img_rect, w, h);

            let mut ocr_sel_updated = false;
            if let Some(drag) = self.ivars().drag.borrow_mut().as_mut() {
                match drag {
                    ActiveDrag::Arrow { end, .. }
                    | ActiveDrag::Rect { end, .. }
                    | ActiveDrag::Spotlight { end, .. }
                    | ActiveDrag::Mosaic { end, .. }
                    | ActiveDrag::Redact { end, .. }
                    | ActiveDrag::Crop { end, .. } => {
                        *end = img_pt;
                    }
                    ActiveDrag::Highlight { points } => {
                        let should_push = points
                            .last()
                            .map(|last| (img_pt.x - last.x).hypot(img_pt.y - last.y) >= 2.5)
                            .unwrap_or(true);
                        if should_push {
                            points.push(img_pt);
                        }
                    }
                    ActiveDrag::OcrSelect { anchor } => {
                        let abs_pt = ImgPt::new(img_pt.x + crop.x as f64, img_pt.y + crop.y as f64);
                        if let Some(hit) = self
                            .ivars()
                            .ocr_layout
                            .borrow()
                            .as_ref()
                            .and_then(|lay| lay.hit_test_token(abs_pt, true))
                        {
                            self.ivars().ocr_selection.set(Some(OcrSelection {
                                start: *anchor,
                                end: hit,
                            }));
                            ocr_sel_updated = true;
                        }
                    }
                }
            }
            if ocr_sel_updated {
                self.position_ocr_floating_bar();
                self.notify_changed();
            }
            self.setNeedsDisplay(true);
        }

        #[unsafe(method(mouseUp:))]
        fn mouse_up(&self, _ev: &NSEvent) {
            let Some(drag) = self.ivars().drag.borrow_mut().take() else {
                return;
            };
            if matches!(drag, ActiveDrag::OcrSelect { .. }) {
                self.position_ocr_floating_bar();
                self.setNeedsDisplay(true);
                self.notify_changed();
                return;
            }
            self.commit_drag(drag);
        }

        #[unsafe(method(drawRect:))]
        fn draw_rect(&self, _dirty: CGRect) {
            let bounds = self.bounds();
            // Deep charcoal canvas backdrop (#12141a)
            NSColor::colorWithSRGBRed_green_blue_alpha(0.071, 0.078, 0.102, 1.0).setFill();
            NSBezierPath::fillRect(bounds);

            let doc = self.ivars().doc.borrow();
            if !doc.has_image() || doc.rendered_w == 0 || doc.rendered_h == 0 {
                return;
            }

            let img_w = doc.rendered_w as f64;
            let img_h = doc.rendered_h as f64;
            let img_rect = compute_aspect_fit_rect(
                bounds.size.width,
                bounds.size.height,
                img_w,
                img_h,
                CANVAS_PADDING,
            );
            if img_rect.size.width <= 0.0 || img_rect.size.height <= 0.0 {
                return;
            }

            // Soft recessed outer shadow plate behind screenshot
            let plate = CGRect::new(
                CGPoint::new(img_rect.origin.x - 1.0, img_rect.origin.y - 1.0),
                CGSize::new(img_rect.size.width + 2.0, img_rect.size.height + 2.0),
            );
            NSColor::colorWithSRGBRed_green_blue_alpha(0.0, 0.0, 0.0, 0.42).setFill();
            NSBezierPath::fillRect(plate);

            // Draw current (cropped + mosaicked) image cleanly respecting flipped view
            if let Some(ref img) = doc.preview_image {
                if let Some(ctx) = NSGraphicsContext::currentContext() {
                    ctx.setImageInterpolation(NSImageInterpolation::High);
                }
                unsafe {
                    img.drawInRect_fromRect_operation_fraction_respectFlipped_hints(
                        img_rect,
                        CGRect::ZERO,
                        NSCompositingOperation::SourceOver,
                        1.0,
                        true,
                        None,
                    );
                }
            }

            let scale = img_rect.size.width / img_w;
            let xf = DrawTransform {
                ox: img_rect.origin.x,
                oy: img_rect.origin.y,
                scale,
                img_w,
                img_h,
                flipped: true,
            };
            let crop = doc.current_crop();
            let unit = doc.visual_unit();

            // Clip vector/text/live previews to image bounds
            NSGraphicsContext::saveGraphicsState_class();
            NSBezierPath::bezierPathWithRect(img_rect).addClip();

            // Draw committed vector & text annotations
            for op in &doc.ops {
                draw_edit_op(op, crop, &xf);
            }

            // Draw OCR recognized-text subtle overlay & live text selection
            let cur_tool = self.ivars().tool.get();
            if let Some(lay) = self.ivars().ocr_layout.borrow().as_ref() {
                let cx = crop.x as f64;
                let cy = crop.y as f64;
                if cur_tool == ToolKind::OcrSelect || cur_tool == ToolKind::Highlight {
                    let fill_a = if cur_tool == ToolKind::OcrSelect { 0.05 } else { 0.025 };
                    let stroke_a = if cur_tool == ToolKind::OcrSelect { 0.28 } else { 0.16 };
                    let fill_c = NSColor::colorWithSRGBRed_green_blue_alpha(0.32, 0.90, 0.96, fill_a);
                    let stroke_c =
                        NSColor::colorWithSRGBRed_green_blue_alpha(0.36, 0.92, 0.96, stroke_a);
                    for line in &lay.lines {
                        let dst = xf.rect(
                            line.rect.x - cx,
                            line.rect.y - cy,
                            line.rect.w,
                            line.rect.h,
                        );
                        if dst.size.width < 2.0 || dst.size.height < 2.0 {
                            continue;
                        }
                        let p = NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(dst, 2.5, 2.5);
                        fill_c.setFill();
                        p.fill();
                        stroke_c.setStroke();
                        p.setLineWidth(0.75);
                        p.stroke();
                    }
                }
                if let Some(sel) = self.ivars().ocr_selection.get() {
                    let sel_rects = lay.selected_line_rects(sel);
                    NSColor::colorWithSRGBRed_green_blue_alpha(0.24, 0.66, 1.0, 0.34).setFill();
                    NSColor::colorWithSRGBRed_green_blue_alpha(0.42, 0.80, 1.0, 0.72).setStroke();
                    for r in sel_rects {
                        let dst = xf.rect(r.x - cx, r.y - cy, r.w, r.h);
                        let p = NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(dst, 3.0, 3.0);
                        p.fill();
                        p.setLineWidth(1.0);
                        p.stroke();
                    }
                }
            }

            // Draw live drag preview
            let swatch = self.ivars().swatch.get();
            let mult = self.ivars().stroke_size.get().multiplier();
            if let Some(drag) = self.ivars().drag.borrow().as_ref() {
                match drag {
                    ActiveDrag::Arrow { start, end } => {
                        draw_arrow_shape(*start, *end, swatch, 4.0 * unit * mult, &xf);
                    }
                    ActiveDrag::Rect { start, end } => {
                        let r = normalize_img_rect(*start, *end);
                        draw_rect_shape(r, swatch, 3.5 * unit * mult, 6.0 * unit, &xf);
                    }
                    ActiveDrag::Highlight { points } => {
                        let snapped = self
                            .ivars()
                            .ocr_layout
                            .borrow()
                            .as_ref()
                            .map(|lay| lay.intersecting_highlight_rects(points, crop))
                            .unwrap_or_default();
                        if !snapped.is_empty() {
                            let cx = crop.x as f64;
                            let cy = crop.y as f64;
                            let shifted: Vec<ImgRect> = snapped
                                .into_iter()
                                .map(|r| ImgRect {
                                    x: r.x - cx,
                                    y: r.y - cy,
                                    w: r.w,
                                    h: r.h,
                                })
                                .collect();
                            draw_highlight_boxes(
                                &shifted,
                                resolve_fluorescent_swatch(swatch),
                                &xf,
                            );
                        } else {
                            draw_highlight_shape(points, swatch, 22.0 * unit * mult, &xf);
                        }
                    }
                    ActiveDrag::Spotlight { start, end } => {
                        let r = normalize_img_rect(*start, *end);
                        draw_spotlight_shape(r, &xf);
                    }
                    ActiveDrag::Mosaic { start, end } => {
                        self.draw_live_mosaic_preview(&doc, *start, *end, &xf);
                    }
                    ActiveDrag::Redact { start, end } => {
                        self.draw_live_redact_preview(*start, *end, swatch, &xf);
                    }
                    ActiveDrag::Crop { start, end } => {
                        self.draw_live_crop_overlay(&doc, img_rect, *start, *end, &xf);
                    }
                    ActiveDrag::OcrSelect { .. } => {}
                }
            }

            NSGraphicsContext::restoreGraphicsState_class();

            // Crisp 1pt hairline border around the screenshot canvas
            let border = NSBezierPath::bezierPathWithRect(CGRect::new(
                CGPoint::new(img_rect.origin.x - 0.5, img_rect.origin.y - 0.5),
                CGSize::new(img_rect.size.width + 1.0, img_rect.size.height + 1.0),
            ));
            NSColor::colorWithCalibratedWhite_alpha(1.0, 0.16).setStroke();
            border.setLineWidth(1.0);
            border.stroke();
        }
    }
);

impl ScreenshotCanvasView {
    fn new(
        mtm: MainThreadMarker,
        frame: CGRect,
        on_changed_target: &NSObject,
        on_changed_sel: Sel,
    ) -> Retained<Self> {
        let this = mtm.alloc::<Self>().set_ivars(CanvasIvars {
            doc: RefCell::new(CanvasDocument::empty()),
            tool: Cell::new(ToolKind::Arrow),
            swatch: Cell::new(SwatchColor::CoralRed),
            stroke_size: Cell::new(StrokeSize::Medium),
            drag: RefCell::new(None),
            ocr_layout: RefCell::new(None),
            ocr_selection: Cell::new(None),
            ocr_bar: RefCell::new(None),
            inline_text_box: RefCell::new(None),
            inline_text: RefCell::new(None),
            text_active: Cell::new(false),
            text_anchor_img: Cell::new(ImgPt::new(0.0, 0.0)),
            on_changed_target: RefCell::new(Some(Weak::new(on_changed_target))),
            on_changed_sel: Cell::new(Some(on_changed_sel)),
        });
        let view: Retained<Self> = unsafe { msg_send![super(this), initWithFrame: frame] };

        // Sleek floating dark-glass mini action bar shown right above selected OCR text
        let ocr_bar = NSView::initWithFrame(
            mtm.alloc(),
            CGRect::new(CGPoint::new(0.0, 0.0), CGSize::new(166.0, 30.0)),
        );
        ocr_bar.setWantsLayer(true);
        if let Some(l) = ocr_bar.layer() {
            l.setCornerRadius(9.0);
            l.setMasksToBounds(true);
            let bg = NSColor::colorWithSRGBRed_green_blue_alpha(0.06, 0.075, 0.11, 0.94).CGColor();
            l.setBackgroundColor(Some(&bg));
            l.setBorderWidth(0.9);
            let bd = NSColor::colorWithSRGBRed_green_blue_alpha(0.38, 0.90, 0.96, 0.45).CGColor();
            l.setBorderColor(Some(&bd));
        }
        let copy_txt_btn = ShotPillButton::new_icon_title(
            mtm,
            CGRect::new(CGPoint::new(4.0, 3.0), CGSize::new(78.0, 24.0)),
            "doc.on.doc",
            " Copy",
            "Copy selected text (⌘C)",
            0,
            Some(NSColor::colorWithSRGBRed_green_blue_alpha(0.42, 0.92, 0.98, 0.98)),
            on_changed_target,
            sel!(onOcrFloatingCopy:),
        );
        let mark_txt_btn = ShotPillButton::new_icon_title(
            mtm,
            CGRect::new(CGPoint::new(84.0, 3.0), CGSize::new(78.0, 24.0)),
            "highlighter",
            " Mark",
            "Fluorescent highlight selected text (H)",
            0,
            Some(NSColor::colorWithSRGBRed_green_blue_alpha(1.0, 0.92, 0.24, 0.98)),
            on_changed_target,
            sel!(onOcrFloatingHighlight:),
        );
        ocr_bar.addSubview(&copy_txt_btn);
        ocr_bar.addSubview(&mark_txt_btn);
        ocr_bar.setHidden(true);
        view.addSubview(&ocr_bar);
        *view.ivars().ocr_bar.borrow_mut() = Some(ocr_bar);

        // Sleek rounded dark-pill container wrapping the borderless inline NSTextField
        let pill_box = NSView::initWithFrame(
            mtm.alloc(),
            CGRect::new(CGPoint::new(0.0, 0.0), CGSize::new(220.0, 32.0)),
        );
        pill_box.setWantsLayer(true);
        if let Some(l) = pill_box.layer() {
            l.setCornerRadius(7.0);
            l.setMasksToBounds(true);
            l.setBorderWidth(1.2);
            let bg = NSColor::colorWithSRGBRed_green_blue_alpha(0.055, 0.064, 0.092, 0.92).CGColor();
            l.setBackgroundColor(Some(&bg));
        }
        pill_box.setHidden(true);

        let tf = NSTextField::initWithFrame(
            mtm.alloc(),
            CGRect::new(CGPoint::new(8.0, 5.0), CGSize::new(204.0, 22.0)),
        );
        tf.setBordered(false);
        tf.setBezeled(false);
        tf.setDrawsBackground(false);
        tf.setEditable(true);
        tf.setSelectable(true);
        tf.setFocusRingType(NSFocusRingType::None);
        tf.setUsesSingleLineMode(true);
        tf.setPlaceholderString(Some(&NSString::from_str("Type note… (↩ commit)")));
        pill_box.addSubview(&tf);
        view.addSubview(&pill_box);

        let nc = NSNotificationCenter::defaultCenter();
        unsafe {
            nc.addObserver_selector_name_object(
                &view,
                sel!(onInlineTextChanged:),
                Some(NSControlTextDidChangeNotification),
                Some(&tf),
            );
        }

        *view.ivars().inline_text_box.borrow_mut() = Some(pill_box);
        *view.ivars().inline_text.borrow_mut() = Some(tf);
        view
    }

    fn image_draw_rect(&self) -> CGRect {
        let b = self.bounds();
        let doc = self.ivars().doc.borrow();
        compute_aspect_fit_rect(
            b.size.width,
            b.size.height,
            doc.rendered_w as f64,
            doc.rendered_h as f64,
            CANVAS_PADDING,
        )
    }

    fn load_decoded(&self, decoded: DecodedImage) {
        self.cancel_inline_text();
        *self.ivars().drag.borrow_mut() = None;
        *self.ivars().ocr_layout.borrow_mut() = None;
        self.ivars().ocr_selection.set(None);
        self.position_ocr_floating_bar();
        self.ivars().doc.borrow_mut().load(decoded);
        self.setNeedsDisplay(true);
    }

    fn clear_memory(&self) {
        self.cancel_inline_text();
        *self.ivars().drag.borrow_mut() = None;
        *self.ivars().ocr_layout.borrow_mut() = None;
        self.ivars().ocr_selection.set(None);
        self.position_ocr_floating_bar();
        self.ivars().doc.borrow_mut().clear_memory();
        self.setNeedsDisplay(true);
    }

    fn set_ocr_layout(&self, layout: Option<OcrLayout>) {
        *self.ivars().ocr_layout.borrow_mut() = layout;
        self.ivars().ocr_selection.set(None);
        self.position_ocr_floating_bar();
        self.setNeedsDisplay(true);
    }

    fn clear_ocr_selection(&self) -> bool {
        if self.ivars().ocr_selection.replace(None).is_some() {
            self.position_ocr_floating_bar();
            self.setNeedsDisplay(true);
            self.notify_changed();
            true
        } else {
            false
        }
    }

    fn select_all_ocr_text(&self) -> bool {
        let sel = self
            .ivars()
            .ocr_layout
            .borrow()
            .as_ref()
            .and_then(|l| l.select_all());
        if sel.is_some() {
            self.ivars().ocr_selection.set(sel);
            self.position_ocr_floating_bar();
            self.setNeedsDisplay(true);
            self.notify_changed();
            true
        } else {
            false
        }
    }

    fn selected_ocr_text(&self) -> Option<String> {
        let sel = self.ivars().ocr_selection.get()?;
        let txt = self.ivars().ocr_layout.borrow().as_ref()?.selected_text(sel);
        if txt.is_empty() { None } else { Some(txt) }
    }

    fn full_ocr_text(&self) -> Option<String> {
        let txt = self.ivars().ocr_layout.borrow().as_ref()?.full_text();
        if txt.is_empty() { None } else { Some(txt) }
    }

    fn highlight_selected_ocr_text(&self) -> bool {
        let Some(sel) = self.ivars().ocr_selection.get() else {
            return false;
        };
        let rects = self
            .ivars()
            .ocr_layout
            .borrow()
            .as_ref()
            .map(|lay| lay.selected_line_rects(sel))
            .unwrap_or_default();
        if rects.is_empty() {
            return false;
        }
        let color = resolve_fluorescent_swatch(self.ivars().swatch.get());
        self.ivars()
            .doc
            .borrow_mut()
            .ops
            .push(EditOp::HighlightBoxes { rects, color });
        self.ivars().ocr_selection.set(None);
        self.position_ocr_floating_bar();
        self.setNeedsDisplay(true);
        self.notify_changed();
        true
    }

    fn current_crop_and_dims(&self) -> (PixelRect, u32, u32) {
        let doc = self.ivars().doc.borrow();
        (doc.current_crop(), doc.rendered_w, doc.rendered_h)
    }

    fn position_ocr_floating_bar(&self) {
        let Some(bar) = self.ivars().ocr_bar.borrow().clone() else {
            return;
        };
        let Some(sel) = self.ivars().ocr_selection.get() else {
            bar.setHidden(true);
            return;
        };
        let rects = self
            .ivars()
            .ocr_layout
            .borrow()
            .as_ref()
            .map(|lay| lay.selected_line_rects(sel))
            .unwrap_or_default();
        if rects.is_empty() {
            bar.setHidden(true);
            return;
        }

        let img_rect = self.image_draw_rect();
        let (img_w, crop) = {
            let doc = self.ivars().doc.borrow();
            (doc.rendered_w as f64, doc.current_crop())
        };
        if img_w <= 0.0 || img_rect.size.width <= 0.0 {
            bar.setHidden(true);
            return;
        }
        let scale = img_rect.size.width / img_w;
        let cx = crop.x as f64;
        let cy = crop.y as f64;

        let mut min_x = f64::INFINITY;
        let mut max_x = f64::NEG_INFINITY;
        let mut min_y = f64::INFINITY;
        let mut max_y = f64::NEG_INFINITY;
        for r in &rects {
            min_x = min_x.min(img_rect.origin.x + (r.x - cx) * scale);
            max_x = max_x.max(img_rect.origin.x + (r.x + r.w - cx) * scale);
            min_y = min_y.min(img_rect.origin.y + (r.y - cy) * scale);
            max_y = max_y.max(img_rect.origin.y + (r.y + r.h - cy) * scale);
        }

        let bar_w = 166.0;
        let bar_h = 30.0;
        let b = self.bounds();
        let center_x = (min_x + max_x) * 0.5;
        let bx = (center_x - bar_w * 0.5).clamp(8.0, (b.size.width - bar_w - 8.0).max(8.0));
        // Flipped coordinates: try placing above selection (`min_y - bar_h - 6`), else below (`max_y + 6`).
        let by = if min_y - bar_h - 6.0 >= 6.0 {
            min_y - bar_h - 6.0
        } else {
            (max_y + 6.0).min((b.size.height - bar_h - 6.0).max(6.0))
        };
        bar.setFrame(CGRect::new(
            CGPoint::new(bx.round(), by.round()),
            CGSize::new(bar_w, bar_h),
        ));
        bar.setHidden(false);
    }

    fn set_tool(&self, tool: ToolKind) {
        if self.ivars().text_active.get() && tool != ToolKind::Text {
            let _ = self.commit_inline_text();
        }
        if tool != ToolKind::OcrSelect {
            self.ivars().ocr_selection.set(None);
            self.position_ocr_floating_bar();
        }
        *self.ivars().drag.borrow_mut() = None;
        self.ivars().tool.set(tool);
        self.setNeedsDisplay(true);
    }

    fn set_swatch(&self, swatch: SwatchColor) {
        self.ivars().swatch.set(swatch);
        if self.ivars().text_active.get() {
            if let Some(tf) = self.ivars().inline_text.borrow().as_ref() {
                tf.setTextColor(Some(&swatch.ns_color(1.0)));
            }
            if let Some(pill_box) = self.ivars().inline_text_box.borrow().as_ref() {
                if let Some(l) = pill_box.layer() {
                    let bd = swatch.ns_color(0.65).CGColor();
                    l.setBorderColor(Some(&bd));
                }
            }
        }
        self.setNeedsDisplay(true);
    }

    fn set_stroke_size(&self, size: StrokeSize) {
        self.ivars().stroke_size.set(size);
        self.setNeedsDisplay(true);
    }

    fn has_edits(&self) -> bool {
        !self.ivars().doc.borrow().ops.is_empty()
    }

    fn commit_step_badge(&self, img_pt: ImgPt) {
        let swatch = self.ivars().swatch.get();
        let mult = self.ivars().stroke_size.get().multiplier();
        {
            let mut doc = self.ivars().doc.borrow_mut();
            let crop = doc.current_crop();
            let unit = doc.visual_unit();
            let next_num = doc
                .ops
                .iter()
                .filter(|op| matches!(op, EditOp::Step { .. }))
                .count() as u32
                + 1;
            doc.ops.push(EditOp::Step {
                center: ImgPt::new(img_pt.x + crop.x as f64, img_pt.y + crop.y as f64),
                number: next_num,
                color: swatch,
                radius: 15.0 * unit * mult,
            });
        }
        self.setNeedsDisplay(true);
        self.notify_changed();
    }

    fn is_text_editing(&self) -> bool {
        self.ivars().text_active.get()
    }

    fn has_active_crop_drag(&self) -> bool {
        matches!(self.ivars().drag.borrow().as_ref(), Some(ActiveDrag::Crop { .. }))
    }

    fn cancel_active_drag(&self) -> bool {
        if self.ivars().drag.borrow_mut().take().is_some() {
            self.setNeedsDisplay(true);
            true
        } else {
            false
        }
    }

    fn commit_active_crop(&self) -> bool {
        if !self.has_active_crop_drag() {
            return false;
        }
        if let Some(drag) = self.ivars().drag.borrow_mut().take() {
            self.commit_drag(drag);
            return true;
        }
        false
    }

    fn begin_inline_text(&self, view_pt: CGPoint, img_pt: ImgPt) {
        let Some(pill_box) = self.ivars().inline_text_box.borrow().clone() else {
            return;
        };
        let Some(tf) = self.ivars().inline_text.borrow().clone() else {
            return;
        };
        let img_rect = self.image_draw_rect();
        let (unit, scale) = {
            let doc = self.ivars().doc.borrow();
            let s = if doc.rendered_w > 0 {
                img_rect.size.width / doc.rendered_w as f64
            } else {
                1.0
            };
            (doc.visual_unit(), s)
        };
        let font_pt = (18.0 * unit * scale).clamp(13.0, 28.0);
        let swatch = self.ivars().swatch.get();
        let inner_h = (font_pt + 6.0).ceil();
        let pill_h = (inner_h + 10.0).clamp(28.0, 48.0);
        let init_w = 206.0_f64.min((self.bounds().size.width - 24.0).max(110.0));
        let b = self.bounds();
        let x = view_pt.x.clamp(8.0, (b.size.width - init_w - 8.0).max(8.0));
        let y = (view_pt.y - pill_h * 0.5).clamp(8.0, (b.size.height - pill_h - 8.0).max(8.0));

        if let Some(l) = pill_box.layer() {
            let bd = swatch.ns_color(0.65).CGColor();
            l.setBorderColor(Some(&bd));
        }
        pill_box.setFrame(CGRect::new(CGPoint::new(x, y), CGSize::new(init_w, pill_h)));
        pill_box.setHidden(false);

        tf.setFont(Some(&NSFont::systemFontOfSize_weight(font_pt, 0.28)));
        tf.setTextColor(Some(&swatch.ns_color(1.0)));
        tf.setStringValue(&NSString::from_str(""));
        tf.setFrame(CGRect::new(
            CGPoint::new(9.0, ((pill_h - inner_h) * 0.5).round()),
            CGSize::new((init_w - 18.0).max(60.0), inner_h),
        ));

        self.ivars().text_anchor_img.set(img_pt);
        self.ivars().text_active.set(true);

        if let Some(win) = self.window() {
            win.makeFirstResponder(Some(&tf));
        }
    }

    fn resize_inline_text_to_fit(&self) {
        if !self.ivars().text_active.get() {
            return;
        }
        let Some(pill_box) = self.ivars().inline_text_box.borrow().clone() else {
            return;
        };
        let Some(tf) = self.ivars().inline_text.borrow().clone() else {
            return;
        };
        let text = tf.stringValue().to_string();
        let pf = pill_box.frame();
        let tff = tf.frame();
        let font = tf
            .font()
            .unwrap_or_else(|| NSFont::systemFontOfSize_weight(16.0, 0.28));
        let measure = if text.is_empty() {
            "Type note… (↩ commit)".to_string()
        } else {
            text
        };
        let attr = make_attributed_string(&measure, &font, &NSColor::whiteColor());
        let max_w = (self.bounds().size.width - pf.origin.x - 10.0).max(140.0);
        let target_w = (attr.size().width + 32.0).clamp(176.0, max_w);
        pill_box.setFrame(CGRect::new(pf.origin, CGSize::new(target_w, pf.size.height)));
        tf.setFrame(CGRect::new(
            tff.origin,
            CGSize::new((target_w - 18.0).max(80.0), tff.size.height),
        ));
    }

    fn commit_inline_text(&self) -> bool {
        if !self.ivars().text_active.get() {
            return false;
        }
        let text = self
            .ivars()
            .inline_text
            .borrow()
            .as_ref()
            .map(|tf| tf.stringValue().to_string())
            .unwrap_or_default();
        let trimmed = text.trim().to_string();
        let anchor_local = self.ivars().text_anchor_img.get();

        self.hide_inline_text_field();

        if !trimmed.is_empty() {
            let swatch = self.ivars().swatch.get();
            let mult = self.ivars().stroke_size.get().multiplier();
            {
                let mut doc = self.ivars().doc.borrow_mut();
                let crop = doc.current_crop();
                let unit = doc.visual_unit();
                doc.ops.push(EditOp::Text {
                    anchor: ImgPt::new(
                        anchor_local.x + crop.x as f64,
                        anchor_local.y + crop.y as f64,
                    ),
                    text: trimmed,
                    color: swatch,
                    font_size: 18.0 * unit * mult,
                    unit,
                });
            }
            self.setNeedsDisplay(true);
            self.notify_changed();
        }
        true
    }

    fn cancel_inline_text(&self) {
        if self.ivars().text_active.get() {
            self.hide_inline_text_field();
            self.setNeedsDisplay(true);
        }
    }

    fn hide_inline_text_field(&self) {
        self.ivars().text_active.set(false);
        if let Some(tf) = self.ivars().inline_text.borrow().as_ref() {
            tf.setStringValue(&NSString::from_str(""));
        }
        if let Some(pill_box) = self.ivars().inline_text_box.borrow().as_ref() {
            pill_box.setHidden(true);
        }
        if let Some(win) = self.window() {
            win.makeFirstResponder(Some(self));
        }
    }

    fn commit_drag(&self, drag: ActiveDrag) {
        let swatch = self.ivars().swatch.get();
        let mult = self.ivars().stroke_size.get().multiplier();
        let mut crop_changed = false;
        let mut changed = false;
        let mut needs_raster_rebuild = false;

        {
            let mut doc = self.ivars().doc.borrow_mut();
            let crop = doc.current_crop();
            let unit = doc.visual_unit();
            let ox = crop.x as f64;
            let oy = crop.y as f64;

            match drag {
                ActiveDrag::Arrow { start, end } => {
                    if (end.x - start.x).hypot(end.y - start.y) >= 3.0 {
                        doc.ops.push(EditOp::Arrow {
                            start: ImgPt::new(start.x + ox, start.y + oy),
                            end: ImgPt::new(end.x + ox, end.y + oy),
                            color: swatch,
                            stroke_width: 4.0 * unit * mult,
                        });
                        changed = true;
                    }
                }
                ActiveDrag::Rect { start, end } => {
                    let r = normalize_img_rect(start, end);
                    if r.w >= 3.0 && r.h >= 3.0 {
                        doc.ops.push(EditOp::Rect {
                            rect: ImgRect {
                                x: r.x + ox,
                                y: r.y + oy,
                                w: r.w,
                                h: r.h,
                            },
                            color: swatch,
                            stroke_width: 3.5 * unit * mult,
                            corner_radius: 6.0 * unit,
                        });
                        changed = true;
                    }
                }
                ActiveDrag::Highlight { points } => {
                    if !points.is_empty() {
                        let snapped = self
                            .ivars()
                            .ocr_layout
                            .borrow()
                            .as_ref()
                            .map(|lay| lay.intersecting_highlight_rects(&points, crop))
                            .unwrap_or_default();
                        if !snapped.is_empty() {
                            doc.ops.push(EditOp::HighlightBoxes {
                                rects: snapped,
                                color: resolve_fluorescent_swatch(swatch),
                            });
                        } else {
                            let shifted = points
                                .into_iter()
                                .map(|p| ImgPt::new(p.x + ox, p.y + oy))
                                .collect();
                            doc.ops.push(EditOp::Highlight {
                                points: shifted,
                                color: swatch,
                                stroke_width: 22.0 * unit * mult,
                            });
                        }
                        changed = true;
                    }
                }
                ActiveDrag::Spotlight { start, end } => {
                    let r = normalize_img_rect(start, end);
                    if r.w >= 6.0 && r.h >= 6.0 {
                        doc.ops.push(EditOp::Spotlight {
                            rect: ImgRect {
                                x: r.x + ox,
                                y: r.y + oy,
                                w: r.w,
                                h: r.h,
                            },
                        });
                        changed = true;
                    }
                }
                ActiveDrag::Mosaic { start, end } => {
                    let r = normalize_img_rect(start, end);
                    if clamp_crop_rect(r, doc.rendered_w, doc.rendered_h, 4).is_some() {
                        let block_size = (14.0 * unit * mult).round().max(6.0) as u32;
                        doc.ops.push(EditOp::Mosaic {
                            rect: ImgRect {
                                x: r.x + ox,
                                y: r.y + oy,
                                w: r.w,
                                h: r.h,
                            },
                            block_size,
                        });
                        changed = true;
                        needs_raster_rebuild = true;
                    }
                }
                ActiveDrag::Redact { start, end } => {
                    let r = normalize_img_rect(start, end);
                    if clamp_crop_rect(r, doc.rendered_w, doc.rendered_h, 4).is_some() {
                        doc.ops.push(EditOp::Redact {
                            rect: ImgRect {
                                x: r.x + ox,
                                y: r.y + oy,
                                w: r.w,
                                h: r.h,
                            },
                            color: swatch,
                        });
                        changed = true;
                        needs_raster_rebuild = true;
                    }
                }
                ActiveDrag::Crop { start, end } => {
                    let r = normalize_img_rect(start, end);
                    if let Some(rel) = clamp_crop_rect(r, doc.rendered_w, doc.rendered_h, 8) {
                        let abs_crop = PixelRect {
                            x: crop.x + rel.x,
                            y: crop.y + rel.y,
                            w: rel.w,
                            h: rel.h,
                        };
                        doc.ops.push(EditOp::Crop { rect: abs_crop });
                        changed = true;
                        crop_changed = true;
                        needs_raster_rebuild = true;
                    }
                }
                ActiveDrag::OcrSelect { .. } => {}
            }

            if needs_raster_rebuild {
                doc.rebuild_raster_cache();
            }
        }

        if crop_changed {
            *self.ivars().ocr_layout.borrow_mut() = None;
            self.ivars().ocr_selection.set(None);
            self.position_ocr_floating_bar();
        }
        self.setNeedsDisplay(true);
        if changed {
            self.notify_changed();
        }
    }

    fn undo(&self) -> bool {
        if self.ivars().text_active.get() {
            self.cancel_inline_text();
            return true;
        }
        if self.cancel_active_drag() {
            return true;
        }
        let popped = self.ivars().doc.borrow_mut().ops.pop();
        let Some(op) = popped else {
            return false;
        };
        if matches!(
            op,
            EditOp::Mosaic { .. } | EditOp::Redact { .. } | EditOp::Crop { .. }
        ) {
            self.ivars().doc.borrow_mut().rebuild_raster_cache();
        }
        self.setNeedsDisplay(true);
        self.notify_changed();
        true
    }

    fn clear_annotations(&self) {
        self.cancel_inline_text();
        *self.ivars().drag.borrow_mut() = None;
        {
            let mut doc = self.ivars().doc.borrow_mut();
            if doc.ops.is_empty() {
                return;
            }
            doc.ops.clear();
            doc.rebuild_raster_cache();
        }
        self.setNeedsDisplay(true);
        self.notify_changed();
    }

    fn output_dimensions(&self, downscale_1x: bool) -> (u32, u32) {
        self.ivars().doc.borrow().output_dimensions(downscale_1x)
    }

    fn bake_bitmap_rep(&self, downscale_1x: bool) -> Option<Retained<NSBitmapImageRep>> {
        if self.ivars().text_active.get() {
            let _ = self.commit_inline_text();
        }
        self.ivars().doc.borrow().bake_bitmap_rep_scaled(downscale_1x)
    }

    fn bake_png_bytes(&self, downscale_1x: bool) -> Option<Vec<u8>> {
        if self.ivars().text_active.get() {
            let _ = self.commit_inline_text();
        }
        self.ivars().doc.borrow().bake_png_bytes_scaled(downscale_1x)
    }

    fn draw_live_mosaic_preview(
        &self,
        doc: &CanvasDocument,
        start: ImgPt,
        end: ImgPt,
        xf: &DrawTransform,
    ) {
        let r = normalize_img_rect(start, end);
        let Some(region) = clamp_crop_rect(r, doc.rendered_w, doc.rendered_h, 2) else {
            return;
        };
        let step = (14.0 * doc.visual_unit() * self.ivars().stroke_size.get().multiplier())
            .round()
            .max(6.0) as u32;
        let x_end = region.x.saturating_add(region.w).min(doc.rendered_w);
        let y_end = region.y.saturating_add(region.h).min(doc.rendered_h);

        let mut by = region.y;
        while by < y_end {
            let bh = step.min(y_end - by);
            let mut bx = region.x;
            while bx < x_end {
                let bw = step.min(x_end - bx);
                let avg = average_block_rgba(
                    &doc.rendered_rgba,
                    doc.rendered_w,
                    doc.rendered_h,
                    bx,
                    by,
                    bw,
                    bh,
                );
                NSColor::colorWithSRGBRed_green_blue_alpha(
                    avg[0] as f64 / 255.0,
                    avg[1] as f64 / 255.0,
                    avg[2] as f64 / 255.0,
                    avg[3] as f64 / 255.0,
                )
                .setFill();
                let tile = xf.rect(bx as f64, by as f64, bw as f64, bh as f64);
                NSBezierPath::fillRect(tile);
                bx = bx.saturating_add(step);
            }
            by = by.saturating_add(step);
        }

        let outline = NSBezierPath::bezierPathWithRect(xf.rect(
            region.x as f64,
            region.y as f64,
            region.w as f64,
            region.h as f64,
        ));
        let dash: [f64; 2] = [5.0, 3.0];
        unsafe { outline.setLineDash_count_phase(dash.as_ptr(), 2, 0.0) };
        NSColor::colorWithSRGBRed_green_blue_alpha(0.32, 0.88, 0.96, 0.90).setStroke();
        outline.setLineWidth(1.2);
        outline.stroke();
    }

    fn draw_live_redact_preview(
        &self,
        start: ImgPt,
        end: ImgPt,
        color: SwatchColor,
        xf: &DrawTransform,
    ) {
        let r = normalize_img_rect(start, end);
        if r.w < 2.0 || r.h < 2.0 {
            return;
        }
        draw_redact_shape(r, color, xf);
        let outline = NSBezierPath::bezierPathWithRect(xf.rect(r.x, r.y, r.w, r.h));
        let dash: [f64; 2] = [5.0, 3.0];
        unsafe { outline.setLineDash_count_phase(dash.as_ptr(), 2, 0.0) };
        NSColor::colorWithSRGBRed_green_blue_alpha(0.32, 0.88, 0.96, 0.92).setStroke();
        outline.setLineWidth(1.2);
        outline.stroke();
    }

    fn draw_live_crop_overlay(
        &self,
        doc: &CanvasDocument,
        img_rect: CGRect,
        start: ImgPt,
        end: ImgPt,
        xf: &DrawTransform,
    ) {
        let r = normalize_img_rect(start, end);
        let sel = xf.rect(r.x, r.y, r.w, r.h);

        let ix0 = img_rect.origin.x;
        let iy0 = img_rect.origin.y;
        let ix1 = ix0 + img_rect.size.width;
        let iy1 = iy0 + img_rect.size.height;

        let sx0 = sel.origin.x.clamp(ix0, ix1);
        let sy0 = sel.origin.y.clamp(iy0, iy1);
        let sx1 = (sel.origin.x + sel.size.width).clamp(ix0, ix1);
        let sy1 = (sel.origin.y + sel.size.height).clamp(iy0, iy1);

        // Dimmed outside scrim (4 non-overlapping rectangles around selection)
        NSColor::colorWithSRGBRed_green_blue_alpha(0.0, 0.0, 0.0, 0.58).setFill();
        if sy0 > iy0 {
            NSBezierPath::fillRect(CGRect::new(
                CGPoint::new(ix0, iy0),
                CGSize::new(ix1 - ix0, sy0 - iy0),
            ));
        }
        if iy1 > sy1 {
            NSBezierPath::fillRect(CGRect::new(
                CGPoint::new(ix0, sy1),
                CGSize::new(ix1 - ix0, iy1 - sy1),
            ));
        }
        if sx0 > ix0 && sy1 > sy0 {
            NSBezierPath::fillRect(CGRect::new(
                CGPoint::new(ix0, sy0),
                CGSize::new(sx0 - ix0, sy1 - sy0),
            ));
        }
        if ix1 > sx1 && sy1 > sy0 {
            NSBezierPath::fillRect(CGRect::new(
                CGPoint::new(sx1, sy0),
                CGSize::new(ix1 - sx1, sy1 - sy0),
            ));
        }

        let sw = sx1 - sx0;
        let sh = sy1 - sy0;
        if sw < 2.0 || sh < 2.0 {
            return;
        }

        // Subtle rule-of-thirds grid
        NSColor::colorWithCalibratedWhite_alpha(1.0, 0.24).setStroke();
        for i in 1..=2 {
            let f = i as f64 / 3.0;
            let vline = NSBezierPath::bezierPath();
            vline.moveToPoint(CGPoint::new(sx0 + sw * f, sy0));
            vline.lineToPoint(CGPoint::new(sx0 + sw * f, sy1));
            vline.setLineWidth(0.75);
            vline.stroke();

            let hline = NSBezierPath::bezierPath();
            hline.moveToPoint(CGPoint::new(sx0, sy0 + sh * f));
            hline.lineToPoint(CGPoint::new(sx1, sy0 + sh * f));
            hline.setLineWidth(0.75);
            hline.stroke();
        }

        // Selection frame
        let frame_path = NSBezierPath::bezierPathWithRect(CGRect::new(
            CGPoint::new(sx0, sy0),
            CGSize::new(sw, sh),
        ));
        NSColor::colorWithSRGBRed_green_blue_alpha(0.36, 0.92, 0.96, 0.95).setStroke();
        frame_path.setLineWidth(1.5);
        frame_path.stroke();

        // Corner accent brackets
        let leg = 12.0_f64.min(sw * 0.35).min(sh * 0.35);
        let corners = [
            (sx0, sy0, 1.0, 1.0),
            (sx1, sy0, -1.0, 1.0),
            (sx0, sy1, 1.0, -1.0),
            (sx1, sy1, -1.0, -1.0),
        ];
        NSColor::whiteColor().setStroke();
        for (cx, cy, dx, dy) in corners {
            let p = NSBezierPath::bezierPath();
            p.moveToPoint(CGPoint::new(cx + dx * leg, cy));
            p.lineToPoint(CGPoint::new(cx, cy));
            p.lineToPoint(CGPoint::new(cx, cy + dy * leg));
            p.setLineWidth(2.4);
            p.stroke();
        }

        // Live pixel size badge
        if let Some(px) = clamp_crop_rect(r, doc.rendered_w, doc.rendered_h, 1) {
            let badge_text = format!("{} × {} px", px.w, px.h);
            let font = NSFont::monospacedSystemFontOfSize_weight(11.0, 0.28);
            let attr = make_attributed_string(&badge_text, &font, &NSColor::whiteColor());
            let tsz = attr.size();
            let bw = tsz.width + 14.0;
            let bh = tsz.height + 6.0;
            let bx = (sx0 + 6.0).min(ix1 - bw - 4.0).max(ix0 + 4.0);
            let by = if sy0 - bh - 6.0 >= iy0 + 4.0 {
                sy0 - bh - 6.0
            } else {
                (sy0 + 6.0).min(iy1 - bh - 4.0)
            };
            let bg = NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(
                CGRect::new(CGPoint::new(bx, by), CGSize::new(bw, bh)),
                5.0,
                5.0,
            );
            NSColor::colorWithSRGBRed_green_blue_alpha(0.05, 0.06, 0.09, 0.88).setFill();
            bg.fill();
            attr.drawInRect(CGRect::new(
                CGPoint::new(bx + 7.0, by + 3.0),
                CGSize::new(tsz.width + 2.0, tsz.height + 1.0),
            ));
        }
    }

    fn notify_changed(&self) {
        let target = self
            .ivars()
            .on_changed_target
            .borrow()
            .as_ref()
            .and_then(|w| w.load());
        if let (Some(t), Some(a)) = (target, self.ivars().on_changed_sel.get()) {
            unsafe {
                let _: () = msg_send![&*t, performSelector: a, withObject: self];
            }
        }
    }
}

// ============================================================================
// Floating Pin Window (`PinnedShotWindow` — always-on-top ⌘P)
// ============================================================================

struct PinnedShotViewIvars {
    image: RefCell<Option<Retained<NSImage>>>,
    close_btn: RefCell<Option<Retained<NSButton>>>,
    owner: RefCell<Option<Weak<NSObject>>>,
    close_sel: Cell<Option<Sel>>,
}

define_class!(
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[ivars = PinnedShotViewIvars]
    struct PinnedShotView;

    unsafe impl NSObjectProtocol for PinnedShotView {}

    impl PinnedShotView {
        #[unsafe(method(acceptsFirstMouse:))]
        fn accepts_first_mouse(&self, _ev: Option<&NSEvent>) -> bool {
            true
        }

        #[unsafe(method(mouseEntered:))]
        fn mouse_entered(&self, _ev: &NSEvent) {
            if let Some(btn) = self.ivars().close_btn.borrow().as_ref() {
                btn.setHidden(false);
            }
        }

        #[unsafe(method(mouseExited:))]
        fn mouse_exited(&self, _ev: &NSEvent) {
            if let Some(btn) = self.ivars().close_btn.borrow().as_ref() {
                btn.setHidden(true);
            }
        }

        #[unsafe(method(rightMouseDown:))]
        fn right_mouse_down(&self, _ev: &NSEvent) {
            self.trigger_close();
        }

        #[unsafe(method(onCloseBtnClicked:))]
        fn on_close_btn_clicked(&self, _sender: Option<&NSObject>) {
            self.trigger_close();
        }

        #[unsafe(method(drawRect:))]
        fn draw_rect(&self, _dirty: CGRect) {
            let b = self.bounds();
            let clip = NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(b, 10.0, 10.0);
            NSGraphicsContext::saveGraphicsState_class();
            clip.addClip();
            if let Some(ref img) = *self.ivars().image.borrow() {
                if let Some(ctx) = NSGraphicsContext::currentContext() {
                    ctx.setImageInterpolation(NSImageInterpolation::High);
                }
                unsafe {
                    img.drawInRect_fromRect_operation_fraction_respectFlipped_hints(
                        b,
                        CGRect::ZERO,
                        NSCompositingOperation::SourceOver,
                        1.0,
                        true,
                        None,
                    );
                }
            }
            NSGraphicsContext::restoreGraphicsState_class();

            let border = NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(
                CGRect::new(
                    CGPoint::new(0.5, 0.5),
                    CGSize::new(b.size.width - 1.0, b.size.height - 1.0),
                ),
                10.0,
                10.0,
            );
            NSColor::colorWithCalibratedWhite_alpha(1.0, 0.24).setStroke();
            border.setLineWidth(1.0);
            border.stroke();
        }
    }
);

impl PinnedShotView {
    fn new(
        mtm: MainThreadMarker,
        frame: CGRect,
        image: Retained<NSImage>,
        owner: &NSObject,
        close_sel: Sel,
    ) -> Retained<Self> {
        let this = mtm.alloc::<Self>().set_ivars(PinnedShotViewIvars {
            image: RefCell::new(Some(image)),
            close_btn: RefCell::new(None),
            owner: RefCell::new(Some(Weak::new(owner))),
            close_sel: Cell::new(Some(close_sel)),
        });
        let v: Retained<Self> = unsafe { msg_send![super(this), initWithFrame: frame] };
        v.setWantsLayer(true);
        if let Some(l) = v.layer() {
            l.setCornerRadius(10.0);
            l.setMasksToBounds(true);
        }

        // Subtle top-right hover `✕` close button (unflipped coords: y near top)
        let btn_size = 24.0;
        let btn = NSButton::initWithFrame(
            mtm.alloc(),
            CGRect::new(
                CGPoint::new(frame.size.width - btn_size - 8.0, frame.size.height - btn_size - 8.0),
                CGSize::new(btn_size, btn_size),
            ),
        );
        btn.setBordered(false);
        btn.setWantsLayer(true);
        btn.setFocusRingType(NSFocusRingType::None);
        btn.setToolTip(Some(&NSString::from_str("Close pinned screenshot (Esc / Right-click)")));
        if let Some(l) = btn.layer() {
            l.setCornerRadius(btn_size * 0.5);
            l.setMasksToBounds(true);
            let bg = NSColor::colorWithSRGBRed_green_blue_alpha(0.06, 0.07, 0.10, 0.80).CGColor();
            let bd = NSColor::colorWithCalibratedWhite_alpha(1.0, 0.25).CGColor();
            l.setBackgroundColor(Some(&bg));
            l.setBorderWidth(0.8);
            l.setBorderColor(Some(&bd));
        }
        let x_font = NSFont::systemFontOfSize_weight(11.5, 0.35);
        btn.setAttributedTitle(&make_attributed_string("✕", &x_font, &NSColor::whiteColor()));
        unsafe {
            btn.setTarget(Some(&v));
            btn.setAction(Some(sel!(onCloseBtnClicked:)));
        }
        btn.setHidden(true);
        v.addSubview(&btn);
        *v.ivars().close_btn.borrow_mut() = Some(btn);

        let opts = NSTrackingAreaOptions::MouseEnteredAndExited
            | NSTrackingAreaOptions::ActiveAlways
            | NSTrackingAreaOptions::InVisibleRect;
        let area = unsafe {
            NSTrackingArea::initWithRect_options_owner_userInfo(
                mtm.alloc(),
                v.bounds(),
                opts,
                Some(&v),
                None,
            )
        };
        v.addTrackingArea(&area);
        v
    }

    fn release_image(&self) {
        *self.ivars().image.borrow_mut() = None;
    }

    fn trigger_close(&self) {
        self.release_image();
        let owner = self
            .ivars()
            .owner
            .borrow()
            .as_ref()
            .and_then(|w| w.load());
        if let (Some(o), Some(s), Some(win)) = (owner, self.ivars().close_sel.get(), self.window())
        {
            win.orderOut(None);
            win.close();
            unsafe {
                let _: () = msg_send![&*o, performSelector: s, withObject: &*win];
            }
        } else if let Some(win) = self.window() {
            win.orderOut(None);
            win.close();
        }
    }
}

struct PinnedWinIvars {
    pin_view: RefCell<Option<Retained<PinnedShotView>>>,
}

define_class!(
    #[unsafe(super(NSWindow))]
    #[thread_kind = MainThreadOnly]
    #[ivars = PinnedWinIvars]
    struct PinnedShotWindow;

    unsafe impl NSObjectProtocol for PinnedShotWindow {}

    impl PinnedShotWindow {
        #[unsafe(method(canBecomeKeyWindow))]
        fn can_become_key_window(&self) -> bool {
            true
        }

        #[unsafe(method(canBecomeMainWindow))]
        fn can_become_main_window(&self) -> bool {
            false
        }

        #[unsafe(method(keyDown:))]
        fn key_down(&self, ev: &NSEvent) {
            if ev.keyCode() == 53 {
                if let Some(v) = self.ivars().pin_view.borrow().as_ref() {
                    v.trigger_close();
                } else {
                    self.orderOut(None);
                    self.close();
                }
                return;
            }
            unsafe {
                let _: () = msg_send![super(self), keyDown: ev];
            }
        }
    }
);

impl PinnedShotWindow {
    fn new(
        mtm: MainThreadMarker,
        rect: CGRect,
        image: Retained<NSImage>,
        owner: &NSObject,
        close_sel: Sel,
    ) -> Retained<Self> {
        let this = mtm.alloc::<Self>().set_ivars(PinnedWinIvars {
            pin_view: RefCell::new(None),
        });
        let win: Retained<Self> = unsafe {
            msg_send![
                super(this),
                initWithContentRect: rect,
                styleMask: NSWindowStyleMask::Borderless,
                backing: NSBackingStoreType::Buffered,
                defer: false
            ]
        };
        win.setLevel(25);
        win.setOpaque(false);
        win.setBackgroundColor(Some(&NSColor::clearColor()));
        win.setHasShadow(true);
        win.setMovableByWindowBackground(true);
        unsafe { win.setReleasedWhenClosed(false) };
        win.setCollectionBehavior(
            NSWindowCollectionBehavior::CanJoinAllSpaces
                | NSWindowCollectionBehavior::FullScreenAuxiliary,
        );
        if let Some(dark) = NSAppearance::appearanceNamed(unsafe { NSAppearanceNameDarkAqua }) {
            win.setAppearance(Some(&dark));
        }

        let content_frame = CGRect::new(CGPoint::new(0.0, 0.0), rect.size);
        let pin_view = PinnedShotView::new(mtm, content_frame, image, owner, close_sel);
        win.setContentView(Some(&pin_view));
        *win.ivars().pin_view.borrow_mut() = Some(pin_view);
        win
    }

    fn release_resources(&self) {
        if let Some(v) = self.ivars().pin_view.borrow().as_ref() {
            v.release_image();
        }
    }
}

// ============================================================================
// Main Screenshot Editor Controller (`ScreenshotEditorController`)
// ============================================================================

const TOOLBAR_H: f64 = 46.0;
const BOTTOM_BAR_H: f64 = 46.0;
const MIN_WIN_W: f64 = 796.0;
const MIN_WIN_H: f64 = 400.0;

pub type VaultSaveCallback = Box<dyn Fn(&str, Vec<u8>, u32, u32)>;
pub type VaultDeleteCallback = Box<dyn Fn(&str)>;
pub type AutoOcrChangedCallback = Box<dyn Fn(bool)>;

struct SendWeakShot(Weak<NSObject>);
unsafe impl Send for SendWeakShot {}
unsafe impl Sync for SendWeakShot {}

struct OcrDoneEnvelope {
    ctrl: SendWeakShot,
    generation: u64,
    enter_select_mode: bool,
    copy_all_on_done: bool,
    result: Result<OcrLayout, String>,
}

extern "C" fn deliver_ocr_done(ctx: *mut c_void) {
    if ctx.is_null() {
        return;
    }
    let env = unsafe { Box::from_raw(ctx as *mut OcrDoneEnvelope) };
    let Some(obj) = env.ctrl.0.load() else {
        return;
    };
    let ctrl: &ScreenshotEditorController =
        unsafe { &*(Retained::as_ptr(&obj) as *const ScreenshotEditorController) };
    ctrl.handle_ocr_finished(
        env.generation,
        env.enter_select_mode,
        env.copy_all_on_done,
        env.result,
    );
}

pub struct ScreenshotEditorIvars {
    window: Retained<NSWindow>,
    root_view: RefCell<Option<Retained<NSView>>>,
    toolbar_view: RefCell<Option<Retained<NSView>>>,
    toolbar_div: RefCell<Option<Retained<NSView>>>,
    bottom_view: RefCell<Option<Retained<NSView>>>,
    bottom_div: RefCell<Option<Retained<NSView>>>,
    canvas: RefCell<Option<Retained<ScreenshotCanvasView>>>,

    tool_buttons: RefCell<Vec<Retained<ShotPillButton>>>,
    swatch_buttons: RefCell<Vec<Retained<ShotSwatchButton>>>,
    size_btn: RefCell<Option<Retained<ShotPillButton>>>,
    scale_1x_btn: RefCell<Option<Retained<ShotPillButton>>>,
    right_toolbar_sep: RefCell<Option<Retained<NSView>>>,
    ocr_btn: RefCell<Option<Retained<ShotPillButton>>>,
    auto_ocr_btn: RefCell<Option<Retained<ShotPillButton>>>,
    undo_btn: RefCell<Option<Retained<ShotPillButton>>>,
    clear_btn: RefCell<Option<Retained<ShotPillButton>>>,

    dims_lbl: RefCell<Option<Retained<NSTextField>>>,
    delete_btn: RefCell<Option<Retained<ShotPillButton>>>,
    save_btn: RefCell<Option<Retained<ShotPillButton>>>,
    pin_btn: RefCell<Option<Retained<ShotPillButton>>>,
    copy_close_btn: RefCell<Option<Retained<ShotPillButton>>>,

    selected_tool: Cell<ToolKind>,
    last_draw_tool: Cell<ToolKind>,
    selected_swatch: Cell<SwatchColor>,
    stroke_size: Cell<StrokeSize>,
    export_1x: Cell<bool>,
    auto_ocr_enabled: Cell<bool>,
    ocr_status: Cell<OcrStatus>,
    ocr_generation: Cell<u64>,
    saved_note: RefCell<Option<String>>,
    active_shot_id: RefCell<Option<String>>,
    retention_hours: Cell<u32>,
    vault_saved_cb: RefCell<Option<VaultSaveCallback>>,
    vault_deleted_cb: RefCell<Option<VaultDeleteCallback>>,
    vault_copied_cb: RefCell<Option<Box<dyn Fn()>>>,
    auto_ocr_changed_cb: RefCell<Option<AutoOcrChangedCallback>>,

    is_open: Cell<bool>,
    modal_active: Cell<bool>,
    local_key_monitor: RefCell<Option<Retained<AnyObject>>>,
    pinned_windows: RefCell<Vec<Retained<PinnedShotWindow>>>,
}

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = ScreenshotEditorIvars]
    pub struct ScreenshotEditorController;

    unsafe impl NSObjectProtocol for ScreenshotEditorController {}

    impl ScreenshotEditorController {
        #[unsafe(method(onToolClicked:))]
        fn on_tool_clicked(&self, sender: Option<&ShotPillButton>) {
            let Some(btn) = sender else { return };
            if let Some(tool) = ToolKind::from_index(btn.tag_id()) {
                self.select_tool(tool);
            }
        }

        #[unsafe(method(onSwatchClicked:))]
        fn on_swatch_clicked(&self, sender: Option<&ShotSwatchButton>) {
            let Some(sw) = sender else { return };
            self.select_swatch(sw.color());
        }

        #[unsafe(method(onSizeClicked:))]
        fn on_size_clicked(&self, _sender: Option<&NSObject>) {
            let next = self.ivars().stroke_size.get().next();
            self.select_stroke_size(next);
        }

        #[unsafe(method(onScale1xClicked:))]
        fn on_scale_1x_clicked(&self, _sender: Option<&NSObject>) {
            self.toggle_export_1x();
        }

        #[unsafe(method(onDeleteShotClicked:))]
        fn on_delete_shot_clicked(&self, _sender: Option<&NSObject>) {
            self.perform_delete_from_vault();
        }

        #[unsafe(method(onUndoClicked:))]
        fn on_undo_clicked(&self, _sender: Option<&NSObject>) {
            self.perform_undo();
        }

        #[unsafe(method(onOcrClicked:))]
        fn on_ocr_clicked(&self, _sender: Option<&NSObject>) {
            self.trigger_or_toggle_ocr();
        }

        #[unsafe(method(onAutoOcrToggleClicked:))]
        fn on_auto_ocr_toggle_clicked(&self, _sender: Option<&NSObject>) {
            self.toggle_auto_ocr();
        }

        #[unsafe(method(onOcrFloatingCopy:))]
        fn on_ocr_floating_copy(&self, _sender: Option<&NSObject>) {
            self.copy_selected_ocr_text();
        }

        #[unsafe(method(onOcrFloatingHighlight:))]
        fn on_ocr_floating_highlight(&self, _sender: Option<&NSObject>) {
            self.highlight_selected_ocr_text();
        }

        #[unsafe(method(onClearClicked:))]
        fn on_clear_clicked(&self, _sender: Option<&NSObject>) {
            if let Some(c) = self.ivars().canvas.borrow().as_ref() {
                c.clear_annotations();
            }
        }

        #[unsafe(method(onSaveClicked:))]
        fn on_save_clicked(&self, _sender: Option<&NSObject>) {
            let mtm = MainThreadMarker::from(self);
            self.perform_save(mtm);
        }

        #[unsafe(method(onPinClicked:))]
        fn on_pin_clicked(&self, _sender: Option<&NSObject>) {
            let mtm = MainThreadMarker::from(self);
            self.perform_pin(mtm);
        }

        #[unsafe(method(onCopyCloseClicked:))]
        fn on_copy_close_clicked(&self, _sender: Option<&NSObject>) {
            self.perform_copy(true);
        }

        #[unsafe(method(onCanvasChanged:))]
        fn on_canvas_changed(&self, _sender: Option<&NSObject>) {
            *self.ivars().saved_note.borrow_mut() = None;
            self.refresh_status_label();
        }

        #[unsafe(method(onWindowDidResize:))]
        fn on_window_did_resize(&self, _notif: Option<&NSNotification>) {
            self.layout_subviews();
        }

        #[unsafe(method(onWindowWillClose:))]
        fn on_window_will_close(&self, _notif: Option<&NSNotification>) {
            self.sync_edits_to_vault();
            self.cleanup_on_close();
        }

        #[unsafe(method(onPinnedClosed:))]
        fn on_pinned_closed(&self, sender: Option<&NSWindow>) {
            let Some(win) = sender else { return };
            let ptr = win as *const NSWindow as usize;
            let mut list = self.ivars().pinned_windows.borrow_mut();
            list.retain(|w| {
                let w_ptr = Retained::as_ptr(w) as usize;
                if w_ptr == ptr {
                    w.release_resources();
                    false
                } else {
                    true
                }
            });
        }
    }
);

impl ScreenshotEditorController {
    pub fn new(mtm: MainThreadMarker) -> Retained<Self> {
        let init_rect = CGRect::new(CGPoint::new(200.0, 200.0), CGSize::new(880.0, 560.0));
        let mask = NSWindowStyleMask::Titled
            | NSWindowStyleMask::Closable
            | NSWindowStyleMask::Miniaturizable
            | NSWindowStyleMask::Resizable;
        let window = unsafe {
            NSWindow::initWithContentRect_styleMask_backing_defer(
                mtm.alloc(),
                init_rect,
                mask,
                NSBackingStoreType::Buffered,
                false,
            )
        };
        window.setTitle(&NSString::from_str("TachyonHub — Screenshot Editor"));
        window.setMinSize(CGSize::new(MIN_WIN_W, MIN_WIN_H));
        window.setLevel(3); // NSFloatingWindowLevel: reliably surfaces over active apps & Full-Screen Spaces
        window.setHidesOnDeactivate(false);
        window.setCollectionBehavior(
            NSWindowCollectionBehavior::MoveToActiveSpace
                | NSWindowCollectionBehavior::FullScreenAuxiliary,
        );
        unsafe { window.setReleasedWhenClosed(false) };
        if let Some(dark) = NSAppearance::appearanceNamed(unsafe { NSAppearanceNameDarkAqua }) {
            window.setAppearance(Some(&dark));
        }
        window.setBackgroundColor(Some(&NSColor::colorWithSRGBRed_green_blue_alpha(
            0.071, 0.078, 0.102, 1.0,
        )));

        let this = mtm.alloc::<Self>().set_ivars(ScreenshotEditorIvars {
            window,
            root_view: RefCell::new(None),
            toolbar_view: RefCell::new(None),
            toolbar_div: RefCell::new(None),
            bottom_view: RefCell::new(None),
            bottom_div: RefCell::new(None),
            canvas: RefCell::new(None),
            tool_buttons: RefCell::new(Vec::new()),
            swatch_buttons: RefCell::new(Vec::new()),
            size_btn: RefCell::new(None),
            scale_1x_btn: RefCell::new(None),
            right_toolbar_sep: RefCell::new(None),
            ocr_btn: RefCell::new(None),
            auto_ocr_btn: RefCell::new(None),
            undo_btn: RefCell::new(None),
            clear_btn: RefCell::new(None),
            dims_lbl: RefCell::new(None),
            delete_btn: RefCell::new(None),
            save_btn: RefCell::new(None),
            pin_btn: RefCell::new(None),
            copy_close_btn: RefCell::new(None),
            selected_tool: Cell::new(ToolKind::Arrow),
            last_draw_tool: Cell::new(ToolKind::Arrow),
            selected_swatch: Cell::new(SwatchColor::CoralRed),
            stroke_size: Cell::new(StrokeSize::Medium),
            export_1x: Cell::new(false),
            auto_ocr_enabled: Cell::new(false),
            ocr_status: Cell::new(OcrStatus::Idle),
            ocr_generation: Cell::new(0),
            saved_note: RefCell::new(None),
            active_shot_id: RefCell::new(None),
            retention_hours: Cell::new(24),
            vault_saved_cb: RefCell::new(None),
            vault_deleted_cb: RefCell::new(None),
            vault_copied_cb: RefCell::new(None),
            auto_ocr_changed_cb: RefCell::new(None),
            is_open: Cell::new(false),
            modal_active: Cell::new(false),
            local_key_monitor: RefCell::new(None),
            pinned_windows: RefCell::new(Vec::new()),
        });
        let ctrl: Retained<Self> = unsafe { msg_send![super(this), init] };
        ctrl.build_ui(mtm);

        let nc = NSNotificationCenter::defaultCenter();
        unsafe {
            nc.addObserver_selector_name_object(
                &ctrl,
                sel!(onWindowDidResize:),
                Some(NSWindowDidResizeNotification),
                Some(&ctrl.ivars().window),
            );
            nc.addObserver_selector_name_object(
                &ctrl,
                sel!(onWindowWillClose:),
                Some(NSWindowWillCloseNotification),
                Some(&ctrl.ivars().window),
            );
        }

        ctrl
    }

    pub fn set_vault_callbacks(
        &self,
        on_saved: VaultSaveCallback,
        on_deleted: VaultDeleteCallback,
        on_copied: Box<dyn Fn()>,
        on_auto_ocr_changed: AutoOcrChangedCallback,
    ) {
        *self.ivars().vault_saved_cb.borrow_mut() = Some(on_saved);
        *self.ivars().vault_deleted_cb.borrow_mut() = Some(on_deleted);
        *self.ivars().vault_copied_cb.borrow_mut() = Some(on_copied);
        *self.ivars().auto_ocr_changed_cb.borrow_mut() = Some(on_auto_ocr_changed);
    }

    pub fn set_auto_ocr_enabled(&self, enabled: bool) {
        self.ivars().auto_ocr_enabled.set(enabled);
        self.refresh_ocr_controls();
    }

    pub fn open_with_png_in_vault(
        &self,
        mtm: MainThreadMarker,
        png_bytes: Vec<u8>,
        shot_id: Option<String>,
        retention_hours: u32,
        auto_ocr: bool,
    ) {
        let Some(decoded) = decode_png_to_rgba(&png_bytes) else {
            return;
        };

        *self.ivars().active_shot_id.borrow_mut() = shot_id;
        self.ivars().retention_hours.set(retention_hours.max(1));
        self.ivars().auto_ocr_enabled.set(auto_ocr);
        if let Some(del_btn) = self.ivars().delete_btn.borrow().as_ref() {
            del_btn.setHidden(false);
        }

        let logical_w = decoded.width as f64 / decoded.dpi_scale.clamp(1.0, 4.0);
        let logical_h = decoded.height as f64 / decoded.dpi_scale.clamp(1.0, 4.0);

        // Fit cleanly inside ~82% of the active screen's visibleFrame (min 740×420), centered.
        let vis = active_screen_visible_frame(mtm);
        let max_w = (vis.size.width * 0.82).max(MIN_WIN_W);
        let max_h = (vis.size.height * 0.82).max(MIN_WIN_H);
        let chrome_w = CANVAS_PADDING * 2.0 + 4.0;
        let chrome_h = TOOLBAR_H + BOTTOM_BAR_H + CANVAS_PADDING * 2.0 + 4.0;
        let avail_w = (max_w - chrome_w).max(MIN_WIN_W - chrome_w);
        let avail_h = (max_h - chrome_h).max(MIN_WIN_H - chrome_h);
        let fit = (avail_w / logical_w.max(1.0))
            .min(avail_h / logical_h.max(1.0))
            .min(1.0);

        let content_w = (logical_w * fit + chrome_w).clamp(MIN_WIN_W, max_w).round();
        let content_h = (logical_h * fit + chrome_h).clamp(MIN_WIN_H, max_h).round();

        let win = &self.ivars().window;
        win.setContentSize(CGSize::new(content_w, content_h));
        let frame = win.frame();
        let x = vis.origin.x + (vis.size.width - frame.size.width) * 0.5;
        let y = vis.origin.y + (vis.size.height - frame.size.height) * 0.5;
        win.setFrame_display(
            CGRect::new(CGPoint::new(x.round(), y.round()), frame.size),
            true,
        );

        *self.ivars().saved_note.borrow_mut() = None;
        self.ivars().ocr_status.set(OcrStatus::Idle);
        self.ivars()
            .ocr_generation
            .set(self.ivars().ocr_generation.get().wrapping_add(1));
        if self.ivars().selected_tool.get() == ToolKind::OcrSelect {
            self.select_tool(self.ivars().last_draw_tool.get());
        }
        if let Some(c) = self.ivars().canvas.borrow().as_ref() {
            c.load_decoded(decoded);
            c.set_tool(self.ivars().selected_tool.get());
            c.set_swatch(self.ivars().selected_swatch.get());
            c.set_stroke_size(self.ivars().stroke_size.get());
        }

        self.layout_subviews();
        self.refresh_ocr_controls();
        self.refresh_status_label();
        self.ivars().is_open.set(true);
        self.start_key_monitor();

        // Bring background LSUIElement app decisively to front (macOS 14+ cooperative activate()
        // alone is silently ignored when another app or Full-Screen Space is active).
        let cur_app = NSRunningApplication::currentApplication();
        #[allow(deprecated)]
        let _ = cur_app.activateWithOptions(NSApplicationActivationOptions::ActivateIgnoringOtherApps);
        NSApplication::sharedApplication(mtm).activate();
        win.orderFrontRegardless();
        win.makeKeyAndOrderFront(None);
        if let Some(c) = self.ivars().canvas.borrow().as_ref() {
            win.makeFirstResponder(Some(c));
        }

        // Opt-in Auto OCR (default OFF): runs asynchronously in background without switching tools
        if auto_ocr {
            self.perform_ocr(false, false);
        }
    }

    fn build_ui(&self, mtm: MainThreadMarker) {
        let init_sz = self.ivars().window.contentRectForFrameRect(self.ivars().window.frame()).size;
        let root = NSView::initWithFrame(
            mtm.alloc(),
            CGRect::new(CGPoint::new(0.0, 0.0), init_sz),
        );
        root.setWantsLayer(true);
        if let Some(l) = root.layer() {
            let bg = NSColor::colorWithSRGBRed_green_blue_alpha(0.071, 0.078, 0.102, 1.0).CGColor();
            l.setBackgroundColor(Some(&bg));
        }

        // === Top Toolbar ===
        let toolbar = NSView::initWithFrame(
            mtm.alloc(),
            CGRect::new(
                CGPoint::new(0.0, init_sz.height - TOOLBAR_H),
                CGSize::new(init_sz.width, TOOLBAR_H),
            ),
        );
        toolbar.setWantsLayer(true);
        if let Some(l) = toolbar.layer() {
            let bg = NSColor::colorWithSRGBRed_green_blue_alpha(0.052, 0.058, 0.078, 0.98).CGColor();
            l.setBackgroundColor(Some(&bg));
        }

        // Grouped top annotation toolbar:
        // [Arrow, Rect, Highlight, Spotlight] | [Mosaic, Redact] | [Text, Step, Crop] | [Colors + Size + 1x] | [OCR, Undo, Clear]
        let mut tx = 12.0;
        let mut tool_btns = Vec::new();
        let groups: [&[ToolKind]; 3] = [
            &ToolKind::TOOLBAR_GROUP_DRAW,
            &ToolKind::TOOLBAR_GROUP_PRIVACY,
            &ToolKind::TOOLBAR_GROUP_ANNOTATE,
        ];
        for group in groups {
            for (i, &tool) in group.iter().enumerate() {
                if i > 0 {
                    tx += 3.0;
                }
                let btn = ShotPillButton::new_icon(
                    mtm,
                    CGRect::new(CGPoint::new(tx, 9.0), CGSize::new(30.0, 28.0)),
                    tool.symbol(),
                    tool.tooltip(),
                    tool.index(),
                    None,
                    self,
                    sel!(onToolClicked:),
                );
                btn.set_selected(tool == self.ivars().selected_tool.get());
                toolbar.addSubview(&btn);
                tool_btns.push(btn);
                tx += 30.0;
            }
            let sep = make_toolbar_sep(
                mtm,
                CGRect::new(CGPoint::new(tx + 6.0, 12.0), CGSize::new(1.0, 22.0)),
            );
            toolbar.addSubview(&sep);
            tx += 13.0;
        }
        *self.ivars().tool_buttons.borrow_mut() = tool_btns;

        // Group 4: Colors + Size + 1x
        let mut sx = tx;
        let mut swatches = Vec::new();
        for sw in SwatchColor::ALL {
            let btn = ShotSwatchButton::new(
                mtm,
                CGRect::new(CGPoint::new(sx, 12.0), CGSize::new(22.0, 22.0)),
                sw,
                sw == self.ivars().selected_swatch.get(),
                self,
                sel!(onSwatchClicked:),
            );
            toolbar.addSubview(&btn);
            swatches.push(btn);
            sx += 24.0;
        }
        *self.ivars().swatch_buttons.borrow_mut() = swatches;

        let size_btn = ShotPillButton::new(
            mtm,
            CGRect::new(CGPoint::new(sx + 4.0, 9.0), CGSize::new(28.0, 28.0)),
            self.ivars().stroke_size.get().label(),
            "Stroke / Mosaic Size: S / M / L ([ or ])",
            0,
            false,
            self,
            sel!(onSizeClicked:),
        );
        toolbar.addSubview(&size_btn);
        *self.ivars().size_btn.borrow_mut() = Some(size_btn);

        let scale_1x_btn = ShotPillButton::new(
            mtm,
            CGRect::new(CGPoint::new(sx + 36.0, 9.0), CGSize::new(32.0, 28.0)),
            "1x",
            "Retina 1x preset: half-size output for Slack / GitHub (X)",
            0,
            false,
            self,
            sel!(onScale1xClicked:),
        );
        toolbar.addSubview(&scale_1x_btn);
        *self.ivars().scale_1x_btn.borrow_mut() = Some(scale_1x_btn);

        // Group 5 (right-aligned): | [OCR, Auto, Undo, Clear]
        let right_sep = make_toolbar_sep(
            mtm,
            CGRect::new(CGPoint::new(init_sz.width - 226.0, 12.0), CGSize::new(1.0, 22.0)),
        );
        toolbar.addSubview(&right_sep);
        *self.ivars().right_toolbar_sep.borrow_mut() = Some(right_sep);

        let ocr_btn = ShotPillButton::new_icon_title(
            mtm,
            CGRect::new(CGPoint::new(init_sz.width - 218.0, 9.0), CGSize::new(72.0, 28.0)),
            "text.viewfinder",
            " OCR",
            "Run Apple Vision OCR for partial copy & fluorescent highlight (⌘O / O; ⇧⌘O copies all)",
            0,
            Some(NSColor::colorWithCalibratedWhite_alpha(0.92, 0.78)),
            self,
            sel!(onOcrClicked:),
        );
        toolbar.addSubview(&ocr_btn);
        *self.ivars().ocr_btn.borrow_mut() = Some(ocr_btn);

        let auto_ocr_btn = ShotPillButton::new(
            mtm,
            CGRect::new(CGPoint::new(init_sz.width - 142.0, 9.0), CGSize::new(44.0, 28.0)),
            "Auto",
            "Auto-run OCR when opening screenshots (default: OFF)",
            0,
            false,
            self,
            sel!(onAutoOcrToggleClicked:),
        );
        toolbar.addSubview(&auto_ocr_btn);
        *self.ivars().auto_ocr_btn.borrow_mut() = Some(auto_ocr_btn);

        let undo_btn = ShotPillButton::new_icon(
            mtm,
            CGRect::new(CGPoint::new(init_sz.width - 95.0, 9.0), CGSize::new(30.0, 28.0)),
            "arrow.uturn.backward",
            "Undo last edit (⌘Z)",
            0,
            None,
            self,
            sel!(onUndoClicked:),
        );
        toolbar.addSubview(&undo_btn);
        *self.ivars().undo_btn.borrow_mut() = Some(undo_btn);

        let clear_btn = ShotPillButton::new(
            mtm,
            CGRect::new(CGPoint::new(init_sz.width - 60.0, 9.0), CGSize::new(48.0, 28.0)),
            "Clear",
            "Reset all annotations and crops",
            0,
            false,
            self,
            sel!(onClearClicked:),
        );
        toolbar.addSubview(&clear_btn);
        *self.ivars().clear_btn.borrow_mut() = Some(clear_btn);

        root.addSubview(&toolbar);
        *self.ivars().toolbar_view.borrow_mut() = Some(toolbar);

        let toolbar_div = make_hairline(
            mtm,
            CGRect::new(
                CGPoint::new(0.0, init_sz.height - TOOLBAR_H - 1.0),
                CGSize::new(init_sz.width, 1.0),
            ),
        );
        root.addSubview(&toolbar_div);
        *self.ivars().toolbar_div.borrow_mut() = Some(toolbar_div);

        // === Center Interactive Retina Canvas ===
        let canvas = ScreenshotCanvasView::new(
            mtm,
            CGRect::new(
                CGPoint::new(0.0, BOTTOM_BAR_H + 1.0),
                CGSize::new(init_sz.width, (init_sz.height - TOOLBAR_H - BOTTOM_BAR_H - 2.0).max(100.0)),
            ),
            self,
            sel!(onCanvasChanged:),
        );
        root.addSubview(&canvas);
        *self.ivars().canvas.borrow_mut() = Some(canvas);

        // === Bottom Action Bar ===
        let bottom_div = make_hairline(
            mtm,
            CGRect::new(CGPoint::new(0.0, BOTTOM_BAR_H), CGSize::new(init_sz.width, 1.0)),
        );
        root.addSubview(&bottom_div);
        *self.ivars().bottom_div.borrow_mut() = Some(bottom_div);

        let bottom = NSView::initWithFrame(
            mtm.alloc(),
            CGRect::new(CGPoint::new(0.0, 0.0), CGSize::new(init_sz.width, BOTTOM_BAR_H)),
        );
        bottom.setWantsLayer(true);
        if let Some(l) = bottom.layer() {
            let bg = NSColor::colorWithSRGBRed_green_blue_alpha(0.052, 0.058, 0.078, 0.98).CGColor();
            l.setBackgroundColor(Some(&bg));
        }

        let dims_lbl = make_label(
            mtm,
            "Auto-del 7d",
            CGRect::new(CGPoint::new(14.0, 15.0), CGSize::new(260.0, 16.0)),
            NSFont::monospacedDigitSystemFontOfSize_weight(11.5, 0.22),
            NSColor::colorWithCalibratedWhite_alpha(0.95, 0.84),
        );
        dims_lbl.setUsesSingleLineMode(true);
        dims_lbl.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
        bottom.addSubview(&dims_lbl);
        *self.ivars().dims_lbl.borrow_mut() = Some(dims_lbl);

        let delete_btn = ShotPillButton::new_icon_title(
            mtm,
            CGRect::new(CGPoint::new(0.0, 8.0), CGSize::new(56.0, 30.0)),
            "trash",
            " ⌫",
            "Discard without saving anywhere (⌫ / ⌘⌫ / ⌘D)",
            0,
            Some(NSColor::colorWithSRGBRed_green_blue_alpha(1.0, 0.56, 0.54, 0.96)),
            self,
            sel!(onDeleteShotClicked:),
        );
        delete_btn.set_danger(true);
        bottom.addSubview(&delete_btn);
        *self.ivars().delete_btn.borrow_mut() = Some(delete_btn);

        let save_btn = ShotPillButton::new(
            mtm,
            CGRect::new(CGPoint::new(0.0, 8.0), CGSize::new(74.0, 30.0)),
            "Save ⌘S",
            "Save PNG to Desktop / chosen folder (⌘S)",
            0,
            false,
            self,
            sel!(onSaveClicked:),
        );
        bottom.addSubview(&save_btn);
        *self.ivars().save_btn.borrow_mut() = Some(save_btn);

        let pin_btn = ShotPillButton::new(
            mtm,
            CGRect::new(CGPoint::new(0.0, 8.0), CGSize::new(66.0, 30.0)),
            "Pin ⌘P",
            "Pin floating screenshot above all windows (⌘P)",
            0,
            false,
            self,
            sel!(onPinClicked:),
        );
        bottom.addSubview(&pin_btn);
        *self.ivars().pin_btn.borrow_mut() = Some(pin_btn);

        let copy_close_btn = ShotPillButton::new(
            mtm,
            CGRect::new(CGPoint::new(0.0, 8.0), CGSize::new(92.0, 30.0)),
            "Copy ↩",
            "Copy to clipboard and close (↩ or ⌘C; ⇧⌘C keeps open)",
            0,
            true,
            self,
            sel!(onCopyCloseClicked:),
        );
        bottom.addSubview(&copy_close_btn);
        *self.ivars().copy_close_btn.borrow_mut() = Some(copy_close_btn);

        root.addSubview(&bottom);
        *self.ivars().bottom_view.borrow_mut() = Some(bottom);

        self.ivars().window.setContentView(Some(&root));
        *self.ivars().root_view.borrow_mut() = Some(root);
        self.layout_subviews();
    }

    fn layout_subviews(&self) {
        let sz = self
            .ivars()
            .window
            .contentRectForFrameRect(self.ivars().window.frame())
            .size;
        let w = sz.width.max(MIN_WIN_W);
        let h = sz.height.max(MIN_WIN_H);

        if let Some(root) = self.ivars().root_view.borrow().as_ref() {
            root.setFrame(CGRect::new(CGPoint::new(0.0, 0.0), CGSize::new(w, h)));
        }
        if let Some(tb) = self.ivars().toolbar_view.borrow().as_ref() {
            tb.setFrame(CGRect::new(
                CGPoint::new(0.0, h - TOOLBAR_H),
                CGSize::new(w, TOOLBAR_H),
            ));
        }
        if let Some(td) = self.ivars().toolbar_div.borrow().as_ref() {
            td.setFrame(CGRect::new(
                CGPoint::new(0.0, h - TOOLBAR_H - 1.0),
                CGSize::new(w, 1.0),
            ));
        }
        let mut trx = w - 12.0;
        let clear_w = 48.0;
        trx -= clear_w;
        if let Some(clear_btn) = self.ivars().clear_btn.borrow().as_ref() {
            clear_btn.setFrame(CGRect::new(
                CGPoint::new(trx, 9.0),
                CGSize::new(clear_w, 28.0),
            ));
        }
        let undo_w = 30.0;
        trx -= undo_w + 5.0;
        if let Some(undo_btn) = self.ivars().undo_btn.borrow().as_ref() {
            undo_btn.setFrame(CGRect::new(
                CGPoint::new(trx, 9.0),
                CGSize::new(undo_w, 28.0),
            ));
        }
        let auto_w = 44.0;
        trx -= auto_w + 5.0;
        if let Some(auto_btn) = self.ivars().auto_ocr_btn.borrow().as_ref() {
            auto_btn.setFrame(CGRect::new(
                CGPoint::new(trx, 9.0),
                CGSize::new(auto_w, 28.0),
            ));
        }
        let ocr_w = 72.0;
        trx -= ocr_w + 4.0;
        if let Some(ocr_btn) = self.ivars().ocr_btn.borrow().as_ref() {
            ocr_btn.setFrame(CGRect::new(
                CGPoint::new(trx, 9.0),
                CGSize::new(ocr_w, 28.0),
            ));
        }
        trx -= 7.0;
        if let Some(sep) = self.ivars().right_toolbar_sep.borrow().as_ref() {
            sep.setFrame(CGRect::new(
                CGPoint::new(trx, 12.0),
                CGSize::new(1.0, 22.0),
            ));
        }

        let canvas_h = (h - TOOLBAR_H - BOTTOM_BAR_H - 2.0).max(80.0);
        if let Some(canvas) = self.ivars().canvas.borrow().as_ref() {
            canvas.setFrame(CGRect::new(
                CGPoint::new(0.0, BOTTOM_BAR_H + 1.0),
                CGSize::new(w, canvas_h),
            ));
            canvas.position_ocr_floating_bar();
            canvas.setNeedsDisplay(true);
        }

        if let Some(bd) = self.ivars().bottom_div.borrow().as_ref() {
            bd.setFrame(CGRect::new(
                CGPoint::new(0.0, BOTTOM_BAR_H),
                CGSize::new(w, 1.0),
            ));
        }
        if let Some(bot) = self.ivars().bottom_view.borrow().as_ref() {
            bot.setFrame(CGRect::new(
                CGPoint::new(0.0, 0.0),
                CGSize::new(w, BOTTOM_BAR_H),
            ));
        }

        // Right-aligned bottom buttons
        let mut rx = w - 12.0;
        let cc_w = 92.0;
        rx -= cc_w;
        if let Some(b) = self.ivars().copy_close_btn.borrow().as_ref() {
            b.setFrame(CGRect::new(CGPoint::new(rx, 8.0), CGSize::new(cc_w, 30.0)));
        }

        let pin_w = 66.0;
        rx -= pin_w + 6.0;
        if let Some(b) = self.ivars().pin_btn.borrow().as_ref() {
            b.setFrame(CGRect::new(CGPoint::new(rx, 8.0), CGSize::new(pin_w, 30.0)));
        }

        let save_w = 74.0;
        rx -= save_w + 6.0;
        if let Some(b) = self.ivars().save_btn.borrow().as_ref() {
            b.setFrame(CGRect::new(CGPoint::new(rx, 8.0), CGSize::new(save_w, 30.0)));
        }

        if let Some(b) = self.ivars().delete_btn.borrow().as_ref() {
            if !b.isHidden() {
                let del_w = 56.0;
                rx -= del_w + 6.0;
                b.setFrame(CGRect::new(CGPoint::new(rx, 8.0), CGSize::new(del_w, 30.0)));
            }
        }

        let left_w = (rx - 24.0).max(120.0);
        if let Some(lbl) = self.ivars().dims_lbl.borrow().as_ref() {
            let lh = lbl.fittingSize().height;
            lbl.setFrame(CGRect::new(
                CGPoint::new(14.0, (BOTTOM_BAR_H - lh) * 0.5),
                CGSize::new(left_w, lh),
            ));
        }
    }

    fn select_tool(&self, tool: ToolKind) {
        if tool != ToolKind::OcrSelect {
            self.ivars().last_draw_tool.set(tool);
        }
        self.ivars().selected_tool.set(tool);
        for btn in self.ivars().tool_buttons.borrow().iter() {
            btn.set_selected(btn.tag_id() == tool.index());
        }
        if let Some(c) = self.ivars().canvas.borrow().as_ref() {
            c.set_tool(tool);
        }
        self.refresh_ocr_controls();
        self.refresh_status_label();
    }

    fn select_swatch(&self, swatch: SwatchColor) {
        self.ivars().selected_swatch.set(swatch);
        for sw in self.ivars().swatch_buttons.borrow().iter() {
            sw.set_selected(sw.color() == swatch);
        }
        if let Some(c) = self.ivars().canvas.borrow().as_ref() {
            c.set_swatch(swatch);
        }
    }

    fn select_stroke_size(&self, size: StrokeSize) {
        self.ivars().stroke_size.set(size);
        if let Some(b) = self.ivars().size_btn.borrow().as_ref() {
            b.set_label_text(size.label());
        }
        if let Some(c) = self.ivars().canvas.borrow().as_ref() {
            c.set_stroke_size(size);
        }
    }

    fn toggle_export_1x(&self) {
        let next = !self.ivars().export_1x.get();
        self.ivars().export_1x.set(next);
        if let Some(b) = self.ivars().scale_1x_btn.borrow().as_ref() {
            b.set_selected(next);
        }
        self.refresh_status_label();
    }

    fn sync_edits_to_vault(&self) {
        let shot_id = self.ivars().active_shot_id.borrow().clone();
        let Some(id) = shot_id else { return };
        let has_edits = self
            .ivars()
            .canvas
            .borrow()
            .as_ref()
            .map(|c| c.has_edits())
            .unwrap_or(false);
        if !has_edits {
            return;
        }
        let baked = self
            .ivars()
            .canvas
            .borrow()
            .as_ref()
            .and_then(|c| Some((c.bake_png_bytes(false)?, c.output_dimensions(false))));
        if let Some((png_bytes, (w, h))) = baked {
            if let Some(cb) = self.ivars().vault_saved_cb.borrow().as_ref() {
                cb(&id, png_bytes, w, h);
            }
        }
    }

    fn perform_delete_from_vault(&self) {
        let shot_id = self.ivars().active_shot_id.borrow_mut().take();
        if let Some(id) = shot_id {
            if let Some(cb) = self.ivars().vault_deleted_cb.borrow().as_ref() {
                cb(&id);
            }
        }
        // Explicitly do NOT sync edits back to vault when discarding!
        self.close_and_discard_inner(false);
    }

    fn perform_undo(&self) {
        if let Some(c) = self.ivars().canvas.borrow().as_ref() {
            let _ = c.undo();
        }
    }

    fn toggle_auto_ocr(&self) {
        let next = !self.ivars().auto_ocr_enabled.get();
        self.ivars().auto_ocr_enabled.set(next);
        if let Some(cb) = self.ivars().auto_ocr_changed_cb.borrow().as_ref() {
            cb(next);
        }
        self.refresh_ocr_controls();
        if next && self.ivars().ocr_status.get() == OcrStatus::Idle {
            self.perform_ocr(false, false);
        }
    }

    fn trigger_or_toggle_ocr(&self) {
        match self.ivars().ocr_status.get() {
            OcrStatus::Scanning => {}
            OcrStatus::Ready(_) => {
                if self.ivars().selected_tool.get() == ToolKind::OcrSelect {
                    self.select_tool(self.ivars().last_draw_tool.get());
                } else {
                    self.select_tool(ToolKind::OcrSelect);
                }
            }
            OcrStatus::Idle | OcrStatus::Empty => {
                self.perform_ocr(true, false);
            }
        }
    }

    fn copy_selected_ocr_text(&self) -> bool {
        let Some(text) = self
            .ivars()
            .canvas
            .borrow()
            .as_ref()
            .and_then(|c| c.selected_ocr_text())
        else {
            return false;
        };
        let pb = NSPasteboard::generalPasteboard();
        pb.clearContents();
        let ns_text = NSString::from_str(&text);
        let _ = pb.setString_forType(&ns_text, unsafe { NSPasteboardTypeString });
        let chars = text.chars().count();
        *self.ivars().saved_note.borrow_mut() = Some(format!("✓ Copied text ({chars} chars)"));
        self.refresh_status_label();
        true
    }

    fn copy_all_ocr_text_or_run(&self) {
        if let Some(text) = self
            .ivars()
            .canvas
            .borrow()
            .as_ref()
            .and_then(|c| c.full_ocr_text())
        {
            let pb = NSPasteboard::generalPasteboard();
            pb.clearContents();
            let ns_text = NSString::from_str(&text);
            let _ = pb.setString_forType(&ns_text, unsafe { NSPasteboardTypeString });
            let lines = text.lines().count().max(1);
            *self.ivars().saved_note.borrow_mut() = Some(format!("✓ Copied all OCR ({lines} lines)"));
            self.refresh_status_label();
            return;
        }
        self.perform_ocr(false, true);
    }

    fn highlight_selected_ocr_text(&self) -> bool {
        let ok = self
            .ivars()
            .canvas
            .borrow()
            .as_ref()
            .map(|c| c.highlight_selected_ocr_text())
            .unwrap_or(false);
        if ok {
            *self.ivars().saved_note.borrow_mut() = Some("✓ Highlighted text".to_string());
            self.refresh_status_label();
        }
        ok
    }

    fn perform_ocr(&self, enter_select_mode: bool, copy_all_on_done: bool) {
        if self.ivars().ocr_status.get() == OcrStatus::Scanning {
            return;
        }
        // Bake current canvas at native Retina resolution (respecting active crop) for peak Vision accuracy.
        let payload = self.ivars().canvas.borrow().as_ref().and_then(|c| {
            let png = c.bake_png_bytes(false)?;
            let (crop, w, h) = c.current_crop_and_dims();
            Some((png, crop, w, h))
        });
        let Some((png, crop, img_w, img_h)) = payload else {
            return;
        };

        let generation = self.ivars().ocr_generation.get().wrapping_add(1);
        self.ivars().ocr_generation.set(generation);
        self.ivars().ocr_status.set(OcrStatus::Scanning);
        *self.ivars().saved_note.borrow_mut() = None;
        self.refresh_ocr_controls();
        self.refresh_status_label();

        let weak = SendWeakShot(Weak::new(self));
        std::thread::spawn(move || {
            let result = ocr_png_bytes_with_layout(&png, img_w, img_h, crop);
            let ctx = Box::into_raw(Box::new(OcrDoneEnvelope {
                ctrl: weak,
                generation,
                enter_select_mode,
                copy_all_on_done,
                result,
            })) as *mut c_void;
            unsafe {
                dispatch_async_f(&_dispatch_main_q as *const c_void, ctx, deliver_ocr_done);
            }
        });
    }

    fn handle_ocr_finished(
        &self,
        generation: u64,
        enter_select_mode: bool,
        copy_all_on_done: bool,
        result: Result<OcrLayout, String>,
    ) {
        if generation != self.ivars().ocr_generation.get() {
            return;
        }
        if !self.ivars().is_open.get() {
            self.ivars().ocr_status.set(OcrStatus::Idle);
            return;
        }

        match result {
            Ok(layout) => {
                let n = layout.lines.len();
                let full_text = if copy_all_on_done {
                    Some(layout.full_text())
                } else {
                    None
                };
                if let Some(c) = self.ivars().canvas.borrow().as_ref() {
                    c.set_ocr_layout(Some(layout));
                }
                self.ivars().ocr_status.set(OcrStatus::Ready(n));
                if let Some(text) = full_text {
                    let pb = NSPasteboard::generalPasteboard();
                    pb.clearContents();
                    let ns_text = NSString::from_str(&text);
                    let _ = pb.setString_forType(&ns_text, unsafe { NSPasteboardTypeString });
                    *self.ivars().saved_note.borrow_mut() =
                        Some(format!("✓ Copied all OCR ({n} lines)"));
                } else if enter_select_mode {
                    self.select_tool(ToolKind::OcrSelect);
                }
            }
            Err(_) => {
                if let Some(c) = self.ivars().canvas.borrow().as_ref() {
                    c.set_ocr_layout(None);
                }
                self.ivars().ocr_status.set(OcrStatus::Empty);
            }
        }
        self.refresh_ocr_controls();
        self.refresh_status_label();
    }

    fn refresh_ocr_controls(&self) {
        let status = self.ivars().ocr_status.get();
        let in_select = self.ivars().selected_tool.get() == ToolKind::OcrSelect;
        if let Some(btn) = self.ivars().ocr_btn.borrow().as_ref() {
            match status {
                OcrStatus::Idle => {
                    btn.set_success(false);
                    btn.set_selected(false);
                    btn.set_symbol("text.viewfinder");
                    btn.setContentTintColor(Some(&NSColor::colorWithCalibratedWhite_alpha(
                        0.92, 0.72,
                    )));
                    btn.set_label_text(" OCR");
                    btn.setToolTip(Some(&NSString::from_str(
                        "Not scanned yet — Run Vision OCR (⌘O / O; ⇧⌘O copies all)",
                    )));
                }
                OcrStatus::Scanning => {
                    btn.set_success(false);
                    btn.set_selected(true);
                    btn.set_symbol("text.viewfinder");
                    btn.setContentTintColor(Some(&NSColor::colorWithSRGBRed_green_blue_alpha(
                        0.36, 0.90, 0.96, 0.98,
                    )));
                    btn.set_label_text(" OCR…");
                    btn.setToolTip(Some(&NSString::from_str("Scanning text with Apple Vision…")));
                }
                OcrStatus::Ready(n) => {
                    btn.set_success(true);
                    btn.set_selected(in_select);
                    btn.set_symbol("checkmark.circle.fill");
                    btn.setContentTintColor(Some(&NSColor::colorWithSRGBRed_green_blue_alpha(
                        0.38, 0.96, 0.72, 0.98,
                    )));
                    btn.set_label_text(" OCR ✓");
                    btn.setToolTip(Some(&NSString::from_str(&format!(
                        "OCR ready ({n} lines) — click or press ⌘O to select text for partial copy (⌘C) or fluorescent highlight (H)"
                    ))));
                }
                OcrStatus::Empty => {
                    btn.set_success(false);
                    btn.set_selected(false);
                    btn.set_symbol("text.viewfinder");
                    btn.setContentTintColor(Some(&NSColor::colorWithCalibratedWhite_alpha(
                        0.85, 0.45,
                    )));
                    btn.set_label_text(" OCR 0");
                    btn.setToolTip(Some(&NSString::from_str(
                        "No text detected — click or press ⌘O to rescan",
                    )));
                }
            }
        }
        if let Some(ab) = self.ivars().auto_ocr_btn.borrow().as_ref() {
            let on = self.ivars().auto_ocr_enabled.get();
            ab.set_selected(on);
            ab.setToolTip(Some(&NSString::from_str(if on {
                "Auto OCR: ON (automatically scans new shots; click to turn OFF)"
            } else {
                "Auto OCR: OFF (default; click to auto-scan new shots)"
            })));
        }
    }

    fn perform_copy(&self, close_after: bool) {
        self.sync_edits_to_vault();
        let downscale = self.ivars().export_1x.get();
        let rep = self
            .ivars()
            .canvas
            .borrow()
            .as_ref()
            .and_then(|c| c.bake_bitmap_rep(downscale));
        let Some(rep) = rep else {
            return;
        };
        if write_bitmap_to_pasteboard(&rep) {
            if let Some(cb) = self.ivars().vault_copied_cb.borrow().as_ref() {
                cb();
            }
            if close_after {
                self.close_and_discard_inner(false);
            } else {
                *self.ivars().saved_note.borrow_mut() = Some(if downscale {
                    "✓ Copied (1x)".to_string()
                } else {
                    "✓ Copied".to_string()
                });
                self.refresh_status_label();
            }
        }
    }

    fn perform_save(&self, mtm: MainThreadMarker) {
        self.sync_edits_to_vault();
        let downscale = self.ivars().export_1x.get();
        let png_bytes = self
            .ivars()
            .canvas
            .borrow()
            .as_ref()
            .and_then(|c| c.bake_png_bytes(downscale));
        let Some(png_bytes) = png_bytes else {
            return;
        };

        self.ivars().modal_active.set(true);
        let saved_name = save_png_with_dialog(mtm, &png_bytes);
        self.ivars().modal_active.set(false);

        if let Some(fname) = saved_name {
            *self.ivars().saved_note.borrow_mut() = Some(format!("✓ Saved {fname}"));
            self.refresh_status_label();
        }
    }

    fn perform_pin(&self, mtm: MainThreadMarker) {
        self.sync_edits_to_vault();
        let rep = self
            .ivars()
            .canvas
            .borrow()
            .as_ref()
            .and_then(|c| c.bake_bitmap_rep(false));
        let Some(rep) = rep else {
            return;
        };

        let img = bitmap_rep_to_image(&rep);
        let img_sz = rep.size();
        let vis = active_screen_visible_frame(mtm);
        let max_w = (vis.size.width * 0.62).max(200.0);
        let max_h = (vis.size.height * 0.62).max(140.0);
        let fit = (max_w / img_sz.width.max(1.0))
            .min(max_h / img_sz.height.max(1.0))
            .min(1.0);
        let win_w = (img_sz.width * fit).max(120.0).round();
        let win_h = (img_sz.height * fit).max(72.0).round();

        let existing = self.ivars().pinned_windows.borrow().len();
        let cascade = (existing % 6) as f64 * 24.0;
        let x = (vis.origin.x + (vis.size.width - win_w) * 0.5 + cascade)
            .clamp(vis.origin.x + 12.0, (vis.origin.x + vis.size.width - win_w - 12.0).max(vis.origin.x));
        let y = (vis.origin.y + (vis.size.height - win_h) * 0.5 - cascade)
            .clamp(vis.origin.y + 12.0, (vis.origin.y + vis.size.height - win_h - 12.0).max(vis.origin.y));

        let pin_rect = CGRect::new(CGPoint::new(x.round(), y.round()), CGSize::new(win_w, win_h));
        let pin_win = PinnedShotWindow::new(mtm, pin_rect, img, self, sel!(onPinnedClosed:));
        pin_win.makeKeyAndOrderFront(None);
        self.ivars().pinned_windows.borrow_mut().push(pin_win);

        // Close editor immediately so original RGBA buffers & local key monitor are freed.
        self.close_and_discard();
    }

    fn refresh_status_label(&self) {
        let Some(lbl) = self.ivars().dims_lbl.borrow().as_ref().cloned() else {
            return;
        };
        if let Some(sel_txt) = self
            .ivars()
            .canvas
            .borrow()
            .as_ref()
            .and_then(|c| c.selected_ocr_text())
        {
            let chars = sel_txt.chars().count();
            lbl.setStringValue(&NSString::from_str(&format!(
                "Selected {chars} chars · ⌘C Copy Text · H Highlight · Esc Clear"
            )));
            return;
        }
        let downscale = self.ivars().export_1x.get();
        let (w, h) = self
            .ivars()
            .canvas
            .borrow()
            .as_ref()
            .map(|c| c.output_dimensions(downscale))
            .unwrap_or((0, 0));
        let ocr_tag = match self.ivars().ocr_status.get() {
            OcrStatus::Idle => "OCR Off (⌘O)".to_string(),
            OcrStatus::Scanning => "OCR scanning…".to_string(),
            OcrStatus::Ready(n) => {
                if self.ivars().selected_tool.get() == ToolKind::OcrSelect {
                    format!("✓ OCR ({n}) — drag to copy/mark")
                } else {
                    format!("✓ OCR ({n})")
                }
            }
            OcrStatus::Empty => "OCR (0)".to_string(),
        };
        let default_note = if self.ivars().active_shot_id.borrow().is_some() {
            format!(
                "{ocr_tag} · Auto-del {}",
                format_retention_label(self.ivars().retention_hours.get())
            )
        } else {
            ocr_tag
        };
        let suffix = self
            .ivars()
            .saved_note
            .borrow()
            .clone()
            .unwrap_or(default_note);
        let scale_tag = if downscale { " (1x)" } else { "" };
        let text = if w > 0 && h > 0 {
            format!("{w} × {h}{scale_tag} · {suffix}")
        } else {
            suffix
        };
        lbl.setStringValue(&NSString::from_str(&text));
    }

    fn close_and_discard(&self) {
        self.close_and_discard_inner(true);
    }

    fn close_and_discard_inner(&self, sync_vault: bool) {
        if sync_vault {
            self.sync_edits_to_vault();
        }
        self.cleanup_on_close();
        self.ivars().window.orderOut(None);
    }

    fn cleanup_on_close(&self) {
        self.ivars().is_open.set(false);
        self.ivars().ocr_status.set(OcrStatus::Idle);
        self.ivars()
            .ocr_generation
            .set(self.ivars().ocr_generation.get().wrapping_add(1));
        self.stop_key_monitor();
        *self.ivars().saved_note.borrow_mut() = None;
        *self.ivars().active_shot_id.borrow_mut() = None;
        if let Some(c) = self.ivars().canvas.borrow().as_ref() {
            c.clear_memory();
        }
    }

    fn field_editor_has_marked_text(&self) -> bool {
        let Some(resp) = self.ivars().window.firstResponder() else {
            return false;
        };
        let has_sel: bool = unsafe { msg_send![&*resp, respondsToSelector: sel!(hasMarkedText)] };
        if !has_sel {
            return false;
        }
        unsafe { msg_send![&*resp, hasMarkedText] }
    }

    fn start_key_monitor(&self) {
        self.stop_key_monitor();
        let weak = Weak::new(self);
        let block = RcBlock::new(move |ev_ptr: NonNull<NSEvent>| -> *mut NSEvent {
            let ev = unsafe { ev_ptr.as_ref() };
            if ev.r#type() != NSEventType::KeyDown {
                return ev_ptr.as_ptr();
            }
            let Some(ctrl) = weak.load() else {
                return ev_ptr.as_ptr();
            };
            if !ctrl.ivars().is_open.get() || ctrl.ivars().modal_active.get() {
                return ev_ptr.as_ptr();
            }

            let mtm = MainThreadMarker::from(&*ctrl);

            // Only intercept key events targeted at our editor window!
            let Some(ev_win) = ev.window(mtm) else {
                return ev_ptr.as_ptr();
            };
            if Retained::as_ptr(&ev_win) != Retained::as_ptr(&ctrl.ivars().window) {
                return ev_ptr.as_ptr();
            }

            // Never intercept while Japanese IME composition is active!
            if ctrl.field_editor_has_marked_text() {
                return ev_ptr.as_ptr();
            }

            let kc = ev.keyCode();
            let flags = ev.modifierFlags();
            let cmd = flags.contains(NSEventModifierFlags::Command);
            let shift = flags.contains(NSEventModifierFlags::Shift);
            let opt = flags.contains(NSEventModifierFlags::Option);
            let ctrl_key = flags.contains(NSEventModifierFlags::Control);

            let canvas = ctrl.ivars().canvas.borrow().clone();
            let text_editing = canvas.as_ref().map(|c| c.is_text_editing()).unwrap_or(false);

            // When inline Text field is focused, only handle Return (commit) and Esc (cancel);
            // let every other key pass straight through for normal typing and text editing.
            if text_editing {
                if kc == 36 || kc == 76 {
                    if let Some(c) = canvas.as_ref() {
                        let _ = c.commit_inline_text();
                    }
                    return std::ptr::null_mut();
                }
                if kc == 53 {
                    if let Some(c) = canvas.as_ref() {
                        c.cancel_inline_text();
                    }
                    return std::ptr::null_mut();
                }
                return ev_ptr.as_ptr();
            }

            // Esc: cancel active drag -> clear OCR text selection -> close editor cleanly.
            if kc == 53 {
                if let Some(c) = canvas.as_ref() {
                    if c.cancel_active_drag() || c.clear_ocr_selection() {
                        return std::ptr::null_mut();
                    }
                }
                ctrl.close_and_discard();
                return std::ptr::null_mut();
            }

            // Return / Enter: apply pending crop drag if active, else Copy & Close.
            if !cmd && !opt && !ctrl_key && (kc == 36 || kc == 76) {
                if let Some(c) = canvas.as_ref() {
                    if c.commit_active_crop() {
                        return std::ptr::null_mut();
                    }
                }
                ctrl.perform_copy(true);
                return std::ptr::null_mut();
            }

            // Command shortcuts
            if cmd && !ctrl_key && !opt {
                match kc {
                    6 if !shift => {
                        // ⌘Z: Undo
                        ctrl.perform_undo();
                        return std::ptr::null_mut();
                    }
                    1 => {
                        // ⌘S: Save…
                        ctrl.perform_save(mtm);
                        return std::ptr::null_mut();
                    }
                    35 => {
                        // ⌘P: Pin floating window
                        ctrl.perform_pin(mtm);
                        return std::ptr::null_mut();
                    }
                    31 if shift => {
                        // ⇧⌘O: Copy all recognized OCR text
                        ctrl.copy_all_ocr_text_or_run();
                        return std::ptr::null_mut();
                    }
                    31 => {
                        // ⌘O: Kick Vision OCR (or toggle OCR text-select mode once ready!)
                        ctrl.trigger_or_toggle_ocr();
                        return std::ptr::null_mut();
                    }
                    0 if !shift => {
                        // ⌘A: Select all recognized OCR text when OCR is ready
                        if matches!(ctrl.ivars().ocr_status.get(), OcrStatus::Ready(_)) {
                            if ctrl.ivars().selected_tool.get() != ToolKind::OcrSelect {
                                ctrl.select_tool(ToolKind::OcrSelect);
                            }
                            if let Some(c) = canvas.as_ref() {
                                c.select_all_ocr_text();
                            }
                            return std::ptr::null_mut();
                        }
                    }
                    8 if shift => {
                        // ⇧⌘C: Copy image (keep editor open)
                        ctrl.perform_copy(false);
                        return std::ptr::null_mut();
                    }
                    8 => {
                        // ⌘C: Partial-copy selected OCR text if any, else Copy image & Close
                        if ctrl.copy_selected_ocr_text() {
                            return std::ptr::null_mut();
                        }
                        ctrl.perform_copy(true);
                        return std::ptr::null_mut();
                    }
                    13 => {
                        // ⌘W: Close
                        ctrl.close_and_discard();
                        return std::ptr::null_mut();
                    }
                    2 | 51 | 117 => {
                        // ⌘D / ⌘⌫ / ⌘⌦: Discard & delete shot immediately (saved nowhere!)
                        ctrl.perform_delete_from_vault();
                        return std::ptr::null_mut();
                    }
                    _ => {}
                }
            }

            // Single-key shortcuts (no Cmd / Ctrl / Option)
            if !cmd && !ctrl_key && !opt {
                // ⌫ / ⌦: Keyboard-only instant discard without saving anywhere!
                if !shift && (kc == 51 || kc == 117) {
                    ctrl.perform_delete_from_vault();
                    return std::ptr::null_mut();
                }
                let ch = ev
                    .charactersIgnoringModifiers()
                    .map(|s| s.to_string().to_ascii_lowercase())
                    .unwrap_or_default();
                if ch == "[" {
                    let prev = ctrl.ivars().stroke_size.get().prev();
                    ctrl.select_stroke_size(prev);
                    return std::ptr::null_mut();
                }
                if ch == "]" {
                    let next = ctrl.ivars().stroke_size.get().next();
                    ctrl.select_stroke_size(next);
                    return std::ptr::null_mut();
                }
                if ch == "x" {
                    ctrl.toggle_export_1x();
                    return std::ptr::null_mut();
                }
                if kc == 31 || ch == "o" {
                    ctrl.trigger_or_toggle_ocr();
                    return std::ptr::null_mut();
                }
                // H while OCR text is selected -> stamp fluorescent marker directly on selected text!
                if (kc == 4 || ch == "h") && ctrl.highlight_selected_ocr_text() {
                    return std::ptr::null_mut();
                }
                let next_tool = match (kc, ch.as_str()) {
                    (18, _) | (0, _) | (_, "1" | "a") => Some(ToolKind::Arrow),
                    (19, _) | (15, _) | (_, "2" | "r") => Some(ToolKind::Rect),
                    (20, _) | (4, _) | (_, "3" | "h") => Some(ToolKind::Highlight),
                    (21, _) | (11, _) | (_, "4" | "b") => Some(ToolKind::Mosaic),
                    (23, _) | (17, _) | (_, "5" | "t") => Some(ToolKind::Text),
                    (22, _) | (8, _) | (_, "6" | "c") => Some(ToolKind::Crop),
                    (26, _) | (45, _) | (_, "7" | "n") => Some(ToolKind::Step),
                    (28, _) | (37, _) | (_, "8" | "l") => Some(ToolKind::Spotlight),
                    (25, _) | (40, _) | (_, "9" | "k") => Some(ToolKind::Redact),
                    _ => None,
                };
                if let Some(t) = next_tool {
                    ctrl.select_tool(t);
                    return std::ptr::null_mut();
                }
            }

            ev_ptr.as_ptr()
        });

        let mon = unsafe {
            NSEvent::addLocalMonitorForEventsMatchingMask_handler(NSEventMask::KeyDown, &block)
        };
        *self.ivars().local_key_monitor.borrow_mut() = mon;
    }

    fn stop_key_monitor(&self) {
        if let Some(m) = self.ivars().local_key_monitor.borrow_mut().take() {
            unsafe { NSEvent::removeMonitor(&m) };
        }
    }
}

// ============================================================================
// UI Helpers
// ============================================================================

fn active_screen_visible_frame(mtm: MainThreadMarker) -> CGRect {
    let mouse = NSEvent::mouseLocation();
    let screens = NSScreen::screens(mtm);
    let active = screens
        .iter()
        .find(|s| {
            let f = s.frame();
            mouse.x >= f.origin.x
                && mouse.x <= f.origin.x + f.size.width
                && mouse.y >= f.origin.y
                && mouse.y <= f.origin.y + f.size.height
        })
        .or_else(|| NSScreen::mainScreen(mtm));
    active
        .map(|s| s.visibleFrame())
        .unwrap_or_else(|| CGRect::new(CGPoint::new(0.0, 0.0), CGSize::new(1512.0, 944.0)))
}

fn make_hairline(mtm: MainThreadMarker, frame: CGRect) -> Retained<NSView> {
    let v = NSView::initWithFrame(mtm.alloc(), frame);
    v.setWantsLayer(true);
    if let Some(l) = v.layer() {
        let bg = NSColor::colorWithCalibratedWhite_alpha(1.0, 0.10).CGColor();
        l.setBackgroundColor(Some(&bg));
    }
    v
}

fn make_toolbar_sep(mtm: MainThreadMarker, frame: CGRect) -> Retained<NSView> {
    let v = NSView::initWithFrame(mtm.alloc(), frame);
    v.setWantsLayer(true);
    if let Some(l) = v.layer() {
        let bg = NSColor::colorWithCalibratedWhite_alpha(1.0, 0.12).CGColor();
        l.setBackgroundColor(Some(&bg));
    }
    v
}

fn make_label(
    mtm: MainThreadMarker,
    text: &str,
    frame: CGRect,
    font: Retained<NSFont>,
    color: Retained<NSColor>,
) -> Retained<NSTextField> {
    let l = NSTextField::initWithFrame(mtm.alloc(), frame);
    l.setStringValue(&NSString::from_str(text));
    l.setBezeled(false);
    l.setDrawsBackground(false);
    l.setEditable(false);
    l.setSelectable(false);
    l.setAlignment(NSTextAlignment::Left);
    l.setFont(Some(&font));
    l.setTextColor(Some(&color));
    l
}

// ============================================================================
// Unit Tests
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    fn is_under_temp_dir(path: &Path) -> bool {
        path.starts_with(std::env::temp_dir())
    }

    #[test]
    fn pixelate_rgba_block_averages_and_preserves_outside_pixels() {
        // 4x4 RGBA image: top-left 2x2 has known distinct colors; outside is sentinel (10, 20, 30, 255).
        let w = 4u32;
        let h = 4u32;
        let mut buf = vec![0u8; (w * h * 4) as usize];
        for px in buf.chunks_exact_mut(4) {
            px.copy_from_slice(&[10, 20, 30, 255]);
        }

        let set_px = |b: &mut [u8], x: u32, y: u32, rgba: [u8; 4]| {
            let off = ((y * w + x) * 4) as usize;
            b[off..off + 4].copy_from_slice(&rgba);
        };
        let get_px = |b: &[u8], x: u32, y: u32| -> [u8; 4] {
            let off = ((y * w + x) * 4) as usize;
            [b[off], b[off + 1], b[off + 2], b[off + 3]]
        };

        set_px(&mut buf, 0, 0, [0, 100, 200, 255]);
        set_px(&mut buf, 1, 0, [100, 100, 200, 255]);
        set_px(&mut buf, 0, 1, [200, 200, 100, 255]);
        set_px(&mut buf, 1, 1, [100, 0, 100, 255]);

        // Pixelate only the 2x2 top-left region with block_size = 2.
        pixelate_rgba_region(
            &mut buf,
            w,
            h,
            PixelRect {
                x: 0,
                y: 0,
                w: 2,
                h: 2,
            },
            2,
        );

        // Expected average: R=(0+100+200+100)/4=100, G=(100+100+200+0)/4=100, B=(200+200+100+100)/4=150, A=255
        for y in 0..2 {
            for x in 0..2 {
                assert_eq!(get_px(&buf, x, y), [100, 100, 150, 255]);
            }
        }
        // Outside region must remain completely untouched
        assert_eq!(get_px(&buf, 2, 0), [10, 20, 30, 255]);
        assert_eq!(get_px(&buf, 3, 3), [10, 20, 30, 255]);
    }

    #[test]
    fn pixelate_rgba_handles_partial_edge_blocks_and_out_of_bounds_clamping() {
        let mut buf = vec![200u8; 3 * 3 * 4];
        // Region extends past bounds (x=1..10, y=1..10) with block_size=2 on a 3x3 image -> clamps cleanly without panic.
        pixelate_rgba_region(
            &mut buf,
            3,
            3,
            PixelRect {
                x: 1,
                y: 1,
                w: 10,
                h: 10,
            },
            2,
        );
        assert_eq!(&buf[0..4], &[200, 200, 200, 200]);
    }

    #[test]
    fn crop_rect_normalization_clamping_and_buffer_slicing() {
        // Dragged bottom-right to top-left (inverted coordinates) + partially out of bounds
        let norm = normalize_img_rect(ImgPt::new(120.5, 90.0), ImgPt::new(-10.0, 20.0));
        assert!((norm.x - (-10.0)).abs() < 1e-6);
        assert!((norm.y - 20.0).abs() < 1e-6);
        assert!((norm.w - 130.5).abs() < 1e-6);
        assert!((norm.h - 70.0).abs() < 1e-6);

        let clamped = clamp_crop_rect(norm, 100, 80, 8).expect("valid crop");
        assert_eq!(
            clamped,
            PixelRect {
                x: 0,
                y: 20,
                w: 100,
                h: 60
            }
        );

        // Too-small crop rejected
        let tiny = normalize_img_rect(ImgPt::new(10.0, 10.0), ImgPt::new(13.0, 12.0));
        assert!(clamp_crop_rect(tiny, 100, 100, 8).is_none());

        // Verify crop_rgba_buffer extracts exact pixels
        let mut src = Vec::new();
        for y in 0..4u8 {
            for x in 0..4u8 {
                src.extend_from_slice(&[x, y, 42, 255]);
            }
        }
        let cropped = crop_rgba_buffer(
            &src,
            4,
            4,
            PixelRect {
                x: 1,
                y: 2,
                w: 2,
                h: 2,
            },
        );
        assert_eq!(cropped.len(), 2 * 2 * 4);
        assert_eq!(&cropped[0..4], &[1, 2, 42, 255]);
        assert_eq!(&cropped[4..8], &[2, 2, 42, 255]);
        assert_eq!(&cropped[8..12], &[1, 3, 42, 255]);
        assert_eq!(&cropped[12..16], &[2, 3, 42, 255]);
    }

    #[test]
    fn aspect_fit_and_view_to_image_coordinate_mapping() {
        let fit = compute_aspect_fit_rect(800.0, 600.0, 1600.0, 800.0, 20.0);
        // Available 760x560, 2:1 image -> draw_w=760, draw_h=380, centered vertically
        assert!((fit.size.width - 760.0).abs() < 1e-6);
        assert!((fit.size.height - 380.0).abs() < 1e-6);
        assert!((fit.origin.x - 20.0).abs() < 1e-6);
        assert!((fit.origin.y - 110.0).abs() < 1e-6);

        let center = view_to_image_pt(CGPoint::new(400.0, 300.0), fit, 1600.0, 800.0);
        assert!((center.x - 800.0).abs() < 1e-6);
        assert!((center.y - 400.0).abs() < 1e-6);

        // Out-of-bounds view points clamp cleanly to image edges
        let tl = view_to_image_pt(CGPoint::new(-50.0, -20.0), fit, 1600.0, 800.0);
        assert_eq!(tl, ImgPt::new(0.0, 0.0));
        let br = view_to_image_pt(CGPoint::new(999.0, 999.0), fit, 1600.0, 800.0);
        assert_eq!(br, ImgPt::new(1600.0, 800.0));
    }

    #[test]
    fn arrow_head_geometry_is_symmetric_and_rejects_degenerate_arrows() {
        assert!(compute_arrow_geometry(ImgPt::new(10.0, 10.0), ImgPt::new(11.0, 10.5), 4.0).is_none());

        // Horizontal arrow pointing right from (0, 50) to (100, 50)
        let g = compute_arrow_geometry(ImgPt::new(0.0, 50.0), ImgPt::new(100.0, 50.0), 4.0)
            .expect("valid horizontal arrow");
        assert_eq!(g.tip, ImgPt::new(100.0, 50.0));
        // Shaft ends behind the tip so rounded stroke never protrudes past tip
        assert!(g.shaft_end.x < g.tip.x && g.shaft_end.x > g.left.x);
        assert!((g.shaft_end.y - 50.0).abs() < 1e-6);
        // Wings are symmetric about y = 50 and have equal x behind tip
        assert!((g.left.x - g.right.x).abs() < 1e-6);
        assert!(g.left.x < g.tip.x);
        assert!(((g.left.y + g.right.y) * 0.5 - 50.0).abs() < 1e-6);
        let d_left = (g.tip.x - g.left.x).hypot(g.tip.y - g.left.y);
        let d_right = (g.tip.x - g.right.x).hypot(g.tip.y - g.right.y);
        assert!((d_left - d_right).abs() < 1e-6);
    }

    #[test]
    fn temp_path_safety_png_signature_and_raii_cleanup() {
        let p1 = unique_temp_capture_path();
        let p2 = unique_temp_capture_path();
        assert_ne!(p1, p2);
        assert!(is_under_temp_dir(&p1));
        assert_eq!(p1.extension().and_then(|e| e.to_str()), Some("png"));

        // Verify TempFileGuard deletes file unconditionally on drop
        {
            let _guard = TempFileGuard::new(p1.clone());
            fs::write(&p1, b"\x89PNG\r\n\x1a\ntest").expect("write temp file");
            assert!(p1.exists());
        }
        assert!(!p1.exists());

        // PNG signature validation
        assert!(is_valid_png_signature(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 0x00]));
        assert!(!is_valid_png_signature(b"not a png"));
        assert!(!is_valid_png_signature(b""));

        // Default filename format
        let name = default_save_filename_for_unix(1_700_000_000);
        assert!(name.starts_with("FeatherShot_"));
        assert!(name.ends_with(".png"));
    }

    #[test]
    fn document_pipeline_decodes_crops_mosaics_undoes_and_bakes_valid_png() {
        // Synthesize a 64x48 2x Retina bitmap -> PNG -> decode -> Mosaic + Vector + Text + Crop -> bake PNG
        let w = 64u32;
        let h = 48u32;
        let mut rgba = vec![0u8; (w * h * 4) as usize];
        for y in 0..h {
            for x in 0..w {
                let off = ((y * w + x) * 4) as usize;
                // Distinct top vs bottom color to verify row orientation is preserved
                rgba[off] = if y < h / 2 { 220 } else { 40 };
                rgba[off + 1] = 80;
                rgba[off + 2] = if x < w / 2 { 200 } else { 60 };
                rgba[off + 3] = 255;
            }
        }
        let rep = rgba_to_bitmap_rep(&rgba, w, h, CGSize::new(32.0, 24.0)).expect("rep");
        let props = NSDictionary::new();
        let png_data = unsafe {
            rep.representationUsingType_properties(NSBitmapImageFileType::PNG, &props)
        }
        .expect("png data");
        let png_bytes = png_data.to_vec();
        assert!(is_valid_png_signature(&png_bytes));

        let decoded = decode_png_to_rgba(&png_bytes).expect("decoded");
        assert_eq!((decoded.width, decoded.height), (w, h));
        // Top-left pixel (0,0) should still have high red (>180), bottom-left (0, h-1) low red (<80)
        assert!(decoded.rgba[0] > 180, "top row red was {}", decoded.rgba[0]);
        let bot_off = (((h - 1) * w) * 4) as usize;
        assert!(decoded.rgba[bot_off] < 80, "bottom row red was {}", decoded.rgba[bot_off]);

        let mut doc = CanvasDocument::empty();
        doc.load(decoded);
        doc.ops.push(EditOp::Mosaic {
            rect: ImgRect {
                x: 8.0,
                y: 8.0,
                w: 24.0,
                h: 24.0,
            },
            block_size: 8,
        });
        doc.ops.push(EditOp::Arrow {
            start: ImgPt::new(4.0, 4.0),
            end: ImgPt::new(50.0, 36.0),
            color: SwatchColor::CoralRed,
            stroke_width: 4.0,
        });
        doc.ops.push(EditOp::Text {
            anchor: ImgPt::new(10.0, 24.0),
            text: "Hello".to_string(),
            color: SwatchColor::Cyan,
            font_size: 16.0,
            unit: 1.0,
        });
        doc.ops.push(EditOp::Step {
            center: ImgPt::new(30.0, 20.0),
            number: 1,
            color: SwatchColor::CoralRed,
            radius: 10.0,
        });
        doc.ops.push(EditOp::Crop {
            rect: PixelRect {
                x: 8,
                y: 6,
                w: 40,
                h: 30,
            },
        });
        doc.rebuild_raster_cache();
        assert_eq!((doc.rendered_w, doc.rendered_h), (40, 30));

        let baked = doc.bake_png_bytes_scaled(false).expect("baked png");
        assert!(is_valid_png_signature(&baked));
        let baked_decoded = decode_png_to_rgba(&baked).expect("decode baked");
        assert_eq!((baked_decoded.width, baked_decoded.height), (40, 30));

        // 1x downscale preset produces half-resolution Retina output (20x15)
        let baked_1x = doc.bake_png_bytes_scaled(true).expect("baked 1x png");
        let baked_1x_dec = decode_png_to_rgba(&baked_1x).expect("decode 1x");
        assert_eq!((baked_1x_dec.width, baked_1x_dec.height), (20, 15));

        // Undo Crop -> dimensions restore cleanly to 64x48
        doc.ops.pop();
        doc.rebuild_raster_cache();
        assert_eq!((doc.rendered_w, doc.rendered_h), (64, 48));

        // Clear memory -> zero buffers retained
        doc.clear_memory();
        assert!(!doc.has_image());
        assert!(doc.orig_rgba.is_empty());
        assert!(doc.rendered_rgba.is_empty());
    }

    #[test]
    fn screenshot_vault_purges_expired_unpinned_and_protects_pinned() {
        let now = 1_800_000_000u64;
        let mk = |id: &str, age_hours: u64, pinned: bool| ShotItem {
            id: id.to_string(),
            file_name: format!("{id}.png"),
            media_kind: MediaKind::Image,
            thumb_file_name: None,
            duration_secs: None,
            file_size_bytes: 1024,
            content_hash: 0,
            pixel_hash_v2: true,
            width: 800,
            height: 600,
            capture_kind: "Area".to_string(),
            source_app: "Safari".to_string(),
            created_at_unix: now - age_hours * 3600,
            pinned,
            edited: false,
        };

        let mut store = ScreenshotStore {
            items: vec![
                mk("recent", 6, false),
                mk("expired_unpinned", 26, false),
                mk("old_but_pinned", 240, true),
            ],
            retention_hours: 24,
            max_unpinned: 80,
        };

        let purged = store.purge_expired_at(now, false);
        assert_eq!(purged, 1);
        let ids: Vec<&str> = store.items.iter().map(|i| i.id.as_str()).collect();
        assert!(ids.contains(&"recent"));
        assert!(ids.contains(&"old_but_pinned"));
        assert!(!ids.contains(&"expired_unpinned"));

        // Verify expiry label formatting
        let (lbl_pin, soon_pin) = format_expiry_label(&mk("p", 72, true), 24, now);
        assert_eq!(lbl_pin, "📌 Kept");
        assert!(!soon_pin);

        let (lbl_calm, soon_calm) = format_expiry_label(&mk("d", 6, false), 24, now);
        assert_eq!(lbl_calm, "18h left");
        assert!(!soon_calm);

        let (lbl_soon, soon_flag) = format_expiry_label(&mk("h", 22, false), 24, now);
        assert_eq!(lbl_soon, "2h left");
        assert!(soon_flag);

        let (lbl_days, soon_days) = format_expiry_label(&mk("w", 48, false), 168, now);
        assert_eq!(lbl_days, "5d left");
        assert!(!soon_days);
    }

    #[test]
    fn pixel_fingerprint_matches_reencoded_png_and_deduplicates_vault() {
        let w = 24u32;
        let h = 16u32;
        let mut rgba = vec![0u8; (w * h * 4) as usize];
        for y in 0..h {
            for x in 0..w {
                let off = ((y * w + x) * 4) as usize;
                rgba[off] = (x * 10) as u8;
                rgba[off + 1] = (y * 14) as u8;
                rgba[off + 2] = 180;
                rgba[off + 3] = 255;
            }
        }
        let rep1 = rgba_to_bitmap_rep(&rgba, w, h, CGSize::new(24.0, 16.0)).expect("rep1");
        let props = NSDictionary::new();
        let png1 = unsafe {
            rep1.representationUsingType_properties(NSBitmapImageFileType::PNG, &props)
        }
        .expect("png1")
        .to_vec();

        // Re-encode with different DPI metadata (2x Retina logical size) so raw PNG bytes differ!
        let rep2 = rgba_to_bitmap_rep(&rgba, w, h, CGSize::new(12.0, 8.0)).expect("rep2");
        let png2 = unsafe {
            rep2.representationUsingType_properties(NSBitmapImageFileType::PNG, &props)
        }
        .expect("png2")
        .to_vec();

        assert_ne!(png1, png2, "PNG bytes should differ due to pHYs DPI chunk");
        let fp1 = compute_image_fingerprint(&png1);
        let fp2 = compute_image_fingerprint(&png2);
        assert_eq!(fp1, fp2, "identical pixels must produce the exact same fingerprint");

        // Changing a single pixel must yield a different fingerprint
        let mut rgba_diff = rgba.clone();
        rgba_diff[0] = 255;
        let rep3 = rgba_to_bitmap_rep(&rgba_diff, w, h, CGSize::new(24.0, 16.0)).expect("rep3");
        let png3 = unsafe {
            rep3.representationUsingType_properties(NSBitmapImageFileType::PNG, &props)
        }
        .expect("png3")
        .to_vec();
        assert_ne!(fp1, compute_image_fingerprint(&png3));

        // Verify load-time deduplication keeps pinned/newest item and drops duplicate
        let mut store = ScreenshotStore {
            items: vec![
                ShotItem {
                    id: "pinned_orig".to_string(),
                    file_name: "a.png".to_string(),
                    media_kind: MediaKind::Image,
                    thumb_file_name: None,
                    duration_secs: None,
                    file_size_bytes: png1.len() as u64,
                    content_hash: fp1,
                    pixel_hash_v2: true,
                    width: w,
                    height: h,
                    capture_kind: "Area".to_string(),
                    source_app: "Safari".to_string(),
                    created_at_unix: 100,
                    pinned: true,
                    edited: false,
                },
                ShotItem {
                    id: "dup_copy".to_string(),
                    file_name: "b.png".to_string(),
                    media_kind: MediaKind::Image,
                    thumb_file_name: None,
                    duration_secs: None,
                    file_size_bytes: png2.len() as u64,
                    content_hash: fp2,
                    pixel_hash_v2: true,
                    width: w,
                    height: h,
                    capture_kind: "Copied".to_string(),
                    source_app: "TachyonHub".to_string(),
                    created_at_unix: 105,
                    pinned: false,
                    edited: false,
                },
            ],
            retention_hours: 24,
            max_unpinned: 80,
        };
        store.sort_pinned_first();
        assert_eq!(store.deduplicate_images(false), 1);
        assert_eq!(store.items.len(), 1);
        assert_eq!(store.items[0].id, "pinned_orig");
    }

    #[test]
    fn redact_rgba_overwrites_region_opaquely_and_clamps_bounds() {
        let w = 6u32;
        let h = 4u32;
        let mut buf = vec![240u8; (w * h * 4) as usize];
        redact_rgba_region(
            &mut buf,
            w,
            h,
            PixelRect {
                x: 2,
                y: 1,
                w: 3,
                h: 2,
            },
            [12, 16, 22, 128], // alpha forced opaque to 255
        );
        let px = |b: &[u8], x: u32, y: u32| -> [u8; 4] {
            let off = ((y * w + x) * 4) as usize;
            [b[off], b[off + 1], b[off + 2], b[off + 3]]
        };
        for y in 1..3 {
            for x in 2..5 {
                assert_eq!(px(&buf, x, y), [12, 16, 22, 255]);
            }
        }
        assert_eq!(px(&buf, 0, 0), [240, 240, 240, 240]);
        assert_eq!(px(&buf, 5, 3), [240, 240, 240, 240]);

        // Out-of-bounds clamp without panic
        redact_rgba_region(
            &mut buf,
            w,
            h,
            PixelRect {
                x: 4,
                y: 3,
                w: 50,
                h: 50,
            },
            [0, 0, 0, 255],
        );
        assert_eq!(px(&buf, 5, 3), [0, 0, 0, 255]);
    }

    #[test]
    fn spotlight_and_redact_bake_cleanly_into_png_and_undo() {
        // Create a bright uniform 80x60 image (240, 240, 240, 255)
        let w = 80u32;
        let h = 60u32;
        let mut rgba = vec![0u8; (w * h * 4) as usize];
        for px in rgba.chunks_exact_mut(4) {
            px.copy_from_slice(&[240, 240, 240, 255]);
        }

        let mut doc = CanvasDocument::empty();
        doc.load(DecodedImage {
            rgba,
            width: w,
            height: h,
            dpi_scale: 1.0,
        });

        // Apply Spotlight on center box [25..55, 18..42]
        doc.ops.push(EditOp::Spotlight {
            rect: ImgRect {
                x: 25.0,
                y: 18.0,
                w: 30.0,
                h: 24.0,
            },
        });
        let baked_spot = doc.bake_png_bytes_scaled(false).expect("baked spotlight");
        let dec_spot = decode_png_to_rgba(&baked_spot).expect("decoded spotlight");
        let get_rgb = |d: &DecodedImage, x: u32, y: u32| -> (u8, u8, u8) {
            let off = ((y * d.width + x) * 4) as usize;
            (d.rgba[off], d.rgba[off + 1], d.rgba[off + 2])
        };

        // Center pixel inside spotlight stays bright (> 220); corner outside spotlight is dimmed (~105)
        let inside = get_rgb(&dec_spot, 40, 30);
        let outside = get_rgb(&dec_spot, 4, 4);
        assert!(
            inside.0 > 220 && inside.1 > 220 && inside.2 > 220,
            "spotlight interior should remain bright, got {:?}",
            inside
        );
        assert!(
            outside.0 < 150 && outside.1 < 150 && outside.2 < 150,
            "spotlight exterior should be dimmed by 56% scrim, got {:?}",
            outside
        );

        // Apply Redact over [30..50, 22..38] with Obsidian Ink (dark solid mask)
        doc.ops.push(EditOp::Redact {
            rect: ImgRect {
                x: 30.0,
                y: 22.0,
                w: 20.0,
                h: 16.0,
            },
            color: SwatchColor::Obsidian,
        });
        doc.rebuild_raster_cache();
        let baked_red = doc.bake_png_bytes_scaled(false).expect("baked redact");
        let dec_red = decode_png_to_rgba(&baked_red).expect("decoded redact");
        let redacted_px = get_rgb(&dec_red, 40, 30);
        assert!(
            redacted_px.0 < 40 && redacted_px.1 < 40 && redacted_px.2 < 45,
            "redacted interior should be dark opaque mask, got {:?}",
            redacted_px
        );

        // Undo Redact -> interior restores bright spotlight pixels
        doc.ops.pop();
        doc.rebuild_raster_cache();
        let baked_after_undo = doc.bake_png_bytes_scaled(false).expect("baked undo");
        let dec_undo = decode_png_to_rgba(&baked_after_undo).expect("decoded undo");
        let restored = get_rgb(&dec_undo, 40, 30);
        assert!(
            restored.0 > 220,
            "undoing redact should restore original bright pixels, got {:?}",
            restored
        );
    }

    #[test]
    fn ocr_png_bytes_smoke_test_blank_and_text_images() {
        // 1. Empty bytes returns Err("No text detected") without panicking
        let err_empty = ocr_png_bytes(&[]).expect_err("empty bytes must return Err");
        assert_eq!(err_empty, "No text detected");

        // 2. Solid blank PNG image returns Err("No text detected") cleanly without panicking
        let w = 160u32;
        let h = 80u32;
        let blank_rgba = vec![255u8; (w * h * 4) as usize];
        let rep = rgba_to_bitmap_rep(&blank_rgba, w, h, CGSize::new(w as f64, h as f64))
            .expect("blank rep");
        let props = NSDictionary::new();
        let blank_png = unsafe {
            rep.representationUsingType_properties(NSBitmapImageFileType::PNG, &props)
        }
        .expect("blank png")
        .to_vec();
        let err_blank = ocr_png_bytes(&blank_png).expect_err("blank image has no text");
        assert_eq!(err_blank, "No text detected");

        // 3. Rendered crisp text image is recognized offline via Apple Vision
        let tw = 420u32;
        let th = 120u32;
        let white_rgba = vec![255u8; (tw * th * 4) as usize];
        let text_rep = rgba_to_bitmap_rep(&white_rgba, tw, th, CGSize::new(tw as f64, th as f64))
            .expect("text rep");
        if let Some(ctx) = NSGraphicsContext::graphicsContextWithBitmapImageRep(&text_rep) {
            NSGraphicsContext::saveGraphicsState_class();
            NSGraphicsContext::setCurrentContext(Some(&ctx));
            let font = NSFont::systemFontOfSize_weight(42.0, 0.3);
            let fg = NSColor::blackColor();
            let attr = make_attributed_string("FEATHERHUB 2026", &font, &fg);
            attr.drawInRect(CGRect::new(
                CGPoint::new(24.0, 32.0),
                CGSize::new(372.0, 60.0),
            ));
            ctx.flushGraphics();
            NSGraphicsContext::restoreGraphicsState_class();

            let text_png = unsafe {
                text_rep.representationUsingType_properties(NSBitmapImageFileType::PNG, &props)
            }
            .expect("text png")
            .to_vec();
            let recognized = ocr_png_bytes(&text_png).expect("Vision OCR should read crisp text");
            let upper = recognized.to_ascii_uppercase();
            assert!(
                upper.contains("FEATHERHUB") || upper.contains("2026"),
                "expected Vision OCR to recognize rendered text, got: {recognized:?}"
            );

            // Structured Vision OCR layout returns real per-token bounding boxes
            let layout = ocr_png_bytes_with_layout(
                &text_png,
                tw,
                th,
                PixelRect {
                    x: 0,
                    y: 0,
                    w: tw,
                    h: th,
                },
            )
            .expect("Vision OCR layout");
            assert!(!layout.lines.is_empty());
            assert!(!layout.lines[0].tokens.is_empty());
            let sel = layout.select_all().expect("select all OCR tokens");
            let sel_text = layout.selected_text(sel);
            assert!(sel_text.to_ascii_uppercase().contains("FEATHERHUB") || sel_text.contains("2026"));
            let rects = layout.selected_line_rects(sel);
            assert!(!rects.is_empty());
        }
    }

    #[test]
    fn ocr_token_splitting_partial_selection_and_highlighter_snapping() {
        // Mixed Japanese + English splits Japanese per-char and English per-word with exact UTF-16 ranges
        let toks = split_ocr_tokens("蛍光マーカー test 123");
        let texts: Vec<&str> = toks.iter().map(|(t, _, _)| t.as_str()).collect();
        assert_eq!(texts, vec!["蛍", "光", "マ", "ー", "カ", "ー", " ", "test", " ", "123"]);
        assert_eq!(toks[0].1, 0);
        assert_eq!(toks[7], ("test".to_string(), 7, 4));

        // Partial selection extracts exact substring and produces merged line rect
        let lay = OcrLayout {
            lines: vec![
                OcrLine {
                    text: "Hello world!".to_string(),
                    rect: ImgRect { x: 10.0, y: 20.0, w: 200.0, h: 24.0 },
                    tokens: vec![
                        OcrToken { text: "Hello".into(), rect: ImgRect { x: 10.0, y: 20.0, w: 80.0, h: 24.0 } },
                        OcrToken { text: " ".into(), rect: ImgRect { x: 90.0, y: 20.0, w: 12.0, h: 24.0 } },
                        OcrToken { text: "world!".into(), rect: ImgRect { x: 102.0, y: 20.0, w: 108.0, h: 24.0 } },
                    ],
                },
                OcrLine {
                    text: "蛍光".to_string(),
                    rect: ImgRect { x: 10.0, y: 60.0, w: 60.0, h: 24.0 },
                    tokens: vec![
                        OcrToken { text: "蛍".into(), rect: ImgRect { x: 10.0, y: 60.0, w: 30.0, h: 24.0 } },
                        OcrToken { text: "光".into(), rect: ImgRect { x: 40.0, y: 60.0, w: 30.0, h: 24.0 } },
                    ],
                },
            ],
        };

        assert_eq!(lay.hit_test_token(ImgPt::new(130.0, 30.0), false), Some((0, 2)));
        // Drag backwards from line 1 token 0 to line 0 token 2 selects partial multi-line range
        let sel = OcrSelection { start: (1, 0), end: (0, 2) };
        assert_eq!(lay.selected_text(sel), "world!\n蛍");
        let sel_rects = lay.selected_line_rects(sel);
        assert_eq!(sel_rects.len(), 2);

        // Highlighter snapping over "world!" returns clean snapped box without including "Hello"
        let snapped = lay.intersecting_highlight_rects(
            &[ImgPt::new(110.0, 32.0), ImgPt::new(190.0, 32.0)],
            PixelRect { x: 0, y: 0, w: 300, h: 200 },
        );
        assert_eq!(snapped.len(), 1);
        assert!(snapped[0].x >= 96.0);

        // Fluorescent swatch maps Obsidian/White to luminous AmberYellow, preserving explicit colors
        assert_eq!(resolve_fluorescent_swatch(SwatchColor::Obsidian), SwatchColor::AmberYellow);
        assert_eq!(resolve_fluorescent_swatch(SwatchColor::White), SwatchColor::AmberYellow);
        assert_eq!(resolve_fluorescent_swatch(SwatchColor::Cyan), SwatchColor::Cyan);
    }
}
