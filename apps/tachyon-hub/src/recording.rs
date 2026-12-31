use std::cell::{Cell, RefCell};
use std::ffi::c_void;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::ptr::NonNull;
use std::time::{SystemTime, UNIX_EPOCH};

use block2::RcBlock;
use objc2::rc::{Retained, Weak};
use objc2::runtime::{AnyClass, AnyObject, ProtocolObject, Sel};
use objc2::{
    define_class, msg_send, sel, AnyThread, DefinedClass, Encode, Encoding, MainThreadMarker,
    MainThreadOnly, RefEncode,
};
use objc2_app_kit::{
    NSAppearance, NSAppearanceCustomization, NSAppearanceNameDarkAqua, NSApplication,
    NSApplicationActivationOptions, NSBackingStoreType, NSBitmapImageFileType, NSBitmapImageRep,
    NSButton, NSColor, NSEvent, NSEventMask, NSEventModifierFlags, NSEventType, NSFocusRingType,
    NSFont, NSFontAttributeName, NSForegroundColorAttributeName, NSImage, NSLineBreakMode,
    NSModalResponseOK, NSPasteboard, NSPasteboardWriting, NSRunningApplication, NSSavePanel,
    NSScreen, NSTextAlignment, NSTextField, NSTrackingArea, NSTrackingAreaOptions, NSView,
    NSWindow, NSWindowCollectionBehavior, NSWindowDidResizeNotification, NSWindowStyleMask,
    NSWindowWillCloseNotification,
};
use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use objc2_foundation::{
    NSArray, NSAttributedString, NSAttributedStringKey, NSDictionary, NSNotification,
    NSNotificationCenter, NSObject, NSObjectProtocol, NSString, NSURL,
};
use objc2_quartz_core::CATransaction;

use crate::config::format_retention_label;

#[link(name = "AVFoundation", kind = "framework")]
unsafe extern "C" {}

#[link(name = "AVKit", kind = "framework")]
unsafe extern "C" {}

#[link(name = "CoreMedia", kind = "framework")]
unsafe extern "C" {}

#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    fn CGImageGetWidth(image: *const c_void) -> usize;
    fn CGImageGetHeight(image: *const c_void) -> usize;
    fn CGImageRelease(image: *const c_void);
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

#[repr(C)]
#[derive(Debug, Copy, Clone, Default)]
struct CMTime {
    value: i64,
    timescale: i32,
    flags: u32,
    epoch: i64,
}

unsafe impl Encode for CMTime {
    const ENCODING: Encoding = Encoding::Struct(
        "?",
        &[i64::ENCODING, i32::ENCODING, u32::ENCODING, i64::ENCODING],
    );
}

unsafe impl RefEncode for CMTime {
    const ENCODING_REF: Encoding = Encoding::Pointer(&Self::ENCODING);
}

impl CMTime {
    fn from_seconds(secs: f64) -> Self {
        let timescale = 600i32;
        Self {
            value: (secs.max(0.0) * timescale as f64).round() as i64,
            timescale,
            flags: 1, // kCMTimeFlags_Valid
            epoch: 0,
        }
    }

    fn to_seconds(self) -> f64 {
        if (self.flags & 1) != 0 && self.timescale > 0 {
            (self.value as f64 / self.timescale as f64).max(0.0)
        } else {
            0.0
        }
    }
}

#[derive(Debug, Clone, Copy, Default)]
pub struct VideoMeta {
    pub width: u32,
    pub height: u32,
    pub duration_secs: f64,
    pub file_size_bytes: u64,
}

/// Probe exact duration, dimensions, and write a crisp PNG thumbnail using macOS native AVFoundation.
/// Zero external binaries, ~30–60ms, releases all CoreGraphics/AVFoundation objects immediately.
pub fn probe_and_thumbnail_video(video_path: &Path, thumb_out_path: &Path) -> VideoMeta {
    let file_size_bytes = fs::metadata(video_path).map(|m| m.len()).unwrap_or(0);
    let mut meta = VideoMeta {
        width: 0,
        height: 0,
        duration_secs: 0.0,
        file_size_bytes,
    };

    objc2::rc::autoreleasepool(|_| {
        let Some(asset_cls) = AnyClass::get(c"AVURLAsset") else {
            return;
        };
        let Some(gen_cls) = AnyClass::get(c"AVAssetImageGenerator") else {
            return;
        };

        let url = NSURL::fileURLWithPath(&NSString::from_str(&video_path.to_string_lossy()));
        let asset: Option<Retained<AnyObject>> = unsafe {
            msg_send![asset_cls, URLAssetWithURL: &*url, options: std::ptr::null::<AnyObject>()]
        };
        let Some(asset) = asset else {
            return;
        };

        let dur: CMTime = unsafe { msg_send![&*asset, duration] };
        meta.duration_secs = dur.to_seconds();

        // Try reading native video track dimensions first
        let vide_type = NSString::from_str("vide");
        let tracks: Option<Retained<NSArray<AnyObject>>> =
            unsafe { msg_send![&*asset, tracksWithMediaType: &*vide_type] };
        if let Some(tracks) = tracks {
            if !tracks.is_empty() {
                let tr = tracks.objectAtIndex(0);
                let nat_sz: CGSize = unsafe { msg_send![&*tr, naturalSize] };
                if nat_sz.width > 1.0 && nat_sz.height > 1.0 {
                    meta.width = nat_sz.width.round() as u32;
                    meta.height = nat_sz.height.round() as u32;
                }
            }
        }

        let img_gen: Option<Retained<AnyObject>> =
            unsafe { msg_send![gen_cls, assetImageGeneratorWithAsset: &*asset] };
        let Some(img_gen) = img_gen else {
            return;
        };
        unsafe {
            let _: () = msg_send![&*img_gen, setAppliesPreferredTrackTransform: true];
            let _: () = msg_send![&*img_gen, setMaximumSize: CGSize::new(640.0, 360.0)];
        }

        let grab_t = if meta.duration_secs > 0.6 {
            0.25
        } else {
            0.0
        };
        let req_time = CMTime::from_seconds(grab_t);
        let mut actual_time = CMTime::default();
        let mut err_ptr: *mut AnyObject = std::ptr::null_mut();

        let cg_img: *mut c_void = unsafe {
            msg_send![
                &*img_gen,
                copyCGImageAtTime: req_time,
                actualTime: &mut actual_time,
                error: &mut err_ptr
            ]
        };
        if cg_img.is_null() {
            return;
        }

        let thumb_w = unsafe { CGImageGetWidth(cg_img) } as u32;
        let thumb_h = unsafe { CGImageGetHeight(cg_img) } as u32;
        if meta.width == 0 || meta.height == 0 {
            meta.width = thumb_w;
            meta.height = thumb_h;
        }

        let rep_alloc = <NSBitmapImageRep as AnyThread>::alloc();
        let rep: Option<Retained<NSBitmapImageRep>> =
            unsafe { msg_send![rep_alloc, initWithCGImage: cg_img] };
        unsafe {
            CGImageRelease(cg_img);
        }

        if let Some(rep) = rep {
            let props = NSDictionary::new();
            if let Some(png_data) = unsafe {
                rep.representationUsingType_properties(NSBitmapImageFileType::PNG, &props)
            } {
                let _ = fs::write(thumb_out_path, png_data.to_vec());
            }
        }
    });

    meta
}

/// Put a video file URL onto `NSPasteboard` so `⌘V` directly attaches/pastes the recording in
/// Slack, GitHub PRs, Discord, Mail, Finder, etc.
pub fn write_video_file_to_pasteboard(path: &Path) -> bool {
    if !path.is_file() {
        return false;
    }
    let url = NSURL::fileURLWithPath(&NSString::from_str(&path.to_string_lossy()));
    let pb = NSPasteboard::generalPasteboard();
    pb.clearContents();
    let obj_ref: &ProtocolObject<dyn NSPasteboardWriting> = ProtocolObject::from_ref(&*url);
    let arr = NSArray::from_slice(&[obj_ref]);
    let ok = pb.writeObjects(&arr);
    if ok {
        crate::clipboard::mark_pasteboard_internal(&pb);
    }
    ok
}

/// Hardware-accelerated VideoToolbox MP4 conversion & optional trimming via macOS `/usr/bin/avconvert`.
pub fn transcode_or_trim_video(
    src: &Path,
    dst: &Path,
    preset: &str,
    start_secs: Option<f64>,
    duration_secs: Option<f64>,
) -> Result<(), String> {
    let mut cmd = Command::new("/usr/bin/avconvert");
    cmd.arg("--source")
        .arg(src)
        .arg("--output")
        .arg(dst)
        .arg("--preset")
        .arg(preset)
        .arg("--replace");

    if let Some(s) = start_secs {
        if s > 0.01 {
            cmd.arg("--start").arg(format!("{s:.2}"));
        }
    }
    if let Some(d) = duration_secs {
        if d > 0.05 {
            cmd.arg("--duration").arg(format!("{d:.2}"));
        }
    }

    let out = cmd
        .output()
        .map_err(|e| format!("avconvert failed: {e}"))?;
    if out.status.success() && dst.is_file() && fs::metadata(dst).map(|m| m.len()).unwrap_or(0) > 0
    {
        Ok(())
    } else {
        let stderr = String::from_utf8_lossy(&out.stderr);
        let msg = stderr
            .lines()
            .find(|l| !l.trim().is_empty())
            .unwrap_or("Export failed")
            .to_string();
        Err(msg)
    }
}

pub fn save_video_with_dialog(mtm: MainThreadMarker, src_path: &Path) -> Option<String> {
    if !src_path.is_file() {
        return None;
    }
    let ext = src_path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("mov");
    let now_secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    let default_name = default_recording_filename_for_unix(now_secs, ext);
    let home = std::env::var("HOME").unwrap_or_else(|_| "/tmp".to_string());
    let desktop = PathBuf::from(&home).join("Desktop");
    let dir = if desktop.is_dir() {
        desktop
    } else {
        PathBuf::from(home)
    };

    let panel = NSSavePanel::savePanel(mtm);
    panel.setTitle(Some(&NSString::from_str("Save Screen Recording")));
    panel.setCanCreateDirectories(true);
    panel.setNameFieldStringValue(&NSString::from_str(&default_name));
    let dir_url = NSURL::fileURLWithPath(&NSString::from_str(&dir.to_string_lossy()));
    panel.setDirectoryURL(Some(&dir_url));

    if panel.runModal() == NSModalResponseOK {
        if let Some(path_ns) = panel.URL().and_then(|u| u.path()) {
            let dst = PathBuf::from(path_ns.to_string());
            if fs::copy(src_path, &dst).is_ok() {
                return Some(
                    dst.file_name()
                        .map(|n| n.to_string_lossy().to_string())
                        .unwrap_or_else(|| default_name),
                );
            }
        }
    }
    None
}

pub fn format_duration_secs(secs: f64) -> String {
    let total = secs.max(0.0).round() as u64;
    let mins = total / 60;
    let rem = total % 60;
    format!("{mins}:{rem:02}")
}

pub fn format_file_size(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = 1024.0 * 1024.0;
    const GB: f64 = 1024.0 * 1024.0 * 1024.0;
    let b = bytes as f64;
    if b >= GB {
        format!("{:.2} GB", b / GB)
    } else if b >= 100.0 * MB {
        format!("{:.0} MB", b / MB)
    } else if b >= MB {
        format!("{:.1} MB", b / MB)
    } else {
        format!("{:.0} KB", (b / KB).max(1.0))
    }
}

pub fn validate_trim_range(start_str: &str, end_str: &str, total_secs: f64) -> Option<(f64, f64)> {
    let s = start_str.trim().parse::<f64>().ok()?.max(0.0);
    let e = end_str.trim().parse::<f64>().ok()?.min(total_secs.max(0.0));
    if !s.is_finite() || !e.is_finite() || e - s < 0.25 {
        return None;
    }
    Some((s, e - s))
}

fn default_recording_filename_for_unix(secs: i64, ext: &str) -> String {
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    let t = secs as libc::time_t;
    let ok = unsafe { !libc::localtime_r(&t, &mut tm).is_null() };
    if ok {
        format!(
            "FeatherRec_{:04}{:02}{:02}_{:02}{:02}{:02}.{ext}",
            tm.tm_year + 1900,
            tm.tm_mon + 1,
            tm.tm_mday,
            tm.tm_hour,
            tm.tm_min,
            tm.tm_sec
        )
    } else {
        format!("FeatherRec_{}.{ext}", secs.max(0))
    }
}

// ============================================================================
// Sleek Hover Pill Button (matching FeatherHub Obsidian theme)
// ============================================================================

struct RecPillIvars {
    hovered: Cell<bool>,
    primary: Cell<bool>,
    danger: Cell<bool>,
    selected: Cell<bool>,
}

define_class!(
    #[unsafe(super(NSButton))]
    #[thread_kind = MainThreadOnly]
    #[ivars = RecPillIvars]
    struct RecPillButton;

    unsafe impl NSObjectProtocol for RecPillButton {}

    impl RecPillButton {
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

impl RecPillButton {
    fn new(
        mtm: MainThreadMarker,
        frame: CGRect,
        title: &str,
        tooltip: &str,
        primary: bool,
        danger: bool,
        target: &NSObject,
        action: Sel,
    ) -> Retained<Self> {
        let this = mtm.alloc::<Self>().set_ivars(RecPillIvars {
            hovered: Cell::new(false),
            primary: Cell::new(primary),
            danger: Cell::new(danger),
            selected: Cell::new(false),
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
        if !title.is_empty() {
            btn.set_label_text(title, primary, danger);
        }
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

    fn set_label_text(&self, title: &str, primary: bool, danger: bool) {
        let font = NSFont::systemFontOfSize_weight(11.5, if primary { 0.32 } else { 0.22 });
        let fg = if primary {
            NSColor::whiteColor()
        } else if danger {
            NSColor::colorWithSRGBRed_green_blue_alpha(1.0, 0.56, 0.54, 0.98)
        } else {
            NSColor::colorWithCalibratedWhite_alpha(0.95, 0.90)
        };
        self.setAttributedTitle(&make_attr_str(title, &font, &fg));
    }

    fn set_selected(&self, sel: bool) {
        self.ivars().selected.set(sel);
        self.refresh_style();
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
            let bg = NSColor::colorWithCalibratedWhite_alpha(1.0, 0.05).CGColor();
            let bd = NSColor::colorWithCalibratedWhite_alpha(1.0, 0.09).CGColor();
            l.setBackgroundColor(Some(&bg));
            l.setBorderWidth(0.6);
            l.setBorderColor(Some(&bd));
        }
        CATransaction::commit();
    }
}

// ============================================================================
// Lightweight Native Screen Recording Preview, Trim & MP4 Compress Window
// ============================================================================

const REC_TOP_H: f64 = 48.0;
const REC_BOT_H: f64 = 48.0;
const REC_MIN_W: f64 = 640.0;
const REC_MIN_H: f64 = 460.0;

pub type VideoVaultReplacedCb = Box<dyn Fn(&str, PathBuf, VideoMeta)>;
pub type VideoVaultPinCb = Box<dyn Fn(&str) -> bool>;
pub type VideoVaultDeleteCb = Box<dyn Fn(&str)>;

#[derive(Clone)]
struct SendWeakRec(Weak<NSObject>);
unsafe impl Send for SendWeakRec {}
unsafe impl Sync for SendWeakRec {}

struct ExportDoneEnvelope {
    ctrl: SendWeakRec,
    shot_id: String,
    out_path: PathBuf,
    label: String,
    result: Result<VideoMeta, String>,
}

extern "C" fn deliver_export_done(ctx: *mut c_void) {
    if ctx.is_null() {
        return;
    }
    let env = unsafe { Box::from_raw(ctx as *mut ExportDoneEnvelope) };
    let Some(obj) = env.ctrl.0.load() else {
        return;
    };
    let ctrl: &RecordingEditorController =
        unsafe { &*(Retained::as_ptr(&obj) as *const RecordingEditorController) };
    ctrl.handle_export_finished(env.shot_id, env.out_path, env.label, env.result);
}

pub struct RecordingEditorIvars {
    window: Retained<NSWindow>,
    root_view: RefCell<Option<Retained<NSView>>>,
    top_bar: RefCell<Option<Retained<NSView>>>,
    top_div: RefCell<Option<Retained<NSView>>>,
    player_view: RefCell<Option<Retained<NSView>>>,
    player_obj: RefCell<Option<Retained<AnyObject>>>,
    bot_div: RefCell<Option<Retained<NSView>>>,
    bot_bar: RefCell<Option<Retained<NSView>>>,

    start_field: RefCell<Option<Retained<NSTextField>>>,
    end_field: RefCell<Option<Retained<NSTextField>>>,
    trim_btn: RefCell<Option<Retained<RecPillButton>>>,
    mp4_720_btn: RefCell<Option<Retained<RecPillButton>>>,
    mp4_1080_btn: RefCell<Option<Retained<RecPillButton>>>,
    export_status_lbl: RefCell<Option<Retained<NSTextField>>>,

    info_lbl: RefCell<Option<Retained<NSTextField>>>,
    delete_btn: RefCell<Option<Retained<RecPillButton>>>,
    save_btn: RefCell<Option<Retained<RecPillButton>>>,
    pin_btn: RefCell<Option<Retained<RecPillButton>>>,
    copy_btn: RefCell<Option<Retained<RecPillButton>>>,

    active_shot_id: RefCell<Option<String>>,
    active_path: RefCell<Option<PathBuf>>,
    active_meta: Cell<VideoMeta>,
    active_pinned: Cell<bool>,
    retention_hours: Cell<u32>,
    busy_exporting: Cell<bool>,
    is_open: Cell<bool>,
    modal_active: Cell<bool>,
    local_key_monitor: RefCell<Option<Retained<AnyObject>>>,

    on_replaced: RefCell<Option<VideoVaultReplacedCb>>,
    on_toggle_pin: RefCell<Option<VideoVaultPinCb>>,
    on_deleted: RefCell<Option<VideoVaultDeleteCb>>,
    on_copied: RefCell<Option<Box<dyn Fn()>>>,
}

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = RecordingEditorIvars]
    pub struct RecordingEditorController;

    unsafe impl NSObjectProtocol for RecordingEditorController {}

    impl RecordingEditorController {
        #[unsafe(method(onTrimClicked:))]
        fn on_trim_clicked(&self, _sender: Option<&NSObject>) {
            self.start_trim_export();
        }

        #[unsafe(method(onCompress720Clicked:))]
        fn on_compress_720_clicked(&self, _sender: Option<&NSObject>) {
            self.start_preset_export("Preset1280x720", "720p MP4");
        }

        #[unsafe(method(onCompress1080Clicked:))]
        fn on_compress_1080_clicked(&self, _sender: Option<&NSObject>) {
            self.start_preset_export("Preset1920x1080", "1080p MP4");
        }

        #[unsafe(method(onDeleteClicked:))]
        fn on_delete_clicked(&self, _sender: Option<&NSObject>) {
            self.perform_delete();
        }

        #[unsafe(method(onSaveClicked:))]
        fn on_save_clicked(&self, _sender: Option<&NSObject>) {
            let mtm = MainThreadMarker::from(self);
            self.perform_save(mtm);
        }

        #[unsafe(method(onPinClicked:))]
        fn on_pin_clicked(&self, _sender: Option<&NSObject>) {
            self.perform_toggle_pin();
        }

        #[unsafe(method(onCopyClicked:))]
        fn on_copy_clicked(&self, _sender: Option<&NSObject>) {
            self.perform_copy(true);
        }

        #[unsafe(method(onWindowDidResize:))]
        fn on_window_did_resize(&self, _notif: Option<&NSNotification>) {
            self.layout_subviews();
        }

        #[unsafe(method(onWindowWillClose:))]
        fn on_window_will_close(&self, _notif: Option<&NSNotification>) {
            self.cleanup_on_close();
        }
    }
);

impl RecordingEditorController {
    pub fn new(mtm: MainThreadMarker) -> Retained<Self> {
        let init_rect = CGRect::new(CGPoint::new(200.0, 200.0), CGSize::new(760.0, 520.0));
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
        window.setTitle(&NSString::from_str("TachyonHub — Screen Recording"));
        window.setMinSize(CGSize::new(REC_MIN_W, REC_MIN_H));
        window.setLevel(3); // NSFloatingWindowLevel: surfaces cleanly over active apps & Full-Screen Spaces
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

        let this = mtm.alloc::<Self>().set_ivars(RecordingEditorIvars {
            window,
            root_view: RefCell::new(None),
            top_bar: RefCell::new(None),
            top_div: RefCell::new(None),
            player_view: RefCell::new(None),
            player_obj: RefCell::new(None),
            bot_div: RefCell::new(None),
            bot_bar: RefCell::new(None),
            start_field: RefCell::new(None),
            end_field: RefCell::new(None),
            trim_btn: RefCell::new(None),
            mp4_720_btn: RefCell::new(None),
            mp4_1080_btn: RefCell::new(None),
            export_status_lbl: RefCell::new(None),
            info_lbl: RefCell::new(None),
            delete_btn: RefCell::new(None),
            save_btn: RefCell::new(None),
            pin_btn: RefCell::new(None),
            copy_btn: RefCell::new(None),
            active_shot_id: RefCell::new(None),
            active_path: RefCell::new(None),
            active_meta: Cell::new(VideoMeta::default()),
            active_pinned: Cell::new(false),
            retention_hours: Cell::new(24),
            busy_exporting: Cell::new(false),
            is_open: Cell::new(false),
            modal_active: Cell::new(false),
            local_key_monitor: RefCell::new(None),
            on_replaced: RefCell::new(None),
            on_toggle_pin: RefCell::new(None),
            on_deleted: RefCell::new(None),
            on_copied: RefCell::new(None),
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
        on_replaced: VideoVaultReplacedCb,
        on_toggle_pin: VideoVaultPinCb,
        on_deleted: VideoVaultDeleteCb,
        on_copied: Box<dyn Fn()>,
    ) {
        *self.ivars().on_replaced.borrow_mut() = Some(on_replaced);
        *self.ivars().on_toggle_pin.borrow_mut() = Some(on_toggle_pin);
        *self.ivars().on_deleted.borrow_mut() = Some(on_deleted);
        *self.ivars().on_copied.borrow_mut() = Some(on_copied);
    }

    pub fn open_video(
        &self,
        mtm: MainThreadMarker,
        shot_id: String,
        video_path: PathBuf,
        meta: VideoMeta,
        pinned: bool,
        retention_hours: u32,
    ) {
        *self.ivars().active_shot_id.borrow_mut() = Some(shot_id);
        *self.ivars().active_path.borrow_mut() = Some(video_path.clone());
        self.ivars().active_meta.set(meta);
        self.ivars().active_pinned.set(pinned);
        self.ivars().retention_hours.set(retention_hours.max(1));
        self.ivars().busy_exporting.set(false);

        if let Some(sf) = self.ivars().start_field.borrow().as_ref() {
            sf.setStringValue(&NSString::from_str("0.0"));
        }
        if let Some(ef) = self.ivars().end_field.borrow().as_ref() {
            ef.setStringValue(&NSString::from_str(&format!("{:.1}", meta.duration_secs.max(0.0))));
        }
        if let Some(st) = self.ivars().export_status_lbl.borrow().as_ref() {
            st.setStringValue(&NSString::from_str(""));
        }

        self.attach_player_for_path(&video_path);
        self.refresh_chrome_labels();

        // Size & center cleanly inside active screen
        let vis = active_screen_visible_frame(mtm);
        let target_w = 780.0_f64.min(vis.size.width * 0.80).max(REC_MIN_W);
        let target_h = 520.0_f64.min(vis.size.height * 0.80).max(REC_MIN_H);
        let win = &self.ivars().window;
        win.setContentSize(CGSize::new(target_w.round(), target_h.round()));
        let frame = win.frame();
        let x = vis.origin.x + (vis.size.width - frame.size.width) * 0.5;
        let y = vis.origin.y + (vis.size.height - frame.size.height) * 0.5;
        win.setFrame_display(
            CGRect::new(CGPoint::new(x.round(), y.round()), frame.size),
            true,
        );

        self.layout_subviews();
        self.ivars().is_open.set(true);
        self.start_key_monitor();

        let cur_app = NSRunningApplication::currentApplication();
        #[allow(deprecated)]
        let _ = cur_app.activateWithOptions(NSApplicationActivationOptions::ActivateIgnoringOtherApps);
        NSApplication::sharedApplication(mtm).activate();
        win.orderFrontRegardless();
        win.makeKeyAndOrderFront(None);
    }

    fn build_ui(&self, mtm: MainThreadMarker) {
        let sz = self
            .ivars()
            .window
            .contentRectForFrameRect(self.ivars().window.frame())
            .size;
        let root = NSView::initWithFrame(mtm.alloc(), CGRect::new(CGPoint::new(0.0, 0.0), sz));
        root.setWantsLayer(true);
        if let Some(l) = root.layer() {
            let bg = NSColor::colorWithSRGBRed_green_blue_alpha(0.071, 0.078, 0.102, 1.0).CGColor();
            l.setBackgroundColor(Some(&bg));
        }

        // === Top Controls Bar (Trim + Hardware MP4 Presets) ===
        let top = NSView::initWithFrame(
            mtm.alloc(),
            CGRect::new(CGPoint::new(0.0, sz.height - REC_TOP_H), CGSize::new(sz.width, REC_TOP_H)),
        );
        top.setWantsLayer(true);
        if let Some(l) = top.layer() {
            let bg = NSColor::colorWithSRGBRed_green_blue_alpha(0.052, 0.058, 0.078, 0.98).CGColor();
            l.setBackgroundColor(Some(&bg));
        }

        let trim_lbl = make_lbl(
            mtm,
            "Trim (s)",
            CGRect::new(CGPoint::new(14.0, 16.0), CGSize::new(48.0, 16.0)),
            NSFont::systemFontOfSize_weight(11.0, 0.2),
            NSColor::colorWithCalibratedWhite_alpha(1.0, 0.54),
        );
        top.addSubview(&trim_lbl);

        let start_f = make_compact_input(mtm, CGRect::new(CGPoint::new(66.0, 12.0), CGSize::new(50.0, 24.0)), "0.0");
        top.addSubview(&start_f);
        *self.ivars().start_field.borrow_mut() = Some(start_f);

        let dash_lbl = make_lbl(
            mtm,
            "–",
            CGRect::new(CGPoint::new(118.0, 15.0), CGSize::new(12.0, 16.0)),
            NSFont::systemFontOfSize(12.0),
            NSColor::colorWithCalibratedWhite_alpha(1.0, 0.45),
        );
        dash_lbl.setAlignment(NSTextAlignment::Center);
        top.addSubview(&dash_lbl);

        let end_f = make_compact_input(mtm, CGRect::new(CGPoint::new(132.0, 12.0), CGSize::new(50.0, 24.0)), "0.0");
        top.addSubview(&end_f);
        *self.ivars().end_field.borrow_mut() = Some(end_f);

        let trim_btn = RecPillButton::new(
            mtm,
            CGRect::new(CGPoint::new(188.0, 10.0), CGSize::new(56.0, 28.0)),
            "✂ Trim",
            "Trim recording using Apple Silicon hardware encoder",
            false,
            false,
            self,
            sel!(onTrimClicked:),
        );
        top.addSubview(&trim_btn);
        *self.ivars().trim_btn.borrow_mut() = Some(trim_btn);

        let sep = make_line(mtm, CGRect::new(CGPoint::new(254.0, 13.0), CGSize::new(1.0, 22.0)));
        top.addSubview(&sep);

        let p720 = RecPillButton::new(
            mtm,
            CGRect::new(CGPoint::new(265.0, 10.0), CGSize::new(82.0, 28.0)),
            "720p MP4",
            "Compact 720p H.264 MP4 preset (great for Slack / GitHub 10MB limit)",
            false,
            false,
            self,
            sel!(onCompress720Clicked:),
        );
        top.addSubview(&p720);
        *self.ivars().mp4_720_btn.borrow_mut() = Some(p720);

        let p1080 = RecPillButton::new(
            mtm,
            CGRect::new(CGPoint::new(353.0, 10.0), CGSize::new(88.0, 28.0)),
            "1080p MP4",
            "Crisp 1080p H.264 MP4 preset",
            false,
            false,
            self,
            sel!(onCompress1080Clicked:),
        );
        top.addSubview(&p1080);
        *self.ivars().mp4_1080_btn.borrow_mut() = Some(p1080);

        let st_lbl = make_lbl(
            mtm,
            "",
            CGRect::new(CGPoint::new(450.0, 16.0), CGSize::new((sz.width - 464.0).max(100.0), 16.0)),
            NSFont::systemFontOfSize_weight(11.0, 0.2),
            NSColor::colorWithSRGBRed_green_blue_alpha(0.42, 0.92, 0.88, 0.96),
        );
        st_lbl.setAlignment(NSTextAlignment::Right);
        st_lbl.setUsesSingleLineMode(true);
        st_lbl.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
        top.addSubview(&st_lbl);
        *self.ivars().export_status_lbl.borrow_mut() = Some(st_lbl);

        root.addSubview(&top);
        *self.ivars().top_bar.borrow_mut() = Some(top);

        let top_div = make_line(
            mtm,
            CGRect::new(CGPoint::new(0.0, sz.height - REC_TOP_H - 1.0), CGSize::new(sz.width, 1.0)),
        );
        root.addSubview(&top_div);
        *self.ivars().top_div.borrow_mut() = Some(top_div);

        // === Native AVPlayerView Center ===
        let player_frame = CGRect::new(
            CGPoint::new(0.0, REC_BOT_H + 1.0),
            CGSize::new(sz.width, (sz.height - REC_TOP_H - REC_BOT_H - 2.0).max(120.0)),
        );
        if let Some(pv_cls) = AnyClass::get(c"AVPlayerView") {
            let alloc: *mut AnyObject = unsafe { msg_send![pv_cls, alloc] };
            let pv_ptr: *mut NSView = unsafe { msg_send![alloc, initWithFrame: player_frame] };
            if let Some(pv) = unsafe { Retained::from_raw(pv_ptr) } {
                unsafe {
                    let _: () = msg_send![&*pv, setControlsStyle: 1isize]; // Inline
                    let _: () = msg_send![&*pv, setShowsFullScreenToggleButton: false];
                }
                root.addSubview(&pv);
                *self.ivars().player_view.borrow_mut() = Some(pv);
            }
        }

        // === Bottom Action Bar ===
        let bot_div = make_line(mtm, CGRect::new(CGPoint::new(0.0, REC_BOT_H), CGSize::new(sz.width, 1.0)));
        root.addSubview(&bot_div);
        *self.ivars().bot_div.borrow_mut() = Some(bot_div);

        let bot = NSView::initWithFrame(mtm.alloc(), CGRect::new(CGPoint::new(0.0, 0.0), CGSize::new(sz.width, REC_BOT_H)));
        bot.setWantsLayer(true);
        if let Some(l) = bot.layer() {
            let bg = NSColor::colorWithSRGBRed_green_blue_alpha(0.052, 0.058, 0.078, 0.98).CGColor();
            l.setBackgroundColor(Some(&bg));
        }

        let info_lbl = make_lbl(
            mtm,
            "Screen Recording",
            CGRect::new(CGPoint::new(14.0, 16.0), CGSize::new(300.0, 16.0)),
            NSFont::monospacedDigitSystemFontOfSize_weight(11.5, 0.22),
            NSColor::colorWithCalibratedWhite_alpha(0.95, 0.86),
        );
        info_lbl.setUsesSingleLineMode(true);
        info_lbl.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
        bot.addSubview(&info_lbl);
        *self.ivars().info_lbl.borrow_mut() = Some(info_lbl);

        let del_btn = RecPillButton::new(
            mtm,
            CGRect::new(CGPoint::new(0.0, 9.0), CGSize::new(34.0, 30.0)),
            "",
            "Delete recording from vault immediately (⌘⌫)",
            false,
            true,
            self,
            sel!(onDeleteClicked:),
        );
        if let Some(img) = NSImage::imageWithSystemSymbolName_accessibilityDescription(
            &NSString::from_str("trash"),
            None,
        ) {
            img.setTemplate(true);
            del_btn.setImage(Some(&img));
            del_btn.setContentTintColor(Some(&NSColor::colorWithSRGBRed_green_blue_alpha(
                1.0, 0.56, 0.54, 0.96,
            )));
        }
        bot.addSubview(&del_btn);
        *self.ivars().delete_btn.borrow_mut() = Some(del_btn);

        let save_btn = RecPillButton::new(
            mtm,
            CGRect::new(CGPoint::new(0.0, 9.0), CGSize::new(78.0, 30.0)),
            "Save ⌘S",
            "Save permanent copy to Desktop / chosen folder (⌘S)",
            false,
            false,
            self,
            sel!(onSaveClicked:),
        );
        bot.addSubview(&save_btn);
        *self.ivars().save_btn.borrow_mut() = Some(save_btn);

        let pin_btn = RecPillButton::new(
            mtm,
            CGRect::new(CGPoint::new(0.0, 9.0), CGSize::new(74.0, 30.0)),
            "Keep ⌘P",
            "Pin / exempt from auto-delete (⌘P)",
            false,
            false,
            self,
            sel!(onPinClicked:),
        );
        bot.addSubview(&pin_btn);
        *self.ivars().pin_btn.borrow_mut() = Some(pin_btn);

        let copy_btn = RecPillButton::new(
            mtm,
            CGRect::new(CGPoint::new(0.0, 9.0), CGSize::new(112.0, 30.0)),
            "Copy File ↩",
            "Copy video file to clipboard (ready to ⌘V in Slack / GitHub) and close",
            true,
            false,
            self,
            sel!(onCopyClicked:),
        );
        bot.addSubview(&copy_btn);
        *self.ivars().copy_btn.borrow_mut() = Some(copy_btn);

        root.addSubview(&bot);
        *self.ivars().bot_bar.borrow_mut() = Some(bot);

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
        let w = sz.width.max(REC_MIN_W);
        let h = sz.height.max(REC_MIN_H);

        if let Some(r) = self.ivars().root_view.borrow().as_ref() {
            r.setFrame(CGRect::new(CGPoint::new(0.0, 0.0), CGSize::new(w, h)));
        }
        if let Some(t) = self.ivars().top_bar.borrow().as_ref() {
            t.setFrame(CGRect::new(CGPoint::new(0.0, h - REC_TOP_H), CGSize::new(w, REC_TOP_H)));
        }
        if let Some(td) = self.ivars().top_div.borrow().as_ref() {
            td.setFrame(CGRect::new(CGPoint::new(0.0, h - REC_TOP_H - 1.0), CGSize::new(w, 1.0)));
        }
        if let Some(st) = self.ivars().export_status_lbl.borrow().as_ref() {
            st.setFrame(CGRect::new(
                CGPoint::new(450.0, 16.0),
                CGSize::new((w - 464.0).max(80.0), 16.0),
            ));
        }
        if let Some(pv) = self.ivars().player_view.borrow().as_ref() {
            pv.setFrame(CGRect::new(
                CGPoint::new(0.0, REC_BOT_H + 1.0),
                CGSize::new(w, (h - REC_TOP_H - REC_BOT_H - 2.0).max(120.0)),
            ));
        }
        if let Some(bd) = self.ivars().bot_div.borrow().as_ref() {
            bd.setFrame(CGRect::new(CGPoint::new(0.0, REC_BOT_H), CGSize::new(w, 1.0)));
        }
        if let Some(b) = self.ivars().bot_bar.borrow().as_ref() {
            b.setFrame(CGRect::new(CGPoint::new(0.0, 0.0), CGSize::new(w, REC_BOT_H)));
        }

        let mut rx = w - 12.0;
        let cp_w = 112.0;
        rx -= cp_w;
        if let Some(b) = self.ivars().copy_btn.borrow().as_ref() {
            b.setFrame(CGRect::new(CGPoint::new(rx, 9.0), CGSize::new(cp_w, 30.0)));
        }

        let pin_w = 74.0;
        rx -= pin_w + 6.0;
        if let Some(b) = self.ivars().pin_btn.borrow().as_ref() {
            b.setFrame(CGRect::new(CGPoint::new(rx, 9.0), CGSize::new(pin_w, 30.0)));
        }

        let sv_w = 78.0;
        rx -= sv_w + 6.0;
        if let Some(b) = self.ivars().save_btn.borrow().as_ref() {
            b.setFrame(CGRect::new(CGPoint::new(rx, 9.0), CGSize::new(sv_w, 30.0)));
        }

        let del_w = 34.0;
        rx -= del_w + 6.0;
        if let Some(b) = self.ivars().delete_btn.borrow().as_ref() {
            b.setFrame(CGRect::new(CGPoint::new(rx, 9.0), CGSize::new(del_w, 30.0)));
        }

        if let Some(lbl) = self.ivars().info_lbl.borrow().as_ref() {
            let lh = lbl.fittingSize().height;
            lbl.setFrame(CGRect::new(
                CGPoint::new(14.0, (REC_BOT_H - lh) * 0.5),
                CGSize::new((rx - 24.0).max(120.0), lh),
            ));
        }
    }

    fn attach_player_for_path(&self, path: &Path) {
        self.detach_player();
        let Some(player_cls) = AnyClass::get(c"AVPlayer") else {
            return;
        };
        let url = NSURL::fileURLWithPath(&NSString::from_str(&path.to_string_lossy()));
        let player: Option<Retained<AnyObject>> =
            unsafe { msg_send![player_cls, playerWithURL: &*url] };
        if let (Some(player), Some(pv)) = (player, self.ivars().player_view.borrow().as_ref()) {
            unsafe {
                let _: () = msg_send![&**pv, setPlayer: &*player];
            }
            *self.ivars().player_obj.borrow_mut() = Some(player);
        }
    }

    fn detach_player(&self) {
        if let Some(player) = self.ivars().player_obj.borrow_mut().take() {
            unsafe {
                let _: () = msg_send![&*player, pause];
            }
        }
        if let Some(pv) = self.ivars().player_view.borrow().as_ref() {
            unsafe {
                let _: () = msg_send![&**pv, setPlayer: std::ptr::null::<AnyObject>()];
            }
        }
    }

    fn refresh_chrome_labels(&self) {
        let meta = self.ivars().active_meta.get();
        let pinned = self.ivars().active_pinned.get();
        let ttl_lbl = format_retention_label(self.ivars().retention_hours.get());
        let ttl_str = if pinned {
            "📌 Kept".to_string()
        } else {
            format!("Auto-del {ttl_lbl}")
        };
        let dims = if meta.width > 0 && meta.height > 0 {
            format!("{}×{} · ", meta.width, meta.height)
        } else {
            String::new()
        };
        let text = format!(
            "{} · {}{} · {}",
            format_duration_secs(meta.duration_secs),
            dims,
            format_file_size(meta.file_size_bytes),
            ttl_str
        );
        if let Some(lbl) = self.ivars().info_lbl.borrow().as_ref() {
            lbl.setStringValue(&NSString::from_str(&text));
        }
        if let Some(pb) = self.ivars().pin_btn.borrow().as_ref() {
            pb.set_selected(pinned);
            pb.set_label_text(if pinned { "Kept ⌘P" } else { "Keep ⌘P" }, false, false);
        }
    }

    fn start_trim_export(&self) {
        if self.ivars().busy_exporting.get() {
            return;
        }
        let s_txt = self
            .ivars()
            .start_field
            .borrow()
            .as_ref()
            .map(|f| f.stringValue().to_string())
            .unwrap_or_default();
        let e_txt = self
            .ivars()
            .end_field
            .borrow()
            .as_ref()
            .map(|f| f.stringValue().to_string())
            .unwrap_or_default();
        let total = self.ivars().active_meta.get().duration_secs;
        let Some((start, dur)) = validate_trim_range(&s_txt, &e_txt, total) else {
            if let Some(st) = self.ivars().export_status_lbl.borrow().as_ref() {
                st.setStringValue(&NSString::from_str("Invalid trim range"));
            }
            return;
        };
        self.spawn_avconvert("Preset1920x1080", "Trimmed MP4", Some(start), Some(dur));
    }

    fn start_preset_export(&self, preset: &str, label: &str) {
        if self.ivars().busy_exporting.get() {
            return;
        }
        self.spawn_avconvert(preset, label, None, None);
    }

    fn spawn_avconvert(
        &self,
        preset: &str,
        label: &str,
        start_secs: Option<f64>,
        dur_secs: Option<f64>,
    ) {
        let Some(shot_id) = self.ivars().active_shot_id.borrow().clone() else {
            return;
        };
        let Some(src_path) = self.ivars().active_path.borrow().clone() else {
            return;
        };
        self.ivars().busy_exporting.set(true);
        if let Some(st) = self.ivars().export_status_lbl.borrow().as_ref() {
            st.setStringValue(&NSString::from_str(&format!("Exporting {label}…")));
        }

        let parent = src_path
            .parent()
            .map(|p| p.to_path_buf())
            .unwrap_or_else(std::env::temp_dir);
        let stem = src_path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("rec");
        let ts = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let out_path = parent.join(format!("{stem}_opt_{ts}.mp4"));
        let preset_owned = preset.to_string();
        let label_owned = label.to_string();
        let weak = SendWeakRec(Weak::new(self));

        std::thread::spawn(move || {
            let res = transcode_or_trim_video(&src_path, &out_path, &preset_owned, start_secs, dur_secs)
                .map(|_| {
                    let thumb_tmp = out_path.with_extension("png");
                    let meta = probe_and_thumbnail_video(&out_path, &thumb_tmp);
                    let _ = fs::remove_file(thumb_tmp);
                    meta
                });
            let ctx = Box::into_raw(Box::new(ExportDoneEnvelope {
                ctrl: weak,
                shot_id,
                out_path,
                label: label_owned,
                result: res,
            })) as *mut c_void;
            unsafe {
                dispatch_async_f(&_dispatch_main_q as *const c_void, ctx, deliver_export_done);
            }
        });
    }

    fn handle_export_finished(
        &self,
        shot_id: String,
        out_path: PathBuf,
        label: String,
        result: Result<VideoMeta, String>,
    ) {
        self.ivars().busy_exporting.set(false);
        match result {
            Ok(meta) => {
                if self.ivars().active_shot_id.borrow().as_deref() == Some(shot_id.as_str()) {
                    *self.ivars().active_path.borrow_mut() = Some(out_path.clone());
                    self.ivars().active_meta.set(meta);
                    if let Some(sf) = self.ivars().start_field.borrow().as_ref() {
                        sf.setStringValue(&NSString::from_str("0.0"));
                    }
                    if let Some(ef) = self.ivars().end_field.borrow().as_ref() {
                        ef.setStringValue(&NSString::from_str(&format!("{:.1}", meta.duration_secs)));
                    }
                    self.attach_player_for_path(&out_path);
                    self.refresh_chrome_labels();
                    if let Some(st) = self.ivars().export_status_lbl.borrow().as_ref() {
                        st.setStringValue(&NSString::from_str(&format!(
                            "✓ {label} ({})",
                            format_file_size(meta.file_size_bytes)
                        )));
                    }
                }
                if let Some(cb) = self.ivars().on_replaced.borrow().as_ref() {
                    cb(&shot_id, out_path, meta);
                }
            }
            Err(err) => {
                let _ = fs::remove_file(&out_path);
                if let Some(st) = self.ivars().export_status_lbl.borrow().as_ref() {
                    st.setStringValue(&NSString::from_str(&format!("⚠ {err}")));
                }
            }
        }
    }

    fn perform_copy(&self, close_after: bool) {
        let Some(path) = self.ivars().active_path.borrow().clone() else {
            return;
        };
        if write_video_file_to_pasteboard(&path) {
            if let Some(cb) = self.ivars().on_copied.borrow().as_ref() {
                cb();
            }
            if close_after {
                self.close_editor();
            } else if let Some(st) = self.ivars().export_status_lbl.borrow().as_ref() {
                st.setStringValue(&NSString::from_str("✓ Copied file to clipboard"));
            }
        }
    }

    fn perform_save(&self, mtm: MainThreadMarker) {
        let Some(path) = self.ivars().active_path.borrow().clone() else {
            return;
        };
        self.ivars().modal_active.set(true);
        let saved = save_video_with_dialog(mtm, &path);
        self.ivars().modal_active.set(false);
        if let Some(name) = saved {
            if let Some(st) = self.ivars().export_status_lbl.borrow().as_ref() {
                st.setStringValue(&NSString::from_str(&format!("✓ Saved {name}")));
            }
        }
    }

    fn perform_toggle_pin(&self) {
        let Some(id) = self.ivars().active_shot_id.borrow().clone() else {
            return;
        };
        if let Some(cb) = self.ivars().on_toggle_pin.borrow().as_ref() {
            let now_pinned = cb(&id);
            self.ivars().active_pinned.set(now_pinned);
            self.refresh_chrome_labels();
        }
    }

    fn perform_delete(&self) {
        let shot_id = self.ivars().active_shot_id.borrow_mut().take();
        self.close_editor();
        if let Some(id) = shot_id {
            if let Some(cb) = self.ivars().on_deleted.borrow().as_ref() {
                cb(&id);
            }
        }
    }

    fn close_editor(&self) {
        self.cleanup_on_close();
        self.ivars().window.orderOut(None);
    }

    fn cleanup_on_close(&self) {
        self.ivars().is_open.set(false);
        self.stop_key_monitor();
        self.detach_player();
    }

    fn is_typing_in_trim_field(&self) -> bool {
        let Some(resp) = self.ivars().window.firstResponder() else {
            return false;
        };
        // NSTextView field editor is first responder whenever an NSTextField is focused
        let has_sel: bool = unsafe { msg_send![&*resp, respondsToSelector: sel!(hasMarkedText)] };
        has_sel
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
            let Some(ev_win) = ev.window(mtm) else {
                return ev_ptr.as_ptr();
            };
            if Retained::as_ptr(&ev_win) != Retained::as_ptr(&ctrl.ivars().window) {
                return ev_ptr.as_ptr();
            }

            let kc = ev.keyCode();
            let flags = ev.modifierFlags();
            let cmd = flags.contains(NSEventModifierFlags::Command);
            let opt = flags.contains(NSEventModifierFlags::Option);
            let ctrl_k = flags.contains(NSEventModifierFlags::Control);

            if ctrl.is_typing_in_trim_field() {
                if kc == 53 {
                    ctrl.ivars().window.makeFirstResponder(None);
                    return std::ptr::null_mut();
                }
                if kc == 36 || kc == 76 {
                    ctrl.ivars().window.makeFirstResponder(None);
                    ctrl.start_trim_export();
                    return std::ptr::null_mut();
                }
                return ev_ptr.as_ptr();
            }

            if kc == 53 || (cmd && !opt && !ctrl_k && kc == 13) {
                ctrl.close_editor();
                return std::ptr::null_mut();
            }
            if !cmd && !opt && !ctrl_k && (kc == 36 || kc == 76) {
                ctrl.perform_copy(true);
                return std::ptr::null_mut();
            }
            if cmd && !opt && !ctrl_k {
                match kc {
                    8 => {
                        ctrl.perform_copy(true);
                        return std::ptr::null_mut();
                    }
                    1 => {
                        ctrl.perform_save(mtm);
                        return std::ptr::null_mut();
                    }
                    35 => {
                        ctrl.perform_toggle_pin();
                        return std::ptr::null_mut();
                    }
                    51 => {
                        ctrl.perform_delete();
                        return std::ptr::null_mut();
                    }
                    _ => {}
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

fn make_attr_str(text: &str, font: &NSFont, color: &NSColor) -> Retained<NSAttributedString> {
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

fn make_line(mtm: MainThreadMarker, frame: CGRect) -> Retained<NSView> {
    let v = NSView::initWithFrame(mtm.alloc(), frame);
    v.setWantsLayer(true);
    if let Some(l) = v.layer() {
        let bg = NSColor::colorWithCalibratedWhite_alpha(1.0, 0.10).CGColor();
        l.setBackgroundColor(Some(&bg));
    }
    v
}

fn make_lbl(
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
    l.setFont(Some(&font));
    l.setTextColor(Some(&color));
    l
}

fn make_compact_input(mtm: MainThreadMarker, frame: CGRect, initial: &str) -> Retained<NSTextField> {
    let f = NSTextField::initWithFrame(mtm.alloc(), frame);
    f.setStringValue(&NSString::from_str(initial));
    f.setBezeled(false);
    f.setDrawsBackground(false);
    f.setEditable(true);
    f.setSelectable(true);
    f.setAlignment(NSTextAlignment::Center);
    f.setFocusRingType(NSFocusRingType::None);
    f.setFont(Some(&NSFont::monospacedDigitSystemFontOfSize_weight(11.5, 0.2)));
    f.setTextColor(Some(&NSColor::whiteColor()));
    f.setWantsLayer(true);
    if let Some(l) = f.layer() {
        l.setCornerRadius(6.0);
        l.setMasksToBounds(true);
        let bg = NSColor::colorWithCalibratedWhite_alpha(1.0, 0.08).CGColor();
        l.setBackgroundColor(Some(&bg));
        l.setBorderWidth(0.75);
        let bd = NSColor::colorWithCalibratedWhite_alpha(1.0, 0.14).CGColor();
        l.setBorderColor(Some(&bd));
    }
    f
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_duration_sizes_and_validates_trim_ranges() {
        assert_eq!(format_duration_secs(0.0), "0:00");
        assert_eq!(format_duration_secs(14.4), "0:14");
        assert_eq!(format_duration_secs(75.2), "1:15");

        assert_eq!(format_file_size(512 * 1024), "512 KB");
        assert_eq!(format_file_size(8_500_000), "8.1 MB");

        assert_eq!(validate_trim_range("1.5", "6.5", 10.0), Some((1.5, 5.0)));
        assert_eq!(validate_trim_range("0", "20", 10.0), Some((0.0, 10.0)));
        assert_eq!(validate_trim_range("5.0", "5.1", 10.0), None);
        assert_eq!(validate_trim_range("8.0", "3.0", 10.0), None);

        let fname = default_recording_filename_for_unix(1_700_000_000, "mp4");
        assert!(fname.starts_with("FeatherRec_"));
        assert!(fname.ends_with(".mp4"));
    }
}
