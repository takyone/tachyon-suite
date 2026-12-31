//! Native macOS Scrolling Screenshot engine with Sticky-Header-Aware Vertical Stitching.
//!
//! Architecture:
//! 1. **Pure Functional Stitching Core** (`RgbaFrame`, `sticky_band_bounds`, `is_frame_unchanged`,
//!    `find_vertical_overlap`, `stitch_scroll_frames`): zero Cocoa dependencies, zero `unsafe`,
//!    bounded integer indexing suitable for `pdd-kit` / Verus formal verification.
//! 2. **Interactive Capture Controller** (`start_scroll_capture_session`): translucent crosshair
//!    selection overlay, non-activating `NSWindowSharingNone` floating progress badge, smooth
//!    CoreGraphics scroll-wheel capture loop with Esc cancellation & bottom-of-page detection,
//!    and automatic teardown returning idle CPU to `0.0%`.

use std::cell::{Cell, RefCell};
use std::ffi::c_void;
use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::ptr::NonNull;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use block2::RcBlock;
use objc2::rc::{Retained, Weak};
use objc2::runtime::{AnyClass, AnyObject, Sel};
use objc2::{define_class, msg_send, sel, AnyThread, DefinedClass, MainThreadMarker, MainThreadOnly};
use objc2_app_kit::{
    NSAppearance, NSAppearanceCustomization, NSAppearanceNameDarkAqua, NSApplication,
    NSApplicationActivationOptions, NSAttributedStringNSStringDrawing, NSBackingStoreType,
    NSBezierPath, NSBitmapImageFileType, NSBitmapImageRep, NSCalibratedRGBColorSpace, NSColor,
    NSEvent, NSEventMask, NSEventType, NSFont, NSFontAttributeName,
    NSForegroundColorAttributeName, NSGraphicsContext, NSImageInterpolation, NSPanel,
    NSRunningApplication, NSScreen, NSTextAlignment, NSTextField, NSTrackingArea,
    NSTrackingAreaOptions, NSView, NSWindingRule, NSWindow, NSWindowCollectionBehavior,
    NSWindowStyleMask,
};
use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use objc2_foundation::{
    NSAttributedString, NSAttributedStringKey, NSData, NSDictionary, NSObject, NSObjectProtocol,
    NSString,
};

// ============================================================================
// Constants & FFI
// ============================================================================

pub const DEFAULT_MAX_SCROLL_HEIGHT: u32 = 16_000;
pub const MAX_SCROLL_FRAMES: usize = 24;

const K_CG_HID_EVENT_TAP: u32 = 0;
const K_CG_EVENT_SOURCE_STATE_HID_SYSTEM: i32 = 1;
const K_CG_SCROLL_EVENT_UNIT_LINE: u32 = 1;
const SCROLL_WHEEL_LINES_DOWN: i32 = -6;
const SCROLL_SETTLE_MS: u64 = 260;

#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    fn CGWarpMouseCursorPosition(new_cursor_position: CGPoint) -> i32;
    fn CGEventSourceCreate(state_id: i32) -> *mut c_void;
    fn CGEventCreateScrollWheelEvent2(
        source: *mut c_void,
        units: u32,
        wheel_count: u32,
        wheel1: i32,
        wheel2: i32,
        wheel3: i32,
    ) -> *mut c_void;
    fn CGEventPost(tap: u32, event: *mut c_void);
}

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    fn CFRelease(cf: *const c_void);
}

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
// Pure Rust Sticky-Header-Aware Vertical Stitching Core (Zero Cocoa / Zero Unsafe)
// ============================================================================

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RgbaFrame {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

impl RgbaFrame {
    pub fn is_valid(&self) -> bool {
        if self.width == 0 || self.height == 0 {
            return false;
        }
        let Some(expected) = (self.width as usize)
            .checked_mul(self.height as usize)
            .and_then(|px| px.checked_mul(4))
        else {
            return false;
        };
        self.rgba.len() >= expected
    }
}

/// Computes `(body_start, body_end)` excluding top 18% (sticky header) and bottom 8% (sticky footer).
/// Returns `None` if the frame is too short to form a valid non-sticky body band (`body_h < 16`).
pub fn sticky_band_bounds(height: u32) -> Option<(u32, u32)> {
    if height < 24 {
        return None;
    }
    let body_start = ((height as u64 * 18) / 100) as u32;
    let footer_h = ((height as u64 * 8) / 100) as u32;
    let body_end = height.saturating_sub(footer_h);
    if body_end.saturating_sub(body_start) < 16 {
        None
    } else {
        Some((body_start, body_end))
    }
}

/// Usable horizontal width excluding the rightmost macOS overlay scrollbar lane (~16–24px)
/// when the capture is wide enough (`>= 64px`).
fn usable_compare_width(width: u32) -> u32 {
    if width >= 64 {
        let scrollbar_guard = (width / 12).clamp(8, 24);
        width.saturating_sub(scrollbar_guard).max(32)
    } else {
        width
    }
}

/// Builds up to `max_samples` evenly distributed column indices in `0..usable_w`.
fn sampled_columns(usable_w: u32, max_samples: usize) -> Vec<u32> {
    if usable_w == 0 || max_samples == 0 {
        return Vec::new();
    }
    let count = (usable_w as usize).min(max_samples);
    if count == usable_w as usize {
        return (0..usable_w).collect();
    }
    let mut cols = Vec::with_capacity(count);
    for i in 0..count {
        let x = ((i as u64 * usable_w as u64) / count as u64) as u32;
        cols.push(x.min(usable_w - 1));
    }
    cols
}

/// Detects whether the scrollable body region `[body_start, body_end)` is effectively unchanged
/// between `prev` and `next` (indicating bottom-of-page reached or non-scrollable target).
pub fn is_frame_unchanged(prev: &RgbaFrame, next: &RgbaFrame) -> bool {
    if !prev.is_valid() || !next.is_valid() || prev.width != next.width || prev.height != next.height
    {
        return false;
    }
    let (body_start, body_end) = sticky_band_bounds(prev.height).unwrap_or((0, prev.height));
    let body_h = body_end.saturating_sub(body_start);
    if body_h == 0 {
        return true;
    }

    let w = prev.width;
    let stride = (w as usize) * 4;
    let cols = sampled_columns(usable_compare_width(w), 48);
    if cols.is_empty() {
        return true;
    }

    let row_samples = (body_h as usize).min(48);
    let mut sad: u64 = 0;
    let mut pixel_count: u64 = 0;

    for r in 0..row_samples {
        let y = body_start + ((r as u64 * body_h as u64) / row_samples as u64) as u32;
        let row_off = (y as usize) * stride;
        for &x in &cols {
            let off = row_off + (x as usize) * 4;
            if off + 2 < prev.rgba.len() && off + 2 < next.rgba.len() {
                sad += prev.rgba[off].abs_diff(next.rgba[off]) as u64;
                sad += prev.rgba[off + 1].abs_diff(next.rgba[off + 1]) as u64;
                sad += prev.rgba[off + 2].abs_diff(next.rgba[off + 2]) as u64;
                pixel_count += 1;
            }
        }
    }

    if pixel_count == 0 {
        return true;
    }
    let mean_channel_diff = sad as f64 / (pixel_count * 3) as f64;
    mean_channel_diff <= 1.8
}

/// Compact 4-bin horizontal luminance + RGB row signature for fast coarse vertical alignment.
#[derive(Debug, Clone, Copy, Default)]
struct RowSig {
    bins: [u16; 4],
    mean_r: u16,
    mean_g: u16,
    mean_b: u16,
}

fn compute_body_row_signatures(
    frame: &RgbaFrame,
    body_start: u32,
    body_end: u32,
    cols: &[u32],
) -> Vec<RowSig> {
    let body_h = body_end.saturating_sub(body_start) as usize;
    let mut sigs = Vec::with_capacity(body_h);
    let stride = (frame.width as usize) * 4;
    let n_cols = cols.len().max(1);

    for y in body_start..body_end {
        let row_off = (y as usize) * stride;
        let mut bin_sum = [0u64; 4];
        let mut bin_cnt = [0u64; 4];
        let mut sr = 0u64;
        let mut sg = 0u64;
        let mut sb = 0u64;
        let mut total = 0u64;

        for (ci, &x) in cols.iter().enumerate() {
            let off = row_off + (x as usize) * 4;
            if off + 2 < frame.rgba.len() {
                let r = frame.rgba[off] as u64;
                let g = frame.rgba[off + 1] as u64;
                let b = frame.rgba[off + 2] as u64;
                let luma = (r * 77 + g * 150 + b * 29) >> 8;
                let bin = (ci * 4) / n_cols;
                bin_sum[bin] += luma;
                bin_cnt[bin] += 1;
                sr += r;
                sg += g;
                sb += b;
                total += 1;
            }
        }

        let mut bins = [0u16; 4];
        for b in 0..4 {
            bins[b] = if bin_cnt[b] > 0 {
                (bin_sum[b] / bin_cnt[b]) as u16
            } else {
                0
            };
        }
        let denom = total.max(1);
        sigs.push(RowSig {
            bins,
            mean_r: (sr / denom) as u16,
            mean_g: (sg / denom) as u16,
            mean_b: (sb / denom) as u16,
        });
    }
    sigs
}

fn row_sig_distance(a: RowSig, b: RowSig) -> u64 {
    (a.bins[0].abs_diff(b.bins[0]) as u64)
        + (a.bins[1].abs_diff(b.bins[1]) as u64)
        + (a.bins[2].abs_diff(b.bins[2]) as u64)
        + (a.bins[3].abs_diff(b.bins[3]) as u64)
        + (a.mean_r.abs_diff(b.mean_r) as u64)
        + (a.mean_g.abs_diff(b.mean_g) as u64)
        + (a.mean_b.abs_diff(b.mean_b) as u64)
}

/// Finds the vertical overlap (in full-frame rows) between `prev` and `next` while excluding the
/// top 18% sticky header and bottom 8% sticky footer from matching.
///
/// If the page scrolled downward by `delta` pixels (`delta >= 8`), the returned overlap is
/// `Some(prev.height - delta)`, so the newly revealed vertical advance is `prev.height - overlap`.
/// Returns `None` if frames are identical/unchanged (bottom of page), dimensions mismatch,
/// content is featureless, or no high-confidence alignment exists.
pub fn find_vertical_overlap(prev: &RgbaFrame, next: &RgbaFrame) -> Option<u32> {
    if !prev.is_valid() || !next.is_valid() {
        return None;
    }
    if prev.width != next.width || prev.height != next.height || prev.width < 4 {
        return None;
    }
    let (body_start, body_end) = sticky_band_bounds(prev.height)?;
    let body_h = body_end - body_start;

    if is_frame_unchanged(prev, next) {
        return None;
    }

    let min_delta: u32 = 8;
    let min_body_overlap: u32 = (body_h / 6).clamp(12, 48).min(body_h.saturating_sub(min_delta));
    let max_delta: u32 = body_h.checked_sub(min_body_overlap)?;
    if max_delta < min_delta {
        return None;
    }

    let cols = sampled_columns(usable_compare_width(prev.width), 64);
    if cols.is_empty() {
        return None;
    }

    let prev_sigs = compute_body_row_signatures(prev, body_start, body_end, &cols);
    let next_sigs = compute_body_row_signatures(next, body_start, body_end, &cols);

    // Stage 1: Fast coarse row-signature scan across all candidate scroll deltas `delta`
    // (equivalently candidate overlaps `dy = height - delta`, from `min_overlap` up to `height - 8`).
    const TOP_K: usize = 8;
    let mut top_candidates: Vec<(f64, u32)> = Vec::with_capacity(TOP_K + 1);

    for delta in min_delta..=max_delta {
        let cmp_rows = (body_h - delta) as usize;
        let sample_rows = cmp_rows.min(64);
        let mut sig_err: u64 = 0;

        for s in 0..sample_rows {
            let r = (s * cmp_rows) / sample_rows;
            let p_idx = (delta as usize) + r;
            sig_err += row_sig_distance(prev_sigs[p_idx], next_sigs[r]);
        }
        let mean_sig_err = sig_err as f64 / (sample_rows.max(1) * 7) as f64;

        if top_candidates.len() < TOP_K {
            top_candidates.push((mean_sig_err, delta));
            top_candidates.sort_by(|a, b| a.0.total_cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
        } else if mean_sig_err < top_candidates[TOP_K - 1].0 {
            top_candidates[TOP_K - 1] = (mean_sig_err, delta);
            top_candidates.sort_by(|a, b| a.0.total_cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
        }
    }

    // Stage 2: Exact RGB SAD verification over sampled columns inside the overlap strip.
    let stride = (prev.width as usize) * 4;
    let mut best_match: Option<(f64, u32)> = None;

    for &(_, delta) in &top_candidates {
        let cmp_rows = (body_h - delta) as usize;
        let sample_rows = cmp_rows.min(96);
        let mut sad: u64 = 0;
        let mut luma_sum: u64 = 0;
        let mut count: u64 = 0;

        for s in 0..sample_rows {
            let r = (s * cmp_rows) / sample_rows;
            let py = (body_start + delta) as usize + r;
            let ny = body_start as usize + r;
            let p_row = py * stride;
            let n_row = ny * stride;
            for &x in &cols {
                let x_off = (x as usize) * 4;
                let po = p_row + x_off;
                let no = n_row + x_off;
                if po + 2 < prev.rgba.len() && no + 2 < next.rgba.len() {
                    let pr = prev.rgba[po];
                    let pg = prev.rgba[po + 1];
                    let pb = prev.rgba[po + 2];
                    let nr = next.rgba[no];
                    let ng = next.rgba[no + 1];
                    let nb = next.rgba[no + 2];
                    sad += pr.abs_diff(nr) as u64
                        + pg.abs_diff(ng) as u64
                        + pb.abs_diff(nb) as u64;
                    luma_sum += (nr as u64 * 77 + ng as u64 * 150 + nb as u64 * 29) >> 8;
                    count += 1;
                }
            }
        }
        if count == 0 {
            continue;
        }
        let mean_rgb_sad = sad as f64 / (count * 3) as f64;
        if mean_rgb_sad > 14.0 {
            continue;
        }

        // Verify the matched overlap strip contains non-uniform visual signal (reject solid-color ambiguity).
        let mean_luma = (luma_sum / count) as u8;
        let mut dev_sum: u64 = 0;
        for s in 0..sample_rows {
            let r = (s * cmp_rows) / sample_rows;
            let ny = body_start as usize + r;
            let n_row = ny * stride;
            for &x in &cols {
                let no = n_row + (x as usize) * 4;
                if no + 2 < next.rgba.len() {
                    let luma = ((next.rgba[no] as u64 * 77
                        + next.rgba[no + 1] as u64 * 150
                        + next.rgba[no + 2] as u64 * 29)
                        >> 8) as u8;
                    dev_sum += luma.abs_diff(mean_luma) as u64;
                }
            }
        }
        let mean_dev = dev_sum as f64 / count as f64;
        if mean_dev < 0.8 {
            continue;
        }

        let replace = match best_match {
            None => true,
            Some((best_sad, best_delta)) => {
                mean_rgb_sad + 0.15 < best_sad
                    || ((mean_rgb_sad - best_sad).abs() <= 0.15 && delta < best_delta)
            }
        };
        if replace {
            best_match = Some((mean_rgb_sad, delta));
        }
    }

    best_match.map(|(_, delta)| prev.height - delta)
}

/// Stitches vertically scrolled RGBA frames while preserving the top sticky header from frame 0,
/// appending only newly revealed non-sticky body strips from each subsequent frame, preserving the
/// bottom sticky footer from the final accepted frame, and clamping final height to `max_height`.
pub fn stitch_scroll_frames(frames: &[RgbaFrame], max_height: u32) -> Option<RgbaFrame> {
    if frames.is_empty() || max_height == 0 {
        return None;
    }
    let first = &frames[0];
    if !first.is_valid() {
        return None;
    }

    let w = first.width;
    let h = first.height;
    let row_bytes = (w as usize).checked_mul(4)?;

    // If frame 0 already meets or exceeds max_height, return its clamped prefix directly.
    if h >= max_height {
        let take_rows = max_height;
        let bytes = row_bytes.checked_mul(take_rows as usize)?;
        return Some(RgbaFrame {
            width: w,
            height: take_rows,
            rgba: first.rgba[..bytes].to_vec(),
        });
    }

    let Some((body_start, body_end)) = sticky_band_bounds(h) else {
        let bytes = row_bytes.checked_mul(h as usize)?;
        return Some(RgbaFrame {
            width: w,
            height: h,
            rgba: first.rgba[..bytes].to_vec(),
        });
    };

    let body_h = body_end - body_start;
    let footer_h = h - body_end;
    let max_body_rows = max_height.saturating_sub(footer_h);

    let mut out_rgba = Vec::with_capacity(row_bytes.saturating_mul(h as usize));
    let initial_rows = body_end.min(max_body_rows);
    let initial_bytes = row_bytes.checked_mul(initial_rows as usize)?;
    out_rgba.extend_from_slice(&first.rgba[..initial_bytes]);

    let mut out_rows: u32 = initial_rows;
    let mut prev_accepted = first;

    for next in &frames[1..] {
        if out_rows >= max_body_rows {
            break;
        }
        if !next.is_valid() || next.width != w || next.height != h {
            continue;
        }
        if is_frame_unchanged(prev_accepted, next) {
            continue;
        }
        let Some(overlap) = find_vertical_overlap(prev_accepted, next) else {
            continue;
        };
        let delta = h.saturating_sub(overlap);
        if delta == 0 || delta > body_h {
            continue;
        }
        let src_start = body_end - delta;
        let avail = max_body_rows.saturating_sub(out_rows);
        let take = delta.min(avail);
        if take == 0 {
            break;
        }

        let start_byte = (src_start as usize).checked_mul(row_bytes)?;
        let end_byte = ((src_start + take) as usize).checked_mul(row_bytes)?;
        if end_byte <= next.rgba.len() {
            out_rgba.extend_from_slice(&next.rgba[start_byte..end_byte]);
            out_rows += take;
            prev_accepted = next;
        }
    }

    // Append bottom sticky footer from the final accepted frame.
    let take_footer = footer_h.min(max_height.saturating_sub(out_rows));
    if take_footer > 0 {
        let f_start = (body_end as usize).checked_mul(row_bytes)?;
        let f_end = ((body_end + take_footer) as usize).checked_mul(row_bytes)?;
        if f_end <= prev_accepted.rgba.len() {
            out_rgba.extend_from_slice(&prev_accepted.rgba[f_start..f_end]);
            out_rows += take_footer;
        }
    }

    Some(RgbaFrame {
        width: w,
        height: out_rows,
        rgba: out_rgba,
    })
}

/// Converts a Cocoa bottom-left screen `CGRect` into CoreGraphics top-left screen coordinates
/// (`screencapture -R` & `CGWarpMouseCursorPosition`).
fn cocoa_rect_to_cg_rect(cocoa_rect: CGRect, primary_screen_h: f64) -> CGRect {
    CGRect::new(
        CGPoint::new(
            cocoa_rect.origin.x,
            primary_screen_h - (cocoa_rect.origin.y + cocoa_rect.size.height),
        ),
        cocoa_rect.size,
    )
}

/// Places the floating progress badge cleanly outside the captured selection rectangle whenever space permits.
fn choose_progress_badge_origin(
    screen_frame: CGRect,
    sel_cocoa: CGRect,
    badge_sz: CGSize,
) -> CGPoint {
    let margin = 14.0;
    let min_x = screen_frame.origin.x + margin;
    let max_x = (screen_frame.origin.x + screen_frame.size.width - badge_sz.width - margin).max(min_x);
    let min_y = screen_frame.origin.y + margin;
    let max_y = (screen_frame.origin.y + screen_frame.size.height - badge_sz.height - 44.0).max(min_y);

    let center_x = (sel_cocoa.origin.x + (sel_cocoa.size.width - badge_sz.width) * 0.5).clamp(min_x, max_x);

    // Prefer directly above the selected area (higher Y in Cocoa coords)
    let above_y = sel_cocoa.origin.y + sel_cocoa.size.height + 12.0;
    if above_y <= max_y {
        return CGPoint::new(center_x.round(), above_y.round());
    }
    // Next try directly below the selected area
    let below_y = sel_cocoa.origin.y - badge_sz.height - 12.0;
    if below_y >= min_y {
        return CGPoint::new(center_x.round(), below_y.round());
    }
    // Fallback: top-center of active display
    let top_x = (screen_frame.origin.x + (screen_frame.size.width - badge_sz.width) * 0.5)
        .clamp(min_x, max_x);
    CGPoint::new(top_x.round(), max_y.round())
}

// ============================================================================
// Temp File RAII & Bitmap Encode / Decode Helpers
// ============================================================================

static SCROLL_TMP_SEQ: AtomicU64 = AtomicU64::new(1);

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

fn unique_scroll_temp_path() -> PathBuf {
    let pid = std::process::id();
    let seq = SCROLL_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    std::env::temp_dir().join(format!("featherhub_scroll_{pid}_{seq}_{nanos}.png"))
}

fn capture_rect_frame(cg_rect: CGRect) -> Option<(RgbaFrame, f64)> {
    let tmp_path = unique_scroll_temp_path();
    let _guard = TempFileGuard::new(tmp_path.clone());

    let rx = cg_rect.origin.x.round() as i32;
    let ry = cg_rect.origin.y.round() as i32;
    let rw = cg_rect.size.width.round().max(1.0) as i32;
    let rh = cg_rect.size.height.round().max(1.0) as i32;
    let region_arg = format!("{rx},{ry},{rw},{rh}");

    let status = Command::new("/usr/sbin/screencapture")
        .args(["-x", "-t", "png", "-R", &region_arg])
        .arg(&tmp_path)
        .status()
        .ok()?;
    if !status.success() {
        return None;
    }

    let bytes = fs::read(&tmp_path).ok()?;
    let _ = fs::remove_file(&tmp_path);
    if bytes.is_empty() {
        return None;
    }
    decode_png_to_frame(&bytes)
}

fn decode_png_to_frame(png_bytes: &[u8]) -> Option<(RgbaFrame, f64)> {
    objc2::rc::autoreleasepool(|_| {
        let data = NSData::with_bytes(png_bytes);
        let src_rep = NSBitmapImageRep::imageRepWithData(&data)?;
        let w = src_rep.pixelsWide();
        let h = src_rep.pixelsHigh();
        if w <= 0 || h <= 0 {
            return None;
        }
        let width = w as u32;
        let height = h as u32;
        let pt_w = src_rep.size().width;
        let dpi_scale = if pt_w > 0.5 && (width as f64 / pt_w) >= 1.25 {
            (width as f64 / pt_w).clamp(1.0, 4.0)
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
        ctx.setShouldAntialias(false);
        ctx.setImageInterpolation(NSImageInterpolation::None);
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
        Some((RgbaFrame { width, height, rgba }, dpi_scale))
    })
}

fn encode_frame_to_png(frame: &RgbaFrame, dpi_scale: f64) -> Option<Vec<u8>> {
    if !frame.is_valid() {
        return None;
    }
    objc2::rc::autoreleasepool(|_| {
        let row_bytes = (frame.width as usize).checked_mul(4)?;
        let rep = unsafe {
            NSBitmapImageRep::initWithBitmapDataPlanes_pixelsWide_pixelsHigh_bitsPerSample_samplesPerPixel_hasAlpha_isPlanar_colorSpaceName_bytesPerRow_bitsPerPixel(
                AnyThread::alloc(),
                std::ptr::null_mut(),
                frame.width as isize,
                frame.height as isize,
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
            for y in 0..(frame.height as usize) {
                std::ptr::copy_nonoverlapping(
                    frame.rgba.as_ptr().add(y * row_bytes),
                    dst_ptr.add(y * dst_stride),
                    copy_len,
                );
            }
        }
        let scale = dpi_scale.clamp(1.0, 4.0);
        rep.setSize(CGSize::new(
            frame.width as f64 / scale,
            frame.height as f64 / scale,
        ));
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
    })
}

fn send_scroll_wheel_down(lines: i32) {
    unsafe {
        let src = CGEventSourceCreate(K_CG_EVENT_SOURCE_STATE_HID_SYSTEM);
        let ev = CGEventCreateScrollWheelEvent2(
            src,
            K_CG_SCROLL_EVENT_UNIT_LINE,
            1,
            lines,
            0,
            0,
        );
        if !ev.is_null() {
            CGEventPost(K_CG_HID_EVENT_TAP, ev);
            CFRelease(ev as *const c_void);
        }
        if !src.is_null() {
            CFRelease(src as *const c_void);
        }
    }
}

fn sleep_responsive(total_ms: u64, stop: &AtomicBool) -> bool {
    let mut elapsed = 0u64;
    while elapsed < total_ms {
        if stop.load(Ordering::Relaxed) {
            return false;
        }
        let chunk = (total_ms - elapsed).min(40);
        std::thread::sleep(Duration::from_millis(chunk));
        elapsed += chunk;
    }
    !stop.load(Ordering::Relaxed)
}

fn set_cursor_crosshair(crosshair: bool) {
    let Some(cls) = AnyClass::get(c"NSCursor") else {
        return;
    };
    unsafe {
        let cur: *mut AnyObject = if crosshair {
            msg_send![cls, crosshairCursor]
        } else {
            msg_send![cls, arrowCursor]
        };
        if !cur.is_null() {
            let _: () = msg_send![cur, set];
        }
    }
}

// ============================================================================
// Interactive Selection Overlay (`ScrollSelectView` & `ScrollSelectWindow`)
// ============================================================================

struct ScrollSelectViewIvars {
    hover_pt: Cell<Option<CGPoint>>,
    drag_start: Cell<Option<CGPoint>>,
    drag_cur: Cell<Option<CGPoint>>,
    owner: RefCell<Option<Weak<NSObject>>>,
    selected_sel: Cell<Option<Sel>>,
    cancel_sel: Cell<Option<Sel>>,
    selected_rect_local: Cell<CGRect>,
}

define_class!(
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[ivars = ScrollSelectViewIvars]
    struct ScrollSelectView;

    unsafe impl NSObjectProtocol for ScrollSelectView {}

    impl ScrollSelectView {
        #[unsafe(method(acceptsFirstResponder))]
        fn accepts_first_responder(&self) -> bool {
            true
        }

        #[unsafe(method(acceptsFirstMouse:))]
        fn accepts_first_mouse(&self, _ev: Option<&NSEvent>) -> bool {
            true
        }

        #[unsafe(method(mouseEntered:))]
        fn mouse_entered(&self, _ev: &NSEvent) {
            set_cursor_crosshair(true);
        }

        #[unsafe(method(mouseMoved:))]
        fn mouse_moved(&self, ev: &NSEvent) {
            set_cursor_crosshair(true);
            let pt = self.convertPoint_fromView(ev.locationInWindow(), None);
            self.ivars().hover_pt.set(Some(pt));
            self.setNeedsDisplay(true);
        }

        #[unsafe(method(mouseDown:))]
        fn mouse_down(&self, ev: &NSEvent) {
            let pt = self.convertPoint_fromView(ev.locationInWindow(), None);
            self.ivars().drag_start.set(Some(pt));
            self.ivars().drag_cur.set(Some(pt));
            self.setNeedsDisplay(true);
        }

        #[unsafe(method(mouseDragged:))]
        fn mouse_dragged(&self, ev: &NSEvent) {
            if self.ivars().drag_start.get().is_none() {
                return;
            }
            let pt = self.convertPoint_fromView(ev.locationInWindow(), None);
            self.ivars().drag_cur.set(Some(pt));
            self.setNeedsDisplay(true);
        }

        #[unsafe(method(mouseUp:))]
        fn mouse_up(&self, ev: &NSEvent) {
            let Some(start) = self.ivars().drag_start.take() else {
                return;
            };
            let end = self.convertPoint_fromView(ev.locationInWindow(), None);
            self.ivars().drag_cur.set(None);
            let rect = normalized_cg_rect(start, end);
            if rect.size.width < 32.0 || rect.size.height < 32.0 {
                self.setNeedsDisplay(true);
                return;
            }
            self.ivars().selected_rect_local.set(rect);
            let owner = self
                .ivars()
                .owner
                .borrow()
                .as_ref()
                .and_then(|w| w.load());
            if let (Some(o), Some(s)) = (owner, self.ivars().selected_sel.get()) {
                unsafe {
                    let _: () = msg_send![&*o, performSelector: s, withObject: self];
                }
            }
        }

        #[unsafe(method(rightMouseDown:))]
        fn right_mouse_down(&self, _ev: &NSEvent) {
            self.notify_cancel();
        }

        #[unsafe(method(drawRect:))]
        fn draw_rect(&self, _dirty: CGRect) {
            let b = self.bounds();

            // Dimmed overlay scrim (with clear EvenOdd cutout while dragging)
            let scrim = NSBezierPath::bezierPathWithRect(b);
            let active_sel = match (self.ivars().drag_start.get(), self.ivars().drag_cur.get()) {
                (Some(a), Some(c)) => {
                    let r = normalized_cg_rect(a, c);
                    if r.size.width >= 2.0 && r.size.height >= 2.0 {
                        Some(r)
                    } else {
                        None
                    }
                }
                _ => None,
            };

            if let Some(sel_rect) = active_sel {
                scrim.appendBezierPathWithRect(sel_rect);
                scrim.setWindingRule(NSWindingRule::EvenOdd);
            }
            NSColor::colorWithSRGBRed_green_blue_alpha(0.03, 0.04, 0.07, 0.34).setFill();
            scrim.fill();

            if let Some(sel_rect) = active_sel {
                // Crisp cyan selection frame + corner brackets
                let border = NSBezierPath::bezierPathWithRect(sel_rect);
                NSColor::colorWithSRGBRed_green_blue_alpha(0.28, 0.88, 0.96, 0.95).setStroke();
                border.setLineWidth(1.6);
                border.stroke();

                let x0 = sel_rect.origin.x;
                let y0 = sel_rect.origin.y;
                let x1 = x0 + sel_rect.size.width;
                let y1 = y0 + sel_rect.size.height;
                let leg = 12.0_f64
                    .min(sel_rect.size.width * 0.3)
                    .min(sel_rect.size.height * 0.3);
                NSColor::whiteColor().setStroke();
                for (cx, cy, dx, dy) in [
                    (x0, y0, 1.0, 1.0),
                    (x1, y0, -1.0, 1.0),
                    (x0, y1, 1.0, -1.0),
                    (x1, y1, -1.0, -1.0),
                ] {
                    let p = NSBezierPath::bezierPath();
                    p.moveToPoint(CGPoint::new(cx + dx * leg, cy));
                    p.lineToPoint(CGPoint::new(cx, cy));
                    p.lineToPoint(CGPoint::new(cx, cy + dy * leg));
                    p.setLineWidth(2.4);
                    p.stroke();
                }

                // Live selection size badge
                let dims = format!(
                    "{} × {} pt",
                    sel_rect.size.width.round() as i32,
                    sel_rect.size.height.round() as i32
                );
                let font = NSFont::monospacedDigitSystemFontOfSize_weight(11.5, 0.28);
                let attr = make_attr_string(&dims, &font, &NSColor::whiteColor());
                let tsz = attr.size();
                let bw = tsz.width + 16.0;
                let bh = tsz.height + 8.0;
                let bx = (x0 + 6.0).min(b.size.width - bw - 8.0).max(8.0);
                let by = if y1 + bh + 8.0 <= b.size.height - 8.0 {
                    y1 + 8.0
                } else {
                    (y1 - bh - 8.0).max(8.0)
                };
                let pill = NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(
                    CGRect::new(CGPoint::new(bx, by), CGSize::new(bw, bh)),
                    6.0,
                    6.0,
                );
                NSColor::colorWithSRGBRed_green_blue_alpha(0.05, 0.06, 0.09, 0.90).setFill();
                pill.fill();
                attr.drawInRect(CGRect::new(
                    CGPoint::new(bx + 8.0, by + 4.0),
                    CGSize::new(tsz.width + 2.0, tsz.height + 1.0),
                ));
            } else if let Some(pt) = self.ivars().hover_pt.get() {
                // Subtle crosshair guide lines before dragging
                NSColor::colorWithSRGBRed_green_blue_alpha(0.65, 0.94, 1.0, 0.42).setStroke();
                let vline = NSBezierPath::bezierPath();
                vline.moveToPoint(CGPoint::new(pt.x, 0.0));
                vline.lineToPoint(CGPoint::new(pt.x, b.size.height));
                vline.setLineWidth(0.8);
                vline.stroke();

                let hline = NSBezierPath::bezierPath();
                hline.moveToPoint(CGPoint::new(0.0, pt.y));
                hline.lineToPoint(CGPoint::new(b.size.width, pt.y));
                hline.setLineWidth(0.8);
                hline.stroke();
            }

            // Compact floating HUD pill at top-center
            let hud_text = "Drag scroll area · Esc to cancel";
            let font = NSFont::systemFontOfSize_weight(13.0, 0.25);
            let attr = make_attr_string(hud_text, &font, &NSColor::whiteColor());
            let tsz = attr.size();
            let pw = tsz.width + 28.0;
            let ph = tsz.height + 14.0;
            let px = ((b.size.width - pw) * 0.5).round();
            let py = (b.size.height - ph - 48.0).max(20.0).round();
            let hud_rect = CGRect::new(CGPoint::new(px, py), CGSize::new(pw, ph));
            let hud_path = NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(
                hud_rect,
                ph * 0.5,
                ph * 0.5,
            );
            NSColor::colorWithSRGBRed_green_blue_alpha(0.055, 0.064, 0.095, 0.92).setFill();
            hud_path.fill();
            NSColor::colorWithSRGBRed_green_blue_alpha(0.35, 0.90, 0.96, 0.45).setStroke();
            hud_path.setLineWidth(1.0);
            hud_path.stroke();
            attr.drawInRect(CGRect::new(
                CGPoint::new(px + 14.0, py + (ph - tsz.height) * 0.5),
                CGSize::new(tsz.width + 2.0, tsz.height + 1.0),
            ));
        }
    }
);

impl ScrollSelectView {
    fn new(
        mtm: MainThreadMarker,
        frame: CGRect,
        owner: &NSObject,
        selected_sel: Sel,
        cancel_sel: Sel,
    ) -> Retained<Self> {
        let this = mtm.alloc::<Self>().set_ivars(ScrollSelectViewIvars {
            hover_pt: Cell::new(None),
            drag_start: Cell::new(None),
            drag_cur: Cell::new(None),
            owner: RefCell::new(Some(Weak::new(owner))),
            selected_sel: Cell::new(Some(selected_sel)),
            cancel_sel: Cell::new(Some(cancel_sel)),
            selected_rect_local: Cell::new(CGRect::ZERO),
        });
        let view: Retained<Self> = unsafe { msg_send![super(this), initWithFrame: frame] };
        let opts = NSTrackingAreaOptions::MouseMoved
            | NSTrackingAreaOptions::MouseEnteredAndExited
            | NSTrackingAreaOptions::ActiveAlways
            | NSTrackingAreaOptions::InVisibleRect;
        let area = unsafe {
            NSTrackingArea::initWithRect_options_owner_userInfo(
                mtm.alloc(),
                view.bounds(),
                opts,
                Some(&view),
                None,
            )
        };
        view.addTrackingArea(&area);
        view
    }

    fn selected_rect_local(&self) -> CGRect {
        self.ivars().selected_rect_local.get()
    }

    fn notify_cancel(&self) {
        let owner = self
            .ivars()
            .owner
            .borrow()
            .as_ref()
            .and_then(|w| w.load());
        if let (Some(o), Some(s)) = (owner, self.ivars().cancel_sel.get()) {
            unsafe {
                let _: () = msg_send![&*o, performSelector: s, withObject: self];
            }
        }
    }
}

struct ScrollSelectWinIvars {
    owner: RefCell<Option<Weak<NSObject>>>,
    cancel_sel: Cell<Option<Sel>>,
}

define_class!(
    #[unsafe(super(NSWindow))]
    #[thread_kind = MainThreadOnly]
    #[ivars = ScrollSelectWinIvars]
    struct ScrollSelectWindow;

    unsafe impl NSObjectProtocol for ScrollSelectWindow {}

    impl ScrollSelectWindow {
        #[unsafe(method(canBecomeKeyWindow))]
        fn can_become_key_window(&self) -> bool {
            true
        }

        #[unsafe(method(canBecomeMainWindow))]
        fn can_become_main_window(&self) -> bool {
            true
        }

        #[unsafe(method(keyDown:))]
        fn key_down(&self, ev: &NSEvent) {
            if ev.keyCode() == 53 {
                let owner = self
                    .ivars()
                    .owner
                    .borrow()
                    .as_ref()
                    .and_then(|w| w.load());
                if let (Some(o), Some(s)) = (owner, self.ivars().cancel_sel.get()) {
                    unsafe {
                        let _: () = msg_send![&*o, performSelector: s, withObject: self];
                    }
                }
                return;
            }
            unsafe {
                let _: () = msg_send![super(self), keyDown: ev];
            }
        }
    }
);

impl ScrollSelectWindow {
    fn new(
        mtm: MainThreadMarker,
        screen_frame: CGRect,
        owner: &NSObject,
        selected_sel: Sel,
        cancel_sel: Sel,
    ) -> Retained<Self> {
        let this = mtm.alloc::<Self>().set_ivars(ScrollSelectWinIvars {
            owner: RefCell::new(Some(Weak::new(owner))),
            cancel_sel: Cell::new(Some(cancel_sel)),
        });
        let win: Retained<Self> = unsafe {
            msg_send![
                super(this),
                initWithContentRect: screen_frame,
                styleMask: NSWindowStyleMask::Borderless,
                backing: NSBackingStoreType::Buffered,
                defer: false
            ]
        };
        win.setLevel(101);
        win.setOpaque(false);
        win.setBackgroundColor(Some(&NSColor::clearColor()));
        win.setHasShadow(false);
        win.setIgnoresMouseEvents(false);
        win.setAcceptsMouseMovedEvents(true);
        unsafe { win.setReleasedWhenClosed(false) };
        win.setCollectionBehavior(
            NSWindowCollectionBehavior::CanJoinAllSpaces
                | NSWindowCollectionBehavior::FullScreenAuxiliary,
        );
        if let Some(dark) = NSAppearance::appearanceNamed(unsafe { NSAppearanceNameDarkAqua }) {
            win.setAppearance(Some(&dark));
        }

        let content_frame = CGRect::new(CGPoint::new(0.0, 0.0), screen_frame.size);
        let view = ScrollSelectView::new(mtm, content_frame, owner, selected_sel, cancel_sel);
        win.setContentView(Some(&view));
        win.makeFirstResponder(Some(&view));
        win
    }
}

// ============================================================================
// Non-Activating Floating Progress Badge + Main-Thread Session Controller
// ============================================================================

struct SendWeakScrollCtrl(Weak<NSObject>);
unsafe impl Send for SendWeakScrollCtrl {}
unsafe impl Sync for SendWeakScrollCtrl {}

struct ProgressUpdateEnvelope {
    ctrl: SendWeakScrollCtrl,
    text: String,
}

struct ScrollDoneEnvelope {
    ctrl: SendWeakScrollCtrl,
    png: Option<Vec<u8>>,
}

extern "C" fn deliver_scroll_progress(ctx: *mut c_void) {
    if ctx.is_null() {
        return;
    }
    let env = unsafe { Box::from_raw(ctx as *mut ProgressUpdateEnvelope) };
    let Some(obj) = env.ctrl.0.load() else {
        return;
    };
    let ctrl: &ScrollCaptureController =
        unsafe { &*(Retained::as_ptr(&obj) as *const ScrollCaptureController) };
    ctrl.set_progress_text(&env.text);
}

extern "C" fn deliver_scroll_done(ctx: *mut c_void) {
    if ctx.is_null() {
        return;
    }
    let env = unsafe { Box::from_raw(ctx as *mut ScrollDoneEnvelope) };
    let Some(obj) = env.ctrl.0.load() else {
        return;
    };
    let ctrl: &ScrollCaptureController =
        unsafe { &*(Retained::as_ptr(&obj) as *const ScrollCaptureController) };
    ctrl.finish_with_result(env.png);
}

struct ScrollCtrlIvars {
    screen_frame: CGRect,
    primary_screen_h: f64,
    select_win: RefCell<Option<Retained<ScrollSelectWindow>>>,
    progress_panel: RefCell<Option<Retained<NSPanel>>>,
    progress_lbl: RefCell<Option<Retained<NSTextField>>>,
    stop_flag: Arc<AtomicBool>,
    global_esc_mon: RefCell<Option<Retained<AnyObject>>>,
    local_esc_mon: RefCell<Option<Retained<AnyObject>>>,
    on_done: RefCell<Option<Box<dyn Fn(Option<Vec<u8>>)>>>,
    finished: Cell<bool>,
}

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = ScrollCtrlIvars]
    struct ScrollCaptureController;

    unsafe impl NSObjectProtocol for ScrollCaptureController {}

    impl ScrollCaptureController {
        #[unsafe(method(onAreaSelected:))]
        fn on_area_selected(&self, sender: Option<&ScrollSelectView>) {
            let Some(view) = sender else { return };
            let local_rect = view.selected_rect_local();
            let sf = self.ivars().screen_frame;
            let cocoa_rect = CGRect::new(
                CGPoint::new(sf.origin.x + local_rect.origin.x, sf.origin.y + local_rect.origin.y),
                local_rect.size,
            );
            let mtm = MainThreadMarker::from(self);
            self.begin_scroll_worker(mtm, cocoa_rect);
        }

        #[unsafe(method(onSelectionCancelled:))]
        fn on_selection_cancelled(&self, _sender: Option<&NSObject>) {
            self.cancel_session();
        }
    }
);

thread_local! {
    static ACTIVE_SCROLL_SESSION: RefCell<Option<Retained<ScrollCaptureController>>> =
        const { RefCell::new(None) };
}

impl ScrollCaptureController {
    fn start(mtm: MainThreadMarker, on_done: Box<dyn Fn(Option<Vec<u8>>)>) {
        // Cancel any lingering session before starting a fresh one.
        let prev = ACTIVE_SCROLL_SESSION.with(|slot| slot.borrow_mut().take());
        if let Some(old) = prev {
            old.cancel_session();
        }

        let (screen_frame, primary_screen_h) = active_and_primary_screen_frames(mtm);
        let this = mtm.alloc::<Self>().set_ivars(ScrollCtrlIvars {
            screen_frame,
            primary_screen_h,
            select_win: RefCell::new(None),
            progress_panel: RefCell::new(None),
            progress_lbl: RefCell::new(None),
            stop_flag: Arc::new(AtomicBool::new(false)),
            global_esc_mon: RefCell::new(None),
            local_esc_mon: RefCell::new(None),
            on_done: RefCell::new(Some(on_done)),
            finished: Cell::new(false),
        });
        let ctrl: Retained<Self> = unsafe { msg_send![super(this), init] };

        let select_win = ScrollSelectWindow::new(
            mtm,
            screen_frame,
            &ctrl,
            sel!(onAreaSelected:),
            sel!(onSelectionCancelled:),
        );
        *ctrl.ivars().select_win.borrow_mut() = Some(select_win.clone());

        ACTIVE_SCROLL_SESSION.with(|slot| {
            *slot.borrow_mut() = Some(ctrl.clone());
        });

        let cur_app = NSRunningApplication::currentApplication();
        #[allow(deprecated)]
        let _ = cur_app.activateWithOptions(NSApplicationActivationOptions::ActivateIgnoringOtherApps);
        NSApplication::sharedApplication(mtm).activate();
        select_win.orderFrontRegardless();
        select_win.makeKeyAndOrderFront(None);
        set_cursor_crosshair(true);
    }

    fn hide_select_overlay(&self) {
        set_cursor_crosshair(false);
        if let Some(win) = self.ivars().select_win.borrow_mut().take() {
            win.orderOut(None);
            win.close();
        }
    }

    fn show_progress_badge(&self, mtm: MainThreadMarker, sel_cocoa: CGRect) {
        let badge_sz = CGSize::new(264.0, 36.0);
        let origin = choose_progress_badge_origin(self.ivars().screen_frame, sel_cocoa, badge_sz);
        let frame = CGRect::new(origin, badge_sz);

        let panel: Retained<NSPanel> = unsafe {
            msg_send![
                mtm.alloc::<NSPanel>(),
                initWithContentRect: frame,
                styleMask: NSWindowStyleMask::Borderless | NSWindowStyleMask::NonactivatingPanel,
                backing: NSBackingStoreType::Buffered,
                defer: false
            ]
        };
        panel.setLevel(101);
        panel.setOpaque(false);
        panel.setBackgroundColor(Some(&NSColor::clearColor()));
        panel.setHasShadow(true);
        panel.setIgnoresMouseEvents(true);
        panel.setHidesOnDeactivate(false);
        unsafe {
            panel.setReleasedWhenClosed(false);
            // NSWindowSharingNone (0): invisible to screencapture so badge never contaminates frames!
            let _: () = msg_send![&*panel, setSharingType: 0usize];
        }
        panel.setCollectionBehavior(
            NSWindowCollectionBehavior::CanJoinAllSpaces
                | NSWindowCollectionBehavior::FullScreenAuxiliary,
        );
        if let Some(dark) = NSAppearance::appearanceNamed(unsafe { NSAppearanceNameDarkAqua }) {
            panel.setAppearance(Some(&dark));
        }

        let content = NSView::initWithFrame(
            mtm.alloc(),
            CGRect::new(CGPoint::new(0.0, 0.0), badge_sz),
        );
        content.setWantsLayer(true);
        if let Some(l) = content.layer() {
            l.setCornerRadius(18.0);
            l.setMasksToBounds(true);
            let bg = NSColor::colorWithSRGBRed_green_blue_alpha(0.055, 0.064, 0.095, 0.92).CGColor();
            let bd = NSColor::colorWithSRGBRed_green_blue_alpha(0.32, 0.88, 0.96, 0.55).CGColor();
            l.setBackgroundColor(Some(&bg));
            l.setBorderWidth(1.0);
            l.setBorderColor(Some(&bd));
        }

        let lbl = NSTextField::initWithFrame(
            mtm.alloc(),
            CGRect::new(CGPoint::new(12.0, 9.0), CGSize::new(badge_sz.width - 24.0, 18.0)),
        );
        lbl.setStringValue(&NSString::from_str("Scrolling… (1 frame · Esc to stop)"));
        lbl.setBezeled(false);
        lbl.setDrawsBackground(false);
        lbl.setEditable(false);
        lbl.setSelectable(false);
        lbl.setAlignment(NSTextAlignment::Center);
        lbl.setFont(Some(&NSFont::monospacedDigitSystemFontOfSize_weight(12.0, 0.25)));
        lbl.setTextColor(Some(&NSColor::whiteColor()));
        content.addSubview(&lbl);

        panel.setContentView(Some(&content));
        panel.orderFrontRegardless();

        *self.ivars().progress_lbl.borrow_mut() = Some(lbl);
        *self.ivars().progress_panel.borrow_mut() = Some(panel);
    }

    fn set_progress_text(&self, text: &str) {
        if let Some(lbl) = self.ivars().progress_lbl.borrow().as_ref() {
            lbl.setStringValue(&NSString::from_str(text));
        }
    }

    fn install_esc_monitors(&self) {
        self.remove_esc_monitors();

        let stop_global = Arc::clone(&self.ivars().stop_flag);
        let global_block = RcBlock::new(move |ev_ptr: NonNull<NSEvent>| {
            let ev = unsafe { ev_ptr.as_ref() };
            if ev.r#type() == NSEventType::KeyDown && ev.keyCode() == 53 {
                stop_global.store(true, Ordering::Relaxed);
            }
        });
        let gmon = NSEvent::addGlobalMonitorForEventsMatchingMask_handler(
            NSEventMask::KeyDown,
            &global_block,
        );
        *self.ivars().global_esc_mon.borrow_mut() = gmon;

        let stop_local = Arc::clone(&self.ivars().stop_flag);
        let local_block = RcBlock::new(move |ev_ptr: NonNull<NSEvent>| -> *mut NSEvent {
            let ev = unsafe { ev_ptr.as_ref() };
            if ev.r#type() == NSEventType::KeyDown && ev.keyCode() == 53 {
                stop_local.store(true, Ordering::Relaxed);
                return std::ptr::null_mut();
            }
            ev_ptr.as_ptr()
        });
        let lmon = unsafe {
            NSEvent::addLocalMonitorForEventsMatchingMask_handler(
                NSEventMask::KeyDown,
                &local_block,
            )
        };
        *self.ivars().local_esc_mon.borrow_mut() = lmon;
    }

    fn remove_esc_monitors(&self) {
        if let Some(m) = self.ivars().global_esc_mon.borrow_mut().take() {
            unsafe { NSEvent::removeMonitor(&m) };
        }
        if let Some(m) = self.ivars().local_esc_mon.borrow_mut().take() {
            unsafe { NSEvent::removeMonitor(&m) };
        }
    }

    fn hide_progress_badge(&self) {
        *self.ivars().progress_lbl.borrow_mut() = None;
        if let Some(p) = self.ivars().progress_panel.borrow_mut().take() {
            p.orderOut(None);
            p.close();
        }
    }

    fn begin_scroll_worker(&self, mtm: MainThreadMarker, sel_cocoa: CGRect) {
        if self.ivars().finished.get() {
            return;
        }
        self.hide_select_overlay();
        self.show_progress_badge(mtm, sel_cocoa);
        self.install_esc_monitors();

        let cg_rect = cocoa_rect_to_cg_rect(sel_cocoa, self.ivars().primary_screen_h);
        let center_cg = CGPoint::new(
            cg_rect.origin.x + cg_rect.size.width * 0.5,
            cg_rect.origin.y + cg_rect.size.height * 0.5,
        );
        let stop_flag = Arc::clone(&self.ivars().stop_flag);
        let weak = SendWeakScrollCtrl(Weak::new(self));

        std::thread::spawn(move || {
            let post_progress = |msg: String| {
                let ctx = Box::into_raw(Box::new(ProgressUpdateEnvelope {
                    ctrl: SendWeakScrollCtrl(weak.0.clone()),
                    text: msg,
                })) as *mut c_void;
                unsafe {
                    dispatch_async_f(
                        &_dispatch_main_q as *const c_void,
                        ctx,
                        deliver_scroll_progress,
                    );
                }
            };

            // Give WindowServer a moment to composite away the selection overlay.
            if !sleep_responsive(120, &stop_flag) {
                dispatch_done(weak, None);
                return;
            }

            unsafe {
                let _ = CGWarpMouseCursorPosition(center_cg);
            }
            if !sleep_responsive(40, &stop_flag) {
                dispatch_done(weak, None);
                return;
            }

            let Some((first_frame, dpi_scale)) = capture_rect_frame(cg_rect) else {
                dispatch_done(weak, None);
                return;
            };

            let mut frames: Vec<RgbaFrame> = Vec::with_capacity(MAX_SCROLL_FRAMES);
            let mut est_height = first_frame.height;
            frames.push(first_frame);

            let mut unchanged_streak: u32 = 0;

            while frames.len() < MAX_SCROLL_FRAMES && est_height < DEFAULT_MAX_SCROLL_HEIGHT {
                if stop_flag.load(Ordering::Relaxed) {
                    break;
                }

                send_scroll_wheel_down(SCROLL_WHEEL_LINES_DOWN);
                if !sleep_responsive(SCROLL_SETTLE_MS, &stop_flag) {
                    break;
                }

                let Some((next_frame, _)) = capture_rect_frame(cg_rect) else {
                    break;
                };

                let prev = frames.last().expect("frames non-empty");
                if is_frame_unchanged(prev, &next_frame) {
                    unchanged_streak += 1;
                    if unchanged_streak >= 2 {
                        break;
                    }
                    continue;
                }
                unchanged_streak = 0;

                if let Some(ov) = find_vertical_overlap(prev, &next_frame) {
                    let delta = next_frame.height.saturating_sub(ov);
                    est_height = est_height.saturating_add(delta);
                }
                frames.push(next_frame);
                let n = frames.len();
                post_progress(format!("Scrolling… ({n} frames · Esc to stop)"));
            }

            post_progress("Stitching…".to_string());
            let png = stitch_scroll_frames(&frames, DEFAULT_MAX_SCROLL_HEIGHT)
                .and_then(|stitched| encode_frame_to_png(&stitched, dpi_scale));
            dispatch_done(weak, png);
        });
    }

    fn cancel_session(&self) {
        self.ivars().stop_flag.store(true, Ordering::Relaxed);
        self.finish_with_result(None);
    }

    fn finish_with_result(&self, png: Option<Vec<u8>>) {
        if self.ivars().finished.replace(true) {
            return;
        }
        self.hide_select_overlay();
        self.hide_progress_badge();
        self.remove_esc_monitors();

        let cb = self.ivars().on_done.borrow_mut().take();
        ACTIVE_SCROLL_SESSION.with(|slot| {
            let matches = slot
                .borrow()
                .as_ref()
                .map(|cur| Retained::as_ptr(cur) as *const Self == self as *const Self)
                .unwrap_or(false);
            if matches {
                *slot.borrow_mut() = None;
            }
        });
        if let Some(cb) = cb {
            cb(png);
        }
    }
}

fn dispatch_done(ctrl: SendWeakScrollCtrl, png: Option<Vec<u8>>) {
    let ctx = Box::into_raw(Box::new(ScrollDoneEnvelope { ctrl, png })) as *mut c_void;
    unsafe {
        dispatch_async_f(&_dispatch_main_q as *const c_void, ctx, deliver_scroll_done);
    }
}

/// Starts an interactive macOS scrolling screenshot session:
/// 1. Shows a translucent crosshair area selector on the active display.
/// 2. Scrolls downward smoothly while capturing & stitching frames (sticky-header aware).
/// 3. Stops automatically at bottom-of-page, `Esc`, 24 frames, or `16,000 px`, and delivers the
///    stitched PNG bytes back on the main thread via `on_done`.
pub fn start_scroll_capture_session(mtm: MainThreadMarker, on_done: Box<dyn Fn(Option<Vec<u8>>)>) {
    ScrollCaptureController::start(mtm, on_done);
}

// ============================================================================
// UI / Geometry Helpers
// ============================================================================

fn normalized_cg_rect(a: CGPoint, b: CGPoint) -> CGRect {
    let x = a.x.min(b.x);
    let y = a.y.min(b.y);
    let w = (a.x - b.x).abs();
    let h = (a.y - b.y).abs();
    CGRect::new(CGPoint::new(x, y), CGSize::new(w, h))
}

fn active_and_primary_screen_frames(mtm: MainThreadMarker) -> (CGRect, f64) {
    let screens = NSScreen::screens(mtm);
    let primary_h = screens
        .firstObject()
        .map(|s| s.frame().size.height)
        .unwrap_or(900.0);

    let mouse = NSEvent::mouseLocation();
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

    let active_frame = active
        .map(|s| s.frame())
        .unwrap_or_else(|| CGRect::new(CGPoint::new(0.0, 0.0), CGSize::new(1512.0, 982.0)));
    (active_frame, primary_h)
}

fn make_attr_string(text: &str, font: &NSFont, color: &NSColor) -> Retained<NSAttributedString> {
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

// ============================================================================
// Unit Tests (Sticky-Header Stitching, Overlap, Bottom-of-Page & Max-Height)
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    /// Synthesizes a rich, uniquely patterned tall document (`width x doc_height`) where every row
    /// has a distinct horizontal color pattern so pixel-exact stitching can be verified deterministically.
    fn synthesize_document_row(width: u32, doc_y: u32) -> Vec<u8> {
        let mut row = Vec::with_capacity((width as usize) * 4);
        // Deterministic pseudo-random per-row stripe pattern resembling text lines & UI cards
        let h1 = doc_y.wrapping_mul(2654435761);
        let h2 = doc_y.wrapping_mul(2246822519) ^ 0x5A5A_1234;
        for x in 0..width {
            let block = (x / 7) as u32;
            let r = ((h1.wrapping_add(block.wrapping_mul(37)) >> 16) & 0xFF) as u8;
            let g = ((h2.wrapping_add(block.wrapping_mul(73)) >> 14) & 0xFF) as u8;
            let b = ((doc_y.wrapping_mul(11).wrapping_add(x.wrapping_mul(5))) & 0xFF) as u8;
            row.extend_from_slice(&[r, g, b, 255]);
        }
        row
    }

    /// Renders a viewport frame at `scroll_y` with a FIXED sticky header (`0..header_h`)
    /// and a FIXED sticky footer (`(view_h - footer_h)..view_h`).
    fn render_viewport_with_sticky(
        width: u32,
        view_h: u32,
        header_h: u32,
        footer_h: u32,
        scroll_y: u32,
        header_tint: u8,
    ) -> RgbaFrame {
        let mut rgba = Vec::with_capacity((width as usize) * (view_h as usize) * 4);
        for y in 0..view_h {
            if y < header_h {
                // Fixed sticky navigation bar (can even vary slightly across frames like a clock!)
                for x in 0..width {
                    rgba.extend_from_slice(&[header_tint, 32, (x % 64) as u8, 255]);
                }
            } else if y >= view_h - footer_h {
                // Fixed sticky footer bar
                for _x in 0..width {
                    rgba.extend_from_slice(&[24, 28, 38, 255]);
                }
            } else {
                let doc_y = scroll_y + y;
                rgba.extend_from_slice(&synthesize_document_row(width, doc_y));
            }
        }
        RgbaFrame {
            width,
            height: view_h,
            rgba,
        }
    }

    #[test]
    fn find_vertical_overlap_ignores_sticky_header_and_footer_and_detects_exact_scroll() {
        let w = 120u32;
        let h = 200u32;
        // Top 18% = 36px, bottom 8% = 16px -> sticky header 30px & footer 14px sit strictly inside exclusion bands.
        let f0 = render_viewport_with_sticky(w, h, 30, 14, 0, 20);
        // Simulate clock tick in sticky header (header_tint 20 -> 55) + 60px downward scroll
        let f1 = render_viewport_with_sticky(w, h, 30, 14, 60, 55);

        let ov = find_vertical_overlap(&f0, &f1).expect("should find exact overlap despite sticky bars");
        assert_eq!(ov, h - 60, "expected overlap = 140 for 60px scroll on 200px viewport");

        // Also verify smaller scroll (16px) and larger scroll (100px)
        let f_small = render_viewport_with_sticky(w, h, 30, 14, 16, 20);
        assert_eq!(find_vertical_overlap(&f0, &f_small), Some(h - 16));

        let f_large = render_viewport_with_sticky(w, h, 30, 14, 100, 20);
        assert_eq!(find_vertical_overlap(&f0, &f_large), Some(h - 100));
    }

    #[test]
    fn stitch_scroll_frames_across_four_frames_with_sticky_header_and_footer() {
        let w = 120u32;
        let h = 200u32;
        let hdr = 30u32;
        let ftr = 14u32;

        // 4 frames scrolling by +60, +50, +70 -> total scroll advance = 180px -> expected height = 200 + 180 = 380px
        let f0 = render_viewport_with_sticky(w, h, hdr, ftr, 0, 18);
        let f1 = render_viewport_with_sticky(w, h, hdr, ftr, 60, 42);
        let f2 = render_viewport_with_sticky(w, h, hdr, ftr, 110, 64);
        let f3 = render_viewport_with_sticky(w, h, hdr, ftr, 180, 88);

        let stitched = stitch_scroll_frames(&[f0.clone(), f1, f2, f3], DEFAULT_MAX_SCROLL_HEIGHT)
            .expect("stitched 4-frame image");

        assert_eq!(stitched.width, w);
        assert_eq!(stitched.height, 380);
        assert_eq!(stitched.rgba.len(), (w * 380 * 4) as usize);

        let row_bytes = (w * 4) as usize;
        // 1. Top sticky header preserved from frame 0 (tint = 18)
        assert_eq!(stitched.rgba[0], 18);
        assert_eq!(stitched.rgba[1], 32);

        // 2. Every scrollable body row from y=36..(380-16)=364 matches exact underlying document row with ZERO duplication!
        for y in 36..364u32 {
            let expected = synthesize_document_row(w, y);
            let actual = &stitched.rgba[(y as usize * row_bytes)..((y as usize + 1) * row_bytes)];
            assert_eq!(actual, expected.as_slice(), "seam mismatch at stitched row {y}");
        }

        // 3. Bottom sticky footer preserved at the very bottom from final frame (RGB = [24, 28, 38, 255])
        let last_row_off = (379 as usize) * row_bytes;
        assert_eq!(&stitched.rgba[last_row_off..last_row_off + 4], &[24, 28, 38, 255]);
    }

    #[test]
    fn bottom_of_page_unchanged_frames_detected_and_not_duplicated() {
        let w = 100u32;
        let h = 180u32;
        let f0 = render_viewport_with_sticky(w, h, 24, 12, 0, 20);
        let f1 = render_viewport_with_sticky(w, h, 24, 12, 50, 20);
        // Duplicate frames at bottom of page (even with slight sticky header change)
        let f2_same = render_viewport_with_sticky(w, h, 24, 12, 50, 77);
        let f3_same = render_viewport_with_sticky(w, h, 24, 12, 50, 99);

        assert!(!is_frame_unchanged(&f0, &f1));
        assert!(is_frame_unchanged(&f1, &f2_same));
        assert!(find_vertical_overlap(&f1, &f2_same).is_none());

        let stitched = stitch_scroll_frames(&[f0, f1, f2_same, f3_same], DEFAULT_MAX_SCROLL_HEIGHT)
            .expect("stitched with bottom-of-page duplicates");
        // Height must be 180 + 50 = 230 (duplicates ignored!)
        assert_eq!(stitched.height, 230);
    }

    #[test]
    fn stitch_scroll_frames_clamps_strictly_to_max_height_and_rejects_blank_or_unrelated() {
        let w = 100u32;
        let h = 200u32;
        let f0 = render_viewport_with_sticky(w, h, 28, 12, 0, 20);
        let f1 = render_viewport_with_sticky(w, h, 28, 12, 60, 20);
        let f2 = render_viewport_with_sticky(w, h, 28, 12, 120, 20);
        let f3 = render_viewport_with_sticky(w, h, 28, 12, 180, 20);

        // Unclamped height would be 380; clamp to 275px
        let clamped = stitch_scroll_frames(&[f0.clone(), f1, f2, f3], 275).expect("clamped");
        assert_eq!(clamped.height, 275);
        assert_eq!(clamped.rgba.len(), (w * 275 * 4) as usize);

        // Clamp smaller than single frame height
        let tiny = stitch_scroll_frames(&[f0.clone()], 80).expect("tiny clamp");
        assert_eq!(tiny.height, 80);
        assert_eq!(tiny.rgba.len(), (w * 80 * 4) as usize);

        // Completely blank uniform frames return None for overlap
        let blank_a = RgbaFrame {
            width: w,
            height: h,
            rgba: vec![255u8; (w * h * 4) as usize],
        };
        let blank_b = blank_a.clone();
        assert!(is_frame_unchanged(&blank_a, &blank_b));
        assert!(find_vertical_overlap(&blank_a, &blank_b).is_none());

        // Completely unrelated non-overlapping scroll jump returns None for overlap
        let far = render_viewport_with_sticky(w, h, 28, 12, 9_000, 20);
        assert!(find_vertical_overlap(&f0, &far).is_none());
    }

    #[test]
    fn cocoa_to_cg_coordinate_conversion_and_badge_placement() {
        let primary_h = 900.0;
        let cocoa = CGRect::new(CGPoint::new(100.0, 400.0), CGSize::new(300.0, 400.0));
        let cg = cocoa_rect_to_cg_rect(cocoa, primary_h);
        assert!((cg.origin.x - 100.0).abs() < 1e-6);
        assert!((cg.origin.y - 100.0).abs() < 1e-6);
        assert!((cg.size.width - 300.0).abs() < 1e-6);
        assert!((cg.size.height - 400.0).abs() < 1e-6);

        let screen = CGRect::new(CGPoint::new(0.0, 0.0), CGSize::new(1440.0, 900.0));
        let badge_sz = CGSize::new(264.0, 36.0);
        let pos = choose_progress_badge_origin(screen, cocoa, badge_sz);
        // Should sit cleanly above the selection (y >= 800)
        assert!(pos.y >= cocoa.origin.y + cocoa.size.height);
    }

    #[test]
    fn encode_and_decode_stitched_frame_png_roundtrip_and_non_sticky_stitch() {
        let w = 96u32;
        let h = 160u32;
        // 3 frames with zero sticky header/footer (pure scrollable content from row 0..h)
        let f0 = render_viewport_with_sticky(w, h, 0, 0, 0, 0);
        let f1 = render_viewport_with_sticky(w, h, 0, 0, 48, 0);
        let f2 = render_viewport_with_sticky(w, h, 0, 0, 96, 0);

        let stitched = stitch_scroll_frames(&[f0, f1, f2], DEFAULT_MAX_SCROLL_HEIGHT)
            .expect("stitched non-sticky");
        assert_eq!(stitched.width, w);
        assert_eq!(stitched.height, 160 + 96);

        let row_bytes = (w * 4) as usize;
        for y in 0..stitched.height {
            let expected = synthesize_document_row(w, y);
            let actual = &stitched.rgba[(y as usize * row_bytes)..((y as usize + 1) * row_bytes)];
            assert_eq!(actual, expected.as_slice(), "row mismatch at {y}");
        }

        // Verify NSBitmapImageRep PNG encoding & decoding round-trip preserves exact dims & Retina scale
        let png = encode_frame_to_png(&stitched, 2.0).expect("encode stitched png");
        assert!(png.starts_with(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]));
        let (decoded, dpi) = decode_png_to_frame(&png).expect("decode stitched png");
        assert_eq!((decoded.width, decoded.height), (stitched.width, stitched.height));
        assert!((dpi - 2.0).abs() < 0.05, "expected ~2.0 dpi scale, got {dpi}");
    }
}
