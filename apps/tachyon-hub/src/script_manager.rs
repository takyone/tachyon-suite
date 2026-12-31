//! TachyonHub Jobs & Services Manager Window.
//!
//! Manages all unified job kinds (`Server`, `MCP`, `Cron`, `OneShot`) stored in
//! `~/.config/tachyon-hub/jobs.json` with live process/port status, live log tailing,
//! loopback-only HTTP mini-Postman, and MCP `tools/list` + `tools/call` probing.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::ffi::c_void;
use std::path::{Path, PathBuf};
use std::process::Command;

use objc2::rc::{Retained, Weak};
use objc2::runtime::{AnyClass, AnyObject, Sel};
use objc2::{define_class, msg_send, sel, DefinedClass, MainThreadMarker, MainThreadOnly};
use objc2_app_kit::{
    NSAppearance, NSAppearanceCustomization, NSAppearanceNameDarkAqua, NSApplication,
    NSBackingStoreType, NSBezierPath, NSBezelStyle, NSButton, NSButtonType, NSColor,
    NSControlStateValueOff, NSControlStateValueOn, NSControlTextDidChangeNotification, NSEvent,
    NSEventModifierFlags, NSFont, NSImage, NSImageScaling, NSImageView, NSLineBreakMode, NSMenu,
    NSMenuItem, NSPasteboard, NSPasteboardTypeString, NSPopUpButton, NSScreen, NSScrollView,
    NSTextAlignment, NSTextField, NSTextView, NSTrackingArea, NSTrackingAreaOptions, NSView,
    NSWindow, NSWindowStyleMask,
};
use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use objc2_foundation::{
    NSNotification, NSNotificationCenter, NSObject, NSObjectProtocol, NSRange, NSString, NSTimer,
    NSURL,
};
use objc2_quartz_core::CATransaction;

use crate::config::{config_dir, now_unix, FeatherHubConfig};
use crate::job_probe::{
    self, HttpTestRequest, HttpTestResponse, McpProbeResult, McpToolCallResult, McpToolSummary,
};
use crate::jobs::{
    self, CronSchedule, GatewayExposeMode, HttpPreset, JobDef, JobKind, JobRunOutput, JobRunState,
    JobRuntimeStatus, McpTransport, CRON_PRESETS,
};
use crate::mcp_gateway::{self, GatewayServerStatus};

const WIN_W: f64 = 1004.0;
const WIN_H: f64 = 660.0;
const SIDEBAR_W: f64 = 286.0;
const RIGHT_X: f64 = SIDEBAR_W + 18.0;
const RIGHT_W: f64 = WIN_W - RIGHT_X - 18.0;
const PANE_Y: f64 = 14.0;
const PANE_H: f64 = 536.0;
const CONFIG_CARD_TOP_Y: f64 = 372.0;
const STANDARD_CARD_H: f64 = 122.0;
const MCP_CARD_H: f64 = 168.0;

#[derive(Debug, Clone, Copy)]
struct ConfigCardLayout {
    card_frame: CGRect,
    env_label_frame: CGRect,
    env_editor_frame: CGRect,
}

fn compute_config_card_layout(kind: JobKind) -> ConfigCardLayout {
    let card_h = if kind == JobKind::Mcp {
        MCP_CARD_H
    } else {
        STANDARD_CARD_H
    };
    let card_y = CONFIG_CARD_TOP_Y - card_h;
    let env_lbl_y = card_y - 24.0;
    let env_editor_h = env_lbl_y - 12.0;
    ConfigCardLayout {
        card_frame: CGRect::new(CGPoint::new(0.0, card_y), CGSize::new(RIGHT_W, card_h)),
        env_label_frame: CGRect::new(CGPoint::new(0.0, env_lbl_y), CGSize::new(RIGHT_W, 16.0)),
        env_editor_frame: CGRect::new(CGPoint::new(0.0, 6.0), CGSize::new(RIGHT_W, env_editor_h)),
    }
}

#[derive(Debug, Clone, Copy)]
struct SidebarTopBarLayout {
    title_frame: CGRect,
    clients_btn_frame: CGRect,
    new_btn_frame: CGRect,
}

fn compute_sidebar_top_bar_layout(sidebar_w: f64, win_h: f64) -> SidebarTopBarLayout {
    const LEFT_PAD: f64 = 12.0;
    const RIGHT_PAD: f64 = 12.0;
    const BTN_GAP: f64 = 10.0;
    const CLIENTS_W: f64 = 76.0;
    const NEW_W: f64 = 88.0;

    let new_x = sidebar_w - RIGHT_PAD - NEW_W;
    let clients_x = new_x - BTN_GAP - CLIENTS_W;
    let title_w = (clients_x - BTN_GAP - LEFT_PAD).max(60.0);

    SidebarTopBarLayout {
        title_frame: CGRect::new(
            CGPoint::new(LEFT_PAD, win_h - 34.0),
            CGSize::new(title_w, 20.0),
        ),
        clients_btn_frame: CGRect::new(
            CGPoint::new(clients_x, win_h - 36.0),
            CGSize::new(CLIENTS_W, 24.0),
        ),
        new_btn_frame: CGRect::new(
            CGPoint::new(new_x, win_h - 36.0),
            CGSize::new(NEW_W, 24.0),
        ),
    }
}

#[derive(Debug, Clone, Copy)]
struct McpCardLayout {
    header_title: CGRect,
    header_hint: CGRect,
    transport_lbl: CGRect,
    transport_popup: CGRect,
    port_lbl: CGRect,
    port_field: CGRect,
    endpoint_lbl: CGRect,
    endpoint_field: CGRect,
    gateway_lbl: CGRect,
    gateway_popup: CGRect,
    standby_chk: CGRect,
    keepalive_chk: CGRect,
    clients_gateway_btn: CGRect,
    divider: CGRect,
    secret_lbl: CGRect,
    secret_key_field: CGRect,
    secret_val_field: CGRect,
    add_secret_btn: CGRect,
    remove_secret_btn: CGRect,
    secrets_list_lbl: CGRect,
    clear_secrets_btn: CGRect,
}

fn compute_mcp_card_layout(card_w: f64) -> McpCardLayout {
    const CLIENTS_GW_W: f64 = 144.0;
    let clients_gw_x = card_w - 14.0 - CLIENTS_GW_W;

    McpCardLayout {
        header_title: CGRect::new(CGPoint::new(14.0, 144.0), CGSize::new(190.0, 16.0)),
        header_hint: CGRect::new(
            CGPoint::new(210.0, 144.0),
            CGSize::new((card_w - 224.0).max(120.0), 16.0),
        ),
        transport_lbl: CGRect::new(CGPoint::new(14.0, 114.0), CGSize::new(64.0, 16.0)),
        transport_popup: CGRect::new(CGPoint::new(82.0, 110.0), CGSize::new(136.0, 25.0)),
        port_lbl: CGRect::new(CGPoint::new(232.0, 114.0), CGSize::new(34.0, 16.0)),
        port_field: CGRect::new(CGPoint::new(270.0, 111.0), CGSize::new(86.0, 24.0)),
        endpoint_lbl: CGRect::new(CGPoint::new(370.0, 114.0), CGSize::new(60.0, 16.0)),
        endpoint_field: CGRect::new(
            CGPoint::new(432.0, 111.0),
            CGSize::new((card_w - 446.0).max(100.0), 24.0),
        ),
        gateway_lbl: CGRect::new(CGPoint::new(14.0, 81.0), CGSize::new(56.0, 16.0)),
        gateway_popup: CGRect::new(CGPoint::new(74.0, 77.0), CGSize::new(138.0, 25.0)),
        standby_chk: CGRect::new(CGPoint::new(222.0, 79.0), CGSize::new(146.0, 20.0)),
        keepalive_chk: CGRect::new(CGPoint::new(376.0, 79.0), CGSize::new(136.0, 20.0)),
        clients_gateway_btn: CGRect::new(
            CGPoint::new(clients_gw_x, 77.0),
            CGSize::new(CLIENTS_GW_W, 24.0),
        ),
        divider: CGRect::new(
            CGPoint::new(14.0, 69.0),
            CGSize::new((card_w - 28.0).max(100.0), 0.8),
        ),
        secret_lbl: CGRect::new(CGPoint::new(14.0, 40.0), CGSize::new(46.0, 16.0)),
        secret_key_field: CGRect::new(CGPoint::new(64.0, 37.0), CGSize::new(178.0, 24.0)),
        secret_val_field: CGRect::new(CGPoint::new(252.0, 37.0), CGSize::new(206.0, 24.0)),
        add_secret_btn: CGRect::new(CGPoint::new(470.0, 36.0), CGSize::new(96.0, 25.0)),
        remove_secret_btn: CGRect::new(CGPoint::new(578.0, 36.0), CGSize::new(90.0, 25.0)),
        secrets_list_lbl: CGRect::new(
            CGPoint::new(14.0, 10.0),
            CGSize::new((card_w - 106.0).max(120.0), 16.0),
        ),
        clear_secrets_btn: CGRect::new(
            CGPoint::new(card_w - 82.0, 8.0),
            CGSize::new(68.0, 20.0),
        ),
    }
}

#[derive(Debug, Clone, Copy)]
struct HeaderLayout {
    title_frame: CGRect,
    primary_frame: CGRect,
    stop_frame: Option<CGRect>,
    restart_frame: Option<CGRect>,
    save_frame: CGRect,
    delete_frame: CGRect,
}

/// Computes non-overlapping, right-aligned header button frames with Push-bezel-safe gaps (>= 10pt)
/// and clamps the title label width cleanly before the leftmost visible button.
fn compute_header_layout(
    right_x: f64,
    right_w: f64,
    title_y: f64,
    btn_y: f64,
    is_service: bool,
    is_running: bool,
) -> HeaderLayout {
    const BTN_H: f64 = 26.0;
    const BTN_GAP: f64 = 10.0;
    const GROUP_GAP: f64 = 16.0;

    let mut cursor = right_x + right_w;

    let del_w = 66.0;
    cursor -= del_w;
    let delete_frame = CGRect::new(CGPoint::new(cursor, btn_y), CGSize::new(del_w, BTN_H));

    let save_w = 60.0;
    cursor -= BTN_GAP + save_w;
    let save_frame = CGRect::new(CGPoint::new(cursor, btn_y), CGSize::new(save_w, BTN_H));

    cursor -= GROUP_GAP;

    let restart_frame = if is_service {
        let w = 84.0;
        cursor -= w;
        let f = CGRect::new(CGPoint::new(cursor, btn_y), CGSize::new(w, BTN_H));
        cursor -= BTN_GAP;
        Some(f)
    } else {
        None
    };

    let stop_frame = if is_service || is_running {
        let w = 70.0;
        cursor -= w;
        let f = CGRect::new(CGPoint::new(cursor, btn_y), CGSize::new(w, BTN_H));
        cursor -= BTN_GAP;
        Some(f)
    } else {
        None
    };

    let prim_w = if is_service { 86.0 } else { 98.0 };
    cursor -= prim_w;
    let primary_frame = CGRect::new(CGPoint::new(cursor, btn_y), CGSize::new(prim_w, BTN_H));

    let title_w = (cursor - right_x - 14.0).max(160.0);
    let title_frame = CGRect::new(CGPoint::new(right_x, title_y), CGSize::new(title_w, 22.0));

    HeaderLayout {
        title_frame,
        primary_frame,
        stop_frame,
        restart_frame,
        save_frame,
        delete_frame,
    }
}

const HEADER_ICON_SIZE: f64 = 22.0;
const HEADER_ICON_TITLE_SHIFT: f64 = 28.0;
const SIDEBAR_ICON_X: f64 = 22.0;
const SIDEBAR_ICON_Y: f64 = 13.0;
const SIDEBAR_ICON_SIZE: f64 = 20.0;
const SIDEBAR_TEXT_X_WITH_ICON: f64 = 46.0;

fn adjusted_header_title_frame(base: CGRect, has_icon: bool) -> CGRect {
    if has_icon {
        CGRect::new(
            CGPoint::new(base.origin.x + HEADER_ICON_TITLE_SHIFT, base.origin.y),
            CGSize::new(
                (base.size.width - HEADER_ICON_TITLE_SHIFT).max(120.0),
                base.size.height,
            ),
        )
    } else {
        base
    }
}

#[derive(Debug, Clone, Copy)]
struct IconPickerRowLayout {
    label_frame: CGRect,
    emoji_x0: f64,
    emoji_w: f64,
    emoji_h: f64,
    emoji_stride: f64,
    preview_frame: CGRect,
    pick_btn_frame: CGRect,
    clear_btn_frame: CGRect,
}

fn compute_icon_picker_row_layout(right_w: f64, y: f64) -> IconPickerRowLayout {
    const BTN_GAP: f64 = 10.0;
    const PREVIEW_SIZE: f64 = 22.0;
    const PICK_W: f64 = 96.0;
    const CLEAR_W: f64 = 26.0;
    const ROW_H: f64 = 22.0;

    let clear_x = right_w - CLEAR_W;
    let pick_x = clear_x - BTN_GAP - PICK_W;
    let preview_x = pick_x - BTN_GAP - PREVIEW_SIZE;

    IconPickerRowLayout {
        label_frame: CGRect::new(CGPoint::new(0.0, y + 3.0), CGSize::new(76.0, 16.0)),
        emoji_x0: 80.0,
        emoji_w: 34.0,
        emoji_h: ROW_H,
        emoji_stride: 42.0,
        preview_frame: CGRect::new(
            CGPoint::new(preview_x, y),
            CGSize::new(PREVIEW_SIZE, PREVIEW_SIZE),
        ),
        pick_btn_frame: CGRect::new(CGPoint::new(pick_x, y), CGSize::new(PICK_W, ROW_H)),
        clear_btn_frame: CGRect::new(CGPoint::new(clear_x, y), CGSize::new(CLEAR_W, ROW_H)),
    }
}

const SIDEBAR_FILTER_SPECS: [(SidebarKindFilter, &str, &str, f64); 5] = [
    (SidebarKindFilter::All, "All", "all", 34.0),
    (SidebarKindFilter::Server, "Server", "server", 52.0),
    (SidebarKindFilter::Mcp, "MCP", "mcp", 42.0),
    (SidebarKindFilter::Cron, "Cron", "cron", 44.0),
    (SidebarKindFilter::OneShot, "One-shot", "one_shot", 70.0),
];

const JOB_EMOJI_PRESETS: &[&str] = &[
    "🚀", "🔌", "⏰", "⚡", "🛠", "🌐", "📦", "🧪", "📂", "🔍",
];

#[link(name = "System", kind = "dylib")]
unsafe extern "C" {
    static _dispatch_main_q: c_void;
    fn dispatch_async_f(
        queue: *const c_void,
        context: *mut c_void,
        work: extern "C" fn(*mut c_void),
    );
}

#[derive(Clone)]
struct SendWeakMgr(Weak<NSObject>);
unsafe impl Send for SendWeakMgr {}
unsafe impl Sync for SendWeakMgr {}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JobDetailTab {
    Config = 0,
    Logs = 1,
    Test = 2,
}

impl JobDetailTab {
    pub fn from_u8(v: u8) -> Self {
        match v {
            1 => JobDetailTab::Logs,
            2 => JobDetailTab::Test,
            _ => JobDetailTab::Config,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SidebarKindFilter {
    All,
    Server,
    Mcp,
    Cron,
    OneShot,
}

impl SidebarKindFilter {
    fn from_tag(tag: &str) -> Self {
        match tag {
            "server" => SidebarKindFilter::Server,
            "mcp" => SidebarKindFilter::Mcp,
            "cron" => SidebarKindFilter::Cron,
            "one_shot" => SidebarKindFilter::OneShot,
            _ => SidebarKindFilter::All,
        }
    }

    fn matches(self, kind: JobKind) -> bool {
        match self {
            SidebarKindFilter::All => true,
            SidebarKindFilter::Server => kind == JobKind::Server,
            SidebarKindFilter::Mcp => kind == JobKind::Mcp,
            SidebarKindFilter::Cron => kind == JobKind::Cron,
            SidebarKindFilter::OneShot => kind == JobKind::OneShot,
        }
    }
}

enum MgrDelivery {
    StatusesRefreshed(HashMap<String, JobRuntimeStatus>),
    ActionFinished {
        job_id: String,
        ok: bool,
        message: String,
        statuses: HashMap<String, JobRuntimeStatus>,
    },
    HttpResult {
        seq: u64,
        job_id: String,
        result: Result<HttpTestResponse, String>,
    },
    McpListResult {
        seq: u64,
        job_id: String,
        result: Result<McpProbeResult, String>,
    },
    McpCallResult {
        seq: u64,
        job_id: String,
        tool_name: String,
        result: Result<McpToolCallResult, String>,
    },
    McpGatewaySynced {
        seq: u64,
        job_id: String,
        result: Result<GatewayServerStatus, String>,
    },
    OneShotTestResult {
        seq: u64,
        job_id: String,
        result: Result<JobRunOutput, String>,
        statuses: HashMap<String, JobRuntimeStatus>,
    },
}

struct MgrEnvelope {
    ctrl: SendWeakMgr,
    payload: MgrDelivery,
}

extern "C" fn deliver_mgr_on_main(ctx: *mut c_void) {
    if ctx.is_null() {
        return;
    }
    let env = unsafe { Box::from_raw(ctx as *mut MgrEnvelope) };
    let Some(obj) = env.ctrl.0.load() else {
        return;
    };
    let ctrl: &ScriptManagerController =
        unsafe { &*(Retained::as_ptr(&obj) as *const ScriptManagerController) };
    ctrl.handle_delivery(env.payload);
}

fn dispatch_mgr_to_main(weak_ctrl: SendWeakMgr, payload: MgrDelivery) {
    let ctx = Box::into_raw(Box::new(MgrEnvelope {
        ctrl: weak_ctrl,
        payload,
    })) as *mut c_void;
    unsafe {
        dispatch_async_f(&_dispatch_main_q as *const c_void, ctx, deliver_mgr_on_main);
    }
}

// === Flipped Scroll Document View ===
pub struct MgrFlippedIvars {}
define_class!(
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[ivars = MgrFlippedIvars]
    pub struct MgrFlippedView;

    unsafe impl NSObjectProtocol for MgrFlippedView {}
    impl MgrFlippedView {
        #[unsafe(method(isFlipped))]
        fn is_flipped(&self) -> bool {
            true
        }
    }
);
impl MgrFlippedView {
    fn new(mtm: MainThreadMarker, frame: CGRect) -> Retained<Self> {
        let this = mtm.alloc::<Self>().set_ivars(MgrFlippedIvars {});
        unsafe { msg_send![super(this), initWithFrame: frame] }
    }
}

// === Sleek Hover Pill Button ===
pub struct MgrPillIvars {
    hovered: Cell<bool>,
    selected: Cell<bool>,
    tag_str: RefCell<String>,
}

define_class!(
    #[unsafe(super(NSButton))]
    #[thread_kind = MainThreadOnly]
    #[ivars = MgrPillIvars]
    pub struct MgrPillButton;

    unsafe impl NSObjectProtocol for MgrPillButton {}

    impl MgrPillButton {
        #[unsafe(method(mouseEntered:))]
        fn mouse_entered(&self, _ev: &NSEvent) {
            self.ivars().hovered.set(true);
            self.refresh_bg();
        }

        #[unsafe(method(mouseExited:))]
        fn mouse_exited(&self, _ev: &NSEvent) {
            self.ivars().hovered.set(false);
            self.refresh_bg();
        }
    }
);

impl MgrPillButton {
    fn new(
        mtm: MainThreadMarker,
        title: &str,
        tag: &str,
        frame: CGRect,
        target: &NSObject,
        action: Sel,
    ) -> Retained<Self> {
        let this = mtm.alloc::<Self>().set_ivars(MgrPillIvars {
            hovered: Cell::new(false),
            selected: Cell::new(false),
            tag_str: RefCell::new(tag.to_string()),
        });
        let btn: Retained<Self> = unsafe { msg_send![super(this), initWithFrame: frame] };
        btn.setBordered(false);
        btn.setWantsLayer(true);
        btn.setTitle(&NSString::from_str(title));
        btn.setFont(Some(&NSFont::systemFontOfSize_weight(11.0, 0.22)));
        unsafe {
            btn.setTarget(Some(target));
            btn.setAction(Some(action));
        }
        if let Some(l) = btn.layer() {
            l.setCornerRadius(7.0);
            l.setMasksToBounds(true);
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
        btn.refresh_bg();
        btn
    }

    fn tag_str(&self) -> String {
        self.ivars().tag_str.borrow().clone()
    }

    fn set_selected(&self, sel: bool) {
        self.ivars().selected.set(sel);
        let tint = if sel {
            NSColor::whiteColor()
        } else {
            NSColor::colorWithCalibratedWhite_alpha(1.0, 0.60)
        };
        self.setContentTintColor(Some(&tint));
        self.refresh_bg();
    }

    fn refresh_bg(&self) {
        if let Some(l) = self.layer() {
            CATransaction::begin();
            CATransaction::setDisableActions(true);
            if self.ivars().selected.get() {
                let bg =
                    NSColor::colorWithSRGBRed_green_blue_alpha(0.24, 0.78, 0.86, 0.26).CGColor();
                l.setBackgroundColor(Some(&bg));
                let bd =
                    NSColor::colorWithSRGBRed_green_blue_alpha(0.38, 0.90, 0.94, 0.45).CGColor();
                l.setBorderColor(Some(&bd));
                l.setBorderWidth(0.8);
            } else if self.ivars().hovered.get() {
                let bg = NSColor::colorWithCalibratedWhite_alpha(1.0, 0.10).CGColor();
                l.setBackgroundColor(Some(&bg));
                l.setBorderWidth(0.0);
            } else {
                let bg = NSColor::colorWithCalibratedWhite_alpha(1.0, 0.04).CGColor();
                l.setBackgroundColor(Some(&bg));
                l.setBorderWidth(0.0);
            }
            CATransaction::commit();
        }
    }
}

// === Sidebar Job Row ===
pub struct SidebarRowIvars {
    job_id: RefCell<String>,
    selected: Cell<bool>,
    hovered: Cell<bool>,
    target: RefCell<Option<Weak<NSObject>>>,
    action: Cell<Option<Sel>>,
}

define_class!(
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[ivars = SidebarRowIvars]
    pub struct ScriptSidebarRow;

    unsafe impl NSObjectProtocol for ScriptSidebarRow {}

    impl ScriptSidebarRow {
        #[unsafe(method(isFlipped))]
        fn is_flipped(&self) -> bool {
            true
        }

        #[unsafe(method(hitTest:))]
        fn hit_test(&self, point: CGPoint) -> *mut NSView {
            let local = self.convertPoint_fromView(point, unsafe { self.superview() }.as_deref());
            let b = self.bounds();
            if local.x < b.origin.x
                || local.x > b.origin.x + b.size.width
                || local.y < b.origin.y
                || local.y > b.origin.y + b.size.height
            {
                return std::ptr::null_mut();
            }
            (self as *const Self as *const NSView) as *mut NSView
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
            let rect = CGRect::new(
                CGPoint::new(1.0, 1.0),
                CGSize::new(b.size.width - 2.0, b.size.height - 2.0),
            );
            let path = NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(rect, 9.0, 9.0);
            if self.ivars().selected.get() {
                NSColor::colorWithSRGBRed_green_blue_alpha(0.24, 0.78, 0.86, 0.22).setFill();
                path.fill();
                NSColor::colorWithSRGBRed_green_blue_alpha(0.38, 0.90, 0.94, 0.45).setStroke();
                path.setLineWidth(0.9);
                path.stroke();
            } else if self.ivars().hovered.get() {
                NSColor::colorWithCalibratedWhite_alpha(1.0, 0.08).setFill();
                path.fill();
            }
        }
    }
);

impl ScriptSidebarRow {
    fn new(
        mtm: MainThreadMarker,
        frame: CGRect,
        job_id: String,
        selected: bool,
        target: &NSObject,
        action: Sel,
    ) -> Retained<Self> {
        let this = mtm.alloc::<Self>().set_ivars(SidebarRowIvars {
            job_id: RefCell::new(job_id),
            selected: Cell::new(selected),
            hovered: Cell::new(false),
            target: RefCell::new(Some(Weak::new(target))),
            action: Cell::new(Some(action)),
        });
        let v: Retained<Self> = unsafe { msg_send![super(this), initWithFrame: frame] };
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

    fn job_id(&self) -> String {
        self.ivars().job_id.borrow().clone()
    }
}

pub struct ScriptMgrIvars {
    window: Retained<NSWindow>,
    on_changed_target: RefCell<Option<Weak<NSObject>>>,
    on_changed_sel: Cell<Option<Sel>>,
    on_open_gateway_sel: Cell<Option<Sel>>,

    // State
    jobs: RefCell<Vec<JobDef>>,
    statuses: RefCell<HashMap<String, JobRuntimeStatus>>,
    selected_job_id: RefCell<Option<String>>,
    current_icon_path: RefCell<Option<String>>,
    icon_cache: RefCell<HashMap<String, Retained<NSImage>>>,
    kind_filter: Cell<SidebarKindFilter>,
    active_tab: Cell<JobDetailTab>,
    probe_seq: Cell<u64>,
    last_http_body: RefCell<String>,
    mcp_tools: RefCell<Vec<McpToolSummary>>,
    logs_timer: RefCell<Option<Retained<NSTimer>>>,

    // Sidebar widgets
    count_lbl: RefCell<Option<Retained<NSTextField>>>,
    new_btn: RefCell<Option<Retained<NSButton>>>,
    filter_pills: RefCell<Vec<(SidebarKindFilter, Retained<MgrPillButton>)>>,
    list_scroll: RefCell<Option<Retained<NSScrollView>>>,
    list_doc: RefCell<Option<Retained<MgrFlippedView>>>,
    sidebar_summary_lbl: RefCell<Option<Retained<NSTextField>>>,

    // Right header + sub-tabs
    header_icon_view: RefCell<Option<Retained<NSImageView>>>,
    header_title_lbl: RefCell<Option<Retained<NSTextField>>>,
    header_kind_pill: RefCell<Option<Retained<NSView>>>,
    header_kind_lbl: RefCell<Option<Retained<NSTextField>>>,
    header_status_lbl: RefCell<Option<Retained<NSTextField>>>,
    hdr_primary_btn: RefCell<Option<Retained<NSButton>>>,
    hdr_stop_btn: RefCell<Option<Retained<NSButton>>>,
    hdr_restart_btn: RefCell<Option<Retained<NSButton>>>,
    hdr_save_btn: RefCell<Option<Retained<NSButton>>>,
    hdr_delete_btn: RefCell<Option<Retained<NSButton>>>,
    tab_pills: RefCell<Vec<(JobDetailTab, Retained<MgrPillButton>)>>,
    status_lbl: RefCell<Option<Retained<NSTextField>>>,
    empty_state_lbl: RefCell<Option<Retained<NSTextField>>>,

    // Panes
    config_pane: RefCell<Option<Retained<NSView>>>,
    logs_pane: RefCell<Option<Retained<NSView>>>,
    test_pane: RefCell<Option<Retained<NSView>>>,

    // Config — Declarative Job widgets
    decl_title_field: RefCell<Option<Retained<NSTextField>>>,
    decl_kind_popup: RefCell<Option<Retained<NSPopUpButton>>>,
    decl_icon_field: RefCell<Option<Retained<NSTextField>>>,
    decl_icon_preview: RefCell<Option<Retained<NSImageView>>>,
    decl_icon_clear_btn: RefCell<Option<Retained<NSButton>>>,
    decl_cmd_field: RefCell<Option<Retained<NSTextField>>>,
    decl_cwd_field: RefCell<Option<Retained<NSTextField>>>,
    decl_desc_field: RefCell<Option<Retained<NSTextField>>>,
    decl_env_lbl: RefCell<Option<Retained<NSTextField>>>,
    decl_env_sv: RefCell<Option<Retained<NSScrollView>>>,
    decl_env_tv: RefCell<Option<Retained<NSTextView>>>,

    // Kind-specific cards inside decl_config_view
    srv_card: RefCell<Option<Retained<NSView>>>,
    srv_port_field: RefCell<Option<Retained<NSTextField>>>,
    srv_health_field: RefCell<Option<Retained<NSTextField>>>,
    srv_keepalive_chk: RefCell<Option<Retained<NSButton>>>,

    mcp_card: RefCell<Option<Retained<NSView>>>,
    mcp_transport_popup: RefCell<Option<Retained<NSPopUpButton>>>,
    mcp_port_lbl: RefCell<Option<Retained<NSTextField>>>,
    mcp_port_field: RefCell<Option<Retained<NSTextField>>>,
    mcp_endpoint_lbl: RefCell<Option<Retained<NSTextField>>>,
    mcp_endpoint_field: RefCell<Option<Retained<NSTextField>>>,
    mcp_gateway_popup: RefCell<Option<Retained<NSPopUpButton>>>,
    mcp_standby_chk: RefCell<Option<Retained<NSButton>>>,
    mcp_keepalive_chk: RefCell<Option<Retained<NSButton>>>,
    mcp_secret_key_field: RefCell<Option<Retained<NSTextField>>>,
    mcp_secret_val_field: RefCell<Option<Retained<NSTextField>>>,
    mcp_secrets_list_lbl: RefCell<Option<Retained<NSTextField>>>,
    mcp_clear_secrets_btn: RefCell<Option<Retained<MgrPillButton>>>,

    cron_card: RefCell<Option<Retained<NSView>>>,
    cron_enabled_chk: RefCell<Option<Retained<NSButton>>>,
    cron_expr_field: RefCell<Option<Retained<NSTextField>>>,
    cron_preview_lbl: RefCell<Option<Retained<NSTextField>>>,

    oneshot_card: RefCell<Option<Retained<NSView>>>,

    // Logs tab widgets
    log_path_lbl: RefCell<Option<Retained<NSTextField>>>,
    log_tv: RefCell<Option<Retained<NSTextView>>>,

    // Test — Server HTTP mini-Postman widgets
    test_server_view: RefCell<Option<Retained<NSView>>>,
    http_preset_popup: RefCell<Option<Retained<NSPopUpButton>>>,
    http_method_popup: RefCell<Option<Retained<NSPopUpButton>>>,
    http_prefix_lbl: RefCell<Option<Retained<NSTextField>>>,
    http_path_field: RefCell<Option<Retained<NSTextField>>>,
    http_headers_tv: RefCell<Option<Retained<NSTextView>>>,
    http_body_tv: RefCell<Option<Retained<NSTextView>>>,
    http_status_lbl: RefCell<Option<Retained<NSTextField>>>,
    http_latency_lbl: RefCell<Option<Retained<NSTextField>>>,
    http_resp_tv: RefCell<Option<Retained<NSTextView>>>,

    // Test — MCP Probe widgets
    test_mcp_view: RefCell<Option<Retained<NSView>>>,
    mcp_gw_status_lbl: RefCell<Option<Retained<NSTextField>>>,
    mcp_probe_meta_lbl: RefCell<Option<Retained<NSTextField>>>,
    mcp_tool_popup: RefCell<Option<Retained<NSPopUpButton>>>,
    mcp_call_meta_lbl: RefCell<Option<Retained<NSTextField>>>,
    mcp_schema_tv: RefCell<Option<Retained<NSTextView>>>,
    mcp_args_tv: RefCell<Option<Retained<NSTextView>>>,
    mcp_resp_tv: RefCell<Option<Retained<NSTextView>>>,

    // Test — Cron / OneShot widgets
    test_oneshot_view: RefCell<Option<Retained<NSView>>>,
    oneshot_info_lbl: RefCell<Option<Retained<NSTextField>>>,
    oneshot_out_tv: RefCell<Option<Retained<NSTextView>>>,
}

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = ScriptMgrIvars]
    pub struct ScriptManagerController;

    unsafe impl NSObjectProtocol for ScriptManagerController {}

    impl ScriptManagerController {
        // === Sidebar Actions ===
        #[unsafe(method(onSelectRow:))]
        fn on_select_row(&self, sender: Option<&ScriptSidebarRow>) {
            let mtm = MainThreadMarker::from(self);
            let Some(row) = sender else { return };
            let id = row.job_id();
            *self.ivars().selected_job_id.borrow_mut() = Some(id);
            self.render_sidebar(mtm);
            self.load_selected_into_ui();
        }

        #[unsafe(method(onKindFilterClicked:))]
        fn on_kind_filter_clicked(&self, sender: Option<&MgrPillButton>) {
            let mtm = MainThreadMarker::from(self);
            let Some(btn) = sender else { return };
            let next = SidebarKindFilter::from_tag(&btn.tag_str());
            self.ivars().kind_filter.set(next);
            self.sync_filter_pills();
            self.ensure_valid_selection();
            self.render_sidebar(mtm);
            self.load_selected_into_ui();
        }

        #[unsafe(method(onNewMenuClicked:))]
        fn on_new_menu_clicked(&self, sender: Option<&NSButton>) {
            let mtm = MainThreadMarker::from(self);
            let menu = NSMenu::new(mtm);
            let add_item = |title: &str, act: Sel| {
                let mi = unsafe {
                    NSMenuItem::initWithTitle_action_keyEquivalent(
                        mtm.alloc(),
                        &NSString::from_str(title),
                        Some(act),
                        &NSString::from_str(""),
                    )
                };
                unsafe { mi.setTarget(Some(self)) };
                menu.addItem(&mi);
            };
            add_item("🚀 New Dev Server", sel!(onCreateServerJob:));
            add_item("🔌 New MCP Server", sel!(onCreateMcpJob:));
            add_item("⏰ New Cron Schedule", sel!(onCreateCronJob:));
            add_item("⚡ New One-shot Job", sel!(onCreateOneShotJob:));

            if let Some(btn) = sender {
                let _ = menu.popUpMenuPositioningItem_atLocation_inView(
                    None,
                    CGPoint::new(0.0, -4.0),
                    Some(btn),
                );
            } else if let Some(btn) = self.ivars().new_btn.borrow().clone() {
                let _ = menu.popUpMenuPositioningItem_atLocation_inView(
                    None,
                    CGPoint::new(0.0, -4.0),
                    Some(&btn),
                );
            }
        }

        #[unsafe(method(onCreateServerJob:))]
        fn on_create_server_job(&self, _sender: Option<&NSObject>) {
            let mtm = MainThreadMarker::from(self);
            self.create_declarative_job(mtm, JobKind::Server, "Dev Server", Some(3000));
        }

        #[unsafe(method(onCreateMcpJob:))]
        fn on_create_mcp_job(&self, _sender: Option<&NSObject>) {
            let mtm = MainThreadMarker::from(self);
            self.create_declarative_job(mtm, JobKind::Mcp, "Local MCP Server", None);
        }

        #[unsafe(method(onCreateCronJob:))]
        fn on_create_cron_job(&self, _sender: Option<&NSObject>) {
            let mtm = MainThreadMarker::from(self);
            self.create_declarative_job(mtm, JobKind::Cron, "Scheduled Task", None);
        }

        #[unsafe(method(onCreateOneShotJob:))]
        fn on_create_oneshot_job(&self, _sender: Option<&NSObject>) {
            let mtm = MainThreadMarker::from(self);
            self.create_declarative_job(mtm, JobKind::OneShot, "Quick Job", None);
        }

        #[unsafe(method(onRefreshClicked:))]
        fn on_refresh_clicked(&self, _sender: Option<&NSObject>) {
            let mtm = MainThreadMarker::from(self);
            let cur = self.ivars().selected_job_id.borrow().clone();
            self.reload_jobs(mtm, cur.as_deref(), true);
            self.notify_parent_changed();
            self.set_feedback("↻ Probing ports & refreshing statuses…", false);
        }

        #[unsafe(method(onOpenFolderClicked:))]
        fn on_open_folder_clicked(&self, _sender: Option<&NSObject>) {
            let dir = jobs::jobs_store_path()
                .parent()
                .map(|p| p.to_path_buf())
                .unwrap_or_else(config_dir);
            let _ = std::fs::create_dir_all(&dir);
            let _ = Command::new("/usr/bin/open").arg(dir).status();
        }

        // === Sub-Tab & Header Actions ===
        #[unsafe(method(onDetailTabClicked:))]
        fn on_detail_tab_clicked(&self, sender: Option<&MgrPillButton>) {
            let Some(btn) = sender else { return };
            let tab = match btn.tag_str().as_str() {
                "logs" => JobDetailTab::Logs,
                "test" => JobDetailTab::Test,
                _ => JobDetailTab::Config,
            };
            self.select_detail_tab(tab);
        }

        #[unsafe(method(onPrimaryActionClicked:))]
        fn on_primary_action_clicked(&self, _sender: Option<&NSObject>) {
            let Some(job) = self.current_job() else { return };
            let jobs_all = self.ivars().jobs.borrow().clone();
            let weak = SendWeakMgr(Weak::new(self));
            let is_service = is_service_job(&job);
            self.set_feedback(
                if is_service {
                    "▶ Starting service…"
                } else {
                    "▶ Running job…"
                },
                false,
            );
            std::thread::spawn(move || {
                let res = jobs::shared_supervisor().start_or_run_job(&job, &[]);
                let (ok, message) = match res {
                    Ok(st) => {
                        let msg = match st.state {
                            JobRunState::RunningManaged { pid, .. } => {
                                format!("✓ Started '{}' (PID {pid})", job.title)
                            }
                            _ => format!("✓ Triggered '{}'", job.title),
                        };
                        (true, msg)
                    }
                    Err(e) => (false, e),
                };
                let statuses = jobs::shared_supervisor().snapshot_statuses(&jobs_all, true);
                dispatch_mgr_to_main(
                    weak,
                    MgrDelivery::ActionFinished {
                        job_id: job.id,
                        ok,
                        message,
                        statuses,
                    },
                );
            });
        }

        #[unsafe(method(onStopActionClicked:))]
        fn on_stop_action_clicked(&self, _sender: Option<&NSObject>) {
            let Some(job) = self.current_job() else { return };
            let jobs_all = self.ivars().jobs.borrow().clone();
            let weak = SendWeakMgr(Weak::new(self));
            self.set_feedback(&format!("■ Stopping '{}'…", job.title), false);
            std::thread::spawn(move || {
                let (ok, message) = match jobs::shared_supervisor().stop_job(&job) {
                    Ok(msg) => (true, format!("✓ {msg}")),
                    Err(e) => (false, e),
                };
                let statuses = jobs::shared_supervisor().snapshot_statuses(&jobs_all, true);
                dispatch_mgr_to_main(
                    weak,
                    MgrDelivery::ActionFinished {
                        job_id: job.id,
                        ok,
                        message,
                        statuses,
                    },
                );
            });
        }

        #[unsafe(method(onRestartActionClicked:))]
        fn on_restart_action_clicked(&self, _sender: Option<&NSObject>) {
            let Some(job) = self.current_job() else { return };
            let jobs_all = self.ivars().jobs.borrow().clone();
            let weak = SendWeakMgr(Weak::new(self));
            self.set_feedback(&format!("↻ Restarting '{}'…", job.title), false);
            std::thread::spawn(move || {
                let (ok, message) = match jobs::shared_supervisor().restart_job(&job) {
                    Ok(st) => {
                        let msg = match st.state {
                            JobRunState::RunningManaged { pid, .. } => {
                                format!("✓ Restarted '{}' (PID {pid})", job.title)
                            }
                            _ => format!("✓ Restarted '{}'", job.title),
                        };
                        (true, msg)
                    }
                    Err(e) => (false, e),
                };
                let statuses = jobs::shared_supervisor().snapshot_statuses(&jobs_all, true);
                dispatch_mgr_to_main(
                    weak,
                    MgrDelivery::ActionFinished {
                        job_id: job.id,
                        ok,
                        message,
                        statuses,
                    },
                );
            });
        }

        #[unsafe(method(onSaveClicked:))]
        fn on_save_clicked(&self, _sender: Option<&NSObject>) {
            let mtm = MainThreadMarker::from(self);
            let Some(cur_job) = self.current_job() else {
                return;
            };
            self.save_declarative_job(mtm, &cur_job);
        }

        #[unsafe(method(onDeleteClicked:))]
        fn on_delete_clicked(&self, _sender: Option<&NSObject>) {
            let mtm = MainThreadMarker::from(self);
            let Some(job) = self.current_job() else { return };
            let _ = jobs::shared_supervisor().stop_job(&job);
            for key in &job.secret_env_keys {
                let _ = jobs::delete_job_secret(&job.id, key);
            }
            match jobs::delete_job(&job.id) {
                Ok(_) => {
                    *self.ivars().selected_job_id.borrow_mut() = None;
                    self.reload_jobs(mtm, None, false);
                    self.notify_parent_changed();
                    self.set_feedback(&format!("Deleted '{}'", job.title), false);
                }
                Err(e) => self.set_feedback(&format!("Delete failed: {e}"), true),
            }
        }

        // === Config Tab Actions ===
        #[unsafe(method(onDeclKindChanged:))]
        fn on_decl_kind_changed(&self, _sender: Option<&NSObject>) {
            let kind = self.selected_decl_kind();
            self.sync_decl_kind_cards(kind);
            if kind == JobKind::Cron {
                self.update_cron_preview();
            }
        }

        #[unsafe(method(onMcpTransportChanged:))]
        fn on_mcp_transport_changed(&self, _sender: Option<&NSObject>) {
            self.sync_mcp_transport_fields();
        }

        #[unsafe(method(onMcpAddSecretClicked:))]
        fn on_mcp_add_secret_clicked(&self, _sender: Option<&NSObject>) {
            let Some(mut job) = self.current_job() else {
                return;
            };
            let key = self
                .ivars()
                .mcp_secret_key_field
                .borrow()
                .as_ref()
                .map(|f| f.stringValue().to_string())
                .unwrap_or_default()
                .trim()
                .to_string();
            let val = self
                .ivars()
                .mcp_secret_val_field
                .borrow()
                .as_ref()
                .map(|f| f.stringValue().to_string())
                .unwrap_or_default();

            if !jobs::is_valid_env_key(&key) {
                self.set_feedback(
                    "Invalid secret key (use [A-Za-z_][A-Za-z0-9_]*, e.g. GITHUB_TOKEN)",
                    true,
                );
                return;
            }
            if val.is_empty() {
                self.set_feedback("Secret value cannot be empty", true);
                return;
            }

            if let Err(e) = jobs::store_job_secret(&job.id, &key, &val) {
                self.set_feedback(&e, true);
                return;
            }

            // Immediately wipe the secret value from the UI field (never displayed back!)
            if let Some(vf) = self.ivars().mcp_secret_val_field.borrow().as_ref() {
                vf.setStringValue(&NSString::from_str(""));
            }
            if let Some(kf) = self.ivars().mcp_secret_key_field.borrow().as_ref() {
                kf.setStringValue(&NSString::from_str(""));
            }

            if !job.secret_env_keys.iter().any(|k| k == &key) {
                job.secret_env_keys.push(key.clone());
            }
            let next_keys = job.secret_env_keys.clone();
            let job_id = job.id.clone();
            match jobs::upsert_job(job) {
                Ok(_) => {
                    if let Some(slot) = self
                        .ivars()
                        .jobs
                        .borrow_mut()
                        .iter_mut()
                        .find(|j| j.id == job_id)
                    {
                        slot.secret_env_keys = next_keys.clone();
                    }
                    self.refresh_mcp_secrets_ui(&next_keys);
                    if let Some(cur) = self.current_job() {
                        self.refresh_mcp_gateway_status_ui(&cur, None);
                    }
                    self.notify_parent_changed();
                    self.set_feedback(&format!("✓ Stored {key} in macOS Keychain"), false);
                }
                Err(e) => self.set_feedback(&format!("Saved Keychain, but job save failed: {e}"), true),
            }
        }

        #[unsafe(method(onMcpRemoveSecretClicked:))]
        fn on_mcp_remove_secret_clicked(&self, _sender: Option<&NSObject>) {
            let Some(mut job) = self.current_job() else {
                return;
            };
            if job.secret_env_keys.is_empty() {
                self.set_feedback("No Keychain secrets stored for this job", false);
                return;
            }
            let typed = self
                .ivars()
                .mcp_secret_key_field
                .borrow()
                .as_ref()
                .map(|f| f.stringValue().to_string())
                .unwrap_or_default()
                .trim()
                .to_string();

            let target_key = if typed.is_empty() {
                match job.secret_env_keys.last().cloned() {
                    Some(k) => k,
                    None => return,
                }
            } else if let Some(found) = job.secret_env_keys.iter().find(|k| *k == &typed) {
                found.clone()
            } else {
                self.set_feedback(&format!("Key '{typed}' is not in stored Keychain keys"), true);
                return;
            };

            if let Err(e) = jobs::delete_job_secret(&job.id, &target_key) {
                self.set_feedback(&e, true);
                return;
            }
            if let Some(kf) = self.ivars().mcp_secret_key_field.borrow().as_ref() {
                kf.setStringValue(&NSString::from_str(""));
            }
            if let Some(vf) = self.ivars().mcp_secret_val_field.borrow().as_ref() {
                vf.setStringValue(&NSString::from_str(""));
            }

            job.secret_env_keys.retain(|k| k != &target_key);
            let next_keys = job.secret_env_keys.clone();
            let job_id = job.id.clone();
            match jobs::upsert_job(job) {
                Ok(_) => {
                    if let Some(slot) = self
                        .ivars()
                        .jobs
                        .borrow_mut()
                        .iter_mut()
                        .find(|j| j.id == job_id)
                    {
                        slot.secret_env_keys = next_keys.clone();
                    }
                    self.refresh_mcp_secrets_ui(&next_keys);
                    if let Some(cur) = self.current_job() {
                        self.refresh_mcp_gateway_status_ui(&cur, None);
                    }
                    self.notify_parent_changed();
                    self.set_feedback(
                        &format!("✓ Removed {target_key} from macOS Keychain"),
                        false,
                    );
                }
                Err(e) => self.set_feedback(&format!("Removed Keychain, but job save failed: {e}"), true),
            }
        }

        #[unsafe(method(onMcpClearSecretsClicked:))]
        fn on_mcp_clear_secrets_clicked(&self, _sender: Option<&NSObject>) {
            let Some(mut job) = self.current_job() else {
                return;
            };
            if job.secret_env_keys.is_empty() {
                return;
            }
            let count = job.secret_env_keys.len();
            let mut first_err: Option<String> = None;
            for key in &job.secret_env_keys {
                if let Err(e) = jobs::delete_job_secret(&job.id, key) {
                    if first_err.is_none() {
                        first_err = Some(e);
                    }
                }
            }
            if let Some(err) = first_err {
                self.set_feedback(&err, true);
                return;
            }
            if let Some(kf) = self.ivars().mcp_secret_key_field.borrow().as_ref() {
                kf.setStringValue(&NSString::from_str(""));
            }
            if let Some(vf) = self.ivars().mcp_secret_val_field.borrow().as_ref() {
                vf.setStringValue(&NSString::from_str(""));
            }

            job.secret_env_keys.clear();
            let job_id = job.id.clone();
            match jobs::upsert_job(job) {
                Ok(_) => {
                    if let Some(slot) = self
                        .ivars()
                        .jobs
                        .borrow_mut()
                        .iter_mut()
                        .find(|j| j.id == job_id)
                    {
                        slot.secret_env_keys.clear();
                    }
                    self.refresh_mcp_secrets_ui(&[]);
                    if let Some(cur) = self.current_job() {
                        self.refresh_mcp_gateway_status_ui(&cur, None);
                    }
                    self.notify_parent_changed();
                    self.set_feedback(
                        &format!("✓ Cleared {count} Keychain secret(s)"),
                        false,
                    );
                }
                Err(e) => self.set_feedback(&format!("Cleared Keychain, but job save failed: {e}"), true),
            }
        }

        #[unsafe(method(onDeclEmojiClicked:))]
        fn on_decl_emoji_clicked(&self, sender: Option<&NSButton>) {
            let Some(btn) = sender else { return };
            let emoji = btn.title().to_string();
            if let Some(f) = self.ivars().decl_icon_field.borrow().as_ref() {
                f.setStringValue(&NSString::from_str(&emoji));
            }
        }

        #[unsafe(method(onPickIconClicked:))]
        fn on_pick_icon_clicked(&self, _sender: Option<&NSObject>) {
            let initial_dir = self
                .ivars()
                .current_icon_path
                .borrow()
                .as_deref()
                .map(|p| crate::config::expand_tilde(p.trim()))
                .and_then(|p| p.parent().map(Path::to_path_buf))
                .filter(|d| d.is_dir())
                .unwrap_or_else(|| {
                    std::env::var("HOME")
                        .map(PathBuf::from)
                        .unwrap_or_else(|_| PathBuf::from("/Applications"))
                });
            let Some(chosen) = open_local_icon_panel(&initial_dir) else {
                return;
            };
            let raw_path = chosen.to_string_lossy().to_string();
            if let Err(err) = crate::icons::validate_local_icon_path(&raw_path) {
                self.set_feedback(&err, true);
                return;
            }
            let Some(img) = crate::icons::load_local_icon_image(&raw_path) else {
                self.set_feedback("Could not load selected icon image", true);
                return;
            };
            {
                let mut cache = self.ivars().icon_cache.borrow_mut();
                if cache.len() > 64 {
                    cache.clear();
                }
                cache.insert(raw_path.clone(), img);
            }
            *self.ivars().current_icon_path.borrow_mut() = Some(raw_path);
            self.sync_decl_icon_preview();
            self.set_feedback("✓ Icon selected (click Save)", false);
        }

        #[unsafe(method(onClearIconClicked:))]
        fn on_clear_icon_clicked(&self, _sender: Option<&NSObject>) {
            *self.ivars().current_icon_path.borrow_mut() = None;
            self.sync_decl_icon_preview();
            self.set_feedback("✓ Custom icon cleared (click Save)", false);
        }

        #[unsafe(method(onBrowseCwdClicked:))]
        fn on_browse_cwd_clicked(&self, _sender: Option<&NSObject>) {
            let initial = self
                .ivars()
                .decl_cwd_field
                .borrow()
                .as_ref()
                .map(|f| f.stringValue().to_string())
                .filter(|s| !s.trim().is_empty())
                .map(|s| crate::config::expand_tilde(s.trim()))
                .filter(|p| p.is_dir())
                .unwrap_or_else(smart_default_project_dir);
            if let Some(chosen) = open_native_panel(false, true, false, "Select Folder", &initial) {
                if let Some(f) = self.ivars().decl_cwd_field.borrow().as_ref() {
                    f.setStringValue(&NSString::from_str(&chosen.to_string_lossy()));
                }
            }
        }

        #[unsafe(method(onCronPresetClicked:))]
        fn on_cron_preset_clicked(&self, sender: Option<&NSButton>) {
            let Some(btn) = sender else { return };
            let label = btn.title().to_string();
            if let Some(&(_, expr)) = CRON_PRESETS.iter().find(|&&(lbl, _)| lbl == label) {
                if let Some(f) = self.ivars().cron_expr_field.borrow().as_ref() {
                    f.setStringValue(&NSString::from_str(expr));
                }
                self.update_cron_preview();
            }
        }

        #[unsafe(method(onCronFieldChanged:))]
        fn on_cron_field_changed(&self, _note: &NSNotification) {
            self.update_cron_preview();
        }

        #[unsafe(method(onCronEnabledToggled:))]
        fn on_cron_enabled_toggled(&self, _sender: Option<&NSObject>) {
            self.update_cron_preview();
        }

        // === Logs Tab Actions ===
        #[unsafe(method(onLogsRefreshClicked:))]
        fn on_logs_refresh_clicked(&self, _sender: Option<&NSObject>) {
            self.refresh_logs_view();
            self.set_feedback("↻ Log refreshed", false);
        }

        #[unsafe(method(onLogsCopyClicked:))]
        fn on_logs_copy_clicked(&self, _sender: Option<&NSObject>) {
            if let Some(tv) = self.ivars().log_tv.borrow().as_ref() {
                let text = tv.string().to_string();
                copy_to_pasteboard(&text);
                self.set_feedback("✓ Copied logs to clipboard", false);
            }
        }

        #[unsafe(method(onLogsClearClicked:))]
        fn on_logs_clear_clicked(&self, _sender: Option<&NSObject>) {
            let Some(job) = self.current_job() else { return };
            match jobs::shared_supervisor().clear_log(&job.id) {
                Ok(()) => {
                    self.refresh_logs_view();
                    self.set_feedback("✓ Cleared log file", false);
                }
                Err(e) => self.set_feedback(&format!("Clear log failed: {e}"), true),
            }
        }

        #[unsafe(method(onLogsOpenFileClicked:))]
        fn on_logs_open_file_clicked(&self, _sender: Option<&NSObject>) {
            let Some(job) = self.current_job() else { return };
            let path = jobs::shared_supervisor().log_path(&job.id);
            if path.exists() {
                let _ = Command::new("/usr/bin/open").arg(&path).status();
            } else {
                self.set_feedback("Log file does not exist yet (run job first)", false);
            }
        }

        #[unsafe(method(onLogsAutoRefreshTimer:))]
        fn on_logs_auto_refresh_timer(&self, _timer: Option<&NSTimer>) {
            if !self.ivars().window.isVisible() || self.ivars().active_tab.get() != JobDetailTab::Logs
            {
                self.stop_logs_timer();
                return;
            }
            self.refresh_logs_view();
        }

        // === Test Tab: Server HTTP Mini-Postman Actions ===
        #[unsafe(method(onHttpPresetSelected:))]
        fn on_http_preset_selected(&self, _sender: Option<&NSObject>) {
            let Some(job) = self.current_job() else { return };
            let idx = self
                .ivars()
                .http_preset_popup
                .borrow()
                .as_ref()
                .map(|p| p.indexOfSelectedItem())
                .unwrap_or(-1);
            // Index 0 is "(Custom / Health)"
            if idx <= 0 {
                if let Some(m) = self.ivars().http_method_popup.borrow().as_ref() {
                    m.selectItemWithTitle(&NSString::from_str("GET"));
                }
                if let Some(p) = self.ivars().http_path_field.borrow().as_ref() {
                    p.setStringValue(&NSString::from_str(job.effective_health_path()));
                }
                if let Some(h) = self.ivars().http_headers_tv.borrow().as_ref() {
                    h.setString(&NSString::from_str(""));
                }
                if let Some(b) = self.ivars().http_body_tv.borrow().as_ref() {
                    b.setString(&NSString::from_str(""));
                }
                return;
            }
            if let Some(preset) = job.http_presets.get((idx - 1) as usize) {
                if let Some(m) = self.ivars().http_method_popup.borrow().as_ref() {
                    m.selectItemWithTitle(&NSString::from_str(&preset.method));
                }
                if let Some(p) = self.ivars().http_path_field.borrow().as_ref() {
                    p.setStringValue(&NSString::from_str(&preset.path));
                }
                if let Some(h) = self.ivars().http_headers_tv.borrow().as_ref() {
                    h.setString(&NSString::from_str(&format_headers_text(&preset.headers)));
                }
                if let Some(b) = self.ivars().http_body_tv.borrow().as_ref() {
                    b.setString(&NSString::from_str(&preset.body));
                }
            }
        }

        #[unsafe(method(onHttpSavePresetClicked:))]
        fn on_http_save_preset_clicked(&self, _sender: Option<&NSObject>) {
            let mtm = MainThreadMarker::from(self);
            let Some(mut job) = self.current_job() else {
                return;
            };
            let method = self.current_http_method();
            let path = self.current_http_path();
            let headers = parse_headers_text(&self.current_http_headers_text());
            let body = self.current_http_body_text();
            let name = format!("{method} {path}");
            let preset = HttpPreset {
                name: name.clone(),
                method,
                path,
                headers,
                body,
            };
            if let Some(existing) = job.http_presets.iter_mut().find(|p| p.name == name) {
                *existing = preset;
            } else {
                job.http_presets.push(preset);
            }
            let id = job.id.clone();
            match jobs::upsert_job(job) {
                Ok(_) => {
                    self.reload_jobs(mtm, Some(&id), false);
                    self.notify_parent_changed();
                    self.set_feedback(&format!("✓ Saved preset '{name}'"), false);
                }
                Err(e) => self.set_feedback(&format!("Save preset failed: {e}"), true),
            }
        }

        #[unsafe(method(onHttpHealthCheckClicked:))]
        fn on_http_health_check_clicked(&self, _sender: Option<&NSObject>) {
            let Some(job) = self.current_job() else { return };
            let Some(port) = self.effective_server_port(&job) else {
                self.set_feedback("Configure a localhost port in Config tab first", true);
                return;
            };
            let path = job.effective_health_path().to_string();
            if let Some(m) = self.ivars().http_method_popup.borrow().as_ref() {
                m.selectItemWithTitle(&NSString::from_str("GET"));
            }
            if let Some(p) = self.ivars().http_path_field.borrow().as_ref() {
                p.setStringValue(&NSString::from_str(&path));
            }
            self.trigger_http_test(job.id, HttpTestRequest {
                port,
                method: "GET".to_string(),
                path,
                headers: Vec::new(),
                body: String::new(),
                timeout_ms: 2_500,
            });
        }

        #[unsafe(method(onHttpSendClicked:))]
        fn on_http_send_clicked(&self, _sender: Option<&NSObject>) {
            let Some(job) = self.current_job() else { return };
            let Some(port) = self.effective_server_port(&job) else {
                self.set_feedback("Configure a localhost port in Config tab first", true);
                return;
            };
            let req = HttpTestRequest {
                port,
                method: self.current_http_method(),
                path: self.current_http_path(),
                headers: parse_headers_text(&self.current_http_headers_text()),
                body: self.current_http_body_text(),
                timeout_ms: job_probe::DEFAULT_HTTP_TIMEOUT_MS,
            };
            self.trigger_http_test(job.id, req);
        }

        #[unsafe(method(onHttpCopyBodyClicked:))]
        fn on_http_copy_body_clicked(&self, _sender: Option<&NSObject>) {
            let body = self.ivars().last_http_body.borrow().clone();
            if body.is_empty() {
                self.set_feedback("No response body to copy", false);
                return;
            }
            copy_to_pasteboard(&body);
            self.set_feedback("✓ Copied response body", false);
        }

        // === Test Tab: MCP Probe Actions ===
        #[unsafe(method(onMcpSyncGatewayClicked:))]
        fn on_mcp_sync_gateway_clicked(&self, _sender: Option<&NSObject>) {
            let Some(job) = self.current_job() else { return };
            let seq = self.next_probe_seq();
            if let Some(lbl) = self.ivars().mcp_gw_status_lbl.borrow().as_ref() {
                lbl.setStringValue(&NSString::from_str("Syncing MCP Gateway catalog…"));
                lbl.setTextColor(Some(&NSColor::colorWithCalibratedWhite_alpha(1.0, 0.72)));
            }
            self.set_feedback(&format!("↻ Syncing Gateway catalog for '{}'…", job.title), false);
            let weak = SendWeakMgr(Weak::new(self));
            let job_id = job.id.clone();
            std::thread::spawn(move || {
                let result = mcp_gateway::shared_gateway().refresh_job_catalog(&job);
                dispatch_mgr_to_main(
                    weak,
                    MgrDelivery::McpGatewaySynced {
                        seq,
                        job_id,
                        result,
                    },
                );
            });
        }

        #[unsafe(method(onMcpProbeToolsClicked:))]
        fn on_mcp_probe_tools_clicked(&self, _sender: Option<&NSObject>) {
            let Some(job) = self.current_job() else { return };
            let seq = self.next_probe_seq();
            if let Some(lbl) = self.ivars().mcp_probe_meta_lbl.borrow().as_ref() {
                lbl.setStringValue(&NSString::from_str("Probing initialize + tools/list…"));
                lbl.setTextColor(Some(&NSColor::colorWithCalibratedWhite_alpha(1.0, 0.65)));
            }
            self.set_feedback("Probing MCP server…", false);
            let weak = SendWeakMgr(Weak::new(self));
            let job_id = job.id.clone();
            std::thread::spawn(move || {
                let result = job_probe::probe_mcp_list_tools(&job, 6_000);
                dispatch_mgr_to_main(weak, MgrDelivery::McpListResult { seq, job_id, result });
            });
        }

        #[unsafe(method(onMcpToolSelected:))]
        fn on_mcp_tool_selected(&self, _sender: Option<&NSObject>) {
            self.update_selected_mcp_tool_preview();
        }

        #[unsafe(method(onMcpCallToolClicked:))]
        fn on_mcp_call_tool_clicked(&self, _sender: Option<&NSObject>) {
            let Some(job) = self.current_job() else { return };
            let idx = self
                .ivars()
                .mcp_tool_popup
                .borrow()
                .as_ref()
                .map(|p| p.indexOfSelectedItem())
                .unwrap_or(-1);
            let tool_opt = if idx >= 0 {
                self.ivars()
                    .mcp_tools
                    .borrow()
                    .get(idx as usize)
                    .map(|t| t.name.clone())
            } else {
                None
            };
            let Some(tool_name) = tool_opt else {
                self.set_feedback("Run 'Probe Tools' first to select a tool", true);
                return;
            };
            let raw_args = self
                .ivars()
                .mcp_args_tv
                .borrow()
                .as_ref()
                .map(|tv| tv.string().to_string())
                .unwrap_or_else(|| "{}".to_string());
            let trimmed = raw_args.trim();
            let arguments: serde_json::Value = if trimmed.is_empty() {
                serde_json::json!({})
            } else {
                match serde_json::from_str(trimmed) {
                    Ok(v) => v,
                    Err(e) => {
                        self.set_feedback(&format!("Invalid JSON arguments: {e}"), true);
                        return;
                    }
                }
            };

            let seq = self.next_probe_seq();
            if let Some(lbl) = self.ivars().mcp_call_meta_lbl.borrow().as_ref() {
                lbl.setStringValue(&NSString::from_str(&format!("Calling {tool_name}…")));
                lbl.setTextColor(Some(&NSColor::colorWithCalibratedWhite_alpha(1.0, 0.65)));
            }
            self.set_feedback(&format!("Calling MCP tool '{tool_name}'…"), false);
            let weak = SendWeakMgr(Weak::new(self));
            let job_id = job.id.clone();
            std::thread::spawn(move || {
                let result = job_probe::probe_mcp_call_tool(&job, &tool_name, arguments, 10_000);
                dispatch_mgr_to_main(
                    weak,
                    MgrDelivery::McpCallResult {
                        seq,
                        job_id,
                        tool_name,
                        result,
                    },
                );
            });
        }

        #[unsafe(method(onOpenGatewayClicked:))]
        fn on_open_gateway_clicked(&self, _sender: Option<&NSObject>) {
            let target = self
                .ivars()
                .on_changed_target
                .borrow()
                .as_ref()
                .and_then(|w| w.load());
            if let (Some(t), Some(s)) = (target, self.ivars().on_open_gateway_sel.get()) {
                unsafe {
                    let _: () = msg_send![&*t, performSelector: s, withObject: self];
                }
            }
        }

        // === Test Tab: Cron / OneShot Run & Show Output ===
        #[unsafe(method(onOneShotTestRunClicked:))]
        fn on_oneshot_test_run_clicked(&self, _sender: Option<&NSObject>) {
            let Some(job) = self.current_job() else { return };
            let jobs_all = self.ivars().jobs.borrow().clone();
            let seq = self.next_probe_seq();
            if let Some(tv) = self.ivars().oneshot_out_tv.borrow().as_ref() {
                tv.setString(&NSString::from_str("Running…"));
            }
            self.set_feedback(&format!("▶ Running '{}'…", job.title), false);
            let weak = SendWeakMgr(Weak::new(self));
            let job_id = job.id.clone();
            std::thread::spawn(move || {
                let result = jobs::shared_supervisor().run_oneshot_capture(&job, &[]);
                let statuses = jobs::shared_supervisor().snapshot_statuses(&jobs_all, false);
                dispatch_mgr_to_main(
                    weak,
                    MgrDelivery::OneShotTestResult {
                        seq,
                        job_id,
                        result,
                        statuses,
                    },
                );
            });
        }
    }
);

impl ScriptManagerController {
    pub fn new(
        mtm: MainThreadMarker,
        on_changed_target: &NSObject,
        on_changed_sel: Sel,
        on_open_gateway_sel: Option<Sel>,
    ) -> Retained<Self> {
        let vis = NSScreen::mainScreen(mtm)
            .map(|s| s.visibleFrame())
            .unwrap_or_else(|| CGRect::new(CGPoint::new(0.0, 0.0), CGSize::new(1512.0, 944.0)));
        let rect = CGRect::new(
            CGPoint::new(
                vis.origin.x + (vis.size.width - WIN_W) * 0.5,
                vis.origin.y + (vis.size.height - WIN_H) * 0.5,
            ),
            CGSize::new(WIN_W, WIN_H),
        );

        let mask = NSWindowStyleMask::Titled
            | NSWindowStyleMask::Closable
            | NSWindowStyleMask::Miniaturizable;
        let window = unsafe {
            NSWindow::initWithContentRect_styleMask_backing_defer(
                mtm.alloc(),
                rect,
                mask,
                NSBackingStoreType::Buffered,
                false,
            )
        };
        window.setTitle(&NSString::from_str("TachyonHub — Jobs & Services Manager"));
        unsafe { window.setReleasedWhenClosed(false) };
        if let Some(dark) = NSAppearance::appearanceNamed(unsafe { NSAppearanceNameDarkAqua }) {
            window.setAppearance(Some(&dark));
        }
        window.setBackgroundColor(Some(&NSColor::colorWithSRGBRed_green_blue_alpha(
            0.072, 0.082, 0.106, 1.0,
        )));

        let this = mtm.alloc::<Self>().set_ivars(ScriptMgrIvars {
            window,
            on_changed_target: RefCell::new(Some(Weak::new(on_changed_target))),
            on_changed_sel: Cell::new(Some(on_changed_sel)),
            on_open_gateway_sel: Cell::new(on_open_gateway_sel),
            jobs: RefCell::new(Vec::new()),
            statuses: RefCell::new(HashMap::new()),
            selected_job_id: RefCell::new(None),
            current_icon_path: RefCell::new(None),
            icon_cache: RefCell::new(HashMap::new()),
            kind_filter: Cell::new(SidebarKindFilter::All),
            active_tab: Cell::new(JobDetailTab::Config),
            probe_seq: Cell::new(0),
            last_http_body: RefCell::new(String::new()),
            mcp_tools: RefCell::new(Vec::new()),
            logs_timer: RefCell::new(None),
            count_lbl: RefCell::new(None),
            new_btn: RefCell::new(None),
            filter_pills: RefCell::new(Vec::new()),
            list_scroll: RefCell::new(None),
            list_doc: RefCell::new(None),
            sidebar_summary_lbl: RefCell::new(None),
            header_icon_view: RefCell::new(None),
            header_title_lbl: RefCell::new(None),
            header_kind_pill: RefCell::new(None),
            header_kind_lbl: RefCell::new(None),
            header_status_lbl: RefCell::new(None),
            hdr_primary_btn: RefCell::new(None),
            hdr_stop_btn: RefCell::new(None),
            hdr_restart_btn: RefCell::new(None),
            hdr_save_btn: RefCell::new(None),
            hdr_delete_btn: RefCell::new(None),
            tab_pills: RefCell::new(Vec::new()),
            status_lbl: RefCell::new(None),
            empty_state_lbl: RefCell::new(None),
            config_pane: RefCell::new(None),
            logs_pane: RefCell::new(None),
            test_pane: RefCell::new(None),
            decl_title_field: RefCell::new(None),
            decl_kind_popup: RefCell::new(None),
            decl_icon_field: RefCell::new(None),
            decl_icon_preview: RefCell::new(None),
            decl_icon_clear_btn: RefCell::new(None),
            decl_cmd_field: RefCell::new(None),
            decl_cwd_field: RefCell::new(None),
            decl_desc_field: RefCell::new(None),
            decl_env_lbl: RefCell::new(None),
            decl_env_sv: RefCell::new(None),
            decl_env_tv: RefCell::new(None),
            srv_card: RefCell::new(None),
            srv_port_field: RefCell::new(None),
            srv_health_field: RefCell::new(None),
            srv_keepalive_chk: RefCell::new(None),
            mcp_card: RefCell::new(None),
            mcp_transport_popup: RefCell::new(None),
            mcp_port_lbl: RefCell::new(None),
            mcp_port_field: RefCell::new(None),
            mcp_endpoint_lbl: RefCell::new(None),
            mcp_endpoint_field: RefCell::new(None),
            mcp_gateway_popup: RefCell::new(None),
            mcp_standby_chk: RefCell::new(None),
            mcp_keepalive_chk: RefCell::new(None),
            mcp_secret_key_field: RefCell::new(None),
            mcp_secret_val_field: RefCell::new(None),
            mcp_secrets_list_lbl: RefCell::new(None),
            mcp_clear_secrets_btn: RefCell::new(None),
            cron_card: RefCell::new(None),
            cron_enabled_chk: RefCell::new(None),
            cron_expr_field: RefCell::new(None),
            cron_preview_lbl: RefCell::new(None),
            oneshot_card: RefCell::new(None),
            log_path_lbl: RefCell::new(None),
            log_tv: RefCell::new(None),
            test_server_view: RefCell::new(None),
            http_preset_popup: RefCell::new(None),
            http_method_popup: RefCell::new(None),
            http_prefix_lbl: RefCell::new(None),
            http_path_field: RefCell::new(None),
            http_headers_tv: RefCell::new(None),
            http_body_tv: RefCell::new(None),
            http_status_lbl: RefCell::new(None),
            http_latency_lbl: RefCell::new(None),
            http_resp_tv: RefCell::new(None),
            test_mcp_view: RefCell::new(None),
            mcp_gw_status_lbl: RefCell::new(None),
            mcp_probe_meta_lbl: RefCell::new(None),
            mcp_tool_popup: RefCell::new(None),
            mcp_call_meta_lbl: RefCell::new(None),
            mcp_schema_tv: RefCell::new(None),
            mcp_args_tv: RefCell::new(None),
            mcp_resp_tv: RefCell::new(None),
            test_oneshot_view: RefCell::new(None),
            oneshot_info_lbl: RefCell::new(None),
            oneshot_out_tv: RefCell::new(None),
        });
        let ctrl: Retained<Self> = unsafe { msg_send![super(this), init] };
        ctrl.build_ui(mtm);
        ctrl
    }

    pub fn open_job(
        &self,
        mtm: MainThreadMarker,
        focus_id: Option<&str>,
        initial_tab: Option<JobDetailTab>,
    ) {
        if focus_id.is_some() {
            self.ivars().kind_filter.set(SidebarKindFilter::All);
            self.sync_filter_pills();
        }
        self.reload_jobs(mtm, focus_id, true);
        if let Some(tab) = initial_tab {
            self.select_detail_tab(tab);
        } else {
            self.select_detail_tab(JobDetailTab::Config);
        }
        self.ivars().window.makeKeyAndOrderFront(None);
        NSApplication::sharedApplication(mtm).activate();
    }

    // ========================================================================
    // UI Construction
    // ========================================================================

    fn build_ui(&self, mtm: MainThreadMarker) {
        let root = NSView::initWithFrame(
            mtm.alloc(),
            CGRect::new(CGPoint::new(0.0, 0.0), CGSize::new(WIN_W, WIN_H)),
        );

        self.build_sidebar(mtm, &root);
        self.build_right_header_and_tabs(mtm, &root);
        self.build_config_pane(mtm, &root);
        self.build_logs_pane(mtm, &root);
        self.build_test_pane(mtm, &root);

        self.sync_filter_pills();
        self.select_detail_tab(JobDetailTab::Config);
        self.ivars().window.setContentView(Some(&root));
    }

    fn build_sidebar(&self, mtm: MainThreadMarker, root: &NSView) {
        let sidebar = NSView::initWithFrame(
            mtm.alloc(),
            CGRect::new(CGPoint::new(0.0, 0.0), CGSize::new(SIDEBAR_W, WIN_H)),
        );
        sidebar.setWantsLayer(true);
        if let Some(l) = sidebar.layer() {
            let bg = NSColor::colorWithSRGBRed_green_blue_alpha(0.052, 0.060, 0.080, 1.0).CGColor();
            l.setBackgroundColor(Some(&bg));
        }

        // Top row: Jobs (N) | Clients ↗ | + New ▾ (exact >= 10pt Push bezel clearance!)
        let top_bar = compute_sidebar_top_bar_layout(SIDEBAR_W, WIN_H);
        let cnt_lbl = make_lbl(
            mtm,
            "Jobs",
            top_bar.title_frame,
            NSFont::systemFontOfSize_weight(13.5, 0.35),
            NSColor::whiteColor(),
        );
        cnt_lbl.setUsesSingleLineMode(true);
        cnt_lbl.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
        sidebar.addSubview(&cnt_lbl);
        *self.ivars().count_lbl.borrow_mut() = Some(cnt_lbl);

        let clients_btn = make_btn(
            mtm,
            "Clients ↗",
            top_bar.clients_btn_frame,
            self,
            sel!(onOpenGatewayClicked:),
        );
        clients_btn.setFont(Some(&NSFont::systemFontOfSize_weight(11.0, 0.22)));
        clients_btn.setToolTip(Some(&NSString::from_str(
            "Open MCP Gateway · Clients × Services (⌘G)",
        )));
        sidebar.addSubview(&clients_btn);

        let new_btn = make_btn(
            mtm,
            "+ New ▾",
            top_bar.new_btn_frame,
            self,
            sel!(onNewMenuClicked:),
        );
        sidebar.addSubview(&new_btn);
        *self.ivars().new_btn.borrow_mut() = Some(new_btn);

        // Kind filter pills: All · Server · MCP · Cron · One-shot (12pt symmetric margins)
        let mut fx = 12.0;
        let mut fpills = Vec::new();
        for (kind_f, title, tag, w) in SIDEBAR_FILTER_SPECS {
            let pill = MgrPillButton::new(
                mtm,
                title,
                tag,
                CGRect::new(CGPoint::new(fx, WIN_H - 66.0), CGSize::new(w, 22.0)),
                self,
                sel!(onKindFilterClicked:),
            );
            sidebar.addSubview(&pill);
            fpills.push((kind_f, pill));
            fx += w + 5.0;
        }
        *self.ivars().filter_pills.borrow_mut() = fpills;

        // Scrollable job list
        let sv = NSScrollView::initWithFrame(
            mtm.alloc(),
            CGRect::new(CGPoint::new(8.0, 42.0), CGSize::new(SIDEBAR_W - 16.0, WIN_H - 116.0)),
        );
        sv.setHasVerticalScroller(true);
        sv.setAutohidesScrollers(true);
        sv.setDrawsBackground(false);
        let doc = MgrFlippedView::new(
            mtm,
            CGRect::new(CGPoint::new(0.0, 0.0), CGSize::new(SIDEBAR_W - 22.0, WIN_H - 116.0)),
        );
        sv.setDocumentView(Some(&doc));
        sidebar.addSubview(&sv);
        *self.ivars().list_scroll.borrow_mut() = Some(sv);
        *self.ivars().list_doc.borrow_mut() = Some(doc);

        // Bottom divider + compact status + Refresh + Folder
        let bdiv = make_divider(
            mtm,
            CGRect::new(CGPoint::new(10.0, 38.0), CGSize::new(SIDEBAR_W - 20.0, 0.8)),
        );
        sidebar.addSubview(&bdiv);

        let sum_lbl = make_lbl(
            mtm,
            "0 jobs",
            CGRect::new(CGPoint::new(12.0, 12.0), CGSize::new(168.0, 16.0)),
            NSFont::systemFontOfSize(11.0),
            NSColor::colorWithCalibratedWhite_alpha(1.0, 0.50),
        );
        sidebar.addSubview(&sum_lbl);
        *self.ivars().sidebar_summary_lbl.borrow_mut() = Some(sum_lbl);

        let rel_btn = make_btn(
            mtm,
            "↻",
            CGRect::new(CGPoint::new(SIDEBAR_W - 84.0, 8.0), CGSize::new(32.0, 24.0)),
            self,
            sel!(onRefreshClicked:),
        );
        rel_btn.setToolTip(Some(&NSString::from_str("Refresh statuses & probe localhost ports")));
        sidebar.addSubview(&rel_btn);

        let fld_btn = make_btn(
            mtm,
            "📂",
            CGRect::new(CGPoint::new(SIDEBAR_W - 42.0, 8.0), CGSize::new(32.0, 24.0)),
            self,
            sel!(onOpenFolderClicked:),
        );
        fld_btn.setToolTip(Some(&NSString::from_str("Open TachyonHub config folder (jobs.json)")));
        sidebar.addSubview(&fld_btn);

        root.addSubview(&sidebar);

        let vdiv = make_divider(
            mtm,
            CGRect::new(CGPoint::new(SIDEBAR_W, 0.0), CGSize::new(1.0, WIN_H)),
        );
        root.addSubview(&vdiv);
    }

    fn build_right_header_and_tabs(&self, mtm: MainThreadMarker, root: &NSView) {
        // Row 1: Optional 22x22 local icon + Title (left) + dynamically right-aligned action buttons (zero collisions!)
        let init_hdr = compute_header_layout(RIGHT_X, RIGHT_W, WIN_H - 36.0, WIN_H - 38.0, true, false);

        let hdr_icon = make_rounded_icon_view(
            mtm,
            CGRect::new(
                CGPoint::new(RIGHT_X, WIN_H - 36.0),
                CGSize::new(HEADER_ICON_SIZE, HEADER_ICON_SIZE),
            ),
            5.0,
        );
        hdr_icon.setHidden(true);
        root.addSubview(&hdr_icon);
        *self.ivars().header_icon_view.borrow_mut() = Some(hdr_icon);

        let hdr_title = make_lbl(
            mtm,
            "No Job Selected",
            init_hdr.title_frame,
            NSFont::systemFontOfSize_weight(15.5, 0.35),
            NSColor::whiteColor(),
        );
        hdr_title.setUsesSingleLineMode(true);
        hdr_title.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
        root.addSubview(&hdr_title);
        *self.ivars().header_title_lbl.borrow_mut() = Some(hdr_title);

        // Row 2: Kind badge pill + live status line (never overlaps Row 1 buttons)
        let kind_pill = NSView::initWithFrame(
            mtm.alloc(),
            CGRect::new(CGPoint::new(RIGHT_X, WIN_H - 60.0), CGSize::new(64.0, 18.0)),
        );
        kind_pill.setWantsLayer(true);
        if let Some(l) = kind_pill.layer() {
            l.setCornerRadius(5.0);
            l.setMasksToBounds(true);
            let bg = NSColor::colorWithSRGBRed_green_blue_alpha(0.36, 0.84, 0.98, 0.16).CGColor();
            l.setBackgroundColor(Some(&bg));
        }
        let kind_lbl = make_lbl(
            mtm,
            "Job",
            CGRect::new(CGPoint::new(0.0, 2.0), CGSize::new(64.0, 14.0)),
            NSFont::systemFontOfSize_weight(10.0, 0.28),
            NSColor::colorWithSRGBRed_green_blue_alpha(0.45, 0.90, 0.96, 0.95),
        );
        kind_lbl.setAlignment(NSTextAlignment::Center);
        kind_lbl.setUsesSingleLineMode(true);
        kind_pill.addSubview(&kind_lbl);
        root.addSubview(&kind_pill);
        *self.ivars().header_kind_pill.borrow_mut() = Some(kind_pill);
        *self.ivars().header_kind_lbl.borrow_mut() = Some(kind_lbl);

        let hdr_status = make_lbl(
            mtm,
            "Select a job from the sidebar or click '+ New ▾'",
            CGRect::new(
                CGPoint::new(RIGHT_X + 72.0, WIN_H - 60.0),
                CGSize::new(RIGHT_W - 72.0, 18.0),
            ),
            NSFont::monospacedDigitSystemFontOfSize_weight(11.5, 0.15),
            NSColor::colorWithCalibratedWhite_alpha(1.0, 0.52),
        );
        hdr_status.setUsesSingleLineMode(true);
        hdr_status.setLineBreakMode(NSLineBreakMode::ByTruncatingMiddle);
        root.addSubview(&hdr_status);
        *self.ivars().header_status_lbl.borrow_mut() = Some(hdr_status);

        // Right-aligned Action Buttons (repositioned dynamically per job kind/state in refresh_header_for_job)
        let del_btn = make_btn(
            mtm,
            "Delete",
            init_hdr.delete_frame,
            self,
            sel!(onDeleteClicked:),
        );
        root.addSubview(&del_btn);
        *self.ivars().hdr_delete_btn.borrow_mut() = Some(del_btn);

        let save_btn = make_btn(
            mtm,
            "Save",
            init_hdr.save_frame,
            self,
            sel!(onSaveClicked:),
        );
        save_btn.setKeyEquivalent(&NSString::from_str("s"));
        save_btn.setKeyEquivalentModifierMask(NSEventModifierFlags::Command);
        root.addSubview(&save_btn);
        *self.ivars().hdr_save_btn.borrow_mut() = Some(save_btn);

        let restart_btn = make_btn(
            mtm,
            "↻ Restart",
            init_hdr.restart_frame.unwrap_or(init_hdr.save_frame),
            self,
            sel!(onRestartActionClicked:),
        );
        root.addSubview(&restart_btn);
        *self.ivars().hdr_restart_btn.borrow_mut() = Some(restart_btn);

        let stop_btn = make_btn(
            mtm,
            "■ Stop",
            init_hdr.stop_frame.unwrap_or(init_hdr.save_frame),
            self,
            sel!(onStopActionClicked:),
        );
        root.addSubview(&stop_btn);
        *self.ivars().hdr_stop_btn.borrow_mut() = Some(stop_btn);

        let prim_btn = make_btn(
            mtm,
            "▶ Start",
            init_hdr.primary_frame,
            self,
            sel!(onPrimaryActionClicked:),
        );
        root.addSubview(&prim_btn);
        *self.ivars().hdr_primary_btn.borrow_mut() = Some(prim_btn);

        // 3 Sub-Tabs: Config | Logs | Test
        let tabs: [(JobDetailTab, &str, &str); 3] = [
            (JobDetailTab::Config, "Config", "config"),
            (JobDetailTab::Logs, "Logs", "logs"),
            (JobDetailTab::Test, "Test", "test"),
        ];
        let mut tx = RIGHT_X;
        let mut tpills = Vec::new();
        for (tab, title, tag) in tabs {
            let p = MgrPillButton::new(
                mtm,
                title,
                tag,
                CGRect::new(CGPoint::new(tx, WIN_H - 96.0), CGSize::new(78.0, 25.0)),
                self,
                sel!(onDetailTabClicked:),
            );
            root.addSubview(&p);
            tpills.push((tab, p));
            tx += 84.0;
        }
        *self.ivars().tab_pills.borrow_mut() = tpills;

        let status_lbl = make_lbl(
            mtm,
            "",
            CGRect::new(CGPoint::new(RIGHT_X + 260.0, WIN_H - 92.0), CGSize::new(RIGHT_W - 260.0, 18.0)),
            NSFont::systemFontOfSize_weight(11.5, 0.2),
            NSColor::colorWithSRGBRed_green_blue_alpha(0.42, 0.92, 0.86, 0.95),
        );
        status_lbl.setAlignment(NSTextAlignment::Right);
        status_lbl.setUsesSingleLineMode(true);
        status_lbl.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
        root.addSubview(&status_lbl);
        *self.ivars().status_lbl.borrow_mut() = Some(status_lbl);

        let hdiv = make_divider(
            mtm,
            CGRect::new(CGPoint::new(RIGHT_X, WIN_H - 104.0), CGSize::new(RIGHT_W, 0.8)),
        );
        root.addSubview(&hdiv);

        // Empty state placeholder when 0 jobs exist
        let empty_lbl = make_lbl(
            mtm,
            "No jobs registered yet.\nClick '+ New ▾' or register via tyhub jobs register / MCP register_job.",
            CGRect::new(CGPoint::new(RIGHT_X + 40.0, PANE_Y + 230.0), CGSize::new(RIGHT_W - 80.0, 56.0)),
            NSFont::systemFontOfSize(13.0),
            NSColor::colorWithCalibratedWhite_alpha(1.0, 0.45),
        );
        empty_lbl.setAlignment(NSTextAlignment::Center);
        empty_lbl.setHidden(true);
        root.addSubview(&empty_lbl);
        *self.ivars().empty_state_lbl.borrow_mut() = Some(empty_lbl);
    }

    fn build_config_pane(&self, mtm: MainThreadMarker, root: &NSView) {
        let pane = NSView::initWithFrame(
            mtm.alloc(),
            CGRect::new(CGPoint::new(RIGHT_X, PANE_Y), CGSize::new(RIGHT_W, PANE_H)),
        );

        // === Declarative Job Config Sub-View ===
        let decl = NSView::initWithFrame(
            mtm.alloc(),
            CGRect::new(CGPoint::new(0.0, 0.0), CGSize::new(RIGHT_W, PANE_H)),
        );

        let mut y = PANE_H - 32.0; // 504
        let icon_x = RIGHT_W - 56.0;
        let icon_lbl_x = icon_x - 36.0;
        let kind_pop_x = icon_lbl_x - 124.0;
        let kind_lbl_x = kind_pop_x - 38.0;
        let title_w = (kind_lbl_x - 80.0 - 12.0).max(200.0);

        decl.addSubview(&make_field_label(mtm, "Title", 0.0, y + 4.0, 76.0));
        let title_f = make_input(mtm, CGRect::new(CGPoint::new(80.0, y), CGSize::new(title_w, 24.0)));
        decl.addSubview(&title_f);
        *self.ivars().decl_title_field.borrow_mut() = Some(title_f);

        decl.addSubview(&make_field_label(mtm, "Kind", kind_lbl_x, y + 4.0, 34.0));
        let kind_pop = NSPopUpButton::initWithFrame_pullsDown(
            mtm.alloc(),
            CGRect::new(CGPoint::new(kind_pop_x, y - 1.0), CGSize::new(114.0, 25.0)),
            false,
        );
        kind_pop.addItemWithTitle(&NSString::from_str("One-shot"));
        kind_pop.addItemWithTitle(&NSString::from_str("Server"));
        kind_pop.addItemWithTitle(&NSString::from_str("MCP"));
        kind_pop.addItemWithTitle(&NSString::from_str("Cron"));
        unsafe {
            kind_pop.setTarget(Some(self));
            kind_pop.setAction(Some(sel!(onDeclKindChanged:)));
        }
        decl.addSubview(&kind_pop);
        *self.ivars().decl_kind_popup.borrow_mut() = Some(kind_pop);

        decl.addSubview(&make_field_label(mtm, "Icon", icon_lbl_x, y + 4.0, 32.0));
        let icon_f = make_input(mtm, CGRect::new(CGPoint::new(icon_x, y), CGSize::new(56.0, 24.0)));
        icon_f.setAlignment(NSTextAlignment::Center);
        decl.addSubview(&icon_f);
        *self.ivars().decl_icon_field.borrow_mut() = Some(icon_f);

        // Icon presets (10 emoji buttons + right-aligned local Image/SVG preview, picker & clear)
        y -= 28.0; // 476
        let icon_row = compute_icon_picker_row_layout(RIGHT_W, y);
        decl.addSubview(&make_field_label(
            mtm,
            "Icons",
            icon_row.label_frame.origin.x,
            icon_row.label_frame.origin.y,
            icon_row.label_frame.size.width,
        ));
        let mut ex = icon_row.emoji_x0;
        for &em in JOB_EMOJI_PRESETS {
            let eb = make_btn(
                mtm,
                em,
                CGRect::new(
                    CGPoint::new(ex, y),
                    CGSize::new(icon_row.emoji_w, icon_row.emoji_h),
                ),
                self,
                sel!(onDeclEmojiClicked:),
            );
            decl.addSubview(&eb);
            ex += icon_row.emoji_stride;
        }

        let icon_preview = make_rounded_icon_view(mtm, icon_row.preview_frame, 5.0);
        if let Some(l) = icon_preview.layer() {
            let bg = NSColor::colorWithCalibratedWhite_alpha(1.0, 0.06).CGColor();
            l.setBackgroundColor(Some(&bg));
            l.setBorderWidth(0.6);
            let bd = NSColor::colorWithCalibratedWhite_alpha(1.0, 0.16).CGColor();
            l.setBorderColor(Some(&bd));
        }
        icon_preview.setHidden(true);
        decl.addSubview(&icon_preview);
        *self.ivars().decl_icon_preview.borrow_mut() = Some(icon_preview);

        let pick_icon_btn = make_btn(
            mtm,
            "Image/SVG…",
            icon_row.pick_btn_frame,
            self,
            sel!(onPickIconClicked:),
        );
        pick_icon_btn.setToolTip(Some(&NSString::from_str(
            "Choose a local image (.svg, .png, .jpg, .webp, .icns, .pdf) or .app bundle",
        )));
        decl.addSubview(&pick_icon_btn);

        let clear_icon_btn = make_btn(
            mtm,
            "×",
            icon_row.clear_btn_frame,
            self,
            sel!(onClearIconClicked:),
        );
        clear_icon_btn.setToolTip(Some(&NSString::from_str(
            "Clear custom image icon (revert to emoji)",
        )));
        clear_icon_btn.setEnabled(false);
        decl.addSubview(&clear_icon_btn);
        *self.ivars().decl_icon_clear_btn.borrow_mut() = Some(clear_icon_btn);

        // Command
        y -= 32.0; // 444
        decl.addSubview(&make_field_label(mtm, "Command", 0.0, y + 4.0, 76.0));
        let cmd_f = make_input(mtm, CGRect::new(CGPoint::new(80.0, y), CGSize::new(RIGHT_W - 80.0, 24.0)));
        cmd_f.setFont(Some(&NSFont::monospacedSystemFontOfSize_weight(11.5, 0.0)));
        cmd_f.setPlaceholderString(Some(&NSString::from_str(
            "e.g. make dev, npm run dev, python3 -m http.server 8000",
        )));
        decl.addSubview(&cmd_f);
        *self.ivars().decl_cmd_field.borrow_mut() = Some(cmd_f);

        // Working Dir (cwd) + Browse…
        y -= 30.0; // 414
        decl.addSubview(&make_field_label(mtm, "Work Dir", 0.0, y + 4.0, 76.0));
        let cwd_f = make_input(
            mtm,
            CGRect::new(CGPoint::new(80.0, y), CGSize::new(RIGHT_W - 160.0, 24.0)),
        );
        cwd_f.setFont(Some(&NSFont::monospacedSystemFontOfSize_weight(11.5, 0.0)));
        cwd_f.setPlaceholderString(Some(&NSString::from_str("~/projects/my-app (optional)")));
        decl.addSubview(&cwd_f);
        *self.ivars().decl_cwd_field.borrow_mut() = Some(cwd_f);

        let browse_btn = make_btn(
            mtm,
            "Browse…",
            CGRect::new(CGPoint::new(RIGHT_W - 74.0, y - 1.0), CGSize::new(74.0, 25.0)),
            self,
            sel!(onBrowseCwdClicked:),
        );
        decl.addSubview(&browse_btn);

        // Description
        y -= 30.0; // 384
        decl.addSubview(&make_field_label(mtm, "Description", 0.0, y + 4.0, 76.0));
        let desc_f = make_input(
            mtm,
            CGRect::new(CGPoint::new(80.0, y), CGSize::new(RIGHT_W - 80.0, 24.0)),
        );
        desc_f.setPlaceholderString(Some(&NSString::from_str(
            "Short subtitle shown in TachyonHub Launcher",
        )));
        decl.addSubview(&desc_f);
        *self.ivars().decl_desc_field.borrow_mut() = Some(desc_f);

        // Kind-Specific Cards (non-MCP: y=250..372, h=122; MCP: y=204..372, h=168)
        let std_layout = compute_config_card_layout(JobKind::Server);
        let mcp_layout = compute_config_card_layout(JobKind::Mcp);
        let card_rect = std_layout.card_frame;

        // 1. Server Card
        let srv_card = make_card(mtm, card_rect);
        srv_card.addSubview(&make_lbl(
            mtm,
            "Dev Server Settings",
            CGRect::new(CGPoint::new(14.0, 96.0), CGSize::new(240.0, 16.0)),
            NSFont::systemFontOfSize_weight(12.0, 0.3),
            NSColor::colorWithSRGBRed_green_blue_alpha(0.42, 0.88, 0.98, 0.96),
        ));
        srv_card.addSubview(&make_field_label(mtm, "Port", 14.0, 62.0, 44.0));
        let srv_port = make_input(mtm, CGRect::new(CGPoint::new(62.0, 58.0), CGSize::new(96.0, 24.0)));
        srv_port.setPlaceholderString(Some(&NSString::from_str("3000")));
        srv_card.addSubview(&srv_port);
        *self.ivars().srv_port_field.borrow_mut() = Some(srv_port);

        srv_card.addSubview(&make_field_label(mtm, "Health Path", 176.0, 62.0, 76.0));
        let srv_health = make_input(mtm, CGRect::new(CGPoint::new(256.0, 58.0), CGSize::new(190.0, 24.0)));
        srv_health.setFont(Some(&NSFont::monospacedSystemFontOfSize_weight(11.5, 0.0)));
        srv_health.setPlaceholderString(Some(&NSString::from_str("/health")));
        srv_card.addSubview(&srv_health);
        *self.ivars().srv_health_field.borrow_mut() = Some(srv_health);

        let srv_keep = make_checkbox(
            mtm,
            "Keep alive on TachyonHub quit",
            CGRect::new(CGPoint::new(14.0, 28.0), CGSize::new(260.0, 20.0)),
        );
        srv_card.addSubview(&srv_keep);
        *self.ivars().srv_keepalive_chk.borrow_mut() = Some(srv_keep);

        srv_card.addSubview(&make_lbl(
            mtm,
            "Use the Test tab for loopback-only HTTP requests (127.0.0.1 / [::1]).",
            CGRect::new(CGPoint::new(14.0, 8.0), CGSize::new(RIGHT_W - 28.0, 15.0)),
            NSFont::systemFontOfSize(10.5),
            NSColor::colorWithCalibratedWhite_alpha(1.0, 0.44),
        ));
        decl.addSubview(&srv_card);
        *self.ivars().srv_card.borrow_mut() = Some(srv_card);

        // 2. MCP Card (Gateway Exposure, Warm Standby & macOS Keychain Secrets)
        let mcp_card = make_card(mtm, mcp_layout.card_frame);
        let ml = compute_mcp_card_layout(RIGHT_W);
        mcp_card.addSubview(&make_lbl(
            mtm,
            "MCP Server Settings",
            ml.header_title,
            NSFont::systemFontOfSize_weight(12.0, 0.3),
            NSColor::colorWithSRGBRed_green_blue_alpha(0.74, 0.62, 1.0, 0.96),
        ));
        let mcp_hint = make_lbl(
            mtm,
            "Keychain secrets stay isolated from agents & are scrubbed from output",
            ml.header_hint,
            NSFont::systemFontOfSize(10.0),
            NSColor::colorWithCalibratedWhite_alpha(1.0, 0.44),
        );
        mcp_hint.setAlignment(NSTextAlignment::Right);
        mcp_hint.setUsesSingleLineMode(true);
        mcp_hint.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
        mcp_card.addSubview(&mcp_hint);

        // Row 1: Transport | Port | Endpoint
        mcp_card.addSubview(&make_field_label(
            mtm,
            "Transport",
            ml.transport_lbl.origin.x,
            ml.transport_lbl.origin.y,
            ml.transport_lbl.size.width,
        ));
        let mcp_tr = NSPopUpButton::initWithFrame_pullsDown(mtm.alloc(), ml.transport_popup, false);
        mcp_tr.addItemWithTitle(&NSString::from_str("Stdio"));
        mcp_tr.addItemWithTitle(&NSString::from_str("Loopback HTTP"));
        unsafe {
            mcp_tr.setTarget(Some(self));
            mcp_tr.setAction(Some(sel!(onMcpTransportChanged:)));
        }
        mcp_card.addSubview(&mcp_tr);
        *self.ivars().mcp_transport_popup.borrow_mut() = Some(mcp_tr);

        let mcp_port_lbl = make_field_label(
            mtm,
            "Port",
            ml.port_lbl.origin.x,
            ml.port_lbl.origin.y,
            ml.port_lbl.size.width,
        );
        mcp_card.addSubview(&mcp_port_lbl);
        *self.ivars().mcp_port_lbl.borrow_mut() = Some(mcp_port_lbl);

        let mcp_port = make_input(mtm, ml.port_field);
        mcp_port.setPlaceholderString(Some(&NSString::from_str("8080")));
        mcp_card.addSubview(&mcp_port);
        *self.ivars().mcp_port_field.borrow_mut() = Some(mcp_port);

        let mcp_ep_lbl = make_field_label(
            mtm,
            "Endpoint",
            ml.endpoint_lbl.origin.x,
            ml.endpoint_lbl.origin.y,
            ml.endpoint_lbl.size.width,
        );
        mcp_card.addSubview(&mcp_ep_lbl);
        *self.ivars().mcp_endpoint_lbl.borrow_mut() = Some(mcp_ep_lbl);

        let mcp_ep = make_input(mtm, ml.endpoint_field);
        mcp_ep.setFont(Some(&NSFont::monospacedSystemFontOfSize_weight(11.5, 0.0)));
        mcp_ep.setPlaceholderString(Some(&NSString::from_str("/mcp")));
        mcp_card.addSubview(&mcp_ep);
        *self.ivars().mcp_endpoint_field.borrow_mut() = Some(mcp_ep);

        // Row 2: Gateway & Standby + Keep alive on quit (Loopback HTTP)
        mcp_card.addSubview(&make_field_label(
            mtm,
            "Gateway",
            ml.gateway_lbl.origin.x,
            ml.gateway_lbl.origin.y,
            ml.gateway_lbl.size.width,
        ));
        let mcp_gw_pop =
            NSPopUpButton::initWithFrame_pullsDown(mtm.alloc(), ml.gateway_popup, false);
        mcp_gw_pop.addItemWithTitle(&NSString::from_str("Off"));
        mcp_gw_pop.addItemWithTitle(&NSString::from_str("Lazy (Search)"));
        mcp_gw_pop.addItemWithTitle(&NSString::from_str("Direct (Expand)"));
        mcp_gw_pop.setToolTip(Some(&NSString::from_str(
            "Expose upstream MCP tools via TachyonHub Gateway (Off / Lazy search / Direct tools/list)",
        )));
        mcp_card.addSubview(&mcp_gw_pop);
        *self.ivars().mcp_gateway_popup.borrow_mut() = Some(mcp_gw_pop);

        let mcp_standby = make_checkbox(mtm, "Standby (keep warm)", ml.standby_chk);
        mcp_standby.setToolTip(Some(&NSString::from_str(
            "Keep a persistent warm MCP session pooled while TachyonHub is running",
        )));
        mcp_card.addSubview(&mcp_standby);
        *self.ivars().mcp_standby_chk.borrow_mut() = Some(mcp_standby);

        let mcp_keep = make_checkbox(mtm, "Keep alive on quit", ml.keepalive_chk);
        mcp_keep.setToolTip(Some(&NSString::from_str(
            "Leave Loopback HTTP MCP server running when TachyonHub quits",
        )));
        mcp_card.addSubview(&mcp_keep);
        *self.ivars().mcp_keepalive_chk.borrow_mut() = Some(mcp_keep);

        let mcp_clients_btn = make_btn(
            mtm,
            "Clients & Gateway ↗",
            ml.clients_gateway_btn,
            self,
            sel!(onOpenGatewayClicked:),
        );
        mcp_clients_btn.setFont(Some(&NSFont::systemFontOfSize_weight(11.0, 0.24)));
        mcp_clients_btn.setToolTip(Some(&NSString::from_str(
            "Open Clients × Services Gateway to assign this MCP service to AI clients",
        )));
        mcp_card.addSubview(&mcp_clients_btn);

        mcp_card.addSubview(&make_divider(mtm, ml.divider));

        // Row 3: Keychain Secrets inline entry (Key + masked NSSecureTextField + [+ Keychain] + [Remove])
        mcp_card.addSubview(&make_field_label(
            mtm,
            "Secret",
            ml.secret_lbl.origin.x,
            ml.secret_lbl.origin.y,
            ml.secret_lbl.size.width,
        ));
        let sec_key = make_input(mtm, ml.secret_key_field);
        sec_key.setFont(Some(&NSFont::monospacedSystemFontOfSize_weight(11.2, 0.0)));
        sec_key.setPlaceholderString(Some(&NSString::from_str("GITHUB_TOKEN")));
        mcp_card.addSubview(&sec_key);
        *self.ivars().mcp_secret_key_field.borrow_mut() = Some(sec_key);

        let sec_val = make_secure_input(mtm, ml.secret_val_field);
        sec_val.setPlaceholderString(Some(&NSString::from_str("Secret value (Keychain only)")));
        mcp_card.addSubview(&sec_val);
        *self.ivars().mcp_secret_val_field.borrow_mut() = Some(sec_val);

        let add_sec_btn = make_btn(
            mtm,
            "+ Keychain",
            ml.add_secret_btn,
            self,
            sel!(onMcpAddSecretClicked:),
        );
        add_sec_btn.setToolTip(Some(&NSString::from_str(
            "Store secret value directly into macOS Keychain (never written to jobs.json)",
        )));
        mcp_card.addSubview(&add_sec_btn);

        let rm_sec_btn = make_btn(
            mtm,
            "Remove",
            ml.remove_secret_btn,
            self,
            sel!(onMcpRemoveSecretClicked:),
        );
        rm_sec_btn.setToolTip(Some(&NSString::from_str(
            "Remove typed key (or last stored key if empty) from macOS Keychain",
        )));
        mcp_card.addSubview(&rm_sec_btn);

        // Row 4: Stored Keychain keys list + Clear All pill
        let sec_list_lbl = make_lbl(
            mtm,
            "No Keychain secrets stored",
            ml.secrets_list_lbl,
            NSFont::monospacedSystemFontOfSize_weight(10.5, 0.1),
            NSColor::colorWithCalibratedWhite_alpha(1.0, 0.44),
        );
        sec_list_lbl.setUsesSingleLineMode(true);
        sec_list_lbl.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
        mcp_card.addSubview(&sec_list_lbl);
        *self.ivars().mcp_secrets_list_lbl.borrow_mut() = Some(sec_list_lbl);

        let clr_sec_btn = MgrPillButton::new(
            mtm,
            "Clear All",
            "clear_secrets",
            ml.clear_secrets_btn,
            self,
            sel!(onMcpClearSecretsClicked:),
        );
        clr_sec_btn.setHidden(true);
        clr_sec_btn.setToolTip(Some(&NSString::from_str(
            "Delete all stored Keychain secrets for this job",
        )));
        mcp_card.addSubview(&clr_sec_btn);
        *self.ivars().mcp_clear_secrets_btn.borrow_mut() = Some(clr_sec_btn);

        decl.addSubview(&mcp_card);
        *self.ivars().mcp_card.borrow_mut() = Some(mcp_card);

        // 3. Cron Card
        let cron_card = make_card(mtm, card_rect);
        cron_card.addSubview(&make_lbl(
            mtm,
            "In-App Cron Schedule (5-field local time)",
            CGRect::new(CGPoint::new(14.0, 96.0), CGSize::new(290.0, 16.0)),
            NSFont::systemFontOfSize_weight(12.0, 0.3),
            NSColor::colorWithSRGBRed_green_blue_alpha(1.0, 0.78, 0.36, 0.96),
        ));
        let cron_en = make_checkbox(
            mtm,
            "Enabled",
            CGRect::new(CGPoint::new(14.0, 64.0), CGSize::new(82.0, 20.0)),
        );
        unsafe {
            cron_en.setTarget(Some(self));
            cron_en.setAction(Some(sel!(onCronEnabledToggled:)));
        }
        cron_card.addSubview(&cron_en);
        *self.ivars().cron_enabled_chk.borrow_mut() = Some(cron_en);

        cron_card.addSubview(&make_field_label(mtm, "Cron Expr", 104.0, 66.0, 66.0));
        let cron_f = make_input(mtm, CGRect::new(CGPoint::new(172.0, 62.0), CGSize::new(178.0, 24.0)));
        cron_f.setFont(Some(&NSFont::monospacedSystemFontOfSize_weight(12.0, 0.1)));
        cron_f.setPlaceholderString(Some(&NSString::from_str("*/5 * * * *")));
        let nc = NSNotificationCenter::defaultCenter();
        unsafe {
            nc.addObserver_selector_name_object(
                self,
                sel!(onCronFieldChanged:),
                Some(NSControlTextDidChangeNotification),
                Some(&cron_f),
            );
        }
        cron_card.addSubview(&cron_f);
        *self.ivars().cron_expr_field.borrow_mut() = Some(cron_f);

        let cron_prev = make_lbl(
            mtm,
            "",
            CGRect::new(CGPoint::new(360.0, 66.0), CGSize::new(RIGHT_W - 374.0, 16.0)),
            NSFont::monospacedDigitSystemFontOfSize_weight(11.0, 0.2),
            NSColor::colorWithSRGBRed_green_blue_alpha(0.36, 0.92, 0.68, 0.95),
        );
        cron_prev.setUsesSingleLineMode(true);
        cron_prev.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
        cron_card.addSubview(&cron_prev);
        *self.ivars().cron_preview_lbl.borrow_mut() = Some(cron_prev);

        // Quick preset buttons row (Push-bezel-safe 10pt gaps)
        let mut px = 14.0;
        for &(lbl, _expr) in CRON_PRESETS {
            let pw = (lbl.len() as f64 * 6.8 + 20.0).clamp(70.0, 134.0);
            let pb = make_btn(
                mtm,
                lbl,
                CGRect::new(CGPoint::new(px, 28.0), CGSize::new(pw, 22.0)),
                self,
                sel!(onCronPresetClicked:),
            );
            pb.setFont(Some(&NSFont::systemFontOfSize_weight(10.5, 0.15)));
            cron_card.addSubview(&pb);
            px += pw + 10.0;
        }
        cron_card.addSubview(&make_lbl(
            mtm,
            "Fields: minute(0-59) hour(0-23) dom(1-31) month(1-12) dow(0-7, Sun=0/7). Fires while TachyonHub is running.",
            CGRect::new(CGPoint::new(14.0, 7.0), CGSize::new(RIGHT_W - 28.0, 15.0)),
            NSFont::systemFontOfSize(10.0),
            NSColor::colorWithCalibratedWhite_alpha(1.0, 0.42),
        ));
        decl.addSubview(&cron_card);
        *self.ivars().cron_card.borrow_mut() = Some(cron_card);

        // 4. One-Shot Card
        let os_card = make_card(mtm, card_rect);
        os_card.addSubview(&make_lbl(
            mtm,
            "One-Shot Command",
            CGRect::new(CGPoint::new(14.0, 92.0), CGSize::new(240.0, 16.0)),
            NSFont::systemFontOfSize_weight(12.0, 0.3),
            NSColor::colorWithSRGBRed_green_blue_alpha(0.45, 0.92, 0.58, 0.96),
        ));
        os_card.addSubview(&make_lbl(
            mtm,
            "Runs on demand from TachyonHub Launcher (↩) or via 'Run Now'.\nType '<job title> arg1 arg2' in Launcher to pass positional arguments ($1, $2…).\nAll stdout/stderr output is recorded in the Logs tab.",
            CGRect::new(CGPoint::new(14.0, 26.0), CGSize::new(RIGHT_W - 28.0, 56.0)),
            NSFont::systemFontOfSize(11.5),
            NSColor::colorWithCalibratedWhite_alpha(1.0, 0.58),
        ));
        decl.addSubview(&os_card);
        *self.ivars().oneshot_card.borrow_mut() = Some(os_card);

        // Env Vars multiline editor (dynamically resized below standard vs MCP card)
        let env_lbl = make_field_label(
            mtm,
            "Environment Variables (KEY=VALUE per line · stored locally with 0600 permissions)",
            std_layout.env_label_frame.origin.x,
            std_layout.env_label_frame.origin.y,
            std_layout.env_label_frame.size.width,
        );
        decl.addSubview(&env_lbl);
        *self.ivars().decl_env_lbl.borrow_mut() = Some(env_lbl);

        let (env_sv, env_tv) = make_code_editor(mtm, std_layout.env_editor_frame, true);
        decl.addSubview(&env_sv);
        *self.ivars().decl_env_sv.borrow_mut() = Some(env_sv);
        *self.ivars().decl_env_tv.borrow_mut() = Some(env_tv);

        pane.addSubview(&decl);

        root.addSubview(&pane);
        *self.ivars().config_pane.borrow_mut() = Some(pane);
    }

    fn build_logs_pane(&self, mtm: MainThreadMarker, root: &NSView) {
        let pane = NSView::initWithFrame(
            mtm.alloc(),
            CGRect::new(CGPoint::new(RIGHT_X, PANE_Y), CGSize::new(RIGHT_W, PANE_H)),
        );

        let bar_y = PANE_H - 30.0;
        let path_lbl = make_lbl(
            mtm,
            "~/.config/tachyon-hub/logs/…",
            CGRect::new(CGPoint::new(0.0, bar_y + 4.0), CGSize::new(RIGHT_W - 344.0, 16.0)),
            NSFont::monospacedSystemFontOfSize_weight(10.5, 0.0),
            NSColor::colorWithCalibratedWhite_alpha(1.0, 0.48),
        );
        path_lbl.setUsesSingleLineMode(true);
        path_lbl.setLineBreakMode(NSLineBreakMode::ByTruncatingMiddle);
        pane.addSubview(&path_lbl);
        *self.ivars().log_path_lbl.borrow_mut() = Some(path_lbl);

        pane.addSubview(&make_btn(
            mtm,
            "↻ Refresh",
            CGRect::new(CGPoint::new(RIGHT_W - 332.0, bar_y), CGSize::new(82.0, 24.0)),
            self,
            sel!(onLogsRefreshClicked:),
        ));
        pane.addSubview(&make_btn(
            mtm,
            "Copy",
            CGRect::new(CGPoint::new(RIGHT_W - 240.0, bar_y), CGSize::new(60.0, 24.0)),
            self,
            sel!(onLogsCopyClicked:),
        ));
        pane.addSubview(&make_btn(
            mtm,
            "Clear Log",
            CGRect::new(CGPoint::new(RIGHT_W - 170.0, bar_y), CGSize::new(80.0, 24.0)),
            self,
            sel!(onLogsClearClicked:),
        ));
        pane.addSubview(&make_btn(
            mtm,
            "Open File",
            CGRect::new(CGPoint::new(RIGHT_W - 80.0, bar_y), CGSize::new(80.0, 24.0)),
            self,
            sel!(onLogsOpenFileClicked:),
        ));

        let (log_sv, log_tv) = make_code_editor(
            mtm,
            CGRect::new(CGPoint::new(0.0, 6.0), CGSize::new(RIGHT_W, PANE_H - 44.0)),
            false,
        );
        pane.addSubview(&log_sv);
        *self.ivars().log_tv.borrow_mut() = Some(log_tv);

        pane.setHidden(true);
        root.addSubview(&pane);
        *self.ivars().logs_pane.borrow_mut() = Some(pane);
    }

    fn build_test_pane(&self, mtm: MainThreadMarker, root: &NSView) {
        let pane = NSView::initWithFrame(
            mtm.alloc(),
            CGRect::new(CGPoint::new(RIGHT_X, PANE_Y), CGSize::new(RIGHT_W, PANE_H)),
        );

        // === 1. Server HTTP Mini-Postman Sub-View ===
        let srv = NSView::initWithFrame(
            mtm.alloc(),
            CGRect::new(CGPoint::new(0.0, 0.0), CGSize::new(RIGHT_W, PANE_H)),
        );

        // Row 1: Preset selector + Save Preset + Health Check
        let r1 = PANE_H - 30.0;
        srv.addSubview(&make_field_label(mtm, "Preset", 0.0, r1 + 4.0, 46.0));
        let preset_pop = NSPopUpButton::initWithFrame_pullsDown(
            mtm.alloc(),
            CGRect::new(CGPoint::new(50.0, r1 - 1.0), CGSize::new(260.0, 25.0)),
            false,
        );
        preset_pop.addItemWithTitle(&NSString::from_str("(Custom / Health)"));
        unsafe {
            preset_pop.setTarget(Some(self));
            preset_pop.setAction(Some(sel!(onHttpPresetSelected:)));
        }
        srv.addSubview(&preset_pop);
        *self.ivars().http_preset_popup.borrow_mut() = Some(preset_pop);

        srv.addSubview(&make_btn(
            mtm,
            "Save Preset",
            CGRect::new(CGPoint::new(320.0, r1), CGSize::new(98.0, 24.0)),
            self,
            sel!(onHttpSavePresetClicked:),
        ));
        srv.addSubview(&make_btn(
            mtm,
            "♥ Health Check",
            CGRect::new(CGPoint::new(RIGHT_W - 124.0, r1), CGSize::new(124.0, 24.0)),
            self,
            sel!(onHttpHealthCheckClicked:),
        ));

        // Row 2: Method + http://127.0.0.1:<port> + Path + Send
        let r2 = r1 - 34.0;
        let method_pop = NSPopUpButton::initWithFrame_pullsDown(
            mtm.alloc(),
            CGRect::new(CGPoint::new(0.0, r2 - 1.0), CGSize::new(86.0, 25.0)),
            false,
        );
        for m in ["GET", "POST", "PUT", "PATCH", "DELETE"] {
            method_pop.addItemWithTitle(&NSString::from_str(m));
        }
        srv.addSubview(&method_pop);
        *self.ivars().http_method_popup.borrow_mut() = Some(method_pop);

        let prefix_lbl = make_lbl(
            mtm,
            "http://127.0.0.1:3000",
            CGRect::new(CGPoint::new(92.0, r2 + 4.0), CGSize::new(168.0, 16.0)),
            NSFont::monospacedSystemFontOfSize_weight(11.5, 0.2),
            NSColor::colorWithSRGBRed_green_blue_alpha(0.40, 0.90, 0.95, 0.95),
        );
        srv.addSubview(&prefix_lbl);
        *self.ivars().http_prefix_lbl.borrow_mut() = Some(prefix_lbl);

        let path_f = make_input(
            mtm,
            CGRect::new(CGPoint::new(264.0, r2), CGSize::new(RIGHT_W - 350.0, 24.0)),
        );
        path_f.setFont(Some(&NSFont::monospacedSystemFontOfSize_weight(12.0, 0.0)));
        path_f.setPlaceholderString(Some(&NSString::from_str("/health")));
        srv.addSubview(&path_f);
        *self.ivars().http_path_field.borrow_mut() = Some(path_f);

        srv.addSubview(&make_btn(
            mtm,
            "Send",
            CGRect::new(CGPoint::new(RIGHT_W - 76.0, r2 - 1.0), CGSize::new(76.0, 25.0)),
            self,
            sel!(onHttpSendClicked:),
        ));

        // Row 3: Compact Headers (left) & Body JSON (right)
        let hb_lbl_y = r2 - 22.0;
        let left_w = 270.0;
        let right_x_in = left_w + 12.0;
        let right_w_in = RIGHT_W - right_x_in;

        srv.addSubview(&make_field_label(mtm, "Headers (Key: Value)", 0.0, hb_lbl_y, left_w));
        srv.addSubview(&make_field_label(
            mtm,
            "Body (JSON / text)",
            right_x_in,
            hb_lbl_y,
            right_w_in,
        ));

        let hb_h = 98.0;
        let hb_y = hb_lbl_y - hb_h - 4.0;
        let (hdr_sv, hdr_tv) = make_code_editor(
            mtm,
            CGRect::new(CGPoint::new(0.0, hb_y), CGSize::new(left_w, hb_h)),
            true,
        );
        srv.addSubview(&hdr_sv);
        *self.ivars().http_headers_tv.borrow_mut() = Some(hdr_tv);

        let (bdy_sv, bdy_tv) = make_code_editor(
            mtm,
            CGRect::new(CGPoint::new(right_x_in, hb_y), CGSize::new(right_w_in, hb_h)),
            true,
        );
        srv.addSubview(&bdy_sv);
        *self.ivars().http_body_tv.borrow_mut() = Some(bdy_tv);

        // Row 4: Response status badge + latency + Copy Body
        let resp_bar_y = hb_y - 30.0;
        let http_status = make_lbl(
            mtm,
            "Response: ready (loopback-only)",
            CGRect::new(CGPoint::new(0.0, resp_bar_y + 4.0), CGSize::new(260.0, 18.0)),
            NSFont::monospacedDigitSystemFontOfSize_weight(12.0, 0.3),
            NSColor::colorWithCalibratedWhite_alpha(1.0, 0.65),
        );
        srv.addSubview(&http_status);
        *self.ivars().http_status_lbl.borrow_mut() = Some(http_status);

        let http_lat = make_lbl(
            mtm,
            "",
            CGRect::new(CGPoint::new(268.0, resp_bar_y + 4.0), CGSize::new(290.0, 18.0)),
            NSFont::monospacedDigitSystemFontOfSize_weight(11.5, 0.15),
            NSColor::colorWithCalibratedWhite_alpha(1.0, 0.55),
        );
        srv.addSubview(&http_lat);
        *self.ivars().http_latency_lbl.borrow_mut() = Some(http_lat);

        srv.addSubview(&make_btn(
            mtm,
            "Copy Body",
            CGRect::new(CGPoint::new(RIGHT_W - 88.0, resp_bar_y), CGSize::new(88.0, 24.0)),
            self,
            sel!(onHttpCopyBodyClicked:),
        ));

        let (resp_sv, resp_tv) = make_code_editor(
            mtm,
            CGRect::new(CGPoint::new(0.0, 6.0), CGSize::new(RIGHT_W, (resp_bar_y - 12.0).max(160.0))),
            false,
        );
        srv.addSubview(&resp_sv);
        *self.ivars().http_resp_tv.borrow_mut() = Some(resp_tv);

        pane.addSubview(&srv);
        *self.ivars().test_server_view.borrow_mut() = Some(srv);

        // === 2. MCP Probe Sub-View ===
        let mcp = NSView::initWithFrame(
            mtm.alloc(),
            CGRect::new(CGPoint::new(0.0, 0.0), CGSize::new(RIGHT_W, PANE_H)),
        );

        // Row 0: Gateway status banner + Sync Gateway button
        let m0 = PANE_H - 31.0; // 505
        let gw_pill = NSView::initWithFrame(
            mtm.alloc(),
            CGRect::new(CGPoint::new(0.0, m0), CGSize::new(RIGHT_W - 132.0, 25.0)),
        );
        gw_pill.setWantsLayer(true);
        if let Some(l) = gw_pill.layer() {
            l.setCornerRadius(7.0);
            l.setMasksToBounds(true);
            let bg =
                NSColor::colorWithSRGBRed_green_blue_alpha(0.30, 0.24, 0.46, 0.26).CGColor();
            l.setBackgroundColor(Some(&bg));
            l.setBorderWidth(0.8);
            let bd =
                NSColor::colorWithSRGBRed_green_blue_alpha(0.72, 0.60, 1.0, 0.30).CGColor();
            l.setBorderColor(Some(&bd));
        }
        let gw_status_lbl = make_lbl(
            mtm,
            "Gateway: Off · Standby OFF · not synced",
            CGRect::new(CGPoint::new(10.0, 4.0), CGSize::new(RIGHT_W - 152.0, 16.0)),
            NSFont::monospacedDigitSystemFontOfSize_weight(11.0, 0.22),
            NSColor::colorWithSRGBRed_green_blue_alpha(0.80, 0.72, 1.0, 0.96),
        );
        gw_status_lbl.setUsesSingleLineMode(true);
        gw_status_lbl.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
        gw_pill.addSubview(&gw_status_lbl);
        mcp.addSubview(&gw_pill);
        *self.ivars().mcp_gw_status_lbl.borrow_mut() = Some(gw_status_lbl);

        let sync_gw_btn = make_btn(
            mtm,
            "↻ Sync Gateway",
            CGRect::new(CGPoint::new(RIGHT_W - 120.0, m0), CGSize::new(120.0, 25.0)),
            self,
            sel!(onMcpSyncGatewayClicked:),
        );
        sync_gw_btn.setToolTip(Some(&NSString::from_str(
            "Connect via MCP Gateway pool and refresh cached tools/list",
        )));
        mcp.addSubview(&sync_gw_btn);

        let m1 = m0 - 35.0; // 470
        let probe_btn = make_btn(
            mtm,
            "🔌 Probe Tools",
            CGRect::new(CGPoint::new(0.0, m1), CGSize::new(136.0, 26.0)),
            self,
            sel!(onMcpProbeToolsClicked:),
        );
        probe_btn.setToolTip(Some(&NSString::from_str(
            "Run MCP initialize + tools/list",
        )));
        mcp.addSubview(&probe_btn);
        let mcp_meta = make_lbl(
            mtm,
            "Click Probe Tools to inspect this MCP server",
            CGRect::new(CGPoint::new(148.0, m1 + 5.0), CGSize::new(RIGHT_W - 148.0, 16.0)),
            NSFont::monospacedDigitSystemFontOfSize_weight(11.0, 0.2),
            NSColor::colorWithCalibratedWhite_alpha(1.0, 0.56),
        );
        mcp_meta.setUsesSingleLineMode(true);
        mcp_meta.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
        mcp.addSubview(&mcp_meta);
        *self.ivars().mcp_probe_meta_lbl.borrow_mut() = Some(mcp_meta);

        let m2 = m1 - 34.0; // 436
        mcp.addSubview(&make_field_label(mtm, "Tool", 0.0, m2 + 4.0, 36.0));
        let tool_pop = NSPopUpButton::initWithFrame_pullsDown(
            mtm.alloc(),
            CGRect::new(CGPoint::new(40.0, m2 - 1.0), CGSize::new(280.0, 25.0)),
            false,
        );
        tool_pop.addItemWithTitle(&NSString::from_str("(Probe tools first)"));
        unsafe {
            tool_pop.setTarget(Some(self));
            tool_pop.setAction(Some(sel!(onMcpToolSelected:)));
        }
        mcp.addSubview(&tool_pop);
        *self.ivars().mcp_tool_popup.borrow_mut() = Some(tool_pop);

        mcp.addSubview(&make_btn(
            mtm,
            "▶ Call Tool",
            CGRect::new(CGPoint::new(332.0, m2), CGSize::new(100.0, 25.0)),
            self,
            sel!(onMcpCallToolClicked:),
        ));

        let call_meta = make_lbl(
            mtm,
            "",
            CGRect::new(CGPoint::new(444.0, m2 + 5.0), CGSize::new(RIGHT_W - 444.0, 16.0)),
            NSFont::monospacedDigitSystemFontOfSize_weight(11.0, 0.2),
            NSColor::colorWithCalibratedWhite_alpha(1.0, 0.55),
        );
        mcp.addSubview(&call_meta);
        *self.ivars().mcp_call_meta_lbl.borrow_mut() = Some(call_meta);

        // Tool description / schema preview (left) & JSON arguments editor (right)
        let m3_lbl = m2 - 22.0; // 414
        let m_left_w = 328.0;
        let m_right_x = m_left_w + 12.0;
        let m_right_w = RIGHT_W - m_right_x;
        mcp.addSubview(&make_field_label(mtm, "Tool Description & Input Schema", 0.0, m3_lbl, m_left_w));
        mcp.addSubview(&make_field_label(mtm, "Arguments (JSON)", m_right_x, m3_lbl, m_right_w));

        let m_box_h = 116.0;
        let m_box_y = m3_lbl - m_box_h - 4.0; // 294
        let (schema_sv, schema_tv) = make_code_editor(
            mtm,
            CGRect::new(CGPoint::new(0.0, m_box_y), CGSize::new(m_left_w, m_box_h)),
            false,
        );
        mcp.addSubview(&schema_sv);
        *self.ivars().mcp_schema_tv.borrow_mut() = Some(schema_tv);

        let (args_sv, args_tv) = make_code_editor(
            mtm,
            CGRect::new(CGPoint::new(m_right_x, m_box_y), CGSize::new(m_right_w, m_box_h)),
            true,
        );
        args_tv.setString(&NSString::from_str("{}"));
        mcp.addSubview(&args_sv);
        *self.ivars().mcp_args_tv.borrow_mut() = Some(args_tv);

        let m_resp_lbl_y = m_box_y - 22.0; // 272
        mcp.addSubview(&make_field_label(
            mtm,
            "Tool Call Response (Decoded & JSON-RPC)",
            0.0,
            m_resp_lbl_y,
            RIGHT_W,
        ));
        let (mresp_sv, mresp_tv) = make_code_editor(
            mtm,
            CGRect::new(
                CGPoint::new(0.0, 6.0),
                CGSize::new(RIGHT_W, (m_resp_lbl_y - 10.0).max(160.0)),
            ),
            false,
        );
        mcp.addSubview(&mresp_sv);
        *self.ivars().mcp_resp_tv.borrow_mut() = Some(mresp_tv);

        mcp.setHidden(true);
        pane.addSubview(&mcp);
        *self.ivars().test_mcp_view.borrow_mut() = Some(mcp);

        // === 3. Cron / OneShot Test Sub-View ===
        let os = NSView::initWithFrame(
            mtm.alloc(),
            CGRect::new(CGPoint::new(0.0, 0.0), CGSize::new(RIGHT_W, PANE_H)),
        );
        let info_card = make_card(
            mtm,
            CGRect::new(CGPoint::new(0.0, PANE_H - 96.0), CGSize::new(RIGHT_W, 92.0)),
        );
        let os_info = make_lbl(
            mtm,
            "Last run: never",
            CGRect::new(CGPoint::new(14.0, 14.0), CGSize::new(RIGHT_W - 210.0, 64.0)),
            NSFont::monospacedDigitSystemFontOfSize_weight(11.5, 0.1),
            NSColor::colorWithCalibratedWhite_alpha(1.0, 0.80),
        );
        info_card.addSubview(&os_info);
        *self.ivars().oneshot_info_lbl.borrow_mut() = Some(os_info);

        info_card.addSubview(&make_btn(
            mtm,
            "▶ Run Now & Show Output",
            CGRect::new(CGPoint::new(RIGHT_W - 186.0, 32.0), CGSize::new(172.0, 28.0)),
            self,
            sel!(onOneShotTestRunClicked:),
        ));
        os.addSubview(&info_card);

        os.addSubview(&make_field_label(mtm, "Captured Output", 0.0, PANE_H - 120.0, 200.0));
        let (os_sv, os_tv) = make_code_editor(
            mtm,
            CGRect::new(CGPoint::new(0.0, 6.0), CGSize::new(RIGHT_W, PANE_H - 132.0)),
            false,
        );
        os.addSubview(&os_sv);
        *self.ivars().oneshot_out_tv.borrow_mut() = Some(os_tv);

        os.setHidden(true);
        pane.addSubview(&os);
        *self.ivars().test_oneshot_view.borrow_mut() = Some(os);

        pane.setHidden(true);
        root.addSubview(&pane);
        *self.ivars().test_pane.borrow_mut() = Some(pane);
    }

    // ========================================================================
    // Data Reloading, Sidebar Rendering & Detail Binding
    // ========================================================================

    fn reload_jobs(
        &self,
        mtm: MainThreadMarker,
        focus_id: Option<&str>,
        probe_ports_async: bool,
    ) {
        self.ivars().icon_cache.borrow_mut().clear();
        let cfg = FeatherHubConfig::load();
        let list = jobs::load_all_jobs(&cfg);
        // Immediate non-blocking status snapshot (managed processes + cron next run)
        let fast_statuses = jobs::shared_supervisor().snapshot_statuses(&list, false);

        let next_sel = focus_id
            .and_then(|id| list.iter().find(|j| j.id == id).map(|j| j.id.clone()))
            .or_else(|| {
                let prev = self.ivars().selected_job_id.borrow().clone();
                prev.filter(|id| list.iter().any(|j| j.id == *id))
            })
            .or_else(|| list.first().map(|j| j.id.clone()));

        if let Some(lbl) = self.ivars().count_lbl.borrow().as_ref() {
            lbl.setStringValue(&NSString::from_str(&format!("Jobs ({})", list.len())));
        }

        *self.ivars().jobs.borrow_mut() = list.clone();
        *self.ivars().statuses.borrow_mut() = fast_statuses;
        *self.ivars().selected_job_id.borrow_mut() = next_sel;
        self.ensure_valid_selection();
        self.render_sidebar(mtm);
        self.load_selected_into_ui();

        if probe_ports_async && list.iter().any(|j| j.port.is_some()) {
            let weak = SendWeakMgr(Weak::new(self));
            std::thread::spawn(move || {
                let probed = jobs::shared_supervisor().snapshot_statuses(&list, true);
                dispatch_mgr_to_main(weak, MgrDelivery::StatusesRefreshed(probed));
            });
        }
    }

    fn filtered_jobs(&self) -> Vec<JobDef> {
        let filter = self.ivars().kind_filter.get();
        let statuses = self.ivars().statuses.borrow();
        let mut list: Vec<JobDef> = self
            .ivars()
            .jobs
            .borrow()
            .iter()
            .filter(|j| filter.matches(j.kind))
            .cloned()
            .collect();
        // Sort running services near top, then kind, then title
        list.sort_by(|a, b| {
            let a_run = statuses.get(&a.id).is_some_and(|s| s.state.is_running());
            let b_run = statuses.get(&b.id).is_some_and(|s| s.state.is_running());
            b_run
                .cmp(&a_run)
                .then_with(|| kind_sort_order(a.kind).cmp(&kind_sort_order(b.kind)))
                .then_with(|| a.title.to_lowercase().cmp(&b.title.to_lowercase()))
        });
        list
    }

    fn ensure_valid_selection(&self) {
        let filtered = self.filtered_jobs();
        let cur = self.ivars().selected_job_id.borrow().clone();
        let valid = cur
            .as_deref()
            .is_some_and(|id| filtered.iter().any(|j| j.id == id));
        if !valid {
            *self.ivars().selected_job_id.borrow_mut() = filtered.first().map(|j| j.id.clone());
        }
    }

    fn current_job(&self) -> Option<JobDef> {
        let id = self.ivars().selected_job_id.borrow().clone()?;
        self.ivars()
            .jobs
            .borrow()
            .iter()
            .find(|j| j.id == id)
            .cloned()
    }

    fn sync_filter_pills(&self) {
        let active = self.ivars().kind_filter.get();
        for (kf, btn) in self.ivars().filter_pills.borrow().iter() {
            btn.set_selected(*kf == active);
        }
    }

    fn resolve_job_icon(&self, job: &JobDef) -> Option<Retained<NSImage>> {
        let raw = job.icon_path.as_deref()?.trim();
        if raw.is_empty() {
            return None;
        }
        if let Some(cached) = self.ivars().icon_cache.borrow().get(raw) {
            return Some(cached.clone());
        }
        let img = crate::icons::load_job_icon(job)?;
        let mut cache = self.ivars().icon_cache.borrow_mut();
        if cache.len() > 64 {
            cache.clear();
        }
        cache.insert(raw.to_string(), img.clone());
        Some(img)
    }

    fn resolve_local_icon_cached(&self, raw: &str) -> Option<Retained<NSImage>> {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return None;
        }
        if let Some(cached) = self.ivars().icon_cache.borrow().get(trimmed) {
            return Some(cached.clone());
        }
        let img = crate::icons::load_local_icon_image(trimmed)?;
        let mut cache = self.ivars().icon_cache.borrow_mut();
        if cache.len() > 64 {
            cache.clear();
        }
        cache.insert(trimmed.to_string(), img.clone());
        Some(img)
    }

    fn sync_decl_icon_preview(&self) {
        let path_opt = self.ivars().current_icon_path.borrow().clone();
        let img_opt = path_opt
            .as_deref()
            .and_then(|p| self.resolve_local_icon_cached(p));
        if let Some(iv) = self.ivars().decl_icon_preview.borrow().as_ref() {
            if let Some(img) = img_opt {
                iv.setImage(Some(&img));
                iv.setHidden(false);
                if let Some(ref p) = path_opt {
                    iv.setToolTip(Some(&NSString::from_str(p)));
                }
            } else {
                iv.setImage(None);
                iv.setHidden(true);
                iv.setToolTip(None);
            }
        }
        if let Some(btn) = self.ivars().decl_icon_clear_btn.borrow().as_ref() {
            btn.setEnabled(path_opt.is_some());
        }
    }

    fn render_sidebar(&self, mtm: MainThreadMarker) {
        let Some(doc) = self.ivars().list_doc.borrow().clone() else {
            return;
        };
        let Some(sv) = self.ivars().list_scroll.borrow().clone() else {
            return;
        };
        for sub in doc.subviews().iter() {
            sub.removeFromSuperview();
        }

        let filtered = self.filtered_jobs();
        let all_jobs = self.ivars().jobs.borrow();
        let statuses = self.ivars().statuses.borrow();
        let sel_id = self.ivars().selected_job_id.borrow().clone();

        let running_cnt = all_jobs
            .iter()
            .filter(|j| statuses.get(&j.id).is_some_and(|s| s.state.is_running()))
            .count();
        let cron_cnt = all_jobs
            .iter()
            .filter(|j| j.kind == JobKind::Cron && j.cron_enabled)
            .count();
        if let Some(lbl) = self.ivars().sidebar_summary_lbl.borrow().as_ref() {
            let summary = match (running_cnt, cron_cnt) {
                (0, 0) => format!("{} jobs", all_jobs.len()),
                (r, 0) => format!("● {r} running"),
                (0, c) => format!("⏰ {c} cron active"),
                (r, c) => format!("● {r} running · {c} cron"),
            };
            lbl.setStringValue(&NSString::from_str(&summary));
        }

        let w = sv.frame().size.width - 6.0;
        let row_h = 46.0;
        let gap = 4.0;
        let total_h = (filtered.len() as f64 * (row_h + gap) + 8.0).max(sv.frame().size.height);
        doc.setFrame(CGRect::new(CGPoint::new(0.0, 0.0), CGSize::new(w, total_h)));

        for (i, job) in filtered.iter().enumerate() {
            let y = 4.0 + i as f64 * (row_h + gap);
            let is_sel = sel_id.as_deref() == Some(job.id.as_str());
            let row = ScriptSidebarRow::new(
                mtm,
                CGRect::new(CGPoint::new(2.0, y), CGSize::new(w - 4.0, row_h)),
                job.id.clone(),
                is_sel,
                self,
                sel!(onSelectRow:),
            );
            let rw = w - 4.0;
            let st = statuses.get(&job.id);

            // Live status dot
            let dot = NSView::initWithFrame(
                mtm.alloc(),
                CGRect::new(CGPoint::new(8.0, 19.0), CGSize::new(8.0, 8.0)),
            );
            dot.setWantsLayer(true);
            if let Some(l) = dot.layer() {
                l.setCornerRadius(4.0);
                l.setMasksToBounds(true);
                let col = sidebar_dot_color(job, st).CGColor();
                l.setBackgroundColor(Some(&col));
            }
            row.addSubview(&dot);

            // Compact right pill
            let (pill_txt, pill_tint) = sidebar_pill_badge(job, st);
            let pill_w = (pill_txt.chars().count() as f64 * 6.0 + 12.0).clamp(40.0, 64.0);
            let pill = NSView::initWithFrame(
                mtm.alloc(),
                CGRect::new(CGPoint::new(rw - pill_w - 6.0, 14.0), CGSize::new(pill_w, 18.0)),
            );
            pill.setWantsLayer(true);
            if let Some(l) = pill.layer() {
                l.setCornerRadius(5.0);
                l.setMasksToBounds(true);
                let bg = pill_tint.colorWithAlphaComponent(0.15).CGColor();
                l.setBackgroundColor(Some(&bg));
            }
            let pl = make_lbl(
                mtm,
                &pill_txt,
                CGRect::new(CGPoint::new(0.0, 2.0), CGSize::new(pill_w, 14.0)),
                NSFont::systemFontOfSize_weight(9.5, 0.25),
                pill_tint,
            );
            pl.setAlignment(NSTextAlignment::Center);
            pl.setUsesSingleLineMode(true);
            pill.addSubview(&pl);
            row.addSubview(&pill);

            let custom_icon = self.resolve_job_icon(job);
            let text_x = if let Some(img) = custom_icon {
                let iv = make_rounded_icon_view(
                    mtm,
                    CGRect::new(
                        CGPoint::new(SIDEBAR_ICON_X, SIDEBAR_ICON_Y),
                        CGSize::new(SIDEBAR_ICON_SIZE, SIDEBAR_ICON_SIZE),
                    ),
                    5.0,
                );
                iv.setImage(Some(&img));
                row.addSubview(&iv);
                SIDEBAR_TEXT_X_WITH_ICON
            } else {
                SIDEBAR_ICON_X
            };
            let has_custom_icon = text_x > SIDEBAR_ICON_X;
            let text_w = (rw - text_x - pill_w - 12.0).max(80.0);
            let display_title = if has_custom_icon {
                job.title.clone()
            } else {
                format!("{} {}", job.effective_icon(), job.title)
            };
            let tl = make_lbl(
                mtm,
                &display_title,
                CGRect::new(CGPoint::new(text_x, 6.0), CGSize::new(text_w, 18.0)),
                NSFont::systemFontOfSize_weight(12.2, 0.25),
                NSColor::whiteColor(),
            );
            tl.setUsesSingleLineMode(true);
            tl.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
            row.addSubview(&tl);

            let sub_text = sidebar_subtitle(job, st);
            let sl = make_lbl(
                mtm,
                &sub_text,
                CGRect::new(CGPoint::new(text_x, 25.0), CGSize::new(text_w, 15.0)),
                NSFont::systemFontOfSize(10.2),
                NSColor::colorWithCalibratedWhite_alpha(1.0, 0.48),
            );
            sl.setUsesSingleLineMode(true);
            sl.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
            row.addSubview(&sl);

            doc.addSubview(&row);
        }
    }

    fn load_selected_into_ui(&self) {
        let Some(job) = self.current_job() else {
            self.set_empty_state(true);
            return;
        };
        self.set_empty_state(false);
        self.refresh_header_for_job(&job);

        // Load Config fields
        self.load_declarative_into_editor(&job);

        // Load Logs tab
        self.refresh_logs_view();

        // Load Test tab
        self.load_test_tab_for_job(&job);
    }

    fn set_empty_state(&self, empty: bool) {
        if let Some(lbl) = self.ivars().empty_state_lbl.borrow().as_ref() {
            lbl.setHidden(!empty);
        }
        if empty {
            self.stop_logs_timer();
            *self.ivars().current_icon_path.borrow_mut() = None;
            self.sync_decl_icon_preview();
            if let Some(iv) = self.ivars().header_icon_view.borrow().as_ref() {
                iv.setImage(None);
                iv.setHidden(true);
            }
            if let Some(t) = self.ivars().header_title_lbl.borrow().as_ref() {
                let init_hdr = compute_header_layout(
                    RIGHT_X,
                    RIGHT_W,
                    WIN_H - 36.0,
                    WIN_H - 38.0,
                    true,
                    false,
                );
                t.setFrame(init_hdr.title_frame);
                t.setStringValue(&NSString::from_str("No Job Selected"));
            }
            if let Some(p) = self.ivars().header_kind_pill.borrow().as_ref() {
                p.setHidden(true);
            }
            if let Some(s) = self.ivars().header_status_lbl.borrow().as_ref() {
                s.setStringValue(&NSString::from_str(
                    "Click '+ New ▾' or register via tyhub jobs register / MCP register_job",
                ));
                s.setTextColor(Some(&NSColor::colorWithCalibratedWhite_alpha(1.0, 0.50)));
            }
            for btn_ref in [
                &self.ivars().hdr_primary_btn,
                &self.ivars().hdr_stop_btn,
                &self.ivars().hdr_restart_btn,
                &self.ivars().hdr_save_btn,
                &self.ivars().hdr_delete_btn,
            ] {
                if let Some(b) = btn_ref.borrow().as_ref() {
                    b.setHidden(true);
                }
            }
            if let Some(p) = self.ivars().config_pane.borrow().as_ref() {
                p.setHidden(true);
            }
            if let Some(p) = self.ivars().logs_pane.borrow().as_ref() {
                p.setHidden(true);
            }
            if let Some(p) = self.ivars().test_pane.borrow().as_ref() {
                p.setHidden(true);
            }
        } else {
            if let Some(p) = self.ivars().header_kind_pill.borrow().as_ref() {
                p.setHidden(false);
            }
            self.select_detail_tab(self.ivars().active_tab.get());
        }
    }

    fn refresh_header_for_job(&self, job: &JobDef) {
        let st = self.ivars().statuses.borrow().get(&job.id).cloned();
        let is_running = st.as_ref().is_some_and(|s| s.state.is_running());
        let is_service = is_service_job(job);
        let hdr = compute_header_layout(
            RIGHT_X,
            RIGHT_W,
            WIN_H - 36.0,
            WIN_H - 38.0,
            is_service,
            is_running,
        );

        let custom_icon = self.resolve_job_icon(job);
        let has_custom_icon = custom_icon.is_some();
        if let Some(iv) = self.ivars().header_icon_view.borrow().as_ref() {
            if let Some(ref img) = custom_icon {
                iv.setImage(Some(img));
                iv.setHidden(false);
            } else {
                iv.setImage(None);
                iv.setHidden(true);
            }
        }

        if let Some(t) = self.ivars().header_title_lbl.borrow().as_ref() {
            t.setFrame(adjusted_header_title_frame(hdr.title_frame, has_custom_icon));
            let title_txt = if has_custom_icon {
                job.title.clone()
            } else {
                format!("{} {}", job.effective_icon(), job.title)
            };
            t.setStringValue(&NSString::from_str(&title_txt));
        }
        let kind_label = job.kind.label();
        let kind_tint = kind_tint_color(job.kind);
        if let Some(kp) = self.ivars().header_kind_pill.borrow().as_ref() {
            if let Some(l) = kp.layer() {
                let bg = kind_tint.colorWithAlphaComponent(0.16).CGColor();
                l.setBackgroundColor(Some(&bg));
            }
        }
        if let Some(kl) = self.ivars().header_kind_lbl.borrow().as_ref() {
            kl.setStringValue(&NSString::from_str(kind_label));
            kl.setTextColor(Some(&kind_tint));
        }

        let (st_text, st_color) = format_header_status(job, st.as_ref());
        if let Some(sl) = self.ivars().header_status_lbl.borrow().as_ref() {
            sl.setStringValue(&NSString::from_str(&st_text));
            sl.setTextColor(Some(&st_color));
        }

        if let Some(b) = self.ivars().hdr_primary_btn.borrow().as_ref() {
            b.setFrame(hdr.primary_frame);
            b.setHidden(false);
            b.setTitle(&NSString::from_str(if is_service {
                "▶ Start"
            } else {
                "▶ Run Now"
            }));
            b.setEnabled(!(is_service && is_running));
        }
        if let Some(b) = self.ivars().hdr_stop_btn.borrow().as_ref() {
            if let Some(f) = hdr.stop_frame {
                b.setFrame(f);
                b.setHidden(false);
                b.setEnabled(is_running);
            } else {
                b.setHidden(true);
            }
        }
        if let Some(b) = self.ivars().hdr_restart_btn.borrow().as_ref() {
            if let Some(f) = hdr.restart_frame {
                b.setFrame(f);
                b.setHidden(false);
                b.setEnabled(true);
            } else {
                b.setHidden(true);
            }
        }
        if let Some(b) = self.ivars().hdr_save_btn.borrow().as_ref() {
            b.setFrame(hdr.save_frame);
            b.setHidden(false);
        }
        if let Some(b) = self.ivars().hdr_delete_btn.borrow().as_ref() {
            b.setFrame(hdr.delete_frame);
            b.setHidden(false);
        }
    }

    fn load_declarative_into_editor(&self, job: &JobDef) {
        if let Some(f) = self.ivars().decl_title_field.borrow().as_ref() {
            f.setStringValue(&NSString::from_str(&job.title));
        }
        if let Some(pop) = self.ivars().decl_kind_popup.borrow().as_ref() {
            let idx = match job.kind {
                JobKind::OneShot => 0,
                JobKind::Server => 1,
                JobKind::Mcp => 2,
                JobKind::Cron => 3,
            };
            pop.selectItemAtIndex(idx);
        }
        if let Some(f) = self.ivars().decl_icon_field.borrow().as_ref() {
            f.setStringValue(&NSString::from_str(job.effective_icon()));
        }
        *self.ivars().current_icon_path.borrow_mut() = job.icon_path.clone();
        self.sync_decl_icon_preview();
        if let Some(f) = self.ivars().decl_cmd_field.borrow().as_ref() {
            f.setStringValue(&NSString::from_str(&job.command));
        }
        if let Some(f) = self.ivars().decl_cwd_field.borrow().as_ref() {
            f.setStringValue(&NSString::from_str(job.cwd.as_deref().unwrap_or("")));
        }
        if let Some(f) = self.ivars().decl_desc_field.borrow().as_ref() {
            f.setStringValue(&NSString::from_str(&job.description));
        }
        if let Some(tv) = self.ivars().decl_env_tv.borrow().as_ref() {
            tv.setString(&NSString::from_str(&format_env_text(&job.env)));
        }

        // Server fields
        if let Some(f) = self.ivars().srv_port_field.borrow().as_ref() {
            f.setStringValue(&NSString::from_str(
                &job.port.map(|p| p.to_string()).unwrap_or_default(),
            ));
        }
        if let Some(f) = self.ivars().srv_health_field.borrow().as_ref() {
            f.setStringValue(&NSString::from_str(
                job.health_path.as_deref().unwrap_or("/"),
            ));
        }
        if let Some(chk) = self.ivars().srv_keepalive_chk.borrow().as_ref() {
            chk.setState(if job.keep_alive_on_quit {
                NSControlStateValueOn
            } else {
                NSControlStateValueOff
            });
        }

        // MCP fields
        if let Some(pop) = self.ivars().mcp_transport_popup.borrow().as_ref() {
            pop.selectItemAtIndex(match job.effective_mcp_transport() {
                McpTransport::Stdio => 0,
                McpTransport::LoopbackHttp => 1,
            });
        }
        if let Some(f) = self.ivars().mcp_port_field.borrow().as_ref() {
            f.setStringValue(&NSString::from_str(
                &job.port.map(|p| p.to_string()).unwrap_or_default(),
            ));
        }
        if let Some(f) = self.ivars().mcp_endpoint_field.borrow().as_ref() {
            f.setStringValue(&NSString::from_str(job.effective_mcp_endpoint_path()));
        }
        if let Some(pop) = self.ivars().mcp_gateway_popup.borrow().as_ref() {
            pop.selectItemAtIndex(match job.gateway_expose {
                GatewayExposeMode::Off => 0,
                GatewayExposeMode::Lazy => 1,
                GatewayExposeMode::Direct => 2,
            });
        }
        if let Some(chk) = self.ivars().mcp_standby_chk.borrow().as_ref() {
            chk.setState(if job.standby {
                NSControlStateValueOn
            } else {
                NSControlStateValueOff
            });
        }
        if let Some(chk) = self.ivars().mcp_keepalive_chk.borrow().as_ref() {
            chk.setState(if job.keep_alive_on_quit {
                NSControlStateValueOn
            } else {
                NSControlStateValueOff
            });
        }
        if let Some(kf) = self.ivars().mcp_secret_key_field.borrow().as_ref() {
            kf.setStringValue(&NSString::from_str(""));
        }
        if let Some(vf) = self.ivars().mcp_secret_val_field.borrow().as_ref() {
            vf.setStringValue(&NSString::from_str(""));
        }
        self.refresh_mcp_secrets_ui(&job.secret_env_keys);
        self.sync_mcp_transport_fields();

        // Cron fields
        if let Some(chk) = self.ivars().cron_enabled_chk.borrow().as_ref() {
            chk.setState(if job.cron_enabled {
                NSControlStateValueOn
            } else {
                NSControlStateValueOff
            });
        }
        if let Some(f) = self.ivars().cron_expr_field.borrow().as_ref() {
            f.setStringValue(&NSString::from_str(
                job.cron_expr.as_deref().unwrap_or("0 9 * * *"),
            ));
        }
        self.update_cron_preview();
        self.sync_decl_kind_cards(job.kind);
    }

    fn load_test_tab_for_job(&self, job: &JobDef) {
        let is_srv = job.kind == JobKind::Server;
        let is_mcp = job.kind == JobKind::Mcp;
        let is_os = matches!(job.kind, JobKind::Cron | JobKind::OneShot);

        if let Some(v) = self.ivars().test_server_view.borrow().as_ref() {
            v.setHidden(!is_srv);
        }
        if let Some(v) = self.ivars().test_mcp_view.borrow().as_ref() {
            v.setHidden(!is_mcp);
        }
        if let Some(v) = self.ivars().test_oneshot_view.borrow().as_ref() {
            v.setHidden(!is_os);
        }

        if is_srv {
            if let Some(pop) = self.ivars().http_preset_popup.borrow().as_ref() {
                pop.removeAllItems();
                pop.addItemWithTitle(&NSString::from_str("(Custom / Health)"));
                for p in &job.http_presets {
                    pop.addItemWithTitle(&NSString::from_str(&p.name));
                }
            }
            if let Some(lbl) = self.ivars().http_prefix_lbl.borrow().as_ref() {
                let p_str = job
                    .port
                    .map(|p| format!("http://127.0.0.1:{p}"))
                    .unwrap_or_else(|| "http://127.0.0.1:<port>".to_string());
                lbl.setStringValue(&NSString::from_str(&p_str));
            }
            if let Some(f) = self.ivars().http_path_field.borrow().as_ref() {
                f.setStringValue(&NSString::from_str(job.effective_health_path()));
            }
            if let Some(m) = self.ivars().http_method_popup.borrow().as_ref() {
                m.selectItemWithTitle(&NSString::from_str("GET"));
            }
            if let Some(h) = self.ivars().http_headers_tv.borrow().as_ref() {
                h.setString(&NSString::from_str(""));
            }
            if let Some(b) = self.ivars().http_body_tv.borrow().as_ref() {
                b.setString(&NSString::from_str(""));
            }
            if let Some(sl) = self.ivars().http_status_lbl.borrow().as_ref() {
                sl.setStringValue(&NSString::from_str("Response: ready (loopback-only)"));
                sl.setTextColor(Some(&NSColor::colorWithCalibratedWhite_alpha(1.0, 0.65)));
            }
            if let Some(ll) = self.ivars().http_latency_lbl.borrow().as_ref() {
                ll.setStringValue(&NSString::from_str(""));
            }
            if let Some(tv) = self.ivars().http_resp_tv.borrow().as_ref() {
                tv.setString(&NSString::from_str(""));
            }
            self.ivars().last_http_body.borrow_mut().clear();
        } else if is_mcp {
            self.ivars().mcp_tools.borrow_mut().clear();
            self.refresh_mcp_gateway_status_ui(job, None);
            if let Some(pop) = self.ivars().mcp_tool_popup.borrow().as_ref() {
                pop.removeAllItems();
                pop.addItemWithTitle(&NSString::from_str("(Probe tools first)"));
            }
            if let Some(lbl) = self.ivars().mcp_probe_meta_lbl.borrow().as_ref() {
                let transport_note = match job.effective_mcp_transport() {
                    McpTransport::Stdio => "Stdio transport · Click Probe Tools".to_string(),
                    McpTransport::LoopbackHttp => format!(
                        "Loopback HTTP :{}{}",
                        job.port.map(|p| p.to_string()).unwrap_or_else(|| "?".to_string()),
                        job.effective_mcp_endpoint_path()
                    ),
                };
                lbl.setStringValue(&NSString::from_str(&transport_note));
                lbl.setTextColor(Some(&NSColor::colorWithCalibratedWhite_alpha(1.0, 0.58)));
            }
            if let Some(lbl) = self.ivars().mcp_call_meta_lbl.borrow().as_ref() {
                lbl.setStringValue(&NSString::from_str(""));
            }
            if let Some(tv) = self.ivars().mcp_schema_tv.borrow().as_ref() {
                tv.setString(&NSString::from_str(""));
            }
            if let Some(tv) = self.ivars().mcp_args_tv.borrow().as_ref() {
                tv.setString(&NSString::from_str("{}"));
            }
            if let Some(tv) = self.ivars().mcp_resp_tv.borrow().as_ref() {
                tv.setString(&NSString::from_str(""));
            }
        } else if is_os {
            self.refresh_oneshot_test_info(job);
            if let Some(tv) = self.ivars().oneshot_out_tv.borrow().as_ref() {
                let tail = jobs::shared_supervisor().read_log_tail(&job.id, 80, 32_000);
                tv.setString(&NSString::from_str(if tail.is_empty() {
                    "Click 'Run Now & Show Output' to execute and inspect output."
                } else {
                    &tail
                }));
            }
        }
    }

    fn refresh_oneshot_test_info(&self, job: &JobDef) {
        let st = self.ivars().statuses.borrow().get(&job.id).cloned();
        let last_run = st
            .as_ref()
            .and_then(|s| s.last_run_at)
            .map(jobs::format_local_timestamp)
            .unwrap_or_else(|| "Never".to_string());
        let last_exit = st
            .as_ref()
            .and_then(|s| s.last_exit_code)
            .map(|c| c.to_string())
            .unwrap_or_else(|| "—".to_string());
        let mut lines = vec![
            format!("Kind: {}   ·   Last exit code: {}", job.kind.label(), last_exit),
            format!("Last run: {last_run}"),
        ];
        if job.kind == JobKind::Cron {
            let expr = job.cron_expr.as_deref().unwrap_or("—");
            let next = st
                .as_ref()
                .and_then(|s| s.next_run_at)
                .map(jobs::format_local_timestamp)
                .unwrap_or_else(|| {
                    if job.cron_enabled {
                        "Invalid expression".to_string()
                    } else {
                        "Paused".to_string()
                    }
                });
            lines.push(format!("Schedule: {expr}   ·   Next run: {next}"));
        } else {
            lines.push(format!("Command: {}", job.command));
        }
        if let Some(lbl) = self.ivars().oneshot_info_lbl.borrow().as_ref() {
            lbl.setStringValue(&NSString::from_str(&lines.join("\n")));
        }
    }

    // ========================================================================
    // Sub-Tab Switching & Logs Timer
    // ========================================================================

    fn select_detail_tab(&self, tab: JobDetailTab) {
        self.ivars().active_tab.set(tab);
        for (t, btn) in self.ivars().tab_pills.borrow().iter() {
            btn.set_selected(*t == tab);
        }
        let has_job = self.current_job().is_some();
        if let Some(p) = self.ivars().config_pane.borrow().as_ref() {
            p.setHidden(!has_job || tab != JobDetailTab::Config);
        }
        if let Some(p) = self.ivars().logs_pane.borrow().as_ref() {
            p.setHidden(!has_job || tab != JobDetailTab::Logs);
        }
        if let Some(p) = self.ivars().test_pane.borrow().as_ref() {
            p.setHidden(!has_job || tab != JobDetailTab::Test);
        }

        if has_job && tab == JobDetailTab::Logs {
            self.refresh_logs_view();
            self.start_logs_timer();
        } else {
            self.stop_logs_timer();
        }
        if tab == JobDetailTab::Test {
            if let Some(job) = self.current_job() {
                if job.kind == JobKind::Server {
                    if let Some(lbl) = self.ivars().http_prefix_lbl.borrow().as_ref() {
                        let p_str = self
                            .effective_server_port(&job)
                            .map(|p| format!("http://127.0.0.1:{p}"))
                            .unwrap_or_else(|| "http://127.0.0.1:<port>".to_string());
                        lbl.setStringValue(&NSString::from_str(&p_str));
                    }
                } else if job.kind == JobKind::Mcp {
                    self.refresh_mcp_gateway_status_ui(&job, None);
                } else if matches!(job.kind, JobKind::Cron | JobKind::OneShot) {
                    self.refresh_oneshot_test_info(&job);
                }
            }
        }
    }

    fn refresh_logs_view(&self) {
        let Some(job) = self.current_job() else {
            return;
        };
        let path = jobs::shared_supervisor().log_path(&job.id);
        if let Some(lbl) = self.ivars().log_path_lbl.borrow().as_ref() {
            lbl.setStringValue(&NSString::from_str(&path.to_string_lossy()));
        }
        let tail = jobs::shared_supervisor().read_log_tail(&job.id, 300, 128_000);
        let display = if tail.is_empty() {
            "(No logs recorded yet — start or run this job to capture output.)"
        } else {
            &tail
        };
        if let Some(tv) = self.ivars().log_tv.borrow().as_ref() {
            let prev = tv.string().to_string();
            if prev != display {
                tv.setString(&NSString::from_str(display));
                let len = display.encode_utf16().count();
                tv.scrollRangeToVisible(NSRange::new(len, 0));
            }
        }
    }

    fn start_logs_timer(&self) {
        if self.ivars().logs_timer.borrow().is_some() {
            return;
        }
        let timer = unsafe {
            NSTimer::scheduledTimerWithTimeInterval_target_selector_userInfo_repeats(
                1.5,
                self,
                sel!(onLogsAutoRefreshTimer:),
                None,
                true,
            )
        };
        *self.ivars().logs_timer.borrow_mut() = Some(timer);
    }

    fn stop_logs_timer(&self) {
        if let Some(t) = self.ivars().logs_timer.borrow_mut().take() {
            t.invalidate();
        }
    }

    // ========================================================================
    // Config Helpers, Creation & Saving
    // ========================================================================

    fn selected_decl_kind(&self) -> JobKind {
        let idx = self
            .ivars()
            .decl_kind_popup
            .borrow()
            .as_ref()
            .map(|p| p.indexOfSelectedItem())
            .unwrap_or(0);
        match idx {
            1 => JobKind::Server,
            2 => JobKind::Mcp,
            3 => JobKind::Cron,
            _ => JobKind::OneShot,
        }
    }

    fn sync_decl_kind_cards(&self, kind: JobKind) {
        if let Some(v) = self.ivars().srv_card.borrow().as_ref() {
            v.setHidden(kind != JobKind::Server);
        }
        if let Some(v) = self.ivars().mcp_card.borrow().as_ref() {
            v.setHidden(kind != JobKind::Mcp);
        }
        if let Some(v) = self.ivars().cron_card.borrow().as_ref() {
            v.setHidden(kind != JobKind::Cron);
        }
        if let Some(v) = self.ivars().oneshot_card.borrow().as_ref() {
            v.setHidden(kind != JobKind::OneShot);
        }
        let layout = compute_config_card_layout(kind);
        if let Some(lbl) = self.ivars().decl_env_lbl.borrow().as_ref() {
            lbl.setFrame(layout.env_label_frame);
        }
        if let Some(sv) = self.ivars().decl_env_sv.borrow().as_ref() {
            sv.setFrame(layout.env_editor_frame);
        }
    }

    fn refresh_mcp_secrets_ui(&self, keys: &[String]) {
        if let Some(lbl) = self.ivars().mcp_secrets_list_lbl.borrow().as_ref() {
            if keys.is_empty() {
                lbl.setStringValue(&NSString::from_str("No Keychain secrets stored"));
                lbl.setTextColor(Some(&NSColor::colorWithCalibratedWhite_alpha(1.0, 0.44)));
            } else {
                lbl.setStringValue(&NSString::from_str(&format!(
                    "🔐 Keychain keys: {}",
                    keys.join(", ")
                )));
                lbl.setTextColor(Some(&NSColor::colorWithSRGBRed_green_blue_alpha(
                    0.46, 0.92, 0.90, 0.95,
                )));
            }
        }
        if let Some(btn) = self.ivars().mcp_clear_secrets_btn.borrow().as_ref() {
            btn.setHidden(keys.is_empty());
        }
    }

    fn refresh_mcp_gateway_status_ui(
        &self,
        job: &JobDef,
        override_status: Option<&GatewayServerStatus>,
    ) {
        let Some(lbl) = self.ivars().mcp_gw_status_lbl.borrow().clone() else {
            return;
        };
        let snapshot_owned = if override_status.is_none() {
            mcp_gateway::shared_gateway()
                .status_snapshot(std::slice::from_ref(job))
                .into_iter()
                .next()
        } else {
            None
        };
        let st_ref = override_status.or(snapshot_owned.as_ref());
        let line = format_gateway_status_line(job, st_ref);
        lbl.setStringValue(&NSString::from_str(&line));
        let color = if st_ref.is_some_and(|s| s.last_error.is_some()) {
            NSColor::colorWithSRGBRed_green_blue_alpha(1.0, 0.50, 0.46, 0.98)
        } else if st_ref.is_some_and(|s| s.connected) {
            NSColor::colorWithSRGBRed_green_blue_alpha(0.36, 0.94, 0.68, 0.98)
        } else if job.gateway_expose != GatewayExposeMode::Off || job.standby {
            NSColor::colorWithSRGBRed_green_blue_alpha(0.80, 0.72, 1.0, 0.96)
        } else {
            NSColor::colorWithCalibratedWhite_alpha(1.0, 0.58)
        };
        lbl.setTextColor(Some(&color));
    }

    fn sync_mcp_transport_fields(&self) {
        let is_http = self
            .ivars()
            .mcp_transport_popup
            .borrow()
            .as_ref()
            .is_some_and(|p| p.indexOfSelectedItem() == 1);
        if let Some(l) = self.ivars().mcp_port_lbl.borrow().as_ref() {
            l.setHidden(!is_http);
        }
        if let Some(f) = self.ivars().mcp_port_field.borrow().as_ref() {
            f.setHidden(!is_http);
        }
        if let Some(l) = self.ivars().mcp_endpoint_lbl.borrow().as_ref() {
            l.setHidden(!is_http);
        }
        if let Some(f) = self.ivars().mcp_endpoint_field.borrow().as_ref() {
            f.setHidden(!is_http);
        }
        if let Some(c) = self.ivars().mcp_keepalive_chk.borrow().as_ref() {
            c.setHidden(!is_http);
        }
    }

    fn update_cron_preview(&self) {
        let expr = self
            .ivars()
            .cron_expr_field
            .borrow()
            .as_ref()
            .map(|f| f.stringValue().to_string())
            .unwrap_or_default();
        let enabled = self
            .ivars()
            .cron_enabled_chk
            .borrow()
            .as_ref()
            .is_some_and(|c| c.state() == NSControlStateValueOn);
        let Some(lbl) = self.ivars().cron_preview_lbl.borrow().clone() else {
            return;
        };
        match CronSchedule::parse(&expr) {
            Ok(sched) => {
                let next_str = sched
                    .next_run_local_from(now_unix())
                    .map(jobs::format_local_timestamp)
                    .unwrap_or_else(|| "none within 1y".to_string());
                let text = if enabled {
                    format!("✓ Next: {next_str}")
                } else {
                    format!("✓ Valid (paused) · Next: {next_str}")
                };
                lbl.setStringValue(&NSString::from_str(&text));
                lbl.setTextColor(Some(&NSColor::colorWithSRGBRed_green_blue_alpha(
                    0.36, 0.92, 0.68, 0.96,
                )));
            }
            Err(err) => {
                lbl.setStringValue(&NSString::from_str(&format!("✗ {err}")));
                lbl.setTextColor(Some(&NSColor::colorWithSRGBRed_green_blue_alpha(
                    1.0, 0.44, 0.44, 0.96,
                )));
            }
        }
    }

    fn create_declarative_job(
        &self,
        mtm: MainThreadMarker,
        kind: JobKind,
        base_title: &str,
        default_port: Option<u16>,
    ) {
        let existing = self.ivars().jobs.borrow().clone();
        let id = jobs::slugify_job_id(base_title, &existing);
        let mut job = JobDef::new_default(kind, id.clone(), base_title.to_string());
        job.port = default_port;
        job.command = match kind {
            JobKind::Server => "npm run dev".to_string(),
            JobKind::Mcp => "npx -y @modelcontextprotocol/server-everything".to_string(),
            JobKind::Cron => "echo \"Cron tick at $(date)\"".to_string(),
            JobKind::OneShot => "echo \"Hello from TachyonHub\"".to_string(),
        };
        match jobs::upsert_job(job) {
            Ok(_) => {
                self.ivars().kind_filter.set(SidebarKindFilter::All);
                self.sync_filter_pills();
                self.reload_jobs(mtm, Some(&id), false);
                self.select_detail_tab(JobDetailTab::Config);
                self.notify_parent_changed();
                self.set_feedback(&format!("✓ Created new {} job", kind.label()), false);
            }
            Err(e) => self.set_feedback(&format!("Create failed: {e}"), true),
        }
    }

    fn save_declarative_job(&self, mtm: MainThreadMarker, original: &JobDef) {
        let title = self
            .ivars()
            .decl_title_field
            .borrow()
            .as_ref()
            .map(|f| f.stringValue().to_string())
            .unwrap_or_default()
            .trim()
            .to_string();
        if title.is_empty() {
            self.set_feedback("Title cannot be empty", true);
            return;
        }
        let kind = self.selected_decl_kind();
        let icon = self
            .ivars()
            .decl_icon_field
            .borrow()
            .as_ref()
            .map(|f| f.stringValue().to_string())
            .unwrap_or_default()
            .trim()
            .to_string();
        let command = self
            .ivars()
            .decl_cmd_field
            .borrow()
            .as_ref()
            .map(|f| f.stringValue().to_string())
            .unwrap_or_default()
            .trim()
            .to_string();
        let cwd_raw = self
            .ivars()
            .decl_cwd_field
            .borrow()
            .as_ref()
            .map(|f| f.stringValue().to_string())
            .unwrap_or_default()
            .trim()
            .to_string();
        let description = self
            .ivars()
            .decl_desc_field
            .borrow()
            .as_ref()
            .map(|f| f.stringValue().to_string())
            .unwrap_or_default()
            .trim()
            .to_string();
        let env_raw = self
            .ivars()
            .decl_env_tv
            .borrow()
            .as_ref()
            .map(|tv| tv.string().to_string())
            .unwrap_or_default();
        let env = parse_env_text(&env_raw);

        let icon_path = self.ivars().current_icon_path.borrow().clone();
        if let Some(ref p) = icon_path {
            if let Err(err) = crate::icons::validate_local_icon_path(p) {
                self.set_feedback(&err, true);
                return;
            }
        }

        let mut updated = original.clone();
        updated.title = title;
        updated.kind = kind;
        updated.icon = if icon.is_empty() {
            kind.default_icon().to_string()
        } else {
            icon
        };
        updated.icon_path = icon_path;
        updated.command = command;
        updated.cwd = (!cwd_raw.is_empty()).then_some(cwd_raw);
        updated.description = description;
        updated.env = env;

        match kind {
            JobKind::Server => {
                let port_str = self
                    .ivars()
                    .srv_port_field
                    .borrow()
                    .as_ref()
                    .map(|f| f.stringValue().to_string())
                    .unwrap_or_default();
                let port_trimmed = port_str.trim();
                updated.port = if port_trimmed.is_empty() {
                    None
                } else {
                    match port_trimmed.parse::<u16>() {
                        Ok(p) if p > 0 => Some(p),
                        _ => {
                            self.set_feedback("Invalid Server port (must be 1..65535)", true);
                            return;
                        }
                    }
                };
                let hp = self
                    .ivars()
                    .srv_health_field
                    .borrow()
                    .as_ref()
                    .map(|f| f.stringValue().to_string())
                    .unwrap_or_default()
                    .trim()
                    .to_string();
                updated.health_path = Some(if hp.is_empty() { "/".to_string() } else { hp });
                updated.keep_alive_on_quit = self
                    .ivars()
                    .srv_keepalive_chk
                    .borrow()
                    .as_ref()
                    .is_some_and(|c| c.state() == NSControlStateValueOn);
                updated.mcp_transport = None;
                updated.mcp_endpoint_path = None;
                updated.gateway_expose = GatewayExposeMode::Off;
                updated.standby = false;
                updated.cron_expr = None;
                updated.cron_enabled = false;
            }
            JobKind::Mcp => {
                let transport = self
                    .ivars()
                    .mcp_transport_popup
                    .borrow()
                    .as_ref()
                    .map(|p| {
                        if p.indexOfSelectedItem() == 1 {
                            McpTransport::LoopbackHttp
                        } else {
                            McpTransport::Stdio
                        }
                    })
                    .unwrap_or(McpTransport::Stdio);
                updated.mcp_transport = Some(transport);
                updated.gateway_expose = self
                    .ivars()
                    .mcp_gateway_popup
                    .borrow()
                    .as_ref()
                    .map(|p| match p.indexOfSelectedItem() {
                        1 => GatewayExposeMode::Lazy,
                        2 => GatewayExposeMode::Direct,
                        _ => GatewayExposeMode::Off,
                    })
                    .unwrap_or(GatewayExposeMode::Off);
                updated.standby = self
                    .ivars()
                    .mcp_standby_chk
                    .borrow()
                    .as_ref()
                    .is_some_and(|c| c.state() == NSControlStateValueOn);
                if transport == McpTransport::LoopbackHttp {
                    let port_str = self
                        .ivars()
                        .mcp_port_field
                        .borrow()
                        .as_ref()
                        .map(|f| f.stringValue().to_string())
                        .unwrap_or_default();
                    let pt = port_str.trim();
                    updated.port = if pt.is_empty() {
                        None
                    } else {
                        match pt.parse::<u16>() {
                            Ok(p) if p > 0 => Some(p),
                            _ => {
                                self.set_feedback("Invalid MCP HTTP port (1..65535)", true);
                                return;
                            }
                        }
                    };
                    let ep = self
                        .ivars()
                        .mcp_endpoint_field
                        .borrow()
                        .as_ref()
                        .map(|f| f.stringValue().to_string())
                        .unwrap_or_default()
                        .trim()
                        .to_string();
                    updated.mcp_endpoint_path =
                        Some(if ep.is_empty() { "/mcp".to_string() } else { ep });
                    updated.keep_alive_on_quit = self
                        .ivars()
                        .mcp_keepalive_chk
                        .borrow()
                        .as_ref()
                        .is_some_and(|c| c.state() == NSControlStateValueOn);
                } else {
                    updated.port = None;
                    updated.mcp_endpoint_path = None;
                    updated.keep_alive_on_quit = false;
                }
                updated.health_path = None;
                updated.cron_expr = None;
                updated.cron_enabled = false;
            }
            JobKind::Cron => {
                let expr = self
                    .ivars()
                    .cron_expr_field
                    .borrow()
                    .as_ref()
                    .map(|f| f.stringValue().to_string())
                    .unwrap_or_default()
                    .trim()
                    .to_string();
                if let Err(e) = CronSchedule::parse(&expr) {
                    self.set_feedback(&format!("Invalid cron expression: {e}"), true);
                    return;
                }
                updated.cron_expr = Some(expr);
                updated.cron_enabled = self
                    .ivars()
                    .cron_enabled_chk
                    .borrow()
                    .as_ref()
                    .is_some_and(|c| c.state() == NSControlStateValueOn);
                updated.port = None;
                updated.health_path = None;
                updated.mcp_transport = None;
                updated.mcp_endpoint_path = None;
                updated.gateway_expose = GatewayExposeMode::Off;
                updated.standby = false;
                updated.keep_alive_on_quit = false;
            }
            JobKind::OneShot => {
                updated.port = None;
                updated.health_path = None;
                updated.mcp_transport = None;
                updated.mcp_endpoint_path = None;
                updated.gateway_expose = GatewayExposeMode::Off;
                updated.standby = false;
                updated.cron_expr = None;
                updated.cron_enabled = false;
                updated.keep_alive_on_quit = false;
            }
        }

        let id = updated.id.clone();
        match jobs::upsert_job(updated) {
            Ok(_) => {
                self.reload_jobs(mtm, Some(&id), true);
                self.notify_parent_changed();
                self.set_feedback("✓ Saved to jobs.json", false);
            }
            Err(e) => self.set_feedback(&format!("Save failed: {e}"), true),
        }
    }

    // ========================================================================
    // Async Probe Dispatch & Delivery Handling
    // ========================================================================

    fn next_probe_seq(&self) -> u64 {
        let next = self.ivars().probe_seq.get().wrapping_add(1);
        self.ivars().probe_seq.set(next);
        next
    }

    fn effective_server_port(&self, job: &JobDef) -> Option<u16> {
        // Also allow unsaved port typed in Config tab if valid
        if let Some(f) = self.ivars().srv_port_field.borrow().as_ref() {
            if let Ok(p) = f.stringValue().to_string().trim().parse::<u16>() {
                if p > 0 {
                    return Some(p);
                }
            }
        }
        job.port
    }

    fn current_http_method(&self) -> String {
        self.ivars()
            .http_method_popup
            .borrow()
            .as_ref()
            .and_then(|p| p.titleOfSelectedItem())
            .map(|s| s.to_string())
            .unwrap_or_else(|| "GET".to_string())
    }

    fn current_http_path(&self) -> String {
        let raw = self
            .ivars()
            .http_path_field
            .borrow()
            .as_ref()
            .map(|f| f.stringValue().to_string())
            .unwrap_or_default();
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            "/".to_string()
        } else if trimmed.starts_with('/') {
            trimmed.to_string()
        } else {
            format!("/{trimmed}")
        }
    }

    fn current_http_headers_text(&self) -> String {
        self.ivars()
            .http_headers_tv
            .borrow()
            .as_ref()
            .map(|tv| tv.string().to_string())
            .unwrap_or_default()
    }

    fn current_http_body_text(&self) -> String {
        self.ivars()
            .http_body_tv
            .borrow()
            .as_ref()
            .map(|tv| tv.string().to_string())
            .unwrap_or_default()
    }

    fn trigger_http_test(&self, job_id: String, req: HttpTestRequest) {
        let seq = self.next_probe_seq();
        if let Some(sl) = self.ivars().http_status_lbl.borrow().as_ref() {
            sl.setStringValue(&NSString::from_str(&format!(
                "Sending {} {}…",
                req.method, req.path
            )));
            sl.setTextColor(Some(&NSColor::colorWithCalibratedWhite_alpha(1.0, 0.65)));
        }
        if let Some(ll) = self.ivars().http_latency_lbl.borrow().as_ref() {
            ll.setStringValue(&NSString::from_str(""));
        }
        self.set_feedback(&format!("Sending {} {}…", req.method, req.path), false);
        let weak = SendWeakMgr(Weak::new(self));
        std::thread::spawn(move || {
            let result = job_probe::send_loopback_http(&req);
            dispatch_mgr_to_main(weak, MgrDelivery::HttpResult { seq, job_id, result });
        });
    }

    fn update_selected_mcp_tool_preview(&self) {
        let idx = self
            .ivars()
            .mcp_tool_popup
            .borrow()
            .as_ref()
            .map(|p| p.indexOfSelectedItem())
            .unwrap_or(-1);
        let tools = self.ivars().mcp_tools.borrow();
        let Some(tool) = (idx >= 0).then(|| tools.get(idx as usize)).flatten() else {
            return;
        };
        let schema_str = serde_json::to_string_pretty(&tool.input_schema)
            .unwrap_or_else(|_| tool.input_schema.to_string());
        let preview = if tool.description.trim().is_empty() {
            schema_str
        } else {
            format!("{}\n\nSchema:\n{}", tool.description.trim(), schema_str)
        };
        if let Some(tv) = self.ivars().mcp_schema_tv.borrow().as_ref() {
            tv.setString(&NSString::from_str(&preview));
        }
    }

    fn handle_delivery(&self, payload: MgrDelivery) {
        let mtm = MainThreadMarker::from(self);
        match payload {
            MgrDelivery::StatusesRefreshed(statuses) => {
                *self.ivars().statuses.borrow_mut() = statuses;
                self.render_sidebar(mtm);
                if let Some(job) = self.current_job() {
                    self.refresh_header_for_job(&job);
                    if matches!(job.kind, JobKind::Cron | JobKind::OneShot) {
                        self.refresh_oneshot_test_info(&job);
                    }
                }
            }
            MgrDelivery::ActionFinished {
                job_id,
                ok,
                message,
                statuses,
            } => {
                *self.ivars().statuses.borrow_mut() = statuses;
                self.render_sidebar(mtm);
                if let Some(job) = self.current_job() {
                    self.refresh_header_for_job(&job);
                    if job.id == job_id && self.ivars().active_tab.get() == JobDetailTab::Logs {
                        self.refresh_logs_view();
                    }
                }
                self.set_feedback(&message, !ok);
                self.notify_parent_changed();
            }
            MgrDelivery::HttpResult {
                seq,
                job_id,
                result,
            } => {
                if seq != self.ivars().probe_seq.get()
                    || self.ivars().selected_job_id.borrow().as_deref() != Some(job_id.as_str())
                {
                    return;
                }
                match result {
                    Ok(resp) => {
                        let status_color = if (200..300).contains(&resp.status_code) {
                            NSColor::colorWithSRGBRed_green_blue_alpha(0.30, 0.92, 0.62, 0.98)
                        } else if (300..500).contains(&resp.status_code) {
                            NSColor::colorWithSRGBRed_green_blue_alpha(1.0, 0.78, 0.34, 0.98)
                        } else {
                            NSColor::colorWithSRGBRed_green_blue_alpha(1.0, 0.44, 0.44, 0.98)
                        };
                        if let Some(sl) = self.ivars().http_status_lbl.borrow().as_ref() {
                            sl.setStringValue(&NSString::from_str(&format!(
                                "● {} {}",
                                resp.status_code, resp.status_text
                            )));
                            sl.setTextColor(Some(&status_color));
                        }
                        if let Some(ll) = self.ivars().http_latency_lbl.borrow().as_ref() {
                            let trunc = if resp.truncated { " · truncated at 256 KB" } else { "" };
                            ll.setStringValue(&NSString::from_str(&format!(
                                "{} ms · {} headers{trunc}",
                                resp.latency_ms,
                                resp.headers.len()
                            )));
                        }
                        let mut rendered = String::new();
                        for (k, v) in &resp.headers {
                            rendered.push_str(&format!("{k}: {v}\n"));
                        }
                        if !rendered.is_empty() {
                            rendered.push('\n');
                        }
                        rendered.push_str(&resp.body);
                        *self.ivars().last_http_body.borrow_mut() = resp.body;
                        if let Some(tv) = self.ivars().http_resp_tv.borrow().as_ref() {
                            tv.setString(&NSString::from_str(&rendered));
                        }
                        self.set_feedback(
                            &format!("✓ HTTP {} ({} ms)", resp.status_code, resp.latency_ms),
                            false,
                        );
                    }
                    Err(err) => {
                        if let Some(sl) = self.ivars().http_status_lbl.borrow().as_ref() {
                            sl.setStringValue(&NSString::from_str("✗ Request Failed"));
                            sl.setTextColor(Some(&NSColor::colorWithSRGBRed_green_blue_alpha(
                                1.0, 0.44, 0.44, 0.98,
                            )));
                        }
                        if let Some(ll) = self.ivars().http_latency_lbl.borrow().as_ref() {
                            ll.setStringValue(&NSString::from_str(""));
                        }
                        if let Some(tv) = self.ivars().http_resp_tv.borrow().as_ref() {
                            tv.setString(&NSString::from_str(&err));
                        }
                        self.ivars().last_http_body.borrow_mut().clear();
                        self.set_feedback(&err, true);
                    }
                }
            }
            MgrDelivery::McpListResult {
                seq,
                job_id,
                result,
            } => {
                if seq != self.ivars().probe_seq.get()
                    || self.ivars().selected_job_id.borrow().as_deref() != Some(job_id.as_str())
                {
                    return;
                }
                match result {
                    Ok(probe) => {
                        let ver = if probe.server_version.is_empty() {
                            String::new()
                        } else {
                            format!(" v{}", probe.server_version)
                        };
                        let meta = format!(
                            "✓ {}{} · proto {} · {} tool(s) · {} ms",
                            probe.server_name,
                            ver,
                            probe.protocol_version,
                            probe.tools.len(),
                            probe.latency_ms
                        );
                        if let Some(lbl) = self.ivars().mcp_probe_meta_lbl.borrow().as_ref() {
                            lbl.setStringValue(&NSString::from_str(&meta));
                            lbl.setTextColor(Some(&NSColor::colorWithSRGBRed_green_blue_alpha(
                                0.34, 0.92, 0.66, 0.98,
                            )));
                        }
                        if let Some(pop) = self.ivars().mcp_tool_popup.borrow().as_ref() {
                            pop.removeAllItems();
                            if probe.tools.is_empty() {
                                pop.addItemWithTitle(&NSString::from_str("(No tools exposed)"));
                            } else {
                                for t in &probe.tools {
                                    pop.addItemWithTitle(&NSString::from_str(&t.name));
                                }
                            }
                        }
                        *self.ivars().mcp_tools.borrow_mut() = probe.tools;
                        self.update_selected_mcp_tool_preview();
                        self.set_feedback(&meta, false);
                    }
                    Err(err) => {
                        if let Some(lbl) = self.ivars().mcp_probe_meta_lbl.borrow().as_ref() {
                            lbl.setStringValue(&NSString::from_str(&format!("✗ {err}")));
                            lbl.setTextColor(Some(&NSColor::colorWithSRGBRed_green_blue_alpha(
                                1.0, 0.44, 0.44, 0.98,
                            )));
                        }
                        self.set_feedback(&err, true);
                    }
                }
            }
            MgrDelivery::McpCallResult {
                seq,
                job_id,
                tool_name,
                result,
            } => {
                if seq != self.ivars().probe_seq.get()
                    || self.ivars().selected_job_id.borrow().as_deref() != Some(job_id.as_str())
                {
                    return;
                }
                match result {
                    Ok(call) => {
                        let badge = if call.is_error {
                            format!("✗ Error · {} ms", call.latency_ms)
                        } else {
                            format!("✓ OK · {} ms", call.latency_ms)
                        };
                        let col = if call.is_error {
                            NSColor::colorWithSRGBRed_green_blue_alpha(1.0, 0.44, 0.44, 0.98)
                        } else {
                            NSColor::colorWithSRGBRed_green_blue_alpha(0.32, 0.92, 0.64, 0.98)
                        };
                        if let Some(lbl) = self.ivars().mcp_call_meta_lbl.borrow().as_ref() {
                            lbl.setStringValue(&NSString::from_str(&badge));
                            lbl.setTextColor(Some(&col));
                        }
                        if let Some(tv) = self.ivars().mcp_resp_tv.borrow().as_ref() {
                            let formatted = format_mcp_tool_call_response(&call.raw_json);
                            tv.setString(&NSString::from_str(&formatted));
                        }
                        self.set_feedback(
                            &format!(
                                "{} {} ({} ms)",
                                if call.is_error { "✗" } else { "✓" },
                                tool_name,
                                call.latency_ms
                            ),
                            call.is_error,
                        );
                    }
                    Err(err) => {
                        if let Some(lbl) = self.ivars().mcp_call_meta_lbl.borrow().as_ref() {
                            lbl.setStringValue(&NSString::from_str("✗ Call failed"));
                            lbl.setTextColor(Some(&NSColor::colorWithSRGBRed_green_blue_alpha(
                                1.0, 0.44, 0.44, 0.98,
                            )));
                        }
                        if let Some(tv) = self.ivars().mcp_resp_tv.borrow().as_ref() {
                            tv.setString(&NSString::from_str(&err));
                        }
                        self.set_feedback(&err, true);
                    }
                }
            }
            MgrDelivery::McpGatewaySynced {
                seq,
                job_id,
                result,
            } => {
                if seq != self.ivars().probe_seq.get()
                    || self.ivars().selected_job_id.borrow().as_deref() != Some(job_id.as_str())
                {
                    return;
                }
                let Some(job) = self.current_job() else { return };
                match result {
                    Ok(status) => {
                        self.refresh_mcp_gateway_status_ui(&job, Some(&status));
                        self.refresh_header_for_job(&job);
                        self.set_feedback(
                            &format!(
                                "✓ Gateway synced: {} {} cached",
                                status.tool_count,
                                if status.tool_count == 1 { "tool" } else { "tools" }
                            ),
                            false,
                        );
                    }
                    Err(err) => {
                        self.refresh_mcp_gateway_status_ui(&job, None);
                        self.set_feedback(&format!("Gateway sync failed: {err}"), true);
                    }
                }
            }
            MgrDelivery::OneShotTestResult {
                seq,
                job_id,
                result,
                statuses,
            } => {
                *self.ivars().statuses.borrow_mut() = statuses;
                self.render_sidebar(mtm);
                if seq != self.ivars().probe_seq.get()
                    || self.ivars().selected_job_id.borrow().as_deref() != Some(job_id.as_str())
                {
                    return;
                }
                if let Some(job) = self.current_job() {
                    self.refresh_header_for_job(&job);
                    self.refresh_oneshot_test_info(&job);
                }
                match result {
                    Ok(out) => {
                        let rendered = if out.output.is_empty() {
                            format!("(no output — exit code {})", out.exit_code)
                        } else {
                            format!("{}\n\n[exit code {}]", out.output, out.exit_code)
                        };
                        if let Some(tv) = self.ivars().oneshot_out_tv.borrow().as_ref() {
                            tv.setString(&NSString::from_str(&rendered));
                        }
                        self.set_feedback(
                            &format!(
                                "{} Finished (exit {})",
                                if out.success { "✓" } else { "✗" },
                                out.exit_code
                            ),
                            !out.success,
                        );
                    }
                    Err(err) => {
                        if let Some(tv) = self.ivars().oneshot_out_tv.borrow().as_ref() {
                            tv.setString(&NSString::from_str(&err));
                        }
                        self.set_feedback(&err, true);
                    }
                }
                self.notify_parent_changed();
            }
        }
    }

    fn set_feedback(&self, msg: &str, is_error: bool) {
        if let Some(lbl) = self.ivars().status_lbl.borrow().as_ref() {
            lbl.setStringValue(&NSString::from_str(msg));
            let col = if is_error {
                NSColor::colorWithSRGBRed_green_blue_alpha(1.0, 0.48, 0.46, 0.96)
            } else {
                NSColor::colorWithSRGBRed_green_blue_alpha(0.42, 0.92, 0.86, 0.95)
            };
            lbl.setTextColor(Some(&col));
        }
    }

    fn notify_parent_changed(&self) {
        let target = self
            .ivars()
            .on_changed_target
            .borrow()
            .as_ref()
            .and_then(|w| w.load());
        if let (Some(t), Some(s)) = (target, self.ivars().on_changed_sel.get()) {
            unsafe {
                let _: () = msg_send![&*t, performSelector: s, withObject: self];
            }
        }
    }
}

// ============================================================================
// Pure Logic Helpers (Unit-Testable)
// ============================================================================

fn is_service_job(job: &JobDef) -> bool {
    job.kind == JobKind::Server
        || (job.kind == JobKind::Mcp && job.effective_mcp_transport() == McpTransport::LoopbackHttp)
}

fn kind_sort_order(kind: JobKind) -> u8 {
    match kind {
        JobKind::Server => 0,
        JobKind::Mcp => 1,
        JobKind::Cron => 2,
        JobKind::OneShot => 3,
    }
}

fn parse_env_text(raw: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        if let Some((k, v)) = trimmed.split_once('=') {
            let key = k.trim();
            if !key.is_empty() {
                out.push((key.to_string(), v.to_string()));
            }
        }
    }
    out
}

fn format_env_text(env: &[(String, String)]) -> String {
    env.iter()
        .map(|(k, v)| format!("{k}={v}"))
        .collect::<Vec<_>>()
        .join("\n")
}

fn parse_headers_text(raw: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if let Some((k, v)) = trimmed.split_once(':') {
            let key = k.trim();
            if !key.is_empty() {
                out.push((key.to_string(), v.trim().to_string()));
            }
        }
    }
    out
}

fn format_headers_text(headers: &[(String, String)]) -> String {
    headers
        .iter()
        .map(|(k, v)| format!("{k}: {v}"))
        .collect::<Vec<_>>()
        .join("\n")
}

fn format_gateway_status_line(job: &JobDef, status: Option<&GatewayServerStatus>) -> String {
    let mode = match job.gateway_expose {
        GatewayExposeMode::Off => "Off",
        GatewayExposeMode::Lazy => "Lazy",
        GatewayExposeMode::Direct => "Direct",
    };
    let standby = if job.standby {
        "Standby ON"
    } else {
        "Standby OFF"
    };
    let mut parts = vec![format!("Gateway: {mode}"), standby.to_string()];

    if let Some(st) = status {
        if st.connected {
            parts.push("● Warm".to_string());
        }
        if st.last_sync_at.is_some() || st.tool_count > 0 {
            let noun = if st.tool_count == 1 { "tool" } else { "tools" };
            parts.push(format!("{} {noun} cached", st.tool_count));
        } else {
            parts.push("not synced".to_string());
        }
        if let Some(ref err) = st.last_error {
            let short: String = err.chars().take(44).collect();
            parts.push(format!("✗ {short}"));
        }
    } else {
        parts.push("not synced".to_string());
    }

    if !job.secret_env_keys.is_empty() {
        parts.push(format!("🔐 {} secret(s)", job.secret_env_keys.len()));
    }

    parts.join(" · ")
}

/// Format an MCP `tools/call` JSON-RPC response so nested JSON or multiline text inside
/// `result.content[*].text` is decoded and pretty-printed cleanly instead of raw `\n \"` escapes.
fn format_mcp_tool_call_response(raw_json: &str) -> String {
    let Ok(val) = serde_json::from_str::<serde_json::Value>(raw_json) else {
        return raw_json.to_string();
    };
    let pretty_raw = serde_json::to_string_pretty(&val).unwrap_or_else(|_| raw_json.to_string());

    let mut decoded_blocks: Vec<String> = Vec::new();
    if let Some(content) = val.pointer("/result/content").and_then(|v| v.as_array()) {
        for item in content {
            let Some(text) = item.get("text").and_then(|v| v.as_str()) else {
                continue;
            };
            let trimmed = text.trim();
            if (trimmed.starts_with('{') || trimmed.starts_with('['))
                && serde_json::from_str::<serde_json::Value>(trimmed).is_ok()
            {
                if let Ok(inner) = serde_json::from_str::<serde_json::Value>(trimmed) {
                    if let Ok(pretty_inner) = serde_json::to_string_pretty(&inner) {
                        decoded_blocks.push(pretty_inner);
                        continue;
                    }
                }
            }
            decoded_blocks.push(text.to_string());
        }
    }
    if let Some(structured) = val.pointer("/result/structuredContent") {
        if !structured.is_null() {
            if let Ok(pretty_sc) = serde_json::to_string_pretty(structured) {
                decoded_blocks.push(format!("structuredContent:\n{pretty_sc}"));
            }
        }
    }

    if decoded_blocks.is_empty() {
        return pretty_raw;
    }

    format!(
        "── Decoded Content ──\n{}\n\n── Raw JSON-RPC ──\n{}",
        decoded_blocks.join("\n\n"),
        pretty_raw
    )
}

fn smart_default_project_dir() -> PathBuf {
    let home = std::env::var("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from("/tmp"));
    for rel in ["Projects", "Developer", "workspace", "src", "dev", "Code"] {
        let cand = home.join(rel);
        if cand.is_dir() {
            return cand;
        }
    }
    home
}

// ============================================================================
// Cocoa Styling & Native Dialog Helpers
// ============================================================================

fn open_native_panel(
    can_choose_files: bool,
    can_choose_dirs: bool,
    show_hidden: bool,
    prompt: &str,
    default_dir: &Path,
) -> Option<PathBuf> {
    objc2::rc::autoreleasepool(|_| {
        let cls = AnyClass::get(c"NSOpenPanel")?;
        let panel: Option<Retained<AnyObject>> = unsafe { msg_send![cls, openPanel] };
        let panel = panel?;
        unsafe {
            let _: () = msg_send![&*panel, setCanChooseFiles: can_choose_files];
            let _: () = msg_send![&*panel, setCanChooseDirectories: can_choose_dirs];
            let _: () = msg_send![&*panel, setAllowsMultipleSelection: false];
            let _: () = msg_send![&*panel, setCanCreateDirectories: false];
            let _: () = msg_send![&*panel, setShowsHiddenFiles: show_hidden];
            let prompt_ns = NSString::from_str(prompt);
            let _: () = msg_send![&*panel, setPrompt: &*prompt_ns];
            if let Some(s) = default_dir.to_str() {
                let url = NSURL::fileURLWithPath(&NSString::from_str(s));
                let _: () = msg_send![&*panel, setDirectoryURL: &*url];
            }
            let resp: isize = msg_send![&*panel, runModal];
            if resp == 1 {
                let url: Option<Retained<NSURL>> = msg_send![&*panel, URL];
                url.and_then(|u| u.path()).map(|p| PathBuf::from(p.to_string()))
            } else {
                None
            }
        }
    })
}

fn open_local_icon_panel(default_dir: &Path) -> Option<PathBuf> {
    objc2::rc::autoreleasepool(|_| {
        let cls = AnyClass::get(c"NSOpenPanel")?;
        let panel: Option<Retained<AnyObject>> = unsafe { msg_send![cls, openPanel] };
        let panel = panel?;
        unsafe {
            let _: () = msg_send![&*panel, setCanChooseFiles: true];
            let _: () = msg_send![&*panel, setCanChooseDirectories: false];
            let _: () = msg_send![&*panel, setTreatsFilePackagesAsDirectories: false];
            let _: () = msg_send![&*panel, setAllowsMultipleSelection: false];
            let _: () = msg_send![&*panel, setCanCreateDirectories: false];
            let _: () = msg_send![&*panel, setShowsHiddenFiles: false];
            let prompt_ns = NSString::from_str("Select Icon");
            let _: () = msg_send![&*panel, setPrompt: &*prompt_ns];
            let msg_ns = NSString::from_str(
                "Choose a local image (.svg, .png, .jpg, .webp, .icns, .pdf) or .app bundle",
            );
            let _: () = msg_send![&*panel, setMessage: &*msg_ns];
            if let Some(s) = default_dir.to_str() {
                let url = NSURL::fileURLWithPath(&NSString::from_str(s));
                let _: () = msg_send![&*panel, setDirectoryURL: &*url];
            }
            let resp: isize = msg_send![&*panel, runModal];
            if resp == 1 {
                let url: Option<Retained<NSURL>> = msg_send![&*panel, URL];
                url.and_then(|u| u.path()).map(|p| PathBuf::from(p.to_string()))
            } else {
                None
            }
        }
    })
}

fn make_rounded_icon_view(
    mtm: MainThreadMarker,
    frame: CGRect,
    radius: f64,
) -> Retained<NSImageView> {
    let iv = NSImageView::initWithFrame(mtm.alloc(), frame);
    iv.setImageScaling(NSImageScaling::ScaleProportionallyUpOrDown);
    iv.setWantsLayer(true);
    if let Some(l) = iv.layer() {
        l.setCornerRadius(radius);
        l.setMasksToBounds(true);
    }
    iv
}

fn copy_to_pasteboard(text: &str) {
    let pb = NSPasteboard::generalPasteboard();
    pb.clearContents();
    let _ = pb.setString_forType(&NSString::from_str(text), unsafe { NSPasteboardTypeString });
}

fn kind_tint_color(kind: JobKind) -> Retained<NSColor> {
    match kind {
        JobKind::Server => NSColor::colorWithSRGBRed_green_blue_alpha(0.36, 0.86, 0.98, 0.96),
        JobKind::Mcp => NSColor::colorWithSRGBRed_green_blue_alpha(0.72, 0.60, 1.0, 0.96),
        JobKind::Cron => NSColor::colorWithSRGBRed_green_blue_alpha(1.0, 0.78, 0.34, 0.96),
        JobKind::OneShot => NSColor::colorWithSRGBRed_green_blue_alpha(0.45, 0.92, 0.58, 0.96),
    }
}

fn sidebar_dot_color(job: &JobDef, st: Option<&JobRuntimeStatus>) -> Retained<NSColor> {
    match st.map(|s| &s.state) {
        Some(JobRunState::RunningManaged { .. } | JobRunState::RunningExternal { .. }) => {
            NSColor::colorWithSRGBRed_green_blue_alpha(0.28, 0.92, 0.58, 0.98)
        }
        Some(JobRunState::Failed { .. }) => {
            NSColor::colorWithSRGBRed_green_blue_alpha(1.0, 0.40, 0.40, 0.98)
        }
        _ if job.kind == JobKind::Cron && job.cron_enabled => {
            NSColor::colorWithSRGBRed_green_blue_alpha(1.0, 0.78, 0.32, 0.98)
        }
        _ => NSColor::colorWithCalibratedWhite_alpha(1.0, 0.24),
    }
}

fn sidebar_pill_badge(job: &JobDef, st: Option<&JobRuntimeStatus>) -> (String, Retained<NSColor>) {
    let running = st.is_some_and(|s| s.state.is_running());
    let green = NSColor::colorWithSRGBRed_green_blue_alpha(0.30, 0.92, 0.60, 0.98);
    match job.kind {
        JobKind::Server => {
            let txt = job
                .port
                .map(|p| format!(":{p}"))
                .unwrap_or_else(|| "Server".to_string());
            (txt, if running { green } else { kind_tint_color(JobKind::Server) })
        }
        JobKind::Mcp => {
            let txt = match (job.effective_mcp_transport(), job.port) {
                (McpTransport::LoopbackHttp, Some(p)) => format!(":{p}"),
                _ => "MCP".to_string(),
            };
            (txt, if running { green } else { kind_tint_color(JobKind::Mcp) })
        }
        JobKind::Cron => {
            let txt = if job.cron_enabled { "Cron" } else { "Paused" }.to_string();
            let col = if running {
                green
            } else if job.cron_enabled {
                kind_tint_color(JobKind::Cron)
            } else {
                NSColor::colorWithCalibratedWhite_alpha(1.0, 0.45)
            };
            (txt, col)
        }
        JobKind::OneShot => (
            "One-shot".to_string(),
            if running { green } else { kind_tint_color(JobKind::OneShot) },
        ),
    }
}

fn sidebar_subtitle(job: &JobDef, st: Option<&JobRuntimeStatus>) -> String {
    match st.map(|s| &s.state) {
        Some(JobRunState::RunningManaged { pid, .. }) => format!("Running · PID {pid}"),
        Some(JobRunState::RunningExternal { pid }) => match pid {
            Some(p) => format!("External · PID {p}"),
            None => "External listener".to_string(),
        },
        Some(JobRunState::Failed { exit_code, .. }) => format!("Failed (exit {exit_code})"),
        _ => match job.kind {
            JobKind::Cron => job
                .cron_expr
                .clone()
                .unwrap_or_else(|| "No schedule".to_string()),
            JobKind::Mcp => {
                let mut parts = vec![job.effective_mcp_transport().label()];
                match job.gateway_expose {
                    GatewayExposeMode::Lazy => parts.push("GW:Lazy"),
                    GatewayExposeMode::Direct => parts.push("GW:Direct"),
                    GatewayExposeMode::Off => {}
                }
                if job.standby {
                    parts.push("Standby");
                }
                parts.join(" · ")
            }
            _ => {
                if !job.description.trim().is_empty() {
                    job.description.trim().to_string()
                } else {
                    job.command.trim().to_string()
                }
            }
        },
    }
}

fn format_header_status(job: &JobDef, st: Option<&JobRuntimeStatus>) -> (String, Retained<NSColor>) {
    let port_sfx = job
        .port
        .map(|p| format!("  ·  127.0.0.1:{p}"))
        .unwrap_or_default();
    let gw_sfx = if job.kind == JobKind::Mcp {
        let mut tags = Vec::new();
        match job.gateway_expose {
            GatewayExposeMode::Lazy => tags.push("GW:Lazy"),
            GatewayExposeMode::Direct => tags.push("GW:Direct"),
            GatewayExposeMode::Off => {}
        }
        if job.standby {
            tags.push("Standby");
        }
        if tags.is_empty() {
            String::new()
        } else {
            format!("  ·  {}", tags.join(" · "))
        }
    } else {
        String::new()
    };
    match st.map(|s| &s.state) {
        Some(JobRunState::RunningManaged { pid, .. }) => (
            format!("● Running (PID {pid}){port_sfx}{gw_sfx}"),
            NSColor::colorWithSRGBRed_green_blue_alpha(0.30, 0.92, 0.60, 0.98),
        ),
        Some(JobRunState::RunningExternal { pid }) => {
            let ptxt = pid
                .map(|p| format!("Ext PID {p}"))
                .unwrap_or_else(|| "External".to_string());
            (
                format!("● Running ({ptxt}){port_sfx}{gw_sfx}"),
                NSColor::colorWithSRGBRed_green_blue_alpha(0.36, 0.88, 0.94, 0.98),
            )
        }
        Some(JobRunState::Failed { exit_code, .. }) => (
            format!("✗ Failed (exit {exit_code}){port_sfx}{gw_sfx}"),
            NSColor::colorWithSRGBRed_green_blue_alpha(1.0, 0.44, 0.44, 0.98),
        ),
        _ => {
            if job.kind == JobKind::Mcp && job.effective_mcp_transport() == McpTransport::Stdio {
                if let Some(pid) = mcp_gateway::shared_gateway().active_stdio_pid(&job.id) {
                    return (
                        format!("● Warm Standby (PID {pid}){gw_sfx}"),
                        NSColor::colorWithSRGBRed_green_blue_alpha(0.30, 0.92, 0.60, 0.98),
                    );
                }
            }
            if job.kind == JobKind::Cron {
                if job.cron_enabled {
                    let next = st
                        .and_then(|s| s.next_run_at)
                        .map(jobs::format_local_timestamp)
                        .unwrap_or_else(|| "invalid expr".to_string());
                    (
                        format!(
                            "⏰ Cron ON ({})  ·  Next: {next}",
                            job.cron_expr.as_deref().unwrap_or("")
                        ),
                        NSColor::colorWithSRGBRed_green_blue_alpha(1.0, 0.78, 0.36, 0.96),
                    )
                } else {
                    (
                        format!("○ Cron OFF ({})", job.cron_expr.as_deref().unwrap_or("")),
                        NSColor::colorWithCalibratedWhite_alpha(1.0, 0.50),
                    )
                }
            } else {
                (
                    format!("○ Stopped{port_sfx}{gw_sfx}"),
                    NSColor::colorWithCalibratedWhite_alpha(1.0, 0.50),
                )
            }
        }
    }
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

fn make_field_label(
    mtm: MainThreadMarker,
    text: &str,
    x: f64,
    y: f64,
    w: f64,
) -> Retained<NSTextField> {
    make_lbl(
        mtm,
        text,
        CGRect::new(CGPoint::new(x, y), CGSize::new(w, 16.0)),
        NSFont::systemFontOfSize_weight(11.2, 0.2),
        NSColor::colorWithCalibratedWhite_alpha(1.0, 0.62),
    )
}

fn make_input(mtm: MainThreadMarker, frame: CGRect) -> Retained<NSTextField> {
    let f = NSTextField::initWithFrame(mtm.alloc(), frame);
    f.setBezeled(true);
    f.setEditable(true);
    f.setSelectable(true);
    f.setFont(Some(&NSFont::systemFontOfSize(12.0)));
    f.setTextColor(Some(&NSColor::whiteColor()));
    f.setBackgroundColor(Some(&NSColor::colorWithSRGBRed_green_blue_alpha(
        0.10, 0.115, 0.15, 1.0,
    )));
    f
}

fn make_secure_input(mtm: MainThreadMarker, frame: CGRect) -> Retained<NSTextField> {
    let f = if let Some(cls) = AnyClass::get(c"NSSecureTextField") {
        let alloc: *mut AnyObject = unsafe { msg_send![cls, alloc] };
        let ptr: *mut NSTextField = unsafe { msg_send![alloc, initWithFrame: frame] };
        unsafe { Retained::from_raw(ptr) }
            .unwrap_or_else(|| NSTextField::initWithFrame(mtm.alloc(), frame))
    } else {
        NSTextField::initWithFrame(mtm.alloc(), frame)
    };
    f.setBezeled(true);
    f.setEditable(true);
    f.setSelectable(true);
    f.setFont(Some(&NSFont::systemFontOfSize(12.0)));
    f.setTextColor(Some(&NSColor::whiteColor()));
    f.setBackgroundColor(Some(&NSColor::colorWithSRGBRed_green_blue_alpha(
        0.10, 0.115, 0.15, 1.0,
    )));
    f
}

fn make_btn(
    mtm: MainThreadMarker,
    title: &str,
    frame: CGRect,
    target: &NSObject,
    action: Sel,
) -> Retained<NSButton> {
    let b = NSButton::initWithFrame(mtm.alloc(), frame);
    b.setTitle(&NSString::from_str(title));
    b.setBezelStyle(NSBezelStyle::Push);
    b.setFont(Some(&NSFont::systemFontOfSize_weight(11.5, 0.2)));
    unsafe {
        b.setTarget(Some(target));
        b.setAction(Some(action));
    }
    b
}

fn make_checkbox(mtm: MainThreadMarker, title: &str, frame: CGRect) -> Retained<NSButton> {
    let chk = NSButton::initWithFrame(mtm.alloc(), frame);
    chk.setButtonType(NSButtonType::Switch);
    chk.setTitle(&NSString::from_str(title));
    chk.setFont(Some(&NSFont::systemFontOfSize(11.5)));
    chk
}

fn make_divider(mtm: MainThreadMarker, frame: CGRect) -> Retained<NSView> {
    let v = NSView::initWithFrame(mtm.alloc(), frame);
    v.setWantsLayer(true);
    if let Some(l) = v.layer() {
        let bg = NSColor::colorWithCalibratedWhite_alpha(1.0, 0.10).CGColor();
        l.setBackgroundColor(Some(&bg));
    }
    v
}

fn make_card(mtm: MainThreadMarker, frame: CGRect) -> Retained<NSView> {
    let v = NSView::initWithFrame(mtm.alloc(), frame);
    v.setWantsLayer(true);
    if let Some(l) = v.layer() {
        l.setCornerRadius(10.0);
        l.setMasksToBounds(true);
        let bg = NSColor::colorWithSRGBRed_green_blue_alpha(0.055, 0.064, 0.086, 1.0).CGColor();
        l.setBackgroundColor(Some(&bg));
        l.setBorderWidth(0.8);
        let bd = NSColor::colorWithCalibratedWhite_alpha(1.0, 0.12).CGColor();
        l.setBorderColor(Some(&bd));
    }
    v
}

fn make_code_editor(
    mtm: MainThreadMarker,
    frame: CGRect,
    editable: bool,
) -> (Retained<NSScrollView>, Retained<NSTextView>) {
    let sv = NSScrollView::initWithFrame(mtm.alloc(), frame);
    sv.setHasVerticalScroller(true);
    sv.setAutohidesScrollers(true);
    sv.setWantsLayer(true);
    if let Some(l) = sv.layer() {
        l.setCornerRadius(10.0);
        l.setMasksToBounds(true);
        l.setBorderWidth(0.8);
        let bd = NSColor::colorWithCalibratedWhite_alpha(1.0, 0.14).CGColor();
        l.setBorderColor(Some(&bd));
    }
    let tv = NSTextView::initWithFrame(
        mtm.alloc(),
        CGRect::new(
            CGPoint::new(0.0, 0.0),
            CGSize::new((frame.size.width - 12.0).max(80.0), frame.size.height),
        ),
    );
    tv.setEditable(editable);
    tv.setSelectable(true);
    tv.setRichText(false);
    tv.setAutomaticQuoteSubstitutionEnabled(false);
    tv.setAutomaticDashSubstitutionEnabled(false);
    tv.setAutomaticTextReplacementEnabled(false);
    tv.setBackgroundColor(&NSColor::colorWithSRGBRed_green_blue_alpha(
        0.04, 0.048, 0.066, 1.0,
    ));
    tv.setInsertionPointColor(Some(&NSColor::colorWithSRGBRed_green_blue_alpha(
        0.40, 0.92, 0.95, 1.0,
    )));
    tv.setFont(Some(&NSFont::monospacedSystemFontOfSize_weight(11.5, 0.0)));
    tv.setTextColor(Some(&NSColor::colorWithCalibratedWhite_alpha(0.95, 0.95)));
    sv.setDocumentView(Some(&tv));
    (sv, tv)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn env_and_headers_text_roundtrip() {
        let env_raw = "# comment\nFOO=bar\n EMPTY_VAL=\nQUOTED=a=b=c\n\n";
        let env = parse_env_text(env_raw);
        assert_eq!(
            env,
            vec![
                ("FOO".to_string(), "bar".to_string()),
                ("EMPTY_VAL".to_string(), "".to_string()),
                ("QUOTED".to_string(), "a=b=c".to_string()),
            ]
        );
        assert_eq!(format_env_text(&env), "FOO=bar\nEMPTY_VAL=\nQUOTED=a=b=c");

        let hdr_raw = "Accept: application/json\nX-Test: a:b\n\n";
        let hdrs = parse_headers_text(hdr_raw);
        assert_eq!(
            hdrs,
            vec![
                ("Accept".to_string(), "application/json".to_string()),
                ("X-Test".to_string(), "a:b".to_string()),
            ]
        );
        assert_eq!(format_headers_text(&hdrs), "Accept: application/json\nX-Test: a:b");
    }

    #[test]
    fn header_and_sidebar_layouts_have_no_overlaps_and_bezel_clearance() {
        for (is_service, is_running) in [(false, false), (false, true), (true, false), (true, true)]
        {
            let h = compute_header_layout(
                RIGHT_X,
                RIGHT_W,
                WIN_H - 36.0,
                WIN_H - 38.0,
                is_service,
                is_running,
            );
            let mut spans = vec![h.title_frame, h.primary_frame];
            if let Some(f) = h.stop_frame {
                spans.push(f);
            }
            if let Some(f) = h.restart_frame {
                spans.push(f);
            }
            spans.push(h.save_frame);
            spans.push(h.delete_frame);

            for pair in spans.windows(2) {
                let right_edge = pair[0].origin.x + pair[0].size.width;
                let gap = pair[1].origin.x - right_edge;
                assert!(
                    gap >= 10.0,
                    "expected >= 10pt clearance for service={is_service} running={is_running}, got {gap}"
                );
            }
            let del_right = h.delete_frame.origin.x + h.delete_frame.size.width;
            assert!((del_right - (RIGHT_X + RIGHT_W)).abs() < 0.01);

            // Header with 22x22 local icon view: title shifts right by +28pt and trims width by 28pt
            let shifted = adjusted_header_title_frame(h.title_frame, true);
            let icon_right = RIGHT_X + HEADER_ICON_SIZE;
            assert!(
                shifted.origin.x - icon_right >= 6.0,
                "header icon overlaps shifted title for service={is_service} running={is_running}"
            );
            let shifted_right = shifted.origin.x + shifted.size.width;
            assert!(
                h.primary_frame.origin.x - shifted_right >= 10.0,
                "shifted header title encroaches on primary button for service={is_service} running={is_running}"
            );
        }

        // Config tab Icons row: 10 emoji presets + 22x22 preview + Image/SVG… (96pt) + × (26pt)
        let ir = compute_icon_picker_row_layout(RIGHT_W, 476.0);
        let last_emoji_right =
            ir.emoji_x0 + (JOB_EMOJI_PRESETS.len() - 1) as f64 * ir.emoji_stride + ir.emoji_w;
        assert!(
            ir.preview_frame.origin.x - last_emoji_right >= 10.0,
            "emoji presets encroach on icon preview: gap={}",
            ir.preview_frame.origin.x - last_emoji_right
        );
        assert!(
            ir.pick_btn_frame.origin.x - (ir.preview_frame.origin.x + ir.preview_frame.size.width)
                >= 10.0,
            "icon preview encroaches on Image/SVG button"
        );
        assert!(
            ir.clear_btn_frame.origin.x
                - (ir.pick_btn_frame.origin.x + ir.pick_btn_frame.size.width)
                >= 10.0,
            "Image/SVG button and clear button gap must be >= 10pt"
        );
        assert!(
            ir.clear_btn_frame.origin.x + ir.clear_btn_frame.size.width <= RIGHT_W + 0.01,
            "icon picker row overflows RIGHT_W"
        );

        // Sidebar job row with 20x20 local icon: dot (8..16) -> icon (22..42) -> text (46..)
        assert!(SIDEBAR_ICON_X - (8.0 + 8.0) >= 6.0);
        assert!(SIDEBAR_TEXT_X_WITH_ICON - (SIDEBAR_ICON_X + SIDEBAR_ICON_SIZE) >= 4.0);

        // Sidebar top bar: Jobs (N) | Clients ↗ | + New ▾ with >= 10pt clearance on every gap!
        let sb_top = compute_sidebar_top_bar_layout(SIDEBAR_W, WIN_H);
        let top_spans = [
            sb_top.title_frame,
            sb_top.clients_btn_frame,
            sb_top.new_btn_frame,
        ];
        for pair in top_spans.windows(2) {
            let right_edge = pair[0].origin.x + pair[0].size.width;
            let gap = pair[1].origin.x - right_edge;
            assert!(
                gap >= 10.0,
                "sidebar top bar clearance must be >= 10pt, got {gap}"
            );
        }
        let new_btn_right = sb_top.new_btn_frame.origin.x + sb_top.new_btn_frame.size.width;
        assert!(
            new_btn_right <= SIDEBAR_W - 12.0 + 0.01,
            "sidebar + New button overflows right margin: {new_btn_right}"
        );

        // Sidebar filter pills must fit symmetrically within SIDEBAR_W with >= 12pt right margin
        let mut fx = 12.0;
        for (_, _, _, w) in SIDEBAR_FILTER_SPECS {
            fx += w + 5.0;
        }
        let end_x = fx - 5.0;
        assert!(
            end_x <= SIDEBAR_W - 12.0,
            "sidebar filter pills overflowed: end_x={end_x}, sidebar_w={SIDEBAR_W}"
        );

        // MCP Config Card & Env Editor vertical bounds + internal row spacing (zero overlap!)
        for kind in [JobKind::Server, JobKind::Mcp, JobKind::Cron, JobKind::OneShot] {
            let cl = compute_config_card_layout(kind);
            let card_top = cl.card_frame.origin.y + cl.card_frame.size.height;
            assert!(
                card_top <= 372.0,
                "card top ({card_top}) encroaches on Description row (y=384) for {kind:?}"
            );
            let env_lbl_top = cl.env_label_frame.origin.y + cl.env_label_frame.size.height;
            assert!(
                cl.card_frame.origin.y - env_lbl_top >= 8.0,
                "gap between card and env label too tight for {kind:?}"
            );
            let env_ed_top = cl.env_editor_frame.origin.y + cl.env_editor_frame.size.height;
            assert!(
                cl.env_label_frame.origin.y - env_ed_top >= 6.0,
                "gap between env label and env editor too tight for {kind:?}"
            );
            assert!(
                cl.env_editor_frame.size.height >= 164.0,
                "env editor height ({}) too short for {kind:?}",
                cl.env_editor_frame.size.height
            );
        }

        let ml = compute_mcp_card_layout(RIGHT_W);
        // Vertical bands inside MCP_CARD_H (0..168): bottom-to-top strictly increasing with >= 6pt gaps
        let bands: [(&str, f64, f64); 6] = [
            ("row4", ml.clear_secrets_btn.origin.y, ml.clear_secrets_btn.origin.y + ml.clear_secrets_btn.size.height),
            ("row3", ml.add_secret_btn.origin.y, ml.add_secret_btn.origin.y + ml.add_secret_btn.size.height),
            ("divider", ml.divider.origin.y, ml.divider.origin.y + ml.divider.size.height),
            ("row2", ml.gateway_popup.origin.y, ml.gateway_popup.origin.y + ml.gateway_popup.size.height),
            ("row1", ml.transport_popup.origin.y, ml.transport_popup.origin.y + ml.transport_popup.size.height),
            ("header", ml.header_title.origin.y, ml.header_title.origin.y + ml.header_title.size.height),
        ];
        assert!(bands[0].1 >= 8.0, "MCP card bottom padding too tight: {}", bands[0].1);
        assert!(
            MCP_CARD_H - bands.last().unwrap().2 >= 8.0,
            "MCP card top padding too tight: {}",
            MCP_CARD_H - bands.last().unwrap().2
        );
        for pair in bands.windows(2) {
            let gap = pair[1].1 - pair[0].2;
            assert!(
                gap >= 7.0,
                "MCP card vertical gap between {} and {} too tight: {gap}",
                pair[0].0,
                pair[1].0
            );
        }

        // Horizontal clearance within MCP card rows (all within 14..RIGHT_W-14, Push buttons >= 10pt)
        let row2 = [
            ml.gateway_lbl,
            ml.gateway_popup,
            ml.standby_chk,
            ml.keepalive_chk,
            ml.clients_gateway_btn,
        ];
        for pair in row2.windows(2) {
            let gap = pair[1].origin.x - (pair[0].origin.x + pair[0].size.width);
            assert!(gap >= 4.0, "MCP row2 overlap/tight gap: {gap}");
        }
        let gw_btn_gap = ml.clients_gateway_btn.origin.x
            - (ml.keepalive_chk.origin.x + ml.keepalive_chk.size.width);
        assert!(
            gw_btn_gap >= 10.0,
            "MCP Clients & Gateway Push button clearance must be >= 10pt, got {gw_btn_gap}"
        );
        assert!(
            ml.clients_gateway_btn.origin.x + ml.clients_gateway_btn.size.width
                <= RIGHT_W - 14.0 + 0.01,
            "MCP row2 overflows right margin"
        );
        assert!(
            ml.clients_gateway_btn.origin.y - (ml.divider.origin.y + ml.divider.size.height) >= 7.0,
            "MCP Clients & Gateway button sits too close to divider"
        );
        assert!(
            ml.transport_popup.origin.y
                - (ml.clients_gateway_btn.origin.y + ml.clients_gateway_btn.size.height)
                >= 7.0,
            "MCP Clients & Gateway button sits too close to row1"
        );

        let row3 = [
            ml.secret_lbl,
            ml.secret_key_field,
            ml.secret_val_field,
            ml.add_secret_btn,
            ml.remove_secret_btn,
        ];
        for pair in row3.windows(2) {
            let gap = pair[1].origin.x - (pair[0].origin.x + pair[0].size.width);
            assert!(gap >= 4.0, "MCP row3 overlap/tight gap: {gap}");
        }
        let sec_btn_gap =
            ml.remove_secret_btn.origin.x - (ml.add_secret_btn.origin.x + ml.add_secret_btn.size.width);
        assert!(
            sec_btn_gap >= 10.0,
            "MCP Keychain Push buttons gap must be >= 10pt, got {sec_btn_gap}"
        );
        assert!(
            ml.remove_secret_btn.origin.x + ml.remove_secret_btn.size.width <= RIGHT_W - 14.0,
            "MCP row3 overflows right margin"
        );
    }

    #[test]
    fn mcp_tool_call_response_decodes_nested_json_and_plain_text() {
        let nested = r#"{"jsonrpc":"2.0","id":2,"result":{"content":[{"type":"text","text":"{\"ok\":true,\"count\":3}"}]}}"#;
        let out = format_mcp_tool_call_response(nested);
        assert!(out.contains("── Decoded Content ──"));
        assert!(out.contains("\"count\": 3"));
        assert!(out.contains("\"ok\": true"));
        assert!(out.contains("── Raw JSON-RPC ──"));

        let multiline = r#"{"jsonrpc":"2.0","id":3,"result":{"content":[{"type":"text","text":"line 1\nline 2"}]}}"#;
        let out2 = format_mcp_tool_call_response(multiline);
        assert!(out2.contains("line 1\nline 2"));
        assert!(out2.contains("── Decoded Content ──"));

        let err_rpc = r#"{"jsonrpc":"2.0","id":4,"error":{"code":-32601,"message":"not found"}}"#;
        let out3 = format_mcp_tool_call_response(err_rpc);
        assert!(!out3.contains("── Decoded Content ──"));
        assert!(out3.contains("\"code\": -32601"));
    }

    #[test]
    fn gateway_status_line_reflects_expose_standby_and_cached_tools() {
        let mut job = JobDef::new_default(JobKind::Mcp, "gh".into(), "GitHub MCP".into());
        job.gateway_expose = GatewayExposeMode::Lazy;
        job.standby = true;
        job.secret_env_keys = vec!["GITHUB_TOKEN".into()];

        let status = GatewayServerStatus {
            job_id: "gh".into(),
            title: "GitHub MCP".into(),
            transport: "stdio".into(),
            expose_mode: "lazy".into(),
            standby: true,
            connected: true,
            tool_count: 3,
            server_name: "github".into(),
            server_version: "1.0".into(),
            protocol_version: "2025-03-26".into(),
            last_sync_at: Some(1_700_000_000),
            last_error: None,
            is_virtual: false,
            native_protocol_version: Some("2025-03-26".into()),
            active_polyfills: Vec::new(),
        };
        let line = format_gateway_status_line(&job, Some(&status));
        assert!(line.contains("Gateway: Lazy"));
        assert!(line.contains("Standby ON"));
        assert!(line.contains("● Warm"));
        assert!(line.contains("3 tools cached"));
        assert!(line.contains("1 secret(s)"));
    }
}
