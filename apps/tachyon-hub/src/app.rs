use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::ffi::c_void;
use std::path::PathBuf;
use std::process::Command;
use std::ptr::NonNull;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant};

use block2::RcBlock;
use objc2::rc::{Retained, Weak};
use objc2::runtime::{AnyObject, Sel};
use objc2::{define_class, msg_send, sel, DefinedClass, MainThreadMarker, MainThreadOnly};
use objc2_app_kit::{
    NSApplication, NSApplicationActivationOptions, NSApplicationWillTerminateNotification,
    NSBackingStoreType, NSBezierPath, NSButton, NSCellImagePosition, NSColor,
    NSControlStateValueOff, NSControlStateValueOn, NSControlTextDidChangeNotification, NSEvent,
    NSEventMask, NSEventModifierFlags, NSEventType, NSFont, NSImage, NSImageScaling,
    NSImageSymbolConfiguration, NSImageView, NSLineBreakMode, NSMenu, NSMenuItem, NSPanel,
    NSRunningApplication, NSScreen, NSScrollView, NSStatusBar, NSStatusItem, NSTextAlignment,
    NSTextField, NSTextView, NSTrackingArea, NSTrackingAreaOptions, NSView,
    NSVisualEffectBlendingMode, NSVisualEffectMaterial, NSVisualEffectState, NSVisualEffectView,
    NSWindowCollectionBehavior, NSWindowStyleMask, NSWorkspace,
};
use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use objc2_foundation::{
    NSNotification, NSNotificationCenter, NSObject, NSObjectProtocol, NSString, NSTimer, NSURL,
};
use objc2_quartz_core::CATransaction;

use crate::apps::{self, AppEntry};
use crate::browser::{self, BrowserTab};
use crate::capture_inbox::{self, InboxMedia};
use crate::clipboard::{self, ClipboardContent, ClipboardItem, ClipboardStore, PasteboardPollEvent};
use crate::config::{self, FeatherHubConfig, FrecencyStore};
use crate::disk_mgr::{
    self, DiskEntry, DiskScanSnapshot, DiskSortBy, DiskViewMode, DiskVolumeSummary,
};
use crate::fuzzy;
use crate::hotkeys::{self, HotkeyAction};
use crate::i18n::HubMsg;
use crate::ipc::{
    self, IpcActivity, IpcClipboardSummary, IpcPermissions, IpcProviderSummary, IpcServerHandle,
    IpcShotSummary, LiveIpcState,
};
use crate::jobs::{self, JobDef, JobKind, JobRunOutput, JobRuntimeStatus, McpTransport};
use crate::mcp_settings_window::{McpSettingsCallbacks, McpSettingsWindowController, SettingsTab};
use crate::process_mgr::{
    self, PrevSampleState, SystemSummary, TaskEntry, TaskSnapshot, TaskSortBy, TaskViewMode,
};
use crate::provider::{
    self, ActivityAction, ActivityItem, ActivityStatus, LoadedProviders, ProviderSummary,
};
use crate::recording::{self, RecordingEditorController, VideoMeta};
use crate::screenshot::{self, CaptureKind, ScreenshotEditorController, ScreenshotStore, ShotItem};
use crate::scroll_capture;
use crate::script_manager::{JobDetailTab, ScriptManagerController};
use crate::search::{
    self, ContextSubTab, FilterCategory, ItemPayload, JobSubFilter, SearchContext, SearchResult,
    SystemSubTab, TopDomain,
};
use crate::search_engine::{HybridSearchIndex, ScoringPreset, SearchDoc, SearchQueryOptions};
use crate::settings::{self, DynamicSettingItem};
use crate::window_mgr::{self, AppWindowEntry, SnapAction};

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
struct SendWeakObj(Weak<NSObject>);
unsafe impl Send for SendWeakObj {}
unsafe impl Sync for SendWeakObj {}

enum MainDelivery {
    Hotkey(HotkeyAction),
    DynamicContext {
        tabs: Vec<BrowserTab>,
        windows: Vec<AppWindowEntry>,
    },
    ExternalProvidersReloaded(LoadedProviders),
    IpcRefreshRequested,
    IpcFocusActivity {
        id: String,
        reply_tx: std::sync::mpsc::SyncSender<Result<String, String>>,
    },
    DynamicSettingsLoaded(Vec<DynamicSettingItem>),
    TasksLoaded(TaskSnapshot),
    DiskBrowseLoaded {
        seq: u64,
        snap: DiskScanSnapshot,
        is_final: bool,
    },
    DiskSearchLoaded {
        seq: u64,
        query: String,
        entries: Vec<DiskEntry>,
    },
    JobOneShotFinished {
        title: String,
        out: JobRunOutput,
    },
    JobStatusesUpdated(HashMap<String, JobRuntimeStatus>),
    JobActionFinished {
        toast: String,
        statuses: HashMap<String, JobRuntimeStatus>,
    },
    ScreenshotCaptured {
        kind: CaptureKind,
        source_app: String,
        bytes: Option<Vec<u8>>,
    },
    ScrollCaptured {
        source_app: String,
        bytes: Option<Vec<u8>>,
    },
    ShotOcrFinished {
        result: Result<String, String>,
    },
    InboxCaptureArrived(InboxMedia),
    SemanticBoosts {
        query: String,
        boosts: HashMap<String, i32>,
    },
}

struct MainEnvelope {
    controller: SendWeakObj,
    payload: MainDelivery,
}

extern "C" fn deliver_on_main(ctx: *mut c_void) {
    if ctx.is_null() {
        return;
    }
    let env = unsafe { Box::from_raw(ctx as *mut MainEnvelope) };
    let Some(obj) = env.controller.0.load() else {
        return;
    };
    let ctrl: &FeatherHubController =
        unsafe { &*(Retained::as_ptr(&obj) as *const FeatherHubController) };
    ctrl.handle_main_delivery(env.payload);
}

fn dispatch_to_main(weak_ctrl: SendWeakObj, payload: MainDelivery) {
    let ctx = Box::into_raw(Box::new(MainEnvelope {
        controller: weak_ctrl,
        payload,
    })) as *mut c_void;
    unsafe {
        dispatch_async_f(
            &_dispatch_main_q as *const c_void,
            ctx,
            deliver_on_main,
        );
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PanelMode {
    Launcher,
    Clipboard,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DrawerTab {
    Clipboard,
    Shots,
}

enum PendingConfirmAction {
    ForceKill(TaskEntry),
    ClearClipboard,
    ClearShots {
        reclaim_bytes: u64,
    },
    TrashDiskItem(DiskEntry),
}

const LAUNCHER_W: f64 = 680.0;
const LAUNCHER_H: f64 = 474.0;
const CLIPBOARD_W: f64 = 456.0;
const CLIPBOARD_H: f64 = 548.0;
const KILL_MODAL_CARD_W: f64 = 360.0;
const KILL_MODAL_CARD_H: f64 = 176.0;

// === Custom Flipped Document View for Top-Down Scroll Lists ===
pub struct FlippedViewIvars {}

define_class!(
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[ivars = FlippedViewIvars]
    pub struct FlippedDocView;

    unsafe impl NSObjectProtocol for FlippedViewIvars {}
    impl FlippedDocView {
        #[unsafe(method(isFlipped))]
        fn is_flipped(&self) -> bool {
            true
        }
    }
);

impl FlippedDocView {
    fn new(mtm: MainThreadMarker, frame: CGRect) -> Retained<Self> {
        let this = mtm.alloc::<Self>().set_ivars(FlippedViewIvars {});
        unsafe { msg_send![super(this), initWithFrame: frame] }
    }
}

// === Custom Keyable Borderless NSPanel (required so Borderless panels accept keyboard input!) ===
pub struct CastPanelIvars {}

define_class!(
    #[unsafe(super(NSPanel))]
    #[thread_kind = MainThreadOnly]
    #[ivars = CastPanelIvars]
    pub struct CastPanel;

    unsafe impl NSObjectProtocol for CastPanel {}

    impl CastPanel {
        #[unsafe(method(canBecomeKeyWindow))]
        fn can_become_key_window(&self) -> bool {
            true
        }

        #[unsafe(method(canBecomeMainWindow))]
        fn can_become_main_window(&self) -> bool {
            true
        }
    }
);

impl CastPanel {
    fn new(mtm: MainThreadMarker, rect: CGRect) -> Retained<Self> {
        let this = mtm.alloc::<Self>().set_ivars(CastPanelIvars {});
        let mask = NSWindowStyleMask::Borderless | NSWindowStyleMask::NonactivatingPanel;
        let panel: Retained<Self> = unsafe {
            msg_send![
                super(this),
                initWithContentRect: rect,
                styleMask: mask,
                backing: NSBackingStoreType::Buffered,
                defer: false
            ]
        };
        panel.setLevel(26);
        panel.setOpaque(false);
        panel.setBackgroundColor(Some(&NSColor::clearColor()));
        panel.setHasShadow(true);
        panel.setHidesOnDeactivate(false);
        panel.setMovableByWindowBackground(false);
        panel.setCollectionBehavior(
            NSWindowCollectionBehavior::CanJoinAllSpaces
                | NSWindowCollectionBehavior::Transient
                | NSWindowCollectionBehavior::FullScreenAuxiliary,
        );
        panel
    }
}

// === Obsidian Dark-Glass Rounded Backdrop View ===
pub struct BackdropIvars {}

define_class!(
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[ivars = BackdropIvars]
    pub struct ObsidianBackdropView;

    unsafe impl NSObjectProtocol for ObsidianBackdropView {}

    impl ObsidianBackdropView {
        #[unsafe(method(drawRect:))]
        fn draw_rect(&self, _dirty: CGRect) {
            let b = self.bounds();
            let rect = CGRect::new(
                CGPoint::new(0.5, 0.5),
                CGSize::new(b.size.width - 1.0, b.size.height - 1.0),
            );
            let path = NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(rect, 18.0, 18.0);
            NSColor::colorWithSRGBRed_green_blue_alpha(0.06, 0.07, 0.095, 0.88).setFill();
            path.fill();
            NSColor::colorWithSRGBRed_green_blue_alpha(0.75, 0.92, 0.95, 0.16).setStroke();
            path.setLineWidth(0.9);
            path.stroke();
        }
    }
);

impl ObsidianBackdropView {
    fn new(mtm: MainThreadMarker, frame: CGRect) -> Retained<Self> {
        let this = mtm.alloc::<Self>().set_ivars(BackdropIvars {});
        let v: Retained<Self> = unsafe { msg_send![super(this), initWithFrame: frame] };
        v.setWantsLayer(true);
        if let Some(l) = v.layer() {
            l.setCornerRadius(18.0);
            l.setMasksToBounds(true);
        }
        v
    }
}

// === Sleek Hover Pill / Icon Button (supports optional horizontal drag-to-reorder for Launcher tabs) ===
pub struct PillBtnIvars {
    hovered: Cell<bool>,
    selected: Cell<bool>,
    danger: Cell<bool>,
    solid_danger: Cell<bool>,
    neutral_fill: Cell<bool>,
    tag_str: RefCell<String>,
    reorderable: Cell<bool>,
    drag_active: Cell<bool>,
    drag_start_win_x: Cell<f64>,
    drag_orig_x: Cell<f64>,
    drag_min_x: Cell<f64>,
    drag_max_x: Cell<f64>,
    drag_target: RefCell<Option<Weak<NSObject>>>,
    drag_move_sel: Cell<Option<Sel>>,
    drag_end_sel: Cell<Option<Sel>>,
}

define_class!(
    #[unsafe(super(NSButton))]
    #[thread_kind = MainThreadOnly]
    #[ivars = PillBtnIvars]
    pub struct CastPillButton;

    unsafe impl NSObjectProtocol for CastPillButton {}

    impl CastPillButton {
        #[unsafe(method(acceptsFirstMouse:))]
        fn accepts_first_mouse(&self, _event: Option<&NSEvent>) -> bool {
            true
        }

        #[unsafe(method(mouseEntered:))]
        fn mouse_entered(&self, _event: &NSEvent) {
            self.ivars().hovered.set(true);
            self.refresh_bg();
        }

        #[unsafe(method(mouseExited:))]
        fn mouse_exited(&self, _event: &NSEvent) {
            self.ivars().hovered.set(false);
            self.refresh_bg();
        }

        #[unsafe(method(mouseDown:))]
        fn mouse_down(&self, event: &NSEvent) {
            if !self.ivars().reorderable.get() {
                unsafe {
                    let _: () = msg_send![super(self), mouseDown: event];
                }
                return;
            }
            let loc = event.locationInWindow();
            let f = self.frame();
            self.ivars().drag_start_win_x.set(loc.x);
            self.ivars().drag_orig_x.set(f.origin.x);
            self.ivars().drag_active.set(false);
        }

        #[unsafe(method(mouseDragged:))]
        fn mouse_dragged(&self, event: &NSEvent) {
            if !self.ivars().reorderable.get() {
                unsafe {
                    let _: () = msg_send![super(self), mouseDragged: event];
                }
                return;
            }
            let dx = event.locationInWindow().x - self.ivars().drag_start_win_x.get();
            if !self.ivars().drag_active.get() {
                if dx.abs() < 6.0 {
                    return;
                }
                self.ivars().drag_active.set(true);
                // Bring dragged tab pill above neighbors without mutating subview hierarchy
                if let Some(l) = self.layer() {
                    l.setZPosition(10.0);
                }
            }
            let mut f = self.frame();
            let min_x = self.ivars().drag_min_x.get();
            let max_x = self.ivars().drag_max_x.get().max(min_x);
            f.origin.x = (self.ivars().drag_orig_x.get() + dx).clamp(min_x, max_x);
            self.setFrame(f);
            self.refresh_bg();

            let target = self
                .ivars()
                .drag_target
                .borrow()
                .as_ref()
                .and_then(|w| w.load());
            if let (Some(t), Some(sel_act)) = (target, self.ivars().drag_move_sel.get()) {
                unsafe {
                    let _: () = msg_send![&*t, performSelector: sel_act, withObject: self];
                }
            }
        }

        #[unsafe(method(mouseUp:))]
        fn mouse_up(&self, event: &NSEvent) {
            if !self.ivars().reorderable.get() {
                unsafe {
                    let _: () = msg_send![super(self), mouseUp: event];
                }
                return;
            }
            if self.ivars().drag_active.replace(false) {
                if let Some(l) = self.layer() {
                    l.setZPosition(0.0);
                }
                self.refresh_bg();
                let target = self
                    .ivars()
                    .drag_target
                    .borrow()
                    .as_ref()
                    .and_then(|w| w.load());
                if let (Some(t), Some(sel_act)) = (target, self.ivars().drag_end_sel.get()) {
                    unsafe {
                        let _: () = msg_send![&*t, performSelector: sel_act, withObject: self];
                    }
                }
            } else {
                // Short click -> fire normal target/action to select tab!
                unsafe {
                    if let (Some(t), Some(act)) = (self.target(), self.action()) {
                        let _: () = msg_send![&*t, performSelector: act, withObject: self];
                    }
                }
            }
        }
    }
);

impl CastPillButton {
    fn new(mtm: MainThreadMarker, frame: CGRect, radius: f64) -> Retained<Self> {
        let this = mtm.alloc::<Self>().set_ivars(PillBtnIvars {
            hovered: Cell::new(false),
            selected: Cell::new(false),
            danger: Cell::new(false),
            solid_danger: Cell::new(false),
            neutral_fill: Cell::new(false),
            tag_str: RefCell::new(String::new()),
            reorderable: Cell::new(false),
            drag_active: Cell::new(false),
            drag_start_win_x: Cell::new(0.0),
            drag_orig_x: Cell::new(0.0),
            drag_min_x: Cell::new(40.0),
            drag_max_x: Cell::new(560.0),
            drag_target: RefCell::new(None),
            drag_move_sel: Cell::new(None),
            drag_end_sel: Cell::new(None),
        });
        let btn: Retained<Self> = unsafe { msg_send![super(this), initWithFrame: frame] };
        btn.setBordered(false);
        btn.setWantsLayer(true);
        btn.setImageScaling(NSImageScaling::ScaleProportionallyDown);
        if let Some(l) = btn.layer() {
            l.setCornerRadius(radius);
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
        btn
    }

    fn enable_horizontal_reorder(
        &self,
        min_x: f64,
        max_x: f64,
        target: &NSObject,
        move_sel: Sel,
        end_sel: Sel,
    ) {
        self.ivars().reorderable.set(true);
        self.ivars().drag_min_x.set(min_x);
        self.ivars().drag_max_x.set(max_x);
        *self.ivars().drag_target.borrow_mut() = Some(Weak::new(target));
        self.ivars().drag_move_sel.set(Some(move_sel));
        self.ivars().drag_end_sel.set(Some(end_sel));
    }

    fn is_dragging(&self) -> bool {
        self.ivars().drag_active.get()
    }

    fn set_selected(&self, sel: bool) {
        self.ivars().selected.set(sel);
        self.refresh_bg();
    }

    fn set_danger(&self, danger: bool) {
        self.ivars().danger.set(danger);
        self.refresh_bg();
    }

    fn set_solid_danger(&self, solid: bool) {
        self.ivars().solid_danger.set(solid);
        self.refresh_bg();
    }

    fn set_neutral_fill(&self, fill: bool) {
        self.ivars().neutral_fill.set(fill);
        self.refresh_bg();
    }

    fn reset_hover(&self) {
        self.ivars().hovered.set(false);
        self.refresh_bg();
    }

    fn set_tag_str(&self, s: &str) {
        *self.ivars().tag_str.borrow_mut() = s.to_string();
    }

    fn tag_str(&self) -> String {
        self.ivars().tag_str.borrow().clone()
    }

    fn refresh_bg(&self) {
        if let Some(l) = self.layer() {
            CATransaction::begin();
            CATransaction::setDisableActions(true);
            if self.ivars().solid_danger.get() {
                let (r, g, b, alpha) = if self.ivars().hovered.get() {
                    (0.98, 0.30, 0.32, 0.96)
                } else {
                    (0.90, 0.24, 0.27, 0.84)
                };
                let bg = NSColor::colorWithSRGBRed_green_blue_alpha(r, g, b, alpha).CGColor();
                l.setBackgroundColor(Some(&bg));
            } else if self.ivars().danger.get() {
                let alpha = if self.ivars().hovered.get() { 0.36 } else { 0.14 };
                let bg = NSColor::colorWithSRGBRed_green_blue_alpha(0.95, 0.28, 0.30, alpha).CGColor();
                l.setBackgroundColor(Some(&bg));
            } else if self.ivars().drag_active.get() {
                let bg = NSColor::colorWithSRGBRed_green_blue_alpha(0.32, 0.86, 0.94, 0.36).CGColor();
                l.setBackgroundColor(Some(&bg));
            } else if self.ivars().selected.get() {
                let bg = NSColor::colorWithSRGBRed_green_blue_alpha(0.24, 0.80, 0.86, 0.24).CGColor();
                l.setBackgroundColor(Some(&bg));
            } else if self.ivars().neutral_fill.get() {
                let alpha = if self.ivars().hovered.get() { 0.17 } else { 0.09 };
                let bg = NSColor::colorWithCalibratedWhite_alpha(1.0, alpha).CGColor();
                l.setBackgroundColor(Some(&bg));
            } else if self.ivars().hovered.get() {
                let bg = NSColor::colorWithCalibratedWhite_alpha(1.0, 0.11).CGColor();
                l.setBackgroundColor(Some(&bg));
            } else {
                l.setBackgroundColor(None);
            }
            CATransaction::commit();
        }
    }
}

// === Dimmed Scrim Overlay for Force-Kill Confirmation Modal ===
pub struct KillScrimIvars {
    card_rect: Cell<CGRect>,
    target: RefCell<Option<Weak<NSObject>>>,
    cancel_action: Cell<Option<Sel>>,
}

define_class!(
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[ivars = KillScrimIvars]
    pub struct KillConfirmScrimView;

    unsafe impl NSObjectProtocol for KillConfirmScrimView {}

    impl KillConfirmScrimView {
        #[unsafe(method(acceptsFirstMouse:))]
        fn accepts_first_mouse(&self, _event: Option<&NSEvent>) -> bool {
            true
        }

        #[unsafe(method(mouseDown:))]
        fn mouse_down(&self, event: &NSEvent) {
            let pt = self.convertPoint_fromView(event.locationInWindow(), None);
            let cr = self.ivars().card_rect.get();
            let inside_card = pt.x >= cr.origin.x
                && pt.x <= cr.origin.x + cr.size.width
                && pt.y >= cr.origin.y
                && pt.y <= cr.origin.y + cr.size.height;
            if !inside_card {
                let target = self
                    .ivars()
                    .target
                    .borrow()
                    .as_ref()
                    .and_then(|w| w.load());
                if let (Some(target), Some(action)) = (target, self.ivars().cancel_action.get()) {
                    unsafe {
                        let _: () = msg_send![&*target, performSelector: action, withObject: self];
                    }
                }
            }
        }

        #[unsafe(method(rightMouseDown:))]
        fn right_mouse_down(&self, _event: &NSEvent) {}

        #[unsafe(method(scrollWheel:))]
        fn scroll_wheel(&self, _event: &NSEvent) {}
    }
);

impl KillConfirmScrimView {
    fn new(
        mtm: MainThreadMarker,
        frame: CGRect,
        card_rect: CGRect,
        target: &NSObject,
        cancel_action: Sel,
    ) -> Retained<Self> {
        let this = mtm.alloc::<Self>().set_ivars(KillScrimIvars {
            card_rect: Cell::new(card_rect),
            target: RefCell::new(Some(Weak::new(target))),
            cancel_action: Cell::new(Some(cancel_action)),
        });
        let view: Retained<Self> = unsafe { msg_send![super(this), initWithFrame: frame] };
        view.setWantsLayer(true);
        if let Some(l) = view.layer() {
            let scrim_bg = NSColor::colorWithSRGBRed_green_blue_alpha(0.0, 0.0, 0.0, 0.62).CGColor();
            l.setBackgroundColor(Some(&scrim_bg));
        }
        view
    }

    fn set_card_rect(&self, rect: CGRect) {
        self.ivars().card_rect.set(rect);
    }
}

// === Clickable Result Row / Clipboard Card View ===
pub struct RowViewIvars {
    row_index: Cell<usize>,
    selected: Cell<bool>,
    hovered: Cell<bool>,
    is_card: Cell<bool>,
    target: RefCell<Option<Weak<NSObject>>>,
    action: Cell<Option<Sel>>,
}

define_class!(
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[ivars = RowViewIvars]
    pub struct CastRowView;

    unsafe impl NSObjectProtocol for CastRowView {}

    impl CastRowView {
        #[unsafe(method(isFlipped))]
        fn is_flipped(&self) -> bool {
            true
        }

        #[unsafe(method(acceptsFirstMouse:))]
        fn accepts_first_mouse(&self, _event: Option<&NSEvent>) -> bool {
            true
        }

        /// Route clicks ANYWHERE on a row/card (text, icon, thumbnail, badge) directly to
        /// `CastRowView` instead of letting non-editable `NSTextField` (`NSControl`) swallow them,
        /// while preserving clicks on interactive `CastPillButton`s (Pin / Delete).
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
            for sub in self.subviews().iter() {
                let is_btn: bool = unsafe {
                    msg_send![&*sub, isKindOfClass: <CastPillButton as objc2::ClassType>::class()]
                };
                if is_btn {
                    let f = sub.frame();
                    if local.x >= f.origin.x
                        && local.x <= f.origin.x + f.size.width
                        && local.y >= f.origin.y
                        && local.y <= f.origin.y + f.size.height
                    {
                        return Retained::as_ptr(&sub) as *mut NSView;
                    }
                }
            }
            (self as *const Self as *const NSView) as *mut NSView
        }

        #[unsafe(method(mouseEntered:))]
        fn mouse_entered(&self, _event: &NSEvent) {
            self.ivars().hovered.set(true);
            self.setNeedsDisplay(true);
        }

        #[unsafe(method(mouseExited:))]
        fn mouse_exited(&self, _event: &NSEvent) {
            self.ivars().hovered.set(false);
            self.setNeedsDisplay(true);
        }

        #[unsafe(method(mouseDown:))]
        fn mouse_down(&self, _event: &NSEvent) {
            let target = self
                .ivars()
                .target
                .borrow()
                .as_ref()
                .and_then(|w| w.load());
            if let (Some(target), Some(action)) = (target, self.ivars().action.get()) {
                unsafe {
                    let _: () = msg_send![&*target, performSelector: action, withObject: self];
                }
            }
        }

        #[unsafe(method(drawRect:))]
        fn draw_rect(&self, _dirty: CGRect) {
            let b = self.bounds();
            let sel = self.ivars().selected.get();
            let hov = self.ivars().hovered.get();
            let is_card = self.ivars().is_card.get();
            let radius = if is_card { 12.0 } else { 10.0 };
            let rect = CGRect::new(
                CGPoint::new(0.5, 0.5),
                CGSize::new(b.size.width - 1.0, b.size.height - 1.0),
            );
            let path = NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(rect, radius, radius);

            if sel {
                NSColor::colorWithSRGBRed_green_blue_alpha(0.24, 0.78, 0.86, if is_card { 0.16 } else { 0.18 })
                    .setFill();
                path.fill();
                NSColor::colorWithSRGBRed_green_blue_alpha(0.36, 0.88, 0.92, 0.42).setStroke();
                path.setLineWidth(0.95);
                path.stroke();

                // Sleek luminous left accent indicator bar
                let bar = NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(
                    CGRect::new(CGPoint::new(3.5, 8.0), CGSize::new(3.0, b.size.height - 16.0)),
                    1.5,
                    1.5,
                );
                NSColor::colorWithSRGBRed_green_blue_alpha(0.36, 0.90, 0.92, 0.95).setFill();
                bar.fill();
            } else if is_card {
                NSColor::colorWithCalibratedWhite_alpha(1.0, if hov { 0.09 } else { 0.055 }).setFill();
                path.fill();
                NSColor::colorWithCalibratedWhite_alpha(1.0, if hov { 0.17 } else { 0.09 }).setStroke();
                path.setLineWidth(0.75);
                path.stroke();
            } else if hov {
                NSColor::colorWithCalibratedWhite_alpha(1.0, 0.075).setFill();
                path.fill();
            }
        }
    }
);

impl CastRowView {
    fn new(
        mtm: MainThreadMarker,
        frame: CGRect,
        row_index: usize,
        selected: bool,
        is_card: bool,
        target: &NSObject,
        action: Sel,
    ) -> Retained<Self> {
        let this = mtm.alloc::<Self>().set_ivars(RowViewIvars {
            row_index: Cell::new(row_index),
            selected: Cell::new(selected),
            hovered: Cell::new(false),
            is_card: Cell::new(is_card),
            target: RefCell::new(Some(Weak::new(target))),
            action: Cell::new(Some(action)),
        });
        let view: Retained<Self> = unsafe { msg_send![super(this), initWithFrame: frame] };
        let opts = NSTrackingAreaOptions::MouseEnteredAndExited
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

    fn row_index(&self) -> usize {
        self.ivars().row_index.get()
    }

    fn set_selected(&self, sel: bool) {
        self.ivars().selected.set(sel);
        self.setNeedsDisplay(true);
    }
}

pub struct ControllerIvars {
    panel: Retained<CastPanel>,
    status_item: Retained<NSStatusItem>,

    // Shared chrome views
    vfx_view: RefCell<Option<Retained<NSVisualEffectView>>>,
    backdrop: RefCell<Option<Retained<ObsidianBackdropView>>>,
    search_icon: RefCell<Option<Retained<NSImageView>>>,
    search_field: RefCell<Option<Retained<NSTextField>>>,
    header_action_btn: RefCell<Option<Retained<CastPillButton>>>,
    header_settings_btn: RefCell<Option<Retained<CastPillButton>>>,
    header_divider: RefCell<Option<Retained<NSView>>>,
    pills_container: RefCell<Option<Retained<NSView>>>,
    pill_buttons: RefCell<Vec<(TopDomain, Retained<CastPillButton>)>>,
    top_domain_order: RefCell<Vec<TopDomain>>,
    // Standalone Drawer strip (`Clipboard` | `Shots` + auto-delete retention pill, PanelMode::Clipboard only)
    drawer_tabs_container: RefCell<Option<Retained<NSView>>>,
    drawer_cb_btn: RefCell<Option<Retained<CastPillButton>>>,
    drawer_shots_btn: RefCell<Option<Retained<CastPillButton>>>,
    drawer_switch_hint_lbl: RefCell<Option<Retained<NSTextField>>>,
    shots_handoff_btn: RefCell<Option<Retained<CastPillButton>>>,
    shots_retention_btn: RefCell<Option<Retained<CastPillButton>>>,
    shots_scroll_btn: RefCell<Option<Retained<CastPillButton>>>,
    shots_capture_btn: RefCell<Option<Retained<CastPillButton>>>,
    // Launcher Services sub-tab strip (`All` | `Server` | `MCP` | `Cron` | `One-shot` + `Manage ↗` + `Clients ↗`)
    jobs_subtab_box: RefCell<Option<Retained<NSView>>>,
    jobs_subtab_buttons: RefCell<Vec<(JobSubFilter, Retained<CastPillButton>)>>,
    jobs_manage_btn: RefCell<Option<Retained<CastPillButton>>>,
    jobs_clients_btn: RefCell<Option<Retained<CastPillButton>>>,
    jobs_subtab_hint_lbl: RefCell<Option<Retained<NSTextField>>>,
    // Launcher Context sub-tab strip (`Activity` | `Clipboard` | `Shots` + right-side hint / Shots controls)
    context_subtab_box: RefCell<Option<Retained<NSView>>>,
    context_subtab_buttons: RefCell<Vec<(ContextSubTab, Retained<CastPillButton>)>>,
    context_subtab_hint_lbl: RefCell<Option<Retained<NSTextField>>>,
    context_shots_handoff_btn: RefCell<Option<Retained<CastPillButton>>>,
    context_shots_retention_btn: RefCell<Option<Retained<CastPillButton>>>,
    context_shots_scroll_btn: RefCell<Option<Retained<CastPillButton>>>,
    context_shots_capture_btn: RefCell<Option<Retained<CastPillButton>>>,
    // Launcher System sub-tab strip (`Procs` | `Disk` | `Apps` | `Window` | `Settings` + `⌃Tab / ⌥Tab`)
    system_subtab_box: RefCell<Option<Retained<NSView>>>,
    system_subtab_buttons: RefCell<Vec<(SystemSubTab, Retained<CastPillButton>)>>,
    system_subtab_hint_lbl: RefCell<Option<Retained<NSTextField>>>,
    // When `⇧⌘V` is invoked while Launcher is already open, picking a clipboard text item pastes directly into the search bar!
    paste_back_to_launcher: Cell<bool>,
    launcher_return_category: Cell<FilterCategory>,
    launcher_return_query: RefCell<String>,
    // Task Manager live resource summary strip (only visible on `Tasks` tab)
    task_strip: RefCell<Option<Retained<NSView>>>,
    task_cpu_lbl: RefCell<Option<Retained<NSTextField>>>,
    task_cpu_bar_fill: RefCell<Option<Retained<NSView>>>,
    task_mem_lbl: RefCell<Option<Retained<NSTextField>>>,
    task_mem_bar_fill: RefCell<Option<Retained<NSView>>>,
    task_view_btn: RefCell<Option<Retained<CastPillButton>>>,
    task_sort_btn: RefCell<Option<Retained<CastPillButton>>>,
    // Disk Explorer summary & control strip (only visible on `Disk` tab)
    disk_strip: RefCell<Option<Retained<NSView>>>,
    disk_up_btn: RefCell<Option<Retained<CastPillButton>>>,
    disk_crumb_box: RefCell<Option<Retained<NSView>>>,
    disk_crumb_rendered_path: RefCell<Option<PathBuf>>,
    disk_overflow_crumbs: RefCell<Vec<disk_mgr::PathCrumb>>,
    disk_menu_paths: RefCell<Vec<PathBuf>>,
    disk_vol_lbl: RefCell<Option<Retained<NSTextField>>>,
    disk_vol_bar_fill: RefCell<Option<Retained<NSView>>>,
    disk_mode_btn: RefCell<Option<Retained<CastPillButton>>>,
    disk_sort_btn: RefCell<Option<Retained<CastPillButton>>>,
    scroll_view: RefCell<Option<Retained<NSScrollView>>>,
    doc_view: RefCell<Option<Retained<FlippedDocView>>>,
    row_views: RefCell<Vec<Retained<CastRowView>>>,

    // Script full-output overlay
    output_container: RefCell<Option<Retained<NSView>>>,
    output_title_lbl: RefCell<Option<Retained<NSTextField>>>,
    output_text_view: RefCell<Option<Retained<NSTextView>>>,
    output_raw_text: RefCell<String>,

    // Destructive confirmation modal overlay (Force Kill / Clear Clipboard / Clear Shots)
    kill_confirm_overlay: RefCell<Option<Retained<KillConfirmScrimView>>>,
    kill_confirm_card: RefCell<Option<Retained<NSView>>>,
    kill_confirm_title_lbl: RefCell<Option<Retained<NSTextField>>>,
    kill_confirm_detail_lbl: RefCell<Option<Retained<NSTextField>>>,
    kill_confirm_sub_lbl: RefCell<Option<Retained<NSTextField>>>,
    kill_confirm_cancel_btn: RefCell<Option<Retained<CastPillButton>>>,
    kill_confirm_proceed_btn: RefCell<Option<Retained<CastPillButton>>>,
    pending_confirm: RefCell<Option<PendingConfirmAction>>,

    // Footer bar
    footer_divider: RefCell<Option<Retained<NSView>>>,
    footer_lbl: RefCell<Option<Retained<NSTextField>>>,
    footer_perm_btn: RefCell<Option<Retained<CastPillButton>>>,
    toast_lbl: RefCell<Option<Retained<NSTextField>>>,

    // Runtime state
    config: RefCell<FeatherHubConfig>,
    frecency: RefCell<FrecencyStore>,
    clipboard: RefCell<ClipboardStore>,
    shots: RefCell<ScreenshotStore>,
    installed_apps: RefCell<Vec<AppEntry>>,
    dynamic_settings: RefCell<Vec<DynamicSettingItem>>,
    jobs_list: RefCell<Vec<JobDef>>,
    job_statuses: RefCell<HashMap<String, JobRuntimeStatus>>,
    has_enabled_cron: Cell<bool>,
    has_standby_mcp: Cell<bool>,
    browser_tabs: RefCell<Vec<BrowserTab>>,
    app_windows: RefCell<Vec<AppWindowEntry>>,
    external_activities: RefCell<Vec<ActivityItem>>,
    external_providers: RefCell<Vec<ProviderSummary>>,
    ipc_state: Arc<RwLock<LiveIpcState>>,
    ipc_server_handle: RefCell<Option<IpcServerHandle>>,
    last_ipc_refresh: Cell<Option<Instant>>,
    semantic_boosts: RefCell<HashMap<String, i32>>,
    semantic_query_seq: Cell<u64>,

    visible: Cell<bool>,
    mode: Cell<PanelMode>,
    drawer_tab: Cell<DrawerTab>,
    category: Cell<FilterCategory>,
    job_sub_filter: Cell<JobSubFilter>,
    context_sub: Cell<ContextSubTab>,
    system_sub: Cell<SystemSubTab>,
    selected_idx: Cell<usize>,
    showing_output: Cell<bool>,
    pending_arg_job: RefCell<Option<JobDef>>,
    script_manager: RefCell<Option<Retained<ScriptManagerController>>>,
    mcp_settings_win: RefCell<Option<Retained<McpSettingsWindowController>>>,
    screenshot_editor: RefCell<Option<Retained<ScreenshotEditorController>>>,
    recording_editor: RefCell<Option<Retained<RecordingEditorController>>>,
    screenshot_in_flight: Cell<bool>,
    prev_frontmost_pid: Cell<i32>,
    last_clipboard_activity: Cell<Option<Instant>>,
    last_shot_activity: Cell<Option<Instant>>,

    launcher_results: RefCell<Vec<SearchResult>>,
    clipboard_filtered: RefCell<Vec<ClipboardItem>>,
    shots_filtered: RefCell<Vec<ShotItem>>,
    task_summary: RefCell<SystemSummary>,
    task_apps_raw: RefCell<Vec<TaskEntry>>,
    task_procs_raw: RefCell<Vec<TaskEntry>>,
    task_filtered: RefCell<Vec<TaskEntry>>,
    task_prev_sample: RefCell<Option<PrevSampleState>>,
    task_sort: Cell<TaskSortBy>,
    task_view_mode: Cell<TaskViewMode>,
    task_fetch_in_flight: Cell<bool>,
    // Disk Explorer state (on-demand only, zero idle CPU)
    disk_root: RefCell<PathBuf>,
    disk_volume: RefCell<DiskVolumeSummary>,
    disk_mode: Cell<DiskViewMode>,
    disk_sort: Cell<DiskSortBy>,
    disk_browse_entries: RefCell<Vec<DiskEntry>>,
    disk_search_entries: RefCell<Vec<DiskEntry>>,
    disk_filtered: RefCell<Vec<DiskEntry>>,
    disk_cache: RefCell<HashMap<PathBuf, (Instant, DiskScanSnapshot)>>,
    disk_scan_cancel: RefCell<Arc<AtomicBool>>,
    disk_scan_seq: Cell<u64>,
    disk_scanning: Cell<bool>,
    disk_scanned_bytes: Cell<u64>,
    disk_scan_ms: Cell<u64>,
    disk_scan_truncated: Cell<bool>,
    disk_search_seq: Cell<u64>,
    disk_search_in_flight: Cell<bool>,
    icon_cache: RefCell<HashMap<String, Retained<NSImage>>>,

    // Monitors & timers
    clipboard_timer: RefCell<Option<Retained<NSTimer>>>,
    task_timer: RefCell<Option<Retained<NSTimer>>>,
    cron_timer: RefCell<Option<Retained<NSTimer>>>,
    local_key_monitor: RefCell<Option<Retained<AnyObject>>>,
    global_click_monitor: RefCell<Option<Retained<AnyObject>>>,
    toast_timer: RefCell<Option<Retained<NSTimer>>>,
    last_search_edit_at: Cell<Option<Instant>>,
}

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = ControllerIvars]
    pub struct FeatherHubController;

    unsafe impl NSObjectProtocol for FeatherHubController {}

    impl FeatherHubController {
        #[unsafe(method(onClipboardPollTimer:))]
        fn on_clipboard_poll_timer(&self, _timer: Option<&NSTimer>) {
            let mtm = MainThreadMarker::from(self);
            self.poll_pasteboard_and_route(mtm);
        }

        #[unsafe(method(onCronSchedulerTimer:))]
        fn on_cron_scheduler_timer(&self, _timer: Option<&NSTimer>) {
            // Fast path: 0 work when no Cron jobs are enabled
            if !self.ivars().has_enabled_cron.get() {
                return;
            }
            let jobs = self.ivars().jobs_list.borrow().clone();
            let triggered =
                jobs::shared_supervisor().tick_cron_scheduler(&jobs, config::now_unix());
            if !triggered.is_empty() && self.ivars().visible.get() {
                self.refresh_job_statuses_async(false);
            }
        }

        #[unsafe(method(onApplicationWillTerminate:))]
        fn on_application_will_terminate(&self, _note: &NSNotification) {
            crate::mcp_gateway::shared_gateway().shutdown_all();
            let jobs = self.ivars().jobs_list.borrow().clone();
            jobs::shared_supervisor().stop_all_non_keepalive(&jobs);
            if let Some(handle) = self.ivars().ipc_server_handle.borrow_mut().take() {
                handle.stop();
            }
        }

        #[unsafe(method(onSearchTextChanged:))]
        fn on_search_text_changed(&self, _note: &NSNotification) {
            let mtm = MainThreadMarker::from(self);
            if self.ivars().pending_arg_job.borrow().is_some() {
                return;
            }
            if self.ivars().showing_output.get() {
                self.hide_script_output();
            }
            self.ivars().last_search_edit_at.set(Some(Instant::now()));
            self.ivars().selected_idx.set(0);
            self.ivars().semantic_boosts.borrow_mut().clear();
            if self.ivars().mode.get() == PanelMode::Launcher
                && self.ivars().category.get() == FilterCategory::Disk
            {
                let cur_q = self.current_query();
                let t = cur_q.trim();
                if t.starts_with('/') || t.starts_with('~') {
                    self.refresh_disk_list(mtm);
                } else if self.ivars().disk_mode.get() == DiskViewMode::Files {
                    self.trigger_disk_file_search(true);
                } else {
                    self.refresh_results_and_ui(mtm);
                }
                return;
            }
            self.refresh_results_and_ui(mtm);
            self.trigger_async_semantic_search();
        }

        #[unsafe(method(onFilterPillClicked:))]
        fn on_filter_pill_clicked(&self, sender: Option<&CastPillButton>) {
            let mtm = MainThreadMarker::from(self);
            let Some(btn) = sender else { return };
            let tag = btn.tag_str();
            if let Some(domain) = TopDomain::from_label(&tag) {
                self.select_domain(mtm, domain);
            }
        }

        #[unsafe(method(onFilterPillDragMoved:))]
        fn on_filter_pill_drag_moved(&self, sender: Option<&CastPillButton>) {
            let Some(dragged) = sender else { return };
            let tag = dragged.tag_str();
            let drag_mid_x = dragged.frame().origin.x + dragged.frame().size.width * 0.5;
            let mut pills = self.ivars().pill_buttons.borrow_mut();
            let Some(cur_idx) = pills.iter().position(|(d, _)| d.label() == tag) else {
                return;
            };
            if cur_idx == 0 {
                return;
            }
            // Compute where the dragged pill's midpoint lands among reorderable domain slots (1..len)
            let mut target_idx = cur_idx;
            let mut slot_x = 0.0f64;
            for (i, (domain, _)) in pills.iter().enumerate() {
                let w = domain_pill_width(*domain);
                if i >= 1 {
                    let mid = slot_x + w * 0.5;
                    if cur_idx > i && drag_mid_x < mid {
                        target_idx = i;
                        break;
                    } else if cur_idx < i && drag_mid_x > mid {
                        target_idx = i;
                    }
                }
                slot_x += w + DOMAIN_PILL_GAP;
            }
            if target_idx != cur_idx && target_idx >= 1 && target_idx < pills.len() {
                let item = pills.remove(cur_idx);
                pills.insert(target_idx, item);
            }
            // Reposition all non-dragged pills into their new slots immediately
            let mut x = 0.0f64;
            for (domain, btn) in pills.iter() {
                let w = domain_pill_width(*domain);
                if !btn.is_dragging() {
                    btn.setFrame(CGRect::new(CGPoint::new(x, 3.0), CGSize::new(w, 22.0)));
                }
                x += w + DOMAIN_PILL_GAP;
            }
            let next_order: Vec<TopDomain> = pills.iter().map(|(d, _)| *d).collect();
            drop(pills);
            *self.ivars().top_domain_order.borrow_mut() = next_order;
        }

        #[unsafe(method(onFilterPillDragEnded:))]
        fn on_filter_pill_drag_ended(&self, _sender: Option<&CastPillButton>) {
            self.relayout_domain_pills();
            let domains: Vec<TopDomain> = self
                .ivars()
                .pill_buttons
                .borrow()
                .iter()
                .map(|(d, _)| *d)
                .collect();
            *self.ivars().top_domain_order.borrow_mut() = domains.clone();
            let order: Vec<String> = domains.iter().map(|d| d.label().to_string()).collect();
            {
                let mut cfg = self.ivars().config.borrow_mut();
                cfg.tab_order = order;
                cfg.save();
            }
            self.show_toast("✓ Saved domain order");
        }

        #[unsafe(method(onMenuResetTabOrder:))]
        fn on_menu_reset_tab_order(&self, _sender: Option<&NSObject>) {
            {
                let mut cfg = self.ivars().config.borrow_mut();
                cfg.tab_order.clear();
                cfg.save();
            }
            self.apply_domain_order(TopDomain::all_domains());
            self.show_toast("Reset domain order to default");
        }

        #[unsafe(method(onTaskRefreshTimer:))]
        fn on_task_refresh_timer(&self, _timer: Option<&NSTimer>) {
            if self.ivars().visible.get()
                && self.ivars().mode.get() == PanelMode::Launcher
                && self.ivars().category.get() == FilterCategory::Tasks
            {
                self.trigger_task_snapshot();
            } else {
                self.stop_task_timer();
            }
        }

        #[unsafe(method(onTaskViewModeClicked:))]
        fn on_task_view_mode_clicked(&self, _sender: Option<&NSObject>) {
            let mtm = MainThreadMarker::from(self);
            let next = self.ivars().task_view_mode.get().toggle();
            self.ivars().task_view_mode.set(next);
            self.ivars().selected_idx.set(0);
            self.update_task_strip();
            self.refresh_results_and_ui(mtm);
        }

        #[unsafe(method(onTaskSortClicked:))]
        fn on_task_sort_clicked(&self, _sender: Option<&NSObject>) {
            let mtm = MainThreadMarker::from(self);
            let next = self.ivars().task_sort.get().next();
            self.ivars().task_sort.set(next);
            self.ivars().selected_idx.set(0);
            self.update_task_strip();
            self.refresh_results_and_ui(mtm);
        }

        #[unsafe(method(onTaskRefreshNowClicked:))]
        fn on_task_refresh_now_clicked(&self, _sender: Option<&NSObject>) {
            self.trigger_task_snapshot();
            self.show_toast("Refreshed");
        }

        #[unsafe(method(onTaskQuitClicked:))]
        fn on_task_quit_clicked(&self, sender: Option<&CastPillButton>) {
            let mtm = MainThreadMarker::from(self);
            let Some(btn) = sender else { return };
            if let Ok(pid) = btn.tag_str().parse::<i32>() {
                self.perform_task_quit(mtm, pid);
            }
        }

        #[unsafe(method(onTaskKillClicked:))]
        fn on_task_kill_clicked(&self, sender: Option<&CastPillButton>) {
            let Some(btn) = sender else { return };
            if let Ok(pid) = btn.tag_str().parse::<i32>() {
                self.request_task_kill_confirmation(pid);
            }
        }

        #[unsafe(method(onKillConfirmCancel:))]
        fn on_kill_confirm_cancel(&self, _sender: Option<&NSObject>) {
            self.dismiss_kill_confirmation(true);
        }

        #[unsafe(method(onKillConfirmProceed:))]
        fn on_kill_confirm_proceed(&self, _sender: Option<&NSObject>) {
            let mtm = MainThreadMarker::from(self);
            self.execute_confirmed_action(mtm);
        }

        #[unsafe(method(onHeaderActionClicked:))]
        fn on_header_action_clicked(&self, _sender: Option<&NSObject>) {
            let mtm = MainThreadMarker::from(self);
            if self.is_clipboard_view() {
                match self.ivars().drawer_tab.get() {
                    DrawerTab::Clipboard => self.request_clear_clipboard_confirmation(),
                    DrawerTab::Shots => self.request_clear_shots_confirmation(),
                }
            } else {
                self.open_panel(mtm, PanelMode::Clipboard);
            }
        }

        #[unsafe(method(onDrawerTabClipboardClicked:))]
        fn on_drawer_tab_clipboard_clicked(&self, _sender: Option<&NSObject>) {
            let mtm = MainThreadMarker::from(self);
            self.select_drawer_tab(mtm, DrawerTab::Clipboard);
        }

        #[unsafe(method(onDrawerTabShotsClicked:))]
        fn on_drawer_tab_shots_clicked(&self, _sender: Option<&NSObject>) {
            let mtm = MainThreadMarker::from(self);
            self.select_drawer_tab(mtm, DrawerTab::Shots);
        }

        #[unsafe(method(onJobsSubtabClicked:))]
        fn on_jobs_subtab_clicked(&self, sender: Option<&CastPillButton>) {
            let mtm = MainThreadMarker::from(self);
            let Some(btn) = sender else { return };
            let sub = JobSubFilter::from_tag(&btn.tag_str());
            self.select_jobs_sub_filter(mtm, sub);
        }

        #[unsafe(method(onContextSubtabClicked:))]
        fn on_context_subtab_clicked(&self, sender: Option<&CastPillButton>) {
            let mtm = MainThreadMarker::from(self);
            let Some(btn) = sender else { return };
            let sub = ContextSubTab::from_tag(&btn.tag_str());
            self.select_context_sub(mtm, sub);
        }

        #[unsafe(method(onSystemSubtabClicked:))]
        fn on_system_subtab_clicked(&self, sender: Option<&CastPillButton>) {
            let mtm = MainThreadMarker::from(self);
            let Some(btn) = sender else { return };
            let sub = SystemSubTab::from_tag(&btn.tag_str());
            self.select_system_sub(mtm, sub);
        }

        #[unsafe(method(onJobsManageClicked:))]
        fn on_jobs_manage_clicked(&self, _sender: Option<&NSObject>) {
            let mtm = MainThreadMarker::from(self);
            self.open_jobs_manager(mtm, None, Some(JobDetailTab::Config));
        }

        #[unsafe(method(onJobsClientsGatewayClicked:))]
        fn on_jobs_clients_gateway_clicked(&self, _sender: Option<&NSObject>) {
            let mtm = MainThreadMarker::from(self);
            self.open_settings_window(mtm, Some(SettingsTab::Gateway));
        }

        #[unsafe(method(onShotsRetentionClicked:))]
        fn on_shots_retention_clicked(&self, _sender: Option<&NSObject>) {
            let mtm = MainThreadMarker::from(self);
            self.cycle_shots_retention(mtm);
        }

        #[unsafe(method(onShotsCaptureNowClicked:))]
        fn on_shots_capture_now_clicked(&self, _sender: Option<&NSObject>) {
            let mtm = MainThreadMarker::from(self);
            self.start_screenshot_capture(mtm, CaptureKind::Area);
        }

        #[unsafe(method(onShotsScrollCaptureClicked:))]
        fn on_shots_scroll_capture_clicked(&self, _sender: Option<&NSObject>) {
            let mtm = MainThreadMarker::from(self);
            self.start_scroll_capture(mtm);
        }

        #[unsafe(method(onDiskUpClicked:))]
        fn on_disk_up_clicked(&self, _sender: Option<&NSObject>) {
            let mtm = MainThreadMarker::from(self);
            self.navigate_disk_up(mtm);
        }

        #[unsafe(method(onDiskCrumbClicked:))]
        fn on_disk_crumb_clicked(&self, sender: Option<&CastPillButton>) {
            let mtm = MainThreadMarker::from(self);
            let Some(btn) = sender else { return };
            let raw = btn.tag_str();
            if !raw.is_empty() {
                self.navigate_disk_to(mtm, PathBuf::from(raw));
            }
        }

        #[unsafe(method(onDiskPathMenuClicked:))]
        fn on_disk_path_menu_clicked(&self, sender: Option<&CastPillButton>) {
            let mtm = MainThreadMarker::from(self);
            let anchor: Option<&NSView> = sender.map(|b| b as &NSView);
            self.show_disk_places_menu(mtm, anchor);
        }

        #[unsafe(method(onDiskOverflowMenuClicked:))]
        fn on_disk_overflow_menu_clicked(&self, sender: Option<&CastPillButton>) {
            let mtm = MainThreadMarker::from(self);
            let anchor: Option<&NSView> = sender.map(|b| b as &NSView);
            self.show_disk_overflow_menu(mtm, anchor);
        }

        #[unsafe(method(onDiskMenuJump:))]
        fn on_disk_menu_jump(&self, sender: Option<&NSMenuItem>) {
            let mtm = MainThreadMarker::from(self);
            let Some(mi) = sender else { return };
            let tag = mi.tag();
            if tag < 0 {
                return;
            }
            let target = self
                .ivars()
                .disk_menu_paths
                .borrow()
                .get(tag as usize)
                .cloned();
            if let Some(path) = target {
                self.navigate_disk_to(mtm, path);
            }
        }

        #[unsafe(method(onDiskMenuRevealCurrent:))]
        fn on_disk_menu_reveal_current(&self, _sender: Option<&NSObject>) {
            let root = self.ivars().disk_root.borrow().clone();
            match Command::new("/usr/bin/open").arg(&root).status() {
                Ok(st) if st.success() => self.hide_panel(),
                _ => self.show_toast("Failed to open folder in Finder"),
            }
        }

        #[unsafe(method(onDiskMenuCopyCurrentPath:))]
        fn on_disk_menu_copy_current_path(&self, _sender: Option<&NSObject>) {
            let p = self.ivars().disk_root.borrow().to_string_lossy().into_owned();
            self.ivars().clipboard.borrow_mut().copy_plain_text(&p);
            self.show_toast("✓ Copied folder path");
        }

        #[unsafe(method(onDiskMenuChooseFolder:))]
        fn on_disk_menu_choose_folder(&self, _sender: Option<&NSObject>) {
            let mtm = MainThreadMarker::from(self);
            self.choose_disk_folder_dialog(mtm);
        }

        #[unsafe(method(onDiskModeClicked:))]
        fn on_disk_mode_clicked(&self, _sender: Option<&NSObject>) {
            let mtm = MainThreadMarker::from(self);
            self.toggle_disk_view_mode(mtm);
        }

        #[unsafe(method(onDiskSortClicked:))]
        fn on_disk_sort_clicked(&self, _sender: Option<&NSObject>) {
            let mtm = MainThreadMarker::from(self);
            let next = self.ivars().disk_sort.get().next();
            self.ivars().disk_sort.set(next);
            self.ivars().selected_idx.set(0);
            self.update_disk_strip();
            self.refresh_results_and_ui(mtm);
        }

        #[unsafe(method(onDiskRefreshClicked:))]
        fn on_disk_refresh_clicked(&self, _sender: Option<&NSObject>) {
            match self.ivars().disk_mode.get() {
                DiskViewMode::Browse => {
                    let root = self.ivars().disk_root.borrow().clone();
                    self.ivars().disk_cache.borrow_mut().remove(&root);
                    self.trigger_disk_browse_opts(root, true);
                    self.show_toast("Rescanning folder…");
                }
                DiskViewMode::Files => {
                    self.trigger_disk_file_search(false);
                    self.show_toast("Searching files…");
                }
            }
        }

        #[unsafe(method(onDiskRevealClicked:))]
        fn on_disk_reveal_clicked(&self, sender: Option<&CastPillButton>) {
            let Some(btn) = sender else { return };
            if let Ok(idx) = btn.tag_str().parse::<usize>() {
                let path_opt = self.ivars().disk_filtered.borrow().get(idx).map(|e| e.path.clone());
                if let Some(path) = path_opt {
                    match disk_mgr::reveal_in_finder(&path) {
                        Ok(()) => self.hide_panel(),
                        Err(err) => self.show_toast(&err),
                    }
                }
            }
        }

        #[unsafe(method(onDiskTrashClicked:))]
        fn on_disk_trash_clicked(&self, sender: Option<&CastPillButton>) {
            let Some(btn) = sender else { return };
            if let Ok(idx) = btn.tag_str().parse::<usize>() {
                self.request_disk_trash_confirmation(idx);
            }
        }

        #[unsafe(method(onShotEditClicked:))]
        fn on_shot_edit_clicked(&self, sender: Option<&CastPillButton>) {
            let mtm = MainThreadMarker::from(self);
            let Some(btn) = sender else { return };
            self.edit_shot_item(mtm, &btn.tag_str());
        }

        #[unsafe(method(onShotSaveClicked:))]
        fn on_shot_save_clicked(&self, sender: Option<&CastPillButton>) {
            let mtm = MainThreadMarker::from(self);
            let Some(btn) = sender else { return };
            self.save_shot_item(mtm, &btn.tag_str());
        }

        #[unsafe(method(onShotPinClicked:))]
        fn on_shot_pin_clicked(&self, sender: Option<&CastPillButton>) {
            let mtm = MainThreadMarker::from(self);
            let Some(btn) = sender else { return };
            let _ = self.ivars().shots.borrow_mut().toggle_pin(&btn.tag_str());
            self.refresh_results_and_ui(mtm);
        }

        #[unsafe(method(onShotDeleteClicked:))]
        fn on_shot_delete_clicked(&self, sender: Option<&CastPillButton>) {
            let mtm = MainThreadMarker::from(self);
            let Some(btn) = sender else { return };
            if self.ivars().shots.borrow_mut().delete_shot(&btn.tag_str()) {
                self.sync_drawer_tab_highlights();
                self.refresh_results_and_ui(mtm);
                self.show_toast("Deleted screenshot");
            }
        }

        #[unsafe(method(onMenuOpenShots:))]
        fn on_menu_open_shots(&self, _sender: Option<&NSObject>) {
            let mtm = MainThreadMarker::from(self);
            self.open_shots_drawer(mtm);
        }

        #[unsafe(method(onRowClicked:))]
        fn on_row_clicked(&self, sender: Option<&CastRowView>) {
            let mtm = MainThreadMarker::from(self);
            let Some(row) = sender else { return };
            let idx = row.row_index();
            self.ivars().selected_idx.set(idx);
            self.execute_selected(mtm, false);
        }

        #[unsafe(method(onClipboardPinClicked:))]
        fn on_clipboard_pin_clicked(&self, sender: Option<&CastPillButton>) {
            let mtm = MainThreadMarker::from(self);
            let Some(btn) = sender else { return };
            let id = btn.tag_str();
            if self.ivars().clipboard.borrow_mut().toggle_pin(&id) {
                self.refresh_results_and_ui(mtm);
            }
        }

        #[unsafe(method(onClipboardDeleteClicked:))]
        fn on_clipboard_delete_clicked(&self, sender: Option<&CastPillButton>) {
            let mtm = MainThreadMarker::from(self);
            let Some(btn) = sender else { return };
            let id = btn.tag_str();
            if self.ivars().clipboard.borrow_mut().delete_item(&id) {
                self.refresh_results_and_ui(mtm);
            }
        }

        #[unsafe(method(onOutputCopyClicked:))]
        fn on_output_copy_clicked(&self, _sender: Option<&NSObject>) {
            let text = self.ivars().output_raw_text.borrow().clone();
            self.ivars().clipboard.borrow_mut().copy_plain_text(&text);
            self.show_toast("Copied output to clipboard");
        }

        #[unsafe(method(onOutputBackClicked:))]
        fn on_output_back_clicked(&self, _sender: Option<&NSObject>) {
            self.hide_script_output();
            self.focus_search_field();
        }

        #[unsafe(method(onFooterPermissionsClicked:))]
        fn on_footer_permissions_clicked(&self, _sender: Option<&NSObject>) {
            let mtm = MainThreadMarker::from(self);
            self.open_settings_window(mtm, Some(SettingsTab::Permissions));
        }

        #[unsafe(method(onHeaderSettingsClicked:))]
        fn on_header_settings_clicked(&self, _sender: Option<&NSObject>) {
            let mtm = MainThreadMarker::from(self);
            self.open_settings_window(mtm, None);
        }

        #[unsafe(method(onToastCleared:))]
        fn on_toast_cleared(&self, _timer: Option<&NSTimer>) {
            self.ivars().toast_timer.borrow_mut().take();
            if let Some(lbl) = self.ivars().toast_lbl.borrow().as_ref() {
                lbl.setStringValue(&NSString::from_str(""));
                lbl.setHidden(true);
            }
            if let Some(fl) = self.ivars().footer_lbl.borrow().as_ref() {
                fl.setHidden(false);
            }
            if let Some(pb) = self.ivars().footer_perm_btn.borrow().as_ref() {
                pb.setHidden(false);
            }
        }

        // === Status Bar Menu Actions ===
        #[unsafe(method(onMenuOpenLauncher:))]
        fn on_menu_open_launcher(&self, _sender: Option<&NSObject>) {
            let mtm = MainThreadMarker::from(self);
            self.open_panel(mtm, PanelMode::Launcher);
        }

        #[unsafe(method(onMenuOpenClipboard:))]
        fn on_menu_open_clipboard(&self, _sender: Option<&NSObject>) {
            let mtm = MainThreadMarker::from(self);
            self.open_panel(mtm, PanelMode::Clipboard);
        }

        #[unsafe(method(onMenuOpenTasks:))]
        fn on_menu_open_tasks(&self, _sender: Option<&NSObject>) {
            let mtm = MainThreadMarker::from(self);
            self.open_tasks(mtm);
        }

        #[unsafe(method(onMenuOpenDisk:))]
        fn on_menu_open_disk(&self, _sender: Option<&NSObject>) {
            let mtm = MainThreadMarker::from(self);
            self.open_disk_explorer(mtm);
        }

        #[unsafe(method(onMenuCaptureArea:))]
        fn on_menu_capture_area(&self, _sender: Option<&NSObject>) {
            let mtm = MainThreadMarker::from(self);
            self.start_screenshot_capture(mtm, CaptureKind::Area);
        }

        #[unsafe(method(onMenuCaptureScroll:))]
        fn on_menu_capture_scroll(&self, _sender: Option<&NSObject>) {
            let mtm = MainThreadMarker::from(self);
            self.start_scroll_capture(mtm);
        }

        #[unsafe(method(onMenuCaptureFullScreen:))]
        fn on_menu_capture_full_screen(&self, _sender: Option<&NSObject>) {
            let mtm = MainThreadMarker::from(self);
            self.start_screenshot_capture(mtm, CaptureKind::FullScreen);
        }

        #[unsafe(method(onMenuAnnotateClipboard:))]
        fn on_menu_annotate_clipboard(&self, _sender: Option<&NSObject>) {
            let mtm = MainThreadMarker::from(self);
            self.start_screenshot_capture(mtm, CaptureKind::Clipboard);
        }

        #[unsafe(method(onMenuToggleMacOSHandoff:))]
        fn on_menu_toggle_macos_handoff(&self, _sender: Option<&NSObject>) {
            let mtm = MainThreadMarker::from(self);
            self.toggle_macos_capture_handoff(mtm);
        }

        #[unsafe(method(onMenuToggleLauncherHotkey:))]
        fn on_menu_toggle_launcher_hotkey(&self, _sender: Option<&NSObject>) {
            let mtm = MainThreadMarker::from(self);
            {
                let mut cfg = self.ivars().config.borrow_mut();
                cfg.launcher_hotkey = if cfg.launcher_hotkey == "cmd+space" {
                    "option+space".to_string()
                } else {
                    "cmd+space".to_string()
                };
                cfg.save();
                hotkeys::reregister_hotkeys(&cfg);
            }
            self.rebuild_status_menu(mtm);
        }

        #[unsafe(method(onMenuSnapLeft:))]
        fn on_menu_snap_left(&self, _sender: Option<&NSObject>) {
            let mtm = MainThreadMarker::from(self);
            let _ = window_mgr::snap_window(mtm, SnapAction::LeftHalf, None);
        }

        #[unsafe(method(onMenuSnapRight:))]
        fn on_menu_snap_right(&self, _sender: Option<&NSObject>) {
            let mtm = MainThreadMarker::from(self);
            let _ = window_mgr::snap_window(mtm, SnapAction::RightHalf, None);
        }

        #[unsafe(method(onMenuSnapMax:))]
        fn on_menu_snap_max(&self, _sender: Option<&NSObject>) {
            let mtm = MainThreadMarker::from(self);
            let _ = window_mgr::snap_window(mtm, SnapAction::Maximize, None);
        }

        #[unsafe(method(onMenuSnapCenter:))]
        fn on_menu_snap_center(&self, _sender: Option<&NSObject>) {
            let mtm = MainThreadMarker::from(self);
            let _ = window_mgr::snap_window(mtm, SnapAction::Center, None);
        }

        #[unsafe(method(onMenuSnapRestore:))]
        fn on_menu_snap_restore(&self, _sender: Option<&NSObject>) {
            let mtm = MainThreadMarker::from(self);
            let _ = window_mgr::snap_window(mtm, SnapAction::Restore, None);
        }

        #[unsafe(method(onMenuManageScripts:))]
        fn on_menu_manage_scripts(&self, _sender: Option<&NSObject>) {
            let mtm = MainThreadMarker::from(self);
            self.open_jobs_manager(mtm, None, None);
        }

        #[unsafe(method(onMenuOpenSettings:))]
        fn on_menu_open_settings(&self, _sender: Option<&NSObject>) {
            let mtm = MainThreadMarker::from(self);
            self.open_settings_window(mtm, Some(SettingsTab::General));
        }

        #[unsafe(method(onMenuOpenMcpSettings:))]
        fn on_menu_open_mcp_settings(&self, _sender: Option<&NSObject>) {
            let mtm = MainThreadMarker::from(self);
            self.open_settings_window(mtm, Some(SettingsTab::McpAgent));
        }

        #[unsafe(method(onMenuOpenGatewaySettings:))]
        fn on_menu_open_gateway_settings(&self, _sender: Option<&NSObject>) {
            let mtm = MainThreadMarker::from(self);
            self.open_settings_window(mtm, Some(SettingsTab::Gateway));
        }

        #[unsafe(method(onScriptManagerOpenGateway:))]
        fn on_script_manager_open_gateway(&self, _sender: Option<&NSObject>) {
            let mtm = MainThreadMarker::from(self);
            self.open_settings_window(mtm, Some(SettingsTab::Gateway));
        }

        #[unsafe(method(onScriptManagerChanged:))]
        fn on_script_manager_changed(&self, _sender: Option<&NSObject>) {
            let mtm = MainThreadMarker::from(self);
            self.reload_static_indexes();
            if self.ivars().visible.get() {
                self.refresh_results_and_ui(mtm);
                self.refresh_job_statuses_async(true);
            }
            if let Some(win) = self.ivars().mcp_settings_win.borrow().clone() {
                let cfg = self.ivars().config.borrow().clone();
                let serving = self.ivars().ipc_server_handle.borrow().is_some();
                win.refresh_status(&cfg, serving);
            }
        }

        #[unsafe(method(onMenuOpenConfig:))]
        fn on_menu_open_config(&self, _sender: Option<&NSObject>) {
            let _ = Command::new("/usr/bin/open").arg(config::config_path()).status();
        }

        #[unsafe(method(onMenuReloadIndex:))]
        fn on_menu_reload_index(&self, _sender: Option<&NSObject>) {
            let mtm = MainThreadMarker::from(self);
            self.reload_static_indexes();
            self.rebuild_status_menu(mtm);
        }

        #[unsafe(method(onMenuOpenAccessibility:))]
        fn on_menu_open_accessibility(&self, _sender: Option<&NSObject>) {
            self.hide_panel();
            let _ = window_mgr::open_privacy_pane(window_mgr::PrivacyPane::Accessibility);
        }

        #[unsafe(method(onMenuOpenScreenRecording:))]
        fn on_menu_open_screen_recording(&self, _sender: Option<&NSObject>) {
            self.hide_panel();
            if !window_mgr::is_screen_recording_granted() {
                let _ = window_mgr::request_screen_recording();
            }
            let _ = window_mgr::open_privacy_pane(window_mgr::PrivacyPane::ScreenRecording);
        }

        #[unsafe(method(onMenuOpenAutomation:))]
        fn on_menu_open_automation(&self, _sender: Option<&NSObject>) {
            self.hide_panel();
            let _ = window_mgr::open_privacy_pane(window_mgr::PrivacyPane::Automation);
        }

        #[unsafe(method(onMenuCheckForUpdates:))]
        fn on_menu_check_for_updates(&self, _sender: Option<&NSObject>) {
            let mtm = MainThreadMarker::from(self);
            self.hide_panel();
            tachyon_ui::present_update_check_dialog(
                mtm,
                tachyon_core::paths::TachyonApp::Hub,
                env!("CARGO_PKG_VERSION"),
            );
        }

        #[unsafe(method(onMenuQuit:))]
        fn on_menu_quit(&self, _sender: Option<&NSObject>) {
            let mtm = MainThreadMarker::from(self);
            crate::mcp_gateway::shared_gateway().shutdown_all();
            let jobs = self.ivars().jobs_list.borrow().clone();
            jobs::shared_supervisor().stop_all_non_keepalive(&jobs);
            if let Some(handle) = self.ivars().ipc_server_handle.borrow_mut().take() {
                handle.stop();
            }
            NSApplication::sharedApplication(mtm).terminate(None);
        }
    }
);

impl FeatherHubController {
    pub fn new(mtm: MainThreadMarker) -> Retained<Self> {
        let cfg = FeatherHubConfig::load();
        let frecency = FrecencyStore::load();
        let clipboard = ClipboardStore::load(cfg.clipboard_max_items);
        let shots = ScreenshotStore::load(cfg.screenshot_retention_hours, cfg.screenshot_max_items);
        let installed_apps = apps::discover_installed_apps();
        let jobs_list = jobs::load_all_jobs(&cfg);
        let has_enabled_cron = jobs_list
            .iter()
            .any(|j| j.kind == JobKind::Cron && j.cron_enabled);
        let has_standby_mcp = jobs_list
            .iter()
            .any(|j| j.kind == JobKind::Mcp && j.standby);
        let job_statuses = jobs::shared_supervisor().snapshot_statuses(&jobs_list, false);

        let init_rect = CGRect::new(
            CGPoint::new(300.0, 300.0),
            CGSize::new(LAUNCHER_W, LAUNCHER_H),
        );
        let panel = CastPanel::new(mtm, init_rect);

        let status_bar = NSStatusBar::systemStatusBar();
        let status_item = status_bar.statusItemWithLength(-1.0);
        if let Some(btn) = status_item.button(mtm) {
            if let Some(img) = NSImage::imageWithSystemSymbolName_accessibilityDescription(
                &NSString::from_str("command.square.fill"),
                Some(&NSString::from_str("TachyonHub")),
            ) {
                img.setTemplate(true);
                btn.setImage(Some(&img));
            } else {
                btn.setTitle(&NSString::from_str("⌘"));
            }
        }

        let this = mtm.alloc::<Self>().set_ivars(ControllerIvars {
            panel,
            status_item,
            vfx_view: RefCell::new(None),
            backdrop: RefCell::new(None),
            search_icon: RefCell::new(None),
            search_field: RefCell::new(None),
            header_action_btn: RefCell::new(None),
            header_settings_btn: RefCell::new(None),
            header_divider: RefCell::new(None),
            pills_container: RefCell::new(None),
            pill_buttons: RefCell::new(Vec::new()),
            top_domain_order: RefCell::new(TopDomain::resolved_domains(&cfg.tab_order)),
            drawer_tabs_container: RefCell::new(None),
            drawer_cb_btn: RefCell::new(None),
            drawer_shots_btn: RefCell::new(None),
            drawer_switch_hint_lbl: RefCell::new(None),
            shots_handoff_btn: RefCell::new(None),
            shots_retention_btn: RefCell::new(None),
            shots_scroll_btn: RefCell::new(None),
            shots_capture_btn: RefCell::new(None),
            jobs_subtab_box: RefCell::new(None),
            jobs_subtab_buttons: RefCell::new(Vec::new()),
            jobs_manage_btn: RefCell::new(None),
            jobs_clients_btn: RefCell::new(None),
            jobs_subtab_hint_lbl: RefCell::new(None),
            context_subtab_box: RefCell::new(None),
            context_subtab_buttons: RefCell::new(Vec::new()),
            context_subtab_hint_lbl: RefCell::new(None),
            context_shots_handoff_btn: RefCell::new(None),
            context_shots_retention_btn: RefCell::new(None),
            context_shots_scroll_btn: RefCell::new(None),
            context_shots_capture_btn: RefCell::new(None),
            system_subtab_box: RefCell::new(None),
            system_subtab_buttons: RefCell::new(Vec::new()),
            system_subtab_hint_lbl: RefCell::new(None),
            paste_back_to_launcher: Cell::new(false),
            launcher_return_category: Cell::new(FilterCategory::All),
            launcher_return_query: RefCell::new(String::new()),
            task_strip: RefCell::new(None),
            task_cpu_lbl: RefCell::new(None),
            task_cpu_bar_fill: RefCell::new(None),
            task_mem_lbl: RefCell::new(None),
            task_mem_bar_fill: RefCell::new(None),
            task_view_btn: RefCell::new(None),
            task_sort_btn: RefCell::new(None),
            disk_strip: RefCell::new(None),
            disk_up_btn: RefCell::new(None),
            disk_crumb_box: RefCell::new(None),
            disk_crumb_rendered_path: RefCell::new(None),
            disk_overflow_crumbs: RefCell::new(Vec::new()),
            disk_menu_paths: RefCell::new(Vec::new()),
            disk_vol_lbl: RefCell::new(None),
            disk_vol_bar_fill: RefCell::new(None),
            disk_mode_btn: RefCell::new(None),
            disk_sort_btn: RefCell::new(None),
            scroll_view: RefCell::new(None),
            doc_view: RefCell::new(None),
            row_views: RefCell::new(Vec::new()),
            output_container: RefCell::new(None),
            output_title_lbl: RefCell::new(None),
            output_text_view: RefCell::new(None),
            output_raw_text: RefCell::new(String::new()),
            kill_confirm_overlay: RefCell::new(None),
            kill_confirm_card: RefCell::new(None),
            kill_confirm_title_lbl: RefCell::new(None),
            kill_confirm_detail_lbl: RefCell::new(None),
            kill_confirm_sub_lbl: RefCell::new(None),
            kill_confirm_cancel_btn: RefCell::new(None),
            kill_confirm_proceed_btn: RefCell::new(None),
            pending_confirm: RefCell::new(None),
            config: RefCell::new(cfg.clone()),
            frecency: RefCell::new(frecency),
            clipboard: RefCell::new(clipboard),
            shots: RefCell::new(shots),
            installed_apps: RefCell::new(installed_apps),
            dynamic_settings: RefCell::new(Vec::new()),
            jobs_list: RefCell::new(jobs_list),
            job_statuses: RefCell::new(job_statuses),
            has_enabled_cron: Cell::new(has_enabled_cron),
            has_standby_mcp: Cell::new(has_standby_mcp),
            browser_tabs: RefCell::new(Vec::new()),
            app_windows: RefCell::new(Vec::new()),
            external_activities: RefCell::new(Vec::new()),
            external_providers: RefCell::new(Vec::new()),
            ipc_state: Arc::new(RwLock::new(LiveIpcState::default())),
            ipc_server_handle: RefCell::new(None),
            last_ipc_refresh: Cell::new(None),
            semantic_boosts: RefCell::new(HashMap::new()),
            semantic_query_seq: Cell::new(0),
            visible: Cell::new(false),
            mode: Cell::new(PanelMode::Launcher),
            drawer_tab: Cell::new(DrawerTab::Clipboard),
            category: Cell::new(FilterCategory::All),
            job_sub_filter: Cell::new(JobSubFilter::All),
            context_sub: Cell::new(ContextSubTab::Activity),
            system_sub: Cell::new(SystemSubTab::Procs),
            selected_idx: Cell::new(0),
            showing_output: Cell::new(false),
            pending_arg_job: RefCell::new(None),
            script_manager: RefCell::new(None),
            mcp_settings_win: RefCell::new(None),
            screenshot_editor: RefCell::new(None),
            recording_editor: RefCell::new(None),
            screenshot_in_flight: Cell::new(false),
            prev_frontmost_pid: Cell::new(0),
            last_clipboard_activity: Cell::new(None),
            last_shot_activity: Cell::new(None),
            launcher_results: RefCell::new(Vec::new()),
            clipboard_filtered: RefCell::new(Vec::new()),
            shots_filtered: RefCell::new(Vec::new()),
            task_summary: RefCell::new(SystemSummary::default()),
            task_apps_raw: RefCell::new(Vec::new()),
            task_procs_raw: RefCell::new(Vec::new()),
            task_filtered: RefCell::new(Vec::new()),
            task_prev_sample: RefCell::new(None),
            task_sort: Cell::new(TaskSortBy::Memory),
            task_view_mode: Cell::new(TaskViewMode::Apps),
            task_fetch_in_flight: Cell::new(false),
            disk_root: RefCell::new(disk_mgr::default_disk_root()),
            disk_volume: RefCell::new(DiskVolumeSummary::default()),
            disk_mode: Cell::new(DiskViewMode::Browse),
            disk_sort: Cell::new(DiskSortBy::Size),
            disk_browse_entries: RefCell::new(Vec::new()),
            disk_search_entries: RefCell::new(Vec::new()),
            disk_filtered: RefCell::new(Vec::new()),
            disk_cache: RefCell::new(HashMap::new()),
            disk_scan_cancel: RefCell::new(Arc::new(AtomicBool::new(false))),
            disk_scan_seq: Cell::new(0),
            disk_scanning: Cell::new(false),
            disk_scanned_bytes: Cell::new(0),
            disk_scan_ms: Cell::new(0),
            disk_scan_truncated: Cell::new(false),
            disk_search_seq: Cell::new(0),
            disk_search_in_flight: Cell::new(false),
            icon_cache: RefCell::new(HashMap::new()),
            clipboard_timer: RefCell::new(None),
            task_timer: RefCell::new(None),
            cron_timer: RefCell::new(None),
            local_key_monitor: RefCell::new(None),
            global_click_monitor: RefCell::new(None),
            toast_timer: RefCell::new(None),
            last_search_edit_at: Cell::new(None),
            footer_divider: RefCell::new(None),
            footer_lbl: RefCell::new(None),
            footer_perm_btn: RefCell::new(None),
            toast_lbl: RefCell::new(None),
        });
        let controller: Retained<Self> = unsafe { msg_send![super(this), init] };

        controller.build_ui(mtm);
        controller.rebuild_status_menu(mtm);

        // Register zero-CPU Carbon global hotkeys
        let weak_for_hk = SendWeakObj(Weak::new(&controller));
        hotkeys::install_and_register(&cfg, move |action| {
            dispatch_to_main(weak_for_hk.clone(), MainDelivery::Hotkey(action));
        });

        // Ultra-lightweight 0.45s clipboard changeCount() poll (1 integer read = 0.0% CPU!)
        let cb_timer = unsafe {
            NSTimer::scheduledTimerWithTimeInterval_target_selector_userInfo_repeats(
                0.45,
                &controller,
                sel!(onClipboardPollTimer:),
                None,
                true,
            )
        };
        *controller.ivars().clipboard_timer.borrow_mut() = Some(cb_timer);

        // In-app Cron scheduler timer (30s interval; single bool early-return = 0.0% idle CPU when no Cron jobs enabled!)
        let cron_timer = unsafe {
            NSTimer::scheduledTimerWithTimeInterval_target_selector_userInfo_repeats(
                30.0,
                &controller,
                sel!(onCronSchedulerTimer:),
                None,
                true,
            )
        };
        *controller.ivars().cron_timer.borrow_mut() = Some(cron_timer);

        // Ensure non-keepalive managed servers are stopped cleanly on any NSApplication termination
        let nc = NSNotificationCenter::defaultCenter();
        unsafe {
            nc.addObserver_selector_name_object(
                &controller,
                sel!(onApplicationWillTerminate:),
                Some(NSApplicationWillTerminateNotification),
                None,
            );
        }

        // Index all real macOS System Settings sub-item labels asynchronously (~25ms, zero launch lag!)
        let weak_for_sys = SendWeakObj(Weak::new(&controller));
        std::thread::spawn(move || {
            let items = settings::discover_dynamic_system_settings();
            dispatch_to_main(weak_for_sys, MainDelivery::DynamicSettingsLoaded(items));
        });

        // Opt-in macOS native ⌘⇧5 / ⌘⇧4 / ⌘⇧3 handoff: only touch system defaults & start kqueue watcher when opted in!
        if cfg.capture_macos_handoff {
            if !capture_inbox::is_macos_capture_handoff_active() {
                let _ = capture_inbox::apply_macos_capture_handoff(true);
            }
            controller.ensure_inbox_watcher_started();
        }

        // Load initial external push Activity providers & start zero-CPU kqueue watcher
        let loaded_ext = provider::load_external_providers();
        *controller.ivars().external_activities.borrow_mut() = loaded_ext.items;
        *controller.ivars().external_providers.borrow_mut() = loaded_ext.summaries;
        controller.sync_ipc_snapshot();

        let weak_for_prov = SendWeakObj(Weak::new(&controller));
        provider::start_providers_watcher(move || {
            let loaded = provider::load_external_providers();
            dispatch_to_main(
                weak_for_prov.clone(),
                MainDelivery::ExternalProvidersReloaded(loaded),
            );
        });

        // Initial background snapshot of open browser tabs & windows so CLI/MCP sees live state right away
        let init_browsers = browser::running_browsers();
        let weak_for_init_ctx = SendWeakObj(Weak::new(&controller));
        std::thread::spawn(move || {
            let tabs = browser::fetch_open_browser_tabs(&init_browsers);
            let windows = window_mgr::list_running_app_windows();
            dispatch_to_main(weak_for_init_ctx, MainDelivery::DynamicContext { tabs, windows });
        });

        // Local 0600 + getpeereid Unix Domain Socket hub for CLI & MCP (0.0% idle CPU)
        controller.reconcile_ipc_server(cfg.agent_api.enabled);
        controller.rebuild_status_menu(mtm);

        // Warm Standby MCP Gateway servers in background ONLY when opted in (0% CPU & instant startup when unused!)
        if has_standby_mcp {
            let jobs_clone = controller.ivars().jobs_list.borrow().clone();
            std::thread::spawn(move || {
                crate::mcp_gateway::shared_gateway().sync_standby_servers(&jobs_clone);
            });
        }

        // Warm optional local semantic embeddings only if explicitly enabled in config.json
        if cfg.semantic.enabled {
            let corpus = search::collect_semantic_corpus(
                &controller.ivars().installed_apps.borrow(),
                &controller.ivars().jobs_list.borrow(),
            );
            fuzzy::warm_embeddings_background(cfg.semantic.clone(), corpus);
        }

        controller
    }

    fn build_ui(&self, mtm: MainThreadMarker) {
        let bounds = CGRect::new(CGPoint::new(0.0, 0.0), CGSize::new(LAUNCHER_W, LAUNCHER_H));

        let vfx = NSVisualEffectView::initWithFrame(mtm.alloc(), bounds);
        vfx.setMaterial(NSVisualEffectMaterial::HUDWindow);
        vfx.setBlendingMode(NSVisualEffectBlendingMode::BehindWindow);
        vfx.setState(NSVisualEffectState::Active);
        vfx.setWantsLayer(true);
        if let Some(l) = vfx.layer() {
            l.setCornerRadius(18.0);
            l.setMasksToBounds(true);
        }

        let backdrop = ObsidianBackdropView::new(mtm, bounds);
        vfx.addSubview(&backdrop);

        // Search icon
        let s_icon = NSImageView::initWithFrame(
            mtm.alloc(),
            CGRect::new(CGPoint::new(18.0, LAUNCHER_H - 38.0), CGSize::new(20.0, 20.0)),
        );
        if let Some(img) = NSImage::imageWithSystemSymbolName_accessibilityDescription(
            &NSString::from_str("magnifyingglass"),
            None,
        ) {
            img.setTemplate(true);
            s_icon.setImage(Some(&img));
            s_icon.setContentTintColor(Some(&NSColor::colorWithSRGBRed_green_blue_alpha(
                0.42, 0.88, 0.92, 0.92,
            )));
        }
        backdrop.addSubview(&s_icon);
        *self.ivars().search_icon.borrow_mut() = Some(s_icon);

        // Main borderless search input
        let field = NSTextField::initWithFrame(
            mtm.alloc(),
            CGRect::new(
                CGPoint::new(46.0, LAUNCHER_H - 42.0),
                CGSize::new(LAUNCHER_W - 140.0, 28.0),
            ),
        );
        field.setBezeled(false);
        field.setDrawsBackground(false);
        field.setEditable(true);
        field.setSelectable(true);
        field.setFocusRingType(objc2_app_kit::NSFocusRingType::None);
        field.setFont(Some(&NSFont::systemFontOfSize_weight(18.0, 0.15)));
        field.setTextColor(Some(&NSColor::whiteColor()));
        field.setPlaceholderString(Some(&NSString::from_str(
            "Search apps, tabs, settings, windows, jobs…",
        )));
        backdrop.addSubview(&field);

        let nc = NSNotificationCenter::defaultCenter();
        unsafe {
            nc.addObserver_selector_name_object(
                self,
                sel!(onSearchTextChanged:),
                Some(NSControlTextDidChangeNotification),
                Some(&field),
            );
        }
        *self.ivars().search_field.borrow_mut() = Some(field);

        // Right header action pill (`Clipboard` in Launcher mode / `Clear` in Clipboard mode)
        let hdr_btn = CastPillButton::new(
            mtm,
            CGRect::new(
                CGPoint::new(LAUNCHER_W - 88.0, LAUNCHER_H - 40.0),
                CGSize::new(72.0, 24.0),
            ),
            8.0,
        );
        hdr_btn.setTitle(&NSString::from_str("⇧⌘V"));
        hdr_btn.setFont(Some(&NSFont::systemFontOfSize_weight(11.0, 0.2)));
        hdr_btn.setContentTintColor(Some(&NSColor::colorWithCalibratedWhite_alpha(1.0, 0.65)));
        unsafe {
            hdr_btn.setTarget(Some(self));
            hdr_btn.setAction(Some(sel!(onHeaderActionClicked:)));
        }
        backdrop.addSubview(&hdr_btn);
        *self.ivars().header_action_btn.borrow_mut() = Some(hdr_btn);

        let gear_btn = CastPillButton::new(
            mtm,
            CGRect::new(
                CGPoint::new(LAUNCHER_W - 42.0, LAUNCHER_H - 38.0),
                CGSize::new(28.0, 22.0),
            ),
            8.0,
        );
        if let Some(img) = NSImage::imageWithSystemSymbolName_accessibilityDescription(
            &NSString::from_str("gearshape.fill"),
            None,
        ) {
            let sym_cfg = NSImageSymbolConfiguration::configurationWithPointSize_weight(12.5, 0.2);
            let sized = img.imageWithSymbolConfiguration(&sym_cfg).unwrap_or(img);
            sized.setTemplate(true);
            gear_btn.setImage(Some(&sized));
        } else {
            gear_btn.setTitle(&NSString::from_str("⚙"));
        }
        gear_btn.setContentTintColor(Some(&NSColor::colorWithCalibratedWhite_alpha(1.0, 0.68)));
        gear_btn.setToolTip(Some(&NSString::from_str(
            "TachyonHub Settings (⌘,) — General, Language, MCP & Agent, Clipboard, Permissions",
        )));
        unsafe {
            gear_btn.setTarget(Some(self));
            gear_btn.setAction(Some(sel!(onHeaderSettingsClicked:)));
        }
        backdrop.addSubview(&gear_btn);
        *self.ivars().header_settings_btn.borrow_mut() = Some(gear_btn);

        // Hairline header divider
        let h_div = make_divider(
            mtm,
            CGRect::new(CGPoint::new(14.0, LAUNCHER_H - 54.0), CGSize::new(LAUNCHER_W - 28.0, 0.75)),
        );
        backdrop.addSubview(&h_div);
        *self.ivars().header_divider.borrow_mut() = Some(h_div);

        // 4 Top-Domain pills (Launcher mode: All · Services · Context · System; drag left/right to reorder!)
        let pills_box = NSView::initWithFrame(
            mtm.alloc(),
            CGRect::new(CGPoint::new(14.0, LAUNCHER_H - 84.0), CGSize::new(LAUNCHER_W - 28.0, 28.0)),
        );
        pills_box.setWantsLayer(true);
        let initial_domains = self.ivars().top_domain_order.borrow().clone();
        let mut x = 0.0f64;
        let mut pill_list = Vec::new();
        let all_w = domain_pill_width(TopDomain::All);
        let min_drag_x = all_w + DOMAIN_PILL_GAP;
        for &domain in &initial_domains {
            let label = domain.label();
            let w = domain_pill_width(domain);
            let p = CastPillButton::new(
                mtm,
                CGRect::new(CGPoint::new(x, 3.0), CGSize::new(w, 22.0)),
                11.0,
            );
            p.setTitle(&NSString::from_str(label));
            p.set_tag_str(label);
            p.setFont(Some(&NSFont::systemFontOfSize_weight(11.5, 0.24)));
            p.setContentTintColor(Some(&NSColor::colorWithCalibratedWhite_alpha(1.0, 0.78)));
            if domain != TopDomain::All {
                p.setToolTip(Some(&NSString::from_str(
                    "Click to switch domain · Drag left/right to reorder",
                )));
                p.enable_horizontal_reorder(
                    min_drag_x,
                    (LAUNCHER_W - 28.0 - 80.0 - w).max(min_drag_x),
                    self,
                    sel!(onFilterPillDragMoved:),
                    sel!(onFilterPillDragEnded:),
                );
            }
            unsafe {
                p.setTarget(Some(self));
                p.setAction(Some(sel!(onFilterPillClicked:)));
            }
            pills_box.addSubview(&p);
            pill_list.push((domain, p));
            x += w + DOMAIN_PILL_GAP;
        }
        let tab_hint = make_label(
            mtm,
            "Tab / ⇧Tab",
            CGRect::new(
                CGPoint::new(LAUNCHER_W - 28.0 - 76.0, 6.0),
                CGSize::new(76.0, 15.0),
            ),
            NSFont::systemFontOfSize(9.5),
            NSColor::colorWithCalibratedWhite_alpha(1.0, 0.30),
        );
        tab_hint.setAlignment(NSTextAlignment::Right);
        pills_box.addSubview(&tab_hint);
        backdrop.addSubview(&pills_box);
        *self.ivars().pills_container.borrow_mut() = Some(pills_box);
        *self.ivars().pill_buttons.borrow_mut() = pill_list;

        // Unified Drawer header strip: `Clipboard` | `Shots` + ⌘⇧5 + Auto-del + Scroll + `+ Shot`
        let drawer_w = CLIPBOARD_W - 28.0;
        let drawer_box = NSView::initWithFrame(
            mtm.alloc(),
            CGRect::new(CGPoint::new(14.0, CLIPBOARD_H - 84.0), CGSize::new(drawer_w, 28.0)),
        );
        drawer_box.setHidden(true);

        let cb_tab_btn = CastPillButton::new(
            mtm,
            CGRect::new(CGPoint::new(0.0, 3.0), CGSize::new(74.0, 22.0)),
            11.0,
        );
        cb_tab_btn.setTitle(&NSString::from_str("Clipboard"));
        cb_tab_btn.setFont(Some(&NSFont::systemFontOfSize_weight(11.0, 0.25)));
        cb_tab_btn.setContentTintColor(Some(&NSColor::whiteColor()));
        cb_tab_btn.setToolTip(Some(&NSString::from_str(
            "Clipboard History (Tab in Drawer · ⌃Tab / ⌘G anytime)",
        )));
        unsafe {
            cb_tab_btn.setTarget(Some(self));
            cb_tab_btn.setAction(Some(sel!(onDrawerTabClipboardClicked:)));
        }
        drawer_box.addSubview(&cb_tab_btn);

        let shots_tab_btn = CastPillButton::new(
            mtm,
            CGRect::new(CGPoint::new(78.0, 3.0), CGSize::new(62.0, 22.0)),
            11.0,
        );
        shots_tab_btn.setTitle(&NSString::from_str("Shots"));
        shots_tab_btn.setFont(Some(&NSFont::systemFontOfSize_weight(11.0, 0.25)));
        shots_tab_btn.setContentTintColor(Some(&NSColor::colorWithCalibratedWhite_alpha(1.0, 0.65)));
        shots_tab_btn.setToolTip(Some(&NSString::from_str(
            "Temporary Screenshot & Recording Vault (Tab in Drawer · ⌃Tab / ⌘G anytime)",
        )));
        unsafe {
            shots_tab_btn.setTarget(Some(self));
            shots_tab_btn.setAction(Some(sel!(onDrawerTabShotsClicked:)));
        }
        drawer_box.addSubview(&shots_tab_btn);

        let drawer_switch_hint = make_label(
            mtm,
            "⌃Tab / ⌘G",
            CGRect::new(CGPoint::new(150.0, 6.0), CGSize::new(96.0, 15.0)),
            NSFont::systemFontOfSize(9.5),
            NSColor::colorWithCalibratedWhite_alpha(1.0, 0.30),
        );
        drawer_switch_hint.setUsesSingleLineMode(true);
        drawer_box.addSubview(&drawer_switch_hint);

        let handoff_btn = CastPillButton::new(
            mtm,
            CGRect::new(CGPoint::new(drawer_w - 242.0, 3.0), CGSize::new(72.0, 22.0)),
            8.0,
        );
        handoff_btn.setTitle(&NSString::from_str("⌘⇧5 OFF"));
        handoff_btn.setFont(Some(&NSFont::systemFontOfSize_weight(10.0, 0.25)));
        handoff_btn.setToolTip(Some(&NSString::from_str(
            "Opt-in: Intercept macOS ⌘⇧5 / ⌘⇧4 / ⌘⇧3 screenshots & recordings into TachyonHub (off restores Desktop)",
        )));
        unsafe {
            handoff_btn.setTarget(Some(self));
            handoff_btn.setAction(Some(sel!(onMenuToggleMacOSHandoff:)));
        }
        drawer_box.addSubview(&handoff_btn);

        let ret_btn = CastPillButton::new(
            mtm,
            CGRect::new(CGPoint::new(drawer_w - 166.0, 3.0), CGSize::new(78.0, 22.0)),
            8.0,
        );
        ret_btn.setTitle(&NSString::from_str("Auto-del 1d"));
        ret_btn.setFont(Some(&NSFont::systemFontOfSize_weight(10.0, 0.2)));
        ret_btn.setContentTintColor(Some(&NSColor::colorWithSRGBRed_green_blue_alpha(
            0.42, 0.88, 0.94, 0.90,
        )));
        ret_btn.setToolTip(Some(&NSString::from_str("Cycle auto-delete TTL: 6h / 1d / 3d / 7d / 30d (⌘T)")));
        unsafe {
            ret_btn.setTarget(Some(self));
            ret_btn.setAction(Some(sel!(onShotsRetentionClicked:)));
        }
        drawer_box.addSubview(&ret_btn);

        let scroll_cap_btn = CastPillButton::new(
            mtm,
            CGRect::new(CGPoint::new(drawer_w - 84.0, 3.0), CGSize::new(26.0, 22.0)),
            8.0,
        );
        if let Some(img) = NSImage::imageWithSystemSymbolName_accessibilityDescription(
            &NSString::from_str("arrow.up.and.down.square"),
            None,
        ) {
            img.setTemplate(true);
            scroll_cap_btn.setImage(Some(&img));
        } else {
            scroll_cap_btn.setTitle(&NSString::from_str("↕"));
        }
        scroll_cap_btn.setContentTintColor(Some(&NSColor::colorWithSRGBRed_green_blue_alpha(
            0.42, 0.88, 0.94, 0.92,
        )));
        scroll_cap_btn.setToolTip(Some(&NSString::from_str("Scrolling Screenshot Capture (Sticky-Header Aware)")));
        unsafe {
            scroll_cap_btn.setTarget(Some(self));
            scroll_cap_btn.setAction(Some(sel!(onShotsScrollCaptureClicked:)));
        }
        drawer_box.addSubview(&scroll_cap_btn);

        let cap_btn = CastPillButton::new(
            mtm,
            CGRect::new(CGPoint::new(drawer_w - 54.0, 3.0), CGSize::new(54.0, 22.0)),
            8.0,
        );
        cap_btn.setTitle(&NSString::from_str("+ Shot"));
        cap_btn.setFont(Some(&NSFont::systemFontOfSize_weight(10.5, 0.25)));
        cap_btn.setContentTintColor(Some(&NSColor::whiteColor()));
        cap_btn.set_selected(true);
        cap_btn.setToolTip(Some(&NSString::from_str("Capture Area Screenshot (⇧⌘2)")));
        unsafe {
            cap_btn.setTarget(Some(self));
            cap_btn.setAction(Some(sel!(onShotsCaptureNowClicked:)));
        }
        drawer_box.addSubview(&cap_btn);

        backdrop.addSubview(&drawer_box);
        *self.ivars().drawer_tabs_container.borrow_mut() = Some(drawer_box);
        *self.ivars().drawer_cb_btn.borrow_mut() = Some(cb_tab_btn);
        *self.ivars().drawer_shots_btn.borrow_mut() = Some(shots_tab_btn);
        *self.ivars().drawer_switch_hint_lbl.borrow_mut() = Some(drawer_switch_hint);
        *self.ivars().shots_handoff_btn.borrow_mut() = Some(handoff_btn);
        *self.ivars().shots_retention_btn.borrow_mut() = Some(ret_btn);
        *self.ivars().shots_scroll_btn.borrow_mut() = Some(scroll_cap_btn);
        *self.ivars().shots_capture_btn.borrow_mut() = Some(cap_btn);

        // Launcher Jobs sub-tab strip (`All` | `Server` | `MCP` | `Cron` | `One-shot` + `⌃Tab / ⌥Tab` hint)
        let jobs_bar_w = LAUNCHER_W - 28.0;
        let jobs_subtab_box = NSView::initWithFrame(
            mtm.alloc(),
            CGRect::new(
                CGPoint::new(14.0, LAUNCHER_H - 118.0),
                CGSize::new(jobs_bar_w, 28.0),
            ),
        );
        jobs_subtab_box.setHidden(true);
        let mut jobs_subtab_buttons = Vec::new();
        let mut jx = 0.0;
        for &sub in JobSubFilter::all_tabs() {
            let btn = CastPillButton::new(
                mtm,
                CGRect::new(CGPoint::new(jx, 3.0), CGSize::new(64.0, 22.0)),
                11.0,
            );
            btn.setTitle(&NSString::from_str(sub.label()));
            btn.setFont(Some(&NSFont::systemFontOfSize_weight(11.0, 0.25)));
            btn.setContentTintColor(Some(&NSColor::colorWithCalibratedWhite_alpha(1.0, 0.58)));
            btn.set_tag_str(sub.tag());
            btn.setToolTip(Some(&NSString::from_str(
                "Filter Jobs by kind (⌃Tab / ⌥Tab / ⌘⇧[ / ⌘⇧])",
            )));
            unsafe {
                btn.setTarget(Some(self));
                btn.setAction(Some(sel!(onJobsSubtabClicked:)));
            }
            jobs_subtab_box.addSubview(&btn);
            jobs_subtab_buttons.push((sub, btn));
            jx += 69.0;
        }
        let jobs_manage_btn = CastPillButton::new(
            mtm,
            CGRect::new(
                CGPoint::new(jobs_bar_w - 232.0, 3.0),
                CGSize::new(76.0, 22.0),
            ),
            11.0,
        );
        jobs_manage_btn.setTitle(&NSString::from_str("Manage ↗"));
        jobs_manage_btn.setFont(Some(&NSFont::systemFontOfSize_weight(11.0, 0.28)));
        jobs_manage_btn.setContentTintColor(Some(&NSColor::colorWithSRGBRed_green_blue_alpha(
            0.48, 0.92, 0.96, 0.96,
        )));
        jobs_manage_btn.set_neutral_fill(true);
        jobs_manage_btn.setToolTip(Some(&NSString::from_str(
            "Open Jobs & Services Manager (⌘E)",
        )));
        unsafe {
            jobs_manage_btn.setTarget(Some(self));
            jobs_manage_btn.setAction(Some(sel!(onJobsManageClicked:)));
        }
        jobs_subtab_box.addSubview(&jobs_manage_btn);

        let jobs_clients_btn = CastPillButton::new(
            mtm,
            CGRect::new(
                CGPoint::new(jobs_bar_w - 150.0, 3.0),
                CGSize::new(72.0, 22.0),
            ),
            11.0,
        );
        jobs_clients_btn.setTitle(&NSString::from_str("Clients ↗"));
        jobs_clients_btn.setFont(Some(&NSFont::systemFontOfSize_weight(11.0, 0.28)));
        jobs_clients_btn.setContentTintColor(Some(&NSColor::colorWithSRGBRed_green_blue_alpha(
            0.48, 0.92, 0.96, 0.96,
        )));
        jobs_clients_btn.set_neutral_fill(true);
        jobs_clients_btn.setToolTip(Some(&NSString::from_str(
            "Open MCP Gateway · Clients × Services (⌘G)",
        )));
        unsafe {
            jobs_clients_btn.setTarget(Some(self));
            jobs_clients_btn.setAction(Some(sel!(onJobsClientsGatewayClicked:)));
        }
        jobs_subtab_box.addSubview(&jobs_clients_btn);

        let jobs_subtab_hint = make_label(
            mtm,
            "⌃Tab / ⌥Tab",
            CGRect::new(
                CGPoint::new(jobs_bar_w - 70.0, 6.0),
                CGSize::new(70.0, 15.0),
            ),
            NSFont::systemFontOfSize(9.5),
            NSColor::colorWithCalibratedWhite_alpha(1.0, 0.30),
        );
        jobs_subtab_hint.setAlignment(NSTextAlignment::Right);
        jobs_subtab_hint.setUsesSingleLineMode(true);
        jobs_subtab_box.addSubview(&jobs_subtab_hint);
        backdrop.addSubview(&jobs_subtab_box);
        *self.ivars().jobs_subtab_box.borrow_mut() = Some(jobs_subtab_box);
        *self.ivars().jobs_subtab_buttons.borrow_mut() = jobs_subtab_buttons;
        *self.ivars().jobs_manage_btn.borrow_mut() = Some(jobs_manage_btn);
        *self.ivars().jobs_clients_btn.borrow_mut() = Some(jobs_clients_btn);
        *self.ivars().jobs_subtab_hint_lbl.borrow_mut() = Some(jobs_subtab_hint);

        // Launcher Context sub-tab strip (`Activity` | `Clipboard` | `Shots` + right-side hint / Shots actions)
        let ctx_bar_w = LAUNCHER_W - 28.0;
        let ctx_subtab_box = NSView::initWithFrame(
            mtm.alloc(),
            CGRect::new(
                CGPoint::new(14.0, LAUNCHER_H - 118.0),
                CGSize::new(ctx_bar_w, 28.0),
            ),
        );
        ctx_subtab_box.setHidden(true);
        let mut ctx_subtab_buttons = Vec::new();
        let mut cx = 0.0;
        for &sub in ContextSubTab::all_tabs() {
            let w = context_subtab_pill_width(sub.label());
            let btn = CastPillButton::new(
                mtm,
                CGRect::new(CGPoint::new(cx, 3.0), CGSize::new(w, 22.0)),
                11.0,
            );
            btn.setTitle(&NSString::from_str(sub.label()));
            btn.setFont(Some(&NSFont::systemFontOfSize_weight(11.0, 0.25)));
            btn.setContentTintColor(Some(&NSColor::colorWithCalibratedWhite_alpha(1.0, 0.58)));
            btn.set_tag_str(sub.tag());
            btn.setToolTip(Some(&NSString::from_str(
                "Switch Context sub-tab (⌃Tab / ⌥Tab / ⌘⇧[ / ⌘⇧])",
            )));
            unsafe {
                btn.setTarget(Some(self));
                btn.setAction(Some(sel!(onContextSubtabClicked:)));
            }
            ctx_subtab_box.addSubview(&btn);
            ctx_subtab_buttons.push((sub, btn));
            cx += w + CONTEXT_SUBTAB_GAP;
        }
        let ctx_subtab_hint = make_label(
            mtm,
            "⌃Tab / ⌥Tab",
            CGRect::new(
                CGPoint::new(ctx_bar_w - 76.0, 6.0),
                CGSize::new(76.0, 15.0),
            ),
            NSFont::systemFontOfSize(9.5),
            NSColor::colorWithCalibratedWhite_alpha(1.0, 0.30),
        );
        ctx_subtab_hint.setAlignment(NSTextAlignment::Right);
        ctx_subtab_hint.setUsesSingleLineMode(true);
        ctx_subtab_box.addSubview(&ctx_subtab_hint);

        let ctx_handoff_btn = CastPillButton::new(
            mtm,
            CGRect::new(CGPoint::new(ctx_bar_w - 242.0, 3.0), CGSize::new(72.0, 22.0)),
            8.0,
        );
        ctx_handoff_btn.setTitle(&NSString::from_str("⌘⇧5 OFF"));
        ctx_handoff_btn.setFont(Some(&NSFont::systemFontOfSize_weight(10.0, 0.25)));
        ctx_handoff_btn.setToolTip(Some(&NSString::from_str(
            "Opt-in: Intercept macOS ⌘⇧5 / ⌘⇧4 / ⌘⇧3 screenshots & recordings into TachyonHub (off restores Desktop)",
        )));
        unsafe {
            ctx_handoff_btn.setTarget(Some(self));
            ctx_handoff_btn.setAction(Some(sel!(onMenuToggleMacOSHandoff:)));
        }
        ctx_handoff_btn.setHidden(true);
        ctx_subtab_box.addSubview(&ctx_handoff_btn);

        let ctx_ret_btn = CastPillButton::new(
            mtm,
            CGRect::new(CGPoint::new(ctx_bar_w - 166.0, 3.0), CGSize::new(78.0, 22.0)),
            8.0,
        );
        ctx_ret_btn.setTitle(&NSString::from_str("Auto-del 1d"));
        ctx_ret_btn.setFont(Some(&NSFont::systemFontOfSize_weight(10.0, 0.2)));
        ctx_ret_btn.setContentTintColor(Some(&NSColor::colorWithSRGBRed_green_blue_alpha(
            0.42, 0.88, 0.94, 0.90,
        )));
        ctx_ret_btn.setToolTip(Some(&NSString::from_str(
            "Cycle auto-delete TTL: 6h / 1d / 3d / 7d / 30d (⌘T)",
        )));
        unsafe {
            ctx_ret_btn.setTarget(Some(self));
            ctx_ret_btn.setAction(Some(sel!(onShotsRetentionClicked:)));
        }
        ctx_ret_btn.setHidden(true);
        ctx_subtab_box.addSubview(&ctx_ret_btn);

        let ctx_scroll_cap_btn = CastPillButton::new(
            mtm,
            CGRect::new(CGPoint::new(ctx_bar_w - 84.0, 3.0), CGSize::new(26.0, 22.0)),
            8.0,
        );
        if let Some(img) = NSImage::imageWithSystemSymbolName_accessibilityDescription(
            &NSString::from_str("arrow.up.and.down.square"),
            None,
        ) {
            img.setTemplate(true);
            ctx_scroll_cap_btn.setImage(Some(&img));
        } else {
            ctx_scroll_cap_btn.setTitle(&NSString::from_str("↕"));
        }
        ctx_scroll_cap_btn.setContentTintColor(Some(&NSColor::colorWithSRGBRed_green_blue_alpha(
            0.42, 0.88, 0.94, 0.92,
        )));
        ctx_scroll_cap_btn.setToolTip(Some(&NSString::from_str(
            "Scrolling Screenshot Capture (Sticky-Header Aware)",
        )));
        unsafe {
            ctx_scroll_cap_btn.setTarget(Some(self));
            ctx_scroll_cap_btn.setAction(Some(sel!(onShotsScrollCaptureClicked:)));
        }
        ctx_scroll_cap_btn.setHidden(true);
        ctx_subtab_box.addSubview(&ctx_scroll_cap_btn);

        let ctx_cap_btn = CastPillButton::new(
            mtm,
            CGRect::new(CGPoint::new(ctx_bar_w - 54.0, 3.0), CGSize::new(54.0, 22.0)),
            8.0,
        );
        ctx_cap_btn.setTitle(&NSString::from_str("+ Shot"));
        ctx_cap_btn.setFont(Some(&NSFont::systemFontOfSize_weight(10.5, 0.25)));
        ctx_cap_btn.setContentTintColor(Some(&NSColor::whiteColor()));
        ctx_cap_btn.set_selected(true);
        ctx_cap_btn.setToolTip(Some(&NSString::from_str("Capture Area Screenshot (⇧⌘2)")));
        unsafe {
            ctx_cap_btn.setTarget(Some(self));
            ctx_cap_btn.setAction(Some(sel!(onShotsCaptureNowClicked:)));
        }
        ctx_cap_btn.setHidden(true);
        ctx_subtab_box.addSubview(&ctx_cap_btn);

        backdrop.addSubview(&ctx_subtab_box);
        *self.ivars().context_subtab_box.borrow_mut() = Some(ctx_subtab_box);
        *self.ivars().context_subtab_buttons.borrow_mut() = ctx_subtab_buttons;
        *self.ivars().context_subtab_hint_lbl.borrow_mut() = Some(ctx_subtab_hint);
        *self.ivars().context_shots_handoff_btn.borrow_mut() = Some(ctx_handoff_btn);
        *self.ivars().context_shots_retention_btn.borrow_mut() = Some(ctx_ret_btn);
        *self.ivars().context_shots_scroll_btn.borrow_mut() = Some(ctx_scroll_cap_btn);
        *self.ivars().context_shots_capture_btn.borrow_mut() = Some(ctx_cap_btn);

        // Launcher System sub-tab strip (`Procs` | `Disk` | `Apps` | `Window` | `Settings` + `⌃Tab / ⌥Tab`)
        let sys_bar_w = LAUNCHER_W - 28.0;
        let sys_subtab_box = NSView::initWithFrame(
            mtm.alloc(),
            CGRect::new(
                CGPoint::new(14.0, LAUNCHER_H - 118.0),
                CGSize::new(sys_bar_w, 28.0),
            ),
        );
        sys_subtab_box.setHidden(true);
        let mut sys_subtab_buttons = Vec::new();
        let mut sx = 0.0;
        for &sub in SystemSubTab::all_tabs() {
            let w = system_subtab_pill_width(sub);
            let btn = CastPillButton::new(
                mtm,
                CGRect::new(CGPoint::new(sx, 3.0), CGSize::new(w, 22.0)),
                11.0,
            );
            btn.setTitle(&NSString::from_str(sub.label()));
            btn.setFont(Some(&NSFont::systemFontOfSize_weight(11.0, 0.25)));
            btn.setContentTintColor(Some(&NSColor::colorWithCalibratedWhite_alpha(1.0, 0.58)));
            btn.set_tag_str(sub.tag());
            btn.setToolTip(Some(&NSString::from_str(
                "Switch System sub-tab (⌃Tab / ⌥Tab / ⌘⇧[ / ⌘⇧])",
            )));
            unsafe {
                btn.setTarget(Some(self));
                btn.setAction(Some(sel!(onSystemSubtabClicked:)));
            }
            sys_subtab_box.addSubview(&btn);
            sys_subtab_buttons.push((sub, btn));
            sx += w + SYSTEM_SUBTAB_GAP;
        }
        let sys_subtab_hint = make_label(
            mtm,
            "⌃Tab / ⌥Tab",
            CGRect::new(
                CGPoint::new(sys_bar_w - 76.0, 6.0),
                CGSize::new(76.0, 15.0),
            ),
            NSFont::systemFontOfSize(9.5),
            NSColor::colorWithCalibratedWhite_alpha(1.0, 0.30),
        );
        sys_subtab_hint.setAlignment(NSTextAlignment::Right);
        sys_subtab_hint.setUsesSingleLineMode(true);
        sys_subtab_box.addSubview(&sys_subtab_hint);
        backdrop.addSubview(&sys_subtab_box);
        *self.ivars().system_subtab_box.borrow_mut() = Some(sys_subtab_box);
        *self.ivars().system_subtab_buttons.borrow_mut() = sys_subtab_buttons;
        *self.ivars().system_subtab_hint_lbl.borrow_mut() = Some(sys_subtab_hint);

        // System Processes (Procs) live resource summary strip (sits cleanly below System sub-tab bar)
        let strip_w = LAUNCHER_W - 28.0;
        let strip = NSView::initWithFrame(
            mtm.alloc(),
            CGRect::new(CGPoint::new(14.0, LAUNCHER_H - 154.0), CGSize::new(strip_w, 34.0)),
        );
        strip.setHidden(true);
        strip.setWantsLayer(true);
        if let Some(l) = strip.layer() {
            l.setCornerRadius(10.0);
            l.setMasksToBounds(true);
            let bg = NSColor::colorWithCalibratedWhite_alpha(1.0, 0.048).CGColor();
            l.setBackgroundColor(Some(&bg));
            l.setBorderWidth(0.75);
            let border = NSColor::colorWithCalibratedWhite_alpha(1.0, 0.09).CGColor();
            l.setBorderColor(Some(&border));
        }

        let cpu_lbl = make_label(
            mtm,
            "CPU --%",
            CGRect::new(CGPoint::new(12.0, 9.5), CGSize::new(76.0, 15.0)),
            NSFont::monospacedDigitSystemFontOfSize_weight(11.5, 0.3),
            NSColor::colorWithSRGBRed_green_blue_alpha(0.38, 0.90, 0.94, 0.96),
        );
        let cpu_fit_h = cpu_lbl.fittingSize().height;
        cpu_lbl.setFrame(CGRect::new(
            CGPoint::new(12.0, (34.0 - cpu_fit_h) * 0.5),
            CGSize::new(76.0, cpu_fit_h),
        ));
        strip.addSubview(&cpu_lbl);

        let cpu_track = make_meter_track(mtm, CGRect::new(CGPoint::new(90.0, 14.0), CGSize::new(56.0, 6.0)));
        let cpu_fill = make_meter_fill(mtm, CGRect::new(CGPoint::new(0.0, 0.0), CGSize::new(4.0, 6.0)));
        cpu_track.addSubview(&cpu_fill);
        strip.addSubview(&cpu_track);

        let mem_lbl = make_label(
            mtm,
            "RAM -- / -- GB",
            CGRect::new(CGPoint::new(160.0, 9.5), CGSize::new(158.0, 15.0)),
            NSFont::monospacedDigitSystemFontOfSize_weight(11.5, 0.3),
            NSColor::colorWithCalibratedWhite_alpha(1.0, 0.86),
        );
        let mem_fit_h = mem_lbl.fittingSize().height;
        mem_lbl.setFrame(CGRect::new(
            CGPoint::new(160.0, (34.0 - mem_fit_h) * 0.5),
            CGSize::new(158.0, mem_fit_h),
        ));
        strip.addSubview(&mem_lbl);

        let mem_track = make_meter_track(mtm, CGRect::new(CGPoint::new(320.0, 14.0), CGSize::new(64.0, 6.0)));
        let mem_fill = make_meter_fill(mtm, CGRect::new(CGPoint::new(0.0, 0.0), CGSize::new(4.0, 6.0)));
        mem_track.addSubview(&mem_fill);
        strip.addSubview(&mem_track);

        let view_btn = CastPillButton::new(
            mtm,
            CGRect::new(CGPoint::new(strip_w - 178.0, 6.0), CGSize::new(72.0, 22.0)),
            8.0,
        );
        view_btn.setTitle(&NSString::from_str("Apps"));
        view_btn.setFont(Some(&NSFont::systemFontOfSize_weight(10.5, 0.25)));
        view_btn.setContentTintColor(Some(&NSColor::whiteColor()));
        view_btn.set_selected(true);
        view_btn.setToolTip(Some(&NSString::from_str("Toggle Apps / All Processes (⌘G)")));
        unsafe {
            view_btn.setTarget(Some(self));
            view_btn.setAction(Some(sel!(onTaskViewModeClicked:)));
        }
        strip.addSubview(&view_btn);

        let sort_btn = CastPillButton::new(
            mtm,
            CGRect::new(CGPoint::new(strip_w - 100.0, 6.0), CGSize::new(64.0, 22.0)),
            8.0,
        );
        sort_btn.setTitle(&NSString::from_str("Mem ↓"));
        sort_btn.setFont(Some(&NSFont::systemFontOfSize_weight(10.5, 0.25)));
        sort_btn.setContentTintColor(Some(&NSColor::colorWithCalibratedWhite_alpha(1.0, 0.85)));
        sort_btn.setToolTip(Some(&NSString::from_str("Cycle Sort: Memory / CPU / Name (⌘S)")));
        unsafe {
            sort_btn.setTarget(Some(self));
            sort_btn.setAction(Some(sel!(onTaskSortClicked:)));
        }
        strip.addSubview(&sort_btn);

        let ref_btn = CastPillButton::new(
            mtm,
            CGRect::new(CGPoint::new(strip_w - 30.0, 6.0), CGSize::new(22.0, 22.0)),
            8.0,
        );
        if let Some(img) = NSImage::imageWithSystemSymbolName_accessibilityDescription(
            &NSString::from_str("arrow.clockwise"),
            None,
        ) {
            img.setTemplate(true);
            ref_btn.setImage(Some(&img));
        }
        ref_btn.setContentTintColor(Some(&NSColor::colorWithCalibratedWhite_alpha(1.0, 0.65)));
        ref_btn.setToolTip(Some(&NSString::from_str("Refresh now (⌘R)")));
        unsafe {
            ref_btn.setTarget(Some(self));
            ref_btn.setAction(Some(sel!(onTaskRefreshNowClicked:)));
        }
        strip.addSubview(&ref_btn);

        backdrop.addSubview(&strip);
        *self.ivars().task_strip.borrow_mut() = Some(strip);
        *self.ivars().task_cpu_lbl.borrow_mut() = Some(cpu_lbl);
        *self.ivars().task_cpu_bar_fill.borrow_mut() = Some(cpu_fill);
        *self.ivars().task_mem_lbl.borrow_mut() = Some(mem_lbl);
        *self.ivars().task_mem_bar_fill.borrow_mut() = Some(mem_fill);
        *self.ivars().task_view_btn.borrow_mut() = Some(view_btn);
        *self.ivars().task_sort_btn.borrow_mut() = Some(sort_btn);

        // Disk Explorer volume & folder summary strip (sits cleanly below System sub-tab bar)
        let dstrip = NSView::initWithFrame(
            mtm.alloc(),
            CGRect::new(CGPoint::new(14.0, LAUNCHER_H - 154.0), CGSize::new(strip_w, 34.0)),
        );
        dstrip.setHidden(true);
        dstrip.setWantsLayer(true);
        if let Some(l) = dstrip.layer() {
            l.setCornerRadius(10.0);
            l.setMasksToBounds(true);
            let bg = NSColor::colorWithCalibratedWhite_alpha(1.0, 0.048).CGColor();
            l.setBackgroundColor(Some(&bg));
            l.setBorderWidth(0.75);
            let border = NSColor::colorWithCalibratedWhite_alpha(1.0, 0.09).CGColor();
            l.setBorderColor(Some(&border));
        }

        let dup_btn = CastPillButton::new(
            mtm,
            CGRect::new(CGPoint::new(6.0, 6.0), CGSize::new(22.0, 22.0)),
            8.0,
        );
        if let Some(img) = NSImage::imageWithSystemSymbolName_accessibilityDescription(
            &NSString::from_str("chevron.left"),
            None,
        ) {
            img.setTemplate(true);
            dup_btn.setImage(Some(&img));
        } else {
            dup_btn.setTitle(&NSString::from_str("←"));
        }
        dup_btn.setContentTintColor(Some(&NSColor::colorWithCalibratedWhite_alpha(1.0, 0.78)));
        dup_btn.setToolTip(Some(&NSString::from_str("Parent folder (⌫ or ⌘↑)")));
        unsafe {
            dup_btn.setTarget(Some(self));
            dup_btn.setAction(Some(sel!(onDiskUpClicked:)));
        }
        dstrip.addSubview(&dup_btn);

        let dcrumb_box = NSView::initWithFrame(
            mtm.alloc(),
            CGRect::new(CGPoint::new(30.0, 0.0), CGSize::new(244.0, 34.0)),
        );
        dstrip.addSubview(&dcrumb_box);

        let dvol_lbl = make_label(
            mtm,
            "Disk -- / -- GB",
            CGRect::new(CGPoint::new(276.0, 9.5), CGSize::new(152.0, 15.0)),
            NSFont::monospacedDigitSystemFontOfSize_weight(11.0, 0.28),
            NSColor::colorWithCalibratedWhite_alpha(1.0, 0.84),
        );
        let dvol_fit_h = dvol_lbl.fittingSize().height;
        dvol_lbl.setFrame(CGRect::new(
            CGPoint::new(276.0, (34.0 - dvol_fit_h) * 0.5),
            CGSize::new(152.0, dvol_fit_h),
        ));
        dvol_lbl.setAlignment(NSTextAlignment::Right);
        dstrip.addSubview(&dvol_lbl);

        let dvol_track = make_meter_track(mtm, CGRect::new(CGPoint::new(434.0, 14.0), CGSize::new(46.0, 6.0)));
        let dvol_fill = make_meter_fill(mtm, CGRect::new(CGPoint::new(0.0, 0.0), CGSize::new(4.0, 6.0)));
        dvol_track.addSubview(&dvol_fill);
        dstrip.addSubview(&dvol_track);

        let dmode_btn = CastPillButton::new(
            mtm,
            CGRect::new(CGPoint::new(strip_w - 166.0, 6.0), CGSize::new(62.0, 22.0)),
            8.0,
        );
        dmode_btn.setTitle(&NSString::from_str("Browse"));
        dmode_btn.setFont(Some(&NSFont::systemFontOfSize_weight(10.5, 0.25)));
        dmode_btn.setContentTintColor(Some(&NSColor::whiteColor()));
        dmode_btn.set_selected(true);
        dmode_btn.setToolTip(Some(&NSString::from_str("Toggle Folder Browse / Spotlight File Search (⌘G)")));
        unsafe {
            dmode_btn.setTarget(Some(self));
            dmode_btn.setAction(Some(sel!(onDiskModeClicked:)));
        }
        dstrip.addSubview(&dmode_btn);

        let dsort_btn = CastPillButton::new(
            mtm,
            CGRect::new(CGPoint::new(strip_w - 100.0, 6.0), CGSize::new(68.0, 22.0)),
            8.0,
        );
        dsort_btn.setTitle(&NSString::from_str("Size ↓"));
        dsort_btn.setFont(Some(&NSFont::systemFontOfSize_weight(10.5, 0.25)));
        dsort_btn.setContentTintColor(Some(&NSColor::colorWithCalibratedWhite_alpha(1.0, 0.85)));
        dsort_btn.setToolTip(Some(&NSString::from_str("Cycle Sort: Size / Modified / Name (⌘S)")));
        unsafe {
            dsort_btn.setTarget(Some(self));
            dsort_btn.setAction(Some(sel!(onDiskSortClicked:)));
        }
        dstrip.addSubview(&dsort_btn);

        let dref_btn = CastPillButton::new(
            mtm,
            CGRect::new(CGPoint::new(strip_w - 28.0, 6.0), CGSize::new(22.0, 22.0)),
            8.0,
        );
        if let Some(img) = NSImage::imageWithSystemSymbolName_accessibilityDescription(
            &NSString::from_str("arrow.clockwise"),
            None,
        ) {
            img.setTemplate(true);
            dref_btn.setImage(Some(&img));
        }
        dref_btn.setContentTintColor(Some(&NSColor::colorWithCalibratedWhite_alpha(1.0, 0.65)));
        dref_btn.setToolTip(Some(&NSString::from_str("Rescan folder / re-run search (⌘R)")));
        unsafe {
            dref_btn.setTarget(Some(self));
            dref_btn.setAction(Some(sel!(onDiskRefreshClicked:)));
        }
        dstrip.addSubview(&dref_btn);

        backdrop.addSubview(&dstrip);
        *self.ivars().disk_strip.borrow_mut() = Some(dstrip);
        *self.ivars().disk_up_btn.borrow_mut() = Some(dup_btn);
        *self.ivars().disk_crumb_box.borrow_mut() = Some(dcrumb_box);
        *self.ivars().disk_vol_lbl.borrow_mut() = Some(dvol_lbl);
        *self.ivars().disk_vol_bar_fill.borrow_mut() = Some(dvol_fill);
        *self.ivars().disk_mode_btn.borrow_mut() = Some(dmode_btn);
        *self.ivars().disk_sort_btn.borrow_mut() = Some(dsort_btn);

        // Scrollable results / clipboard cards list
        let list_frame = CGRect::new(
            CGPoint::new(10.0, 34.0),
            CGSize::new(LAUNCHER_W - 20.0, LAUNCHER_H - 126.0),
        );
        let sv = NSScrollView::initWithFrame(mtm.alloc(), list_frame);
        sv.setHasVerticalScroller(true);
        sv.setAutohidesScrollers(true);
        sv.setDrawsBackground(false);
        let doc = FlippedDocView::new(
            mtm,
            CGRect::new(CGPoint::new(0.0, 0.0), list_frame.size),
        );
        sv.setDocumentView(Some(&doc));
        backdrop.addSubview(&sv);
        *self.ivars().scroll_view.borrow_mut() = Some(sv);
        *self.ivars().doc_view.borrow_mut() = Some(doc);

        // Job full-output overlay (shown when a One-shot or Cron job returns multi-line output)
        let out_box = NSView::initWithFrame(mtm.alloc(), list_frame);
        out_box.setHidden(true);
        let out_title = make_label(
            mtm,
            "Job Output",
            CGRect::new(
                CGPoint::new(10.0, list_frame.size.height - 28.0),
                CGSize::new(list_frame.size.width - 160.0, 20.0),
            ),
            NSFont::systemFontOfSize_weight(12.5, 0.3),
            NSColor::colorWithSRGBRed_green_blue_alpha(0.45, 0.90, 0.95, 0.95),
        );
        out_box.addSubview(&out_title);

        let copy_out_btn = CastPillButton::new(
            mtm,
            CGRect::new(
                CGPoint::new(list_frame.size.width - 142.0, list_frame.size.height - 30.0),
                CGSize::new(66.0, 22.0),
            ),
            8.0,
        );
        copy_out_btn.setTitle(&NSString::from_str("Copy"));
        copy_out_btn.setFont(Some(&NSFont::systemFontOfSize_weight(11.0, 0.2)));
        copy_out_btn.setContentTintColor(Some(&NSColor::whiteColor()));
        copy_out_btn.set_selected(true);
        unsafe {
            copy_out_btn.setTarget(Some(self));
            copy_out_btn.setAction(Some(sel!(onOutputCopyClicked:)));
        }
        out_box.addSubview(&copy_out_btn);

        let back_out_btn = CastPillButton::new(
            mtm,
            CGRect::new(
                CGPoint::new(list_frame.size.width - 70.0, list_frame.size.height - 30.0),
                CGSize::new(62.0, 22.0),
            ),
            8.0,
        );
        back_out_btn.setTitle(&NSString::from_str("Back"));
        back_out_btn.setFont(Some(&NSFont::systemFontOfSize_weight(11.0, 0.2)));
        back_out_btn.setContentTintColor(Some(&NSColor::colorWithCalibratedWhite_alpha(1.0, 0.78)));
        unsafe {
            back_out_btn.setTarget(Some(self));
            back_out_btn.setAction(Some(sel!(onOutputBackClicked:)));
        }
        out_box.addSubview(&back_out_btn);

        let out_sv = NSScrollView::initWithFrame(
            mtm.alloc(),
            CGRect::new(
                CGPoint::new(8.0, 6.0),
                CGSize::new(list_frame.size.width - 16.0, list_frame.size.height - 42.0),
            ),
        );
        out_sv.setHasVerticalScroller(true);
        out_sv.setAutohidesScrollers(true);
        out_sv.setDrawsBackground(false);
        let tv = NSTextView::initWithFrame(
            mtm.alloc(),
            CGRect::new(
                CGPoint::new(0.0, 0.0),
                CGSize::new(list_frame.size.width - 20.0, list_frame.size.height - 44.0),
            ),
        );
        tv.setEditable(false);
        tv.setSelectable(true);
        tv.setDrawsBackground(false);
        tv.setFont(Some(&NSFont::monospacedSystemFontOfSize_weight(12.0, 0.0)));
        tv.setTextColor(Some(&NSColor::colorWithCalibratedWhite_alpha(0.95, 0.94)));
        out_sv.setDocumentView(Some(&tv));
        out_box.addSubview(&out_sv);
        backdrop.addSubview(&out_box);
        *self.ivars().output_container.borrow_mut() = Some(out_box);
        *self.ivars().output_title_lbl.borrow_mut() = Some(out_title);
        *self.ivars().output_text_view.borrow_mut() = Some(tv);

        // Footer bar
        let f_div = make_divider(
            mtm,
            CGRect::new(CGPoint::new(14.0, 32.0), CGSize::new(LAUNCHER_W - 28.0, 0.75)),
        );
        backdrop.addSubview(&f_div);
        *self.ivars().footer_divider.borrow_mut() = Some(f_div);

        let f_lbl = make_label(
            mtm,
            "↩ Open  ·  Tab Filter  ·  ⌘1-9 Quick  ·  ⇧⌘V Clipboard  ·  ⌃⌥←/→/↩ Snap",
            CGRect::new(CGPoint::new(14.0, 8.0), CGSize::new(LAUNCHER_W - 134.0, 16.0)),
            NSFont::systemFontOfSize(10.5),
            NSColor::colorWithCalibratedWhite_alpha(1.0, 0.44),
        );
        f_lbl.setUsesSingleLineMode(true);
        f_lbl.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
        backdrop.addSubview(&f_lbl);
        *self.ivars().footer_lbl.borrow_mut() = Some(f_lbl);

        let f_perm_btn = CastPillButton::new(
            mtm,
            CGRect::new(CGPoint::new(LAUNCHER_W - 114.0, 6.0), CGSize::new(100.0, 20.0)),
            7.0,
        );
        f_perm_btn.setTitle(&NSString::from_str("Permissions"));
        f_perm_btn.setFont(Some(&NSFont::systemFontOfSize_weight(10.0, 0.25)));
        f_perm_btn.setContentTintColor(Some(&NSColor::colorWithCalibratedWhite_alpha(1.0, 0.62)));
        f_perm_btn.setToolTip(Some(&NSString::from_str(
            "Check macOS permission status & open System Settings",
        )));
        unsafe {
            f_perm_btn.setTarget(Some(self));
            f_perm_btn.setAction(Some(sel!(onFooterPermissionsClicked:)));
        }
        backdrop.addSubview(&f_perm_btn);
        *self.ivars().footer_perm_btn.borrow_mut() = Some(f_perm_btn);

        let t_lbl = make_label(
            mtm,
            "",
            CGRect::new(
                CGPoint::new(14.0, 8.0),
                CGSize::new(LAUNCHER_W - 28.0, 16.0),
            ),
            NSFont::systemFontOfSize_weight(10.5, 0.25),
            NSColor::colorWithSRGBRed_green_blue_alpha(0.42, 0.92, 0.85, 0.95),
        );
        t_lbl.setAlignment(NSTextAlignment::Left);
        t_lbl.setUsesSingleLineMode(true);
        t_lbl.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
        t_lbl.setHidden(true);
        backdrop.addSubview(&t_lbl);
        *self.ivars().toast_lbl.borrow_mut() = Some(t_lbl);

        // Force-Kill confirmation modal overlay (topmost subview inside panel, hidden by default)
        let card_rect = CGRect::new(
            CGPoint::new(
                ((LAUNCHER_W - KILL_MODAL_CARD_W) * 0.5).round(),
                ((LAUNCHER_H - KILL_MODAL_CARD_H) * 0.5).round(),
            ),
            CGSize::new(KILL_MODAL_CARD_W, KILL_MODAL_CARD_H),
        );
        let kill_overlay = KillConfirmScrimView::new(
            mtm,
            bounds,
            card_rect,
            self,
            sel!(onKillConfirmCancel:),
        );
        kill_overlay.setHidden(true);

        let card = NSView::initWithFrame(mtm.alloc(), card_rect);
        card.setWantsLayer(true);
        if let Some(l) = card.layer() {
            l.setCornerRadius(16.0);
            l.setMasksToBounds(true);
            let bg = NSColor::colorWithSRGBRed_green_blue_alpha(0.085, 0.092, 0.125, 0.97).CGColor();
            l.setBackgroundColor(Some(&bg));
            l.setBorderWidth(1.15);
            let border = NSColor::colorWithSRGBRed_green_blue_alpha(0.96, 0.36, 0.38, 0.52).CGColor();
            l.setBorderColor(Some(&border));
        }

        // Warning icon pill
        let warn_badge = NSView::initWithFrame(
            mtm.alloc(),
            CGRect::new(CGPoint::new(20.0, 120.0), CGSize::new(34.0, 34.0)),
        );
        warn_badge.setWantsLayer(true);
        if let Some(l) = warn_badge.layer() {
            l.setCornerRadius(10.0);
            l.setMasksToBounds(true);
            let bg = NSColor::colorWithSRGBRed_green_blue_alpha(0.96, 0.32, 0.34, 0.18).CGColor();
            l.setBackgroundColor(Some(&bg));
            l.setBorderWidth(0.75);
            let border = NSColor::colorWithSRGBRed_green_blue_alpha(0.98, 0.42, 0.42, 0.38).CGColor();
            l.setBorderColor(Some(&border));
        }
        let warn_icon = NSImageView::initWithFrame(
            mtm.alloc(),
            CGRect::new(CGPoint::new(7.0, 7.0), CGSize::new(20.0, 20.0)),
        );
        if let Some(img) = NSImage::imageWithSystemSymbolName_accessibilityDescription(
            &NSString::from_str("exclamationmark.triangle.fill"),
            None,
        ) {
            img.setTemplate(true);
            warn_icon.setImage(Some(&img));
            warn_icon.setContentTintColor(Some(&NSColor::colorWithSRGBRed_green_blue_alpha(
                1.0, 0.46, 0.44, 0.98,
            )));
        }
        warn_badge.addSubview(&warn_icon);
        card.addSubview(&warn_badge);

        let kc_title = make_label(
            mtm,
            "Force Kill?",
            CGRect::new(
                CGPoint::new(64.0, 134.0),
                CGSize::new(KILL_MODAL_CARD_W - 84.0, 22.0),
            ),
            NSFont::systemFontOfSize_weight(14.5, 0.35),
            NSColor::whiteColor(),
        );
        kc_title.setUsesSingleLineMode(true);
        kc_title.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
        card.addSubview(&kc_title);

        let kc_detail = make_label(
            mtm,
            "",
            CGRect::new(
                CGPoint::new(64.0, 112.0),
                CGSize::new(KILL_MODAL_CARD_W - 84.0, 18.0),
            ),
            NSFont::monospacedDigitSystemFontOfSize_weight(11.5, 0.2),
            NSColor::colorWithSRGBRed_green_blue_alpha(0.84, 0.90, 0.95, 0.82),
        );
        kc_detail.setUsesSingleLineMode(true);
        kc_detail.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
        card.addSubview(&kc_detail);

        let kc_sub = make_label(
            mtm,
            "Unsaved data in this app will be lost.",
            CGRect::new(
                CGPoint::new(64.0, 88.0),
                CGSize::new(KILL_MODAL_CARD_W - 84.0, 17.0),
            ),
            NSFont::systemFontOfSize(11.5),
            NSColor::colorWithCalibratedWhite_alpha(1.0, 0.50),
        );
        kc_sub.setUsesSingleLineMode(true);
        kc_sub.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
        card.addSubview(&kc_sub);

        let kc_div = make_divider(
            mtm,
            CGRect::new(
                CGPoint::new(20.0, 66.0),
                CGSize::new(KILL_MODAL_CARD_W - 40.0, 0.75),
            ),
        );
        card.addSubview(&kc_div);

        let cancel_btn = CastPillButton::new(
            mtm,
            CGRect::new(CGPoint::new(20.0, 18.0), CGSize::new(154.0, 32.0)),
            9.0,
        );
        cancel_btn.set_neutral_fill(true);
        cancel_btn.setTitle(&NSString::from_str("Cancel (Esc)"));
        cancel_btn.setFont(Some(&NSFont::systemFontOfSize_weight(12.0, 0.25)));
        cancel_btn.setContentTintColor(Some(&NSColor::colorWithCalibratedWhite_alpha(1.0, 0.86)));
        if let Some(l) = cancel_btn.layer() {
            l.setBorderWidth(0.75);
            let border = NSColor::colorWithCalibratedWhite_alpha(1.0, 0.14).CGColor();
            l.setBorderColor(Some(&border));
        }
        unsafe {
            cancel_btn.setTarget(Some(self));
            cancel_btn.setAction(Some(sel!(onKillConfirmCancel:)));
        }
        card.addSubview(&cancel_btn);

        let proceed_btn = CastPillButton::new(
            mtm,
            CGRect::new(CGPoint::new(186.0, 18.0), CGSize::new(154.0, 32.0)),
            9.0,
        );
        proceed_btn.set_solid_danger(true);
        proceed_btn.setTitle(&NSString::from_str("Force Kill (↩)"));
        proceed_btn.setFont(Some(&NSFont::systemFontOfSize_weight(12.0, 0.35)));
        proceed_btn.setContentTintColor(Some(&NSColor::whiteColor()));
        if let Some(l) = proceed_btn.layer() {
            l.setBorderWidth(0.75);
            let border = NSColor::colorWithSRGBRed_green_blue_alpha(1.0, 0.56, 0.54, 0.55).CGColor();
            l.setBorderColor(Some(&border));
        }
        unsafe {
            proceed_btn.setTarget(Some(self));
            proceed_btn.setAction(Some(sel!(onKillConfirmProceed:)));
        }
        card.addSubview(&proceed_btn);

        kill_overlay.addSubview(&card);
        backdrop.addSubview(&kill_overlay);
        *self.ivars().kill_confirm_overlay.borrow_mut() = Some(kill_overlay);
        *self.ivars().kill_confirm_card.borrow_mut() = Some(card);
        *self.ivars().kill_confirm_title_lbl.borrow_mut() = Some(kc_title);
        *self.ivars().kill_confirm_detail_lbl.borrow_mut() = Some(kc_detail);
        *self.ivars().kill_confirm_sub_lbl.borrow_mut() = Some(kc_sub);
        *self.ivars().kill_confirm_cancel_btn.borrow_mut() = Some(cancel_btn);
        *self.ivars().kill_confirm_proceed_btn.borrow_mut() = Some(proceed_btn);

        self.ivars().panel.setContentView(Some(&vfx));
        *self.ivars().vfx_view.borrow_mut() = Some(vfx);
        *self.ivars().backdrop.borrow_mut() = Some(backdrop);
        self.sync_pill_highlights();
    }

    fn layout_for_mode(&self, mtm: MainThreadMarker, mode: PanelMode, reposition: bool) {
        let (w, h) = match mode {
            PanelMode::Launcher => (LAUNCHER_W, LAUNCHER_H),
            PanelMode::Clipboard => (CLIPBOARD_W, CLIPBOARD_H),
        };
        if reposition {
            let rect = compute_panel_rect(mtm, w, h, mode == PanelMode::Clipboard);
            self.ivars().panel.setFrame_display(rect, true);
        } else {
            let cur = self.ivars().panel.frame();
            if (cur.size.width - w).abs() > 0.5 || (cur.size.height - h).abs() > 0.5 {
                let kept = CGRect::new(cur.origin, CGSize::new(w, h));
                self.ivars().panel.setFrame_display(kept, true);
            }
        }
        let bounds = CGRect::new(CGPoint::new(0.0, 0.0), CGSize::new(w, h));
        if let Some(vfx) = self.ivars().vfx_view.borrow().as_ref() {
            vfx.setFrame(bounds);
        }
        if let Some(bd) = self.ivars().backdrop.borrow().as_ref() {
            bd.setFrame(bounds);
        }

        let is_cb = mode == PanelMode::Clipboard;
        let active_cat = self.ivars().category.get();
        let active_domain = active_cat.top_domain();
        let is_context = !is_cb && active_domain == TopDomain::Context;
        let is_system = !is_cb && active_domain == TopDomain::System;
        let is_cb_tab = !is_cb && active_cat == FilterCategory::Clipboard;
        let is_cb_view = is_cb || is_cb_tab;
        let is_shots = is_cb_view && self.ivars().drawer_tab.get() == DrawerTab::Shots;
        let is_drawer_shots = is_cb && self.ivars().drawer_tab.get() == DrawerTab::Shots;
        let is_context_shots = is_context && self.ivars().context_sub.get() == ContextSubTab::Shots;
        let is_tasks = !is_cb && active_cat == FilterCategory::Tasks;
        let is_disk = !is_cb && active_cat == FilterCategory::Disk;
        let is_jobs = !is_cb && active_cat == FilterCategory::Scripts;
        let disk_is_files = self.ivars().disk_mode.get() == DiskViewMode::Files;
        if let Some(ic) = self.ivars().search_icon.borrow().as_ref() {
            let sym = if is_shots {
                "photo.stack.fill"
            } else if is_cb_view {
                "doc.on.clipboard.fill"
            } else if is_tasks {
                "gauge.with.dots.needle.67percent"
            } else if is_disk {
                "internaldrive.fill"
            } else if is_jobs {
                "terminal.fill"
            } else {
                "magnifyingglass"
            };
            if let Some(img) = NSImage::imageWithSystemSymbolName_accessibilityDescription(
                &NSString::from_str(sym),
                None,
            ) {
                img.setTemplate(true);
                ic.setImage(Some(&img));
            }
            ic.setFrame(CGRect::new(CGPoint::new(16.0, h - 36.0), CGSize::new(18.0, 18.0)));
        }
        if let Some(f) = self.ivars().search_field.borrow().as_ref() {
            f.setFrame(CGRect::new(
                CGPoint::new(42.0, h - 40.0),
                CGSize::new(if is_cb { w - 136.0 } else { w - 166.0 }, 26.0),
            ));
            f.setFont(Some(&NSFont::systemFontOfSize_weight(
                if is_cb { 15.0 } else { 18.0 },
                0.15,
            )));
            f.setPlaceholderString(Some(&NSString::from_str(if is_cb_tab && is_shots {
                "Filter temp screenshots & recordings… (⌃Tab Sub · ⌘G Clipboard)"
            } else if is_cb_tab {
                "Filter clipboard history… (⌃Tab Sub · ⌘G Shots)"
            } else if is_shots {
                "Filter temp screenshots… (Tab / ⌘G Clipboard)"
            } else if is_cb {
                "Filter clipboard history… (Tab / ⌘G Shots)"
            } else if is_tasks {
                "Filter processes (CPU / memory)..."
            } else if is_disk && disk_is_files {
                "Search files (Spotlight) or type ~/path to jump… (⌘G Browse)"
            } else if is_disk {
                "Filter folder or type ~/path to jump… (⌘G Spotlight)"
            } else if is_jobs {
                "Filter dev servers, MCPs, crons, one-shot jobs… (⌘E Manage)"
            } else if is_context {
                "Filter live tabs, windows & activity… (@active / app:)"
            } else if is_system && active_cat == FilterCategory::Apps {
                "Search installed applications… (⌃Tab Sub)"
            } else if is_system && active_cat == FilterCategory::Window {
                "Filter window snap & tiling actions… (⌃Tab Sub)"
            } else if is_system && active_cat == FilterCategory::Settings {
                "Search macOS System Settings panes… (⌃Tab Sub)"
            } else {
                "Search everything — Services, Context, System, or math..."
            })));
        }
        if let Some(hb) = self.ivars().header_action_btn.borrow().as_ref() {
            hb.setFrame(if is_cb {
                CGRect::new(CGPoint::new(w - 86.0, h - 38.0), CGSize::new(72.0, 22.0))
            } else {
                CGRect::new(CGPoint::new(w - 116.0, h - 38.0), CGSize::new(68.0, 22.0))
            });
            let label = if is_cb_view {
                " Clear".to_string()
            } else {
                hotkeys::format_hotkey_label(&self.ivars().config.borrow().clipboard_hotkey)
            };
            hb.setTitle(&NSString::from_str(&label));
            hb.set_danger(is_cb_view);
            if is_cb_view {
                if let Some(img) = NSImage::imageWithSystemSymbolName_accessibilityDescription(
                    &NSString::from_str("trash"),
                    None,
                ) {
                    let sym_cfg = NSImageSymbolConfiguration::configurationWithPointSize_weight(
                        10.5, 0.25,
                    );
                    let sized = img.imageWithSymbolConfiguration(&sym_cfg).unwrap_or(img);
                    sized.setTemplate(true);
                    hb.setImage(Some(&sized));
                    hb.setImagePosition(NSCellImagePosition::ImageLeading);
                    hb.setImageHugsTitle(true);
                }
                hb.setFont(Some(&NSFont::systemFontOfSize_weight(10.5, 0.28)));
                hb.setContentTintColor(Some(&NSColor::colorWithSRGBRed_green_blue_alpha(
                    1.0, 0.48, 0.46, 0.96,
                )));
                if let Some(l) = hb.layer() {
                    l.setBorderWidth(0.8);
                    let border = NSColor::colorWithSRGBRed_green_blue_alpha(0.98, 0.36, 0.38, 0.46)
                        .CGColor();
                    l.setBorderColor(Some(&border));
                }
            } else {
                hb.setImage(None);
                hb.setImagePosition(NSCellImagePosition::NoImage);
                hb.setImageHugsTitle(false);
                hb.setFont(Some(&NSFont::systemFontOfSize_weight(11.0, 0.2)));
                hb.setContentTintColor(Some(&NSColor::colorWithCalibratedWhite_alpha(1.0, 0.65)));
                if let Some(l) = hb.layer() {
                    l.setBorderWidth(0.0);
                    l.setBorderColor(None);
                }
            }
            hb.setToolTip(Some(&NSString::from_str(if is_shots {
                "Clear all unpinned screenshots & recordings from disk (⌘⌫)"
            } else if is_cb_view {
                "Clear all unpinned clipboard items (⌘⌫)"
            } else {
                "Open Clipboard & Shots Drawer"
            })));
        }
        if let Some(gb) = self.ivars().header_settings_btn.borrow().as_ref() {
            gb.setFrame(CGRect::new(
                CGPoint::new(w - 42.0, h - 38.0),
                CGSize::new(28.0, 22.0),
            ));
            gb.setHidden(is_cb);
        }
        if let Some(hd) = self.ivars().header_divider.borrow().as_ref() {
            hd.setFrame(CGRect::new(
                CGPoint::new(14.0, h - 50.0),
                CGSize::new(w - 28.0, 0.75),
            ));
        }
        if let Some(pc) = self.ivars().pills_container.borrow().as_ref() {
            pc.setHidden(is_cb);
            pc.setFrame(CGRect::new(
                CGPoint::new(14.0, h - 84.0),
                CGSize::new(w - 28.0, 28.0),
            ));
        }
        let bar_w = w - 28.0;
        // Standalone Drawer header strip (ONLY visible in PanelMode::Clipboard; never in Launcher Context!)
        if let Some(dc) = self.ivars().drawer_tabs_container.borrow().as_ref() {
            dc.setHidden(!is_cb);
            dc.setFrame(CGRect::new(
                CGPoint::new(14.0, h - 84.0),
                CGSize::new(bar_w, 28.0),
            ));
        }
        if is_cb {
            self.sync_drawer_tab_highlights();
        }
        self.sync_shots_control_strip(
            &self.ivars().shots_handoff_btn,
            &self.ivars().shots_retention_btn,
            &self.ivars().shots_scroll_btn,
            &self.ivars().shots_capture_btn,
            is_drawer_shots,
            bar_w,
        );

        // Launcher Context sub-tab bar (Row 2: Activity | Clipboard | Shots + right-side hint or Shots controls)
        if let Some(cb_box) = self.ivars().context_subtab_box.borrow().as_ref() {
            cb_box.setHidden(!is_context);
            cb_box.setFrame(CGRect::new(
                CGPoint::new(14.0, h - 118.0),
                CGSize::new(bar_w, 28.0),
            ));
        }
        if let Some(ch) = self.ivars().context_subtab_hint_lbl.borrow().as_ref() {
            ch.setHidden(!is_context || is_context_shots);
            ch.setFrame(CGRect::new(
                CGPoint::new(bar_w - 76.0, 6.0),
                CGSize::new(76.0, 15.0),
            ));
        }
        self.sync_shots_control_strip(
            &self.ivars().context_shots_handoff_btn,
            &self.ivars().context_shots_retention_btn,
            &self.ivars().context_shots_scroll_btn,
            &self.ivars().context_shots_capture_btn,
            is_context_shots,
            bar_w,
        );
        if is_context {
            self.sync_context_subtab_highlights();
        }

        // Launcher System sub-tab bar (Row 2: Procs | Disk | Apps | Window | Settings + ⌃Tab / ⌥Tab)
        if let Some(sb_box) = self.ivars().system_subtab_box.borrow().as_ref() {
            sb_box.setHidden(!is_system);
            sb_box.setFrame(CGRect::new(
                CGPoint::new(14.0, h - 118.0),
                CGSize::new(bar_w, 28.0),
            ));
        }
        if let Some(sh) = self.ivars().system_subtab_hint_lbl.borrow().as_ref() {
            sh.setFrame(CGRect::new(
                CGPoint::new(bar_w - 76.0, 6.0),
                CGSize::new(76.0, 15.0),
            ));
        }
        if is_system {
            self.sync_system_subtab_highlights();
        }

        // Row 3 resource/explorer strips sit cleanly below System sub-tab bar (`y = h - 154.0, h = 34.0`)
        if let Some(ts) = self.ivars().task_strip.borrow().as_ref() {
            ts.setHidden(!is_tasks);
            ts.setFrame(CGRect::new(
                CGPoint::new(14.0, h - 154.0),
                CGSize::new(bar_w, 34.0),
            ));
        }
        if let Some(ds) = self.ivars().disk_strip.borrow().as_ref() {
            ds.setHidden(!is_disk);
            ds.setFrame(CGRect::new(
                CGPoint::new(14.0, h - 154.0),
                CGSize::new(bar_w, 34.0),
            ));
        }
        if let Some(jb) = self.ivars().jobs_subtab_box.borrow().as_ref() {
            jb.setHidden(!is_jobs);
            jb.setFrame(CGRect::new(
                CGPoint::new(14.0, h - 118.0),
                CGSize::new(bar_w, 28.0),
            ));
        }
        if let Some(jm) = self.ivars().jobs_manage_btn.borrow().as_ref() {
            jm.setFrame(CGRect::new(
                CGPoint::new(bar_w - 232.0, 3.0),
                CGSize::new(76.0, 22.0),
            ));
        }
        if let Some(jc) = self.ivars().jobs_clients_btn.borrow().as_ref() {
            jc.setFrame(CGRect::new(
                CGPoint::new(bar_w - 150.0, 3.0),
                CGSize::new(72.0, 22.0),
            ));
        }
        if let Some(jh) = self.ivars().jobs_subtab_hint_lbl.borrow().as_ref() {
            jh.setFrame(CGRect::new(
                CGPoint::new(bar_w - 70.0, 6.0),
                CGSize::new(70.0, 15.0),
            ));
        }
        if is_jobs {
            self.sync_jobs_subtab_highlights();
        }

        let top_reserved = launcher_top_reserved(mode, active_cat);
        let list_frame = CGRect::new(
            CGPoint::new(10.0, 34.0),
            CGSize::new(w - 20.0, h - top_reserved - 36.0),
        );
        if let Some(sv) = self.ivars().scroll_view.borrow().as_ref() {
            sv.setFrame(list_frame);
        }
        if let Some(ob) = self.ivars().output_container.borrow().as_ref() {
            ob.setFrame(list_frame);
        }
        if let Some(fd) = self.ivars().footer_divider.borrow().as_ref() {
            fd.setFrame(CGRect::new(
                CGPoint::new(14.0, 32.0),
                CGSize::new(w - 28.0, 0.75),
            ));
        }
        let has_toast = self.ivars().toast_timer.borrow().is_some();
        let ax_ok = window_mgr::is_accessibility_trusted();
        let sr_ok = window_mgr::is_screen_recording_granted();
        let perm_w = if !ax_ok || !sr_ok { 108.0 } else { 86.0 };
        if let Some(fl) = self.ivars().footer_lbl.borrow().as_ref() {
            fl.setFrame(CGRect::new(
                CGPoint::new(14.0, 8.0),
                CGSize::new(w - perm_w - 34.0, 16.0),
            ));
            let hint = if !ax_ok && !is_tasks && !is_disk && !is_cb_tab && !is_jobs {
                HubMsg::AccessibilityWarningFooter.t()
            } else if is_jobs {
                "↩ Run/Start · ⌘↩ Stop · ⌃Tab Sub · ⌘E Services · ⌘G Clients"
            } else if is_cb_tab && is_shots {
                "↩ Paste · ⌫ Del · ⌘E Edit · ⌘O OCR · ⌘S Save · ⌘⌫ Clear · ⌃Tab Sub"
            } else if is_cb_tab {
                "↩ Paste · ⌫ Del · ⌘P Pin · ⌘⌫ Clear · ⌃Tab Sub · ⌘G Shots"
            } else if is_context {
                "↩ Focus · ⌃Tab Sub · Tab Domain · @active / app: Filter"
            } else if is_shots {
                "↩ Paste · ⌫ Del · ⌘E Edit · ⌘O OCR · ⌘S Save · ⌘⌫ Clear · Tab"
            } else if is_cb {
                "↑↓ Select · ↩ Paste · ⌫ Del · ⌘P Pin · ⌘⌫ Clear · Tab Shots"
            } else if is_tasks {
                "↩ Focus · ⌘Q Quit · ⌘⌫ Kill · ⌘S Sort · ⌘G Apps/Procs · ⌃Tab Sub"
            } else if is_disk {
                "↩ Open/Drill · ⌫/⌘↑ Up · ⌘H Places · ⌘L Path · ⌘O Finder · ⌘⌫ Trash · ⌘G Files · ⌃Tab Sub"
            } else if is_system {
                "↩ Open · ⌃Tab Sub · Tab Domain · ⌘1-9 Quick"
            } else {
                "↩ Open · Tab/⇧Tab Domain · ⌘1-9 Quick · ⌘E Services · ⌃⇧⎋ Procs"
            };
            fl.setStringValue(&NSString::from_str(hint));
            let fcolor = if !ax_ok && !is_tasks && !is_disk && !is_cb_tab && !is_jobs {
                NSColor::colorWithSRGBRed_green_blue_alpha(1.0, 0.78, 0.36, 0.92)
            } else {
                NSColor::colorWithCalibratedWhite_alpha(1.0, 0.44)
            };
            fl.setTextColor(Some(&fcolor));
            fl.setHidden(has_toast);
        }
        if let Some(pb) = self.ivars().footer_perm_btn.borrow().as_ref() {
            pb.setFrame(CGRect::new(
                CGPoint::new(w - perm_w - 12.0, 6.0),
                CGSize::new(perm_w, 20.0),
            ));
            let missing = (!ax_ok as u8) + (!sr_ok as u8);
            let title = if missing > 0 {
                format!("⚠ {} ({missing})", tachyon_i18n::CommonMsg::Permissions.t())
            } else {
                HubMsg::PermissionsBadgeOk.t().to_string()
            };
            pb.setTitle(&NSString::from_str(&title));
            let tint = if missing > 0 {
                NSColor::colorWithSRGBRed_green_blue_alpha(1.0, 0.78, 0.36, 0.96)
            } else {
                NSColor::colorWithCalibratedWhite_alpha(1.0, 0.56)
            };
            pb.setContentTintColor(Some(&tint));
            pb.setHidden(has_toast);
        }
        if let Some(tl) = self.ivars().toast_lbl.borrow().as_ref() {
            tl.setFrame(CGRect::new(
                CGPoint::new(14.0, 8.0),
                CGSize::new(w - 28.0, 16.0),
            ));
            tl.setHidden(!has_toast);
        }
        let card_rect = CGRect::new(
            CGPoint::new(
                ((w - KILL_MODAL_CARD_W) * 0.5).round(),
                ((h - KILL_MODAL_CARD_H) * 0.5).round(),
            ),
            CGSize::new(KILL_MODAL_CARD_W, KILL_MODAL_CARD_H),
        );
        if let Some(ov) = self.ivars().kill_confirm_overlay.borrow().as_ref() {
            ov.setFrame(bounds);
            ov.set_card_rect(card_rect);
        }
        if let Some(card) = self.ivars().kill_confirm_card.borrow().as_ref() {
            card.setFrame(card_rect);
        }
    }

    fn rebuild_status_menu(&self, mtm: MainThreadMarker) {
        let menu = NSMenu::new(mtm);
        let cfg = self.ivars().config.borrow().clone();
        let l_lbl = hotkeys::format_hotkey_label(&cfg.launcher_hotkey);
        let c_lbl = hotkeys::format_hotkey_label(&cfg.clipboard_hotkey);
        let t_lbl = hotkeys::format_hotkey_label(&cfg.task_manager_hotkey);
        let s_lbl = hotkeys::format_hotkey_label(&cfg.screenshot_hotkey);

        let add_item = |title: &str, sel_action: Sel| {
            let mi = unsafe {
                NSMenuItem::initWithTitle_action_keyEquivalent(
                    mtm.alloc(),
                    &NSString::from_str(title),
                    Some(sel_action),
                    &NSString::from_str(""),
                )
            };
            unsafe { mi.setTarget(Some(self)) };
            menu.addItem(&mi);
        };

        add_item(
            &format!("{}  ({l_lbl})", HubMsg::MenuOpenHub.t()),
            sel!(onMenuOpenLauncher:),
        );
        add_item(
            &format!("{}  ({c_lbl})", HubMsg::MenuClipboardDrawer.t()),
            sel!(onMenuOpenClipboard:),
        );
        add_item(
            &format!(
                "{}  ({} {})",
                HubMsg::MenuShotsVault.t(),
                HubMsg::MenuAutoDelPrefix.t(),
                config::format_retention_label(cfg.screenshot_retention_hours)
            ),
            sel!(onMenuOpenShots:),
        );
        add_item(
            &format!("{}  ({t_lbl})", HubMsg::MenuProcs.t()),
            sel!(onMenuOpenTasks:),
        );
        add_item(HubMsg::MenuDiskExplorer.t(), sel!(onMenuOpenDisk:));
        add_item(HubMsg::MenuSettings.t(), sel!(onMenuOpenSettings:));
        let mcp_serving = self.ivars().ipc_server_handle.borrow().is_some();
        add_item(
            if mcp_serving {
                HubMsg::MenuMcpServing.t()
            } else {
                HubMsg::MenuMcpStopped.t()
            },
            sel!(onMenuOpenMcpSettings:),
        );
        add_item(HubMsg::MenuJobsManager.t(), sel!(onMenuManageScripts:));
        add_item(HubMsg::MenuGateway.t(), sel!(onMenuOpenGatewaySettings:));
        menu.addItem(&NSMenuItem::separatorItem(mtm));

        let handoff_on = cfg.capture_macos_handoff && capture_inbox::is_macos_capture_handoff_active();
        let handoff_mi = unsafe {
            NSMenuItem::initWithTitle_action_keyEquivalent(
                mtm.alloc(),
                &NSString::from_str(HubMsg::MenuInterceptMacOS.t()),
                Some(sel!(onMenuToggleMacOSHandoff:)),
                &NSString::from_str(""),
            )
        };
        unsafe {
            handoff_mi.setTarget(Some(self));
            handoff_mi.setState(if handoff_on {
                NSControlStateValueOn
            } else {
                NSControlStateValueOff
            });
        }
        menu.addItem(&handoff_mi);
        add_item(
            &format!("{}  ({s_lbl})", HubMsg::MenuQuickCaptureArea.t()),
            sel!(onMenuCaptureArea:),
        );
        add_item(HubMsg::MenuScrollingCapture.t(), sel!(onMenuCaptureScroll:));
        add_item(HubMsg::MenuQuickCaptureFull.t(), sel!(onMenuCaptureFullScreen:));
        add_item(HubMsg::MenuAnnotateClipboard.t(), sel!(onMenuAnnotateClipboard:));
        menu.addItem(&NSMenuItem::separatorItem(mtm));

        add_item(HubMsg::MenuSnapLeft.t(), sel!(onMenuSnapLeft:));
        add_item(HubMsg::MenuSnapRight.t(), sel!(onMenuSnapRight:));
        add_item(HubMsg::MenuSnapMax.t(), sel!(onMenuSnapMax:));
        add_item(HubMsg::MenuSnapCenter.t(), sel!(onMenuSnapCenter:));
        add_item(HubMsg::MenuSnapRestore.t(), sel!(onMenuSnapRestore:));
        menu.addItem(&NSMenuItem::separatorItem(mtm));

        let switch_title = if cfg.launcher_hotkey == "cmd+space" {
            HubMsg::MenuSwitchToOptSpace.t()
        } else {
            HubMsg::MenuSwitchToCmdSpace.t()
        };
        add_item(switch_title, sel!(onMenuToggleLauncherHotkey:));
        add_item(HubMsg::MenuEditConfig.t(), sel!(onMenuOpenConfig:));
        add_item(HubMsg::MenuResetTabOrder.t(), sel!(onMenuResetTabOrder:));
        add_item(HubMsg::MenuReloadIndex.t(), sel!(onMenuReloadIndex:));

        menu.addItem(&NSMenuItem::separatorItem(mtm));
        let perm_hdr = unsafe {
            NSMenuItem::initWithTitle_action_keyEquivalent(
                mtm.alloc(),
                &NSString::from_str(tachyon_i18n::CommonMsg::Permissions.t()),
                None,
                &NSString::from_str(""),
            )
        };
        perm_hdr.setEnabled(false);
        menu.addItem(&perm_hdr);

        let ax_ok = window_mgr::is_accessibility_trusted();
        let sr_ok = window_mgr::is_screen_recording_granted();
        add_item(
            if ax_ok {
                HubMsg::MenuPermAccessibilityGranted.t()
            } else {
                HubMsg::MenuPermAccessibilityNeeded.t()
            },
            sel!(onMenuOpenAccessibility:),
        );
        add_item(
            if sr_ok {
                HubMsg::MenuPermScreenGranted.t()
            } else {
                HubMsg::MenuPermScreenNeeded.t()
            },
            sel!(onMenuOpenScreenRecording:),
        );
        add_item(
            HubMsg::MenuPermAutomation.t(),
            sel!(onMenuOpenAutomation:),
        );

        menu.addItem(&NSMenuItem::separatorItem(mtm));
        add_item(
            tachyon_i18n::CommonMsg::CheckForUpdates.t(),
            sel!(onMenuCheckForUpdates:),
        );
        add_item(HubMsg::MenuQuitHub.t(), sel!(onMenuQuit:));
        self.ivars().status_item.setMenu(Some(&menu));
    }

    #[allow(dead_code)]
    fn show_permissions_popover_menu(&self, mtm: MainThreadMarker) {
        let menu = NSMenu::new(mtm);
        let add_item = |title: &str, sel_action: Option<Sel>| {
            let mi = unsafe {
                NSMenuItem::initWithTitle_action_keyEquivalent(
                    mtm.alloc(),
                    &NSString::from_str(title),
                    sel_action,
                    &NSString::from_str(""),
                )
            };
            if sel_action.is_some() {
                unsafe { mi.setTarget(Some(self)) };
            } else {
                mi.setEnabled(false);
            }
            menu.addItem(&mi);
        };

        let ax_ok = window_mgr::is_accessibility_trusted();
        let sr_ok = window_mgr::is_screen_recording_granted();
        add_item("macOS Permissions (click to open System Settings)", None);
        menu.addItem(&NSMenuItem::separatorItem(mtm));
        add_item(
            if ax_ok {
                "✓ Accessibility (Snap / Auto-Paste / Scroll) — Granted"
            } else {
                "⚠ Accessibility (Snap / Auto-Paste / Scroll) — Open Settings…"
            },
            Some(sel!(onMenuOpenAccessibility:)),
        );
        add_item(
            if sr_ok {
                "✓ Screen Recording (Screenshots / Scroll) — Granted"
            } else {
                "⚠ Screen Recording (Screenshots / Scroll) — Open Settings…"
            },
            Some(sel!(onMenuOpenScreenRecording:)),
        );
        add_item(
            "→ Automation (Browser Tabs — Optional) — Open Settings…",
            Some(sel!(onMenuOpenAutomation:)),
        );

        if let Some(btn) = self.ivars().footer_perm_btn.borrow().as_ref() {
            let _ = menu.popUpMenuPositioningItem_atLocation_inView(
                None,
                CGPoint::new(0.0, 24.0),
                Some(btn),
            );
        }
    }

    fn handle_main_delivery(&self, payload: MainDelivery) {
        let mtm = MainThreadMarker::from(self);
        match payload {
            MainDelivery::Hotkey(action) => match action {
                HotkeyAction::ToggleLauncher => {
                    self.ivars().paste_back_to_launcher.set(false);
                    if self.ivars().visible.get() && self.ivars().mode.get() == PanelMode::Launcher {
                        self.hide_panel();
                    } else {
                        self.open_panel(mtm, PanelMode::Launcher);
                    }
                }
                HotkeyAction::ToggleClipboard => {
                    if self.ivars().visible.get() && self.ivars().mode.get() == PanelMode::Clipboard {
                        if self.ivars().paste_back_to_launcher.replace(false) {
                            let cat = self.ivars().launcher_return_category.get();
                            let prev_q = self.ivars().launcher_return_query.borrow().clone();
                            self.open_panel_with_category(mtm, PanelMode::Launcher, cat);
                            if !prev_q.is_empty() {
                                self.apply_query_autocomplete(mtm, &prev_q);
                            }
                        } else {
                            self.hide_panel();
                        }
                    } else if self.ivars().visible.get()
                        && self.ivars().mode.get() == PanelMode::Launcher
                        && !self.ivars().showing_output.get()
                    {
                        // User pressed `⇧⌘V` while typing in FeatherHub Launcher -> open Clipboard
                        // text picker and paste the chosen item directly back into the search box!
                        self.ivars().paste_back_to_launcher.set(true);
                        self.ivars()
                            .launcher_return_category
                            .set(self.ivars().category.get());
                        *self.ivars().launcher_return_query.borrow_mut() = self.current_query();
                        self.ivars().drawer_tab.set(DrawerTab::Clipboard);
                        self.open_panel_with_category(
                            mtm,
                            PanelMode::Clipboard,
                            FilterCategory::All,
                        );
                        self.show_toast("Select text to paste into search (Esc to return)");
                    } else {
                        self.ivars().paste_back_to_launcher.set(false);
                        self.open_panel(mtm, PanelMode::Clipboard);
                    }
                }
                HotkeyAction::ToggleTasks => {
                    if self.ivars().visible.get()
                        && self.ivars().mode.get() == PanelMode::Launcher
                        && self.ivars().category.get() == FilterCategory::Tasks
                    {
                        self.hide_panel();
                    } else {
                        self.open_tasks(mtm);
                    }
                }
                HotkeyAction::CaptureArea => {
                    self.start_screenshot_capture(mtm, CaptureKind::Area);
                }
                HotkeyAction::WindowSnap(snap) => {
                    let target_pid = if self.ivars().visible.get() {
                        self.hide_panel();
                        Some(self.ivars().prev_frontmost_pid.get())
                    } else {
                        None
                    };
                    let _ = window_mgr::snap_window(mtm, snap, target_pid);
                }
            },
            MainDelivery::DynamicContext { tabs, windows } => {
                *self.ivars().browser_tabs.borrow_mut() = tabs;
                *self.ivars().app_windows.borrow_mut() = windows;
                self.sync_ipc_snapshot();
                if self.ivars().visible.get() && self.ivars().mode.get() == PanelMode::Launcher {
                    self.refresh_results_and_ui(mtm);
                }
            }
            MainDelivery::ExternalProvidersReloaded(loaded) => {
                *self.ivars().external_activities.borrow_mut() = loaded.items;
                *self.ivars().external_providers.borrow_mut() = loaded.summaries;
                self.sync_ipc_snapshot();
                if self.ivars().visible.get() && self.ivars().mode.get() == PanelMode::Launcher {
                    self.refresh_results_and_ui(mtm);
                }
            }
            MainDelivery::IpcRefreshRequested => {
                let recently = self
                    .ivars()
                    .last_ipc_refresh
                    .get()
                    .map(|t| t.elapsed() < Duration::from_millis(1500))
                    .unwrap_or(false);
                if !recently {
                    self.ivars().last_ipc_refresh.set(Some(Instant::now()));
                    let browsers = browser::running_browsers();
                    let weak_ctrl = SendWeakObj(Weak::new(self));
                    std::thread::spawn(move || {
                        let tabs = browser::fetch_open_browser_tabs(&browsers);
                        let windows = window_mgr::list_running_app_windows();
                        dispatch_to_main(weak_ctrl, MainDelivery::DynamicContext { tabs, windows });
                    });
                }
            }
            MainDelivery::IpcFocusActivity { id, reply_tx } => {
                let res = self.focus_activity_by_id(&id);
                let _ = reply_tx.send(res);
            }
            MainDelivery::DynamicSettingsLoaded(items) => {
                *self.ivars().dynamic_settings.borrow_mut() = items;
                if self.ivars().visible.get() && self.ivars().mode.get() == PanelMode::Launcher {
                    self.refresh_results_and_ui(mtm);
                }
            }
            MainDelivery::TasksLoaded(snap) => {
                self.ivars().task_fetch_in_flight.set(false);
                // Remember currently selected PID so live 1.5s updates don't jump the cursor
                let prev_sel_pid = self
                    .ivars()
                    .task_filtered
                    .borrow()
                    .get(self.ivars().selected_idx.get())
                    .map(|t| t.pid);

                *self.ivars().task_summary.borrow_mut() = snap.summary;
                *self.ivars().task_apps_raw.borrow_mut() = snap.app_entries;
                *self.ivars().task_procs_raw.borrow_mut() = snap.proc_entries;
                *self.ivars().task_prev_sample.borrow_mut() = Some(PrevSampleState {
                    cpu_ticks: snap.cpu_ticks,
                    proc_cpu_ns: snap.proc_cpu_ns,
                    sampled_at: snap.sampled_at,
                });

                if self.ivars().visible.get()
                    && self.ivars().mode.get() == PanelMode::Launcher
                    && self.ivars().category.get() == FilterCategory::Tasks
                {
                    self.update_task_strip();
                    self.refresh_tasks_list_preserving_pid(mtm, prev_sel_pid);
                }
            }
            MainDelivery::DiskBrowseLoaded {
                seq,
                snap,
                is_final,
            } => {
                if seq != self.ivars().disk_scan_seq.get() {
                    return;
                }
                let prev_sel_path = self
                    .ivars()
                    .disk_filtered
                    .borrow()
                    .get(self.ivars().selected_idx.get())
                    .map(|e| e.path.clone());

                if is_final {
                    self.ivars().disk_scanning.set(false);
                    let mut cache = self.ivars().disk_cache.borrow_mut();
                    if cache.len() >= 32 {
                        cache.clear();
                    }
                    cache.insert(snap.root_dir.clone(), (Instant::now(), snap.clone()));
                }
                self.ivars().disk_scanned_bytes.set(snap.scanned_total_bytes);
                self.ivars().disk_scan_ms.set(snap.scan_ms);
                self.ivars().disk_scan_truncated.set(snap.truncated);
                *self.ivars().disk_root.borrow_mut() = snap.root_dir;
                *self.ivars().disk_volume.borrow_mut() = snap.volume;
                *self.ivars().disk_browse_entries.borrow_mut() = snap.entries;
                if self.ivars().visible.get()
                    && self.ivars().mode.get() == PanelMode::Launcher
                    && self.ivars().category.get() == FilterCategory::Disk
                {
                    self.update_disk_strip();
                    self.refresh_disk_list(mtm);
                    if let Some(prev_p) = prev_sel_path {
                        if let Some(pos) = self
                            .ivars()
                            .disk_filtered
                            .borrow()
                            .iter()
                            .position(|e| e.path == prev_p)
                        {
                            self.update_selection(pos);
                        }
                    }
                }
            }
            MainDelivery::DiskSearchLoaded {
                seq,
                query,
                entries,
            } => {
                if seq != self.ivars().disk_search_seq.get() {
                    return;
                }
                self.ivars().disk_search_in_flight.set(false);
                if self.current_query().trim() != query.trim() {
                    return;
                }
                *self.ivars().disk_search_entries.borrow_mut() = entries;
                if self.ivars().visible.get()
                    && self.ivars().mode.get() == PanelMode::Launcher
                    && self.ivars().category.get() == FilterCategory::Disk
                    && self.ivars().disk_mode.get() == DiskViewMode::Files
                {
                    self.update_disk_strip();
                    self.refresh_disk_list(mtm);
                }
            }
            MainDelivery::JobOneShotFinished { title, out } => {
                self.refresh_job_statuses_async(false);
                let trimmed = out.output.trim();
                let line_count = trimmed.lines().count();
                if line_count > 1 || trimmed.chars().count() > 140 {
                    let display_title = if out.success {
                        format!("✓ {title} (exit {})", out.exit_code)
                    } else {
                        format!("✗ {title} (exit {})", out.exit_code)
                    };
                    if !self.ivars().visible.get() || self.ivars().mode.get() != PanelMode::Launcher
                    {
                        self.open_panel(mtm, PanelMode::Launcher);
                    }
                    self.show_script_output(&display_title, trimmed);
                } else {
                    let toast = if trimmed.is_empty() {
                        if out.success {
                            format!("✓ {title} finished")
                        } else {
                            format!("✗ {title} failed (exit {})", out.exit_code)
                        }
                    } else if out.success {
                        format!("✓ {trimmed}")
                    } else {
                        format!("✗ {trimmed} (exit {})", out.exit_code)
                    };
                    if self.ivars().visible.get() {
                        self.show_toast(&toast);
                    }
                }
            }
            MainDelivery::JobStatusesUpdated(statuses) => {
                *self.ivars().job_statuses.borrow_mut() = statuses;
                if self.ivars().visible.get()
                    && self.ivars().mode.get() == PanelMode::Launcher
                    && matches!(
                        self.ivars().category.get(),
                        FilterCategory::Scripts | FilterCategory::All
                    )
                {
                    self.refresh_results_and_ui(mtm);
                }
            }
            MainDelivery::JobActionFinished { toast, statuses } => {
                *self.ivars().job_statuses.borrow_mut() = statuses;
                if self.ivars().visible.get() {
                    self.refresh_results_and_ui(mtm);
                    self.show_toast(&toast);
                }
            }
            MainDelivery::ScreenshotCaptured {
                kind,
                source_app,
                bytes,
            } => {
                self.ivars().screenshot_in_flight.set(false);
                if let Some(png_bytes) = bytes {
                    let shot_id = self
                        .ivars()
                        .shots
                        .borrow_mut()
                        .add_shot(&png_bytes, kind, source_app)
                        .map(|s| s.id);
                    if shot_id.is_some() {
                        self.ivars().last_shot_activity.set(Some(Instant::now()));
                    }
                    self.sync_ipc_snapshot();
                    self.open_screenshot_editor(mtm, png_bytes, shot_id);
                }
            }
            MainDelivery::ScrollCaptured { source_app, bytes } => {
                self.ivars().screenshot_in_flight.set(false);
                if let Some(png_bytes) = bytes {
                    let shot_id = self
                        .ivars()
                        .shots
                        .borrow_mut()
                        .add_shot(&png_bytes, CaptureKind::Area, source_app)
                        .map(|s| s.id);
                    if shot_id.is_some() {
                        self.ivars().last_shot_activity.set(Some(Instant::now()));
                    }
                    self.sync_ipc_snapshot();
                    self.open_screenshot_editor(mtm, png_bytes, shot_id);
                }
            }
            MainDelivery::ShotOcrFinished { result } => match result {
                Ok(text) => {
                    let trimmed = text.trim();
                    if trimmed.is_empty() {
                        self.show_toast("OCR: No text detected");
                    } else {
                        self.ivars().clipboard.borrow_mut().copy_plain_text(trimmed);
                        self.ivars()
                            .last_clipboard_activity
                            .set(Some(Instant::now()));
                        let lines = trimmed.lines().count();
                        self.show_toast(&format!(
                            "✓ OCR copied ({lines} {})",
                            if lines == 1 { "line" } else { "lines" }
                        ));
                    }
                }
                Err(err) => self.show_toast(&format!("OCR failed: {err}")),
            },
            MainDelivery::InboxCaptureArrived(media) => {
                let source_app = self.frontmost_app_name();
                match media {
                    InboxMedia::Image(path) => {
                        let ingested = self
                            .ivars()
                            .shots
                            .borrow_mut()
                            .ingest_image_from_inbox(&path, source_app);
                        if let Some((item, png_bytes)) = ingested {
                            self.ivars().last_shot_activity.set(Some(Instant::now()));
                            self.sync_ipc_snapshot();
                            self.hide_panel_only();
                            self.open_screenshot_editor(mtm, png_bytes, Some(item.id));
                        }
                    }
                    InboxMedia::Video(path) => {
                        let ingested = self
                            .ivars()
                            .shots
                            .borrow_mut()
                            .ingest_video_from_inbox(&path, source_app);
                        if let Some((item, meta)) = ingested {
                            self.ivars().last_shot_activity.set(Some(Instant::now()));
                            self.sync_ipc_snapshot();
                            self.hide_panel_only();
                            self.open_recording_editor(mtm, item, meta);
                        }
                    }
                }
            }
            MainDelivery::SemanticBoosts { query, boosts } => {
                if !self.ivars().visible.get() || self.ivars().mode.get() != PanelMode::Launcher {
                    return;
                }
                let cur_q = self.current_query();
                if cur_q.trim() == query.trim() && !boosts.is_empty() {
                    *self.ivars().semantic_boosts.borrow_mut() = boosts;
                    self.refresh_results_and_ui(mtm);
                }
            }
        }
    }

    fn remember_frontmost_app(&self) {
        let self_pid = std::process::id() as i32;
        if let Some(app) = NSWorkspace::sharedWorkspace().frontmostApplication() {
            let pid = app.processIdentifier();
            if pid > 0 && pid != self_pid {
                self.ivars().prev_frontmost_pid.set(pid);
            }
        }
    }

    fn preferred_drawer_tab(&self) -> DrawerTab {
        let cb = self.ivars().clipboard.borrow();
        let shots = self.ivars().shots.borrow();
        let latest_clip_unix = cb.items.iter().map(|i| i.copied_at_unix).max();
        let latest_shot_unix = shots.items.iter().map(|s| s.created_at_unix).max();
        choose_default_drawer_tab(
            self.ivars().last_clipboard_activity.get(),
            self.ivars().last_shot_activity.get(),
            latest_clip_unix,
            latest_shot_unix,
            !shots.items.is_empty(),
            !cb.items.is_empty(),
        )
    }

    fn open_panel(&self, mtm: MainThreadMarker, mode: PanelMode) {
        if mode == PanelMode::Clipboard {
            self.poll_pasteboard_and_route(mtm);
            let _ = self.ivars().shots.borrow_mut().purge_expired();
            self.ivars().drawer_tab.set(self.preferred_drawer_tab());
        }
        self.open_panel_with_category(mtm, mode, FilterCategory::All);
    }

    fn open_shots_drawer(&self, mtm: MainThreadMarker) {
        self.ivars().drawer_tab.set(DrawerTab::Shots);
        self.open_panel_with_category(mtm, PanelMode::Clipboard, FilterCategory::All);
    }

    fn is_clipboard_view(&self) -> bool {
        self.ivars().mode.get() == PanelMode::Clipboard
            || (self.ivars().mode.get() == PanelMode::Launcher
                && self.ivars().category.get() == FilterCategory::Clipboard)
    }

    fn is_shots_view(&self) -> bool {
        self.is_clipboard_view() && self.ivars().drawer_tab.get() == DrawerTab::Shots
    }

    fn sync_shots_control_strip(
        &self,
        handoff_slot: &RefCell<Option<Retained<CastPillButton>>>,
        ret_slot: &RefCell<Option<Retained<CastPillButton>>>,
        scroll_slot: &RefCell<Option<Retained<CastPillButton>>>,
        cap_slot: &RefCell<Option<Retained<CastPillButton>>>,
        visible: bool,
        bar_w: f64,
    ) {
        if let Some(hb) = handoff_slot.borrow().as_ref() {
            hb.setHidden(!visible);
            hb.setFrame(CGRect::new(
                CGPoint::new(bar_w - SHOTS_CONTROLS_W, 3.0),
                CGSize::new(72.0, 22.0),
            ));
            let on = self.ivars().config.borrow().capture_macos_handoff;
            hb.set_selected(on);
            hb.setTitle(&NSString::from_str(if on { "⌘⇧5 ON" } else { "⌘⇧5 OFF" }));
            let tint = if on {
                NSColor::colorWithSRGBRed_green_blue_alpha(0.38, 0.94, 0.92, 0.98)
            } else {
                NSColor::colorWithCalibratedWhite_alpha(1.0, 0.48)
            };
            hb.setContentTintColor(Some(&tint));
        }
        if let Some(rb) = ret_slot.borrow().as_ref() {
            rb.setHidden(!visible);
            rb.setFrame(CGRect::new(
                CGPoint::new(bar_w - 166.0, 3.0),
                CGSize::new(78.0, 22.0),
            ));
            let ttl_lbl =
                config::format_retention_label(self.ivars().config.borrow().screenshot_retention_hours);
            rb.setTitle(&NSString::from_str(&format!("Auto-del {ttl_lbl}")));
        }
        if let Some(sb) = scroll_slot.borrow().as_ref() {
            sb.setHidden(!visible);
            sb.setFrame(CGRect::new(
                CGPoint::new(bar_w - 84.0, 3.0),
                CGSize::new(26.0, 22.0),
            ));
        }
        if let Some(cb) = cap_slot.borrow().as_ref() {
            cb.setHidden(!visible);
            cb.setFrame(CGRect::new(
                CGPoint::new(bar_w - 54.0, 3.0),
                CGSize::new(54.0, 22.0),
            ));
        }
    }

    fn select_drawer_tab(&self, mtm: MainThreadMarker, tab: DrawerTab) {
        if !self.is_clipboard_view() {
            return;
        }
        self.ivars().drawer_tab.set(tab);
        if self.ivars().mode.get() == PanelMode::Launcher {
            self.ivars().context_sub.set(match tab {
                DrawerTab::Clipboard => ContextSubTab::Clipboard,
                DrawerTab::Shots => ContextSubTab::Shots,
            });
        }
        self.ivars().selected_idx.set(0);
        if tab == DrawerTab::Shots {
            let _ = self.ivars().shots.borrow_mut().purge_expired();
        }
        let cur_mode = self.ivars().mode.get();
        self.layout_for_mode(mtm, cur_mode, false);
        self.sync_drawer_tab_highlights();
        self.refresh_results_and_ui(mtm);
    }

    fn select_jobs_sub_filter(&self, mtm: MainThreadMarker, sub: JobSubFilter) {
        if self.ivars().mode.get() != PanelMode::Launcher
            || self.ivars().category.get() != FilterCategory::Scripts
        {
            return;
        }
        self.ivars().job_sub_filter.set(sub);
        self.ivars().selected_idx.set(0);
        self.sync_jobs_subtab_highlights();
        self.refresh_results_and_ui(mtm);
    }

    fn sync_jobs_subtab_highlights(&self) {
        let active = self.ivars().job_sub_filter.get();
        let jobs = self.ivars().jobs_list.borrow();
        let mut x = 0.0f64;
        for (sub, btn) in self.ivars().jobs_subtab_buttons.borrow().iter() {
            let is_sel = *sub == active;
            let count = jobs.iter().filter(|j| sub.matches(j.kind)).count();
            let title = if count > 0 {
                format!("{} ({count})", sub.label())
            } else {
                sub.label().to_string()
            };
            btn.setTitle(&NSString::from_str(&title));
            let w = (title.chars().count() as f64 * 6.0 + 16.0).clamp(38.0, 96.0);
            btn.setFrame(CGRect::new(CGPoint::new(x, 3.0), CGSize::new(w, 22.0)));
            x += w + 4.0;
            btn.set_selected(is_sel);
            let tint = if is_sel {
                NSColor::whiteColor()
            } else {
                NSColor::colorWithCalibratedWhite_alpha(1.0, 0.58)
            };
            btn.setContentTintColor(Some(&tint));
        }
    }

    fn sync_context_subtab_highlights(&self) {
        let active = self.ivars().context_sub.get();
        let count_act = self.ivars().browser_tabs.borrow().len()
            + self.ivars().app_windows.borrow().len()
            + self.ivars().external_activities.borrow().len();
        let count_cb = self.ivars().clipboard.borrow().items.len();
        let count_shots = self.ivars().shots.borrow().items.len();
        let mut x = 0.0f64;
        for (sub, btn) in self.ivars().context_subtab_buttons.borrow().iter() {
            let is_sel = *sub == active;
            let count = match sub {
                ContextSubTab::Activity => count_act,
                ContextSubTab::Clipboard => count_cb,
                ContextSubTab::Shots => count_shots,
            };
            let title = format_context_subtab_title(*sub, count);
            btn.setTitle(&NSString::from_str(&title));
            let w = context_subtab_pill_width(&title);
            btn.setFrame(CGRect::new(CGPoint::new(x, 3.0), CGSize::new(w, 22.0)));
            x += w + CONTEXT_SUBTAB_GAP;
            btn.set_selected(is_sel);
            let tint = if is_sel {
                NSColor::whiteColor()
            } else {
                NSColor::colorWithCalibratedWhite_alpha(1.0, 0.58)
            };
            btn.setContentTintColor(Some(&tint));
        }
    }

    fn sync_system_subtab_highlights(&self) {
        let active = self.ivars().system_sub.get();
        let mut x = 0.0f64;
        for (sub, btn) in self.ivars().system_subtab_buttons.borrow().iter() {
            let is_sel = *sub == active;
            let w = system_subtab_pill_width(*sub);
            btn.setFrame(CGRect::new(CGPoint::new(x, 3.0), CGSize::new(w, 22.0)));
            x += w + SYSTEM_SUBTAB_GAP;
            btn.set_selected(is_sel);
            let tint = if is_sel {
                NSColor::whiteColor()
            } else {
                NSColor::colorWithCalibratedWhite_alpha(1.0, 0.58)
            };
            btn.setContentTintColor(Some(&tint));
        }
    }

    fn sync_drawer_tab_highlights(&self) {
        let active = self.ivars().drawer_tab.get();
        let count_shots = self.ivars().shots.borrow().items.len();
        if let Some(btn) = self.ivars().drawer_cb_btn.borrow().as_ref() {
            let is_sel = active == DrawerTab::Clipboard;
            btn.set_selected(is_sel);
            let tint = if is_sel {
                NSColor::whiteColor()
            } else {
                NSColor::colorWithCalibratedWhite_alpha(1.0, 0.58)
            };
            btn.setContentTintColor(Some(&tint));
        }
        let mut shots_right = 140.0;
        if let Some(btn) = self.ivars().drawer_shots_btn.borrow().as_ref() {
            let is_sel = active == DrawerTab::Shots;
            btn.set_selected(is_sel);
            let title = if count_shots > 0 {
                format!("Shots ({count_shots})")
            } else {
                "Shots".to_string()
            };
            btn.setTitle(&NSString::from_str(&title));
            let w = (title.len() as f64 * 6.4 + 18.0).clamp(56.0, 88.0);
            btn.setFrame(CGRect::new(CGPoint::new(78.0, 3.0), CGSize::new(w, 22.0)));
            shots_right = 78.0 + w;
            let tint = if is_sel {
                NSColor::whiteColor()
            } else {
                NSColor::colorWithCalibratedWhite_alpha(1.0, 0.58)
            };
            btn.setContentTintColor(Some(&tint));
        }
        if let Some(hint) = self.ivars().drawer_switch_hint_lbl.borrow().as_ref() {
            let drawer_w = self
                .ivars()
                .drawer_tabs_container
                .borrow()
                .as_ref()
                .map(|c| c.frame().size.width)
                .unwrap_or(CLIPBOARD_W - 28.0);
            if active == DrawerTab::Shots {
                // Narrow drawer in Shots view: right-side Shot controls occupy the bar -> hide hint to avoid crowding
                hint.setHidden(true);
            } else {
                hint.setHidden(false);
                hint.setStringValue(&NSString::from_str("Tab / ⌘G"));
                hint.setAlignment(NSTextAlignment::Right);
                hint.setFrame(CGRect::new(
                    CGPoint::new((drawer_w - 86.0).max(shots_right + 8.0), 6.0),
                    CGSize::new(86.0, 15.0),
                ));
            }
        }
        self.sync_context_subtab_highlights();
    }

    fn ensure_inbox_watcher_started(&self) {
        let weak_for_inbox = SendWeakObj(Weak::new(self));
        capture_inbox::start_inbox_watcher(move |media| {
            dispatch_to_main(weak_for_inbox.clone(), MainDelivery::InboxCaptureArrived(media));
        });
    }

    fn toggle_macos_capture_handoff(&self, mtm: MainThreadMarker) {
        let next = {
            let mut cfg = self.ivars().config.borrow_mut();
            cfg.capture_macos_handoff = !cfg.capture_macos_handoff;
            cfg.save();
            cfg.capture_macos_handoff
        };
        let res = capture_inbox::apply_macos_capture_handoff(next);
        if next {
            self.ensure_inbox_watcher_started();
        }
        self.rebuild_status_menu(mtm);
        if self.ivars().visible.get() && self.is_clipboard_view() {
            let cur_mode = self.ivars().mode.get();
            self.layout_for_mode(mtm, cur_mode, false);
            self.refresh_results_and_ui(mtm);
        }
        match res {
            Ok(()) => self.show_toast(if next {
                "✓ ⌘⇧5 / ⌘⇧4 intercept ON"
            } else {
                "⌘⇧5 / ⌘⇧4 intercept OFF (Desktop restored)"
            }),
            Err(e) => self.show_toast(&e),
        }
    }

    fn poll_pasteboard_and_route(&self, mtm: MainThreadMarker) {
        let ev = self.ivars().clipboard.borrow_mut().poll_pasteboard();
        match ev {
            PasteboardPollEvent::None => {}
            PasteboardPollEvent::TextChanged => {
                self.ivars()
                    .last_clipboard_activity
                    .set(Some(Instant::now()));
                self.sync_ipc_snapshot();
                if self.ivars().visible.get() {
                    self.refresh_results_and_ui(mtm);
                }
            }
            PasteboardPollEvent::ExternalImage {
                png_bytes,
                source_app,
            } => {
                let added = self
                    .ivars()
                    .shots
                    .borrow_mut()
                    .add_shot(&png_bytes, CaptureKind::Clipboard, source_app);
                if added.is_some() {
                    self.ivars().last_shot_activity.set(Some(Instant::now()));
                }
                self.sync_ipc_snapshot();
                if self.ivars().visible.get() {
                    self.sync_drawer_tab_highlights();
                    if self.is_shots_view() {
                        self.refresh_results_and_ui(mtm);
                    }
                }
            }
        }
    }

    fn cycle_shots_retention(&self, mtm: MainThreadMarker) {
        let next_hours = {
            let mut cfg = self.ivars().config.borrow_mut();
            let next = config::cycle_retention_hours(cfg.screenshot_retention_hours);
            cfg.screenshot_retention_hours = next;
            cfg.save();
            next
        };
        let ttl_lbl = config::format_retention_label(next_hours);
        let purged = self.ivars().shots.borrow_mut().set_retention_hours(next_hours);
        let cur_mode = self.ivars().mode.get();
        self.layout_for_mode(mtm, cur_mode, false);
        self.sync_drawer_tab_highlights();
        self.refresh_results_and_ui(mtm);
        self.rebuild_status_menu(mtm);
        if purged > 0 {
            self.show_toast(&format!("Auto-delete: {ttl_lbl} (purged {purged})"));
        } else {
            self.show_toast(&format!("Auto-delete unpinned after {ttl_lbl}"));
        }
    }

    fn open_tasks(&self, mtm: MainThreadMarker) {
        self.open_panel_with_category(mtm, PanelMode::Launcher, FilterCategory::Tasks);
    }

    fn open_disk_explorer(&self, mtm: MainThreadMarker) {
        self.open_panel_with_category(mtm, PanelMode::Launcher, FilterCategory::Disk);
    }

    fn open_panel_with_category(&self, mtm: MainThreadMarker, mode: PanelMode, initial_cat: FilterCategory) {
        let was_visible = self.ivars().visible.get();
        let prev_mode = self.ivars().mode.get();
        if !was_visible {
            self.remember_frontmost_app();
        }
        // Poll clipboard right as we open so any just-copied text/image appears immediately
        self.poll_pasteboard_and_route(mtm);
        if mode == PanelMode::Clipboard && self.ivars().drawer_tab.get() == DrawerTab::Shots {
            let _ = self.ivars().shots.borrow_mut().purge_expired();
        }

        self.ivars().mode.set(mode);
        let eff_cat = if mode == PanelMode::Launcher {
            initial_cat
        } else {
            FilterCategory::All
        };
        self.ivars().category.set(eff_cat);
        if mode == PanelMode::Launcher {
            match eff_cat {
                FilterCategory::Activity => {
                    self.ivars().context_sub.set(ContextSubTab::Activity);
                }
                FilterCategory::Clipboard => {
                    self.ivars().context_sub.set(match self.ivars().drawer_tab.get() {
                        DrawerTab::Clipboard => ContextSubTab::Clipboard,
                        DrawerTab::Shots => ContextSubTab::Shots,
                    });
                }
                other => {
                    if let Some(sub) = SystemSubTab::from_category(other) {
                        self.ivars().system_sub.set(sub);
                    }
                }
            }
        }
        self.ivars().selected_idx.set(0);
        self.ivars().last_search_edit_at.set(None);
        self.ivars().semantic_boosts.borrow_mut().clear();
        self.exit_arg_prompt(mtm);
        self.dismiss_kill_confirmation(false);
        self.hide_script_output();
        if let Some(f) = self.ivars().search_field.borrow().as_ref() {
            f.setStringValue(&NSString::from_str(""));
        }

        self.layout_for_mode(mtm, mode, !was_visible || prev_mode != mode);
        self.rebuild_status_menu(mtm);
        self.sync_pill_highlights();
        self.sync_drawer_tab_highlights();
        self.sync_jobs_subtab_highlights();
        self.sync_context_subtab_highlights();
        self.sync_system_subtab_highlights();
        self.refresh_results_and_ui(mtm);

        self.ivars().visible.set(true);
        self.ivars().panel.makeKeyAndOrderFront(None);
        NSApplication::sharedApplication(mtm).activate();
        self.focus_search_field();
        self.start_monitors();

        if mode == PanelMode::Launcher && initial_cat == FilterCategory::Tasks {
            self.update_task_strip();
            self.trigger_task_snapshot();
            self.start_task_timer();
        } else {
            self.stop_task_timer();
        }

        if mode == PanelMode::Launcher && initial_cat == FilterCategory::Disk {
            self.enter_disk_tab(mtm);
        } else {
            self.cancel_disk_scan();
        }

        // Refresh open Safari/Chrome tabs & app windows asynchronously (~60ms, zero open lag!)
        if mode == PanelMode::Launcher
            && initial_cat != FilterCategory::Tasks
            && initial_cat != FilterCategory::Disk
        {
            let browsers = browser::running_browsers();
            let weak_ctrl = SendWeakObj(Weak::new(self));
            std::thread::spawn(move || {
                let tabs = browser::fetch_open_browser_tabs(&browsers);
                let windows = window_mgr::list_running_app_windows();
                dispatch_to_main(weak_ctrl, MainDelivery::DynamicContext { tabs, windows });
            });
            // Refresh live job statuses (with batched port probe) asynchronously on Launcher open
            if matches!(initial_cat, FilterCategory::Scripts | FilterCategory::All) {
                self.refresh_job_statuses_async(true);
            }
        }
    }

    fn select_domain(&self, mtm: MainThreadMarker, domain: TopDomain) {
        if self.ivars().mode.get() != PanelMode::Launcher {
            return;
        }
        match domain {
            TopDomain::All => {
                self.select_category_with_drawer_override(mtm, FilterCategory::All, None)
            }
            TopDomain::Services => {
                self.select_category_with_drawer_override(mtm, FilterCategory::Scripts, None)
            }
            TopDomain::Context => self.select_context_sub(mtm, self.ivars().context_sub.get()),
            TopDomain::System => self.select_system_sub(mtm, self.ivars().system_sub.get()),
        }
    }

    fn select_context_sub(&self, mtm: MainThreadMarker, sub: ContextSubTab) {
        if self.ivars().mode.get() != PanelMode::Launcher {
            return;
        }
        self.ivars().context_sub.set(sub);
        match sub {
            ContextSubTab::Activity => {
                self.select_category_with_drawer_override(mtm, FilterCategory::Activity, None)
            }
            ContextSubTab::Clipboard => self.select_category_with_drawer_override(
                mtm,
                FilterCategory::Clipboard,
                Some(DrawerTab::Clipboard),
            ),
            ContextSubTab::Shots => self.select_category_with_drawer_override(
                mtm,
                FilterCategory::Clipboard,
                Some(DrawerTab::Shots),
            ),
        }
    }

    fn select_system_sub(&self, mtm: MainThreadMarker, sub: SystemSubTab) {
        if self.ivars().mode.get() != PanelMode::Launcher {
            return;
        }
        self.ivars().system_sub.set(sub);
        self.select_category_with_drawer_override(mtm, sub.to_category(), None);
    }

    fn select_category(&self, mtm: MainThreadMarker, cat: FilterCategory) {
        self.select_category_with_drawer_override(mtm, cat, None);
    }

    fn select_category_with_drawer_override(
        &self,
        mtm: MainThreadMarker,
        cat: FilterCategory,
        explicit_drawer: Option<DrawerTab>,
    ) {
        if self.ivars().mode.get() != PanelMode::Launcher {
            return;
        }
        let prev_cat = self.ivars().category.get();
        let prev_drawer = self.ivars().drawer_tab.get();
        let was_tasks = prev_cat == FilterCategory::Tasks;
        let is_tasks = cat == FilterCategory::Tasks;
        let was_disk = prev_cat == FilterCategory::Disk;
        let is_disk = cat == FilterCategory::Disk;
        let was_cb = prev_cat == FilterCategory::Clipboard;
        let is_cb = cat == FilterCategory::Clipboard;
        let is_jobs = cat == FilterCategory::Scripts;

        self.ivars().category.set(cat);
        self.ivars().selected_idx.set(0);

        match cat {
            FilterCategory::Activity => {
                self.ivars().context_sub.set(ContextSubTab::Activity);
            }
            FilterCategory::Clipboard => {
                if let Some(dt) = explicit_drawer {
                    self.ivars().drawer_tab.set(dt);
                    self.ivars().context_sub.set(match dt {
                        DrawerTab::Clipboard => ContextSubTab::Clipboard,
                        DrawerTab::Shots => ContextSubTab::Shots,
                    });
                    if !was_cb {
                        self.poll_pasteboard_and_route(mtm);
                        let _ = self.ivars().shots.borrow_mut().purge_expired();
                    }
                } else {
                    if !was_cb {
                        self.poll_pasteboard_and_route(mtm);
                        let _ = self.ivars().shots.borrow_mut().purge_expired();
                    }
                    let next_dt = match self.ivars().context_sub.get() {
                        ContextSubTab::Clipboard => DrawerTab::Clipboard,
                        ContextSubTab::Shots => DrawerTab::Shots,
                        ContextSubTab::Activity => self.preferred_drawer_tab(),
                    };
                    self.ivars().drawer_tab.set(next_dt);
                    self.ivars().context_sub.set(match next_dt {
                        DrawerTab::Clipboard => ContextSubTab::Clipboard,
                        DrawerTab::Shots => ContextSubTab::Shots,
                    });
                }
            }
            other => {
                if let Some(sub) = SystemSubTab::from_category(other) {
                    self.ivars().system_sub.set(sub);
                }
            }
        }

        let next_drawer = self.ivars().drawer_tab.get();
        self.sync_pill_highlights();
        if prev_cat != cat || prev_drawer != next_drawer {
            self.layout_for_mode(mtm, PanelMode::Launcher, false);
        }
        if is_jobs {
            self.sync_jobs_subtab_highlights();
            self.refresh_job_statuses_async(true);
        }
        if cat.top_domain() == TopDomain::Context {
            if is_cb && was_cb {
                self.poll_pasteboard_and_route(mtm);
            }
            if is_cb && next_drawer == DrawerTab::Shots {
                let _ = self.ivars().shots.borrow_mut().purge_expired();
            }
            self.sync_context_subtab_highlights();
        }
        if cat.top_domain() == TopDomain::System {
            self.sync_system_subtab_highlights();
        }
        if is_tasks {
            self.update_task_strip();
            self.trigger_task_snapshot();
            self.start_task_timer();
        } else {
            self.stop_task_timer();
            if (was_tasks || was_disk) && !is_disk && self.ivars().browser_tabs.borrow().is_empty() {
                let browsers = browser::running_browsers();
                let weak_ctrl = SendWeakObj(Weak::new(self));
                std::thread::spawn(move || {
                    let tabs = browser::fetch_open_browser_tabs(&browsers);
                    let windows = window_mgr::list_running_app_windows();
                    dispatch_to_main(weak_ctrl, MainDelivery::DynamicContext { tabs, windows });
                });
            }
        }
        if is_disk {
            self.enter_disk_tab(mtm);
        } else if was_disk {
            self.cancel_disk_scan();
        }
        self.refresh_results_and_ui(mtm);
    }

    fn enter_disk_tab(&self, mtm: MainThreadMarker) {
        let root = self.ivars().disk_root.borrow().clone();
        *self.ivars().disk_volume.borrow_mut() = disk_mgr::query_volume_summary(&root);
        self.update_disk_strip();
        match self.ivars().disk_mode.get() {
            DiskViewMode::Browse => {
                if self.ivars().disk_browse_entries.borrow().is_empty() {
                    self.trigger_disk_browse(root);
                } else {
                    self.refresh_disk_list(mtm);
                }
            }
            DiskViewMode::Files => {
                self.trigger_disk_file_search(false);
            }
        }
    }

    fn cancel_disk_scan(&self) {
        self.ivars()
            .disk_scan_cancel
            .borrow()
            .store(true, Ordering::Relaxed);
        self.ivars().disk_scanning.set(false);
        self.ivars().disk_search_in_flight.set(false);
    }

    fn ordered_domains(&self) -> Vec<TopDomain> {
        let order = self.ivars().top_domain_order.borrow();
        if order.is_empty() {
            TopDomain::all_domains().to_vec()
        } else {
            order.clone()
        }
    }

    fn relayout_domain_pills(&self) {
        let mut x = 0.0f64;
        for (domain, btn) in self.ivars().pill_buttons.borrow().iter() {
            let w = domain_pill_width(*domain);
            btn.setFrame(CGRect::new(CGPoint::new(x, 3.0), CGSize::new(w, 22.0)));
            x += w + DOMAIN_PILL_GAP;
        }
    }

    fn apply_domain_order(&self, desired: &[TopDomain]) {
        *self.ivars().top_domain_order.borrow_mut() = desired.to_vec();
        let mut pills = self.ivars().pill_buttons.borrow_mut();
        pills.sort_by_key(|(domain, _)| {
            desired
                .iter()
                .position(|d| d == domain)
                .unwrap_or(usize::MAX)
        });
        drop(pills);
        self.relayout_domain_pills();
    }

    fn trigger_disk_browse(&self, dir: PathBuf) {
        self.trigger_disk_browse_opts(dir, false);
    }

    fn trigger_disk_browse_opts(&self, dir: PathBuf, force_rescan: bool) {
        self.cancel_disk_scan();
        let seq = self.ivars().disk_scan_seq.get().wrapping_add(1);
        self.ivars().disk_scan_seq.set(seq);
        *self.ivars().disk_root.borrow_mut() = dir.clone();
        *self.ivars().disk_volume.borrow_mut() = disk_mgr::query_volume_summary(&dir);

        // Instant 0ms cache hit when re-visiting a recently scanned folder (< 120s)!
        if !force_rescan {
            let cached_opt = self
                .ivars()
                .disk_cache
                .borrow()
                .get(&dir)
                .filter(|(ts, _)| ts.elapsed() < Duration::from_secs(120))
                .map(|(_, snap)| snap.clone());
            if let Some(snap) = cached_opt {
                self.ivars().disk_scanning.set(false);
                self.ivars().disk_scanned_bytes.set(snap.scanned_total_bytes);
                self.ivars().disk_scan_ms.set(snap.scan_ms);
                self.ivars().disk_scan_truncated.set(snap.truncated);
                *self.ivars().disk_volume.borrow_mut() = snap.volume;
                *self.ivars().disk_browse_entries.borrow_mut() = snap.entries;
                self.update_disk_strip();
                return;
            }
        }

        let cancel = Arc::new(AtomicBool::new(false));
        *self.ivars().disk_scan_cancel.borrow_mut() = Arc::clone(&cancel);
        self.ivars().disk_scanning.set(true);
        self.ivars().disk_scanned_bytes.set(0);
        self.update_disk_strip();

        let weak_ctrl = SendWeakObj(Weak::new(self));
        std::thread::spawn(move || {
            let weak_prog = weak_ctrl.clone();
            let cancel_prog = Arc::clone(&cancel);
            let snap = disk_mgr::scan_directory_sizes_streaming(&dir, &cancel, move |partial| {
                if !cancel_prog.load(Ordering::Relaxed) {
                    dispatch_to_main(
                        weak_prog.clone(),
                        MainDelivery::DiskBrowseLoaded {
                            seq,
                            snap: partial,
                            is_final: false,
                        },
                    );
                }
            });
            if !cancel.load(Ordering::Relaxed) {
                dispatch_to_main(
                    weak_ctrl,
                    MainDelivery::DiskBrowseLoaded {
                        seq,
                        snap,
                        is_final: true,
                    },
                );
            }
        });
    }

    fn trigger_disk_file_search(&self, debounce: bool) {
        let seq = self.ivars().disk_search_seq.get().wrapping_add(1);
        self.ivars().disk_search_seq.set(seq);
        let root = self.ivars().disk_root.borrow().clone();
        let query = self.current_query();
        let sort_by = self.ivars().disk_sort.get();
        self.ivars().disk_search_in_flight.set(true);
        self.update_disk_strip();

        let weak_ctrl = SendWeakObj(Weak::new(self));
        std::thread::spawn(move || {
            if debounce {
                std::thread::sleep(Duration::from_millis(180));
            }
            let entries = disk_mgr::search_files_with_sizes(&root, &query, sort_by, 80);
            dispatch_to_main(
                weak_ctrl,
                MainDelivery::DiskSearchLoaded {
                    seq,
                    query,
                    entries,
                },
            );
        });
    }

    fn navigate_disk_to(&self, mtm: MainThreadMarker, target: PathBuf) {
        if !target.is_dir() {
            self.show_toast("Folder not accessible");
            return;
        }
        if let Some(f) = self.ivars().search_field.borrow().as_ref() {
            f.setStringValue(&NSString::from_str(""));
        }
        self.ivars().selected_idx.set(0);
        self.ivars().disk_browse_entries.borrow_mut().clear();
        if self.ivars().disk_mode.get() == DiskViewMode::Files {
            *self.ivars().disk_root.borrow_mut() = target;
            self.layout_for_mode(mtm, PanelMode::Launcher, false);
            self.update_disk_strip();
            self.trigger_disk_file_search(false);
        } else {
            self.layout_for_mode(mtm, PanelMode::Launcher, false);
            self.trigger_disk_browse(target);
            self.refresh_disk_list(mtm);
        }
    }

    fn navigate_disk_up(&self, mtm: MainThreadMarker) {
        let parent_opt = self.ivars().disk_root.borrow().parent().map(PathBuf::from);
        let Some(parent) = parent_opt else {
            self.show_toast("At filesystem root /");
            return;
        };
        self.ivars().disk_mode.set(DiskViewMode::Browse);
        self.navigate_disk_to(mtm, parent);
    }

    fn focus_disk_path_jump(&self, mtm: MainThreadMarker) {
        let root = self.ivars().disk_root.borrow().clone();
        let compact = disk_mgr::compact_display_path(&root);
        let prefill = if compact.ends_with('/') {
            compact
        } else {
            format!("{compact}/")
        };
        if let Some(f) = self.ivars().search_field.borrow().as_ref() {
            f.setStringValue(&NSString::from_str(&prefill));
        }
        self.focus_search_field();
        self.ivars().selected_idx.set(0);
        self.refresh_disk_list(mtm);
    }

    fn show_disk_places_menu(&self, mtm: MainThreadMarker, anchor: Option<&NSView>) {
        let cur_root = self.ivars().disk_root.borrow().clone();
        let menu = NSMenu::new(mtm);
        let mut paths: Vec<PathBuf> = Vec::new();

        let add_header = |title: &str| {
            let mi = unsafe {
                NSMenuItem::initWithTitle_action_keyEquivalent(
                    mtm.alloc(),
                    &NSString::from_str(title),
                    None,
                    &NSString::from_str(""),
                )
            };
            mi.setEnabled(false);
            menu.addItem(&mi);
        };

        let mut add_jump = |title: &str, path: PathBuf, checked: bool| {
            let idx = paths.len() as isize;
            paths.push(path);
            let mi = unsafe {
                NSMenuItem::initWithTitle_action_keyEquivalent(
                    mtm.alloc(),
                    &NSString::from_str(title),
                    Some(sel!(onDiskMenuJump:)),
                    &NSString::from_str(""),
                )
            };
            mi.setTag(idx);
            if checked {
                mi.setState(1);
            }
            unsafe { mi.setTarget(Some(self)) };
            menu.addItem(&mi);
        };

        add_header("Quick Locations");
        for (label, path) in disk_mgr::disk_quick_locations() {
            let is_cur = path == cur_root;
            add_jump(&label, path, is_cur);
        }

        // Parent hierarchy for quick jump upward when nested below `/`
        let mut ancestors: Vec<PathBuf> = Vec::new();
        let mut cursor = cur_root.parent();
        while let Some(p) = cursor {
            ancestors.push(p.to_path_buf());
            cursor = p.parent();
        }
        if !ancestors.is_empty() {
            menu.addItem(&NSMenuItem::separatorItem(mtm));
            add_header("Parent Folders");
            for anc in ancestors {
                let label = format!("↑  {}", disk_mgr::compact_display_path(&anc));
                add_jump(&label, anc, false);
            }
        }

        menu.addItem(&NSMenuItem::separatorItem(mtm));
        let add_action = |title: &str, act: Sel| {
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
        add_action("Choose Folder…", sel!(onDiskMenuChooseFolder:));
        add_action("Open Folder in Finder", sel!(onDiskMenuRevealCurrent:));
        add_action("Copy Full Path", sel!(onDiskMenuCopyCurrentPath:));

        *self.ivars().disk_menu_paths.borrow_mut() = paths;

        if let Some(v) = anchor {
            let _ = menu.popUpMenuPositioningItem_atLocation_inView(
                None,
                CGPoint::new(0.0, -4.0),
                Some(v),
            );
        } else if let Some(v) = self.ivars().disk_crumb_box.borrow().clone() {
            let _ = menu.popUpMenuPositioningItem_atLocation_inView(
                None,
                CGPoint::new(0.0, 2.0),
                Some(&v),
            );
        }
    }

    fn show_disk_overflow_menu(&self, mtm: MainThreadMarker, anchor: Option<&NSView>) {
        let hidden = self.ivars().disk_overflow_crumbs.borrow().clone();
        if hidden.is_empty() {
            return;
        }
        let menu = NSMenu::new(mtm);
        let mut paths: Vec<PathBuf> = Vec::new();
        for crumb in hidden {
            let idx = paths.len() as isize;
            paths.push(crumb.path.clone());
            let title = format!("{}  ({})", crumb.label, disk_mgr::compact_display_path(&crumb.path));
            let mi = unsafe {
                NSMenuItem::initWithTitle_action_keyEquivalent(
                    mtm.alloc(),
                    &NSString::from_str(&title),
                    Some(sel!(onDiskMenuJump:)),
                    &NSString::from_str(""),
                )
            };
            mi.setTag(idx);
            unsafe { mi.setTarget(Some(self)) };
            menu.addItem(&mi);
        }
        *self.ivars().disk_menu_paths.borrow_mut() = paths;

        if let Some(v) = anchor {
            let _ = menu.popUpMenuPositioningItem_atLocation_inView(
                None,
                CGPoint::new(0.0, -4.0),
                Some(v),
            );
        } else if let Some(v) = self.ivars().disk_crumb_box.borrow().clone() {
            let _ = menu.popUpMenuPositioningItem_atLocation_inView(
                None,
                CGPoint::new(0.0, 2.0),
                Some(&v),
            );
        }
    }

    fn choose_disk_folder_dialog(&self, mtm: MainThreadMarker) {
        let cur_root = self.ivars().disk_root.borrow().clone();
        self.stop_monitors();
        let chosen: Option<PathBuf> = objc2::rc::autoreleasepool(|_| {
            let Some(cls) = objc2::runtime::AnyClass::get(c"NSOpenPanel") else {
                return None;
            };
            let panel: Option<Retained<AnyObject>> = unsafe { msg_send![cls, openPanel] };
            let Some(panel) = panel else {
                return None;
            };
            unsafe {
                let _: () = msg_send![&*panel, setCanChooseFiles: false];
                let _: () = msg_send![&*panel, setCanChooseDirectories: true];
                let _: () = msg_send![&*panel, setAllowsMultipleSelection: false];
                let _: () = msg_send![&*panel, setCanCreateDirectories: false];
                let prompt = NSString::from_str("Open");
                let _: () = msg_send![&*panel, setPrompt: &*prompt];
                if let Some(s) = cur_root.to_str() {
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
        });
        if self.ivars().visible.get() {
            self.ivars().panel.makeKeyAndOrderFront(None);
            self.start_monitors();
        }
        if let Some(dir) = chosen {
            self.navigate_disk_to(mtm, dir);
        }
    }

    fn rebuild_disk_breadcrumbs(&self, mtm: MainThreadMarker, root: &std::path::Path) {
        let Some(box_v) = self.ivars().disk_crumb_box.borrow().clone() else {
            return;
        };
        for sub in box_v.subviews().iter() {
            sub.removeFromSuperview();
        }
        self.ivars().disk_overflow_crumbs.borrow_mut().clear();

        let crumbs = disk_mgr::path_breadcrumbs(root);
        let max_w = box_v.frame().size.width;
        let sep_w = 10.0f64;
        let ellipsis_w = 24.0f64;

        let trunc_label = |s: &str, max_chars: usize| -> String {
            let count = s.chars().count();
            if count <= max_chars {
                s.to_string()
            } else {
                let take = max_chars.saturating_sub(1);
                let head: String = s.chars().take(take).collect();
                format!("{head}…")
            }
        };

        let make_crumb_btn = |crumb: &disk_mgr::PathCrumb, is_current: bool, width_cap: f64| -> (Retained<CastPillButton>, f64) {
            let title = if is_current {
                format!(" {} ▾ ", trunc_label(&crumb.label, 18))
            } else {
                format!(" {} ", trunc_label(&crumb.label, 13))
            };
            let btn = CastPillButton::new(
                mtm,
                CGRect::new(CGPoint::new(0.0, 6.0), CGSize::new(40.0, 22.0)),
                7.0,
            );
            btn.setTitle(&NSString::from_str(&title));
            btn.setFont(Some(&NSFont::systemFontOfSize_weight(
                11.0,
                if is_current { 0.28 } else { 0.16 },
            )));
            btn.setLineBreakMode(NSLineBreakMode::ByTruncatingMiddle);
            let fit_w = (btn.fittingSize().width + 2.0).clamp(24.0, width_cap.max(24.0));
            if is_current {
                btn.set_neutral_fill(true);
                btn.setContentTintColor(Some(&NSColor::colorWithSRGBRed_green_blue_alpha(
                    0.38, 0.90, 0.94, 0.96,
                )));
                btn.setToolTip(Some(&NSString::from_str(
                    "Click or ⌘H for Quick Locations / Choose Folder · ⌘L to type path",
                )));
                unsafe {
                    btn.setTarget(Some(self));
                    btn.setAction(Some(sel!(onDiskPathMenuClicked:)));
                }
            } else {
                btn.set_tag_str(&crumb.path.to_string_lossy());
                btn.setContentTintColor(Some(&NSColor::colorWithCalibratedWhite_alpha(1.0, 0.72)));
                let tip = format!("Jump to {}", disk_mgr::compact_display_path(&crumb.path));
                btn.setToolTip(Some(&NSString::from_str(&tip)));
                unsafe {
                    btn.setTarget(Some(self));
                    btn.setAction(Some(sel!(onDiskCrumbClicked:)));
                }
            }
            (btn, fit_w)
        };

        let make_sep = |x: f64| {
            let sep = make_label(
                mtm,
                "›",
                CGRect::new(CGPoint::new(x, 8.5), CGSize::new(sep_w, 16.0)),
                NSFont::systemFontOfSize_weight(11.0, 0.15),
                NSColor::colorWithCalibratedWhite_alpha(1.0, 0.34),
            );
            sep.setAlignment(NSTextAlignment::Center);
            sep
        };

        // Measure full breadcrumb list first
        let n = crumbs.len();
        let mut full_btns: Vec<(Retained<CastPillButton>, f64)> = Vec::with_capacity(n);
        let mut total_w = 0.0f64;
        for (i, c) in crumbs.iter().enumerate() {
            let is_cur = i + 1 == n;
            let cap = if is_cur { 164.0 } else { 96.0 };
            let (b, w) = make_crumb_btn(c, is_cur, cap);
            if i > 0 {
                total_w += sep_w;
            }
            total_w += w;
            full_btns.push((b, w));
        }

        if total_w <= max_w {
            let mut x = 0.0f64;
            for (i, (btn, w)) in full_btns.into_iter().enumerate() {
                if i > 0 {
                    box_v.addSubview(&make_sep(x));
                    x += sep_w;
                }
                btn.setFrame(CGRect::new(CGPoint::new(x, 6.0), CGSize::new(w, 22.0)));
                box_v.addSubview(&btn);
                x += w;
            }
            return;
        }

        // Collapse middle ancestors into clickable `…` when deeply nested
        let mut x = 0.0f64;
        if n == 1 {
            let (btn, w) = full_btns.remove(0);
            let clamped = w.min(max_w);
            btn.setFrame(CGRect::new(CGPoint::new(0.0, 6.0), CGSize::new(clamped, 22.0)));
            box_v.addSubview(&btn);
            return;
        }

        // Always keep first crumb (`~` or `/`)
        let (first_btn, first_w) = full_btns.remove(0);
        first_btn.setFrame(CGRect::new(CGPoint::new(x, 6.0), CGSize::new(first_w, 22.0)));
        box_v.addSubview(&first_btn);
        x += first_w;

        if n == 2 {
            // Only root + current crumb: clamp current crumb to remaining width
            box_v.addSubview(&make_sep(x));
            x += sep_w;
            let (cur_btn, cur_w) = full_btns.remove(0);
            let rem = (max_w - x).max(40.0);
            cur_btn.setFrame(CGRect::new(CGPoint::new(x, 6.0), CGSize::new(cur_w.min(rem), 22.0)));
            box_v.addSubview(&cur_btn);
            return;
        }

        // Reserve space for `› … ›` plus as many trailing crumbs from the right as fit
        let prefix_with_ellipsis = x + sep_w + ellipsis_w + sep_w;
        let rem_for_tail = (max_w - prefix_with_ellipsis).max(48.0);
        let mut tail_kept: Vec<(usize, Retained<CastPillButton>, f64)> = Vec::new();
        let mut tail_used = 0.0f64;
        // full_btns now holds original indices 1..n
        for (rev_offset, (btn, w)) in full_btns.into_iter().enumerate().rev() {
            let orig_idx = rev_offset + 1;
            let is_cur = orig_idx + 1 == n;
            if is_cur {
                let clamped = w.min(rem_for_tail);
                tail_used += clamped;
                tail_kept.push((orig_idx, btn, clamped));
            } else if tail_used + sep_w + w <= rem_for_tail {
                tail_used += sep_w + w;
                tail_kept.push((orig_idx, btn, w));
            } else {
                break;
            }
        }
        tail_kept.reverse();
        let first_tail_orig = tail_kept.first().map(|(i, _, _)| *i).unwrap_or(n - 1);

        // Save hidden middle crumbs for the `…` dropdown menu
        let hidden: Vec<disk_mgr::PathCrumb> = crumbs[1..first_tail_orig].to_vec();
        if !hidden.is_empty() {
            *self.ivars().disk_overflow_crumbs.borrow_mut() = hidden;
            box_v.addSubview(&make_sep(x));
            x += sep_w;
            let ell = CastPillButton::new(
                mtm,
                CGRect::new(CGPoint::new(x, 6.0), CGSize::new(ellipsis_w, 22.0)),
                7.0,
            );
            ell.setTitle(&NSString::from_str("…"));
            ell.setFont(Some(&NSFont::systemFontOfSize_weight(11.0, 0.2)));
            ell.setContentTintColor(Some(&NSColor::colorWithCalibratedWhite_alpha(1.0, 0.68)));
            ell.setToolTip(Some(&NSString::from_str("Show hidden parent folders")));
            unsafe {
                ell.setTarget(Some(self));
                ell.setAction(Some(sel!(onDiskOverflowMenuClicked:)));
            }
            box_v.addSubview(&ell);
            x += ellipsis_w;
        }

        for (_, btn, w) in tail_kept {
            box_v.addSubview(&make_sep(x));
            x += sep_w;
            let clamped = w.min((max_w - x).max(24.0));
            btn.setFrame(CGRect::new(CGPoint::new(x, 6.0), CGSize::new(clamped, 22.0)));
            box_v.addSubview(&btn);
            x += clamped;
        }
    }

    fn toggle_disk_view_mode(&self, mtm: MainThreadMarker) {
        let next = self.ivars().disk_mode.get().toggle();
        self.ivars().disk_mode.set(next);
        self.ivars().selected_idx.set(0);
        self.layout_for_mode(mtm, PanelMode::Launcher, false);
        self.update_disk_strip();
        match next {
            DiskViewMode::Browse => {
                if self.ivars().disk_browse_entries.borrow().is_empty() {
                    let root = self.ivars().disk_root.borrow().clone();
                    self.trigger_disk_browse(root);
                }
                self.refresh_disk_list(mtm);
            }
            DiskViewMode::Files => {
                self.trigger_disk_file_search(false);
                self.refresh_disk_list(mtm);
            }
        }
    }

    fn update_disk_strip(&self) {
        let mtm = MainThreadMarker::from(self);
        let root = self.ivars().disk_root.borrow().clone();
        let vol = self.ivars().disk_volume.borrow().clone();
        let mode = self.ivars().disk_mode.get();
        let sort = self.ivars().disk_sort.get();
        let scanning = self.ivars().disk_scanning.get();
        let searching = self.ivars().disk_search_in_flight.get();

        if let Some(up) = self.ivars().disk_up_btn.borrow().as_ref() {
            let has_parent = root.parent().is_some();
            let alpha = if has_parent { 0.84 } else { 0.28 };
            up.setContentTintColor(Some(&NSColor::colorWithCalibratedWhite_alpha(1.0, alpha)));
        }
        let needs_crumbs = self.ivars().disk_crumb_rendered_path.borrow().as_deref() != Some(root.as_path());
        if needs_crumbs {
            *self.ivars().disk_crumb_rendered_path.borrow_mut() = Some(root.clone());
            self.rebuild_disk_breadcrumbs(mtm, &root);
        }
        if let Some(lbl) = self.ivars().disk_vol_lbl.borrow().as_ref() {
            let scanned_bytes = self.ivars().disk_scanned_bytes.get();
            let txt = if scanning && mode == DiskViewMode::Browse {
                if scanned_bytes > 0 {
                    format!("Scanning… {}", disk_mgr::format_disk_bytes(scanned_bytes))
                } else {
                    "Scanning folder sizes…".to_string()
                }
            } else if searching && mode == DiskViewMode::Files {
                "Searching Spotlight…".to_string()
            } else if vol.total_bytes > 0 {
                let used_s = disk_mgr::format_disk_bytes(vol.used_bytes);
                let total_s = disk_mgr::format_disk_bytes(vol.total_bytes);
                format!("{used_s} / {total_s} ({:.0}%)", vol.used_percent)
            } else {
                "Disk -- / --".to_string()
            };
            lbl.setStringValue(&NSString::from_str(&txt));
            if vol.total_bytes > 0 {
                let scanned_s = disk_mgr::format_disk_bytes(scanned_bytes);
                let free_s = disk_mgr::format_disk_bytes(vol.free_bytes);
                let ms = self.ivars().disk_scan_ms.get();
                let tip = format!(
                    "Volume {}: {free_s} available (incl. purgeable) · Folder total: {scanned_s} ({ms}ms)",
                    vol.mount_path
                );
                lbl.setToolTip(Some(&NSString::from_str(&tip)));
            }
            let color = if scanning || searching {
                NSColor::colorWithSRGBRed_green_blue_alpha(0.38, 0.90, 0.94, 0.95)
            } else {
                resource_load_color(vol.used_percent)
            };
            lbl.setTextColor(Some(&color));
        }
        if let Some(fill) = self.ivars().disk_vol_bar_fill.borrow().as_ref() {
            let pct = vol.used_percent.clamp(0.0, 100.0);
            let w = (46.0 * (pct / 100.0)).clamp(2.0, 46.0);
            fill.setFrame(CGRect::new(CGPoint::new(0.0, 0.0), CGSize::new(w, 6.0)));
            if let Some(l) = fill.layer() {
                let c = resource_load_color(pct).CGColor();
                l.setBackgroundColor(Some(&c));
            }
        }
        if let Some(mbtn) = self.ivars().disk_mode_btn.borrow().as_ref() {
            mbtn.setTitle(&NSString::from_str(mode.label()));
        }
        if let Some(sbtn) = self.ivars().disk_sort_btn.borrow().as_ref() {
            sbtn.setTitle(&NSString::from_str(sort.label()));
        }
    }

    fn request_disk_trash_confirmation(&self, idx: usize) {
        let entry_opt = self.ivars().disk_filtered.borrow().get(idx).cloned();
        let Some(entry) = entry_opt else { return };
        if !entry.can_trash {
            self.show_toast("Protected system or root path");
            return;
        }
        let kind = if entry.is_dir { "Folder" } else { "File" };
        let title = format!("Move {kind} \"{}\" to Trash?", entry.name);
        let sz = disk_mgr::format_disk_bytes(entry.size_bytes);
        let detail = format!("{sz} · {}", disk_mgr::compact_display_path(&entry.path));
        self.show_confirm_modal(
            &title,
            &detail,
            "Moves safely to macOS Trash (reversible in Finder).",
            "Move to Trash (↩)",
            PendingConfirmAction::TrashDiskItem(entry),
        );
    }

    fn start_task_timer(&self) {
        self.stop_task_timer();
        let t = unsafe {
            NSTimer::scheduledTimerWithTimeInterval_target_selector_userInfo_repeats(
                1.5,
                self,
                sel!(onTaskRefreshTimer:),
                None,
                true,
            )
        };
        *self.ivars().task_timer.borrow_mut() = Some(t);
    }

    fn stop_task_timer(&self) {
        if let Some(t) = self.ivars().task_timer.borrow_mut().take() {
            t.invalidate();
        }
    }

    fn trigger_task_snapshot(&self) {
        if self.ivars().task_fetch_in_flight.get() {
            return;
        }
        self.ivars().task_fetch_in_flight.set(true);
        let seeds = process_mgr::collect_workspace_app_seeds();
        let prev = self.ivars().task_prev_sample.borrow().clone();
        let weak_ctrl = SendWeakObj(Weak::new(self));
        std::thread::spawn(move || {
            let snap = process_mgr::collect_task_snapshot(&seeds, prev.as_ref());
            dispatch_to_main(weak_ctrl, MainDelivery::TasksLoaded(snap));
        });
    }

    fn update_task_strip(&self) {
        let sum = *self.ivars().task_summary.borrow();
        let cpu_pct = sum.cpu_percent.clamp(0.0, 100.0);
        let mem_pct = sum.mem_percent.clamp(0.0, 100.0);

        if let Some(lbl) = self.ivars().task_cpu_lbl.borrow().as_ref() {
            let txt = if sum.process_count == 0 {
                "CPU --%".to_string()
            } else {
                format!("CPU {:4.1}%", cpu_pct)
            };
            lbl.setStringValue(&NSString::from_str(&txt));
            let color = resource_load_color(cpu_pct);
            lbl.setTextColor(Some(&color));
        }
        if let Some(fill) = self.ivars().task_cpu_bar_fill.borrow().as_ref() {
            let w = (56.0 * (cpu_pct / 100.0)).clamp(2.0, 56.0);
            fill.setFrame(CGRect::new(CGPoint::new(0.0, 0.0), CGSize::new(w, 6.0)));
            if let Some(l) = fill.layer() {
                let c = resource_load_color(cpu_pct).CGColor();
                l.setBackgroundColor(Some(&c));
            }
        }
        if let Some(lbl) = self.ivars().task_mem_lbl.borrow().as_ref() {
            let txt = if sum.mem_total_bytes == 0 {
                "RAM -- / -- GB".to_string()
            } else {
                let used_gb = sum.mem_used_bytes as f64 / (1024.0 * 1024.0 * 1024.0);
                let total_gb = sum.mem_total_bytes as f64 / (1024.0 * 1024.0 * 1024.0);
                format!("RAM {used_gb:.1}/{total_gb:.0} GB ({:.0}%)", mem_pct)
            };
            lbl.setStringValue(&NSString::from_str(&txt));
            let color = resource_load_color(mem_pct);
            lbl.setTextColor(Some(&color));
        }
        if let Some(fill) = self.ivars().task_mem_bar_fill.borrow().as_ref() {
            let w = (64.0 * (mem_pct / 100.0)).clamp(2.0, 64.0);
            fill.setFrame(CGRect::new(CGPoint::new(0.0, 0.0), CGSize::new(w, 6.0)));
            if let Some(l) = fill.layer() {
                let c = resource_load_color(mem_pct).CGColor();
                l.setBackgroundColor(Some(&c));
            }
        }
        if let Some(vbtn) = self.ivars().task_view_btn.borrow().as_ref() {
            vbtn.setTitle(&NSString::from_str(self.ivars().task_view_mode.get().label()));
        }
        if let Some(sbtn) = self.ivars().task_sort_btn.borrow().as_ref() {
            sbtn.setTitle(&NSString::from_str(self.ivars().task_sort.get().label()));
        }
    }

    fn perform_task_quit(&self, _mtm: MainThreadMarker, pid: i32) {
        let name = self
            .ivars()
            .task_filtered
            .borrow()
            .iter()
            .find(|t| t.pid == pid)
            .map(|t| t.name.clone())
            .unwrap_or_else(|| format!("PID {pid}"));
        match process_mgr::quit_task(pid) {
            Ok(_) => {
                self.show_toast(&format!("Quit sent → {name}"));
                let weak = SendWeakObj(Weak::new(self));
                let prev = self.ivars().task_prev_sample.borrow().clone();
                let seeds = process_mgr::collect_workspace_app_seeds();
                std::thread::spawn(move || {
                    std::thread::sleep(std::time::Duration::from_millis(450));
                    let snap = process_mgr::collect_task_snapshot(&seeds, prev.as_ref());
                    dispatch_to_main(weak, MainDelivery::TasksLoaded(snap));
                });
            }
            Err(err) => self.show_toast(&err),
        }
    }

    fn show_confirm_modal(
        &self,
        title: &str,
        detail: &str,
        sub: &str,
        proceed_label: &str,
        action: PendingConfirmAction,
    ) {
        if let Some(lbl) = self.ivars().kill_confirm_title_lbl.borrow().as_ref() {
            lbl.setStringValue(&NSString::from_str(title));
        }
        if let Some(lbl) = self.ivars().kill_confirm_detail_lbl.borrow().as_ref() {
            lbl.setStringValue(&NSString::from_str(detail));
        }
        if let Some(lbl) = self.ivars().kill_confirm_sub_lbl.borrow().as_ref() {
            lbl.setStringValue(&NSString::from_str(sub));
        }
        if let Some(btn) = self.ivars().kill_confirm_cancel_btn.borrow().as_ref() {
            btn.reset_hover();
        }
        if let Some(btn) = self.ivars().kill_confirm_proceed_btn.borrow().as_ref() {
            btn.setTitle(&NSString::from_str(proceed_label));
            btn.reset_hover();
        }
        *self.ivars().pending_confirm.borrow_mut() = Some(action);
        if let Some(ov) = self.ivars().kill_confirm_overlay.borrow().as_ref() {
            ov.setHidden(false);
        }
        self.ivars().panel.makeFirstResponder(None);
    }

    fn request_task_kill_confirmation(&self, pid: i32) {
        let task_opt = self
            .ivars()
            .task_filtered
            .borrow()
            .iter()
            .find(|t| t.pid == pid)
            .cloned();
        let Some(task) = task_opt else { return };
        if !task.can_terminate {
            self.show_toast("Protected system process");
            return;
        }
        let title = format!("Force Kill \"{}\"?", task.name);
        let proc_cnt = 1 + task.child_pids.len();
        let mem_str = process_mgr::format_memory_bytes(task.memory_bytes);
        let detail = if proc_cnt > 1 {
            format!("PID {} · {} processes · {}", task.pid, proc_cnt, mem_str)
        } else {
            format!("PID {} · {}", task.pid, mem_str)
        };
        self.show_confirm_modal(
            &title,
            &detail,
            "Unsaved data in this app will be lost.",
            "Force Kill (↩)",
            PendingConfirmAction::ForceKill(task),
        );
    }

    fn request_clear_clipboard_confirmation(&self) {
        let (unpinned_count, pinned_count) = {
            let items = &self.ivars().clipboard.borrow().items;
            let pinned = items.iter().filter(|i| i.pinned).count();
            (items.len().saturating_sub(pinned), pinned)
        };
        if unpinned_count == 0 {
            self.show_toast(if pinned_count > 0 {
                "All clipboard items are pinned"
            } else {
                "Clipboard history is already empty"
            });
            return;
        }
        let noun = if unpinned_count == 1 { "Item" } else { "Items" };
        let title = format!("Clear {unpinned_count} Clipboard {noun}?");
        let detail = if pinned_count > 0 {
            format!("{unpinned_count} unpinned will be deleted · {pinned_count} pinned kept")
        } else {
            format!("{unpinned_count} unpinned history items will be deleted")
        };
        self.show_confirm_modal(
            &title,
            &detail,
            "Cleared clipboard history cannot be undone.",
            "Clear All (↩)",
            PendingConfirmAction::ClearClipboard,
        );
    }

    fn request_clear_shots_confirmation(&self) {
        let (unpinned_count, pinned_count, reclaim_bytes) = {
            let shots = self.ivars().shots.borrow();
            let mut unpinned = 0usize;
            let mut pinned = 0usize;
            let mut bytes = 0u64;
            for it in &shots.items {
                if it.pinned {
                    pinned += 1;
                } else {
                    unpinned += 1;
                    let main_sz = std::fs::metadata(it.file_path())
                        .map(|m| m.len())
                        .unwrap_or(it.file_size_bytes);
                    let thumb_sz = it
                        .thumb_file_name
                        .as_ref()
                        .and_then(|tf| std::fs::metadata(config::shots_dir().join(tf)).ok())
                        .map(|m| m.len())
                        .unwrap_or(0);
                    bytes = bytes.saturating_add(main_sz).saturating_add(thumb_sz);
                }
            }
            (unpinned, pinned, bytes)
        };
        if unpinned_count == 0 {
            self.show_toast(if pinned_count > 0 {
                "All shots are pinned (📌 Kept)"
            } else {
                "Shots vault is already empty"
            });
            return;
        }
        let noun = if unpinned_count == 1 { "Shot" } else { "Shots" };
        let title = format!("Clear {unpinned_count} Temporary {noun}?");
        let sz_str = recording::format_file_size(reclaim_bytes);
        let detail = if pinned_count > 0 {
            format!("{sz_str} freed from disk · {pinned_count} pinned kept")
        } else {
            format!("{sz_str} will be freed from disk")
        };
        self.show_confirm_modal(
            &title,
            &detail,
            "Unpinned image & recording files are permanently deleted.",
            "Clear Shots (↩)",
            PendingConfirmAction::ClearShots { reclaim_bytes },
        );
    }

    fn dismiss_kill_confirmation(&self, restore_focus: bool) {
        let was_open = self.ivars().pending_confirm.borrow_mut().take().is_some();
        if let Some(btn) = self.ivars().kill_confirm_cancel_btn.borrow().as_ref() {
            btn.reset_hover();
        }
        if let Some(btn) = self.ivars().kill_confirm_proceed_btn.borrow().as_ref() {
            btn.reset_hover();
        }
        if let Some(ov) = self.ivars().kill_confirm_overlay.borrow().as_ref() {
            ov.setHidden(true);
        }
        if was_open && restore_focus && self.ivars().visible.get() {
            self.focus_search_field();
        }
    }

    fn execute_confirmed_action(&self, mtm: MainThreadMarker) {
        let action_opt = self.ivars().pending_confirm.borrow_mut().take();
        if let Some(btn) = self.ivars().kill_confirm_cancel_btn.borrow().as_ref() {
            btn.reset_hover();
        }
        if let Some(btn) = self.ivars().kill_confirm_proceed_btn.borrow().as_ref() {
            btn.reset_hover();
        }
        if let Some(ov) = self.ivars().kill_confirm_overlay.borrow().as_ref() {
            ov.setHidden(true);
        }
        let Some(action) = action_opt else { return };
        match action {
            PendingConfirmAction::ForceKill(task) => {
                if !task.can_terminate {
                    self.show_toast("Protected system process");
                    if self.ivars().visible.get() {
                        self.focus_search_field();
                    }
                    return;
                }
                let pid = task.pid;
                match process_mgr::force_kill_task(pid, &task.child_pids) {
                    Ok(_) => {
                        self.ivars().task_apps_raw.borrow_mut().retain(|t| t.pid != pid);
                        self.ivars().task_procs_raw.borrow_mut().retain(|t| t.pid != pid);
                        self.refresh_results_and_ui(mtm);
                        self.show_toast(&format!("Force killed {}", task.name));
                        let weak = SendWeakObj(Weak::new(self));
                        let prev = self.ivars().task_prev_sample.borrow().clone();
                        let seeds = process_mgr::collect_workspace_app_seeds();
                        std::thread::spawn(move || {
                            std::thread::sleep(std::time::Duration::from_millis(350));
                            let snap = process_mgr::collect_task_snapshot(&seeds, prev.as_ref());
                            dispatch_to_main(weak, MainDelivery::TasksLoaded(snap));
                        });
                    }
                    Err(err) => self.show_toast(&err),
                }
            }
            PendingConfirmAction::ClearClipboard => {
                let n = self.ivars().clipboard.borrow_mut().clear_unpinned();
                self.ivars().selected_idx.set(0);
                self.refresh_results_and_ui(mtm);
                self.show_toast(&format!("Cleared {n} unpinned clipboard items"));
            }
            PendingConfirmAction::ClearShots { reclaim_bytes } => {
                let n = self.ivars().shots.borrow_mut().clear_unpinned();
                self.ivars().selected_idx.set(0);
                self.sync_drawer_tab_highlights();
                self.refresh_results_and_ui(mtm);
                let sz_str = recording::format_file_size(reclaim_bytes);
                self.show_toast(&format!("Cleared {n} temp shots ({sz_str} freed)"));
            }
            PendingConfirmAction::TrashDiskItem(entry) => {
                match disk_mgr::move_to_trash(&entry.path) {
                    Ok(msg) => {
                        self.ivars().disk_cache.borrow_mut().clear();
                        self.ivars()
                            .disk_browse_entries
                            .borrow_mut()
                            .retain(|e| e.path != entry.path);
                        self.ivars()
                            .disk_search_entries
                            .borrow_mut()
                            .retain(|e| e.path != entry.path);
                        let root = self.ivars().disk_root.borrow().clone();
                        *self.ivars().disk_volume.borrow_mut() =
                            disk_mgr::query_volume_summary(&root);
                        self.update_disk_strip();
                        self.refresh_disk_list(mtm);
                        self.show_toast(&msg);
                    }
                    Err(err) => self.show_toast(&err),
                }
            }
        }
        if self.ivars().visible.get() {
            self.focus_search_field();
        }
    }

    fn hide_panel_only(&self) {
        self.ivars().visible.set(false);
        self.stop_monitors();
        self.stop_task_timer();
        self.cancel_disk_scan();
        self.dismiss_kill_confirmation(false);
        *self.ivars().pending_arg_job.borrow_mut() = None;
        self.hide_script_output();
        // Release transient card/thumbnail NSImages immediately so idle RAM stays razor-lean
        if let Some(doc) = self.ivars().doc_view.borrow().as_ref() {
            for sub in doc.subviews().iter() {
                sub.removeFromSuperview();
            }
        }
        self.ivars().row_views.borrow_mut().clear();
        self.ivars().disk_filtered.borrow_mut().clear();
        self.ivars().panel.orderOut(None);
    }

    fn open_screenshot_editor(&self, mtm: MainThreadMarker, png_bytes: Vec<u8>, shot_id: Option<String>) {
        let (retention_hours, auto_ocr) = {
            let cfg = self.ivars().config.borrow();
            (cfg.screenshot_retention_hours, cfg.auto_ocr_shots)
        };
        let editor = {
            let mut slot = self.ivars().screenshot_editor.borrow_mut();
            if slot.is_none() {
                let ed = ScreenshotEditorController::new(mtm);
                let weak_save = Weak::new(self);
                let weak_del = Weak::new(self);
                let weak_copy = Weak::new(self);
                let weak_ocr = Weak::new(self);
                ed.set_vault_callbacks(
                    Box::new(move |id, bytes, w, h| {
                        if let Some(ctrl) = weak_save.load() {
                            ctrl.ivars().shots.borrow_mut().update_shot_png(id, &bytes, w, h);
                            if ctrl.ivars().visible.get() && ctrl.is_shots_view() {
                                let mtm = MainThreadMarker::from(&*ctrl);
                                ctrl.refresh_results_and_ui(mtm);
                            }
                        }
                    }),
                    Box::new(move |id| {
                        if let Some(ctrl) = weak_del.load() {
                            ctrl.ivars().shots.borrow_mut().delete_shot(id);
                            if ctrl.ivars().visible.get() && ctrl.is_shots_view() {
                                let mtm = MainThreadMarker::from(&*ctrl);
                                ctrl.sync_drawer_tab_highlights();
                                ctrl.refresh_results_and_ui(mtm);
                            }
                        }
                    }),
                    Box::new(move || {
                        if let Some(ctrl) = weak_copy.load() {
                            ctrl.ivars().clipboard.borrow_mut().sync_pasteboard_change_count();
                            ctrl.ivars().last_shot_activity.set(Some(Instant::now()));
                        }
                    }),
                    Box::new(move |enabled| {
                        if let Some(ctrl) = weak_ocr.load() {
                            let updated = {
                                let mut cfg = ctrl.ivars().config.borrow_mut();
                                cfg.auto_ocr_shots = enabled;
                                cfg.save();
                                cfg.clone()
                            };
                            if let Some(win) = ctrl.ivars().mcp_settings_win.borrow().as_ref() {
                                let serving = ctrl.ivars().ipc_server_handle.borrow().is_some();
                                win.refresh_status(&updated, serving);
                            }
                        }
                    }),
                );
                *slot = Some(ed);
            }
            slot.as_ref().unwrap().clone()
        };
        editor.open_with_png_in_vault(mtm, png_bytes, shot_id, retention_hours, auto_ocr);
    }

    fn open_recording_editor(&self, mtm: MainThreadMarker, item: ShotItem, meta: VideoMeta) {
        let retention_hours = self.ivars().config.borrow().screenshot_retention_hours;
        let editor = {
            let mut slot = self.ivars().recording_editor.borrow_mut();
            if slot.is_none() {
                let ed = RecordingEditorController::new(mtm);
                let weak_rep = Weak::new(self);
                let weak_pin = Weak::new(self);
                let weak_del = Weak::new(self);
                let weak_copy = Weak::new(self);
                ed.set_vault_callbacks(
                    Box::new(move |id, new_path, new_meta| {
                        if let Some(ctrl) = weak_rep.load() {
                            ctrl.ivars()
                                .shots
                                .borrow_mut()
                                .replace_video_file(id, new_path, new_meta);
                            if ctrl.ivars().visible.get() && ctrl.is_shots_view() {
                                let mtm = MainThreadMarker::from(&*ctrl);
                                ctrl.refresh_results_and_ui(mtm);
                            }
                        }
                    }),
                    Box::new(move |id| {
                        if let Some(ctrl) = weak_pin.load() {
                            let pinned = ctrl.ivars().shots.borrow_mut().toggle_pin(id);
                            if ctrl.ivars().visible.get() && ctrl.is_shots_view() {
                                let mtm = MainThreadMarker::from(&*ctrl);
                                ctrl.refresh_results_and_ui(mtm);
                            }
                            pinned
                        } else {
                            false
                        }
                    }),
                    Box::new(move |id| {
                        if let Some(ctrl) = weak_del.load() {
                            ctrl.ivars().shots.borrow_mut().delete_shot(id);
                            if ctrl.ivars().visible.get() && ctrl.is_shots_view() {
                                let mtm = MainThreadMarker::from(&*ctrl);
                                ctrl.sync_drawer_tab_highlights();
                                ctrl.refresh_results_and_ui(mtm);
                            }
                        }
                    }),
                    Box::new(move || {
                        if let Some(ctrl) = weak_copy.load() {
                            ctrl.ivars().clipboard.borrow_mut().sync_pasteboard_change_count();
                            ctrl.ivars().last_shot_activity.set(Some(Instant::now()));
                        }
                    }),
                );
                *slot = Some(ed);
            }
            slot.as_ref().unwrap().clone()
        };
        editor.open_video(
            mtm,
            item.id.clone(),
            item.file_path(),
            meta,
            item.pinned,
            retention_hours,
        );
    }

    fn frontmost_app_name(&self) -> String {
        let self_pid = std::process::id() as i32;
        if let Some(app) = NSWorkspace::sharedWorkspace().frontmostApplication() {
            if app.processIdentifier() != self_pid {
                if let Some(n) = app.localizedName() {
                    return n.to_string();
                }
            }
        }
        let pid = self.ivars().prev_frontmost_pid.get();
        if pid > 0 {
            if let Some(app) = NSRunningApplication::runningApplicationWithProcessIdentifier(pid) {
                if let Some(n) = app.localizedName() {
                    return n.to_string();
                }
            }
        }
        "Screen".to_string()
    }

    fn start_screenshot_capture(&self, mtm: MainThreadMarker, kind: CaptureKind) {
        let source_app = self.frontmost_app_name();
        match kind {
            CaptureKind::Clipboard => {
                if let Some(bytes) = screenshot::capture_clipboard_png_bytes() {
                    self.hide_panel_only();
                    let shot_id = self
                        .ivars()
                        .shots
                        .borrow_mut()
                        .add_shot(&bytes, CaptureKind::Clipboard, source_app)
                        .map(|s| s.id);
                    self.open_screenshot_editor(mtm, bytes, shot_id);
                } else {
                    self.show_toast("No image in clipboard");
                }
            }
            CaptureKind::Area | CaptureKind::FullScreen => {
                if self.ivars().screenshot_in_flight.get() {
                    return;
                }
                self.ivars().screenshot_in_flight.set(true);
                self.hide_panel_only();
                let weak_ctrl = SendWeakObj(Weak::new(self));
                std::thread::spawn(move || {
                    std::thread::sleep(std::time::Duration::from_millis(120));
                    let bytes = screenshot::capture_screen_png_bytes(kind);
                    dispatch_to_main(
                        weak_ctrl,
                        MainDelivery::ScreenshotCaptured {
                            kind,
                            source_app,
                            bytes,
                        },
                    );
                });
            }
        }
    }

    fn start_scroll_capture(&self, mtm: MainThreadMarker) {
        if self.ivars().screenshot_in_flight.get() {
            return;
        }
        let source_app = self.frontmost_app_name();
        self.ivars().screenshot_in_flight.set(true);
        self.hide_panel_only();
        let weak_ctrl = SendWeakObj(Weak::new(self));
        scroll_capture::start_scroll_capture_session(
            mtm,
            Box::new(move |bytes| {
                dispatch_to_main(
                    weak_ctrl.clone(),
                    MainDelivery::ScrollCaptured {
                        source_app: source_app.clone(),
                        bytes,
                    },
                );
            }),
        );
    }

    fn run_shot_ocr(&self, shot_id: &str) {
        let item_opt = self
            .ivars()
            .shots
            .borrow()
            .items
            .iter()
            .find(|i| i.id == shot_id)
            .cloned();
        let Some(item) = item_opt else {
            self.show_toast("Item not found");
            return;
        };
        if item.is_video() {
            self.show_toast("OCR is for image screenshots");
            return;
        }
        let Some(bytes) = self.ivars().shots.borrow().read_shot_png(shot_id) else {
            self.show_toast("Screenshot file missing");
            return;
        };
        self.show_toast("Running Vision OCR…");
        let weak_ctrl = SendWeakObj(Weak::new(self));
        std::thread::spawn(move || {
            let result = screenshot::ocr_png_bytes(&bytes);
            dispatch_to_main(weak_ctrl, MainDelivery::ShotOcrFinished { result });
        });
    }

    fn edit_shot_item(&self, mtm: MainThreadMarker, shot_id: &str) {
        let item_opt = self
            .ivars()
            .shots
            .borrow()
            .items
            .iter()
            .find(|i| i.id == shot_id)
            .cloned();
        let Some(item) = item_opt else {
            self.show_toast("Item not found");
            return;
        };
        if item.is_video() {
            let path = item.file_path();
            if !path.is_file() {
                self.show_toast("Recording file missing");
                return;
            }
            let meta = VideoMeta {
                width: item.width,
                height: item.height,
                duration_secs: item.duration_secs.unwrap_or(0.0),
                file_size_bytes: std::fs::metadata(&path)
                    .map(|m| m.len())
                    .unwrap_or(item.file_size_bytes),
            };
            self.hide_panel_only();
            self.open_recording_editor(mtm, item, meta);
            return;
        }
        let bytes_opt = self.ivars().shots.borrow().read_shot_png(shot_id);
        let Some(bytes) = bytes_opt else {
            self.show_toast("Screenshot file missing");
            return;
        };
        self.hide_panel_only();
        self.open_screenshot_editor(mtm, bytes, Some(shot_id.to_string()));
    }

    fn save_shot_item(&self, mtm: MainThreadMarker, shot_id: &str) {
        let item_opt = self
            .ivars()
            .shots
            .borrow()
            .items
            .iter()
            .find(|i| i.id == shot_id)
            .cloned();
        let Some(item) = item_opt else {
            self.show_toast("Item not found");
            return;
        };
        if item.is_video() {
            let path = item.file_path();
            self.hide_panel_only();
            NSApplication::sharedApplication(mtm).activate();
            let _ = recording::save_video_with_dialog(mtm, &path);
            return;
        }
        let bytes_opt = self.ivars().shots.borrow().read_shot_png(shot_id);
        let Some(bytes) = bytes_opt else {
            self.show_toast("Screenshot file missing");
            return;
        };
        self.hide_panel_only();
        NSApplication::sharedApplication(mtm).activate();
        let _ = screenshot::save_png_with_dialog(mtm, &bytes);
    }

    fn paste_shot_item(&self, shot_id: &str, copy_only: bool) {
        let ok = self.ivars().shots.borrow().write_shot_to_pasteboard(shot_id);
        if !ok {
            return;
        }
        // Prevent ClipboardStore from re-recording our own pasted image/video!
        self.ivars().clipboard.borrow_mut().sync_pasteboard_change_count();
        let want_paste = !copy_only && self.ivars().config.borrow().clipboard_auto_paste;
        let ax_ok = window_mgr::is_accessibility_trusted();
        let prev_pid = self.ivars().prev_frontmost_pid.get();
        self.hide_panel();

        if prev_pid > 0 {
            if let Some(app) = NSRunningApplication::runningApplicationWithProcessIdentifier(prev_pid) {
                let _ = app.activateWithOptions(NSApplicationActivationOptions::empty());
            }
        }
        if want_paste {
            if ax_ok {
                clipboard::dispatch_cmd_v_delayed();
            } else {
                window_mgr::prompt_accessibility_permission();
            }
        }
    }

    fn hide_panel(&self) {
        self.ivars().paste_back_to_launcher.set(false);
        self.hide_panel_only();
        // Atomically return key focus & text cursor to the previously active macOS app!
        let mtm = MainThreadMarker::from(self);
        NSApplication::sharedApplication(mtm).hide(None);
    }

    fn open_jobs_manager(
        &self,
        mtm: MainThreadMarker,
        focus_id: Option<String>,
        initial_tab: Option<JobDetailTab>,
    ) {
        self.hide_panel_only();
        let mgr = {
            let mut slot = self.ivars().script_manager.borrow_mut();
            if slot.is_none() {
                *slot = Some(ScriptManagerController::new(
                    mtm,
                    self,
                    sel!(onScriptManagerChanged:),
                    Some(sel!(onScriptManagerOpenGateway:)),
                ));
            }
            slot.as_ref().unwrap().clone()
        };
        mgr.open_job(mtm, focus_id.as_deref(), initial_tab);
    }

    fn reconcile_ipc_server(&self, enabled: bool) -> bool {
        if enabled {
            if self.ivars().ipc_server_handle.borrow().is_some() {
                return true;
            }
            let sock_path = config::ipc_socket_path();
            let ipc_state_ref = Arc::clone(&self.ivars().ipc_state);
            let weak_for_focus = SendWeakObj(Weak::new(self));
            let weak_for_refresh = SendWeakObj(Weak::new(self));
            let focus_cb: ipc::FocusCallback = Arc::new(move |id: String| {
                let (tx, rx) = std::sync::mpsc::sync_channel(1);
                dispatch_to_main(
                    weak_for_focus.clone(),
                    MainDelivery::IpcFocusActivity { id, reply_tx: tx },
                );
                rx.recv_timeout(Duration::from_millis(1800))
                    .map_err(|_| "Timed out waiting for TachyonHub UI thread".to_string())?
            });
            let refresh_cb: ipc::RefreshCallback = Arc::new(move || {
                dispatch_to_main(weak_for_refresh.clone(), MainDelivery::IpcRefreshRequested);
            });
            match ipc::start_ipc_server_managed(sock_path, ipc_state_ref, focus_cb, Some(refresh_cb))
            {
                Ok(handle) => {
                    *self.ivars().ipc_server_handle.borrow_mut() = Some(handle);
                    true
                }
                Err(_) => false,
            }
        } else {
            if let Some(handle) = self.ivars().ipc_server_handle.borrow_mut().take() {
                handle.stop();
            }
            false
        }
    }

    fn apply_full_settings_config(&self, mtm: MainThreadMarker, new_cfg: FeatherHubConfig) {
        let prev_cfg = self.ivars().config.borrow().clone();
        let hotkeys_changed = prev_cfg.launcher_hotkey != new_cfg.launcher_hotkey
            || prev_cfg.enable_window_hotkeys != new_cfg.enable_window_hotkeys
            || prev_cfg.clipboard_hotkey != new_cfg.clipboard_hotkey
            || prev_cfg.task_manager_hotkey != new_cfg.task_manager_hotkey
            || prev_cfg.screenshot_hotkey != new_cfg.screenshot_hotkey;
        let handoff_changed = prev_cfg.capture_macos_handoff != new_cfg.capture_macos_handoff;
        let retention_changed =
            prev_cfg.screenshot_retention_hours != new_cfg.screenshot_retention_hours;
        let sem_changed = prev_cfg.semantic.enabled != new_cfg.semantic.enabled
            || prev_cfg.semantic.provider != new_cfg.semantic.provider
            || prev_cfg.semantic.endpoint != new_cfg.semantic.endpoint
            || prev_cfg.semantic.model != new_cfg.semantic.model;

        {
            let mut cfg = self.ivars().config.borrow_mut();
            *cfg = new_cfg.clone();
            cfg.save();
        }
        if hotkeys_changed {
            hotkeys::reregister_hotkeys(&new_cfg);
        }
        if handoff_changed {
            let _ = capture_inbox::apply_macos_capture_handoff(new_cfg.capture_macos_handoff);
            if new_cfg.capture_macos_handoff {
                self.ensure_inbox_watcher_started();
            }
        }
        if retention_changed {
            let _ = self
                .ivars()
                .shots
                .borrow_mut()
                .set_retention_hours(new_cfg.screenshot_retention_hours);
        }
        if prev_cfg.auto_ocr_shots != new_cfg.auto_ocr_shots {
            if let Some(ed) = self.ivars().screenshot_editor.borrow().as_ref() {
                ed.set_auto_ocr_enabled(new_cfg.auto_ocr_shots);
            }
        }
        if sem_changed && new_cfg.semantic.enabled {
            let corpus = search::collect_semantic_corpus(
                &self.ivars().installed_apps.borrow(),
                &self.ivars().jobs_list.borrow(),
            );
            fuzzy::warm_embeddings_background(new_cfg.semantic.clone(), corpus);
        }

        let serving = self.reconcile_ipc_server(new_cfg.agent_api.enabled);
        self.sync_ipc_snapshot();
        self.rebuild_status_menu(mtm);
        if let Some(win) = self.ivars().mcp_settings_win.borrow().clone() {
            win.refresh_status(&new_cfg, serving);
        }
    }

    fn open_settings_window(&self, mtm: MainThreadMarker, tab: Option<SettingsTab>) {
        self.hide_panel_only();
        let cfg_now = self.ivars().config.borrow().clone();
        let serving = self.ivars().ipc_server_handle.borrow().is_some();
        let win = {
            let mut slot = self.ivars().mcp_settings_win.borrow_mut();
            if slot.is_none() {
                let weak_apply = Weak::new(self);
                let weak_test = Weak::new(self);
                let weak_reset = Weak::new(self);
                let weak_scripts = Weak::new(self);
                let weak_jobs_mgr = SendWeakObj(Weak::new(self));
                let weak_reload = Weak::new(self);
                let weak_lang = Weak::new(self);
                let state_read = Arc::clone(&self.ivars().ipc_state);
                let state_clear = Arc::clone(&self.ivars().ipc_state);
                let cbs = McpSettingsCallbacks {
                    on_apply_config: Box::new(move |next_cfg| {
                        if let Some(ctrl) = weak_apply.load() {
                            let mtm_cb = MainThreadMarker::from(&*ctrl);
                            ctrl.apply_full_settings_config(mtm_cb, next_cfg);
                        }
                    }),
                    on_test: Box::new(move || {
                        let Some(ctrl) = weak_test.load() else {
                            return Err("TachyonHub controller unavailable".to_string());
                        };
                        if ctrl.ivars().ipc_server_handle.borrow().is_none() {
                            return Err("Serve MCP is currently OFF. Toggle Serve MCP ON to test.".to_string());
                        }
                        match ipc::send_ipc_request("ping", serde_json::json!({})) {
                            Ok(val) => {
                                let ver = val["version"].as_str().unwrap_or("0.1.0");
                                let pid = val["pid"].as_u64().unwrap_or(0);
                                let proto = val["protocol"].as_str().unwrap_or(ipc::IPC_PROTOCOL);
                                Ok(format!("TachyonHub v{ver} (PID {pid}) — {proto} ready"))
                            }
                            Err(err) => Err(err),
                        }
                    }),
                    on_read_audit: Box::new(move || {
                        state_read
                            .read()
                            .map(|g| g.audit_log.clone())
                            .unwrap_or_default()
                    }),
                    on_clear_audit: Box::new(move || {
                        if let Ok(mut g) = state_clear.write() {
                            g.audit_log.clear();
                        }
                    }),
                    on_reset_tab_order: Box::new(move || {
                        if let Some(ctrl) = weak_reset.load() {
                            {
                                let mut cfg = ctrl.ivars().config.borrow_mut();
                                cfg.tab_order.clear();
                                cfg.save();
                            }
                            ctrl.apply_domain_order(TopDomain::all_domains());
                        }
                    }),
                    on_open_script_manager: Box::new(move || {
                        if let Some(ctrl) = weak_scripts.load() {
                            let mtm_cb = MainThreadMarker::from(&*ctrl);
                            ctrl.open_jobs_manager(mtm_cb, None, None);
                        }
                    }),
                    on_open_jobs_manager: Arc::new(move |focus_id| {
                        let holder = &weak_jobs_mgr;
                        if let Some(mtm_cb) = MainThreadMarker::new() {
                            if let Some(obj) = holder.0.load() {
                                let ctrl: &FeatherHubController = unsafe {
                                    &*(Retained::as_ptr(&obj) as *const FeatherHubController)
                                };
                                ctrl.open_jobs_manager(
                                    mtm_cb,
                                    focus_id,
                                    Some(JobDetailTab::Config),
                                );
                            }
                        }
                    }),
                    on_open_config_file: Box::new(|| {
                        let _ = Command::new("/usr/bin/open").arg(config::config_path()).status();
                    }),
                    on_reload_indexes: Box::new(move || {
                        if let Some(ctrl) = weak_reload.load() {
                            let mtm_cb = MainThreadMarker::from(&*ctrl);
                            ctrl.reload_static_indexes();
                            ctrl.rebuild_status_menu(mtm_cb);
                        }
                    }),
                    on_open_permission_pane: Box::new(|kind| {
                        let pane = match kind {
                            "accessibility" => window_mgr::PrivacyPane::Accessibility,
                            "screen_recording" => {
                                if !window_mgr::is_screen_recording_granted() {
                                    let _ = window_mgr::request_screen_recording();
                                }
                                window_mgr::PrivacyPane::ScreenRecording
                            }
                            _ => window_mgr::PrivacyPane::Automation,
                        };
                        let _ = window_mgr::open_privacy_pane(pane);
                    }),
                    on_language_changed: Box::new(move || {
                        if let Some(ctrl) = weak_lang.load() {
                            let mtm_cb = MainThreadMarker::from(&*ctrl);
                            ctrl.rebuild_status_menu(mtm_cb);
                            let cur_mode = ctrl.ivars().mode.get();
                            ctrl.layout_for_mode(mtm_cb, cur_mode, false);
                        }
                    }),
                };
                *slot = Some(McpSettingsWindowController::new(mtm, &cfg_now, cbs));
            }
            slot.as_ref().unwrap().clone()
        };
        win.show_tab(mtm, tab, &cfg_now, serving);
    }

    fn enter_arg_prompt(&self, job: JobDef) {
        let display = format!("{} {}", job.effective_icon(), job.title);
        if let Some(f) = self.ivars().search_field.borrow().as_ref() {
            f.setStringValue(&NSString::from_str(""));
            f.setPlaceholderString(Some(&NSString::from_str(&format!(
                "[{display}]  Optional positional args (space-separated)"
            ))));
        }
        if let Some(ic) = self.ivars().search_icon.borrow().as_ref() {
            if let Some(img) = NSImage::imageWithSystemSymbolName_accessibilityDescription(
                &NSString::from_str("terminal.fill"),
                None,
            ) {
                img.setTemplate(true);
                ic.setImage(Some(&img));
            }
        }
        if let Some(fl) = self.ivars().footer_lbl.borrow().as_ref() {
            fl.setStringValue(&NSString::from_str(
                "↩ Run Job with Argument  ·  Esc Cancel back to search",
            ));
        }
        *self.ivars().pending_arg_job.borrow_mut() = Some(job);
        self.focus_search_field();
    }

    fn exit_arg_prompt(&self, mtm: MainThreadMarker) {
        if self.ivars().pending_arg_job.borrow_mut().take().is_some() {
            if let Some(f) = self.ivars().search_field.borrow().as_ref() {
                f.setStringValue(&NSString::from_str(""));
            }
            self.layout_for_mode(mtm, self.ivars().mode.get(), false);
            self.refresh_results_and_ui(mtm);
        }
    }

    fn refresh_job_statuses_async(&self, probe_ports: bool) {
        let jobs_snap = self.ivars().jobs_list.borrow().clone();
        if jobs_snap.is_empty() {
            return;
        }
        let weak_ctrl = SendWeakObj(Weak::new(self));
        std::thread::spawn(move || {
            let statuses = jobs::shared_supervisor().snapshot_statuses(&jobs_snap, probe_ports);
            dispatch_to_main(weak_ctrl, MainDelivery::JobStatusesUpdated(statuses));
        });
    }

    fn is_job_running(&self, job_id: &str) -> bool {
        self.ivars()
            .job_statuses
            .borrow()
            .get(job_id)
            .is_some_and(|s| s.state.is_running())
    }

    fn launch_job_oneshot_now(&self, job: JobDef, args: Vec<String>) {
        self.show_toast(&format!("▶ Running '{}'…", job.title));
        let title = job.title.clone();
        let weak_ctrl = SendWeakObj(Weak::new(self));
        std::thread::spawn(move || {
            let out = match jobs::shared_supervisor().run_oneshot_capture(&job, &args) {
                Ok(res) => res,
                Err(err) => JobRunOutput {
                    success: false,
                    exit_code: -1,
                    output: err,
                },
            };
            dispatch_to_main(weak_ctrl, MainDelivery::JobOneShotFinished { title, out });
        });
    }

    fn start_job_async(&self, job: JobDef) {
        let jobs_all = self.ivars().jobs_list.borrow().clone();
        self.show_toast(&format!("▶ Starting '{}'…", job.title));
        let weak_ctrl = SendWeakObj(Weak::new(self));
        std::thread::spawn(move || {
            let toast = match jobs::shared_supervisor().start_or_run_job(&job, &[]) {
                Ok(st) => match st.state {
                    jobs::JobRunState::RunningManaged { pid, .. } => {
                        format!("✓ Started '{}' (PID {pid})", job.title)
                    }
                    _ => format!("✓ Started '{}'", job.title),
                },
                Err(err) => format!("✗ {err}"),
            };
            let statuses = jobs::shared_supervisor().snapshot_statuses(&jobs_all, true);
            dispatch_to_main(
                weak_ctrl,
                MainDelivery::JobActionFinished { toast, statuses },
            );
        });
    }

    fn stop_job_async(&self, job: JobDef) {
        let jobs_all = self.ivars().jobs_list.borrow().clone();
        self.show_toast(&format!("■ Stopping '{}'…", job.title));
        let weak_ctrl = SendWeakObj(Weak::new(self));
        std::thread::spawn(move || {
            let toast = match jobs::shared_supervisor().stop_job(&job) {
                Ok(msg) => format!("✓ {msg}"),
                Err(err) => format!("✗ {err}"),
            };
            let statuses = jobs::shared_supervisor().snapshot_statuses(&jobs_all, true);
            dispatch_to_main(
                weak_ctrl,
                MainDelivery::JobActionFinished { toast, statuses },
            );
        });
    }

    fn focus_search_field(&self) {
        if let Some(f) = self.ivars().search_field.borrow().as_ref() {
            self.ivars().panel.makeFirstResponder(Some(f));
        }
    }

    fn current_query(&self) -> String {
        self.ivars()
            .search_field
            .borrow()
            .as_ref()
            .map(|f| f.stringValue().to_string())
            .unwrap_or_default()
    }

    fn all_unified_activities(&self) -> Vec<ActivityItem> {
        let mut items = provider::browser_tabs_to_activities(&self.ivars().browser_tabs.borrow());
        items.extend(provider::app_windows_to_activities(
            &self.ivars().app_windows.borrow(),
        ));
        items.extend(self.ivars().external_activities.borrow().iter().cloned());
        items
    }

    fn sync_ipc_snapshot(&self) {
        let cfg = self.ivars().config.borrow().clone();
        let permissions = IpcPermissions::from(&cfg.agent_api);

        let tab_items = provider::browser_tabs_to_activities(&self.ivars().browser_tabs.borrow());
        let win_items = provider::app_windows_to_activities(&self.ivars().app_windows.borrow());
        let ext_items = self.ivars().external_activities.borrow().clone();
        let ext_summaries = self.ivars().external_providers.borrow().clone();

        let mut providers: Vec<IpcProviderSummary> = Vec::new();
        if !tab_items.is_empty() {
            let s = provider::summarize_provider_items("browser-tabs", "Browser Tabs", "tab", &tab_items, false);
            providers.push(IpcProviderSummary {
                id: s.id,
                name: s.name,
                prefix: s.prefix,
                item_count: s.item_count,
                attention_count: s.attention_count,
                active_count: s.active_count,
                stale: s.stale,
            });
        }
        if !win_items.is_empty() {
            let s = provider::summarize_provider_items("app-windows", "App Windows", "win", &win_items, false);
            providers.push(IpcProviderSummary {
                id: s.id,
                name: s.name,
                prefix: s.prefix,
                item_count: s.item_count,
                attention_count: s.attention_count,
                active_count: s.active_count,
                stale: s.stale,
            });
        }
        for s in ext_summaries {
            providers.push(IpcProviderSummary {
                id: s.id,
                name: s.name,
                prefix: s.prefix,
                item_count: s.item_count,
                attention_count: s.attention_count,
                active_count: s.active_count,
                stale: s.stale,
            });
        }

        let mut activities: Vec<IpcActivity> =
            Vec::with_capacity(tab_items.len() + win_items.len() + ext_items.len());
        for it in tab_items.into_iter().chain(win_items).chain(ext_items) {
            let browser_kind = match &it.action {
                ActivityAction::FocusBrowserTab { browser, .. } => Some(browser.clone()),
                _ => None,
            };
            activities.push(IpcActivity {
                url: it.primary_url().map(|s| s.to_string()),
                state_label: it.state.display_label().to_string(),
                status: it.state.status.as_str().to_string(),
                active: it.state.active || it.state.status == ActivityStatus::Active,
                agent_visibility: it.agent_visibility,
                browser_kind,
                id: it.id,
                provider_id: it.provider_id,
                provider_prefix: it.provider_prefix,
                title: it.title,
                subtitle: it.subtitle,
                badge: it.badge,
                updated_at: it.updated_at,
            });
        }

        // Principle of least privilege: only populate sensitive shots/clipboard DTOs if opted in
        let shots = if permissions.allow_shots_read {
            self.ivars()
                .shots
                .borrow()
                .items
                .iter()
                .take(30)
                .map(|s| IpcShotSummary {
                    id: s.id.clone(),
                    media_kind: if s.is_video() {
                        "video".to_string()
                    } else {
                        "image".to_string()
                    },
                    file_path: s.file_path().to_string_lossy().to_string(),
                    width: s.width,
                    height: s.height,
                    capture_kind: s.capture_kind.clone(),
                    source_app: s.source_app.clone(),
                    created_at_unix: s.created_at_unix,
                    pinned: s.pinned,
                    edited: s.edited,
                    file_size_bytes: s.file_size_bytes,
                })
                .collect()
        } else {
            Vec::new()
        };

        let clipboard = if permissions.allow_clipboard_read {
            self.ivars()
                .clipboard
                .borrow()
                .items
                .iter()
                .take(30)
                .filter_map(|c| match &c.content {
                    ClipboardContent::Text { text } => Some(IpcClipboardSummary {
                        id: c.id.clone(),
                        preview: c.preview_text(),
                        text: text.clone(),
                        source_app: c.source_app.clone(),
                        copied_at_unix: c.copied_at_unix,
                        pinned: c.pinned,
                    }),
                    ClipboardContent::Image { .. } => None,
                })
                .collect()
        } else {
            Vec::new()
        };

        if let Ok(mut guard) = self.ivars().ipc_state.write() {
            guard.permissions = permissions;
            guard.activities = activities;
            guard.providers = providers;
            guard.shots = shots;
            guard.clipboard = clipboard;
            guard.updated_at = config::now_unix();
        }
    }

    fn focus_activity_by_id(&self, id: &str) -> Result<String, String> {
        let all = self.all_unified_activities();
        let Some(act) = all.into_iter().find(|a| a.id == id) else {
            return Err(format!("Activity not found: {id}"));
        };
        let allowed_exec = self.ivars().config.borrow().allowed_exec_providers.clone();
        if let ActivityAction::Copy { ref text } = act.action {
            self.ivars().clipboard.borrow_mut().copy_plain_text(text);
            return Ok(format!("Copied from {}", act.title));
        }
        provider::execute_activity_action(&act.action, &act.provider_id, &allowed_exec)
    }

    fn reload_static_indexes(&self) {
        let cfg = FeatherHubConfig::load();
        *self.ivars().config.borrow_mut() = cfg.clone();
        hotkeys::reregister_hotkeys(&cfg);
        *self.ivars().installed_apps.borrow_mut() = apps::discover_installed_apps();
        let next_jobs = jobs::load_all_jobs(&cfg);
        self.ivars()
            .icon_cache
            .borrow_mut()
            .retain(|k, _| !k.starts_with("job:"));
        let has_cron = next_jobs
            .iter()
            .any(|j| j.kind == JobKind::Cron && j.cron_enabled);
        let prev_has_standby = self.ivars().has_standby_mcp.get();
        let next_has_standby = next_jobs
            .iter()
            .any(|j| j.kind == JobKind::Mcp && j.standby);
        let fast_st = jobs::shared_supervisor().snapshot_statuses(&next_jobs, false);
        let jobs_for_gw = (next_has_standby || prev_has_standby).then(|| next_jobs.clone());
        *self.ivars().jobs_list.borrow_mut() = next_jobs;
        *self.ivars().job_statuses.borrow_mut() = fast_st;
        self.ivars().has_enabled_cron.set(has_cron);
        self.ivars().has_standby_mcp.set(next_has_standby);
        self.sync_jobs_subtab_highlights();
        if let Some(jobs_clone) = jobs_for_gw {
            std::thread::spawn(move || {
                crate::mcp_gateway::shared_gateway().sync_standby_servers(&jobs_clone);
            });
        }
        let loaded = provider::load_external_providers();
        *self.ivars().external_activities.borrow_mut() = loaded.items;
        *self.ivars().external_providers.borrow_mut() = loaded.summaries;
        self.sync_ipc_snapshot();
        if cfg.semantic.enabled {
            let corpus = search::collect_semantic_corpus(
                &self.ivars().installed_apps.borrow(),
                &self.ivars().jobs_list.borrow(),
            );
            fuzzy::warm_embeddings_background(cfg.semantic.clone(), corpus);
        }
    }

    fn trigger_async_semantic_search(&self) {
        if self.ivars().mode.get() != PanelMode::Launcher {
            return;
        }
        let sem_cfg = self.ivars().config.borrow().semantic.clone();
        if !sem_cfg.enabled {
            return;
        }
        let q = self.current_query().trim().to_string();
        if q.chars().count() < 2 {
            return;
        }
        let seq = self.ivars().semantic_query_seq.get().wrapping_add(1);
        self.ivars().semantic_query_seq.set(seq);
        let weak_ctrl = SendWeakObj(Weak::new(self));
        std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(120));
            let boosts = fuzzy::query_semantic_boosts(&sem_cfg, &q);
            if !boosts.is_empty() {
                dispatch_to_main(weak_ctrl, MainDelivery::SemanticBoosts { query: q, boosts });
            }
        });
    }

    fn sync_pill_highlights(&self) {
        let active_domain = self.ivars().category.get().top_domain();
        for (domain, btn) in self.ivars().pill_buttons.borrow().iter() {
            let is_sel = *domain == active_domain;
            btn.set_selected(is_sel);
            let tint = if is_sel {
                NSColor::whiteColor()
            } else {
                NSColor::colorWithCalibratedWhite_alpha(1.0, 0.62)
            };
            btn.setContentTintColor(Some(&tint));
        }
    }

    fn refresh_results_and_ui(&self, mtm: MainThreadMarker) {
        let query = self.current_query();
        if self.ivars().mode.get() == PanelMode::Launcher
            && self.ivars().category.get().top_domain() == TopDomain::Context
        {
            self.sync_context_subtab_highlights();
        }
        if self.is_shots_view() {
            let filtered: Vec<ShotItem> = {
                let sh = self.ivars().shots.borrow();
                filter_shot_items(&sh.items, &query, 40)
            };
            let max_idx = filtered.len().saturating_sub(1);
            if self.ivars().selected_idx.get() > max_idx {
                self.ivars().selected_idx.set(max_idx);
            }
            *self.ivars().shots_filtered.borrow_mut() = filtered;
            self.sync_drawer_tab_highlights();
            self.render_shot_cards(mtm);
            return;
        }
        if self.is_clipboard_view() {
            let filtered: Vec<ClipboardItem> = {
                let cb = self.ivars().clipboard.borrow();
                filter_clipboard_items(&cb.items, &query, 50)
            };
            let max_idx = filtered.len().saturating_sub(1);
            if self.ivars().selected_idx.get() > max_idx {
                self.ivars().selected_idx.set(max_idx);
            }
            *self.ivars().clipboard_filtered.borrow_mut() = filtered;
            self.sync_drawer_tab_highlights();
            self.render_clipboard_cards(mtm);
            return;
        }
        match self.ivars().mode.get() {
            PanelMode::Launcher if self.ivars().category.get() == FilterCategory::Tasks => {
                self.refresh_tasks_list_preserving_pid(mtm, None);
            }
            PanelMode::Launcher if self.ivars().category.get() == FilterCategory::Disk => {
                self.refresh_disk_list(mtm);
            }
            PanelMode::Launcher => {
                let results = {
                    let apps = self.ivars().installed_apps.borrow();
                    let activities = self.all_unified_activities();
                    let dyn_st = self.ivars().dynamic_settings.borrow();
                    let jobs = self.ivars().jobs_list.borrow();
                    let job_statuses = self.ivars().job_statuses.borrow();
                    let cb = self.ivars().clipboard.borrow();
                    let frec = self.ivars().frecency.borrow();
                    let sem = self.ivars().semantic_boosts.borrow();
                    let ctx = SearchContext {
                        apps: &apps,
                        activities: &activities,
                        dynamic_settings: &dyn_st,
                        jobs: &jobs,
                        job_statuses: &job_statuses,
                        job_sub_filter: self.ivars().job_sub_filter.get(),
                        clipboard_items: &cb.items,
                        frecency: &frec,
                        semantic_boosts: &sem,
                    };
                    search::run_search(&query, self.ivars().category.get(), &ctx)
                };
                let max_idx = results.len().saturating_sub(1);
                if self.ivars().selected_idx.get() > max_idx {
                    self.ivars().selected_idx.set(max_idx);
                }
                *self.ivars().launcher_results.borrow_mut() = results;
                self.render_launcher_rows(mtm);
            }
            PanelMode::Clipboard => {}
        }
    }

    fn resolve_icon(&self, app_path: Option<&str>, bundle_id: Option<&str>, symbol: &str) -> Option<Retained<NSImage>> {
        let key = if let Some(p) = app_path {
            format!("path:{p}")
        } else if let Some(b) = bundle_id {
            format!("bid:{b}")
        } else {
            format!("sym:{symbol}")
        };
        if let Some(cached) = self.ivars().icon_cache.borrow().get(&key) {
            return Some(cached.clone());
        }
        let img = if let Some(p) = app_path {
            Some(NSWorkspace::sharedWorkspace().iconForFile(&NSString::from_str(p)))
        } else if let Some(b) = bundle_id {
            NSWorkspace::sharedWorkspace()
                .URLForApplicationWithBundleIdentifier(&NSString::from_str(b))
                .and_then(|u| u.path())
                .map(|p| NSWorkspace::sharedWorkspace().iconForFile(&p))
        } else {
            None
        }
        .or_else(|| {
            let sym = NSImage::imageWithSystemSymbolName_accessibilityDescription(
                &NSString::from_str(symbol),
                None,
            )?;
            sym.setTemplate(true);
            Some(sym)
        });
        if let Some(ref i) = img {
            // Keep cached icons compact (32x32pt = crisp 64px Retina) to minimize RAM footprint
            i.setSize(CGSize::new(32.0, 32.0));
            let mut cache = self.ivars().icon_cache.borrow_mut();
            if cache.len() > 64 {
                cache.clear();
            }
            cache.insert(key, i.clone());
        }
        img
    }

    fn resolve_job_icon(&self, job: &JobDef) -> Option<Retained<NSImage>> {
        let raw = job.icon_path.as_deref()?.trim();
        if raw.is_empty() {
            return None;
        }
        let key = format!("job:{raw}");
        if let Some(cached) = self.ivars().icon_cache.borrow().get(&key) {
            return Some(cached.clone());
        }
        let img = crate::icons::load_job_icon(job)?;
        let mut cache = self.ivars().icon_cache.borrow_mut();
        if cache.len() > 64 {
            cache.clear();
        }
        cache.insert(key, img.clone());
        Some(img)
    }

    fn refresh_tasks_list_preserving_pid(&self, mtm: MainThreadMarker, keep_pid: Option<i32>) {
        let query = self.current_query();
        let q = query.trim();
        let view_mode = self.ivars().task_view_mode.get();
        let sort_by = self.ivars().task_sort.get();

        let mut list: Vec<TaskEntry> = {
            let src = match view_mode {
                TaskViewMode::Apps => self.ivars().task_apps_raw.borrow(),
                TaskViewMode::AllProcesses => self.ivars().task_procs_raw.borrow(),
            };
            if q.is_empty() {
                src.clone()
            } else {
                filter_task_entries(&src, q)
            }
        };

        process_mgr::sort_tasks(&mut list, sort_by);
        list.truncate(80);

        if let Some(pid) = keep_pid {
            if let Some(pos) = list.iter().position(|t| t.pid == pid) {
                self.ivars().selected_idx.set(pos);
            }
        }
        let max_idx = list.len().saturating_sub(1);
        if self.ivars().selected_idx.get() > max_idx {
            self.ivars().selected_idx.set(max_idx);
        }

        *self.ivars().task_filtered.borrow_mut() = list;
        self.render_task_rows(mtm);
    }

    fn render_task_rows(&self, mtm: MainThreadMarker) {
        let Some(doc) = self.ivars().doc_view.borrow().clone() else {
            return;
        };
        let Some(sv) = self.ivars().scroll_view.borrow().clone() else {
            return;
        };
        for sub in doc.subviews().iter() {
            sub.removeFromSuperview();
        }
        self.ivars().row_views.borrow_mut().clear();

        let tasks = self.ivars().task_filtered.borrow();
        let sel_idx = self.ivars().selected_idx.get();
        let width = sv.frame().size.width - 10.0;
        let row_h = 46.0;
        let gap = 3.0;
        let total_h = if tasks.is_empty() {
            sv.frame().size.height
        } else {
            (tasks.len() as f64 * (row_h + gap) + 6.0).max(sv.frame().size.height)
        };
        doc.setFrame(CGRect::new(CGPoint::new(0.0, 0.0), CGSize::new(width, total_h)));

        if tasks.is_empty() {
            let msg = if self.ivars().task_summary.borrow().process_count == 0 {
                "Measuring running apps & resources…"
            } else {
                "No matching running apps or processes"
            };
            let empty = make_label(
                mtm,
                msg,
                CGRect::new(CGPoint::new(16.0, 40.0), CGSize::new(width - 32.0, 22.0)),
                NSFont::systemFontOfSize(12.5),
                NSColor::colorWithCalibratedWhite_alpha(1.0, 0.44),
            );
            empty.setAlignment(NSTextAlignment::Center);
            doc.addSubview(&empty);
            return;
        }

        let mut rows_vec = Vec::with_capacity(tasks.len());
        let rw = width - 8.0;
        for (i, task) in tasks.iter().enumerate() {
            let y = 3.0 + i as f64 * (row_h + gap);
            let row = CastRowView::new(
                mtm,
                CGRect::new(CGPoint::new(4.0, y), CGSize::new(rw, row_h)),
                i,
                i == sel_idx,
                false,
                self,
                sel!(onRowClicked:),
            );

            // Left icon
            let iv = NSImageView::initWithFrame(
                mtm.alloc(),
                CGRect::new(CGPoint::new(14.0, 10.0), CGSize::new(26.0, 26.0)),
            );
            iv.setImageScaling(NSImageScaling::ScaleProportionallyUpOrDown);
            let fallback_sym = if task.is_gui_app {
                "app.fill"
            } else if task.is_menu_bar_app {
                "menubar.rectangle"
            } else {
                "cpu"
            };
            if let Some(img) = self.resolve_icon(
                task.app_path.as_deref(),
                (!task.bundle_id.is_empty()).then_some(task.bundle_id.as_str()),
                fallback_sym,
            ) {
                iv.setImage(Some(&img));
                if task.app_path.is_none() && task.bundle_id.is_empty() {
                    iv.setContentTintColor(Some(&NSColor::colorWithSRGBRed_green_blue_alpha(
                        0.45, 0.85, 0.94, 0.85,
                    )));
                }
            }
            row.addSubview(&iv);

            // Right columns: [CPU %] [Memory] [Quit] [Kill]
            let actions_w = 104.0;
            let mem_w = 72.0;
            let cpu_w = 56.0;
            let right_total = actions_w + mem_w + cpu_w + 26.0;
            let text_w = (rw - 54.0 - right_total).max(110.0);

            let title_lbl = make_label(
                mtm,
                &task.name,
                CGRect::new(CGPoint::new(48.0, 6.0), CGSize::new(text_w, 18.0)),
                NSFont::systemFontOfSize_weight(13.0, 0.25),
                NSColor::whiteColor(),
            );
            title_lbl.setUsesSingleLineMode(true);
            title_lbl.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
            row.addSubview(&title_lbl);

            let sub_lbl = make_label(
                mtm,
                &task.subtitle,
                CGRect::new(CGPoint::new(48.0, 24.0), CGSize::new(text_w, 15.0)),
                NSFont::systemFontOfSize(10.5),
                NSColor::colorWithCalibratedWhite_alpha(1.0, 0.46),
            );
            sub_lbl.setUsesSingleLineMode(true);
            sub_lbl.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
            row.addSubview(&sub_lbl);

            // CPU % column
            let cpu_x = rw - actions_w - mem_w - cpu_w - 20.0;
            let cpu_color = if task.cpu_percent >= 50.0 {
                NSColor::colorWithSRGBRed_green_blue_alpha(1.0, 0.44, 0.42, 0.98)
            } else if task.cpu_percent >= 12.0 {
                NSColor::colorWithSRGBRed_green_blue_alpha(1.0, 0.78, 0.36, 0.96)
            } else if task.cpu_percent >= 1.0 {
                NSColor::colorWithSRGBRed_green_blue_alpha(0.38, 0.90, 0.94, 0.92)
            } else {
                NSColor::colorWithCalibratedWhite_alpha(1.0, 0.44)
            };
            let cpu_lbl = make_label(
                mtm,
                &process_mgr::format_cpu_percent(task.cpu_percent),
                CGRect::new(CGPoint::new(cpu_x, 15.0), CGSize::new(cpu_w, 16.0)),
                NSFont::monospacedDigitSystemFontOfSize_weight(11.5, 0.2),
                cpu_color,
            );
            cpu_lbl.setUsesSingleLineMode(true);
            let cpu_h = cpu_lbl.fittingSize().height;
            cpu_lbl.setFrame(CGRect::new(
                CGPoint::new(cpu_x, (row_h - cpu_h) * 0.5),
                CGSize::new(cpu_w, cpu_h),
            ));
            cpu_lbl.setAlignment(NSTextAlignment::Right);
            row.addSubview(&cpu_lbl);

            // Memory column
            let mem_x = rw - actions_w - mem_w - 14.0;
            let mem_mb = task.memory_bytes as f64 / (1024.0 * 1024.0);
            let mem_color = if mem_mb >= 800.0 {
                NSColor::colorWithSRGBRed_green_blue_alpha(1.0, 0.48, 0.44, 0.98)
            } else if mem_mb >= 250.0 {
                NSColor::colorWithSRGBRed_green_blue_alpha(1.0, 0.80, 0.40, 0.96)
            } else {
                NSColor::colorWithCalibratedWhite_alpha(0.95, 0.84)
            };
            let mem_lbl = make_label(
                mtm,
                &process_mgr::format_memory_bytes(task.memory_bytes),
                CGRect::new(CGPoint::new(mem_x, 15.0), CGSize::new(mem_w, 16.0)),
                NSFont::monospacedDigitSystemFontOfSize_weight(11.5, 0.25),
                mem_color,
            );
            mem_lbl.setUsesSingleLineMode(true);
            let mem_h = mem_lbl.fittingSize().height;
            mem_lbl.setFrame(CGRect::new(
                CGPoint::new(mem_x, (row_h - mem_h) * 0.5),
                CGSize::new(mem_w, mem_h),
            ));
            mem_lbl.setAlignment(NSTextAlignment::Right);
            row.addSubview(&mem_lbl);

            // Quit & Force Kill action buttons
            if task.can_terminate {
                let pid_str = task.pid.to_string();
                let quit_btn = CastPillButton::new(
                    mtm,
                    CGRect::new(CGPoint::new(rw - 102.0, 12.0), CGSize::new(44.0, 22.0)),
                    7.0,
                );
                quit_btn.set_tag_str(&pid_str);
                quit_btn.setTitle(&NSString::from_str("Quit"));
                quit_btn.setFont(Some(&NSFont::systemFontOfSize_weight(10.5, 0.2)));
                quit_btn.setContentTintColor(Some(&NSColor::colorWithCalibratedWhite_alpha(1.0, 0.72)));
                quit_btn.setToolTip(Some(&NSString::from_str("Graceful Quit (⌘Q)")));
                unsafe {
                    quit_btn.setTarget(Some(self));
                    quit_btn.setAction(Some(sel!(onTaskQuitClicked:)));
                }
                row.addSubview(&quit_btn);

                let kill_btn = CastPillButton::new(
                    mtm,
                    CGRect::new(CGPoint::new(rw - 54.0, 12.0), CGSize::new(44.0, 22.0)),
                    7.0,
                );
                kill_btn.set_tag_str(&pid_str);
                kill_btn.set_danger(true);
                kill_btn.setTitle(&NSString::from_str("Kill"));
                kill_btn.setFont(Some(&NSFont::systemFontOfSize_weight(10.5, 0.3)));
                kill_btn.setContentTintColor(Some(&NSColor::colorWithSRGBRed_green_blue_alpha(
                    1.0, 0.56, 0.54, 0.98,
                )));
                kill_btn.setToolTip(Some(&NSString::from_str("Force Kill (⌘⌫)")));
                unsafe {
                    kill_btn.setTarget(Some(self));
                    kill_btn.setAction(Some(sel!(onTaskKillClicked:)));
                }
                row.addSubview(&kill_btn);
            } else {
                let tag = if task.pid == std::process::id() as i32 {
                    "Self"
                } else {
                    "Protected"
                };
                let prot_lbl = make_label(
                    mtm,
                    tag,
                    CGRect::new(CGPoint::new(rw - 92.0, 15.0), CGSize::new(80.0, 16.0)),
                    NSFont::systemFontOfSize_weight(10.0, 0.15),
                    NSColor::colorWithCalibratedWhite_alpha(1.0, 0.32),
                );
                prot_lbl.setUsesSingleLineMode(true);
                let prot_h = prot_lbl.fittingSize().height;
                prot_lbl.setFrame(CGRect::new(
                    CGPoint::new(rw - 92.0, (row_h - prot_h) * 0.5),
                    CGSize::new(80.0, prot_h),
                ));
                prot_lbl.setAlignment(NSTextAlignment::Right);
                row.addSubview(&prot_lbl);
            }

            doc.addSubview(&row);
            rows_vec.push(row);
        }

        *self.ivars().row_views.borrow_mut() = rows_vec;
        self.scroll_selected_into_view();
    }

    fn resolve_disk_icon(&self, entry: &DiskEntry) -> Option<Retained<NSImage>> {
        let is_home_top = *self.ivars().disk_root.borrow() == disk_mgr::default_disk_root();
        let key = if entry.is_dir && entry.name.ends_with(".app") {
            format!("dapp:{}", entry.path.to_string_lossy())
        } else if entry.is_dir && is_home_top {
            format!("dtop:{}", entry.path.to_string_lossy())
        } else if entry.is_dir {
            "ddir".to_string()
        } else if !entry.ext.is_empty() {
            format!("dext:{}", entry.ext)
        } else {
            "dfile".to_string()
        };
        if let Some(cached) = self.ivars().icon_cache.borrow().get(&key) {
            return Some(cached.clone());
        }
        let img = NSWorkspace::sharedWorkspace()
            .iconForFile(&NSString::from_str(&entry.path.to_string_lossy()));
        img.setSize(CGSize::new(32.0, 32.0));
        let mut cache = self.ivars().icon_cache.borrow_mut();
        if cache.len() > 64 {
            cache.clear();
        }
        cache.insert(key, img.clone());
        Some(img)
    }

    fn refresh_disk_list(&self, mtm: MainThreadMarker) {
        let query = self.current_query();
        let q = query.trim();
        let mode = self.ivars().disk_mode.get();
        let sort_by = self.ivars().disk_sort.get();

        let is_path_jump = q.starts_with('/') || q.starts_with('~');
        let mut list: Vec<DiskEntry> = if is_path_jump {
            disk_mgr::resolve_path_query_candidates(q, 24)
        } else {
            match mode {
                DiskViewMode::Browse => {
                    let src = self.ivars().disk_browse_entries.borrow();
                    if q.is_empty() {
                        src.clone()
                    } else {
                        filter_disk_browse_entries(&src, q)
                    }
                }
                DiskViewMode::Files => self.ivars().disk_search_entries.borrow().clone(),
            }
        };

        if !is_path_jump {
            disk_mgr::sort_disk_entries(&mut list, sort_by);
            list.truncate(80);
        }

        let max_idx = list.len().saturating_sub(1);
        if self.ivars().selected_idx.get() > max_idx {
            self.ivars().selected_idx.set(max_idx);
        }
        *self.ivars().disk_filtered.borrow_mut() = list;
        self.render_disk_rows(mtm);
    }

    fn render_disk_rows(&self, mtm: MainThreadMarker) {
        let Some(doc) = self.ivars().doc_view.borrow().clone() else {
            return;
        };
        let Some(sv) = self.ivars().scroll_view.borrow().clone() else {
            return;
        };
        for sub in doc.subviews().iter() {
            sub.removeFromSuperview();
        }
        self.ivars().row_views.borrow_mut().clear();

        let entries = self.ivars().disk_filtered.borrow();
        let sel_idx = self.ivars().selected_idx.get();
        let mode = self.ivars().disk_mode.get();
        let width = sv.frame().size.width - 10.0;
        let row_h = 46.0;
        let gap = 3.0;
        let total_h = if entries.is_empty() {
            sv.frame().size.height
        } else {
            (entries.len() as f64 * (row_h + gap) + 6.0).max(sv.frame().size.height)
        };
        doc.setFrame(CGRect::new(CGPoint::new(0.0, 0.0), CGSize::new(width, total_h)));

        if entries.is_empty() {
            let q_trim = self.current_query();
            let q_t = q_trim.trim();
            let msg = if q_t.starts_with('/') || q_t.starts_with('~') {
                "No folder found at that path"
            } else if self.ivars().disk_scanning.get() && mode == DiskViewMode::Browse {
                "Scanning folder sizes…"
            } else if self.ivars().disk_search_in_flight.get() && mode == DiskViewMode::Files {
                "Searching files with Spotlight…"
            } else if mode == DiskViewMode::Files {
                "No matching files in current folder (type a filename or press ⌘H for Places)"
            } else {
                "Folder is empty or no items match filter"
            };
            let empty = make_label(
                mtm,
                msg,
                CGRect::new(CGPoint::new(16.0, 40.0), CGSize::new(width - 32.0, 22.0)),
                NSFont::systemFontOfSize(12.5),
                NSColor::colorWithCalibratedWhite_alpha(1.0, 0.44),
            );
            empty.setAlignment(NSTextAlignment::Center);
            doc.addSubview(&empty);
            return;
        }

        let mut rows_vec = Vec::with_capacity(entries.len());
        let rw = width - 8.0;
        let scan_truncated = self.ivars().disk_scan_truncated.get();
        let scan_ms = self.ivars().disk_scan_ms.get();

        for (i, entry) in entries.iter().enumerate() {
            let y = 3.0 + i as f64 * (row_h + gap);
            let row = CastRowView::new(
                mtm,
                CGRect::new(CGPoint::new(4.0, y), CGSize::new(rw, row_h)),
                i,
                i == sel_idx,
                false,
                self,
                sel!(onRowClicked:),
            );

            // Native macOS file/folder icon
            let iv = NSImageView::initWithFrame(
                mtm.alloc(),
                CGRect::new(CGPoint::new(14.0, 10.0), CGSize::new(26.0, 26.0)),
            );
            iv.setImageScaling(NSImageScaling::ScaleProportionallyUpOrDown);
            if let Some(img) = self.resolve_disk_icon(entry) {
                iv.setImage(Some(&img));
            }
            row.addSubview(&iv);

            let is_jump = entry.ext == "jump";
            // Right columns: [Share Bar (54)] [Size (74)] [Finder (36)] [Trash (40)]
            let actions_w = 88.0;
            let size_w = 74.0;
            let bar_w = 54.0;
            let right_total = if is_jump { 104.0 } else { actions_w + size_w + bar_w + 30.0 };
            let text_w = (rw - 54.0 - right_total).max(110.0);

            let display_name = if is_jump {
                if entry.name == "/" {
                    "/".to_string()
                } else {
                    format!("{}/", entry.name)
                }
            } else if entry.is_dir {
                format!("{}/", entry.name)
            } else {
                entry.name.clone()
            };
            let title_lbl = make_label(
                mtm,
                &display_name,
                CGRect::new(CGPoint::new(48.0, 6.0), CGSize::new(text_w, 18.0)),
                NSFont::systemFontOfSize_weight(13.0, 0.25),
                NSColor::whiteColor(),
            );
            title_lbl.setUsesSingleLineMode(true);
            title_lbl.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
            row.addSubview(&title_lbl);

            let subtitle = if is_jump {
                entry.parent_display.clone()
            } else {
                match mode {
                    DiskViewMode::Browse => {
                        let pct = (entry.share_ratio * 100.0).clamp(0.0, 100.0);
                        let trunc_hint = if i == 0 && scan_truncated {
                            format!(" · partial ({scan_ms}ms)")
                        } else {
                            String::new()
                        };
                        if entry.is_symlink {
                            format!("Symlink · {:.1}%{trunc_hint}", pct)
                        } else if entry.is_dir {
                            format!("{} items · {:.1}%{trunc_hint}", entry.item_count, pct)
                        } else if !entry.ext.is_empty() {
                            format!("{} · {:.1}%{trunc_hint}", entry.ext.to_uppercase(), pct)
                        } else {
                            format!("File · {:.1}%{trunc_hint}", pct)
                        }
                    }
                    DiskViewMode::Files => {
                        if !entry.ext.is_empty() {
                            format!("{} · {}", entry.parent_display, entry.ext.to_uppercase())
                        } else {
                            entry.parent_display.clone()
                        }
                    }
                }
            };
            let sub_lbl = make_label(
                mtm,
                &subtitle,
                CGRect::new(CGPoint::new(48.0, 24.0), CGSize::new(text_w, 15.0)),
                NSFont::systemFontOfSize(10.5),
                if is_jump {
                    NSColor::colorWithSRGBRed_green_blue_alpha(0.38, 0.90, 0.94, 0.78)
                } else {
                    NSColor::colorWithCalibratedWhite_alpha(1.0, 0.46)
                },
            );
            sub_lbl.setUsesSingleLineMode(true);
            sub_lbl.setLineBreakMode(NSLineBreakMode::ByTruncatingMiddle);
            row.addSubview(&sub_lbl);

            if is_jump {
                let go_lbl = make_label(
                    mtm,
                    "Go ↩",
                    CGRect::new(CGPoint::new(rw - 76.0, 14.0), CGSize::new(62.0, 18.0)),
                    NSFont::systemFontOfSize_weight(11.0, 0.28),
                    NSColor::colorWithSRGBRed_green_blue_alpha(0.38, 0.90, 0.94, 0.92),
                );
                let gh = go_lbl.fittingSize().height;
                go_lbl.setFrame(CGRect::new(
                    CGPoint::new(rw - 76.0, (row_h - gh) * 0.5),
                    CGSize::new(62.0, gh),
                ));
                go_lbl.setAlignment(NSTextAlignment::Right);
                row.addSubview(&go_lbl);
                doc.addSubview(&row);
                rows_vec.push(row);
                continue;
            }

            // Proportional size bar
            let bar_x = rw - actions_w - size_w - bar_w - 22.0;
            let track = make_meter_track(
                mtm,
                CGRect::new(CGPoint::new(bar_x, (row_h - 6.0) * 0.5), CGSize::new(bar_w, 6.0)),
            );
            let fill_w = (bar_w * entry.share_ratio.clamp(0.0, 1.0)).clamp(2.0, bar_w);
            let fill = make_meter_fill(mtm, CGRect::new(CGPoint::new(0.0, 0.0), CGSize::new(fill_w, 6.0)));
            let size_color = if entry.size_bytes >= 2 * 1024 * 1024 * 1024 {
                NSColor::colorWithSRGBRed_green_blue_alpha(1.0, 0.48, 0.44, 0.98)
            } else if entry.size_bytes >= 256 * 1024 * 1024 {
                NSColor::colorWithSRGBRed_green_blue_alpha(1.0, 0.80, 0.40, 0.96)
            } else {
                NSColor::colorWithSRGBRed_green_blue_alpha(0.38, 0.90, 0.94, 0.92)
            };
            if let Some(l) = fill.layer() {
                let c = size_color.CGColor();
                l.setBackgroundColor(Some(&c));
            }
            track.addSubview(&fill);
            row.addSubview(&track);

            // Formatted allocated size
            let size_x = rw - actions_w - size_w - 14.0;
            let size_lbl = make_label(
                mtm,
                &disk_mgr::format_disk_bytes(entry.size_bytes),
                CGRect::new(CGPoint::new(size_x, 15.0), CGSize::new(size_w, 16.0)),
                NSFont::monospacedDigitSystemFontOfSize_weight(11.5, 0.25),
                size_color,
            );
            size_lbl.setUsesSingleLineMode(true);
            let size_h = size_lbl.fittingSize().height;
            size_lbl.setFrame(CGRect::new(
                CGPoint::new(size_x, (row_h - size_h) * 0.5),
                CGSize::new(size_w, size_h),
            ));
            size_lbl.setAlignment(NSTextAlignment::Right);
            row.addSubview(&size_lbl);

            // Reveal in Finder button
            let idx_str = i.to_string();
            let reveal_btn = CastPillButton::new(
                mtm,
                CGRect::new(CGPoint::new(rw - 88.0, 12.0), CGSize::new(36.0, 22.0)),
                7.0,
            );
            reveal_btn.set_tag_str(&idx_str);
            if let Some(img) = NSImage::imageWithSystemSymbolName_accessibilityDescription(
                &NSString::from_str("folder"),
                None,
            ) {
                img.setTemplate(true);
                reveal_btn.setImage(Some(&img));
            } else {
                reveal_btn.setTitle(&NSString::from_str("Show"));
            }
            reveal_btn.setContentTintColor(Some(&NSColor::colorWithCalibratedWhite_alpha(1.0, 0.72)));
            reveal_btn.setToolTip(Some(&NSString::from_str("Reveal in Finder (⌘O)")));
            unsafe {
                reveal_btn.setTarget(Some(self));
                reveal_btn.setAction(Some(sel!(onDiskRevealClicked:)));
            }
            row.addSubview(&reveal_btn);

            // Safe Move to Trash button (protected system/root paths never get a Trash button)
            if entry.can_trash {
                let trash_btn = CastPillButton::new(
                    mtm,
                    CGRect::new(CGPoint::new(rw - 48.0, 12.0), CGSize::new(40.0, 22.0)),
                    7.0,
                );
                trash_btn.set_tag_str(&idx_str);
                trash_btn.set_danger(true);
                if let Some(img) = NSImage::imageWithSystemSymbolName_accessibilityDescription(
                    &NSString::from_str("trash"),
                    None,
                ) {
                    img.setTemplate(true);
                    trash_btn.setImage(Some(&img));
                } else {
                    trash_btn.setTitle(&NSString::from_str("Del"));
                }
                trash_btn.setContentTintColor(Some(&NSColor::colorWithSRGBRed_green_blue_alpha(
                    1.0, 0.56, 0.54, 0.98,
                )));
                trash_btn.setToolTip(Some(&NSString::from_str("Move to Trash (⌘⌫)")));
                unsafe {
                    trash_btn.setTarget(Some(self));
                    trash_btn.setAction(Some(sel!(onDiskTrashClicked:)));
                }
                row.addSubview(&trash_btn);
            } else {
                let prot_lbl = make_label(
                    mtm,
                    "Locked",
                    CGRect::new(CGPoint::new(rw - 50.0, 15.0), CGSize::new(44.0, 16.0)),
                    NSFont::systemFontOfSize_weight(9.5, 0.15),
                    NSColor::colorWithCalibratedWhite_alpha(1.0, 0.30),
                );
                prot_lbl.setUsesSingleLineMode(true);
                let prot_h = prot_lbl.fittingSize().height;
                prot_lbl.setFrame(CGRect::new(
                    CGPoint::new(rw - 50.0, (row_h - prot_h) * 0.5),
                    CGSize::new(44.0, prot_h),
                ));
                prot_lbl.setAlignment(NSTextAlignment::Right);
                row.addSubview(&prot_lbl);
            }

            doc.addSubview(&row);
            rows_vec.push(row);
        }

        *self.ivars().row_views.borrow_mut() = rows_vec;
        self.scroll_selected_into_view();
    }

    fn render_launcher_rows(&self, mtm: MainThreadMarker) {
        let Some(doc) = self.ivars().doc_view.borrow().clone() else {
            return;
        };
        let Some(sv) = self.ivars().scroll_view.borrow().clone() else {
            return;
        };
        for sub in doc.subviews().iter() {
            sub.removeFromSuperview();
        }
        self.ivars().row_views.borrow_mut().clear();

        let results = self.ivars().launcher_results.borrow();
        let sel_idx = self.ivars().selected_idx.get();
        let width = sv.frame().size.width - 10.0;
        let row_h = 48.0;
        let gap = 3.0;
        let total_h = if results.is_empty() {
            sv.frame().size.height
        } else {
            (results.len() as f64 * (row_h + gap) + 6.0).max(sv.frame().size.height)
        };
        doc.setFrame(CGRect::new(CGPoint::new(0.0, 0.0), CGSize::new(width, total_h)));

        if results.is_empty() {
            let empty = make_label(
                mtm,
                "No matches — try app name, Safari tab, System Setting, or `1280 * 0.75`",
                CGRect::new(CGPoint::new(16.0, 40.0), CGSize::new(width - 32.0, 22.0)),
                NSFont::systemFontOfSize(12.5),
                NSColor::colorWithCalibratedWhite_alpha(1.0, 0.42),
            );
            empty.setAlignment(NSTextAlignment::Center);
            doc.addSubview(&empty);
            return;
        }

        let mut rows_vec = Vec::with_capacity(results.len());
        for (i, item) in results.iter().enumerate() {
            let y = 3.0 + i as f64 * (row_h + gap);
            let row = CastRowView::new(
                mtm,
                CGRect::new(CGPoint::new(4.0, y), CGSize::new(width - 8.0, row_h)),
                i,
                i == sel_idx,
                false,
                self,
                sel!(onRowClicked:),
            );

            // Left icon
            let iv = NSImageView::initWithFrame(
                mtm.alloc(),
                CGRect::new(CGPoint::new(14.0, 11.0), CGSize::new(26.0, 26.0)),
            );
            iv.setImageScaling(NSImageScaling::ScaleProportionallyUpOrDown);
            let custom_job_icon = match &item.payload {
                ItemPayload::Job { job, .. } => self.resolve_job_icon(job),
                _ => None,
            };
            let has_custom_job_icon = custom_job_icon.is_some();
            if let Some(img) = custom_job_icon {
                iv.setWantsLayer(true);
                if let Some(l) = iv.layer() {
                    l.setCornerRadius(6.0);
                    l.setMasksToBounds(true);
                }
                iv.setImage(Some(&img));
            } else if let Some(img) = self.resolve_icon(
                item.icon_app_path.as_deref(),
                item.icon_bundle_id.as_deref(),
                item.icon_symbol,
            ) {
                iv.setImage(Some(&img));
                if item.icon_app_path.is_none() && item.icon_bundle_id.is_none() {
                    iv.setContentTintColor(Some(&badge_tint_color(&item.badge)));
                }
            }
            row.addSubview(&iv);

            // Live Activity status indicator dot (bottom-right of icon: amber/coral = Attention, emerald = Active)
            if let Some(st) = item.status {
                if matches!(st, ActivityStatus::Attention | ActivityStatus::Active) {
                    let dot = NSView::initWithFrame(
                        mtm.alloc(),
                        CGRect::new(CGPoint::new(34.0, 29.0), CGSize::new(8.0, 8.0)),
                    );
                    dot.setWantsLayer(true);
                    if let Some(l) = dot.layer() {
                        l.setCornerRadius(4.0);
                        l.setMasksToBounds(true);
                        let fill = status_dot_color(st).CGColor();
                        l.setBackgroundColor(Some(&fill));
                        l.setBorderWidth(1.2);
                        let ring = NSColor::colorWithSRGBRed_green_blue_alpha(0.06, 0.07, 0.095, 0.96)
                            .CGColor();
                        l.setBorderColor(Some(&ring));
                    }
                    row.addSubview(&dot);
                }
            }

            // Right state pill (for Attention / Active) + provider badge + shortcut / ⌘1-9
            let state_pill_w = item
                .state_label
                .as_ref()
                .filter(|_| matches!(item.status, Some(ActivityStatus::Attention | ActivityStatus::Active)))
                .map(|l| (l.len() as f64 * 6.2 + 14.0).clamp(44.0, 74.0))
                .unwrap_or(0.0);
            let badge_w = (item.badge.chars().count() as f64 * 6.5 + 18.0).clamp(48.0, 108.0);
            let hint_text = if !item.shortcut_hint.is_empty() {
                item.shortcut_hint.clone()
            } else if i < 9 {
                format!("⌘{}", i + 1)
            } else {
                String::new()
            };
            let hint_w = if hint_text.is_empty() { 0.0 } else { 48.0 };
            let state_gap = if state_pill_w > 0.0 { 5.0 } else { 0.0 };
            let right_reserved = state_pill_w + state_gap + badge_w + hint_w + 22.0;

            let display_title: &str = match &item.payload {
                ItemPayload::Job { job, .. } if has_custom_job_icon => job.title.as_str(),
                _ => item.title.as_str(),
            };
            let title_lbl = make_label(
                mtm,
                display_title,
                CGRect::new(
                    CGPoint::new(48.0, 7.0),
                    CGSize::new((width - 8.0 - 54.0 - right_reserved).max(120.0), 19.0),
                ),
                NSFont::systemFontOfSize_weight(13.5, 0.25),
                NSColor::whiteColor(),
            );
            title_lbl.setUsesSingleLineMode(true);
            title_lbl.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
            row.addSubview(&title_lbl);

            let sub_lbl = make_label(
                mtm,
                &item.subtitle,
                CGRect::new(
                    CGPoint::new(48.0, 26.0),
                    CGSize::new((width - 8.0 - 54.0 - right_reserved).max(120.0), 16.0),
                ),
                NSFont::systemFontOfSize(11.0),
                NSColor::colorWithCalibratedWhite_alpha(1.0, 0.50),
            );
            sub_lbl.setUsesSingleLineMode(true);
            sub_lbl.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
            row.addSubview(&sub_lbl);

            let badge_x = width - 8.0 - 12.0 - hint_w - badge_w;
            if state_pill_w > 0.0 {
                if let (Some(st), Some(st_lbl)) = (item.status, &item.state_label) {
                    let st_pill = make_badge_pill(
                        mtm,
                        st_lbl,
                        CGRect::new(
                            CGPoint::new(badge_x - state_gap - state_pill_w, (row_h - 20.0) * 0.5),
                            CGSize::new(state_pill_w, 20.0),
                        ),
                        status_dot_color(st),
                    );
                    row.addSubview(&st_pill);
                }
            }
            let badge_pill = make_badge_pill(
                mtm,
                &item.badge,
                CGRect::new(CGPoint::new(badge_x, (row_h - 20.0) * 0.5), CGSize::new(badge_w, 20.0)),
                badge_tint_color(&item.badge),
            );
            row.addSubview(&badge_pill);

            if !hint_text.is_empty() {
                let hint_lbl = make_label(
                    mtm,
                    &hint_text,
                    CGRect::new(
                        CGPoint::new(width - 8.0 - 10.0 - hint_w, 16.0),
                        CGSize::new(hint_w, 16.0),
                    ),
                    NSFont::monospacedDigitSystemFontOfSize_weight(10.5, 0.1),
                    NSColor::colorWithCalibratedWhite_alpha(1.0, 0.38),
                );
                hint_lbl.setUsesSingleLineMode(true);
                let hint_h = hint_lbl.fittingSize().height;
                hint_lbl.setFrame(CGRect::new(
                    CGPoint::new(width - 8.0 - 10.0 - hint_w, (row_h - hint_h) * 0.5),
                    CGSize::new(hint_w, hint_h),
                ));
                hint_lbl.setAlignment(NSTextAlignment::Right);
                row.addSubview(&hint_lbl);
            }

            doc.addSubview(&row);
            rows_vec.push(row);
        }

        *self.ivars().row_views.borrow_mut() = rows_vec;
        self.scroll_selected_into_view();
    }

    fn render_clipboard_cards(&self, mtm: MainThreadMarker) {
        let Some(doc) = self.ivars().doc_view.borrow().clone() else {
            return;
        };
        let Some(sv) = self.ivars().scroll_view.borrow().clone() else {
            return;
        };
        for sub in doc.subviews().iter() {
            sub.removeFromSuperview();
        }
        self.ivars().row_views.borrow_mut().clear();

        let items = self.ivars().clipboard_filtered.borrow();
        let sel_idx = self.ivars().selected_idx.get();
        let width = sv.frame().size.width - 8.0;

        if items.is_empty() {
            doc.setFrame(CGRect::new(
                CGPoint::new(0.0, 0.0),
                CGSize::new(width, sv.frame().size.height),
            ));
            let empty = make_label(
                mtm,
                "Clipboard history is empty\nCopy text or screenshots anywhere — passwords are excluded automatically",
                CGRect::new(CGPoint::new(20.0, 80.0), CGSize::new(width - 40.0, 44.0)),
                NSFont::systemFontOfSize(12.0),
                NSColor::colorWithCalibratedWhite_alpha(1.0, 0.44),
            );
            empty.setAlignment(NSTextAlignment::Center);
            doc.addSubview(&empty);
            return;
        }

        let mut y = 4.0f64;
        let gap = 8.0;
        let mut rows_vec = Vec::with_capacity(items.len());

        for (i, item) in items.iter().enumerate() {
            let is_img = matches!(item.content, ClipboardContent::Image { .. });
            let preview = item.preview_text();
            let line_cnt = preview.lines().count().clamp(1, 3);
            let card_h = if is_img {
                114.0
            } else {
                34.0 + (line_cnt as f64 * 16.5) + 10.0
            };

            let card = CastRowView::new(
                mtm,
                CGRect::new(CGPoint::new(4.0, y), CGSize::new(width - 8.0, card_h)),
                i,
                i == sel_idx,
                true,
                self,
                sel!(onRowClicked:),
            );
            let cw = width - 8.0;

            // Header row: source app icon + app name + relative time + ⌘N + Pin + Delete
            let src_icon = NSImageView::initWithFrame(
                mtm.alloc(),
                CGRect::new(CGPoint::new(12.0, 8.0), CGSize::new(15.0, 15.0)),
            );
            src_icon.setImageScaling(NSImageScaling::ScaleProportionallyUpOrDown);
            if let Some(img) = self.resolve_icon(
                None,
                (!item.source_bundle_id.is_empty()).then_some(item.source_bundle_id.as_str()),
                if is_img { "photo.fill" } else { "doc.text.fill" },
            ) {
                src_icon.setImage(Some(&img));
            }
            card.addSubview(&src_icon);

            let meta_text = format!(
                "{} · {}",
                if item.source_app.is_empty() {
                    "Clipboard"
                } else {
                    item.source_app.as_str()
                },
                clipboard::format_relative_time(item.copied_at_unix)
            );
            let meta_lbl = make_label(
                mtm,
                &meta_text,
                CGRect::new(CGPoint::new(32.0, 8.0), CGSize::new(cw - 126.0, 15.0)),
                NSFont::systemFontOfSize(10.5),
                NSColor::colorWithCalibratedWhite_alpha(1.0, 0.48),
            );
            meta_lbl.setUsesSingleLineMode(true);
            meta_lbl.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
            card.addSubview(&meta_lbl);

            if i < 9 {
                let q_lbl = make_label(
                    mtm,
                    &format!("⌘{}", i + 1),
                    CGRect::new(CGPoint::new(cw - 88.0, 8.0), CGSize::new(28.0, 15.0)),
                    NSFont::monospacedDigitSystemFontOfSize_weight(10.0, 0.15),
                    NSColor::colorWithCalibratedWhite_alpha(1.0, 0.36),
                );
                q_lbl.setAlignment(NSTextAlignment::Right);
                card.addSubview(&q_lbl);
            }

            let pin_btn = CastPillButton::new(
                mtm,
                CGRect::new(CGPoint::new(cw - 56.0, 5.0), CGSize::new(22.0, 22.0)),
                6.0,
            );
            pin_btn.set_tag_str(&item.id);
            let pin_sym = if item.pinned { "pin.fill" } else { "pin" };
            if let Some(img) = NSImage::imageWithSystemSymbolName_accessibilityDescription(
                &NSString::from_str(pin_sym),
                None,
            ) {
                img.setTemplate(true);
                pin_btn.setImage(Some(&img));
            }
            let pin_tint = if item.pinned {
                NSColor::colorWithSRGBRed_green_blue_alpha(0.36, 0.90, 0.95, 0.98)
            } else {
                NSColor::colorWithCalibratedWhite_alpha(1.0, 0.40)
            };
            pin_btn.setContentTintColor(Some(&pin_tint));
            pin_btn.setToolTip(Some(&NSString::from_str("Pin / Unpin (⌘P)")));
            unsafe {
                pin_btn.setTarget(Some(self));
                pin_btn.setAction(Some(sel!(onClipboardPinClicked:)));
            }
            card.addSubview(&pin_btn);

            let del_btn = CastPillButton::new(
                mtm,
                CGRect::new(CGPoint::new(cw - 30.0, 5.0), CGSize::new(22.0, 22.0)),
                6.0,
            );
            del_btn.set_tag_str(&item.id);
            if let Some(img) = NSImage::imageWithSystemSymbolName_accessibilityDescription(
                &NSString::from_str("trash"),
                None,
            ) {
                img.setTemplate(true);
                del_btn.setImage(Some(&img));
            }
            del_btn.setContentTintColor(Some(&NSColor::colorWithSRGBRed_green_blue_alpha(
                1.0, 0.52, 0.50, 0.72,
            )));
            del_btn.setToolTip(Some(&NSString::from_str("Delete item (⌫ or ⌘⌫)")));
            unsafe {
                del_btn.setTarget(Some(self));
                del_btn.setAction(Some(sel!(onClipboardDeleteClicked:)));
            }
            card.addSubview(&del_btn);

            // Body: image thumbnail OR crisp multi-line text preview
            if let Some(path) = item.image_path() {
                let thumb = NSImageView::initWithFrame(
                    mtm.alloc(),
                    CGRect::new(CGPoint::new(12.0, 30.0), CGSize::new(140.0, 74.0)),
                );
                thumb.setWantsLayer(true);
                thumb.setImageScaling(NSImageScaling::ScaleProportionallyUpOrDown);
                if let Some(l) = thumb.layer() {
                    l.setCornerRadius(8.0);
                    l.setMasksToBounds(true);
                    let bg = NSColor::colorWithCalibratedWhite_alpha(1.0, 0.08).CGColor();
                    l.setBackgroundColor(Some(&bg));
                }
                if let Some(img) = clipboard::load_thumbnail_image(&path) {
                    thumb.setImage(Some(&img));
                }
                card.addSubview(&thumb);

                let dim_lbl = make_label(
                    mtm,
                    &preview,
                    CGRect::new(CGPoint::new(162.0, 56.0), CGSize::new(cw - 176.0, 20.0)),
                    NSFont::systemFontOfSize_weight(12.0, 0.2),
                    NSColor::colorWithCalibratedWhite_alpha(1.0, 0.78),
                );
                card.addSubview(&dim_lbl);
            } else {
                let body_lbl = make_label(
                    mtm,
                    &preview,
                    CGRect::new(
                        CGPoint::new(12.0, 29.0),
                        CGSize::new(cw - 24.0, card_h - 36.0),
                    ),
                    NSFont::systemFontOfSize(12.5),
                    NSColor::colorWithCalibratedWhite_alpha(0.96, 0.94),
                );
                body_lbl.setUsesSingleLineMode(false);
                body_lbl.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
                card.addSubview(&body_lbl);
            }

            doc.addSubview(&card);
            rows_vec.push(card);
            y += card_h + gap;
        }

        doc.setFrame(CGRect::new(
            CGPoint::new(0.0, 0.0),
            CGSize::new(width, (y + 4.0).max(sv.frame().size.height)),
        ));
        *self.ivars().row_views.borrow_mut() = rows_vec;
        self.scroll_selected_into_view();
    }

    fn render_shot_cards(&self, mtm: MainThreadMarker) {
        let Some(doc) = self.ivars().doc_view.borrow().clone() else {
            return;
        };
        let Some(sv) = self.ivars().scroll_view.borrow().clone() else {
            return;
        };
        for sub in doc.subviews().iter() {
            sub.removeFromSuperview();
        }
        self.ivars().row_views.borrow_mut().clear();

        let items = self.ivars().shots_filtered.borrow();
        let sel_idx = self.ivars().selected_idx.get();
        let width = sv.frame().size.width - 8.0;
        let retention_hours = self.ivars().config.borrow().screenshot_retention_hours;
        let ttl_lbl = config::format_retention_label(retention_hours);
        let now = config::now_unix();

        if items.is_empty() {
            doc.setFrame(CGRect::new(
                CGPoint::new(0.0, 0.0),
                CGSize::new(width, sv.frame().size.height),
            ));
            let handoff_on = self.ivars().config.borrow().capture_macos_handoff;
            let empty_msg = if handoff_on {
                format!(
                    "No temporary captures yet\nUse ⌘⇧5 / ⌘⇧4 / ⇧⌘2 or copy an image — auto-deleted after {ttl_lbl} unless kept"
                )
            } else {
                format!(
                    "No temporary captures yet\nCopy an image, press ⇧⌘2 (+ Shot), or toggle ⌘⇧5 ON above ({ttl_lbl} TTL)"
                )
            };
            let empty = make_label(
                mtm,
                &empty_msg,
                CGRect::new(CGPoint::new(20.0, 80.0), CGSize::new(width - 40.0, 46.0)),
                NSFont::systemFontOfSize(12.0),
                NSColor::colorWithCalibratedWhite_alpha(1.0, 0.44),
            );
            empty.setAlignment(NSTextAlignment::Center);
            doc.addSubview(&empty);
            return;
        }

        let mut y = 4.0f64;
        let gap = 8.0;
        let card_h = 122.0;
        let mut rows_vec = Vec::with_capacity(items.len());

        for (i, item) in items.iter().enumerate() {
            let cw = width - 8.0;
            let card = CastRowView::new(
                mtm,
                CGRect::new(CGPoint::new(4.0, y), CGSize::new(cw, card_h)),
                i,
                i == sel_idx,
                true,
                self,
                sel!(onRowClicked:),
            );

            // Top row: capture icon + metadata + Edit / Save / Pin / Delete buttons
            let is_vid = item.is_video();
            let sym = if is_vid {
                "video.fill"
            } else if item.capture_kind == "Full Screen" {
                "rectangle.dashed.badge.record"
            } else if item.capture_kind == "Clipboard" {
                "doc.on.clipboard.fill"
            } else {
                "camera.viewfinder"
            };
            let src_icon = NSImageView::initWithFrame(
                mtm.alloc(),
                CGRect::new(CGPoint::new(12.0, 8.0), CGSize::new(15.0, 15.0)),
            );
            if let Some(img) = NSImage::imageWithSystemSymbolName_accessibilityDescription(
                &NSString::from_str(sym),
                None,
            ) {
                img.setTemplate(true);
                src_icon.setImage(Some(&img));
                let tint = if is_vid {
                    NSColor::colorWithSRGBRed_green_blue_alpha(1.0, 0.50, 0.56, 0.94)
                } else {
                    NSColor::colorWithSRGBRed_green_blue_alpha(0.42, 0.88, 0.94, 0.88)
                };
                src_icon.setContentTintColor(Some(&tint));
            }
            card.addSubview(&src_icon);

            let edited_tag = if item.edited { " · Edited" } else { "" };
            let meta = if is_vid {
                format!(
                    "Recording · {} · {} · {}{}",
                    clipboard::format_relative_time(item.created_at_unix),
                    recording::format_duration_secs(item.duration_secs.unwrap_or(0.0)),
                    recording::format_file_size(item.file_size_bytes),
                    edited_tag
                )
            } else {
                format!(
                    "{} · {} · {}×{}{}",
                    item.capture_kind,
                    clipboard::format_relative_time(item.created_at_unix),
                    item.width,
                    item.height,
                    edited_tag
                )
            };
            let meta_lbl = make_label(
                mtm,
                &meta,
                CGRect::new(CGPoint::new(32.0, 8.0), CGSize::new(cw - 148.0, 15.0)),
                NSFont::systemFontOfSize(10.5),
                NSColor::colorWithCalibratedWhite_alpha(1.0, 0.52),
            );
            meta_lbl.setUsesSingleLineMode(true);
            meta_lbl.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
            card.addSubview(&meta_lbl);

            // 4 crisp action icon pills on top-right: Edit/Play | Save | Pin | Delete
            let edit_btn = CastPillButton::new(
                mtm,
                CGRect::new(CGPoint::new(cw - 108.0, 5.0), CGSize::new(22.0, 22.0)),
                6.0,
            );
            edit_btn.set_tag_str(&item.id);
            let edit_sym = if is_vid { "play.circle.fill" } else { "pencil" };
            if let Some(img) = NSImage::imageWithSystemSymbolName_accessibilityDescription(
                &NSString::from_str(edit_sym),
                None,
            ) {
                img.setTemplate(true);
                edit_btn.setImage(Some(&img));
            }
            edit_btn.setContentTintColor(Some(&NSColor::colorWithSRGBRed_green_blue_alpha(
                0.42, 0.88, 0.94, 0.92,
            )));
            edit_btn.setToolTip(Some(&NSString::from_str(if is_vid {
                "Play / Trim / MP4 Compress (⌘E)"
            } else {
                "Edit / Annotate (⌘E)"
            })));
            unsafe {
                edit_btn.setTarget(Some(self));
                edit_btn.setAction(Some(sel!(onShotEditClicked:)));
            }
            card.addSubview(&edit_btn);

            let save_btn = CastPillButton::new(
                mtm,
                CGRect::new(CGPoint::new(cw - 82.0, 5.0), CGSize::new(22.0, 22.0)),
                6.0,
            );
            save_btn.set_tag_str(&item.id);
            if let Some(img) = NSImage::imageWithSystemSymbolName_accessibilityDescription(
                &NSString::from_str("square.and.arrow.down"),
                None,
            ) {
                img.setTemplate(true);
                save_btn.setImage(Some(&img));
            }
            save_btn.setContentTintColor(Some(&NSColor::colorWithCalibratedWhite_alpha(1.0, 0.56)));
            save_btn.setToolTip(Some(&NSString::from_str("Save permanent PNG… (⌘S)")));
            unsafe {
                save_btn.setTarget(Some(self));
                save_btn.setAction(Some(sel!(onShotSaveClicked:)));
            }
            card.addSubview(&save_btn);

            let pin_btn = CastPillButton::new(
                mtm,
                CGRect::new(CGPoint::new(cw - 56.0, 5.0), CGSize::new(22.0, 22.0)),
                6.0,
            );
            pin_btn.set_tag_str(&item.id);
            let pin_sym = if item.pinned { "pin.fill" } else { "pin" };
            if let Some(img) = NSImage::imageWithSystemSymbolName_accessibilityDescription(
                &NSString::from_str(pin_sym),
                None,
            ) {
                img.setTemplate(true);
                pin_btn.setImage(Some(&img));
            }
            let pin_tint = if item.pinned {
                NSColor::colorWithSRGBRed_green_blue_alpha(0.36, 0.90, 0.95, 0.98)
            } else {
                NSColor::colorWithCalibratedWhite_alpha(1.0, 0.42)
            };
            pin_btn.setContentTintColor(Some(&pin_tint));
            pin_btn.setToolTip(Some(&NSString::from_str("Keep / Auto-delete toggle (⌘P)")));
            unsafe {
                pin_btn.setTarget(Some(self));
                pin_btn.setAction(Some(sel!(onShotPinClicked:)));
            }
            card.addSubview(&pin_btn);

            let del_btn = CastPillButton::new(
                mtm,
                CGRect::new(CGPoint::new(cw - 30.0, 5.0), CGSize::new(22.0, 22.0)),
                6.0,
            );
            del_btn.set_tag_str(&item.id);
            del_btn.set_danger(true);
            if let Some(img) = NSImage::imageWithSystemSymbolName_accessibilityDescription(
                &NSString::from_str("trash"),
                None,
            ) {
                img.setTemplate(true);
                del_btn.setImage(Some(&img));
            }
            del_btn.setContentTintColor(Some(&NSColor::colorWithSRGBRed_green_blue_alpha(
                1.0, 0.56, 0.54, 0.94,
            )));
            del_btn.setToolTip(Some(&NSString::from_str("Delete from vault (⌫ or ⌘⌫)")));
            unsafe {
                del_btn.setTarget(Some(self));
                del_btn.setAction(Some(sel!(onShotDeleteClicked:)));
            }
            card.addSubview(&del_btn);

            // Body: crisp thumbnail on left + source app, auto-delete badge & shortcut on right
            let thumb = NSImageView::initWithFrame(
                mtm.alloc(),
                CGRect::new(CGPoint::new(12.0, 31.0), CGSize::new(168.0, 80.0)),
            );
            thumb.setWantsLayer(true);
            thumb.setImageScaling(NSImageScaling::ScaleProportionallyUpOrDown);
            if let Some(l) = thumb.layer() {
                l.setCornerRadius(8.0);
                l.setMasksToBounds(true);
                let bg = NSColor::colorWithCalibratedWhite_alpha(1.0, 0.08).CGColor();
                l.setBackgroundColor(Some(&bg));
            }
            if let Some(img) = screenshot::load_shot_thumbnail(&item.thumb_path()) {
                thumb.setImage(Some(&img));
            }
            card.addSubview(&thumb);

            let right_x = 192.0;
            let right_w = (cw - right_x - 14.0).max(120.0);
            let title_text = if is_vid {
                if item.source_app.is_empty() {
                    "Screen Recording".to_string()
                } else {
                    format!("🎬 {}", item.source_app)
                }
            } else if item.source_app.is_empty() {
                "Screenshot".to_string()
            } else {
                item.source_app.clone()
            };
            let title_lbl = make_label(
                mtm,
                &title_text,
                CGRect::new(CGPoint::new(right_x, 34.0), CGSize::new(right_w, 18.0)),
                NSFont::systemFontOfSize_weight(12.5, 0.28),
                NSColor::whiteColor(),
            );
            title_lbl.setUsesSingleLineMode(true);
            title_lbl.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
            card.addSubview(&title_lbl);

            // Auto-delete countdown badge pill
            let (exp_lbl, exp_soon) = screenshot::format_expiry_label(item, retention_hours, now);
            let exp_tint = if item.pinned {
                NSColor::colorWithSRGBRed_green_blue_alpha(0.34, 0.92, 0.86, 0.96)
            } else if exp_soon {
                NSColor::colorWithSRGBRed_green_blue_alpha(1.0, 0.76, 0.36, 0.96)
            } else {
                NSColor::colorWithCalibratedWhite_alpha(1.0, 0.68)
            };
            let exp_w = (exp_lbl.len() as f64 * 6.5 + 18.0).clamp(58.0, 94.0);
            let exp_pill = make_badge_pill(
                mtm,
                &exp_lbl,
                CGRect::new(CGPoint::new(right_x, 58.0), CGSize::new(exp_w, 20.0)),
                exp_tint,
            );
            card.addSubview(&exp_pill);

            let paste_hint = if i < 9 {
                format!("⌘{} · Click / ↩ Paste", i + 1)
            } else {
                "Click / ↩ Paste".to_string()
            };
            let hint_lbl = make_label(
                mtm,
                &paste_hint,
                CGRect::new(CGPoint::new(right_x, 89.0), CGSize::new(right_w, 15.0)),
                NSFont::monospacedDigitSystemFontOfSize_weight(10.0, 0.15),
                NSColor::colorWithCalibratedWhite_alpha(1.0, 0.40),
            );
            card.addSubview(&hint_lbl);

            doc.addSubview(&card);
            rows_vec.push(card);
            y += card_h + gap;
        }

        doc.setFrame(CGRect::new(
            CGPoint::new(0.0, 0.0),
            CGSize::new(width, (y + 4.0).max(sv.frame().size.height)),
        ));
        *self.ivars().row_views.borrow_mut() = rows_vec;
        self.scroll_selected_into_view();
    }

    fn update_selection(&self, next_idx: usize) {
        let rows = self.ivars().row_views.borrow();
        if rows.is_empty() {
            return;
        }
        let clamped = next_idx.min(rows.len() - 1);
        let prev = self.ivars().selected_idx.replace(clamped);
        if let Some(old) = rows.get(prev) {
            old.set_selected(false);
        }
        if let Some(new) = rows.get(clamped) {
            new.set_selected(true);
        }
        drop(rows);
        self.scroll_selected_into_view();
    }

    fn scroll_selected_into_view(&self) {
        let idx = self.ivars().selected_idx.get();
        let rows = self.ivars().row_views.borrow();
        if let Some(row) = rows.get(idx) {
            row.scrollRectToVisible(row.bounds());
        }
    }

    fn execute_selected(&self, mtm: MainThreadMarker, copy_only: bool) {
        let idx = self.ivars().selected_idx.get();
        if self.is_shots_view() {
            let id_opt = self
                .ivars()
                .shots_filtered
                .borrow()
                .get(idx)
                .map(|s| s.id.clone());
            if let Some(id) = id_opt {
                self.paste_shot_item(&id, copy_only);
            }
            return;
        }
        if self.is_clipboard_view() {
            let id_opt = self
                .ivars()
                .clipboard_filtered
                .borrow()
                .get(idx)
                .map(|i| i.id.clone());
            if let Some(id) = id_opt {
                self.paste_clipboard_item(&id, copy_only);
            }
            return;
        }
        match self.ivars().mode.get() {
            PanelMode::Clipboard => {}
            PanelMode::Launcher if self.ivars().category.get() == FilterCategory::Tasks => {
                let task_opt = self.ivars().task_filtered.borrow().get(idx).cloned();
                if let Some(task) = task_opt {
                    if process_mgr::focus_task(task.pid) {
                        self.hide_panel();
                    } else {
                        self.show_toast(&format!("PID {} has no GUI window", task.pid));
                    }
                }
            }
            PanelMode::Launcher if self.ivars().category.get() == FilterCategory::Disk => {
                let entry_opt = self.ivars().disk_filtered.borrow().get(idx).cloned();
                if let Some(entry) = entry_opt {
                    if copy_only {
                        let p = entry.path.to_string_lossy().to_string();
                        self.ivars().clipboard.borrow_mut().copy_plain_text(&p);
                        self.show_toast("Copied path");
                        return;
                    }
                    if entry.ext == "jump" || (entry.is_dir && !entry.name.ends_with(".app")) {
                        self.ivars().disk_mode.set(DiskViewMode::Browse);
                        self.navigate_disk_to(mtm, entry.path);
                    } else {
                        self.hide_panel();
                        let _ = Command::new("/usr/bin/open").arg(&entry.path).status();
                    }
                }
            }
            PanelMode::Launcher => {
                let item_opt = self.ivars().launcher_results.borrow().get(idx).cloned();
                let Some(item) = item_opt else { return };
                self.ivars().frecency.borrow_mut().record(&item.id);
                match item.payload {
                    ItemPayload::Calculator { result } => {
                        self.ivars().clipboard.borrow_mut().copy_plain_text(&result);
                        self.show_toast(&format!("Copied {result}"));
                    }
                    ItemPayload::App { path } => {
                        self.hide_panel();
                        apps::launch_or_activate_app(&path);
                    }
                    ItemPayload::ApplyQueryPrefix { text } => {
                        self.apply_query_autocomplete(mtm, &text);
                    }
                    ItemPayload::Activity(act) => {
                        if copy_only {
                            if let Some(txt) = act.copy_text.as_deref().or_else(|| act.primary_url()) {
                                self.ivars().clipboard.borrow_mut().copy_plain_text(txt);
                                self.show_toast("Copied activity link/ID");
                                return;
                            }
                        }
                        if let ActivityAction::Copy { ref text } = act.action {
                            self.ivars().clipboard.borrow_mut().copy_plain_text(text);
                            self.show_toast("Copied to clipboard");
                            return;
                        }
                        let allowed_exec = self.ivars().config.borrow().allowed_exec_providers.clone();
                        self.hide_panel();
                        if let Err(err) = provider::execute_activity_action(
                            &act.action,
                            &act.provider_id,
                            &allowed_exec,
                        ) {
                            self.show_toast(&err);
                        }
                    }
                    ItemPayload::SystemSetting { url } => {
                        self.hide_panel();
                        settings::open_system_setting(&url);
                    }
                    ItemPayload::WindowSnap(snap) => {
                        let pid = self.ivars().prev_frontmost_pid.get();
                        self.hide_panel();
                        if let Err(err) = window_mgr::snap_window(mtm, snap, Some(pid)) {
                            self.show_toast(&err);
                        }
                    }
                    ItemPayload::Job { job, args } => {
                        let running = self.is_job_running(&job.id);
                        if copy_only {
                            // ⌘↩: Stop running job/server, or open Jobs Manager focused on it
                            if running {
                                self.stop_job_async(job);
                            } else {
                                self.open_jobs_manager(
                                    mtm,
                                    Some(job.id),
                                    Some(JobDetailTab::Config),
                                );
                            }
                        } else {
                            match job.kind {
                                JobKind::OneShot => {
                                    self.launch_job_oneshot_now(job, args);
                                }
                                JobKind::Server => {
                                    if running {
                                        self.open_jobs_manager(
                                            mtm,
                                            Some(job.id),
                                            Some(JobDetailTab::Test),
                                        );
                                    } else {
                                        self.start_job_async(job);
                                    }
                                }
                                JobKind::Mcp => {
                                    if job.effective_mcp_transport() == McpTransport::LoopbackHttp {
                                        if running {
                                            self.open_jobs_manager(
                                                mtm,
                                                Some(job.id),
                                                Some(JobDetailTab::Test),
                                            );
                                        } else {
                                            self.start_job_async(job);
                                        }
                                    } else {
                                        self.open_jobs_manager(
                                            mtm,
                                            Some(job.id),
                                            Some(JobDetailTab::Test),
                                        );
                                    }
                                }
                                JobKind::Cron => {
                                    self.launch_job_oneshot_now(job, args);
                                }
                            }
                        }
                    }
                    ItemPayload::OpenScriptManager {
                        focus_id,
                        initial_tab,
                    } => {
                        self.open_jobs_manager(
                            mtm,
                            focus_id,
                            initial_tab.map(JobDetailTab::from_u8),
                        );
                    }
                    ItemPayload::OpenSettings => {
                        self.open_settings_window(mtm, None);
                    }
                    ItemPayload::OpenMcpSettings => {
                        self.open_settings_window(mtm, Some(SettingsTab::McpAgent));
                    }
                    ItemPayload::OpenGatewaySettings => {
                        self.open_settings_window(mtm, Some(SettingsTab::Gateway));
                    }
                    ItemPayload::Clipboard { id } => {
                        self.paste_clipboard_item(&id, copy_only);
                    }
                    ItemPayload::OpenClipboardDrawer => {
                        self.open_panel(mtm, PanelMode::Clipboard);
                    }
                    ItemPayload::OpenShotsDrawer => {
                        self.open_shots_drawer(mtm);
                    }
                    ItemPayload::OpenTaskManager => {
                        if let Some(f) = self.ivars().search_field.borrow().as_ref() {
                            f.setStringValue(&NSString::from_str(""));
                        }
                        self.select_category(mtm, FilterCategory::Tasks);
                    }
                    ItemPayload::OpenDiskExplorer => {
                        if let Some(f) = self.ivars().search_field.borrow().as_ref() {
                            f.setStringValue(&NSString::from_str(""));
                        }
                        self.select_category(mtm, FilterCategory::Disk);
                    }
                    ItemPayload::CaptureScreenshot(kind) => {
                        self.start_screenshot_capture(mtm, kind);
                    }
                    ItemPayload::CaptureScrollingScreenshot => {
                        self.start_scroll_capture(mtm);
                    }
                    ItemPayload::ToggleMacOSHandoff => {
                        self.toggle_macos_capture_handoff(mtm);
                    }
                    ItemPayload::OpenProvidersFolder => {
                        self.hide_panel();
                        let dir = config::providers_dir();
                        if provider::ensure_secure_providers_dir(&dir).is_ok() {
                            let _ = Command::new("/usr/bin/open").arg(dir).status();
                        }
                    }
                    ItemPayload::ReloadIndex => {
                        self.reload_static_indexes();
                        self.refresh_results_and_ui(mtm);
                        self.show_toast("Reloaded apps & jobs");
                    }
                    ItemPayload::OpenConfigFile => {
                        self.hide_panel();
                        let _ = Command::new("/usr/bin/open")
                            .arg(config::config_path())
                            .status();
                    }
                    ItemPayload::OpenPermissionSettings { pane } => {
                        self.hide_panel();
                        let target = match pane {
                            "Privacy_Accessibility" => window_mgr::PrivacyPane::Accessibility,
                            "Privacy_ScreenCapture" => {
                                if !window_mgr::is_screen_recording_granted() {
                                    let _ = window_mgr::request_screen_recording();
                                }
                                window_mgr::PrivacyPane::ScreenRecording
                            }
                            _ => window_mgr::PrivacyPane::Automation,
                        };
                        let _ = window_mgr::open_privacy_pane(target);
                    }
                }
            }
        }
    }

    fn paste_clipboard_item(&self, id: &str, copy_only: bool) {
        if !copy_only && self.ivars().paste_back_to_launcher.get() {
            let text_opt = self
                .ivars()
                .clipboard
                .borrow()
                .items
                .iter()
                .find(|it| it.id == id)
                .and_then(|it| match &it.content {
                    ClipboardContent::Text { text } => Some(text.clone()),
                    ClipboardContent::Image { .. } => None,
                });
            if let Some(text) = text_opt {
                let mtm = MainThreadMarker::from(self);
                self.ivars().paste_back_to_launcher.set(false);
                let cat = self.ivars().launcher_return_category.get();
                let prev_q = self.ivars().launcher_return_query.borrow().clone();
                let merged = merge_pasted_search_query(&prev_q, &text);
                self.open_panel_with_category(mtm, PanelMode::Launcher, cat);
                self.apply_query_autocomplete(mtm, &merged);
                self.show_toast("Pasted into search");
                return;
            }
        }
        self.ivars().paste_back_to_launcher.set(false);
        let ok = self.ivars().clipboard.borrow_mut().write_to_pasteboard(id);
        if !ok {
            return;
        }
        let want_paste = !copy_only && self.ivars().config.borrow().clipboard_auto_paste;
        let ax_ok = window_mgr::is_accessibility_trusted();
        let prev_pid = self.ivars().prev_frontmost_pid.get();
        self.hide_panel();

        if prev_pid > 0 {
            if let Some(app) = NSRunningApplication::runningApplicationWithProcessIdentifier(prev_pid) {
                let _ = app.activateWithOptions(NSApplicationActivationOptions::empty());
            }
        }
        if want_paste {
            if ax_ok {
                clipboard::dispatch_cmd_v_delayed();
            } else {
                // Trigger macOS official Accessibility prompt so user sees immediately why auto-paste was blocked
                window_mgr::prompt_accessibility_permission();
            }
        }
    }

    fn apply_query_autocomplete(&self, mtm: MainThreadMarker, text: &str) {
        if let Some(f) = self.ivars().search_field.borrow().as_ref() {
            f.setStringValue(&NSString::from_str(text));
            self.focus_search_field();
            if let Some(ed) = f.currentEditor() {
                let len = text.encode_utf16().count();
                ed.setSelectedRange(objc2_foundation::NSRange::new(len, 0));
            }
        }
        self.ivars().selected_idx.set(0);
        self.refresh_results_and_ui(mtm);
    }

    fn show_script_output(&self, title: &str, output: &str) {
        self.ivars().showing_output.set(true);
        *self.ivars().output_raw_text.borrow_mut() = output.to_string();
        if let Some(sv) = self.ivars().scroll_view.borrow().as_ref() {
            sv.setHidden(true);
        }
        if let Some(ob) = self.ivars().output_container.borrow().as_ref() {
            ob.setHidden(false);
        }
        if let Some(lbl) = self.ivars().output_title_lbl.borrow().as_ref() {
            lbl.setStringValue(&NSString::from_str(title));
        }
        if let Some(tv) = self.ivars().output_text_view.borrow().as_ref() {
            tv.setString(&NSString::from_str(if output.is_empty() {
                "(no output)"
            } else {
                output
            }));
        }
    }

    fn hide_script_output(&self) {
        self.ivars().showing_output.set(false);
        if let Some(ob) = self.ivars().output_container.borrow().as_ref() {
            ob.setHidden(true);
        }
        if let Some(sv) = self.ivars().scroll_view.borrow().as_ref() {
            sv.setHidden(false);
        }
    }

    fn delete_selected_drawer_item(&self, mtm: MainThreadMarker) {
        let sel = self.ivars().selected_idx.get();
        if self.ivars().drawer_tab.get() == DrawerTab::Shots {
            let sel_id = self
                .ivars()
                .shots_filtered
                .borrow()
                .get(sel)
                .map(|s| s.id.clone());
            if let Some(id) = sel_id {
                if self.ivars().shots.borrow_mut().delete_shot(&id) {
                    self.sync_ipc_snapshot();
                    self.sync_drawer_tab_highlights();
                    self.refresh_results_and_ui(mtm);
                    self.show_toast("Deleted shot");
                }
            }
        } else {
            let sel_id = self
                .ivars()
                .clipboard_filtered
                .borrow()
                .get(sel)
                .map(|i| i.id.clone());
            if let Some(id) = sel_id {
                if self.ivars().clipboard.borrow_mut().delete_item(&id) {
                    self.sync_ipc_snapshot();
                    self.refresh_results_and_ui(mtm);
                    self.show_toast("Deleted item");
                }
            }
        }
    }

    fn show_toast(&self, msg: &str) {
        if let Some(old) = self.ivars().toast_timer.borrow_mut().take() {
            old.invalidate();
        }
        if let Some(fl) = self.ivars().footer_lbl.borrow().as_ref() {
            fl.setHidden(true);
        }
        if let Some(pb) = self.ivars().footer_perm_btn.borrow().as_ref() {
            pb.setHidden(true);
        }
        if let Some(lbl) = self.ivars().toast_lbl.borrow().as_ref() {
            lbl.setStringValue(&NSString::from_str(msg));
            lbl.setHidden(false);
        }
        let t = unsafe {
            NSTimer::scheduledTimerWithTimeInterval_target_selector_userInfo_repeats(
                2.6,
                self,
                sel!(onToastCleared:),
                None,
                false,
            )
        };
        *self.ivars().toast_timer.borrow_mut() = Some(t);
    }

    fn field_editor_has_marked_text(&self) -> bool {
        let Some(resp) = self.ivars().panel.firstResponder() else {
            return false;
        };
        let has_sel: bool = unsafe { msg_send![&*resp, respondsToSelector: sel!(hasMarkedText)] };
        if !has_sel {
            return false;
        }
        unsafe { msg_send![&*resp, hasMarkedText] }
    }

    fn start_monitors(&self) {
        self.stop_monitors();

        // Click outside panel -> dismiss cleanly
        let weak_g = Weak::new(self);
        let global_block = RcBlock::new(move |_ev: NonNull<NSEvent>| {
            let Some(ctrl) = weak_g.load() else { return };
            if !ctrl.ivars().visible.get() {
                return;
            }
            let pt = NSEvent::mouseLocation();
            let frame = ctrl.ivars().panel.frame();
            if pt.x < frame.origin.x
                || pt.x > frame.origin.x + frame.size.width
                || pt.y < frame.origin.y
                || pt.y > frame.origin.y + frame.size.height
            {
                ctrl.hide_panel();
            }
        });
        let g = NSEvent::addGlobalMonitorForEventsMatchingMask_handler(
            NSEventMask::LeftMouseDown | NSEventMask::RightMouseDown,
            &global_block,
        );
        *self.ivars().global_click_monitor.borrow_mut() = g;

        // Keyboard navigation (respecting Japanese IME `hasMarkedText()`!)
        let weak_l = Weak::new(self);
        let local_block = RcBlock::new(move |ev_ptr: NonNull<NSEvent>| -> *mut NSEvent {
            let ev = unsafe { ev_ptr.as_ref() };
            if ev.r#type() != NSEventType::KeyDown {
                return ev_ptr.as_ptr();
            }
            let Some(ctrl) = weak_l.load() else {
                return ev_ptr.as_ptr();
            };
            if !ctrl.ivars().visible.get() {
                return ev_ptr.as_ptr();
            }

            // Destructive confirmation modal blocks all keys except Esc (cancel) & Return/Enter (confirm)!
            if ctrl.ivars().pending_confirm.borrow().is_some() {
                let mtm = MainThreadMarker::from(&*ctrl);
                let kc = ev.keyCode();
                let flags = ev.modifierFlags();
                let has_mod = flags.contains(NSEventModifierFlags::Command)
                    || flags.contains(NSEventModifierFlags::Control)
                    || flags.contains(NSEventModifierFlags::Option);
                if kc == 53 {
                    ctrl.dismiss_kill_confirmation(true);
                } else if (kc == 36 || kc == 76) && !has_mod {
                    ctrl.execute_confirmed_action(mtm);
                }
                return std::ptr::null_mut();
            }

            // Never intercept keys while Japanese IME composition is active!
            if ctrl.field_editor_has_marked_text() {
                return ev_ptr.as_ptr();
            }

            let mtm = MainThreadMarker::from(&*ctrl);
            let kc = ev.keyCode();
            let flags = ev.modifierFlags();
            let cmd = flags.contains(NSEventModifierFlags::Command);
            let shift = flags.contains(NSEventModifierFlags::Shift);
            let opt = flags.contains(NSEventModifierFlags::Option);
            let ctrl_key = flags.contains(NSEventModifierFlags::Control);

            // Handle interactive Job Argument Prompt mode first!
            if ctrl.ivars().pending_arg_job.borrow().is_some() {
                if kc == 53 {
                    ctrl.exit_arg_prompt(mtm);
                    return std::ptr::null_mut();
                }
                if kc == 36 || kc == 76 {
                    let arg_val = ctrl.current_query().trim().to_string();
                    let job_opt = ctrl.ivars().pending_arg_job.borrow_mut().take();
                    if let Some(job) = job_opt {
                        let args: Vec<String> = arg_val
                            .split_whitespace()
                            .map(|s| s.to_string())
                            .collect();
                        if let Some(f) = ctrl.ivars().search_field.borrow().as_ref() {
                            f.setStringValue(&NSString::from_str(""));
                        }
                        ctrl.layout_for_mode(mtm, ctrl.ivars().mode.get(), false);
                        ctrl.launch_job_oneshot_now(job, args);
                    }
                    return std::ptr::null_mut();
                }
                return ev_ptr.as_ptr();
            }

            // Esc: close output pane first, else return to Launcher if picking clipboard for search, else dismiss panel
            if kc == 53 {
                if ctrl.ivars().showing_output.get() {
                    ctrl.hide_script_output();
                    ctrl.focus_search_field();
                } else if ctrl.ivars().mode.get() == PanelMode::Clipboard
                    && ctrl.ivars().paste_back_to_launcher.replace(false)
                {
                    let cat = ctrl.ivars().launcher_return_category.get();
                    let prev_q = ctrl.ivars().launcher_return_query.borrow().clone();
                    ctrl.open_panel_with_category(mtm, PanelMode::Launcher, cat);
                    if !prev_q.is_empty() {
                        ctrl.apply_query_autocomplete(mtm, &prev_q);
                    }
                } else {
                    ctrl.hide_panel();
                }
                return std::ptr::null_mut();
            }

            if ctrl.ivars().showing_output.get() {
                if cmd && kc == 8 {
                    let text = ctrl.ivars().output_raw_text.borrow().clone();
                    ctrl.ivars().clipboard.borrow_mut().copy_plain_text(&text);
                    ctrl.show_toast("Copied output");
                    return std::ptr::null_mut();
                }
                return ev_ptr.as_ptr();
            }

            let is_tasks_tab = ctrl.ivars().mode.get() == PanelMode::Launcher
                && ctrl.ivars().category.get() == FilterCategory::Tasks;
            let is_disk_tab = ctrl.ivars().mode.get() == PanelMode::Launcher
                && ctrl.ivars().category.get() == FilterCategory::Disk;
            let active_domain = ctrl.ivars().category.get().top_domain();
            let is_cb_view = ctrl.is_clipboard_view();
            let is_shots_view = ctrl.is_shots_view();
            let count = if is_shots_view {
                ctrl.ivars().shots_filtered.borrow().len()
            } else if is_cb_view {
                ctrl.ivars().clipboard_filtered.borrow().len()
            } else if is_tasks_tab {
                ctrl.ivars().task_filtered.borrow().len()
            } else if is_disk_tab {
                ctrl.ivars().disk_filtered.borrow().len()
            } else {
                ctrl.ivars().launcher_results.borrow().len()
            };

            // ⌘↑ in Disk tab: navigate up to parent directory!
            if is_disk_tab && cmd && !opt && !ctrl_key && !shift && kc == 126 {
                ctrl.navigate_disk_up(mtm);
                return std::ptr::null_mut();
            }

            // Down arrow (125) / Ctrl+N
            if kc == 125 || (flags.contains(NSEventModifierFlags::Control) && kc == 45) {
                ctrl.ivars().last_search_edit_at.set(None);
                if count > 0 {
                    let next = (ctrl.ivars().selected_idx.get() + 1) % count;
                    ctrl.update_selection(next);
                }
                return std::ptr::null_mut();
            }
            // Up arrow (126) / Ctrl+P
            if kc == 126 || (flags.contains(NSEventModifierFlags::Control) && kc == 35) {
                ctrl.ivars().last_search_edit_at.set(None);
                if count > 0 {
                    let cur = ctrl.ivars().selected_idx.get();
                    let next = if cur == 0 { count - 1 } else { cur - 1 };
                    ctrl.update_selection(next);
                }
                return std::ptr::null_mut();
            }
            // ⌫ in Disk tab when search is empty: navigate up to parent folder!
            if is_disk_tab
                && !cmd
                && !opt
                && !ctrl_key
                && !shift
                && kc == 51
                && ctrl.current_query().is_empty()
            {
                let recently_edited = ctrl
                    .ivars()
                    .last_search_edit_at
                    .get()
                    .map(|t| t.elapsed().as_millis() < 450)
                    .unwrap_or(false);
                if !recently_edited && !ev.isARepeat() {
                    ctrl.navigate_disk_up(mtm);
                }
                return std::ptr::null_mut();
            }
            // Hands-free keyboard delete in Clipboard / Shots drawer & Launcher Clipboard tab:
            // - ⌫ (Backspace, 51) or ⌦ (Forward Delete, 117) when search is empty -> delete highlighted item
            //   (ignores stray key-repeat within 450ms of erasing search filter text)
            if is_cb_view
                && !cmd
                && !opt
                && !ctrl_key
                && !shift
                && (kc == 51 || kc == 117)
                && ctrl.current_query().is_empty()
            {
                let recently_edited = ctrl
                    .ivars()
                    .last_search_edit_at
                    .get()
                    .map(|t| t.elapsed().as_millis() < 450)
                    .unwrap_or(false);
                if kc == 117 || (!recently_edited && !ev.isARepeat()) {
                    ctrl.delete_selected_drawer_item(mtm);
                }
                return std::ptr::null_mut();
            }
            // Return / Enter (36 / 76):
            // - Shift+Return on a One-shot or Cron job opens the Argument Prompt
            // - Cmd+Return stops running Job/Server (or copies without pasting in Clipboard mode)
            if kc == 36 || kc == 76 {
                if shift && ctrl.ivars().mode.get() == PanelMode::Launcher {
                    let sel = ctrl.ivars().selected_idx.get();
                    let job_opt = ctrl
                        .ivars()
                        .launcher_results
                        .borrow()
                        .get(sel)
                        .and_then(|r| match &r.payload {
                            ItemPayload::Job { job, .. }
                                if matches!(job.kind, JobKind::OneShot | JobKind::Cron) =>
                            {
                                Some(job.clone())
                            }
                            _ => None,
                        });
                    if let Some(job) = job_opt {
                        ctrl.enter_arg_prompt(job);
                        return std::ptr::null_mut();
                    }
                }
                ctrl.execute_selected(mtm, cmd);
                return std::ptr::null_mut();
            }
            // ⌘E in Launcher (outside Clipboard/Shots view): open Jobs Manager directly on selected job!
            if cmd && kc == 14 && ctrl.ivars().mode.get() == PanelMode::Launcher && !is_cb_view {
                let sel = ctrl.ivars().selected_idx.get();
                let focus_id = ctrl
                    .ivars()
                    .launcher_results
                    .borrow()
                    .get(sel)
                    .and_then(|r| match &r.payload {
                        ItemPayload::Job { job, .. } => Some(job.id.clone()),
                        _ => None,
                    });
                ctrl.open_jobs_manager(mtm, focus_id, Some(JobDetailTab::Config));
                return std::ptr::null_mut();
            }
            // ⌘L / ⌘T on a selected Job row in Launcher (outside Disk/Tasks/Clipboard):
            // jump straight into Jobs Manager -> Logs (`⌘L`) or Test (`⌘T`) tab!
            if cmd
                && !opt
                && !ctrl_key
                && (kc == 37 || kc == 17)
                && ctrl.ivars().mode.get() == PanelMode::Launcher
                && !is_cb_view
                && !is_tasks_tab
                && !is_disk_tab
            {
                let sel = ctrl.ivars().selected_idx.get();
                let focus_id = ctrl
                    .ivars()
                    .launcher_results
                    .borrow()
                    .get(sel)
                    .and_then(|r| match &r.payload {
                        ItemPayload::Job { job, .. } => Some(job.id.clone()),
                        _ => None,
                    });
                if let Some(focus_id) = focus_id {
                    let tab = if kc == 37 {
                        JobDetailTab::Logs
                    } else {
                        JobDetailTab::Test
                    };
                    ctrl.open_jobs_manager(mtm, Some(focus_id), Some(tab));
                    return std::ptr::null_mut();
                }
            }
            let ch_ign = ev
                .charactersIgnoringModifiers()
                .map(|s| s.to_string())
                .unwrap_or_default();

            // Unified Launcher sub-tab switcher across Services, Context, and System:
            // ⌃Tab / ⌥Tab (forward), ⌃⇧Tab / ⌥⇧Tab (backward), and ⌘⇧[ / ⌘⇧]
            if let Some(dir) = match_domain_subtab_switch_key(
                ctrl.ivars().mode.get(),
                active_domain,
                kc,
                cmd,
                shift,
                opt,
                ctrl_key,
                &ch_ign,
            ) {
                ctrl.ivars().last_search_edit_at.set(None);
                match active_domain {
                    TopDomain::Services => {
                        let cur = ctrl.ivars().job_sub_filter.get();
                        let next = if dir > 0 { cur.next() } else { cur.prev() };
                        ctrl.select_jobs_sub_filter(mtm, next);
                    }
                    TopDomain::Context => {
                        let cur = ctrl.ivars().context_sub.get();
                        let next = if dir > 0 { cur.next() } else { cur.prev() };
                        ctrl.select_context_sub(mtm, next);
                    }
                    TopDomain::System => {
                        let cur = ctrl.ivars().system_sub.get();
                        let next = if dir > 0 { cur.next() } else { cur.prev() };
                        ctrl.select_system_sub(mtm, next);
                    }
                    TopDomain::All => {}
                }
                return std::ptr::null_mut();
            }

            // Panel-local Clipboard ↔ Shots switcher:
            // - Standalone ⇧⌘V Drawer: Tab / ⇧Tab, ⌃Tab / ⌥Tab, ⌘G, ⌘[ / ⌘], ⌘⇧[ / ⌘⇧], ←/→, ⌘←/→, ⌥←/→
            // - Launcher Context > Clipboard / Shots: ⌘G quick toggle and ⌘←/→ / ⌥←/→ (when query empty)
            if let Some(intent) = match_clipboard_shots_switch_key(
                ctrl.ivars().mode.get(),
                is_cb_view,
                kc,
                cmd,
                shift,
                opt,
                ctrl_key,
                &ch_ign,
                ctrl.current_query().is_empty(),
            ) {
                let cur = ctrl.ivars().drawer_tab.get();
                let next = match intent {
                    DrawerSwitchIntent::Toggle => match cur {
                        DrawerTab::Clipboard => DrawerTab::Shots,
                        DrawerTab::Shots => DrawerTab::Clipboard,
                    },
                    DrawerSwitchIntent::ToClipboard => DrawerTab::Clipboard,
                    DrawerSwitchIntent::ToShots => DrawerTab::Shots,
                };
                if next != cur {
                    ctrl.ivars().last_search_edit_at.set(None);
                    ctrl.select_drawer_tab(mtm, next);
                }
                return std::ptr::null_mut();
            }

            // Horizontal top-domain navigation in Launcher mode (`All` · `Services` · `Context` · `System`):
            // - Tab completes `app:` filter suggestion if one is highlighted!
            // - Otherwise Tab / ⇧Tab, ⌘] / ⌘[, or → / ← when search box is empty
            if ctrl.ivars().mode.get() == PanelMode::Launcher {
                if kc == 48 && !shift && !cmd && !opt && !ctrl_key {
                    let sel = ctrl.ivars().selected_idx.get();
                    let complete_opt = ctrl
                        .ivars()
                        .launcher_results
                        .borrow()
                        .get(sel)
                        .and_then(|r| match &r.payload {
                            ItemPayload::ApplyQueryPrefix { text } => Some(text.clone()),
                            _ => None,
                        });
                    if let Some(text) = complete_opt {
                        ctrl.apply_query_autocomplete(mtm, &text);
                        return std::ptr::null_mut();
                    }
                }
                let nav_dir: Option<i8> = if kc == 48 && !cmd && !opt && !ctrl_key {
                    Some(if shift { -1 } else { 1 })
                } else if cmd && !shift && !opt && !ctrl_key && ch_ign == "]" {
                    // ⌘] (works on both US ANSI & Japanese JIS keyboards!)
                    Some(1)
                } else if cmd && !shift && !opt && !ctrl_key && ch_ign == "[" {
                    // ⌘[ (works on both US ANSI & Japanese JIS keyboards!)
                    Some(-1)
                } else if !cmd && !shift && !opt && !ctrl_key && ctrl.current_query().is_empty() {
                    if kc == 124 {
                        Some(1)
                    } else if kc == 123 {
                        Some(-1)
                    } else {
                        None
                    }
                } else {
                    None
                };

                if let Some(dir) = nav_dir {
                    let cur_domain = active_domain;
                    let order = ctrl.ordered_domains();
                    let next_domain = if dir > 0 {
                        cur_domain.next_in(&order)
                    } else {
                        cur_domain.prev_in(&order)
                    };
                    ctrl.select_domain(mtm, next_domain);
                    return std::ptr::null_mut();
                }
            }

            if cmd {
                // ⌘,: Open unified multi-tab FeatherHub Settings window
                if kc == 43 && !opt && !ctrl_key {
                    ctrl.open_settings_window(mtm, None);
                    return std::ptr::null_mut();
                }

                // Jobs tab shortcut: ⌘G -> open MCP Gateway (Clients × Services) directly!
                if is_jobs_gateway_shortcut(
                    ctrl.ivars().mode.get(),
                    ctrl.ivars().category.get(),
                    kc,
                    cmd,
                    shift,
                    opt,
                    ctrl_key,
                ) {
                    ctrl.open_settings_window(mtm, Some(SettingsTab::Gateway));
                    return std::ptr::null_mut();
                }

                // Task Manager mode shortcuts: ⌘Q (Quit), ⌘⌫ (Force Kill), ⌘S (Sort), ⌘G (Apps/Procs), ⌘R (Refresh)
                if is_tasks_tab {
                    if kc == 1 {
                        // ⌘S: Cycle sort order
                        let next = ctrl.ivars().task_sort.get().next();
                        ctrl.ivars().task_sort.set(next);
                        ctrl.ivars().selected_idx.set(0);
                        ctrl.update_task_strip();
                        ctrl.refresh_results_and_ui(mtm);
                        return std::ptr::null_mut();
                    } else if kc == 5 {
                        // ⌘G: Toggle Apps / All Processes
                        let next = ctrl.ivars().task_view_mode.get().toggle();
                        ctrl.ivars().task_view_mode.set(next);
                        ctrl.ivars().selected_idx.set(0);
                        ctrl.update_task_strip();
                        ctrl.refresh_results_and_ui(mtm);
                        return std::ptr::null_mut();
                    } else if kc == 15 {
                        // ⌘R: Refresh now
                        ctrl.trigger_task_snapshot();
                        ctrl.show_toast("Refreshed");
                        return std::ptr::null_mut();
                    } else if kc == 12 || kc == 51 {
                        let sel = ctrl.ivars().selected_idx.get();
                        let pid_opt = ctrl.ivars().task_filtered.borrow().get(sel).map(|t| t.pid);
                        if let Some(pid) = pid_opt {
                            if kc == 12 {
                                ctrl.perform_task_quit(mtm, pid);
                            } else {
                                ctrl.request_task_kill_confirmation(pid);
                            }
                        }
                        return std::ptr::null_mut();
                    }
                }

                // Disk Explorer shortcuts: ⌘S (Sort), ⌘G (Browse/Files), ⌘⇧G / ⌘L (Go to Path), ⌘R (Rescan), ⌘H (Places Menu), ⌘O (Reveal in Finder), ⌘⌫ (Move to Trash)
                if is_disk_tab {
                    if kc == 1 {
                        let next = ctrl.ivars().disk_sort.get().next();
                        ctrl.ivars().disk_sort.set(next);
                        ctrl.ivars().selected_idx.set(0);
                        ctrl.update_disk_strip();
                        ctrl.refresh_results_and_ui(mtm);
                        return std::ptr::null_mut();
                    } else if kc == 5 && shift {
                        // ⌘⇧G: Finder-style Go to Folder in search bar
                        ctrl.focus_disk_path_jump(mtm);
                        return std::ptr::null_mut();
                    } else if kc == 5 {
                        ctrl.toggle_disk_view_mode(mtm);
                        return std::ptr::null_mut();
                    } else if kc == 37 {
                        // ⌘L: Address-bar style Go to Folder in search bar
                        ctrl.focus_disk_path_jump(mtm);
                        return std::ptr::null_mut();
                    } else if kc == 15 {
                        match ctrl.ivars().disk_mode.get() {
                            DiskViewMode::Browse => {
                                let root = ctrl.ivars().disk_root.borrow().clone();
                                ctrl.ivars().disk_cache.borrow_mut().remove(&root);
                                ctrl.trigger_disk_browse_opts(root, true);
                                ctrl.show_toast("Rescanning folder…");
                            }
                            DiskViewMode::Files => {
                                ctrl.trigger_disk_file_search(false);
                                ctrl.show_toast("Searching files…");
                            }
                        }
                        return std::ptr::null_mut();
                    } else if kc == 4 {
                        // ⌘H: Open Quick Locations & Parent Folders dropdown menu
                        ctrl.show_disk_places_menu(mtm, None);
                        return std::ptr::null_mut();
                    } else if kc == 31 {
                        // ⌘O: Reveal selected item in Finder
                        let sel = ctrl.ivars().selected_idx.get();
                        let path_opt = ctrl
                            .ivars()
                            .disk_filtered
                            .borrow()
                            .get(sel)
                            .map(|e| e.path.clone());
                        if let Some(path) = path_opt {
                            match disk_mgr::reveal_in_finder(&path) {
                                Ok(()) => ctrl.hide_panel(),
                                Err(err) => ctrl.show_toast(&err),
                            }
                        }
                        return std::ptr::null_mut();
                    } else if kc == 51 || kc == 117 {
                        // ⌘⌫: Open safe Move-to-Trash confirmation modal
                        let sel = ctrl.ivars().selected_idx.get();
                        ctrl.request_disk_trash_confirmation(sel);
                        return std::ptr::null_mut();
                    }
                }

                // ⌘1..⌘9: instant execute / paste item 1..9!
                let digit_idx = match kc {
                    18 => Some(0),
                    19 => Some(1),
                    20 => Some(2),
                    21 => Some(3),
                    23 => Some(4),
                    22 => Some(5),
                    26 => Some(6),
                    28 => Some(7),
                    25 => Some(8),
                    _ => None,
                };
                if let Some(di) = digit_idx {
                    if di < count {
                        ctrl.ivars().selected_idx.set(di);
                        ctrl.execute_selected(mtm, false);
                        return std::ptr::null_mut();
                    }
                }

                // Unified Clipboard & Shots shortcuts (both ⇧⌘V Drawer AND Launcher Clipboard tab!):
                // - ⌘⌫ / ⌘⇧⌫: Open Clear confirmation modal (press ↩ to confirm, Esc to cancel!)
                // - Shots: ⌘E (Edit), ⌘O (OCR), ⌘S (Save…), ⌘P (Keep/Pin), ⌘T (Cycle retention), ⌘C (Copy only)
                // - Clipboard: ⌘P (Pin), ⌘C (Copy only when search empty)
                if is_cb_view {
                    let sel = ctrl.ivars().selected_idx.get();
                    if kc == 51 || kc == 117 {
                        if is_shots_view {
                            ctrl.request_clear_shots_confirmation();
                        } else {
                            ctrl.request_clear_clipboard_confirmation();
                        }
                        return std::ptr::null_mut();
                    }
                    if is_shots_view {
                        if kc == 17 {
                            // ⌘T: Cycle auto-delete retention period
                            ctrl.cycle_shots_retention(mtm);
                            return std::ptr::null_mut();
                        }
                        let sel_id = ctrl
                            .ivars()
                            .shots_filtered
                            .borrow()
                            .get(sel)
                            .map(|s| s.id.clone());
                        if let Some(id) = sel_id {
                            if kc == 14 {
                                // ⌘E: Edit selected screenshot in annotation editor
                                ctrl.edit_shot_item(mtm, &id);
                                return std::ptr::null_mut();
                            } else if kc == 31 {
                                // ⌘O: Offline Apple Vision OCR -> copy text to clipboard
                                ctrl.run_shot_ocr(&id);
                                return std::ptr::null_mut();
                            } else if kc == 1 {
                                // ⌘S: Save permanent PNG…
                                ctrl.save_shot_item(mtm, &id);
                                return std::ptr::null_mut();
                            } else if kc == 35 {
                                // ⌘P: Pin / Keep (exempt from auto-delete)
                                ctrl.ivars().shots.borrow_mut().toggle_pin(&id);
                                ctrl.refresh_results_and_ui(mtm);
                                return std::ptr::null_mut();
                            } else if kc == 8 && ctrl.current_query().is_empty() {
                                // ⌘C: Copy PNG without auto-paste
                                ctrl.paste_shot_item(&id, true);
                                return std::ptr::null_mut();
                            }
                        }
                    } else {
                        let sel_id = ctrl
                            .ivars()
                            .clipboard_filtered
                            .borrow()
                            .get(sel)
                            .map(|i| i.id.clone());
                        if let Some(id) = sel_id {
                            if kc == 35 {
                                // ⌘P: Pin/Unpin
                                ctrl.ivars().clipboard.borrow_mut().toggle_pin(&id);
                                ctrl.refresh_results_and_ui(mtm);
                                return std::ptr::null_mut();
                            } else if kc == 8 && ctrl.current_query().is_empty() {
                                // ⌘C: Copy without auto-paste
                                ctrl.paste_clipboard_item(&id, true);
                                return std::ptr::null_mut();
                            }
                        }
                    }
                }
            }

            ev_ptr.as_ptr()
        });
        let l = unsafe {
            NSEvent::addLocalMonitorForEventsMatchingMask_handler(
                NSEventMask::KeyDown,
                &local_block,
            )
        };
        *self.ivars().local_key_monitor.borrow_mut() = l;
    }

    fn stop_monitors(&self) {
        if let Some(m) = self.ivars().global_click_monitor.borrow_mut().take() {
            unsafe { NSEvent::removeMonitor(&m) };
        }
        if let Some(m) = self.ivars().local_key_monitor.borrow_mut().take() {
            unsafe { NSEvent::removeMonitor(&m) };
        }
    }
}

fn compute_panel_rect(mtm: MainThreadMarker, w: f64, h: f64, near_cursor: bool) -> CGRect {
    let mouse = NSEvent::mouseLocation();
    let screens = NSScreen::screens(mtm);
    let active_screen = screens
        .iter()
        .find(|s| {
            let f = s.frame();
            mouse.x >= f.origin.x
                && mouse.x <= f.origin.x + f.size.width
                && mouse.y >= f.origin.y
                && mouse.y <= f.origin.y + f.size.height
        })
        .or_else(|| NSScreen::mainScreen(mtm));

    let vis = active_screen
        .map(|s| s.visibleFrame())
        .unwrap_or_else(|| CGRect::new(CGPoint::new(0.0, 0.0), CGSize::new(1512.0, 944.0)));

    if near_cursor {
        // Drawer mode: pop cleanly near the cursor, clamped neatly inside visibleFrame!
        let x = (mouse.x - w * 0.35)
            .clamp(vis.origin.x + 16.0, vis.origin.x + vis.size.width - w - 16.0);
        let y = (mouse.y - h * 0.65)
            .clamp(vis.origin.y + 16.0, vis.origin.y + vis.size.height - h - 16.0);
        CGRect::new(CGPoint::new(x.round(), y.round()), CGSize::new(w, h))
    } else {
        // Launcher palette: centered upper-third of the active screen
        let x = vis.origin.x + (vis.size.width - w) * 0.5;
        let y = vis.origin.y + vis.size.height - h - (vis.size.height * 0.16).min(150.0);
        CGRect::new(
            CGPoint::new(x.round(), y.max(vis.origin.y + 20.0).round()),
            CGSize::new(w, h),
        )
    }
}

fn status_dot_color(status: ActivityStatus) -> Retained<NSColor> {
    match status {
        ActivityStatus::Attention => {
            NSColor::colorWithSRGBRed_green_blue_alpha(1.0, 0.72, 0.24, 0.98)
        }
        ActivityStatus::Active => {
            NSColor::colorWithSRGBRed_green_blue_alpha(0.32, 0.92, 0.64, 0.98)
        }
        ActivityStatus::Idle => NSColor::colorWithCalibratedWhite_alpha(1.0, 0.40),
        ActivityStatus::Done | ActivityStatus::Archived => {
            NSColor::colorWithCalibratedWhite_alpha(1.0, 0.25)
        }
    }
}

fn badge_tint_color(badge: &str) -> Retained<NSColor> {
    if badge.starts_with("● ") {
        NSColor::colorWithSRGBRed_green_blue_alpha(0.28, 0.92, 0.60, 0.98)
    } else if badge.starts_with("✗ ") {
        NSColor::colorWithSRGBRed_green_blue_alpha(1.0, 0.44, 0.44, 0.98)
    } else if badge.starts_with("MCP") {
        NSColor::colorWithSRGBRed_green_blue_alpha(0.70, 0.58, 1.0, 0.96)
    } else if badge == "Cron ON" {
        NSColor::colorWithSRGBRed_green_blue_alpha(1.0, 0.78, 0.34, 0.96)
    } else if badge == "Cron OFF" {
        NSColor::colorWithCalibratedWhite_alpha(1.0, 0.52)
    } else if badge.starts_with(':') || badge == "Server" {
        NSColor::colorWithSRGBRed_green_blue_alpha(0.36, 0.86, 0.98, 0.96)
    } else if badge.contains("Tab") {
        NSColor::colorWithSRGBRed_green_blue_alpha(0.38, 0.78, 1.0, 0.95)
    } else if badge == "Snap" || badge == "Window" {
        NSColor::colorWithSRGBRed_green_blue_alpha(0.34, 0.92, 0.86, 0.95)
    } else if badge == "AgentMixer" || badge == "Thread" || badge == "Antigravity" {
        NSColor::colorWithSRGBRed_green_blue_alpha(0.68, 0.56, 1.0, 0.96)
    } else if badge == "Filter" {
        NSColor::colorWithSRGBRed_green_blue_alpha(0.36, 0.90, 0.94, 0.96)
    } else if badge == "Settings" || badge == "Setting" || badge == "Permission" {
        NSColor::colorWithSRGBRed_green_blue_alpha(1.0, 0.76, 0.36, 0.95)
    } else if badge == "One-shot" || badge == "Job" || badge == "Command" {
        NSColor::colorWithSRGBRed_green_blue_alpha(0.45, 0.92, 0.58, 0.95)
    } else if badge == "Clipboard" {
        NSColor::colorWithSRGBRed_green_blue_alpha(0.76, 0.62, 1.0, 0.95)
    } else if badge == "Calc" {
        NSColor::colorWithSRGBRed_green_blue_alpha(1.0, 0.56, 0.68, 0.95)
    } else {
        NSColor::colorWithCalibratedWhite_alpha(1.0, 0.72)
    }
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

fn make_meter_track(mtm: MainThreadMarker, frame: CGRect) -> Retained<NSView> {
    let v = NSView::initWithFrame(mtm.alloc(), frame);
    v.setWantsLayer(true);
    if let Some(l) = v.layer() {
        l.setCornerRadius(3.0);
        l.setMasksToBounds(true);
        let bg = NSColor::colorWithCalibratedWhite_alpha(1.0, 0.12).CGColor();
        l.setBackgroundColor(Some(&bg));
    }
    v
}

fn make_meter_fill(mtm: MainThreadMarker, frame: CGRect) -> Retained<NSView> {
    let v = NSView::initWithFrame(mtm.alloc(), frame);
    v.setWantsLayer(true);
    if let Some(l) = v.layer() {
        l.setCornerRadius(3.0);
        l.setMasksToBounds(true);
        let bg = NSColor::colorWithSRGBRed_green_blue_alpha(0.36, 0.90, 0.94, 0.95).CGColor();
        l.setBackgroundColor(Some(&bg));
    }
    v
}

fn resource_load_color(pct: f64) -> Retained<NSColor> {
    if pct >= 80.0 {
        NSColor::colorWithSRGBRed_green_blue_alpha(1.0, 0.44, 0.42, 0.98)
    } else if pct >= 55.0 {
        NSColor::colorWithSRGBRed_green_blue_alpha(1.0, 0.78, 0.36, 0.96)
    } else {
        NSColor::colorWithSRGBRed_green_blue_alpha(0.38, 0.90, 0.94, 0.95)
    }
}

fn make_badge_pill(
    mtm: MainThreadMarker,
    text: &str,
    frame: CGRect,
    tint: Retained<NSColor>,
) -> Retained<NSView> {
    let pill = NSView::initWithFrame(mtm.alloc(), frame);
    pill.setWantsLayer(true);
    if let Some(l) = pill.layer() {
        l.setCornerRadius(6.0);
        l.setMasksToBounds(true);
        let bg = tint.colorWithAlphaComponent(0.14).CGColor();
        l.setBackgroundColor(Some(&bg));
    }

    let lbl = make_label(
        mtm,
        text,
        CGRect::new(CGPoint::new(0.0, 0.0), frame.size),
        NSFont::systemFontOfSize_weight(10.0, 0.25),
        tint,
    );
    lbl.setUsesSingleLineMode(true);
    lbl.setAlignment(NSTextAlignment::Center);
    // Vertically center the label's exact single-line intrinsic box inside the non-flipped pill
    let text_h = lbl.fittingSize().height;
    let y = ((frame.size.height - text_h) * 0.5).max(0.0);
    lbl.setFrame(CGRect::new(
        CGPoint::new(0.0, y),
        CGSize::new(frame.size.width, text_h),
    ));
    pill.addSubview(&lbl);
    pill
}

fn make_label(
    mtm: MainThreadMarker,
    text: &str,
    frame: CGRect,
    font: Retained<NSFont>,
    color: Retained<NSColor>,
) -> Retained<NSTextField> {
    let lbl = NSTextField::initWithFrame(mtm.alloc(), frame);
    lbl.setStringValue(&NSString::from_str(text));
    lbl.setBezeled(false);
    lbl.setDrawsBackground(false);
    lbl.setEditable(false);
    lbl.setSelectable(false);
    lbl.setFont(Some(&font));
    lbl.setTextColor(Some(&color));
    lbl
}

fn choose_default_drawer_tab(
    last_clip_instant: Option<Instant>,
    last_shot_instant: Option<Instant>,
    latest_clip_unix: Option<u64>,
    latest_shot_unix: Option<u64>,
    has_shots: bool,
    has_clip_items: bool,
) -> DrawerTab {
    if !has_shots {
        return DrawerTab::Clipboard;
    }
    if !has_clip_items {
        return DrawerTab::Shots;
    }
    match (last_clip_instant, last_shot_instant) {
        (Some(ct), Some(st)) => {
            if st > ct {
                DrawerTab::Shots
            } else {
                DrawerTab::Clipboard
            }
        }
        (None, Some(_)) => DrawerTab::Shots,
        (Some(_), None) => DrawerTab::Clipboard,
        (None, None) => match (latest_clip_unix, latest_shot_unix) {
            (Some(c), Some(s)) if s > c => DrawerTab::Shots,
            (None, Some(_)) => DrawerTab::Shots,
            _ => DrawerTab::Clipboard,
        },
    }
}

const DOMAIN_PILL_GAP: f64 = 6.0;
const CONTEXT_SUBTAB_GAP: f64 = 5.0;
const SYSTEM_SUBTAB_GAP: f64 = 5.0;
const SHOTS_CONTROLS_W: f64 = 242.0;

fn domain_pill_width(domain: TopDomain) -> f64 {
    match domain {
        TopDomain::All => 42.0,
        TopDomain::Services => 74.0,
        TopDomain::Context => 70.0,
        TopDomain::System => 66.0,
    }
}

fn format_context_subtab_title(sub: ContextSubTab, count: usize) -> String {
    if count == 0 {
        sub.label().to_string()
    } else if count > 99 {
        format!("{} (99+)", sub.label())
    } else {
        format!("{} ({count})", sub.label())
    }
}

fn context_subtab_pill_width(title: &str) -> f64 {
    (title.chars().count() as f64 * 6.2 + 18.0).clamp(56.0, 108.0)
}

fn system_subtab_pill_width(sub: SystemSubTab) -> f64 {
    match sub {
        SystemSubTab::Procs => 58.0,
        SystemSubTab::Disk => 54.0,
        SystemSubTab::Apps => 56.0,
        SystemSubTab::Window => 66.0,
        SystemSubTab::Settings => 70.0,
    }
}

fn launcher_top_reserved(mode: PanelMode, category: FilterCategory) -> f64 {
    if mode == PanelMode::Clipboard {
        return 90.0;
    }
    match category {
        FilterCategory::All => 90.0,
        FilterCategory::Tasks | FilterCategory::Disk => 160.0,
        FilterCategory::Scripts
        | FilterCategory::Activity
        | FilterCategory::Clipboard
        | FilterCategory::Apps
        | FilterCategory::Window
        | FilterCategory::Settings => 124.0,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DrawerSwitchIntent {
    Toggle,
    ToClipboard,
    ToShots,
}

#[allow(clippy::too_many_arguments)]
fn match_clipboard_shots_switch_key(
    mode: PanelMode,
    is_cb_view: bool,
    kc: u16,
    cmd: bool,
    shift: bool,
    opt: bool,
    ctrl_key: bool,
    ch_ign: &str,
    query_empty: bool,
) -> Option<DrawerSwitchIntent> {
    if !is_cb_view {
        return None;
    }

    // ⌘G: consistent sub-mode toggle (Clipboard ↔ Shots in both Launcher Context & standalone Drawer)
    if cmd && !opt && !ctrl_key && !shift && kc == 5 {
        return Some(DrawerSwitchIntent::Toggle);
    }

    // ⌘← / ⌘→ or ⌥← / ⌥→ when search box is empty: direct left=Clipboard / right=Shots
    if query_empty
        && !shift
        && !ctrl_key
        && ((cmd && !opt) || (opt && !cmd))
        && (kc == 123 || kc == 124)
    {
        return Some(if kc == 123 {
            DrawerSwitchIntent::ToClipboard
        } else {
            DrawerSwitchIntent::ToShots
        });
    }

    // Standalone ⇧⌘V Drawer also binds Tab / ⇧Tab, ⌃Tab / ⌥Tab, ⌘[ / ⌘], ⌘⇧[ / ⌘⇧], and ← / → (when search empty).
    // (In Launcher Context mode, ⌃Tab / ⌥Tab / ⌘⇧[ / ⌘⇧] are handled by `match_domain_subtab_switch_key`
    //  so they cycle cleanly across all 3 Context sub-tabs: Activity → Clipboard → Shots!)
    if mode == PanelMode::Clipboard {
        if kc == 48 && !cmd {
            return Some(DrawerSwitchIntent::Toggle);
        }
        if cmd && !opt && !ctrl_key && matches!(ch_ign, "[" | "]" | "{" | "}") {
            return Some(DrawerSwitchIntent::Toggle);
        }
        if query_empty && !cmd && !shift && !opt && !ctrl_key && (kc == 123 || kc == 124) {
            return Some(DrawerSwitchIntent::Toggle);
        }
    }

    None
}

#[allow(clippy::too_many_arguments)]
fn match_domain_subtab_switch_key(
    mode: PanelMode,
    domain: TopDomain,
    kc: u16,
    cmd: bool,
    shift: bool,
    opt: bool,
    ctrl_key: bool,
    ch_ign: &str,
) -> Option<i8> {
    if mode != PanelMode::Launcher || domain == TopDomain::All {
        return None;
    }

    // ⌃Tab / ⌥Tab (forward) and ⌃⇧Tab / ⌥⇧Tab (backward)
    if kc == 48 && !cmd && (ctrl_key || opt) {
        return Some(if shift { -1 } else { 1 });
    }

    // ⌘⇧[ (backward) and ⌘⇧] (forward) — works on both US ANSI & Japanese JIS keyboards
    if cmd && shift && !opt && !ctrl_key {
        if matches!(ch_ign, "[" | "{") {
            return Some(-1);
        }
        if matches!(ch_ign, "]" | "}") {
            return Some(1);
        }
    }

    None
}

fn is_jobs_gateway_shortcut(
    mode: PanelMode,
    category: FilterCategory,
    kc: u16,
    cmd: bool,
    shift: bool,
    opt: bool,
    ctrl_key: bool,
) -> bool {
    mode == PanelMode::Launcher
        && category == FilterCategory::Scripts
        && cmd
        && !shift
        && !opt
        && !ctrl_key
        && kc == 5
}

fn merge_pasted_search_query(existing: &str, pasted: &str) -> String {
    let clean = pasted
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    if clean.is_empty() {
        return existing.to_string();
    }
    if existing.is_empty() {
        return clean;
    }
    if existing.ends_with(':') || existing.chars().last().is_some_and(char::is_whitespace) {
        format!("{existing}{clean}")
    } else {
        format!("{existing} {clean}")
    }
}

fn truncate_local_search_body(raw: &str, max_chars: usize) -> String {
    if raw.chars().count() <= max_chars {
        raw.to_string()
    } else {
        raw.chars().take(max_chars).collect()
    }
}

fn filter_by_hybrid_search<T: Clone, F>(
    items: &[T],
    query: &str,
    limit: usize,
    mut to_doc: F,
) -> Vec<T>
where
    F: FnMut(usize, &T) -> SearchDoc,
{
    let q = query.trim();
    if q.is_empty() || items.is_empty() || limit == 0 {
        return items.iter().take(limit).cloned().collect();
    }
    let docs: Vec<SearchDoc> = items
        .iter()
        .enumerate()
        .map(|(idx, item)| to_doc(idx, item))
        .collect();
    let index = HybridSearchIndex::build_flat(ScoringPreset::General, docs);
    let hits = index.search(
        q,
        &SearchQueryOptions {
            allowed_mask: None,
            dense_boosts: None,
            limit,
            sort_empty_by_prior: false,
        },
    );
    hits.into_iter().map(|h| items[h.doc_index].clone()).collect()
}

fn filter_clipboard_items(items: &[ClipboardItem], query: &str, limit: usize) -> Vec<ClipboardItem> {
    let total = items.len();
    filter_by_hybrid_search(items, query, limit, |idx, item| {
        let recency = total.saturating_sub(idx).min(200) as i32;
        let pin_bonus = if item.pinned { 80 } else { 0 };
        SearchDoc {
            id: item.id.clone(),
            group_idx: 0,
            title: item.single_line_title(),
            group_meta: item.source_app.clone(),
            metadata: format!("clipboard paste copy クリップボード {}", item.source_app),
            body: truncate_local_search_body(item.search_text(), 2048),
            exact_aliases: Vec::new(),
            semantic_key: None,
            prior_boost: recency + pin_bonus,
            tie_break: format!("{idx:06}"),
        }
    })
}

fn filter_shot_items(items: &[ShotItem], query: &str, limit: usize) -> Vec<ShotItem> {
    let total = items.len();
    filter_by_hybrid_search(items, query, limit, |idx, shot| {
        let recency = total.saturating_sub(idx).min(200) as i32;
        let pin_bonus = if shot.pinned { 80 } else { 0 };
        let title = if shot.source_app.is_empty() {
            shot.capture_kind.clone()
        } else {
            format!("{} — {}", shot.source_app, shot.capture_kind)
        };
        let group_meta = if shot.is_video() {
            "Recording Video".to_string()
        } else {
            "Screenshot Image".to_string()
        };
        SearchDoc {
            id: shot.id.clone(),
            group_idx: 0,
            title,
            group_meta,
            metadata: shot.search_haystack(),
            body: shot.file_name.clone(),
            exact_aliases: Vec::new(),
            semantic_key: None,
            prior_boost: recency + pin_bonus,
            tie_break: format!("{idx:06}"),
        }
    })
}

fn filter_task_entries(items: &[TaskEntry], query: &str) -> Vec<TaskEntry> {
    filter_by_hybrid_search(items, query, items.len(), |idx, task| {
        let pid_s = task.pid.to_string();
        let mut exact_aliases = vec![pid_s.clone()];
        if !task.bundle_id.is_empty() {
            exact_aliases.push(task.bundle_id.clone());
        }
        let group_meta = if task.is_gui_app {
            "App".to_string()
        } else if task.is_menu_bar_app {
            "Menu Bar".to_string()
        } else {
            "Process".to_string()
        };
        SearchDoc {
            id: format!("task:{}:{}", task.pid, task.name),
            group_idx: 0,
            title: task.name.clone(),
            group_meta,
            metadata: format!("{} {pid_s}", task.bundle_id),
            body: task.subtitle.clone(),
            exact_aliases,
            semantic_key: None,
            prior_boost: if task.is_gui_app { 80 } else { 0 },
            tie_break: format!("{idx:06}"),
        }
    })
}

fn filter_disk_browse_entries(items: &[DiskEntry], query: &str) -> Vec<DiskEntry> {
    filter_by_hybrid_search(items, query, items.len(), |idx, entry| {
        let group_meta = if entry.is_dir {
            "Folder フォルダ ディレクトリ".to_string()
        } else {
            entry.ext.clone()
        };
        SearchDoc {
            id: format!("disk:{idx}"),
            group_idx: 0,
            title: entry.name.clone(),
            group_meta,
            metadata: entry.ext.clone(),
            body: entry.parent_display.clone(),
            exact_aliases: Vec::new(),
            semantic_key: None,
            prior_boost: if entry.is_dir { 40 } else { 0 },
            tie_break: format!("{idx:06}"),
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn launcher_clipboard_tab_subtab_shortcuts() {
        // ⌘G quick-toggles Clipboard ↔ Shots inside Launcher Context > Clipboard/Shots
        assert_eq!(
            match_clipboard_shots_switch_key(
                PanelMode::Launcher,
                true,
                5,
                true,
                false,
                false,
                false,
                "g",
                false,
            ),
            Some(DrawerSwitchIntent::Toggle)
        );
        // Plain Tab still belongs to Launcher top-level domains!
        assert_eq!(
            match_clipboard_shots_switch_key(
                PanelMode::Launcher,
                true,
                48,
                false,
                false,
                false,
                false,
                "\t",
                true,
            ),
            None
        );
        // ⌃Tab / ⌥Tab / ⌘⇧] in Launcher Context belong to unified 3-way Context sub-tab cycling, NOT 2-way toggle
        assert_eq!(
            match_clipboard_shots_switch_key(
                PanelMode::Launcher,
                true,
                48,
                false,
                false,
                false,
                true,
                "\t",
                false,
            ),
            None
        );
        assert_eq!(
            match_clipboard_shots_switch_key(
                PanelMode::Launcher,
                true,
                48,
                false,
                false,
                true,
                false,
                "\t",
                false,
            ),
            None
        );
        assert_eq!(
            match_clipboard_shots_switch_key(
                PanelMode::Launcher,
                true,
                42,
                true,
                true,
                false,
                false,
                "}",
                false,
            ),
            None
        );
        // ⌘← / ⌘→ jump directly when search box is empty, and preserve cursor move while typing
        assert_eq!(
            match_clipboard_shots_switch_key(
                PanelMode::Launcher,
                true,
                123,
                true,
                false,
                false,
                false,
                "",
                true,
            ),
            Some(DrawerSwitchIntent::ToClipboard)
        );
        assert_eq!(
            match_clipboard_shots_switch_key(
                PanelMode::Launcher,
                true,
                124,
                true,
                false,
                false,
                false,
                "",
                true,
            ),
            Some(DrawerSwitchIntent::ToShots)
        );
        assert_eq!(
            match_clipboard_shots_switch_key(
                PanelMode::Launcher,
                true,
                124,
                true,
                false,
                false,
                false,
                "",
                false,
            ),
            None
        );
        // Non-Clipboard Launcher views never hijack ⌘G
        assert_eq!(
            match_clipboard_shots_switch_key(
                PanelMode::Launcher,
                false,
                5,
                true,
                false,
                false,
                false,
                "g",
                true,
            ),
            None
        );
    }

    #[test]
    fn standalone_drawer_shortcuts() {
        // Standalone ⇧⌘V drawer supports plain Tab, ⌃Tab, ⌥Tab, ⌘G, ⌘], and ←/→ (when empty)
        assert_eq!(
            match_clipboard_shots_switch_key(
                PanelMode::Clipboard,
                true,
                48,
                false,
                false,
                false,
                false,
                "\t",
                false,
            ),
            Some(DrawerSwitchIntent::Toggle)
        );
        assert_eq!(
            match_clipboard_shots_switch_key(
                PanelMode::Clipboard,
                true,
                48,
                false,
                false,
                false,
                true,
                "\t",
                false,
            ),
            Some(DrawerSwitchIntent::Toggle)
        );
        assert_eq!(
            match_clipboard_shots_switch_key(
                PanelMode::Clipboard,
                true,
                48,
                false,
                false,
                true,
                false,
                "\t",
                false,
            ),
            Some(DrawerSwitchIntent::Toggle)
        );
        assert_eq!(
            match_clipboard_shots_switch_key(
                PanelMode::Clipboard,
                true,
                5,
                true,
                false,
                false,
                false,
                "g",
                false,
            ),
            Some(DrawerSwitchIntent::Toggle)
        );
        assert_eq!(
            match_clipboard_shots_switch_key(
                PanelMode::Clipboard,
                true,
                30,
                true,
                false,
                false,
                false,
                "]",
                false,
            ),
            Some(DrawerSwitchIntent::Toggle)
        );
        assert_eq!(
            match_clipboard_shots_switch_key(
                PanelMode::Clipboard,
                true,
                124,
                false,
                false,
                false,
                false,
                "",
                true,
            ),
            Some(DrawerSwitchIntent::Toggle)
        );
    }

    #[test]
    fn default_drawer_tab_prefers_most_recent_copy_or_shot() {
        let t1 = Instant::now();
        let t2 = t1 + Duration::from_millis(50);

        // Most recent event was a Shot -> opens Shots
        assert_eq!(
            choose_default_drawer_tab(Some(t1), Some(t2), Some(100), Some(100), true, true),
            DrawerTab::Shots
        );
        // Most recent event was a Text Copy -> opens Clipboard
        assert_eq!(
            choose_default_drawer_tab(Some(t2), Some(t1), Some(100), Some(200), true, true),
            DrawerTab::Clipboard
        );
        // If user deleted all Shots -> always falls back to Clipboard
        assert_eq!(
            choose_default_drawer_tab(Some(t1), Some(t2), Some(100), None, false, true),
            DrawerTab::Clipboard
        );
        // Right after app launch (no in-session events yet) -> uses persisted timestamps
        assert_eq!(
            choose_default_drawer_tab(None, None, Some(100), Some(200), true, true),
            DrawerTab::Shots
        );
        assert_eq!(
            choose_default_drawer_tab(None, None, Some(300), Some(200), true, true),
            DrawerTab::Clipboard
        );
    }

    #[test]
    fn unified_domain_subtab_shortcuts_across_services_context_and_system() {
        for domain in [TopDomain::Services, TopDomain::Context, TopDomain::System] {
            // ⌃Tab / ⌥Tab cycle forward; ⌃⇧Tab / ⌥⇧Tab cycle backward
            assert_eq!(
                match_domain_subtab_switch_key(
                    PanelMode::Launcher,
                    domain,
                    48,
                    false,
                    false,
                    false,
                    true,
                    "\t",
                ),
                Some(1),
                "⌃Tab forward in {domain:?}"
            );
            assert_eq!(
                match_domain_subtab_switch_key(
                    PanelMode::Launcher,
                    domain,
                    48,
                    false,
                    true,
                    false,
                    true,
                    "\t",
                ),
                Some(-1),
                "⌃⇧Tab backward in {domain:?}"
            );
            assert_eq!(
                match_domain_subtab_switch_key(
                    PanelMode::Launcher,
                    domain,
                    48,
                    false,
                    false,
                    true,
                    false,
                    "\t",
                ),
                Some(1),
                "⌥Tab forward in {domain:?}"
            );
            assert_eq!(
                match_domain_subtab_switch_key(
                    PanelMode::Launcher,
                    domain,
                    48,
                    false,
                    true,
                    true,
                    false,
                    "\t",
                ),
                Some(-1),
                "⌥⇧Tab backward in {domain:?}"
            );

            // ⌘⇧[ / ⌘⇧{ cycle backward; ⌘⇧] / ⌘⇧} cycle forward
            assert_eq!(
                match_domain_subtab_switch_key(
                    PanelMode::Launcher,
                    domain,
                    33,
                    true,
                    true,
                    false,
                    false,
                    "[",
                ),
                Some(-1)
            );
            assert_eq!(
                match_domain_subtab_switch_key(
                    PanelMode::Launcher,
                    domain,
                    33,
                    true,
                    true,
                    false,
                    false,
                    "{",
                ),
                Some(-1)
            );
            assert_eq!(
                match_domain_subtab_switch_key(
                    PanelMode::Launcher,
                    domain,
                    30,
                    true,
                    true,
                    false,
                    false,
                    "]",
                ),
                Some(1)
            );
            assert_eq!(
                match_domain_subtab_switch_key(
                    PanelMode::Launcher,
                    domain,
                    30,
                    true,
                    true,
                    false,
                    false,
                    "}",
                ),
                Some(1)
            );

            // Plain Tab, ⇧Tab, and plain ⌘[ / ⌘] still belong to top-level Launcher domains!
            assert_eq!(
                match_domain_subtab_switch_key(
                    PanelMode::Launcher,
                    domain,
                    48,
                    false,
                    false,
                    false,
                    false,
                    "\t",
                ),
                None
            );
            assert_eq!(
                match_domain_subtab_switch_key(
                    PanelMode::Launcher,
                    domain,
                    30,
                    true,
                    false,
                    false,
                    false,
                    "]",
                ),
                None
            );
        }

        // Inactive on All (no sub-tabs) or when in standalone Drawer
        assert_eq!(
            match_domain_subtab_switch_key(
                PanelMode::Launcher,
                TopDomain::All,
                48,
                false,
                false,
                false,
                true,
                "\t",
            ),
            None
        );
        assert_eq!(
            match_domain_subtab_switch_key(
                PanelMode::Clipboard,
                TopDomain::Context,
                48,
                false,
                false,
                false,
                true,
                "\t",
            ),
            None
        );
    }

    #[test]
    fn three_domain_top_bar_subtab_bars_and_vertical_layout_have_zero_collision() {
        let bar_w = LAUNCHER_W - 28.0; // 652.0

        // 1. 4 top domain pills fit with huge margin before `Tab / ⇧Tab` hint (`bar_w - 76.0`)
        let mut x = 0.0f64;
        for &d in TopDomain::all_domains() {
            x += domain_pill_width(d) + DOMAIN_PILL_GAP;
        }
        let domains_right = x - DOMAIN_PILL_GAP;
        let top_hint_left = bar_w - 76.0;
        assert!(
            domains_right + 100.0 <= top_hint_left,
            "4 top domain pills ({domains_right}) should leave generous margin before hint ({top_hint_left})"
        );

        // 2. Context sub-tabs with high double-digit/99+ counts never collide with right-side Shots controls (`bar_w - 242.0`)
        let mut cx = 0.0f64;
        for &sub in ContextSubTab::all_tabs() {
            let t = format_context_subtab_title(sub, 99);
            cx += context_subtab_pill_width(&t) + CONTEXT_SUBTAB_GAP;
        }
        let ctx_right_99 = cx - CONTEXT_SUBTAB_GAP;
        let shots_controls_left = bar_w - SHOTS_CONTROLS_W;
        assert!(
            ctx_right_99 + 12.0 <= shots_controls_left,
            "Context sub-tabs ({ctx_right_99}) collided with Shots controls ({shots_controls_left})"
        );
        // Even with capped 99+ counts on all 3 tabs
        let mut cx_max = 0.0f64;
        for &sub in ContextSubTab::all_tabs() {
            let t = format_context_subtab_title(sub, 999);
            cx_max += context_subtab_pill_width(&t) + CONTEXT_SUBTAB_GAP;
        }
        let ctx_right_max = cx_max - CONTEXT_SUBTAB_GAP;
        assert!(
            ctx_right_max + 12.0 <= shots_controls_left,
            "Max-width Context sub-tabs ({ctx_right_max}) collided with Shots controls ({shots_controls_left})"
        );

        // 3. System sub-tabs (`Procs`, `Disk`, `Apps`, `Window`, `Settings`) never collide with `⌃Tab / ⌥Tab`
        let mut sx = 0.0f64;
        for &sub in SystemSubTab::all_tabs() {
            sx += system_subtab_pill_width(sub) + SYSTEM_SUBTAB_GAP;
        }
        let sys_right = sx - SYSTEM_SUBTAB_GAP;
        let sys_hint_left = bar_w - 76.0;
        assert!(
            sys_right + 16.0 <= sys_hint_left,
            "System sub-tabs ({sys_right}) collided with ⌃Tab / ⌥Tab hint ({sys_hint_left})"
        );

        // 4. Vertical layout: Procs & Disk sit cleanly below `system_subtab_box` (`h - 118, 28`) + strip (`h - 154, 34`)
        assert_eq!(launcher_top_reserved(PanelMode::Launcher, FilterCategory::All), 90.0);
        assert_eq!(launcher_top_reserved(PanelMode::Clipboard, FilterCategory::All), 90.0);
        for cat in [
            FilterCategory::Scripts,
            FilterCategory::Activity,
            FilterCategory::Clipboard,
            FilterCategory::Apps,
            FilterCategory::Window,
            FilterCategory::Settings,
        ] {
            assert_eq!(launcher_top_reserved(PanelMode::Launcher, cat), 124.0);
        }
        for cat in [FilterCategory::Tasks, FilterCategory::Disk] {
            let top_res = launcher_top_reserved(PanelMode::Launcher, cat);
            assert_eq!(top_res, 160.0);
            let subtab_bottom = LAUNCHER_H - 118.0;
            let strip_top = (LAUNCHER_H - 154.0) + 34.0;
            let strip_bottom = LAUNCHER_H - 154.0;
            let list_top = 34.0 + (LAUNCHER_H - top_res - 36.0);
            assert!(
                strip_top <= subtab_bottom,
                "strip top ({strip_top}) overlapped system_subtab_box bottom ({subtab_bottom})"
            );
            assert!(
                list_top < strip_bottom,
                "scroll list top ({list_top}) overlapped task/disk strip bottom ({strip_bottom})"
            );
        }
    }

    #[test]
    fn launcher_jobs_tab_cmd_g_opens_gateway_without_hijacking_other_tabs() {
        // ⌘G in Launcher Jobs tab routes directly to SettingsTab::Gateway
        assert!(is_jobs_gateway_shortcut(
            PanelMode::Launcher,
            FilterCategory::Scripts,
            5,
            true,
            false,
            false,
            false,
        ));
        // Extra modifiers or non-G keys do not trigger
        assert!(!is_jobs_gateway_shortcut(
            PanelMode::Launcher,
            FilterCategory::Scripts,
            5,
            true,
            true,
            false,
            false,
        ));
        assert!(!is_jobs_gateway_shortcut(
            PanelMode::Launcher,
            FilterCategory::Scripts,
            14,
            true,
            false,
            false,
            false,
        ));
        // Other tabs (Disk, Tasks, Clipboard, All) keep their own ⌘G behavior untouched!
        for cat in [
            FilterCategory::All,
            FilterCategory::Disk,
            FilterCategory::Tasks,
            FilterCategory::Clipboard,
        ] {
            assert!(!is_jobs_gateway_shortcut(
                PanelMode::Launcher,
                cat,
                5,
                true,
                false,
                false,
                false,
            ));
        }
        assert!(!is_jobs_gateway_shortcut(
            PanelMode::Clipboard,
            FilterCategory::Scripts,
            5,
            true,
            false,
            false,
            false,
        ));
    }

    #[test]
    fn merge_pasted_search_query_and_services_subtab_bar_layout() {
        assert_eq!(merge_pasted_search_query("", "  hello\nworld  "), "hello world");
        assert_eq!(merge_pasted_search_query("app:", "gemini"), "app:gemini");
        assert_eq!(
            merge_pasted_search_query("deploy", "staging\nprod"),
            "deploy staging prod"
        );
        assert_eq!(
            merge_pasted_search_query("deploy ", "staging"),
            "deploy staging"
        );

        // Verify 5 Services sub-tabs with double-digit counts + Manage ↗ + Clients ↗ + hint fit cleanly inside LAUNCHER_W - 28
        let bar_w = LAUNCHER_W - 28.0;
        let sample_titles = ["All (24)", "Server (6)", "MCP (8)", "Cron (4)", "One-shot (6)"];
        let mut x = 0.0f64;
        for t in sample_titles {
            let w = (t.chars().count() as f64 * 6.0 + 16.0).clamp(38.0, 96.0);
            x += w + 4.0;
        }
        let subtabs_right = x - 4.0;
        let manage_left = bar_w - 232.0;
        assert!(
            subtabs_right + 8.0 <= manage_left,
            "Services subtabs ({subtabs_right}) collided with Manage ↗ ({manage_left})"
        );
    }

    #[test]
    fn unified_local_hybrid_filters_cover_clipboard_tasks_and_disk_browse() {
        let clips = vec![
            ClipboardItem {
                id: "c1".into(),
                hash: 1,
                content: ClipboardContent::Text {
                    text: "クリップボード同期メモ port_forwarding_config".into(),
                },
                source_app: "Notes".into(),
                source_bundle_id: "com.apple.Notes".into(),
                copied_at_unix: 1_750_000_000,
                pinned: false,
            },
            ClipboardItem {
                id: "c2".into(),
                hash: 2,
                content: ClipboardContent::Text {
                    text: "dockerComposeUp --build".into(),
                },
                source_app: "Terminal".into(),
                source_bundle_id: "com.apple.Terminal".into(),
                copied_at_unix: 1_750_000_010,
                pinned: true,
            },
        ];

        assert_eq!(filter_clipboard_items(&clips, "kurippu", 50)[0].id, "c1");
        assert_eq!(filter_clipboard_items(&clips, "ports", 50)[0].id, "c1");
        assert_eq!(filter_clipboard_items(&clips, "docker compose", 50)[0].id, "c2");
        assert_eq!(filter_clipboard_items(&clips, "dockr", 50)[0].id, "c2");

        let tasks = vec![
            TaskEntry {
                pid: 4242,
                name: "WindowServer".into(),
                subtitle: "PID 4242 · System".into(),
                bundle_id: "com.apple.WindowServer".into(),
                app_path: None,
                cpu_percent: 12.0,
                memory_bytes: 256_000_000,
                child_pids: Vec::new(),
                is_gui_app: false,
                is_menu_bar_app: false,
                can_terminate: false,
            },
            TaskEntry {
                pid: 7777,
                name: "Colab Runtime Manager".into(),
                subtitle: "PID 7777 · App".into(),
                bundle_id: "com.example.colab".into(),
                app_path: None,
                cpu_percent: 3.0,
                memory_bytes: 128_000_000,
                child_pids: Vec::new(),
                is_gui_app: true,
                is_menu_bar_app: false,
                can_terminate: true,
            },
        ];

        assert_eq!(filter_task_entries(&tasks, "window server")[0].pid, 4242);
        assert_eq!(filter_task_entries(&tasks, "4242")[0].pid, 4242);
        assert_eq!(filter_task_entries(&tasks, "crm")[0].pid, 7777);

        let disk_entries = vec![
            DiskEntry {
                path: PathBuf::from("/Users/test/Downloads/QuarterlyReport.pdf"),
                name: "QuarterlyReport.pdf".into(),
                parent_display: "~/Downloads".into(),
                is_dir: false,
                is_symlink: false,
                size_bytes: 2_048_000,
                item_count: 1,
                modified_unix: 1_750_000_000,
                ext: "pdf".into(),
                share_ratio: 0.4,
                can_trash: true,
            },
            DiskEntry {
                path: PathBuf::from("/Users/test/Downloads/docker_backups"),
                name: "docker_backups".into(),
                parent_display: "~/Downloads".into(),
                is_dir: true,
                is_symlink: false,
                size_bytes: 8_192_000,
                item_count: 12,
                modified_unix: 1_750_000_000,
                ext: String::new(),
                share_ratio: 0.6,
                can_trash: true,
            },
            DiskEntry {
                path: PathBuf::from("/Users/test/Downloads/ドキュメント整理"),
                name: "ドキュメント整理".into(),
                parent_display: "~/Downloads".into(),
                is_dir: true,
                is_symlink: false,
                size_bytes: 4_096_000,
                item_count: 4,
                modified_unix: 1_750_000_000,
                ext: String::new(),
                share_ratio: 0.2,
                can_trash: true,
            },
        ];

        assert_eq!(
            filter_disk_browse_entries(&disk_entries, "quarterly reports")[0].name,
            "QuarterlyReport.pdf"
        );
        assert_eq!(
            filter_disk_browse_entries(&disk_entries, "dockr")[0].name,
            "docker_backups"
        );
        assert_eq!(
            filter_disk_browse_entries(&disk_entries, "dokyumento")[0].name,
            "ドキュメント整理"
        );

        let shots = vec![
            ShotItem {
                id: "shot:1".into(),
                file_name: "2026_safari_capture.png".into(),
                media_kind: screenshot::MediaKind::Image,
                thumb_file_name: None,
                duration_secs: None,
                file_size_bytes: 120_000,
                content_hash: 1,
                pixel_hash_v2: true,
                width: 1280,
                height: 720,
                capture_kind: "Area".into(),
                source_app: "Safari".into(),
                created_at_unix: 1_750_000_000,
                pinned: false,
                edited: true,
            },
            ShotItem {
                id: "shot:2".into(),
                file_name: "demo_recording.mp4".into(),
                media_kind: screenshot::MediaKind::Video,
                thumb_file_name: None,
                duration_secs: Some(12.5),
                file_size_bytes: 2_400_000,
                content_hash: 2,
                pixel_hash_v2: false,
                width: 1920,
                height: 1080,
                capture_kind: "Recording".into(),
                source_app: "Terminal".into(),
                created_at_unix: 1_750_000_010,
                pinned: true,
                edited: false,
            },
        ];
        assert_eq!(filter_shot_items(&shots, "sa", 40)[0].id, "shot:1");
        assert_eq!(filter_shot_items(&shots, "recordings", 40)[0].id, "shot:2");
        assert_eq!(filter_shot_items(&shots, "sukusho", 40)[0].id, "shot:1");
    }
}
