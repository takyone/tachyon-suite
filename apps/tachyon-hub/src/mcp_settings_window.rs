use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use objc2::rc::Retained;
use objc2::runtime::{AnyClass, AnyObject, Sel};
use objc2::{define_class, msg_send, sel, AnyThread, DefinedClass, MainThreadMarker, MainThreadOnly};
use objc2_app_kit::{
    NSAppearance, NSAppearanceCustomization, NSAppearanceNameDarkAqua, NSApplication,
    NSBackingStoreType, NSButton, NSButtonType, NSColor, NSControlStateValueOff,
    NSControlStateValueOn, NSEvent, NSFocusRingType, NSFont, NSFontAttributeName,
    NSForegroundColorAttributeName, NSImage, NSImageScaling, NSImageView, NSLineBreakMode,
    NSPasteboard, NSPasteboardTypeString, NSScreen, NSScrollView, NSTextAlignment,
    NSTextDidChangeNotification, NSTextField, NSTextView, NSTrackingArea, NSTrackingAreaOptions,
    NSView, NSWindow, NSWindowStyleMask,
};
use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use objc2_foundation::{
    NSAttributedString, NSAttributedStringKey, NSDictionary, NSNotification, NSNotificationCenter,
    NSObject, NSObjectProtocol, NSString, NSURL,
};
use objc2_quartz_core::CATransaction;

use tachyon_i18n::LanguagePref;
use tachyon_ui::{LanguagePickerHandles, build_language_picker, tokens};

use crate::config::{AgentApiConfig, AgentProfile, FeatherHubConfig};
use crate::gateway_policy::{
    self, AclRule, AuthMode, ClientPolicy, DiagnosticSeverity, GatewayPolicyDocument,
    PolicyDiagnostic, PolicyValidationReport, RuleEffect,
};
use crate::i18n::HubMsg;
use crate::icons;
use crate::ipc::IpcAuditEntry;
use crate::jobs::{self, GatewayExposeMode, JobDef, JobKind};
use crate::mcp_clients::{self, McpClientKind, McpClientStatus};
use crate::policy;
use crate::search::TopDomain;
use crate::window_mgr;

const SIDEBAR_W: f64 = 196.0;
const CONTENT_W: f64 = 680.0;
const WIN_W: f64 = SIDEBAR_W + CONTENT_W; // 876.0
const WIN_H: f64 = 650.0;
const CARD_X: f64 = 20.0;
const CARD_W: f64 = CONTENT_W - CARD_X * 2.0; // 640.0
const CARD_GAP: f64 = 12.0;
const TOP_MARGIN: f64 = 16.0;
const BOTTOM_MARGIN: f64 = 20.0;

const HERO_H: f64 = 156.0;
const CONNECT_ON_H: f64 = 322.0;
const CONNECT_OFF_H: f64 = 88.0;
const GATEWAY_SUMMARY_H: f64 = 86.0;
const GATEWAY_H: f64 = 448.0;
const GATEWAY_AUTH_CARD_H: f64 = 98.0;
const PRIVACY_H: f64 = 236.0;
const CAPABILITIES_H: f64 = 256.0;
const AUDIT_H: f64 = 190.0;

const GATEWAY_MATRIX_Y: f64 = 84.0;
const GATEWAY_MATRIX_H: f64 = 324.0;
const GATEWAY_LEFT_X: f64 = 16.0;
const GATEWAY_LEFT_W: f64 = 216.0;
const GATEWAY_COL_GAP: f64 = 10.0;
const GATEWAY_RIGHT_X: f64 = GATEWAY_LEFT_X + GATEWAY_LEFT_W + GATEWAY_COL_GAP; // 242.0
const GATEWAY_RIGHT_W: f64 = CARD_W - GATEWAY_RIGHT_X - 16.0; // 382.0

const GATEWAY_CLIENTS_SCROLL_Y: f64 = 26.0;
const GATEWAY_CLIENTS_SCROLL_H: f64 = 226.0;
const GATEWAY_CLIENT_ROW_H: f64 = 30.0;
const GATEWAY_CLIENT_ROW_STRIDE: f64 = 34.0;
const GATEWAY_LEFT_DIV_Y: f64 = 256.0;
const GATEWAY_ADD_ROW_Y: f64 = 262.0;
const GATEWAY_REMOVE_ROW_Y: f64 = 292.0;

const GATEWAY_SERVICES_HDR_Y: f64 = 71.0;
const GATEWAY_SERVICES_ALL_Y: f64 = 97.0;
const GATEWAY_SERVICES_SCROLL_Y: f64 = 121.0;
const GATEWAY_SERVICES_SCROLL_H: f64 = 195.0;
const GATEWAY_SERVICE_ROW_H: f64 = 34.0;
const GATEWAY_SERVICE_ROW_STRIDE: f64 = 38.0;
const GATEWAY_SERVICE_EDIT_W: f64 = 44.0;

const GATEWAY_NOTE_Y: f64 = 414.0;
const GATEWAY_NOTE_H: f64 = 26.0;

const GATEWAY_HDR_X: f64 = 16.0;
const GATEWAY_HDR_W: f64 = 260.0;
const GATEWAY_MODE_SEG_X: f64 = 368.0;
const GATEWAY_MODE_SEG_Y: f64 = 8.0;
const GATEWAY_MODE_SEG_W: f64 = 256.0;
const GATEWAY_MODE_SEG_H: f64 = 28.0;
const GATEWAY_MODE_BTN_GAP: f64 = 10.0;
const GATEWAY_MODE_MATRIX_W: f64 = 108.0;
const GATEWAY_MODE_JSON_W: f64 = 130.0;

const GATEWAY_POLICY_X: f64 = 16.0;
const GATEWAY_POLICY_Y: f64 = GATEWAY_MATRIX_Y; // 84.0
const GATEWAY_POLICY_W: f64 = CARD_W - 32.0; // 608.0
const GATEWAY_POLICY_H: f64 = (GATEWAY_NOTE_Y + GATEWAY_NOTE_H) - GATEWAY_MATRIX_Y; // 356.0

const GATEWAY_POLICY_TOOLBAR_Y: f64 = 0.0;
const GATEWAY_POLICY_TOOLBAR_H: f64 = 26.0;
const GATEWAY_POLICY_BTN_GAP: f64 = 10.0;
const GATEWAY_POLICY_APPLY_W: f64 = 104.0;
const GATEWAY_POLICY_FORMAT_W: f64 = 70.0;
const GATEWAY_POLICY_RELOAD_W: f64 = 70.0;
const GATEWAY_POLICY_OPEN_W: f64 = 84.0;
const GATEWAY_POLICY_SCHEMA_W: f64 = 74.0;

const GATEWAY_POLICY_STATUS_Y: f64 = 32.0;
const GATEWAY_POLICY_STATUS_H: f64 = 24.0;
const GATEWAY_POLICY_EDITOR_Y: f64 = 62.0;
const GATEWAY_POLICY_EDITOR_H: f64 = 206.0;
const GATEWAY_POLICY_DIAG_Y: f64 = 274.0;
const GATEWAY_POLICY_DIAG_H: f64 = 82.0;

const NONE_ALLOWED_SENTINEL: &str = "__none__";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum GatewayEditorMode {
    Matrix,
    PolicyJson,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PolicyStatusTone {
    Valid,
    Warning,
    Error,
}

struct AuthModeStripWidgets {
    container: Retained<McpFlippedView>,
    pill: Retained<McpFlippedView>,
    pill_lbl: Retained<NSTextField>,
    detail_lbl: Retained<NSTextField>,
    note_lbl: Retained<NSTextField>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ScopePillTone {
    All,
    Scoped,
    Off,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct GatewayRenderKey {
    profiles: Vec<AgentProfile>,
    selected: String,
    mcp_jobs: Vec<JobDef>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SettingsTab {
    General,
    McpAgent,
    Gateway,
    ClipboardShots,
    Permissions,
    SearchAi,
}

impl SettingsTab {
    pub fn all() -> &'static [SettingsTab] {
        &[
            SettingsTab::General,
            SettingsTab::McpAgent,
            SettingsTab::Gateway,
            SettingsTab::ClipboardShots,
            SettingsTab::Permissions,
            SettingsTab::SearchAi,
        ]
    }

    pub fn label(self) -> &'static str {
        match self {
            SettingsTab::General => HubMsg::TabGeneral.t(),
            SettingsTab::McpAgent => HubMsg::TabMcpAgent.t(),
            SettingsTab::Gateway => HubMsg::TabGateway.t(),
            SettingsTab::ClipboardShots => HubMsg::TabClipboardShots.t(),
            SettingsTab::Permissions => HubMsg::TabPermissions.t(),
            SettingsTab::SearchAi => HubMsg::TabSearchAi.t(),
        }
    }

    pub fn symbol(self) -> &'static str {
        match self {
            SettingsTab::General => "slider.horizontal.3",
            SettingsTab::McpAgent => "bolt.horizontal.circle.fill",
            SettingsTab::Gateway => "network",
            SettingsTab::ClipboardShots => "camera.viewfinder",
            SettingsTab::Permissions => "lock.shield.fill",
            SettingsTab::SearchAi => "magnifyingglass.circle.fill",
        }
    }

    fn index(self) -> usize {
        match self {
            SettingsTab::General => 0,
            SettingsTab::McpAgent => 1,
            SettingsTab::Gateway => 2,
            SettingsTab::ClipboardShots => 3,
            SettingsTab::Permissions => 4,
            SettingsTab::SearchAi => 5,
        }
    }

    fn from_index(idx: usize) -> Self {
        Self::all().get(idx).copied().unwrap_or(SettingsTab::General)
    }
}

pub struct McpSettingsCallbacks {
    pub on_apply_config: Box<dyn Fn(FeatherHubConfig)>,
    pub on_test: Box<dyn Fn() -> Result<String, String>>,
    pub on_read_audit: Box<dyn Fn() -> Vec<IpcAuditEntry>>,
    pub on_clear_audit: Box<dyn Fn()>,
    pub on_reset_tab_order: Box<dyn Fn()>,
    pub on_open_script_manager: Box<dyn Fn()>,
    pub on_open_jobs_manager: Arc<dyn Fn(Option<String>) + Send + Sync>,
    pub on_open_config_file: Box<dyn Fn()>,
    pub on_reload_indexes: Box<dyn Fn()>,
    pub on_open_permission_pane: Box<dyn Fn(&'static str)>,
    pub on_language_changed: Box<dyn Fn()>,
}

// ============================================================================
// Custom Flipped Container & Obsidian Card Views
// ============================================================================

pub struct McpFlippedIvars {}

define_class!(
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[ivars = McpFlippedIvars]
    struct McpFlippedView;

    unsafe impl NSObjectProtocol for McpFlippedView {}

    impl McpFlippedView {
        #[unsafe(method(isFlipped))]
        fn is_flipped(&self) -> bool {
            true
        }
    }
);

impl McpFlippedView {
    fn new(mtm: MainThreadMarker, frame: CGRect) -> Retained<Self> {
        let this = mtm.alloc::<Self>().set_ivars(McpFlippedIvars {});
        unsafe { msg_send![super(this), initWithFrame: frame] }
    }
}

// ============================================================================
// Obsidian Pill Button (hover-aware CALayer styling matching TachyonHub)
// ============================================================================

#[derive(Clone, Copy, PartialEq, Eq)]
enum PillStyle {
    Neutral,
    Selected,
    Emerald,
    Amber,
    Danger,
    Muted,
    SidebarIdle,
}

pub struct McpPillButtonIvars {
    hovered: Cell<bool>,
    style: Cell<PillStyle>,
    tag_id: Cell<usize>,
    font_size: Cell<f64>,
    font_weight: Cell<f64>,
    title_text: RefCell<String>,
}

define_class!(
    #[unsafe(super(NSButton))]
    #[thread_kind = MainThreadOnly]
    #[ivars = McpPillButtonIvars]
    struct McpPillButton;

    unsafe impl NSObjectProtocol for McpPillButton {}

    impl McpPillButton {
        #[unsafe(method(hitTest:))]
        fn hit_test(&self, point: CGPoint) -> *mut NSView {
            if self.isHidden() {
                return std::ptr::null_mut();
            }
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
            if !self.isEnabled() {
                self.ivars().hovered.set(false);
                return;
            }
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

impl McpPillButton {
    #[allow(clippy::too_many_arguments)]
    fn new(
        mtm: MainThreadMarker,
        frame: CGRect,
        title: &str,
        style: PillStyle,
        radius: f64,
        font_size: f64,
        font_weight: f64,
        tag_id: usize,
        target: &NSObject,
        action: Sel,
    ) -> Retained<Self> {
        let this = mtm.alloc::<Self>().set_ivars(McpPillButtonIvars {
            hovered: Cell::new(false),
            style: Cell::new(style),
            tag_id: Cell::new(tag_id),
            font_size: Cell::new(font_size),
            font_weight: Cell::new(font_weight),
            title_text: RefCell::new(title.to_string()),
        });
        let btn: Retained<Self> = unsafe { msg_send![super(this), initWithFrame: frame] };
        btn.setBordered(false);
        btn.setWantsLayer(true);
        btn.setFocusRingType(NSFocusRingType::None);
        if let Some(l) = btn.layer() {
            l.setCornerRadius(radius);
            l.setMasksToBounds(true);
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

    fn tag_id(&self) -> usize {
        self.ivars().tag_id.get()
    }

    fn set_style(&self, style: PillStyle) {
        self.ivars().style.set(style);
        self.refresh_style();
    }

    fn set_label(&self, title: &str) {
        *self.ivars().title_text.borrow_mut() = title.to_string();
        self.refresh_style();
    }

    fn set_label_and_style(&self, title: &str, style: PillStyle) {
        *self.ivars().title_text.borrow_mut() = title.to_string();
        self.ivars().style.set(style);
        self.refresh_style();
    }

    fn set_enabled_with_style(&self, enabled: bool, style: PillStyle) {
        self.setEnabled(enabled);
        if !enabled {
            self.ivars().hovered.set(false);
        }
        self.ivars().style.set(style);
        self.refresh_style();
    }

    fn refresh_style(&self) {
        let enabled = self.isEnabled();
        let style = self.ivars().style.get();
        let hovered = enabled && self.ivars().hovered.get();
        let title = self.ivars().title_text.borrow().clone();
        let font = NSFont::systemFontOfSize_weight(
            self.ivars().font_size.get(),
            self.ivars().font_weight.get(),
        );

        let (bg, bd, fg) = if !enabled {
            (
                NSColor::colorWithSRGBRed_green_blue_alpha(0.16, 0.18, 0.23, 0.65),
                NSColor::colorWithCalibratedWhite_alpha(1.0, 0.10),
                NSColor::colorWithCalibratedWhite_alpha(0.90, 0.42),
            )
        } else {
            match style {
                PillStyle::Emerald => {
                    let bg = if hovered {
                        NSColor::colorWithSRGBRed_green_blue_alpha(0.14, 0.76, 0.54, 1.0)
                    } else {
                        NSColor::colorWithSRGBRed_green_blue_alpha(0.10, 0.66, 0.46, 0.94)
                    };
                    let bd = NSColor::colorWithSRGBRed_green_blue_alpha(0.40, 0.96, 0.74, 0.58);
                    let fg = NSColor::whiteColor();
                    (bg, bd, fg)
                }
                PillStyle::Amber => {
                    let bg = if hovered {
                        NSColor::colorWithSRGBRed_green_blue_alpha(0.86, 0.60, 0.16, 0.95)
                    } else {
                        NSColor::colorWithSRGBRed_green_blue_alpha(0.76, 0.52, 0.14, 0.85)
                    };
                    let bd = NSColor::colorWithSRGBRed_green_blue_alpha(1.0, 0.82, 0.42, 0.55);
                    let fg = NSColor::whiteColor();
                    (bg, bd, fg)
                }
                PillStyle::Selected => {
                    let bg = if hovered {
                        NSColor::colorWithSRGBRed_green_blue_alpha(0.24, 0.80, 0.88, 0.34)
                    } else {
                        NSColor::colorWithSRGBRed_green_blue_alpha(0.20, 0.76, 0.86, 0.24)
                    };
                    let bd = NSColor::colorWithSRGBRed_green_blue_alpha(0.42, 0.94, 0.98, 0.62);
                    let fg = NSColor::colorWithSRGBRed_green_blue_alpha(0.92, 0.99, 1.0, 1.0);
                    (bg, bd, fg)
                }
                PillStyle::Danger => {
                    let bg = if hovered {
                        NSColor::colorWithSRGBRed_green_blue_alpha(0.92, 0.28, 0.32, 0.36)
                    } else {
                        NSColor::colorWithSRGBRed_green_blue_alpha(0.90, 0.26, 0.30, 0.18)
                    };
                    let bd = NSColor::colorWithSRGBRed_green_blue_alpha(1.0, 0.46, 0.48, 0.46);
                    let fg = NSColor::colorWithSRGBRed_green_blue_alpha(1.0, 0.80, 0.80, 0.96);
                    (bg, bd, fg)
                }
                PillStyle::Muted => {
                    let bg = if hovered {
                        NSColor::colorWithSRGBRed_green_blue_alpha(0.26, 0.29, 0.36, 0.90)
                    } else {
                        NSColor::colorWithSRGBRed_green_blue_alpha(0.20, 0.22, 0.28, 0.82)
                    };
                    let bd = NSColor::colorWithCalibratedWhite_alpha(1.0, 0.20);
                    let fg = NSColor::colorWithCalibratedWhite_alpha(0.92, 0.82);
                    (bg, bd, fg)
                }
                PillStyle::Neutral => {
                    let bg = if hovered {
                        NSColor::colorWithCalibratedWhite_alpha(1.0, 0.14)
                    } else {
                        NSColor::colorWithCalibratedWhite_alpha(1.0, 0.07)
                    };
                    let bd = NSColor::colorWithCalibratedWhite_alpha(
                        1.0,
                        if hovered { 0.24 } else { 0.14 },
                    );
                    let fg = NSColor::colorWithCalibratedWhite_alpha(0.96, 0.92);
                    (bg, bd, fg)
                }
                PillStyle::SidebarIdle => {
                    let bg = if hovered {
                        NSColor::colorWithCalibratedWhite_alpha(1.0, 0.08)
                    } else {
                        NSColor::clearColor()
                    };
                    let bd = NSColor::clearColor();
                    let fg = NSColor::colorWithCalibratedWhite_alpha(1.0, 0.78);
                    (bg, bd, fg)
                }
            }
        };

        self.setAttributedTitle(&make_attributed_string(&title, &font, &fg));
        if let Some(l) = self.layer() {
            CATransaction::begin();
            CATransaction::setDisableActions(true);
            let bg_cg = bg.CGColor();
            let bd_cg = bd.CGColor();
            l.setBackgroundColor(Some(&bg_cg));
            l.setBorderWidth(0.85);
            l.setBorderColor(Some(&bd_cg));
            CATransaction::commit();
        }
    }
}

// ============================================================================
// Controller State & Implementation
// ============================================================================

pub struct McpSettingsIvars {
    window: Retained<NSWindow>,
    callbacks: McpSettingsCallbacks,

    // Live model state
    full_config: RefCell<FeatherHubConfig>,
    config: RefCell<AgentApiConfig>,
    last_synced_domains: RefCell<Vec<String>>,
    serving: Cell<bool>,
    active_tab: Cell<SettingsTab>,
    selected_client: Cell<McpClientKind>,
    current_client_status: RefCell<Option<McpClientStatus>>,

    // Left sidebar + multi-tab panes
    brand_sub_lbl: RefCell<Option<Retained<NSTextField>>>,
    sidebar_buttons: RefCell<Vec<(SettingsTab, Retained<McpPillButton>)>>,
    sidebar_tab_labels: RefCell<Vec<(SettingsTab, Retained<NSTextField>)>>,
    sidebar_mcp_badge: RefCell<Option<Retained<McpPillButton>>>,
    tab_panes: RefCell<Vec<(SettingsTab, Retained<NSScrollView>)>>,

    // General tab controls
    gen_lang_picker: RefCell<Option<LanguagePickerHandles>>,
    gen_lang_title_lbl: RefCell<Option<Retained<NSTextField>>>,
    gen_lang_desc_lbl: RefCell<Option<Retained<NSTextField>>>,
    gen_shortcuts_title_lbl: RefCell<Option<Retained<NSTextField>>>,
    gen_hotkey_lbl: RefCell<Option<Retained<NSTextField>>>,
    gen_opt_space_btn: RefCell<Option<Retained<McpPillButton>>>,
    gen_cmd_space_btn: RefCell<Option<Retained<McpPillButton>>>,
    chk_gen_window_hotkeys: RefCell<Option<Retained<NSButton>>>,
    gen_tab_order_title_lbl: RefCell<Option<Retained<NSTextField>>>,
    gen_tab_order_desc_lbl: RefCell<Option<Retained<NSTextField>>>,
    gen_tab_order_lbl: RefCell<Option<Retained<NSTextField>>>,
    gen_reset_tabs_btn: RefCell<Option<Retained<McpPillButton>>>,
    gen_scripts_title_lbl: RefCell<Option<Retained<NSTextField>>>,
    gen_manage_scripts_btn: RefCell<Option<Retained<McpPillButton>>>,
    gen_edit_config_btn: RefCell<Option<Retained<McpPillButton>>>,
    gen_reload_btn: RefCell<Option<Retained<McpPillButton>>>,
    gen_feedback_lbl: RefCell<Option<Retained<NSTextField>>>,

    // Clipboard & Shots tab controls
    chk_clip_auto_paste: RefCell<Option<Retained<NSButton>>>,
    clip_limit_btns: RefCell<Vec<(usize, Retained<McpPillButton>)>>,
    chk_shots_handoff: RefCell<Option<Retained<NSButton>>>,
    chk_shots_auto_ocr: RefCell<Option<Retained<NSButton>>>,
    shot_retention_btns: RefCell<Vec<(u32, Retained<McpPillButton>)>>,

    // Permissions tab controls
    perm_card_title_lbl: RefCell<Option<Retained<NSTextField>>>,
    perm_card_desc_lbl: RefCell<Option<Retained<NSTextField>>>,
    perm_refresh_btn: RefCell<Option<Retained<McpPillButton>>>,
    perm_ax_status_lbl: RefCell<Option<Retained<NSTextField>>>,
    perm_sr_status_lbl: RefCell<Option<Retained<NSTextField>>>,
    perm_auto_status_lbl: RefCell<Option<Retained<NSTextField>>>,
    perm_open_btns: RefCell<Vec<Retained<McpPillButton>>>,

    // Search & AI tab controls
    chk_sem_enabled: RefCell<Option<Retained<NSButton>>>,
    sem_http_btn: RefCell<Option<Retained<McpPillButton>>>,
    sem_apple_btn: RefCell<Option<Retained<McpPillButton>>>,
    sem_endpoint_field: RefCell<Option<Retained<NSTextField>>>,
    sem_model_field: RefCell<Option<Retained<NSTextField>>>,
    sem_feedback_lbl: RefCell<Option<Retained<NSTextField>>>,

    // MCP tab root scroll container & cards (for dynamic ON/OFF relayout)
    doc_view: RefCell<Option<Retained<McpFlippedView>>>,
    gateway_doc_view: RefCell<Option<Retained<McpFlippedView>>>,
    hero_card: RefCell<Option<Retained<McpFlippedView>>>,
    connect_card: RefCell<Option<Retained<McpFlippedView>>>,
    gateway_summary_card: RefCell<Option<Retained<McpFlippedView>>>,
    gateway_summary_lbl: RefCell<Option<Retained<NSTextField>>>,
    privacy_card: RefCell<Option<Retained<McpFlippedView>>>,
    capabilities_card: RefCell<Option<Retained<McpFlippedView>>>,
    audit_card: RefCell<Option<Retained<McpFlippedView>>>,

    // Card 1: Hero
    serve_toggle_btn: RefCell<Option<Retained<McpPillButton>>>,
    test_feedback_lbl: RefCell<Option<Retained<NSTextField>>>,

    // Card 2: Connect to Agent
    connect_hint_lbl: RefCell<Option<Retained<NSTextField>>>,
    connect_off_banner: RefCell<Option<Retained<McpFlippedView>>>,
    connect_on_body: RefCell<Option<Retained<McpFlippedView>>>,
    client_buttons: RefCell<Vec<(McpClientKind, Retained<McpPillButton>)>>,
    client_badge_box: RefCell<Option<Retained<McpFlippedView>>>,
    client_badge_lbl: RefCell<Option<Retained<NSTextField>>>,
    client_path_lbl: RefCell<Option<Retained<NSTextField>>>,
    install_remove_btn: RefCell<Option<Retained<McpPillButton>>>,
    copy_snippet_btn: RefCell<Option<Retained<McpPillButton>>>,
    client_toast_lbl: RefCell<Option<Retained<NSTextField>>>,
    client_instructions_lbl: RefCell<Option<Retained<NSTextField>>>,
    cli_row: RefCell<Option<Retained<McpFlippedView>>>,
    cli_cmd_lbl: RefCell<Option<Retained<NSTextField>>>,
    copy_cli_btn: RefCell<Option<Retained<McpPillButton>>>,
    snippet_scroll: RefCell<Option<Retained<NSScrollView>>>,
    snippet_text_view: RefCell<Option<Retained<NSTextView>>>,

    // Card 2.5: MCP Gateway · Clients × Services Matrix & Policy JSON Editor
    hero_auth_strip: RefCell<Option<AuthModeStripWidgets>>,
    gateway_auth_strip: RefCell<Option<AuthModeStripWidgets>>,
    active_auth_mode: Cell<AuthMode>,
    gateway_editor_mode: Cell<GatewayEditorMode>,
    policy_text_dirty: Cell<bool>,
    policy_programmatic_update: Cell<bool>,
    chk_gateway_enabled: RefCell<Option<Retained<NSButton>>>,
    gw_pill_hint_lbl: RefCell<Option<Retained<NSTextField>>>,
    gateway_toast_lbl: RefCell<Option<Retained<NSTextField>>>,
    gw_mode_matrix_btn: RefCell<Option<Retained<McpPillButton>>>,
    gw_mode_json_btn: RefCell<Option<Retained<McpPillButton>>>,
    gw_matrix_container: RefCell<Option<Retained<McpFlippedView>>>,
    gw_policy_container: RefCell<Option<Retained<McpFlippedView>>>,
    gw_policy_apply_btn: RefCell<Option<Retained<McpPillButton>>>,
    gw_policy_status_box: RefCell<Option<Retained<McpFlippedView>>>,
    gw_policy_status_lbl: RefCell<Option<Retained<NSTextField>>>,
    gw_policy_text_view: RefCell<Option<Retained<NSTextView>>>,
    gw_policy_diag_text_view: RefCell<Option<Retained<NSTextView>>>,
    selected_gateway_profile: RefCell<String>,
    gateway_mcp_jobs: RefCell<Vec<JobDef>>,
    gateway_last_render_key: RefCell<Option<GatewayRenderKey>>,
    gw_clients_count_lbl: RefCell<Option<Retained<NSTextField>>>,
    gw_clients_scroll: RefCell<Option<Retained<NSScrollView>>>,
    gw_clients_doc: RefCell<Option<Retained<McpFlippedView>>>,
    gw_client_row_views: RefCell<Vec<Retained<McpPillButton>>>,
    gw_new_client_field: RefCell<Option<Retained<NSTextField>>>,
    gw_remove_client_btn: RefCell<Option<Retained<McpPillButton>>>,
    gw_remove_hint_lbl: RefCell<Option<Retained<NSTextField>>>,
    gw_sel_icon_iv: RefCell<Option<Retained<NSImageView>>>,
    gw_sel_icon_emoji: RefCell<Option<Retained<NSTextField>>>,
    gw_sel_name_lbl: RefCell<Option<Retained<NSTextField>>>,
    gw_copy_setup_btn: RefCell<Option<Retained<McpPillButton>>>,
    chk_gw_client_enabled: RefCell<Option<Retained<NSButton>>>,
    chk_gw_client_native: RefCell<Option<Retained<NSButton>>>,
    chk_gw_client_gateway: RefCell<Option<Retained<NSButton>>>,
    chk_gw_all_services: RefCell<Option<Retained<NSButton>>>,
    gw_services_scroll: RefCell<Option<Retained<NSScrollView>>>,
    gw_services_doc: RefCell<Option<Retained<McpFlippedView>>>,
    gw_service_row_views: RefCell<Vec<Retained<McpFlippedView>>>,
    gw_service_checkboxes: RefCell<Vec<(String, Retained<NSButton>)>>,

    // Card 3: Privacy & Hygiene
    chk_respect_visibility: RefCell<Option<Retained<NSButton>>>,
    chk_strip_query: RefCell<Option<Retained<NSButton>>>,
    chk_include_urls: RefCell<Option<Retained<NSButton>>>,
    chk_exclude_safari: RefCell<Option<Retained<NSButton>>>,
    chk_redact_secrets: RefCell<Option<Retained<NSButton>>>,
    domains_field: RefCell<Option<Retained<NSTextField>>>,
    domains_feedback_lbl: RefCell<Option<Retained<NSTextField>>>,

    // Card 4: Exposed Capabilities
    chk_cap_activity: RefCell<Option<Retained<NSButton>>>,
    chk_cap_tasks: RefCell<Option<Retained<NSButton>>>,
    chk_cap_disk: RefCell<Option<Retained<NSButton>>>,
    chk_cap_focus: RefCell<Option<Retained<NSButton>>>,
    chk_cap_shots: RefCell<Option<Retained<NSButton>>>,
    chk_cap_clipboard: RefCell<Option<Retained<NSButton>>>,
    chk_cap_jobs_read: RefCell<Option<Retained<NSButton>>>,
    chk_cap_jobs_control: RefCell<Option<Retained<NSButton>>>,

    // Card 5: Audit Log
    audit_text_view: RefCell<Option<Retained<NSTextView>>>,
}

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = McpSettingsIvars]
    pub struct McpSettingsWindowController;

    unsafe impl NSObjectProtocol for McpSettingsWindowController {}

    impl McpSettingsWindowController {
        #[unsafe(method(onServeToggleClicked:))]
        fn on_serve_toggle_clicked(&self, _sender: Option<&NSObject>) {
            let next_cfg = {
                let mut cfg = self.ivars().config.borrow_mut();
                cfg.enabled = !cfg.enabled;
                cfg.clone()
            };
            self.ivars().serving.set(next_cfg.enabled);
            self.update_hero_and_connect_visibility(&next_cfg, next_cfg.enabled);
            if !next_cfg.enabled {
                self.set_test_feedback(
                    "Server stopped — turn ON Serve MCP to accept local agent connections.",
                    FeedbackTone::Muted,
                );
            } else {
                self.set_test_feedback(
                    "Serve MCP enabled — click Test MCP to verify local IPC.",
                    FeedbackTone::Muted,
                );
                self.refresh_selected_client(false);
            }
            self.emit_agent_config(next_cfg);
            self.refresh_audit_log();
        }

        #[unsafe(method(onTestMcpClicked:))]
        fn on_test_mcp_clicked(&self, _sender: Option<&NSObject>) {
            let res = (self.ivars().callbacks.on_test)();
            let (msg, is_ok) = format_test_feedback(&res);
            self.set_test_feedback(
                &msg,
                if is_ok {
                    FeedbackTone::Success
                } else {
                    FeedbackTone::Error
                },
            );
            self.refresh_audit_log();
        }

        #[unsafe(method(onSelectClientClicked:))]
        fn on_select_client_clicked(&self, sender: Option<&McpPillButton>) {
            let Some(btn) = sender else { return };
            let all = McpClientKind::all();
            let Some(&kind) = all.get(btn.tag_id()) else {
                return;
            };
            self.ivars().selected_client.set(kind);
            self.set_client_toast("", FeedbackTone::Muted);
            self.refresh_selected_client(true);
        }

        #[unsafe(method(onInstallOrRemoveClicked:))]
        fn on_install_or_remove_clicked(&self, _sender: Option<&NSObject>) {
            let (kind, connected, supports_auto) = {
                let st_ref = self.ivars().current_client_status.borrow();
                match st_ref.as_ref() {
                    Some(st) => (st.kind, st.connected, st.supports_auto_install),
                    None => return,
                }
            };
            if !supports_auto {
                return;
            }
            let res = if connected {
                mcp_clients::remove_client(kind)
            } else {
                mcp_clients::install_client(kind)
            };
            match res {
                Ok(msg) => {
                    let line = if msg.starts_with('✓') {
                        msg
                    } else {
                        format!("✓ {msg}")
                    };
                    self.set_client_toast(&line, FeedbackTone::Success);
                }
                Err(err) => {
                    self.set_client_toast(&format!("✗ {err}"), FeedbackTone::Error);
                }
            }
            self.refresh_selected_client(false);
        }

        #[unsafe(method(onCopySnippetClicked:))]
        fn on_copy_snippet_clicked(&self, _sender: Option<&NSObject>) {
            let snippet = {
                let st_ref = self.ivars().current_client_status.borrow();
                st_ref.as_ref().map(|s| s.snippet.clone())
            };
            let Some(snippet) = snippet else { return };
            copy_text_to_pasteboard(&snippet);
            if let Some(btn) = self.ivars().copy_snippet_btn.borrow().as_ref() {
                btn.set_label("✓ Copied");
            }
            if let Some(btn) = self.ivars().copy_cli_btn.borrow().as_ref() {
                btn.set_label("Copy CLI");
            }
            self.set_client_toast("✓ Copied setup snippet to clipboard", FeedbackTone::Success);
        }

        #[unsafe(method(onCopyCliClicked:))]
        fn on_copy_cli_clicked(&self, _sender: Option<&NSObject>) {
            let cli = {
                let st_ref = self.ivars().current_client_status.borrow();
                st_ref.as_ref().and_then(|s| s.cli_command.clone())
            };
            let Some(cli) = cli else { return };
            copy_text_to_pasteboard(&cli);
            if let Some(btn) = self.ivars().copy_cli_btn.borrow().as_ref() {
                btn.set_label("✓ Copied");
            }
            if let Some(btn) = self.ivars().copy_snippet_btn.borrow().as_ref() {
                btn.set_label("Copy Snippet");
            }
            self.set_client_toast("✓ Copied CLI command to clipboard", FeedbackTone::Success);
        }

        #[unsafe(method(onCheckboxToggled:))]
        fn on_checkbox_toggled(&self, _sender: Option<&NSObject>) {
            let next_cfg = {
                let mut cfg = self.ivars().config.borrow_mut();
                cfg.respect_agent_visibility =
                    checkbox_is_on(&self.ivars().chk_respect_visibility);
                cfg.strip_url_query_params = checkbox_is_on(&self.ivars().chk_strip_query);
                cfg.include_browser_urls = checkbox_is_on(&self.ivars().chk_include_urls);
                cfg.exclude_safari_tabs = checkbox_is_on(&self.ivars().chk_exclude_safari);
                cfg.redact_secrets = checkbox_is_on(&self.ivars().chk_redact_secrets);
                cfg.allow_activity_read = checkbox_is_on(&self.ivars().chk_cap_activity);
                cfg.allow_tasks_read = checkbox_is_on(&self.ivars().chk_cap_tasks);
                cfg.allow_disk_diagnostics = checkbox_is_on(&self.ivars().chk_cap_disk);
                cfg.allow_focus_actions = checkbox_is_on(&self.ivars().chk_cap_focus);
                cfg.allow_shots_read = checkbox_is_on(&self.ivars().chk_cap_shots);
                cfg.allow_clipboard_read = checkbox_is_on(&self.ivars().chk_cap_clipboard);
                cfg.allow_jobs_read = checkbox_is_on(&self.ivars().chk_cap_jobs_read);
                cfg.allow_jobs_control = checkbox_is_on(&self.ivars().chk_cap_jobs_control);
                cfg.clone()
            };
            self.emit_agent_config(next_cfg);
        }

        #[unsafe(method(onGatewayToggleChanged:))]
        fn on_gateway_toggle_changed(&self, _sender: Option<&NSObject>) {
            let enabled = checkbox_is_on(&self.ivars().chk_gateway_enabled);
            match self.commit_gateway_policy_mutation(|doc, _| {
                policy_set_gateway_enabled(doc, enabled);
                Ok(())
            }) {
                Ok(((), next_cfg, auth_mode)) => {
                    self.update_auth_mode_strips(auth_mode);
                    self.sync_gateway_controls(&next_cfg, false);
                    if self.ivars().gateway_editor_mode.get() == GatewayEditorMode::PolicyJson {
                        self.reload_policy_editor_buffer(&next_cfg, false);
                    }
                    let msg = if next_cfg.gateway_enabled {
                        "✓ MCP Gateway enabled & saved gateway-policy.json"
                    } else {
                        "MCP Gateway paused (fail-closed) & saved gateway-policy.json"
                    };
                    self.set_gateway_toast(
                        msg,
                        if next_cfg.gateway_enabled {
                            FeedbackTone::Success
                        } else {
                            FeedbackTone::Muted
                        },
                    );
                    self.emit_agent_config(next_cfg);
                }
                Err(err) => {
                    let prev = self.ivars().config.borrow().gateway_enabled;
                    set_checkbox(&self.ivars().chk_gateway_enabled, prev);
                    self.set_gateway_toast(&format!("✗ {err}"), FeedbackTone::Error);
                }
            }
        }

        #[unsafe(method(onGatewayModeClicked:))]
        fn on_gateway_mode_clicked(&self, sender: Option<&McpPillButton>) {
            let Some(btn) = sender else { return };
            let mode = if btn.tag_id() == 1 {
                GatewayEditorMode::PolicyJson
            } else {
                GatewayEditorMode::Matrix
            };
            self.set_gateway_editor_mode(mode);
        }

        #[unsafe(method(onGatewayPolicyTextChanged:))]
        fn on_gateway_policy_text_changed(&self, _note: Option<&NSNotification>) {
            if self.ivars().policy_programmatic_update.get() {
                return;
            }
            self.ivars().policy_text_dirty.set(true);
            self.validate_policy_editor_now();
        }

        #[unsafe(method(onGatewayPolicyApplyClicked:))]
        fn on_gateway_policy_apply_clicked(&self, _sender: Option<&NSObject>) {
            let raw = self
                .ivars()
                .gw_policy_text_view
                .borrow()
                .as_ref()
                .map(|tv| tv.string().to_string())
                .unwrap_or_default();
            let known_ids = self.known_mcp_service_ids(true);
            let report = gateway_policy::parse_and_validate_policy_text(&raw, &known_ids);
            self.apply_policy_validation_report(&report);
            let Some(doc) = report.document else {
                self.set_gateway_toast(
                    "✗ Fix policy validation errors before applying",
                    FeedbackTone::Error,
                );
                return;
            };
            if let Err(err) = gateway_policy::save_gateway_policy(&doc) {
                self.set_gateway_toast(&format!("✗ {err}"), FeedbackTone::Error);
                return;
            }
            let next_cfg = {
                let mut cfg = self.ivars().config.borrow_mut();
                doc.apply_to_agent_api_config(&mut cfg);
                cfg.clone()
            };
            self.ivars().policy_text_dirty.set(false);
            self.update_auth_mode_strips(doc.auth_mode);
            self.sync_gateway_controls(&next_cfg, true);
            self.emit_agent_config(next_cfg);
            self.set_gateway_toast(
                "✓ Saved gateway-policy.json & synced Clients × Services",
                FeedbackTone::Success,
            );
        }

        #[unsafe(method(onGatewayPolicyFormatClicked:))]
        fn on_gateway_policy_format_clicked(&self, _sender: Option<&NSObject>) {
            let raw = self
                .ivars()
                .gw_policy_text_view
                .borrow()
                .as_ref()
                .map(|tv| tv.string().to_string())
                .unwrap_or_default();
            let known_ids = self.known_mcp_service_ids(false);
            let report = gateway_policy::parse_and_validate_policy_text(&raw, &known_ids);
            let formatted = if let Some(ref doc) = report.document {
                gateway_policy::format_policy_pretty(doc)
            } else {
                match serde_json::from_str::<serde_json::Value>(&raw) {
                    Ok(val) => serde_json::to_string_pretty(&val)
                        .map(|mut s| {
                            s.push('\n');
                            s
                        })
                        .map_err(|e| format!("Failed to format JSON: {e}")),
                    Err(err) => Err(format!("Cannot format invalid JSON syntax: {err}")),
                }
            };
            match formatted {
                Ok(pretty) => {
                    self.set_policy_editor_text(&pretty);
                    self.validate_policy_editor_now();
                    self.set_gateway_toast("✓ Formatted policy JSON", FeedbackTone::Success);
                }
                Err(err) => {
                    self.apply_policy_validation_report(&report);
                    self.set_gateway_toast(&format!("✗ {err}"), FeedbackTone::Error);
                }
            }
        }

        #[unsafe(method(onGatewayPolicyReloadClicked:))]
        fn on_gateway_policy_reload_clicked(&self, _sender: Option<&NSObject>) {
            let cfg_snap = self.ivars().config.borrow().clone();
            self.reload_policy_editor_buffer(&cfg_snap, true);
            self.set_gateway_toast("✓ Reloaded effective policy", FeedbackTone::Success);
        }

        #[unsafe(method(onGatewayPolicyOpenFileClicked:))]
        fn on_gateway_policy_open_file_clicked(&self, _sender: Option<&NSObject>) {
            let path = gateway_policy::gateway_policy_path();
            if std::fs::symlink_metadata(&path).is_err() {
                let cfg_snap = self.ivars().config.borrow().clone();
                let doc = gateway_policy::load_effective_policy(&cfg_snap);
                if let Err(err) = gateway_policy::save_gateway_policy(&doc) {
                    self.set_gateway_toast(&format!("✗ {err}"), FeedbackTone::Error);
                    return;
                }
            }
            match reveal_file_in_finder(&path) {
                Ok(()) => self.set_gateway_toast(
                    "✓ Revealed gateway-policy.json in Finder",
                    FeedbackTone::Success,
                ),
                Err(err) => self.set_gateway_toast(&format!("✗ {err}"), FeedbackTone::Error),
            }
        }

        #[unsafe(method(onGatewayPolicyOpenSchemaClicked:))]
        fn on_gateway_policy_open_schema_clicked(&self, _sender: Option<&NSObject>) {
            match gateway_policy::ensure_schema_file_written() {
                Ok(schema_path) => match reveal_file_in_finder(&schema_path) {
                    Ok(()) => self.set_gateway_toast(
                        "✓ Revealed gateway-policy.schema.json in Finder",
                        FeedbackTone::Success,
                    ),
                    Err(err) => self.set_gateway_toast(&format!("✗ {err}"), FeedbackTone::Error),
                },
                Err(err) => self.set_gateway_toast(&format!("✗ {err}"), FeedbackTone::Error),
            }
        }

        #[unsafe(method(onGatewayClientRowClicked:))]
        fn on_gateway_client_row_clicked(&self, sender: Option<&McpPillButton>) {
            let Some(btn) = sender else { return };
            let idx = btn.tag_id();
            let (cfg_snap, target_name) = {
                let cfg = self.ivars().config.borrow();
                let name = cfg.agent_profiles.get(idx).map(|p| p.name.clone());
                (cfg.clone(), name)
            };
            let Some(name) = target_name else { return };
            *self.ivars().selected_gateway_profile.borrow_mut() = name;
            if let Some(copy_btn) = self.ivars().gw_copy_setup_btn.borrow().as_ref() {
                copy_btn.set_label("Copy Setup");
            }
            self.set_gateway_toast("", FeedbackTone::Muted);
            self.sync_gateway_controls(&cfg_snap, false);
        }

        #[unsafe(method(onGatewayAddClientClicked:))]
        fn on_gateway_add_client_clicked(&self, _sender: Option<&NSObject>) {
            let raw = self
                .ivars()
                .gw_new_client_field
                .borrow()
                .as_ref()
                .map(|f| f.stringValue().to_string())
                .unwrap_or_default();
            match self.commit_gateway_policy_mutation(|doc, _| policy_add_client(doc, &raw)) {
                Ok((slug, next_cfg, auth_mode)) => {
                    if let Some(f) = self.ivars().gw_new_client_field.borrow().as_ref() {
                        f.setStringValue(&NSString::from_str(""));
                    }
                    *self.ivars().selected_gateway_profile.borrow_mut() = slug.clone();
                    if let Some(copy_btn) = self.ivars().gw_copy_setup_btn.borrow().as_ref() {
                        copy_btn.set_label("Copy Setup");
                    }
                    self.update_auth_mode_strips(auth_mode);
                    self.sync_gateway_controls(&next_cfg, true);
                    self.set_gateway_toast(
                        &format!("✓ Added client '{slug}' & saved policy"),
                        FeedbackTone::Success,
                    );
                    self.emit_agent_config(next_cfg);
                }
                Err(err) => {
                    let cfg_snap = self.ivars().config.borrow().clone();
                    if let Some(slug) = slugify_client_name(&raw)
                        && cfg_snap
                            .agent_profiles
                            .iter()
                            .any(|p| p.name.trim().eq_ignore_ascii_case(&slug))
                    {
                        *self.ivars().selected_gateway_profile.borrow_mut() = slug;
                        self.sync_gateway_controls(&cfg_snap, false);
                    }
                    self.set_gateway_toast(&format!("✗ {err}"), FeedbackTone::Error);
                }
            }
        }

        #[unsafe(method(onGatewayRemoveClientClicked:))]
        fn on_gateway_remove_client_clicked(&self, _sender: Option<&NSObject>) {
            let selected = self.ivars().selected_gateway_profile.borrow().clone();
            match self
                .commit_gateway_policy_mutation(|doc, _| policy_remove_client(doc, &selected))
            {
                Ok((next_sel, next_cfg, auth_mode)) => {
                    *self.ivars().selected_gateway_profile.borrow_mut() = next_sel;
                    if let Some(copy_btn) = self.ivars().gw_copy_setup_btn.borrow().as_ref() {
                        copy_btn.set_label("Copy Setup");
                    }
                    self.update_auth_mode_strips(auth_mode);
                    self.sync_gateway_controls(&next_cfg, true);
                    self.set_gateway_toast(
                        &format!("Removed client '{selected}' & saved policy"),
                        FeedbackTone::Muted,
                    );
                    self.emit_agent_config(next_cfg);
                }
                Err(err) => {
                    self.set_gateway_toast(&format!("✗ {err}"), FeedbackTone::Error);
                }
            }
        }

        #[unsafe(method(onGatewayPickClientIconClicked:))]
        fn on_gateway_pick_client_icon_clicked(&self, _sender: Option<&NSObject>) {
            let selected = self.ivars().selected_gateway_profile.borrow().clone();
            let initial_path = {
                let cfg = self.ivars().config.borrow();
                cfg.agent_profiles
                    .iter()
                    .find(|p| p.name.trim().eq_ignore_ascii_case(&selected))
                    .and_then(|p| p.icon_path.clone())
            };
            let Some(chosen) = pick_local_icon_file(initial_path.as_deref()) else {
                return;
            };
            let raw_str = chosen.to_string_lossy().to_string();
            if let Err(err) = icons::validate_local_icon_path(&raw_str) {
                self.set_gateway_toast(&format!("✗ {err}"), FeedbackTone::Error);
                return;
            }
            let stored = compact_home_path(&chosen);
            match self.commit_gateway_policy_mutation(|doc, cfg| {
                policy_set_client_icon_path(doc, cfg, &selected, Some(stored), false);
                Ok(())
            }) {
                Ok(((), next_cfg, auth_mode)) => {
                    self.update_auth_mode_strips(auth_mode);
                    self.sync_gateway_controls(&next_cfg, true);
                    self.set_gateway_toast(
                        &format!("✓ Updated icon for '{selected}'"),
                        FeedbackTone::Success,
                    );
                    self.emit_agent_config(next_cfg);
                }
                Err(err) => {
                    self.set_gateway_toast(&format!("✗ {err}"), FeedbackTone::Error);
                }
            }
        }

        #[unsafe(method(onGatewayResetClientIconClicked:))]
        fn on_gateway_reset_client_icon_clicked(&self, _sender: Option<&NSObject>) {
            let selected = self.ivars().selected_gateway_profile.borrow().clone();
            match self.commit_gateway_policy_mutation(|doc, cfg| {
                policy_set_client_icon_path(doc, cfg, &selected, None, true);
                Ok(())
            }) {
                Ok(((), next_cfg, auth_mode)) => {
                    self.update_auth_mode_strips(auth_mode);
                    self.sync_gateway_controls(&next_cfg, true);
                    self.set_gateway_toast(
                        &format!("✓ Reset icon for '{selected}'"),
                        FeedbackTone::Success,
                    );
                    self.emit_agent_config(next_cfg);
                }
                Err(err) => {
                    self.set_gateway_toast(&format!("✗ {err}"), FeedbackTone::Error);
                }
            }
        }

        #[unsafe(method(onGatewayCopySetupClicked:))]
        fn on_gateway_copy_setup_clicked(&self, _sender: Option<&NSObject>) {
            let selected = self.ivars().selected_gateway_profile.borrow().clone();
            let cmd = format_profile_mcp_command(&selected);
            copy_text_to_pasteboard(&cmd);
            if let Some(btn) = self.ivars().gw_copy_setup_btn.borrow().as_ref() {
                btn.set_label("✓ Copied");
            }
            self.set_gateway_toast(
                &format!("✓ Copied setup command for '{selected}'"),
                FeedbackTone::Success,
            );
        }

        #[unsafe(method(onGatewayClientFlagToggled:))]
        fn on_gateway_client_flag_toggled(&self, _sender: Option<&NSObject>) {
            let selected = self.ivars().selected_gateway_profile.borrow().clone();
            let enabled = checkbox_is_on(&self.ivars().chk_gw_client_enabled);
            let allow_native = checkbox_is_on(&self.ivars().chk_gw_client_native);
            let allow_gw = checkbox_is_on(&self.ivars().chk_gw_client_gateway);
            match self.commit_gateway_policy_mutation(|doc, cfg| {
                policy_set_client_flags(doc, cfg, &selected, enabled, allow_native, allow_gw);
                Ok(())
            }) {
                Ok(((), next_cfg, auth_mode)) => {
                    self.update_auth_mode_strips(auth_mode);
                    self.sync_gateway_controls(&next_cfg, false);
                    self.emit_agent_config(next_cfg);
                }
                Err(err) => {
                    let prev_cfg = self.ivars().config.borrow().clone();
                    self.sync_gateway_controls(&prev_cfg, true);
                    self.set_gateway_toast(&format!("✗ {err}"), FeedbackTone::Error);
                }
            }
        }

        #[unsafe(method(onGatewayAllServicesToggled:))]
        fn on_gateway_all_services_toggled(&self, _sender: Option<&NSObject>) {
            let selected = self.ivars().selected_gateway_profile.borrow().clone();
            let all_checked = checkbox_is_on(&self.ivars().chk_gw_all_services);
            let mcp_jobs = self.ivars().gateway_mcp_jobs.borrow().clone();
            match self.commit_gateway_policy_mutation(|doc, cfg| {
                Ok(policy_set_all_services_mode(
                    doc,
                    cfg,
                    &selected,
                    all_checked,
                    &mcp_jobs,
                ))
            }) {
                Ok((toast, next_cfg, auth_mode)) => {
                    self.update_auth_mode_strips(auth_mode);
                    self.sync_gateway_controls(&next_cfg, false);
                    if let Some(msg) = toast {
                        self.set_gateway_toast(&msg, FeedbackTone::Muted);
                    }
                    self.emit_agent_config(next_cfg);
                }
                Err(err) => {
                    let prev_cfg = self.ivars().config.borrow().clone();
                    self.sync_gateway_controls(&prev_cfg, true);
                    self.set_gateway_toast(&format!("✗ {err}"), FeedbackTone::Error);
                }
            }
        }

        #[unsafe(method(onGatewayServiceCheckboxToggled:))]
        fn on_gateway_service_checkbox_toggled(&self, sender: Option<&NSButton>) {
            let Some(chk) = sender else { return };
            let idx = chk.tag() as usize;
            let checked = chk.state() == NSControlStateValueOn;
            let job_id = {
                let rows = self.ivars().gw_service_checkboxes.borrow();
                rows.get(idx).map(|(id, _)| id.clone())
            };
            let Some(job_id) = job_id else { return };
            let selected = self.ivars().selected_gateway_profile.borrow().clone();
            let mcp_jobs = self.ivars().gateway_mcp_jobs.borrow().clone();
            match self.commit_gateway_policy_mutation(|doc, cfg| {
                Ok(policy_toggle_service(
                    doc, cfg, &selected, &job_id, checked, &mcp_jobs,
                ))
            }) {
                Ok((toast, next_cfg, auth_mode)) => {
                    self.update_auth_mode_strips(auth_mode);
                    self.sync_gateway_controls(&next_cfg, false);
                    if let Some(msg) = toast {
                        self.set_gateway_toast(&msg, FeedbackTone::Muted);
                    }
                    self.emit_agent_config(next_cfg);
                }
                Err(err) => {
                    let prev_cfg = self.ivars().config.borrow().clone();
                    self.sync_gateway_controls(&prev_cfg, true);
                    self.set_gateway_toast(&format!("✗ {err}"), FeedbackTone::Error);
                }
            }
        }

        #[unsafe(method(onOpenGatewayTabClicked:))]
        fn on_open_gateway_tab_clicked(&self, _sender: Option<&NSObject>) {
            self.select_tab(SettingsTab::Gateway);
        }

        #[unsafe(method(onGatewayManageServicesClicked:))]
        fn on_gateway_manage_services_clicked(&self, _sender: Option<&NSObject>) {
            (self.ivars().callbacks.on_open_jobs_manager)(None);
        }

        #[unsafe(method(onGatewayEditServiceClicked:))]
        fn on_gateway_edit_service_clicked(&self, sender: Option<&McpPillButton>) {
            let Some(btn) = sender else { return };
            let idx = btn.tag_id();
            let job_id = {
                let rows = self.ivars().gw_service_checkboxes.borrow();
                rows.get(idx).map(|(id, _)| id.clone())
            };
            if let Some(id) = job_id {
                (self.ivars().callbacks.on_open_jobs_manager)(Some(id));
            }
        }

        #[unsafe(method(onSaveDomainsClicked:))]
        fn on_save_domains_clicked(&self, _sender: Option<&NSObject>) {
            let raw = self
                .ivars()
                .domains_field
                .borrow()
                .as_ref()
                .map(|f| f.stringValue().to_string())
                .unwrap_or_default();
            let parsed = parse_excluded_domains(&raw);
            let formatted = format_excluded_domains(&parsed);

            if let Some(f) = self.ivars().domains_field.borrow().as_ref() {
                f.setStringValue(&NSString::from_str(&formatted));
            }
            if let Some(lbl) = self.ivars().domains_feedback_lbl.borrow().as_ref() {
                let msg = format!(
                    "✓ Saved ({} {})",
                    parsed.len(),
                    if parsed.len() == 1 { "rule" } else { "rules" }
                );
                lbl.setStringValue(&NSString::from_str(&msg));
            }

            let next_cfg = {
                *self.ivars().last_synced_domains.borrow_mut() = parsed.clone();
                let mut cfg = self.ivars().config.borrow_mut();
                cfg.excluded_domains = parsed;
                cfg.clone()
            };
            self.emit_agent_config(next_cfg);
        }

        #[unsafe(method(onRefreshAuditClicked:))]
        fn on_refresh_audit_clicked(&self, _sender: Option<&NSObject>) {
            self.refresh_audit_log();
        }

        #[unsafe(method(onClearAuditClicked:))]
        fn on_clear_audit_clicked(&self, _sender: Option<&NSObject>) {
            (self.ivars().callbacks.on_clear_audit)();
            self.refresh_audit_log();
        }

        #[unsafe(method(onSidebarTabClicked:))]
        fn on_sidebar_tab_clicked(&self, sender: Option<&McpPillButton>) {
            let Some(btn) = sender else { return };
            let tab = SettingsTab::from_index(btn.tag_id());
            self.select_tab(tab);
        }

        #[unsafe(method(onSidebarMcpBadgeClicked:))]
        fn on_sidebar_mcp_badge_clicked(&self, _sender: Option<&NSObject>) {
            self.select_tab(SettingsTab::McpAgent);
        }

        #[unsafe(method(onGenLanguageClicked:))]
        fn on_gen_language_clicked(&self, sender: Option<&NSObject>) {
            let Some(sender_obj) = sender else { return };
            let sender_ptr = sender_obj as *const NSObject as *const AnyObject;
            let chosen_tag = self
                .ivars()
                .gen_lang_picker
                .borrow()
                .as_ref()
                .and_then(|handles| {
                    handles.buttons.iter().find_map(|(tag, btn)| {
                        if (Retained::as_ptr(btn) as *const AnyObject) == sender_ptr {
                            Some(*tag)
                        } else {
                            None
                        }
                    })
                });
            let Some(tag) = chosen_tag else { return };
            let pref = LanguagePref::from_tag(tag);
            if tachyon_i18n::set_and_save_pref(pref).is_err() {
                tachyon_i18n::set_current_pref(pref);
            }
            tachyon_i18n::broadcast_language_changed(pref);
            self.refresh_localized_labels();
            self.set_gen_feedback(match pref {
                LanguagePref::System => tachyon_i18n::tr(
                    "✓ Language set to System (shared across Tachyon Suite)",
                    "✓ 表示言語を「システム」に設定しました（Tachyon Suite 共通）",
                ),
                LanguagePref::En => tachyon_i18n::tr(
                    "✓ Language set to English (shared across Tachyon Suite)",
                    "✓ 表示言語を English に設定しました（Tachyon Suite 共通）",
                ),
                LanguagePref::Ja => tachyon_i18n::tr(
                    "✓ Language set to Japanese (shared across Tachyon Suite)",
                    "✓ 表示言語を日本語に設定しました（Tachyon Suite 共通）",
                ),
            });
            (self.ivars().callbacks.on_language_changed)();
        }

        #[unsafe(method(onGenHotkeyClicked:))]
        fn on_gen_hotkey_clicked(&self, sender: Option<&McpPillButton>) {
            let Some(btn) = sender else { return };
            let hotkey = if btn.tag_id() == 1 {
                "cmd+space"
            } else {
                "option+space"
            };
            let next = {
                let mut full = self.ivars().full_config.borrow_mut();
                full.launcher_hotkey = hotkey.to_string();
                full.clone()
            };
            self.sync_general_controls(&next);
            self.set_gen_feedback(if hotkey == "cmd+space" {
                "✓ Launcher shortcut set to ⌘Space"
            } else {
                "✓ Launcher shortcut set to ⌥Space"
            });
            (self.ivars().callbacks.on_apply_config)(next);
        }

        #[unsafe(method(onGenWindowHotkeysChanged:))]
        fn on_gen_window_hotkeys_changed(&self, _sender: Option<&NSObject>) {
            let enabled = checkbox_is_on(&self.ivars().chk_gen_window_hotkeys);
            let next = {
                let mut full = self.ivars().full_config.borrow_mut();
                full.enable_window_hotkeys = enabled;
                full.clone()
            };
            self.set_gen_feedback(if enabled {
                "✓ Window snapping hotkeys enabled"
            } else {
                "Window snapping hotkeys paused"
            });
            (self.ivars().callbacks.on_apply_config)(next);
        }

        #[unsafe(method(onGenResetTabsClicked:))]
        fn on_gen_reset_tabs_clicked(&self, _sender: Option<&NSObject>) {
            {
                let mut full = self.ivars().full_config.borrow_mut();
                full.tab_order.clear();
            }
            (self.ivars().callbacks.on_reset_tab_order)();
            let snap = self.ivars().full_config.borrow().clone();
            self.sync_general_controls(&snap);
            self.set_gen_feedback("✓ Reset tab order to default");
        }

        #[unsafe(method(onGenOpenScriptsClicked:))]
        fn on_gen_open_scripts_clicked(&self, _sender: Option<&NSObject>) {
            (self.ivars().callbacks.on_open_script_manager)();
        }

        #[unsafe(method(onGenOpenConfigClicked:))]
        fn on_gen_open_config_clicked(&self, _sender: Option<&NSObject>) {
            (self.ivars().callbacks.on_open_config_file)();
        }

        #[unsafe(method(onGenReloadClicked:))]
        fn on_gen_reload_clicked(&self, _sender: Option<&NSObject>) {
            (self.ivars().callbacks.on_reload_indexes)();
            self.set_gen_feedback("✓ Reloaded apps, scripts & config");
        }

        #[unsafe(method(onClipCheckboxChanged:))]
        fn on_clip_checkbox_changed(&self, _sender: Option<&NSObject>) {
            let next = {
                let mut full = self.ivars().full_config.borrow_mut();
                full.clipboard_auto_paste = checkbox_is_on(&self.ivars().chk_clip_auto_paste);
                full.capture_macos_handoff = checkbox_is_on(&self.ivars().chk_shots_handoff);
                full.auto_ocr_shots = checkbox_is_on(&self.ivars().chk_shots_auto_ocr);
                full.clone()
            };
            (self.ivars().callbacks.on_apply_config)(next);
        }

        #[unsafe(method(onClipLimitClicked:))]
        fn on_clip_limit_clicked(&self, sender: Option<&McpPillButton>) {
            let Some(btn) = sender else { return };
            let limit = btn.tag_id().max(50);
            let next = {
                let mut full = self.ivars().full_config.borrow_mut();
                full.clipboard_max_items = limit;
                full.clone()
            };
            self.sync_clipboard_controls(&next);
            (self.ivars().callbacks.on_apply_config)(next);
        }

        #[unsafe(method(onShotRetentionClicked:))]
        fn on_shot_retention_clicked(&self, sender: Option<&McpPillButton>) {
            let Some(btn) = sender else { return };
            let hours = btn.tag_id() as u32;
            let next = {
                let mut full = self.ivars().full_config.borrow_mut();
                full.screenshot_retention_hours = hours.max(6);
                full.clone()
            };
            self.sync_clipboard_controls(&next);
            (self.ivars().callbacks.on_apply_config)(next);
        }

        #[unsafe(method(onPermRefreshClicked:))]
        fn on_perm_refresh_clicked(&self, _sender: Option<&NSObject>) {
            self.sync_permissions_controls();
        }

        #[unsafe(method(onPermOpenPaneClicked:))]
        fn on_perm_open_pane_clicked(&self, sender: Option<&McpPillButton>) {
            let Some(btn) = sender else { return };
            let kind = match btn.tag_id() {
                0 => "accessibility",
                1 => "screen_recording",
                _ => "automation",
            };
            (self.ivars().callbacks.on_open_permission_pane)(kind);
        }

        #[unsafe(method(onSemToggleChanged:))]
        fn on_sem_toggle_changed(&self, _sender: Option<&NSObject>) {
            let enabled = checkbox_is_on(&self.ivars().chk_sem_enabled);
            let next = {
                let mut full = self.ivars().full_config.borrow_mut();
                full.semantic.enabled = enabled;
                full.clone()
            };
            self.set_sem_feedback(
                if enabled {
                    "✓ Local semantic boost enabled"
                } else {
                    "Local semantic boost disabled (0 MB idle)"
                },
                FeedbackTone::Success,
            );
            (self.ivars().callbacks.on_apply_config)(next);
        }

        #[unsafe(method(onSemProviderClicked:))]
        fn on_sem_provider_clicked(&self, sender: Option<&McpPillButton>) {
            let Some(btn) = sender else { return };
            let provider = if btn.tag_id() == 1 {
                "apple_nl"
            } else {
                "http"
            };
            let next = {
                let mut full = self.ivars().full_config.borrow_mut();
                full.semantic.provider = provider.to_string();
                full.clone()
            };
            self.sync_search_controls(&next, false);
            (self.ivars().callbacks.on_apply_config)(next);
        }

        #[unsafe(method(onSemSaveClicked:))]
        fn on_sem_save_clicked(&self, _sender: Option<&NSObject>) {
            let ep = self
                .ivars()
                .sem_endpoint_field
                .borrow()
                .as_ref()
                .map(|f| f.stringValue().to_string().trim().to_string())
                .unwrap_or_default();
            let model = self
                .ivars()
                .sem_model_field
                .borrow()
                .as_ref()
                .map(|f| f.stringValue().to_string().trim().to_string())
                .unwrap_or_default();
            if let Err(err) = policy::validate_loopback_endpoint(&ep) {
                self.set_sem_feedback(&format!("✗ {err}"), FeedbackTone::Error);
                return;
            }
            let next = {
                let mut full = self.ivars().full_config.borrow_mut();
                full.semantic.endpoint = ep;
                if !model.is_empty() {
                    full.semantic.model = model;
                }
                full.clone()
            };
            self.set_sem_feedback("✓ Saved loopback endpoint & model", FeedbackTone::Success);
            (self.ivars().callbacks.on_apply_config)(next);
        }
    }
);

#[derive(Clone, Copy)]
enum FeedbackTone {
    Muted,
    Success,
    Error,
}

impl McpSettingsWindowController {
    pub fn new(
        mtm: MainThreadMarker,
        cfg: &FeatherHubConfig,
        cbs: McpSettingsCallbacks,
    ) -> Retained<Self> {
        let vis = NSScreen::mainScreen(mtm)
            .map(|s| s.visibleFrame())
            .unwrap_or_else(|| CGRect::new(CGPoint::new(0.0, 0.0), CGSize::new(1512.0, 944.0)));
        let win_h = WIN_H.min((vis.size.height - 48.0).max(520.0));
        let rect = CGRect::new(
            CGPoint::new(
                vis.origin.x + (vis.size.width - WIN_W) * 0.5,
                vis.origin.y + (vis.size.height - win_h) * 0.5,
            ),
            CGSize::new(WIN_W, win_h),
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
        window.setTitle(&NSString::from_str(HubMsg::SettingsWindowTitle.t()));
        unsafe { window.setReleasedWhenClosed(false) };
        if let Some(dark) = NSAppearance::appearanceNamed(unsafe { NSAppearanceNameDarkAqua }) {
            window.setAppearance(Some(&dark));
        }
        window.setBackgroundColor(Some(&NSColor::colorWithSRGBRed_green_blue_alpha(
            0.067, 0.075, 0.098, 1.0,
        )));

        let default_client = McpClientKind::all()
            .first()
            .copied()
            .unwrap_or(McpClientKind::Antigravity);

        let this = mtm.alloc::<Self>().set_ivars(McpSettingsIvars {
            window,
            callbacks: cbs,
            full_config: RefCell::new(cfg.clone()),
            config: RefCell::new(cfg.agent_api.clone()),
            last_synced_domains: RefCell::new(cfg.agent_api.excluded_domains.clone()),
            serving: Cell::new(cfg.agent_api.enabled),
            active_tab: Cell::new(SettingsTab::General),
            selected_client: Cell::new(default_client),
            current_client_status: RefCell::new(None),
            brand_sub_lbl: RefCell::new(None),
            sidebar_buttons: RefCell::new(Vec::new()),
            sidebar_tab_labels: RefCell::new(Vec::new()),
            sidebar_mcp_badge: RefCell::new(None),
            tab_panes: RefCell::new(Vec::new()),
            gen_lang_picker: RefCell::new(None),
            gen_lang_title_lbl: RefCell::new(None),
            gen_lang_desc_lbl: RefCell::new(None),
            gen_shortcuts_title_lbl: RefCell::new(None),
            gen_hotkey_lbl: RefCell::new(None),
            gen_opt_space_btn: RefCell::new(None),
            gen_cmd_space_btn: RefCell::new(None),
            chk_gen_window_hotkeys: RefCell::new(None),
            gen_tab_order_title_lbl: RefCell::new(None),
            gen_tab_order_desc_lbl: RefCell::new(None),
            gen_tab_order_lbl: RefCell::new(None),
            gen_reset_tabs_btn: RefCell::new(None),
            gen_scripts_title_lbl: RefCell::new(None),
            gen_manage_scripts_btn: RefCell::new(None),
            gen_edit_config_btn: RefCell::new(None),
            gen_reload_btn: RefCell::new(None),
            gen_feedback_lbl: RefCell::new(None),
            chk_clip_auto_paste: RefCell::new(None),
            clip_limit_btns: RefCell::new(Vec::new()),
            chk_shots_handoff: RefCell::new(None),
            chk_shots_auto_ocr: RefCell::new(None),
            shot_retention_btns: RefCell::new(Vec::new()),
            perm_card_title_lbl: RefCell::new(None),
            perm_card_desc_lbl: RefCell::new(None),
            perm_refresh_btn: RefCell::new(None),
            perm_ax_status_lbl: RefCell::new(None),
            perm_sr_status_lbl: RefCell::new(None),
            perm_auto_status_lbl: RefCell::new(None),
            perm_open_btns: RefCell::new(Vec::new()),
            chk_sem_enabled: RefCell::new(None),
            sem_http_btn: RefCell::new(None),
            sem_apple_btn: RefCell::new(None),
            sem_endpoint_field: RefCell::new(None),
            sem_model_field: RefCell::new(None),
            sem_feedback_lbl: RefCell::new(None),
            doc_view: RefCell::new(None),
            gateway_doc_view: RefCell::new(None),
            hero_card: RefCell::new(None),
            connect_card: RefCell::new(None),
            gateway_summary_card: RefCell::new(None),
            gateway_summary_lbl: RefCell::new(None),
            privacy_card: RefCell::new(None),
            capabilities_card: RefCell::new(None),
            audit_card: RefCell::new(None),
            serve_toggle_btn: RefCell::new(None),
            test_feedback_lbl: RefCell::new(None),
            connect_hint_lbl: RefCell::new(None),
            connect_off_banner: RefCell::new(None),
            connect_on_body: RefCell::new(None),
            client_buttons: RefCell::new(Vec::new()),
            client_badge_box: RefCell::new(None),
            client_badge_lbl: RefCell::new(None),
            client_path_lbl: RefCell::new(None),
            install_remove_btn: RefCell::new(None),
            copy_snippet_btn: RefCell::new(None),
            client_toast_lbl: RefCell::new(None),
            client_instructions_lbl: RefCell::new(None),
            cli_row: RefCell::new(None),
            cli_cmd_lbl: RefCell::new(None),
            copy_cli_btn: RefCell::new(None),
            snippet_scroll: RefCell::new(None),
            snippet_text_view: RefCell::new(None),
            hero_auth_strip: RefCell::new(None),
            gateway_auth_strip: RefCell::new(None),
            active_auth_mode: Cell::new(AuthMode::UnixSocket),
            gateway_editor_mode: Cell::new(GatewayEditorMode::Matrix),
            policy_text_dirty: Cell::new(false),
            policy_programmatic_update: Cell::new(false),
            chk_gateway_enabled: RefCell::new(None),
            gw_pill_hint_lbl: RefCell::new(None),
            gateway_toast_lbl: RefCell::new(None),
            gw_mode_matrix_btn: RefCell::new(None),
            gw_mode_json_btn: RefCell::new(None),
            gw_matrix_container: RefCell::new(None),
            gw_policy_container: RefCell::new(None),
            gw_policy_apply_btn: RefCell::new(None),
            gw_policy_status_box: RefCell::new(None),
            gw_policy_status_lbl: RefCell::new(None),
            gw_policy_text_view: RefCell::new(None),
            gw_policy_diag_text_view: RefCell::new(None),
            selected_gateway_profile: RefCell::new(
                cfg.agent_api
                    .agent_profiles
                    .first()
                    .map(|p| p.name.clone())
                    .unwrap_or_else(|| "default".to_string()),
            ),
            gateway_mcp_jobs: RefCell::new(Vec::new()),
            gateway_last_render_key: RefCell::new(None),
            gw_clients_count_lbl: RefCell::new(None),
            gw_clients_scroll: RefCell::new(None),
            gw_clients_doc: RefCell::new(None),
            gw_client_row_views: RefCell::new(Vec::new()),
            gw_new_client_field: RefCell::new(None),
            gw_remove_client_btn: RefCell::new(None),
            gw_remove_hint_lbl: RefCell::new(None),
            gw_sel_icon_iv: RefCell::new(None),
            gw_sel_icon_emoji: RefCell::new(None),
            gw_sel_name_lbl: RefCell::new(None),
            gw_copy_setup_btn: RefCell::new(None),
            chk_gw_client_enabled: RefCell::new(None),
            chk_gw_client_native: RefCell::new(None),
            chk_gw_client_gateway: RefCell::new(None),
            chk_gw_all_services: RefCell::new(None),
            gw_services_scroll: RefCell::new(None),
            gw_services_doc: RefCell::new(None),
            gw_service_row_views: RefCell::new(Vec::new()),
            gw_service_checkboxes: RefCell::new(Vec::new()),
            chk_respect_visibility: RefCell::new(None),
            chk_strip_query: RefCell::new(None),
            chk_include_urls: RefCell::new(None),
            chk_exclude_safari: RefCell::new(None),
            chk_redact_secrets: RefCell::new(None),
            domains_field: RefCell::new(None),
            domains_feedback_lbl: RefCell::new(None),
            chk_cap_activity: RefCell::new(None),
            chk_cap_tasks: RefCell::new(None),
            chk_cap_disk: RefCell::new(None),
            chk_cap_focus: RefCell::new(None),
            chk_cap_shots: RefCell::new(None),
            chk_cap_clipboard: RefCell::new(None),
            chk_cap_jobs_read: RefCell::new(None),
            chk_cap_jobs_control: RefCell::new(None),
            audit_text_view: RefCell::new(None),
        });
        let ctrl: Retained<Self> = unsafe { msg_send![super(this), init] };
        ctrl.build_ui(mtm, win_h);
        ctrl.sync_full_config(cfg, cfg.agent_api.enabled, true);
        ctrl.select_tab(SettingsTab::General);
        ctrl.refresh_selected_client(true);
        ctrl
    }

    pub fn show_tab(
        &self,
        mtm: MainThreadMarker,
        tab: Option<SettingsTab>,
        cfg: &FeatherHubConfig,
        serving: bool,
    ) {
        let was_visible = self.ivars().window.isVisible();
        let _ = tachyon_i18n::init_from_disk();
        *self.ivars().gateway_last_render_key.borrow_mut() = None;
        if !was_visible {
            self.ivars().policy_text_dirty.set(false);
        }
        self.sync_full_config(cfg, serving, true);
        self.refresh_localized_labels();
        self.set_client_toast("", FeedbackTone::Muted);
        self.set_gateway_toast("", FeedbackTone::Muted);
        if let Some(copy_btn) = self.ivars().gw_copy_setup_btn.borrow().as_ref() {
            copy_btn.set_label("Copy Setup");
        }
        if let Some(lbl) = self.ivars().domains_feedback_lbl.borrow().as_ref() {
            lbl.setStringValue(&NSString::from_str(""));
        }
        self.set_gen_feedback("");
        self.set_sem_feedback("", FeedbackTone::Muted);
        self.refresh_selected_client(true);
        self.refresh_audit_log();
        if let Some(t) = tab {
            self.select_tab(t);
        } else {
            self.select_tab(self.ivars().active_tab.get());
        }
        if !was_visible {
            if let Some(doc) = self.ivars().doc_view.borrow().as_ref() {
                doc.scrollPoint(CGPoint::new(0.0, 0.0));
            }
            if let Some(gdoc) = self.ivars().gateway_doc_view.borrow().as_ref() {
                gdoc.scrollPoint(CGPoint::new(0.0, 0.0));
            }
        }
        self.ivars().window.makeKeyAndOrderFront(None);
        NSApplication::sharedApplication(mtm).activate();
    }

    pub fn refresh_status(&self, cfg: &FeatherHubConfig, serving: bool) {
        self.sync_full_config(cfg, serving, false);
        self.refresh_selected_client(false);
        self.refresh_audit_log();
    }

    fn emit_agent_config(&self, next_agent: AgentApiConfig) {
        let full = {
            let mut f = self.ivars().full_config.borrow_mut();
            f.agent_api = next_agent;
            f.clone()
        };
        (self.ivars().callbacks.on_apply_config)(full);
    }

    fn select_tab(&self, tab: SettingsTab) {
        self.ivars().active_tab.set(tab);
        for (t, btn) in self.ivars().sidebar_buttons.borrow().iter() {
            btn.set_style(if *t == tab {
                PillStyle::Selected
            } else {
                PillStyle::SidebarIdle
            });
        }
        for (t, pane) in self.ivars().tab_panes.borrow().iter() {
            pane.setHidden(*t != tab);
        }
        if tab == SettingsTab::Permissions {
            self.sync_permissions_controls();
        } else if tab == SettingsTab::Gateway {
            let cfg_snap = self.ivars().config.borrow().clone();
            self.sync_gateway_controls(&cfg_snap, true);
            if self.ivars().gateway_editor_mode.get() == GatewayEditorMode::PolicyJson {
                if !self.ivars().policy_text_dirty.get() {
                    self.reload_policy_editor_buffer(&cfg_snap, true);
                } else {
                    self.validate_policy_editor_now();
                }
            }
        } else if tab == SettingsTab::McpAgent {
            let cfg_snap = self.ivars().config.borrow().clone();
            self.sync_gateway_controls(&cfg_snap, false);
            self.refresh_selected_client(false);
            self.refresh_audit_log();
        }
    }

    fn commit_gateway_policy_mutation<F, T>(
        &self,
        mutate: F,
    ) -> Result<(T, AgentApiConfig, AuthMode), String>
    where
        F: FnOnce(&mut GatewayPolicyDocument, &AgentApiConfig) -> Result<T, String>,
    {
        let current_cfg = self.ivars().config.borrow().clone();
        let mut doc = gateway_policy::load_effective_policy(&current_cfg);
        let out = mutate(&mut doc, &current_cfg)?;
        gateway_policy::save_gateway_policy(&doc)?;
        let next_cfg = {
            let mut cfg = self.ivars().config.borrow_mut();
            doc.apply_to_agent_api_config(&mut cfg);
            cfg.clone()
        };
        self.ivars().policy_text_dirty.set(false);
        let auth_mode = doc.auth_mode;
        Ok((out, next_cfg, auth_mode))
    }

    fn known_mcp_service_ids(&self, refresh_from_disk: bool) -> Vec<String> {
        if refresh_from_disk {
            let mcp_jobs: Vec<JobDef> = jobs::load_declarative_jobs()
                .into_iter()
                .filter(|j| j.kind == JobKind::Mcp)
                .collect();
            let ids: Vec<String> = mcp_jobs.iter().map(|j| j.id.clone()).collect();
            *self.ivars().gateway_mcp_jobs.borrow_mut() = mcp_jobs;
            ids
        } else {
            self.ivars()
                .gateway_mcp_jobs
                .borrow()
                .iter()
                .map(|j| j.id.clone())
                .collect()
        }
    }

    fn set_gateway_editor_mode(&self, mode: GatewayEditorMode) {
        self.ivars().gateway_editor_mode.set(mode);
        let is_json = mode == GatewayEditorMode::PolicyJson;
        if let Some(btn) = self.ivars().gw_mode_matrix_btn.borrow().as_ref() {
            btn.set_style(if !is_json {
                PillStyle::Selected
            } else {
                PillStyle::SidebarIdle
            });
        }
        if let Some(btn) = self.ivars().gw_mode_json_btn.borrow().as_ref() {
            btn.set_style(if is_json {
                PillStyle::Selected
            } else {
                PillStyle::SidebarIdle
            });
        }
        if let Some(matrix) = self.ivars().gw_matrix_container.borrow().as_ref() {
            matrix.setHidden(is_json);
        }
        if let Some(policy) = self.ivars().gw_policy_container.borrow().as_ref() {
            policy.setHidden(!is_json);
        }
        if is_json {
            let cfg_snap = self.ivars().config.borrow().clone();
            let is_empty = self
                .ivars()
                .gw_policy_text_view
                .borrow()
                .as_ref()
                .map(|tv| tv.string().to_string().trim().is_empty())
                .unwrap_or(true);
            if !self.ivars().policy_text_dirty.get() || is_empty {
                self.reload_policy_editor_buffer(&cfg_snap, true);
            } else {
                let _ = self.known_mcp_service_ids(true);
                self.validate_policy_editor_now();
            }
        } else {
            let cfg_snap = self.ivars().config.borrow().clone();
            self.sync_gateway_controls(&cfg_snap, false);
        }
    }

    fn set_policy_editor_text(&self, text: &str) {
        self.ivars().policy_programmatic_update.set(true);
        if let Some(tv) = self.ivars().gw_policy_text_view.borrow().as_ref() {
            tv.setString(&NSString::from_str(text));
            tv.scrollPoint(CGPoint::new(0.0, 0.0));
        }
        self.ivars().policy_programmatic_update.set(false);
    }

    fn reload_policy_editor_buffer(&self, cfg: &AgentApiConfig, refresh_jobs: bool) {
        let _ = self.known_mcp_service_ids(refresh_jobs);
        let doc = gateway_policy::load_effective_policy(cfg);
        self.update_auth_mode_strips(doc.auth_mode);
        let rendered = gateway_policy::format_policy_pretty(&doc)
            .unwrap_or_else(|e| format!("{{\n  \"_error\": \"{e}\"\n}}\n"));
        self.set_policy_editor_text(&rendered);
        self.ivars().policy_text_dirty.set(false);
        self.validate_policy_editor_now();
    }

    fn validate_policy_editor_now(&self) {
        let raw = self
            .ivars()
            .gw_policy_text_view
            .borrow()
            .as_ref()
            .map(|tv| tv.string().to_string())
            .unwrap_or_default();
        let known_ids = self.known_mcp_service_ids(false);
        let report = gateway_policy::parse_and_validate_policy_text(&raw, &known_ids);
        self.apply_policy_validation_report(&report);
    }

    fn apply_policy_validation_report(&self, report: &PolicyValidationReport) {
        let (status_text, status_tone) = format_policy_status_strip(report);
        let (bg, bd, fg) = match status_tone {
            PolicyStatusTone::Valid => (
                NSColor::colorWithSRGBRed_green_blue_alpha(0.10, 0.68, 0.46, 0.16),
                NSColor::colorWithSRGBRed_green_blue_alpha(0.32, 0.92, 0.68, 0.44),
                NSColor::colorWithSRGBRed_green_blue_alpha(0.46, 0.98, 0.76, 1.0),
            ),
            PolicyStatusTone::Warning => (
                NSColor::colorWithSRGBRed_green_blue_alpha(0.95, 0.66, 0.18, 0.16),
                NSColor::colorWithSRGBRed_green_blue_alpha(1.0, 0.80, 0.34, 0.48),
                NSColor::colorWithSRGBRed_green_blue_alpha(1.0, 0.88, 0.50, 1.0),
            ),
            PolicyStatusTone::Error => (
                NSColor::colorWithSRGBRed_green_blue_alpha(0.92, 0.28, 0.32, 0.18),
                NSColor::colorWithSRGBRed_green_blue_alpha(1.0, 0.46, 0.48, 0.50),
                NSColor::colorWithSRGBRed_green_blue_alpha(1.0, 0.66, 0.66, 1.0),
            ),
        };

        if let Some(box_v) = self.ivars().gw_policy_status_box.borrow().as_ref()
            && let Some(l) = box_v.layer()
        {
            CATransaction::begin();
            CATransaction::setDisableActions(true);
            let bg_cg = bg.CGColor();
            let bd_cg = bd.CGColor();
            l.setBackgroundColor(Some(&bg_cg));
            l.setBorderColor(Some(&bd_cg));
            CATransaction::commit();
        }
        if let Some(lbl) = self.ivars().gw_policy_status_lbl.borrow().as_ref() {
            lbl.setStringValue(&NSString::from_str(&status_text));
            lbl.setTextColor(Some(&fg));
        }

        if let Some(btn) = self.ivars().gw_policy_apply_btn.borrow().as_ref() {
            if report.valid {
                btn.set_enabled_with_style(true, PillStyle::Emerald);
                btn.setToolTip(Some(&NSString::from_str(
                    "Save gateway-policy.json (0600) and sync Clients × Services",
                )));
            } else {
                btn.set_enabled_with_style(false, PillStyle::Muted);
                btn.setToolTip(Some(&NSString::from_str(
                    "Fix all policy syntax & semantic errors before applying",
                )));
            }
        }

        let diag_text = format_policy_diagnostics(report);
        let diag_color = match status_tone {
            PolicyStatusTone::Valid => {
                NSColor::colorWithSRGBRed_green_blue_alpha(0.48, 0.94, 0.76, 0.90)
            }
            PolicyStatusTone::Warning => {
                NSColor::colorWithSRGBRed_green_blue_alpha(1.0, 0.86, 0.48, 0.95)
            }
            PolicyStatusTone::Error => {
                NSColor::colorWithSRGBRed_green_blue_alpha(1.0, 0.64, 0.62, 0.96)
            }
        };
        if let Some(tv) = self.ivars().gw_policy_diag_text_view.borrow().as_ref() {
            tv.setTextColor(Some(&diag_color));
            tv.setString(&NSString::from_str(&diag_text));
            tv.scrollPoint(CGPoint::new(0.0, 0.0));
        }
    }

    fn update_auth_mode_strips(&self, mode: AuthMode) {
        self.ivars().active_auth_mode.set(mode);
        if let Some(strip) = self.ivars().hero_auth_strip.borrow().as_ref() {
            apply_auth_mode_to_strip(strip, mode);
        }
        if let Some(strip) = self.ivars().gateway_auth_strip.borrow().as_ref() {
            apply_auth_mode_to_strip(strip, mode);
        }
    }

    fn sync_full_config(&self, cfg: &FeatherHubConfig, serving: bool, force_fields: bool) {
        *self.ivars().full_config.borrow_mut() = cfg.clone();
        self.sync_all_controls(&cfg.agent_api, serving, force_fields);
        self.sync_general_controls(cfg);
        self.sync_clipboard_controls(cfg);
        self.sync_permissions_controls();
        self.sync_search_controls(cfg, force_fields);
        self.update_sidebar_mcp_badge(&cfg.agent_api, serving);
    }

    fn update_sidebar_mcp_badge(&self, cfg: &AgentApiConfig, serving: bool) {
        if let Some(badge) = self.ivars().sidebar_mcp_badge.borrow().as_ref() {
            if serving {
                badge.set_label_and_style("● MCP Serving", PillStyle::Emerald);
            } else if cfg.enabled {
                badge.set_label_and_style("◌ MCP Starting", PillStyle::Amber);
            } else {
                badge.set_label_and_style("○ MCP Stopped", PillStyle::Muted);
            }
        }
    }

    fn set_gen_feedback(&self, msg: &str) {
        if let Some(lbl) = self.ivars().gen_feedback_lbl.borrow().as_ref() {
            lbl.setStringValue(&NSString::from_str(msg));
        }
    }

    fn set_sem_feedback(&self, msg: &str, tone: FeedbackTone) {
        if let Some(lbl) = self.ivars().sem_feedback_lbl.borrow().as_ref() {
            lbl.setStringValue(&NSString::from_str(msg));
            let color = match tone {
                FeedbackTone::Muted => NSColor::colorWithCalibratedWhite_alpha(1.0, 0.56),
                FeedbackTone::Success => {
                    NSColor::colorWithSRGBRed_green_blue_alpha(0.36, 0.94, 0.72, 0.98)
                }
                FeedbackTone::Error => {
                    NSColor::colorWithSRGBRed_green_blue_alpha(1.0, 0.52, 0.50, 0.98)
                }
            };
            lbl.setTextColor(Some(&color));
        }
    }

    fn refresh_localized_labels(&self) {
        self.ivars()
            .window
            .setTitle(&NSString::from_str(HubMsg::SettingsWindowTitle.t()));
        if let Some(lbl) = self.ivars().brand_sub_lbl.borrow().as_ref() {
            lbl.setStringValue(&NSString::from_str(HubMsg::SettingsBrandSub.t()));
        }
        for (tab, lbl) in self.ivars().sidebar_tab_labels.borrow().iter() {
            lbl.setStringValue(&NSString::from_str(tab.label()));
        }
        if let Some(picker) = self.ivars().gen_lang_picker.borrow().as_ref() {
            let options = tachyon_i18n::language_picker_options();
            for ((tag, btn), (_, label)) in picker.buttons.iter().zip(options.iter()) {
                btn.set_label(label);
                let _ = tag;
            }
            picker.set_selected(tachyon_i18n::current_pref().as_tag());
        }
        if let Some(lbl) = self.ivars().gen_lang_title_lbl.borrow().as_ref() {
            lbl.setStringValue(&NSString::from_str(HubMsg::LanguageCardTitle.t()));
        }
        if let Some(lbl) = self.ivars().gen_lang_desc_lbl.borrow().as_ref() {
            lbl.setStringValue(&NSString::from_str(HubMsg::LanguageCardDesc.t()));
        }
        if let Some(lbl) = self.ivars().gen_shortcuts_title_lbl.borrow().as_ref() {
            lbl.setStringValue(&NSString::from_str(HubMsg::GenShortcutsTitle.t()));
        }
        if let Some(lbl) = self.ivars().gen_hotkey_lbl.borrow().as_ref() {
            lbl.setStringValue(&NSString::from_str(HubMsg::GenHotkeyLabel.t()));
        }
        if let Some(chk) = self.ivars().chk_gen_window_hotkeys.borrow().as_ref() {
            chk.setTitle(&NSString::from_str(HubMsg::GenWindowHotkeysCheck.t()));
        }
        if let Some(lbl) = self.ivars().gen_tab_order_title_lbl.borrow().as_ref() {
            lbl.setStringValue(&NSString::from_str(HubMsg::GenTabOrderTitle.t()));
        }
        if let Some(lbl) = self.ivars().gen_tab_order_desc_lbl.borrow().as_ref() {
            lbl.setStringValue(&NSString::from_str(HubMsg::GenTabOrderDesc.t()));
        }
        if let Some(btn) = self.ivars().gen_reset_tabs_btn.borrow().as_ref() {
            btn.set_label(HubMsg::GenResetTabOrderBtn.t());
        }
        if let Some(lbl) = self.ivars().gen_scripts_title_lbl.borrow().as_ref() {
            lbl.setStringValue(&NSString::from_str(HubMsg::GenScriptsConfigTitle.t()));
        }
        if let Some(btn) = self.ivars().gen_manage_scripts_btn.borrow().as_ref() {
            btn.set_label(HubMsg::GenManageScriptsBtn.t());
        }
        if let Some(btn) = self.ivars().gen_edit_config_btn.borrow().as_ref() {
            btn.set_label(HubMsg::GenEditConfigBtn.t());
        }
        if let Some(btn) = self.ivars().gen_reload_btn.borrow().as_ref() {
            btn.set_label(HubMsg::GenReloadBtn.t());
        }
        if let Some(lbl) = self.ivars().perm_card_title_lbl.borrow().as_ref() {
            lbl.setStringValue(&NSString::from_str(HubMsg::PermsCardTitle.t()));
        }
        if let Some(lbl) = self.ivars().perm_card_desc_lbl.borrow().as_ref() {
            lbl.setStringValue(&NSString::from_str(HubMsg::PermsCardDesc.t()));
        }
        if let Some(btn) = self.ivars().perm_refresh_btn.borrow().as_ref() {
            btn.set_label(HubMsg::PermsRefreshBtn.t());
        }
        if let Some(lbl) = self.ivars().perm_auto_status_lbl.borrow().as_ref() {
            lbl.setStringValue(&NSString::from_str(HubMsg::PermsOptional.t()));
        }
        for btn in self.ivars().perm_open_btns.borrow().iter() {
            btn.set_label(HubMsg::PermsOpenSettingsBtn.t());
        }
        self.sync_permissions_controls();
    }

    fn sync_general_controls(&self, cfg: &FeatherHubConfig) {
        if let Some(picker) = self.ivars().gen_lang_picker.borrow().as_ref() {
            picker.set_selected(tachyon_i18n::current_pref().as_tag());
        }
        let is_cmd = cfg.launcher_hotkey == "cmd+space";
        if let Some(b) = self.ivars().gen_opt_space_btn.borrow().as_ref() {
            b.set_style(if !is_cmd {
                PillStyle::Selected
            } else {
                PillStyle::Neutral
            });
        }
        if let Some(b) = self.ivars().gen_cmd_space_btn.borrow().as_ref() {
            b.set_style(if is_cmd {
                PillStyle::Selected
            } else {
                PillStyle::Neutral
            });
        }
        set_checkbox(&self.ivars().chk_gen_window_hotkeys, cfg.enable_window_hotkeys);
        if let Some(lbl) = self.ivars().gen_tab_order_lbl.borrow().as_ref() {
            let domains: Vec<&str> = TopDomain::resolved_domains(&cfg.tab_order)
                .into_iter()
                .map(|d| d.label())
                .collect();
            lbl.setStringValue(&NSString::from_str(&domains.join("  ›  ")));
        }
    }

    fn sync_clipboard_controls(&self, cfg: &FeatherHubConfig) {
        set_checkbox(&self.ivars().chk_clip_auto_paste, cfg.clipboard_auto_paste);
        for (limit, btn) in self.ivars().clip_limit_btns.borrow().iter() {
            btn.set_style(if *limit == cfg.clipboard_max_items {
                PillStyle::Selected
            } else {
                PillStyle::Neutral
            });
        }
        set_checkbox(&self.ivars().chk_shots_handoff, cfg.capture_macos_handoff);
        set_checkbox(&self.ivars().chk_shots_auto_ocr, cfg.auto_ocr_shots);
        for (hours, btn) in self.ivars().shot_retention_btns.borrow().iter() {
            btn.set_style(if *hours == cfg.screenshot_retention_hours {
                PillStyle::Selected
            } else {
                PillStyle::Neutral
            });
        }
    }

    fn sync_permissions_controls(&self) {
        let ax_ok = window_mgr::is_accessibility_trusted();
        let sr_ok = window_mgr::is_screen_recording_granted();
        if let Some(lbl) = self.ivars().perm_ax_status_lbl.borrow().as_ref() {
            lbl.setStringValue(&NSString::from_str(if ax_ok {
                HubMsg::PermsGranted.t()
            } else {
                HubMsg::PermsNotGranted.t()
            }));
            let c = if ax_ok {
                tokens::accent_green()
            } else {
                tokens::accent_amber()
            };
            lbl.setTextColor(Some(&c));
        }
        if let Some(lbl) = self.ivars().perm_sr_status_lbl.borrow().as_ref() {
            lbl.setStringValue(&NSString::from_str(if sr_ok {
                HubMsg::PermsGranted.t()
            } else {
                HubMsg::PermsNotGranted.t()
            }));
            let c = if sr_ok {
                tokens::accent_green()
            } else {
                tokens::accent_amber()
            };
            lbl.setTextColor(Some(&c));
        }
    }

    fn sync_search_controls(&self, cfg: &FeatherHubConfig, force_fields: bool) {
        set_checkbox(&self.ivars().chk_sem_enabled, cfg.semantic.enabled);
        let is_apple = cfg.semantic.provider.eq_ignore_ascii_case("apple_nl");
        if let Some(b) = self.ivars().sem_http_btn.borrow().as_ref() {
            b.set_style(if !is_apple {
                PillStyle::Selected
            } else {
                PillStyle::Neutral
            });
        }
        if let Some(b) = self.ivars().sem_apple_btn.borrow().as_ref() {
            b.set_style(if is_apple {
                PillStyle::Selected
            } else {
                PillStyle::Neutral
            });
        }
        if force_fields {
            if let Some(f) = self.ivars().sem_endpoint_field.borrow().as_ref() {
                f.setStringValue(&NSString::from_str(&cfg.semantic.endpoint));
            }
            if let Some(f) = self.ivars().sem_model_field.borrow().as_ref() {
                f.setStringValue(&NSString::from_str(&cfg.semantic.model));
            }
        }
    }

    // ========================================================================
    // UI Construction
    // ========================================================================

    fn build_ui(&self, mtm: MainThreadMarker, win_h: f64) {
        let root = McpFlippedView::new(
            mtm,
            CGRect::new(CGPoint::new(0.0, 0.0), CGSize::new(WIN_W, win_h)),
        );

        // Left category sidebar (AgentMixer / macOS Settings aesthetic)
        let sidebar = McpFlippedView::new(
            mtm,
            CGRect::new(CGPoint::new(0.0, 0.0), CGSize::new(SIDEBAR_W, win_h)),
        );
        sidebar.setWantsLayer(true);
        if let Some(l) = sidebar.layer() {
            let bg = NSColor::colorWithSRGBRed_green_blue_alpha(0.048, 0.054, 0.074, 1.0).CGColor();
            l.setBackgroundColor(Some(&bg));
        }

        let brand = make_label(
            mtm,
            "TachyonHub",
            CGRect::new(CGPoint::new(16.0, 18.0), CGSize::new(SIDEBAR_W - 32.0, 20.0)),
            NSFont::systemFontOfSize_weight(15.0, 0.38),
            tokens::text_primary(),
        );
        sidebar.addSubview(&brand);

        let brand_sub = make_label(
            mtm,
            HubMsg::SettingsBrandSub.t(),
            CGRect::new(CGPoint::new(16.0, 39.0), CGSize::new(SIDEBAR_W - 32.0, 14.0)),
            NSFont::systemFontOfSize(10.5),
            tokens::text_muted(),
        );
        sidebar.addSubview(&brand_sub);
        *self.ivars().brand_sub_lbl.borrow_mut() = Some(brand_sub);

        let mcp_badge = McpPillButton::new(
            mtm,
            CGRect::new(CGPoint::new(14.0, 62.0), CGSize::new(SIDEBAR_W - 28.0, 24.0)),
            "● MCP Serving",
            PillStyle::Emerald,
            12.0,
            10.5,
            0.3,
            0,
            self,
            sel!(onSidebarMcpBadgeClicked:),
        );
        sidebar.addSubview(&mcp_badge);
        *self.ivars().sidebar_mcp_badge.borrow_mut() = Some(mcp_badge);

        let s_div = make_divider(
            mtm,
            CGRect::new(CGPoint::new(14.0, 98.0), CGSize::new(SIDEBAR_W - 28.0, 0.75)),
        );
        sidebar.addSubview(&s_div);

        let mut sb_btns: Vec<(SettingsTab, Retained<McpPillButton>)> = Vec::new();
        let mut sb_lbls: Vec<(SettingsTab, Retained<NSTextField>)> = Vec::new();
        let mut sy = 110.0;
        for &tab in SettingsTab::all() {
            let btn = McpPillButton::new(
                mtm,
                CGRect::new(CGPoint::new(12.0, sy), CGSize::new(SIDEBAR_W - 24.0, 34.0)),
                "",
                PillStyle::SidebarIdle,
                9.0,
                12.0,
                0.22,
                tab.index(),
                self,
                sel!(onSidebarTabClicked:),
            );
            if let Some(img) = NSImage::imageWithSystemSymbolName_accessibilityDescription(
                &NSString::from_str(tab.symbol()),
                None,
            ) {
                img.setTemplate(true);
                let iv = NSImageView::initWithFrame(
                    mtm.alloc(),
                    CGRect::new(CGPoint::new(11.0, 9.0), CGSize::new(16.0, 16.0)),
                );
                iv.setImageScaling(NSImageScaling::ScaleProportionallyUpOrDown);
                iv.setImage(Some(&img));
                iv.setContentTintColor(Some(&tokens::accent_cyan()));
                btn.addSubview(&iv);
            }
            let lbl = make_label(
                mtm,
                tab.label(),
                CGRect::new(CGPoint::new(34.0, 9.0), CGSize::new(SIDEBAR_W - 62.0, 16.0)),
                NSFont::systemFontOfSize_weight(12.0, 0.22),
                tokens::text_primary(),
            );
            btn.addSubview(&lbl);
            sidebar.addSubview(&btn);
            sb_btns.push((tab, btn));
            sb_lbls.push((tab, lbl));
            sy += 40.0;
        }
        *self.ivars().sidebar_buttons.borrow_mut() = sb_btns;
        *self.ivars().sidebar_tab_labels.borrow_mut() = sb_lbls;

        let ver = make_label(
            mtm,
            concat!("v", env!("CARGO_PKG_VERSION"), " · Local-only"),
            CGRect::new(
                CGPoint::new(16.0, win_h - 28.0),
                CGSize::new(SIDEBAR_W - 32.0, 14.0),
            ),
            NSFont::systemFontOfSize(10.0),
            NSColor::colorWithCalibratedWhite_alpha(1.0, 0.34),
        );
        sidebar.addSubview(&ver);

        let v_div = make_divider(
            mtm,
            CGRect::new(CGPoint::new(SIDEBAR_W - 1.0, 0.0), CGSize::new(1.0, win_h)),
        );
        sidebar.addSubview(&v_div);
        root.addSubview(&sidebar);

        // Right category panes (stacked NSScrollViews toggled by active tab)
        let pane_frame = CGRect::new(CGPoint::new(SIDEBAR_W, 0.0), CGSize::new(CONTENT_W, win_h));
        let pane_general = self.build_general_pane(mtm, pane_frame, win_h);
        let pane_mcp = self.build_mcp_pane(mtm, pane_frame, win_h);
        let pane_gateway = self.build_gateway_pane(mtm, pane_frame, win_h);
        let pane_clip = self.build_clipboard_pane(mtm, pane_frame, win_h);
        let pane_perms = self.build_permissions_pane(mtm, pane_frame, win_h);
        let pane_search = self.build_search_pane(mtm, pane_frame, win_h);

        let panes = vec![
            (SettingsTab::General, pane_general),
            (SettingsTab::McpAgent, pane_mcp),
            (SettingsTab::Gateway, pane_gateway),
            (SettingsTab::ClipboardShots, pane_clip),
            (SettingsTab::Permissions, pane_perms),
            (SettingsTab::SearchAi, pane_search),
        ];
        for (_, p) in &panes {
            root.addSubview(p);
        }
        *self.ivars().tab_panes.borrow_mut() = panes;
        self.ivars().window.setContentView(Some(&root));
    }

    fn build_mcp_pane(
        &self,
        mtm: MainThreadMarker,
        frame: CGRect,
        win_h: f64,
    ) -> Retained<NSScrollView> {
        let outer_scroll = NSScrollView::initWithFrame(mtm.alloc(), frame);
        outer_scroll.setHasVerticalScroller(true);
        outer_scroll.setAutohidesScrollers(true);
        outer_scroll.setDrawsBackground(false);

        let initial_layout = compute_card_layout(true);
        let doc = McpFlippedView::new(
            mtm,
            CGRect::new(
                CGPoint::new(0.0, 0.0),
                CGSize::new(CONTENT_W, initial_layout.total_height.max(win_h)),
            ),
        );

        let hero_card = self.build_hero_card(mtm, initial_layout.hero_y);
        let connect_card = self.build_connect_card(mtm, initial_layout.connect_y);
        let gateway_summary_card =
            self.build_gateway_summary_card(mtm, initial_layout.gateway_summary_y);
        let privacy_card = self.build_privacy_card(mtm, initial_layout.privacy_y);
        let capabilities_card = self.build_capabilities_card(mtm, initial_layout.capabilities_y);
        let audit_card = self.build_audit_card(mtm, initial_layout.audit_y);

        doc.addSubview(&hero_card);
        doc.addSubview(&connect_card);
        doc.addSubview(&gateway_summary_card);
        doc.addSubview(&privacy_card);
        doc.addSubview(&capabilities_card);
        doc.addSubview(&audit_card);

        *self.ivars().hero_card.borrow_mut() = Some(hero_card);
        *self.ivars().connect_card.borrow_mut() = Some(connect_card);
        *self.ivars().gateway_summary_card.borrow_mut() = Some(gateway_summary_card);
        *self.ivars().privacy_card.borrow_mut() = Some(privacy_card);
        *self.ivars().capabilities_card.borrow_mut() = Some(capabilities_card);
        *self.ivars().audit_card.borrow_mut() = Some(audit_card);

        outer_scroll.setDocumentView(Some(&doc));
        *self.ivars().doc_view.borrow_mut() = Some(doc);
        outer_scroll
    }

    fn build_gateway_pane(
        &self,
        mtm: MainThreadMarker,
        frame: CGRect,
        win_h: f64,
    ) -> Retained<NSScrollView> {
        let outer_scroll = NSScrollView::initWithFrame(mtm.alloc(), frame);
        outer_scroll.setHasVerticalScroller(true);
        outer_scroll.setAutohidesScrollers(true);
        outer_scroll.setDrawsBackground(false);

        let gl = compute_gateway_tab_layout();
        let doc = McpFlippedView::new(
            mtm,
            CGRect::new(
                CGPoint::new(0.0, 0.0),
                CGSize::new(CONTENT_W, gl.total_height.max(win_h)),
            ),
        );

        let gateway_card = self.build_gateway_card(mtm, gl.gateway_y);
        let auth_card = self.build_gateway_auth_card(mtm, gl.auth_y);

        doc.addSubview(&gateway_card);
        doc.addSubview(&auth_card);

        outer_scroll.setDocumentView(Some(&doc));
        *self.ivars().gateway_doc_view.borrow_mut() = Some(doc);
        outer_scroll
    }

    fn build_general_pane(
        &self,
        mtm: MainThreadMarker,
        frame: CGRect,
        win_h: f64,
    ) -> Retained<NSScrollView> {
        let sv = NSScrollView::initWithFrame(mtm.alloc(), frame);
        sv.setHasVerticalScroller(true);
        sv.setAutohidesScrollers(true);
        sv.setDrawsBackground(false);

        let doc = McpFlippedView::new(
            mtm,
            CGRect::new(CGPoint::new(0.0, 0.0), CGSize::new(CONTENT_W, win_h.max(556.0))),
        );

        // Card 0: Language (`System` | `English` | `日本語`, shared across Tachyon Suite)
        let c0 = make_card_view(
            mtm,
            CGRect::new(CGPoint::new(CARD_X, 16.0), CGSize::new(CARD_W, 96.0)),
        );
        let lang_title = make_label(
            mtm,
            HubMsg::LanguageCardTitle.t(),
            CGRect::new(CGPoint::new(16.0, 13.0), CGSize::new(260.0, 18.0)),
            NSFont::systemFontOfSize_weight(13.5, 0.35),
            tokens::text_primary(),
        );
        c0.addSubview(&lang_title);
        *self.ivars().gen_lang_title_lbl.borrow_mut() = Some(lang_title);

        let lang_desc = make_label(
            mtm,
            HubMsg::LanguageCardDesc.t(),
            CGRect::new(CGPoint::new(16.0, 34.0), CGSize::new(CARD_W - 32.0, 15.0)),
            NSFont::systemFontOfSize(11.0),
            tokens::text_secondary(),
        );
        c0.addSubview(&lang_desc);
        *self.ivars().gen_lang_desc_lbl.borrow_mut() = Some(lang_desc);

        let lang_picker = build_language_picker(
            mtm,
            CGRect::new(CGPoint::new(16.0, 56.0), CGSize::new(320.0, 30.0)),
            "",
            tachyon_i18n::language_picker_options(),
            tachyon_i18n::current_pref().as_tag(),
            self,
            sel!(onGenLanguageClicked:),
        );
        c0.addSubview(&lang_picker.container);
        *self.ivars().gen_lang_picker.borrow_mut() = Some(lang_picker);
        doc.addSubview(&c0);

        // Card 1: Shortcuts
        let c1 = make_card_view(
            mtm,
            CGRect::new(CGPoint::new(CARD_X, 124.0), CGSize::new(CARD_W, 148.0)),
        );
        let shortcuts_title = make_label(
            mtm,
            HubMsg::GenShortcutsTitle.t(),
            CGRect::new(CGPoint::new(16.0, 14.0), CGSize::new(400.0, 18.0)),
            NSFont::systemFontOfSize_weight(13.5, 0.35),
            tokens::text_primary(),
        );
        c1.addSubview(&shortcuts_title);
        *self.ivars().gen_shortcuts_title_lbl.borrow_mut() = Some(shortcuts_title);

        let hotkey_lbl = make_label(
            mtm,
            HubMsg::GenHotkeyLabel.t(),
            CGRect::new(CGPoint::new(16.0, 44.0), CGSize::new(260.0, 16.0)),
            NSFont::systemFontOfSize(11.5),
            tokens::text_secondary(),
        );
        c1.addSubview(&hotkey_lbl);
        *self.ivars().gen_hotkey_lbl.borrow_mut() = Some(hotkey_lbl);

        let opt_btn = McpPillButton::new(
            mtm,
            CGRect::new(CGPoint::new(16.0, 66.0), CGSize::new(108.0, 26.0)),
            "⌥Space",
            PillStyle::Selected,
            7.0,
            11.5,
            0.28,
            0,
            self,
            sel!(onGenHotkeyClicked:),
        );
        let cmd_btn = McpPillButton::new(
            mtm,
            CGRect::new(CGPoint::new(132.0, 66.0), CGSize::new(108.0, 26.0)),
            "⌘Space",
            PillStyle::Neutral,
            7.0,
            11.5,
            0.28,
            1,
            self,
            sel!(onGenHotkeyClicked:),
        );
        c1.addSubview(&opt_btn);
        c1.addSubview(&cmd_btn);
        *self.ivars().gen_opt_space_btn.borrow_mut() = Some(opt_btn);
        *self.ivars().gen_cmd_space_btn.borrow_mut() = Some(cmd_btn);

        let chk_win = make_checkbox(
            mtm,
            HubMsg::GenWindowHotkeysCheck.t(),
            CGRect::new(CGPoint::new(16.0, 108.0), CGSize::new(CARD_W - 32.0, 20.0)),
            self,
            sel!(onGenWindowHotkeysChanged:),
        );
        c1.addSubview(&chk_win);
        *self.ivars().chk_gen_window_hotkeys.borrow_mut() = Some(chk_win);
        doc.addSubview(&c1);

        // Card 2: Launcher Tab Order
        let c2 = make_card_view(
            mtm,
            CGRect::new(CGPoint::new(CARD_X, 284.0), CGSize::new(CARD_W, 128.0)),
        );
        let tab_order_title = make_label(
            mtm,
            HubMsg::GenTabOrderTitle.t(),
            CGRect::new(CGPoint::new(16.0, 14.0), CGSize::new(360.0, 18.0)),
            NSFont::systemFontOfSize_weight(13.5, 0.35),
            tokens::text_primary(),
        );
        c2.addSubview(&tab_order_title);
        *self.ivars().gen_tab_order_title_lbl.borrow_mut() = Some(tab_order_title);

        let tab_order_desc = make_label(
            mtm,
            HubMsg::GenTabOrderDesc.t(),
            CGRect::new(CGPoint::new(16.0, 36.0), CGSize::new(CARD_W - 32.0, 15.0)),
            NSFont::systemFontOfSize(11.0),
            tokens::text_secondary(),
        );
        c2.addSubview(&tab_order_desc);
        *self.ivars().gen_tab_order_desc_lbl.borrow_mut() = Some(tab_order_desc);

        let order_lbl = make_label(
            mtm,
            "All  ›  Services  ›  Context  ›  System",
            CGRect::new(CGPoint::new(16.0, 58.0), CGSize::new(CARD_W - 32.0, 16.0)),
            NSFont::monospacedSystemFontOfSize_weight(10.5, 0.15),
            tokens::accent_cyan(),
        );
        c2.addSubview(&order_lbl);
        *self.ivars().gen_tab_order_lbl.borrow_mut() = Some(order_lbl);

        let reset_btn = McpPillButton::new(
            mtm,
            CGRect::new(CGPoint::new(16.0, 86.0), CGSize::new(212.0, 26.0)),
            HubMsg::GenResetTabOrderBtn.t(),
            PillStyle::Neutral,
            7.0,
            11.0,
            0.22,
            0,
            self,
            sel!(onGenResetTabsClicked:),
        );
        reset_btn.setToolTip(Some(&NSString::from_str(
            "Reset Launcher top domain order to default (All · Services · Context · System)",
        )));
        c2.addSubview(&reset_btn);
        *self.ivars().gen_reset_tabs_btn.borrow_mut() = Some(reset_btn);
        doc.addSubview(&c2);

        // Card 3: Scripts & Workspace
        let c3 = make_card_view(
            mtm,
            CGRect::new(CGPoint::new(CARD_X, 424.0), CGSize::new(CARD_W, 112.0)),
        );
        let scripts_title = make_label(
            mtm,
            HubMsg::GenScriptsConfigTitle.t(),
            CGRect::new(CGPoint::new(16.0, 14.0), CGSize::new(360.0, 18.0)),
            NSFont::systemFontOfSize_weight(13.5, 0.35),
            tokens::text_primary(),
        );
        c3.addSubview(&scripts_title);
        *self.ivars().gen_scripts_title_lbl.borrow_mut() = Some(scripts_title);

        let manage_btn = McpPillButton::new(
            mtm,
            CGRect::new(CGPoint::new(16.0, 46.0), CGSize::new(152.0, 28.0)),
            HubMsg::GenManageScriptsBtn.t(),
            PillStyle::Neutral,
            7.0,
            11.5,
            0.22,
            0,
            self,
            sel!(onGenOpenScriptsClicked:),
        );
        c3.addSubview(&manage_btn);
        *self.ivars().gen_manage_scripts_btn.borrow_mut() = Some(manage_btn);

        let edit_cfg_btn = McpPillButton::new(
            mtm,
            CGRect::new(CGPoint::new(178.0, 46.0), CGSize::new(146.0, 28.0)),
            HubMsg::GenEditConfigBtn.t(),
            PillStyle::Neutral,
            7.0,
            11.5,
            0.22,
            0,
            self,
            sel!(onGenOpenConfigClicked:),
        );
        c3.addSubview(&edit_cfg_btn);
        *self.ivars().gen_edit_config_btn.borrow_mut() = Some(edit_cfg_btn);

        let reload_btn = McpPillButton::new(
            mtm,
            CGRect::new(CGPoint::new(334.0, 46.0), CGSize::new(180.0, 28.0)),
            HubMsg::GenReloadBtn.t(),
            PillStyle::Neutral,
            7.0,
            11.5,
            0.22,
            0,
            self,
            sel!(onGenReloadClicked:),
        );
        c3.addSubview(&reload_btn);
        *self.ivars().gen_reload_btn.borrow_mut() = Some(reload_btn);

        let gen_fb = make_label(
            mtm,
            "",
            CGRect::new(CGPoint::new(16.0, 84.0), CGSize::new(CARD_W - 32.0, 15.0)),
            NSFont::systemFontOfSize(11.0),
            tokens::accent_green(),
        );
        c3.addSubview(&gen_fb);
        *self.ivars().gen_feedback_lbl.borrow_mut() = Some(gen_fb);
        doc.addSubview(&c3);

        sv.setDocumentView(Some(&doc));
        sv
    }

    fn build_clipboard_pane(
        &self,
        mtm: MainThreadMarker,
        frame: CGRect,
        win_h: f64,
    ) -> Retained<NSScrollView> {
        let sv = NSScrollView::initWithFrame(mtm.alloc(), frame);
        sv.setHasVerticalScroller(true);
        sv.setAutohidesScrollers(true);
        sv.setDrawsBackground(false);

        let doc = McpFlippedView::new(
            mtm,
            CGRect::new(CGPoint::new(0.0, 0.0), CGSize::new(CONTENT_W, win_h)),
        );

        // Card 1: Clipboard Drawer
        let c1 = make_card_view(mtm, CGRect::new(CGPoint::new(CARD_X, 16.0), CGSize::new(CARD_W, 148.0)));
        c1.addSubview(&make_label(
            mtm,
            "Clipboard Drawer (⇧⌘V)",
            CGRect::new(CGPoint::new(16.0, 14.0), CGSize::new(360.0, 18.0)),
            NSFont::systemFontOfSize_weight(13.5, 0.35),
            NSColor::colorWithCalibratedWhite_alpha(1.0, 0.96),
        ));
        let chk_ap = make_checkbox(
            mtm,
            "Auto-paste (⌘V) immediately when pressing Return in Clipboard Drawer",
            CGRect::new(CGPoint::new(16.0, 44.0), CGSize::new(CARD_W - 32.0, 20.0)),
            self,
            sel!(onClipCheckboxChanged:),
        );
        c1.addSubview(&chk_ap);
        *self.ivars().chk_clip_auto_paste.borrow_mut() = Some(chk_ap);

        c1.addSubview(&make_label(
            mtm,
            "Max Unpinned Clipboard Items",
            CGRect::new(CGPoint::new(16.0, 78.0), CGSize::new(260.0, 16.0)),
            NSFont::systemFontOfSize(11.5),
            NSColor::colorWithCalibratedWhite_alpha(1.0, 0.72),
        ));
        let mut lim_btns = Vec::new();
        for (i, lim) in [50usize, 150, 300].into_iter().enumerate() {
            let b = McpPillButton::new(
                mtm,
                CGRect::new(CGPoint::new(16.0 + i as f64 * 100.0, 102.0), CGSize::new(92.0, 26.0)),
                &format!("{lim} items"),
                PillStyle::Neutral,
                7.0,
                11.0,
                0.24,
                lim,
                self,
                sel!(onClipLimitClicked:),
            );
            c1.addSubview(&b);
            lim_btns.push((lim, b));
        }
        *self.ivars().clip_limit_btns.borrow_mut() = lim_btns;
        doc.addSubview(&c1);

        // Card 2: Temporary Screenshots & Screen Recordings
        let c2 = make_card_view(mtm, CGRect::new(CGPoint::new(CARD_X, 176.0), CGSize::new(CARD_W, 194.0)));
        c2.addSubview(&make_label(
            mtm,
            "Ephemeral Screenshots & Screen Recordings (⇧⌘2)",
            CGRect::new(CGPoint::new(16.0, 14.0), CGSize::new(460.0, 18.0)),
            NSFont::systemFontOfSize_weight(13.5, 0.35),
            NSColor::colorWithCalibratedWhite_alpha(1.0, 0.96),
        ));
        let chk_ho = make_checkbox(
            mtm,
            "Intercept macOS ⌘⇧5 / ⌘⇧4 / ⌘⇧3 captures into TachyonHub Editor (Opt-in)",
            CGRect::new(CGPoint::new(16.0, 44.0), CGSize::new(CARD_W - 32.0, 20.0)),
            self,
            sel!(onClipCheckboxChanged:),
        );
        c2.addSubview(&chk_ho);
        *self.ivars().chk_shots_handoff.borrow_mut() = Some(chk_ho);

        let chk_ocr = make_checkbox(
            mtm,
            "Auto-run offline Apple Vision OCR when opening Shot Editor (default: OFF; press ⌘O anytime)",
            CGRect::new(CGPoint::new(16.0, 72.0), CGSize::new(CARD_W - 32.0, 20.0)),
            self,
            sel!(onClipCheckboxChanged:),
        );
        c2.addSubview(&chk_ocr);
        *self.ivars().chk_shots_auto_ocr.borrow_mut() = Some(chk_ocr);

        c2.addSubview(&make_label(
            mtm,
            "Auto-Delete Unpinned Shots After (pinned shots are always kept)",
            CGRect::new(CGPoint::new(16.0, 108.0), CGSize::new(440.0, 16.0)),
            NSFont::systemFontOfSize(11.5),
            NSColor::colorWithCalibratedWhite_alpha(1.0, 0.72),
        ));
        let mut ret_btns = Vec::new();
        for (i, (hours, lbl)) in [(6u32, "6h"), (24, "1d"), (72, "3d"), (168, "7d"), (720, "30d")]
            .into_iter()
            .enumerate()
        {
            let b = McpPillButton::new(
                mtm,
                CGRect::new(CGPoint::new(16.0 + i as f64 * 72.0, 132.0), CGSize::new(64.0, 26.0)),
                lbl,
                PillStyle::Neutral,
                7.0,
                11.0,
                0.24,
                hours as usize,
                self,
                sel!(onShotRetentionClicked:),
            );
            c2.addSubview(&b);
            ret_btns.push((hours, b));
        }
        *self.ivars().shot_retention_btns.borrow_mut() = ret_btns;
        doc.addSubview(&c2);

        sv.setDocumentView(Some(&doc));
        sv
    }

    fn build_permissions_pane(
        &self,
        mtm: MainThreadMarker,
        frame: CGRect,
        win_h: f64,
    ) -> Retained<NSScrollView> {
        let sv = NSScrollView::initWithFrame(mtm.alloc(), frame);
        sv.setHasVerticalScroller(true);
        sv.setAutohidesScrollers(true);
        sv.setDrawsBackground(false);

        let doc = McpFlippedView::new(
            mtm,
            CGRect::new(CGPoint::new(0.0, 0.0), CGSize::new(CONTENT_W, win_h)),
        );

        let card = make_card_view(mtm, CGRect::new(CGPoint::new(CARD_X, 16.0), CGSize::new(CARD_W, 276.0)));
        let perm_title = make_label(
            mtm,
            HubMsg::PermsCardTitle.t(),
            CGRect::new(CGPoint::new(16.0, 14.0), CGSize::new(340.0, 18.0)),
            NSFont::systemFontOfSize_weight(13.5, 0.35),
            tokens::text_primary(),
        );
        card.addSubview(&perm_title);
        *self.ivars().perm_card_title_lbl.borrow_mut() = Some(perm_title);

        let perm_refresh = McpPillButton::new(
            mtm,
            CGRect::new(CGPoint::new(CARD_W - 126.0, 11.0), CGSize::new(110.0, 24.0)),
            HubMsg::PermsRefreshBtn.t(),
            PillStyle::Neutral,
            7.0,
            11.0,
            0.22,
            0,
            self,
            sel!(onPermRefreshClicked:),
        );
        card.addSubview(&perm_refresh);
        *self.ivars().perm_refresh_btn.borrow_mut() = Some(perm_refresh);

        let perm_desc = make_label(
            mtm,
            HubMsg::PermsCardDesc.t(),
            CGRect::new(CGPoint::new(16.0, 38.0), CGSize::new(CARD_W - 32.0, 15.0)),
            NSFont::systemFontOfSize(11.0),
            tokens::text_secondary(),
        );
        card.addSubview(&perm_desc);
        *self.ivars().perm_card_desc_lbl.borrow_mut() = Some(perm_desc);

        let rows = [
            (
                0usize,
                "Accessibility",
                "Window snapping, focus switching, auto-paste (⌘V), scrolling capture, Safari Private detection",
            ),
            (
                1usize,
                "Screen Recording",
                "Area, full-screen, and scrolling screenshots (in-memory editor & offline Vision OCR)",
            ),
            (
                2usize,
                "Automation (Browser Tabs)",
                "Listing & switching open Safari, Chrome, Brave, and Arc tabs (prompted by macOS when used)",
            ),
        ];

        let mut open_btns = Vec::new();
        for (i, (tag, title, desc)) in rows.into_iter().enumerate() {
            let ry = 66.0 + i as f64 * 66.0;
            card.addSubview(&make_divider(
                mtm,
                CGRect::new(CGPoint::new(16.0, ry), CGSize::new(CARD_W - 32.0, 0.75)),
            ));
            card.addSubview(&make_label(
                mtm,
                title,
                CGRect::new(CGPoint::new(16.0, ry + 12.0), CGSize::new(220.0, 16.0)),
                NSFont::systemFontOfSize_weight(12.5, 0.3),
                tokens::text_primary(),
            ));
            let st_lbl = make_label(
                mtm,
                if tag == 2 { HubMsg::PermsOptional.t() } else { "Checking…" },
                CGRect::new(CGPoint::new(240.0, ry + 12.0), CGSize::new(120.0, 16.0)),
                NSFont::systemFontOfSize_weight(11.5, 0.25),
                tokens::accent_cyan(),
            );
            card.addSubview(&st_lbl);
            if tag == 0 {
                *self.ivars().perm_ax_status_lbl.borrow_mut() = Some(st_lbl);
            } else if tag == 1 {
                *self.ivars().perm_sr_status_lbl.borrow_mut() = Some(st_lbl);
            } else {
                *self.ivars().perm_auto_status_lbl.borrow_mut() = Some(st_lbl);
            }
            card.addSubview(&make_label(
                mtm,
                desc,
                CGRect::new(CGPoint::new(16.0, ry + 34.0), CGSize::new(CARD_W - 156.0, 15.0)),
                NSFont::systemFontOfSize(10.5),
                tokens::text_muted(),
            ));
            let open_btn = McpPillButton::new(
                mtm,
                CGRect::new(CGPoint::new(CARD_W - 134.0, ry + 18.0), CGSize::new(118.0, 26.0)),
                HubMsg::PermsOpenSettingsBtn.t(),
                PillStyle::Neutral,
                7.0,
                11.0,
                0.22,
                tag,
                self,
                sel!(onPermOpenPaneClicked:),
            );
            card.addSubview(&open_btn);
            open_btns.push(open_btn);
        }
        *self.ivars().perm_open_btns.borrow_mut() = open_btns;

        doc.addSubview(&card);
        sv.setDocumentView(Some(&doc));
        sv
    }

    fn build_search_pane(
        &self,
        mtm: MainThreadMarker,
        frame: CGRect,
        win_h: f64,
    ) -> Retained<NSScrollView> {
        let sv = NSScrollView::initWithFrame(mtm.alloc(), frame);
        sv.setHasVerticalScroller(true);
        sv.setAutohidesScrollers(true);
        sv.setDrawsBackground(false);

        let doc = McpFlippedView::new(
            mtm,
            CGRect::new(CGPoint::new(0.0, 0.0), CGSize::new(CONTENT_W, win_h)),
        );

        let card = make_card_view(mtm, CGRect::new(CGPoint::new(CARD_X, 16.0), CGSize::new(CARD_W, 264.0)));
        card.addSubview(&make_label(
            mtm,
            "Local Semantic Search (Optional)",
            CGRect::new(CGPoint::new(16.0, 14.0), CGSize::new(400.0, 18.0)),
            NSFont::systemFontOfSize_weight(13.5, 0.35),
            NSColor::colorWithCalibratedWhite_alpha(1.0, 0.96),
        ));
        let chk_sem = make_checkbox(
            mtm,
            "Enable local semantic embeddings boost (off by default, 0 MB idle)",
            CGRect::new(CGPoint::new(16.0, 44.0), CGSize::new(CARD_W - 32.0, 20.0)),
            self,
            sel!(onSemToggleChanged:),
        );
        card.addSubview(&chk_sem);
        *self.ivars().chk_sem_enabled.borrow_mut() = Some(chk_sem);

        card.addSubview(&make_label(
            mtm,
            "Embeddings Provider",
            CGRect::new(CGPoint::new(16.0, 76.0), CGSize::new(220.0, 15.0)),
            NSFont::systemFontOfSize(11.0),
            NSColor::colorWithCalibratedWhite_alpha(1.0, 0.68),
        ));
        let http_btn = McpPillButton::new(
            mtm,
            CGRect::new(CGPoint::new(16.0, 96.0), CGSize::new(186.0, 26.0)),
            "Local HTTP (/v1/embeddings)",
            PillStyle::Selected,
            7.0,
            11.0,
            0.22,
            0,
            self,
            sel!(onSemProviderClicked:),
        );
        let apple_btn = McpPillButton::new(
            mtm,
            CGRect::new(CGPoint::new(210.0, 96.0), CGSize::new(172.0, 26.0)),
            "Apple NaturalLanguage",
            PillStyle::Neutral,
            7.0,
            11.0,
            0.22,
            1,
            self,
            sel!(onSemProviderClicked:),
        );
        card.addSubview(&http_btn);
        card.addSubview(&apple_btn);
        *self.ivars().sem_http_btn.borrow_mut() = Some(http_btn);
        *self.ivars().sem_apple_btn.borrow_mut() = Some(apple_btn);

        card.addSubview(&make_label(
            mtm,
            "Loopback Endpoint URL (127.0.0.1 / localhost only)",
            CGRect::new(CGPoint::new(16.0, 134.0), CGSize::new(360.0, 15.0)),
            NSFont::systemFontOfSize(11.0),
            NSColor::colorWithCalibratedWhite_alpha(1.0, 0.68),
        ));
        let ep_field = NSTextField::initWithFrame(
            mtm.alloc(),
            CGRect::new(CGPoint::new(16.0, 154.0), CGSize::new(CARD_W - 32.0, 24.0)),
        );
        ep_field.setFont(Some(&NSFont::monospacedSystemFontOfSize_weight(11.0, 0.0)));
        ep_field.setTextColor(Some(&NSColor::whiteColor()));
        ep_field.setDrawsBackground(true);
        ep_field.setBackgroundColor(Some(&NSColor::colorWithSRGBRed_green_blue_alpha(
            0.055, 0.064, 0.086, 1.0,
        )));
        card.addSubview(&ep_field);
        *self.ivars().sem_endpoint_field.borrow_mut() = Some(ep_field);

        card.addSubview(&make_label(
            mtm,
            "Model Name",
            CGRect::new(CGPoint::new(16.0, 186.0), CGSize::new(200.0, 15.0)),
            NSFont::systemFontOfSize(11.0),
            NSColor::colorWithCalibratedWhite_alpha(1.0, 0.68),
        ));
        let model_field = NSTextField::initWithFrame(
            mtm.alloc(),
            CGRect::new(CGPoint::new(16.0, 206.0), CGSize::new(CARD_W - 122.0, 24.0)),
        );
        model_field.setFont(Some(&NSFont::monospacedSystemFontOfSize_weight(11.0, 0.0)));
        model_field.setTextColor(Some(&NSColor::whiteColor()));
        model_field.setDrawsBackground(true);
        model_field.setBackgroundColor(Some(&NSColor::colorWithSRGBRed_green_blue_alpha(
            0.055, 0.064, 0.086, 1.0,
        )));
        card.addSubview(&model_field);
        *self.ivars().sem_model_field.borrow_mut() = Some(model_field);

        card.addSubview(&McpPillButton::new(
            mtm,
            CGRect::new(CGPoint::new(CARD_W - 96.0, 205.0), CGSize::new(80.0, 26.0)),
            "Save",
            PillStyle::Selected,
            7.0,
            11.5,
            0.25,
            0,
            self,
            sel!(onSemSaveClicked:),
        ));

        let sem_fb = make_label(
            mtm,
            "",
            CGRect::new(CGPoint::new(16.0, 238.0), CGSize::new(CARD_W - 32.0, 15.0)),
            NSFont::systemFontOfSize(11.0),
            NSColor::colorWithCalibratedWhite_alpha(1.0, 0.56),
        );
        card.addSubview(&sem_fb);
        *self.ivars().sem_feedback_lbl.borrow_mut() = Some(sem_fb);

        doc.addSubview(&card);
        sv.setDocumentView(Some(&doc));
        sv
    }

    fn build_hero_card(&self, mtm: MainThreadMarker, y: f64) -> Retained<McpFlippedView> {
        let card = make_card_view(
            mtm,
            CGRect::new(CGPoint::new(CARD_X, y), CGSize::new(CARD_W, HERO_H)),
        );

        let title = make_label(
            mtm,
            "Local MCP Server (stdio + 0600 Unix IPC)",
            CGRect::new(CGPoint::new(16.0, 14.0), CGSize::new(430.0, 20.0)),
            NSFont::systemFontOfSize_weight(14.5, 0.35),
            NSColor::colorWithCalibratedWhite_alpha(1.0, 0.96),
        );
        card.addSubview(&title);

        let sub = make_multiline_label(
            mtm,
            "Local-only Unix socket with peer UID verification — zero network listeners.\nTachyonHub restarts never drop agent sessions.",
            CGRect::new(CGPoint::new(16.0, 36.0), CGSize::new(438.0, 30.0)),
            NSFont::systemFontOfSize(11.0),
            NSColor::colorWithCalibratedWhite_alpha(1.0, 0.60),
        );
        card.addSubview(&sub);

        let serve_btn = McpPillButton::new(
            mtm,
            CGRect::new(CGPoint::new(CARD_W - 172.0, 16.0), CGSize::new(156.0, 34.0)),
            "● Serving  ON",
            PillStyle::Emerald,
            17.0,
            12.5,
            0.35,
            0,
            self,
            sel!(onServeToggleClicked:),
        );
        serve_btn.setToolTip(Some(&NSString::from_str(
            "Toggle local MCP IPC server ON or OFF immediately",
        )));
        card.addSubview(&serve_btn);
        *self.ivars().serve_toggle_btn.borrow_mut() = Some(serve_btn);

        // Transport & Auth Mode indicator row
        let auth_strip = build_auth_mode_strip(
            mtm,
            CGRect::new(CGPoint::new(16.0, 70.0), CGSize::new(CARD_W - 32.0, 38.0)),
            self.ivars().active_auth_mode.get(),
        );
        card.addSubview(&auth_strip.container);
        *self.ivars().hero_auth_strip.borrow_mut() = Some(auth_strip);

        let div = make_divider(
            mtm,
            CGRect::new(CGPoint::new(16.0, 115.0), CGSize::new(CARD_W - 32.0, 0.75)),
        );
        card.addSubview(&div);

        let test_btn = McpPillButton::new(
            mtm,
            CGRect::new(CGPoint::new(16.0, 123.0), CGSize::new(96.0, 24.0)),
            "Test MCP",
            PillStyle::Neutral,
            7.0,
            11.5,
            0.25,
            0,
            self,
            sel!(onTestMcpClicked:),
        );
        card.addSubview(&test_btn);

        let feedback = make_single_line_label(
            mtm,
            "Click Test MCP to verify local IPC connectivity.",
            CGRect::new(CGPoint::new(122.0, 127.0), CGSize::new(CARD_W - 138.0, 16.0)),
            NSFont::systemFontOfSize_weight(11.5, 0.15),
            NSColor::colorWithCalibratedWhite_alpha(1.0, 0.54),
            NSLineBreakMode::ByTruncatingTail,
        );
        card.addSubview(&feedback);
        *self.ivars().test_feedback_lbl.borrow_mut() = Some(feedback);

        card
    }

    fn build_connect_card(&self, mtm: MainThreadMarker, y: f64) -> Retained<McpFlippedView> {
        let card = make_card_view(
            mtm,
            CGRect::new(CGPoint::new(CARD_X, y), CGSize::new(CARD_W, CONNECT_ON_H)),
        );

        let hdr = make_label(
            mtm,
            "Connect to AI Agent",
            CGRect::new(CGPoint::new(16.0, 12.0), CGSize::new(260.0, 18.0)),
            NSFont::systemFontOfSize_weight(13.0, 0.30),
            NSColor::colorWithCalibratedWhite_alpha(1.0, 0.94),
        );
        card.addSubview(&hdr);

        let hint = make_label(
            mtm,
            "1-click install or copy stdio config",
            CGRect::new(CGPoint::new(CARD_W - 280.0, 14.0), CGSize::new(264.0, 15.0)),
            NSFont::systemFontOfSize(10.5),
            NSColor::colorWithCalibratedWhite_alpha(1.0, 0.48),
        );
        hint.setAlignment(NSTextAlignment::Right);
        card.addSubview(&hint);
        *self.ivars().connect_hint_lbl.borrow_mut() = Some(hint);

        // Concise OFF banner
        let off_banner = McpFlippedView::new(
            mtm,
            CGRect::new(CGPoint::new(16.0, 38.0), CGSize::new(CARD_W - 32.0, 36.0)),
        );
        off_banner.setWantsLayer(true);
        if let Some(l) = off_banner.layer() {
            l.setCornerRadius(8.0);
            l.setMasksToBounds(true);
            let bg = NSColor::colorWithSRGBRed_green_blue_alpha(0.95, 0.72, 0.22, 0.12).CGColor();
            let bd = NSColor::colorWithSRGBRed_green_blue_alpha(0.98, 0.78, 0.34, 0.34).CGColor();
            l.setBackgroundColor(Some(&bg));
            l.setBorderWidth(0.8);
            l.setBorderColor(Some(&bd));
        }
        let off_lbl = make_single_line_label(
            mtm,
            "Turn ON Serve MCP above to connect AI agents and copy setup instructions.",
            CGRect::new(CGPoint::new(12.0, 10.0), CGSize::new(CARD_W - 56.0, 16.0)),
            NSFont::systemFontOfSize_weight(11.5, 0.20),
            NSColor::colorWithSRGBRed_green_blue_alpha(1.0, 0.86, 0.50, 0.96),
            NSLineBreakMode::ByTruncatingTail,
        );
        off_banner.addSubview(&off_lbl);
        off_banner.setHidden(true);
        card.addSubview(&off_banner);
        *self.ivars().connect_off_banner.borrow_mut() = Some(off_banner);

        // ON interactive body
        let on_body = McpFlippedView::new(
            mtm,
            CGRect::new(CGPoint::new(0.0, 36.0), CGSize::new(CARD_W, CONNECT_ON_H - 36.0)),
        );

        // Row A: Client selector pills
        let clients = McpClientKind::all();
        let widths = compute_client_pill_widths(clients, CARD_W - 32.0, 7.0);
        let mut cx = 16.0;
        let mut btn_list = Vec::with_capacity(clients.len());
        for (idx, (&kind, &w)) in clients.iter().zip(widths.iter()).enumerate() {
            let pill = McpPillButton::new(
                mtm,
                CGRect::new(CGPoint::new(cx, 2.0), CGSize::new(w, 26.0)),
                kind.display_name(),
                if idx == 0 {
                    PillStyle::Selected
                } else {
                    PillStyle::Neutral
                },
                7.0,
                11.0,
                0.24,
                idx,
                self,
                sel!(onSelectClientClicked:),
            );
            on_body.addSubview(&pill);
            btn_list.push((kind, pill));
            cx += w + 7.0;
        }
        *self.ivars().client_buttons.borrow_mut() = btn_list;

        // Row B: Status strip (badge + config path + Install/Remove + Copy Snippet)
        let strip = McpFlippedView::new(
            mtm,
            CGRect::new(CGPoint::new(16.0, 36.0), CGSize::new(CARD_W - 32.0, 40.0)),
        );
        strip.setWantsLayer(true);
        if let Some(l) = strip.layer() {
            l.setCornerRadius(8.0);
            l.setMasksToBounds(true);
            let bg = NSColor::colorWithSRGBRed_green_blue_alpha(0.052, 0.060, 0.084, 0.92).CGColor();
            let bd = NSColor::colorWithCalibratedWhite_alpha(1.0, 0.09).CGColor();
            l.setBackgroundColor(Some(&bg));
            l.setBorderWidth(0.75);
            l.setBorderColor(Some(&bd));
        }

        let badge_box = McpFlippedView::new(
            mtm,
            CGRect::new(CGPoint::new(8.0, 9.0), CGSize::new(102.0, 22.0)),
        );
        badge_box.setWantsLayer(true);
        if let Some(l) = badge_box.layer() {
            l.setCornerRadius(11.0);
            l.setMasksToBounds(true);
            l.setBorderWidth(0.75);
        }
        let badge_lbl = make_single_line_label(
            mtm,
            "Not configured",
            CGRect::new(CGPoint::new(4.0, 4.0), CGSize::new(94.0, 14.0)),
            NSFont::systemFontOfSize_weight(10.5, 0.30),
            NSColor::whiteColor(),
            NSLineBreakMode::ByTruncatingTail,
        );
        badge_lbl.setAlignment(NSTextAlignment::Center);
        badge_box.addSubview(&badge_lbl);
        strip.addSubview(&badge_box);
        *self.ivars().client_badge_box.borrow_mut() = Some(badge_box);
        *self.ivars().client_badge_lbl.borrow_mut() = Some(badge_lbl);

        let path_lbl = make_single_line_label(
            mtm,
            "",
            CGRect::new(CGPoint::new(118.0, 12.0), CGSize::new(280.0, 16.0)),
            NSFont::monospacedSystemFontOfSize_weight(10.5, 0.0),
            NSColor::colorWithCalibratedWhite_alpha(1.0, 0.62),
            NSLineBreakMode::ByTruncatingMiddle,
        );
        strip.addSubview(&path_lbl);
        *self.ivars().client_path_lbl.borrow_mut() = Some(path_lbl);

        let install_btn = McpPillButton::new(
            mtm,
            CGRect::new(CGPoint::new(406.0, 7.0), CGSize::new(88.0, 26.0)),
            "Install",
            PillStyle::Emerald,
            7.0,
            11.5,
            0.30,
            0,
            self,
            sel!(onInstallOrRemoveClicked:),
        );
        strip.addSubview(&install_btn);
        *self.ivars().install_remove_btn.borrow_mut() = Some(install_btn);

        let copy_btn = McpPillButton::new(
            mtm,
            CGRect::new(CGPoint::new(500.0, 7.0), CGSize::new(100.0, 26.0)),
            "Copy Snippet",
            PillStyle::Neutral,
            7.0,
            11.5,
            0.25,
            0,
            self,
            sel!(onCopySnippetClicked:),
        );
        strip.addSubview(&copy_btn);
        *self.ivars().copy_snippet_btn.borrow_mut() = Some(copy_btn);

        on_body.addSubview(&strip);

        // Row C: Inline result toast
        let toast_lbl = make_single_line_label(
            mtm,
            "",
            CGRect::new(CGPoint::new(16.0, 81.0), CGSize::new(CARD_W - 32.0, 15.0)),
            NSFont::systemFontOfSize_weight(11.0, 0.22),
            NSColor::colorWithSRGBRed_green_blue_alpha(0.40, 0.94, 0.72, 0.96),
            NSLineBreakMode::ByTruncatingTail,
        );
        on_body.addSubview(&toast_lbl);
        *self.ivars().client_toast_lbl.borrow_mut() = Some(toast_lbl);

        // Row D: Instructions
        let inst_lbl = make_multiline_label(
            mtm,
            "",
            CGRect::new(CGPoint::new(16.0, 99.0), CGSize::new(CARD_W - 32.0, 30.0)),
            NSFont::systemFontOfSize(11.0),
            NSColor::colorWithCalibratedWhite_alpha(1.0, 0.72),
        );
        on_body.addSubview(&inst_lbl);
        *self.ivars().client_instructions_lbl.borrow_mut() = Some(inst_lbl);

        // Row E: Optional CLI command strip (shown when client has cli_command)
        let cli_row = McpFlippedView::new(
            mtm,
            CGRect::new(CGPoint::new(16.0, 132.0), CGSize::new(CARD_W - 32.0, 24.0)),
        );
        cli_row.setWantsLayer(true);
        if let Some(l) = cli_row.layer() {
            l.setCornerRadius(6.0);
            l.setMasksToBounds(true);
            let bg = NSColor::colorWithSRGBRed_green_blue_alpha(0.16, 0.56, 0.66, 0.14).CGColor();
            let bd = NSColor::colorWithSRGBRed_green_blue_alpha(0.36, 0.86, 0.94, 0.28).CGColor();
            l.setBackgroundColor(Some(&bg));
            l.setBorderWidth(0.7);
            l.setBorderColor(Some(&bd));
        }
        let cli_lbl = make_single_line_label(
            mtm,
            "",
            CGRect::new(CGPoint::new(8.0, 4.0), CGSize::new(CARD_W - 122.0, 16.0)),
            NSFont::monospacedSystemFontOfSize_weight(10.5, 0.0),
            NSColor::colorWithSRGBRed_green_blue_alpha(0.68, 0.95, 0.98, 0.95),
            NSLineBreakMode::ByTruncatingMiddle,
        );
        cli_lbl.setSelectable(true);
        cli_row.addSubview(&cli_lbl);
        let copy_cli = McpPillButton::new(
            mtm,
            CGRect::new(CGPoint::new(CARD_W - 108.0, 2.0), CGSize::new(72.0, 20.0)),
            "Copy CLI",
            PillStyle::Neutral,
            5.0,
            10.5,
            0.22,
            0,
            self,
            sel!(onCopyCliClicked:),
        );
        cli_row.addSubview(&copy_cli);
        cli_row.setHidden(true);
        on_body.addSubview(&cli_row);
        *self.ivars().cli_row.borrow_mut() = Some(cli_row);
        *self.ivars().cli_cmd_lbl.borrow_mut() = Some(cli_lbl);
        *self.ivars().copy_cli_btn.borrow_mut() = Some(copy_cli);

        // Row F: Scrollable monospace snippet viewer
        let (snippet_sv, snippet_tv) = make_code_text_view(
            mtm,
            CGRect::new(CGPoint::new(16.0, 134.0), CGSize::new(CARD_W - 32.0, 138.0)),
            11.0,
        );
        on_body.addSubview(&snippet_sv);
        *self.ivars().snippet_scroll.borrow_mut() = Some(snippet_sv);
        *self.ivars().snippet_text_view.borrow_mut() = Some(snippet_tv);

        card.addSubview(&on_body);
        *self.ivars().connect_on_body.borrow_mut() = Some(on_body);
        card
    }

    fn build_gateway_summary_card(
        &self,
        mtm: MainThreadMarker,
        y: f64,
    ) -> Retained<McpFlippedView> {
        let card = make_card_view(
            mtm,
            CGRect::new(
                CGPoint::new(CARD_X, y),
                CGSize::new(CARD_W, GATEWAY_SUMMARY_H),
            ),
        );

        let hdr = make_label(
            mtm,
            "Clients × Services Gateway",
            CGRect::new(CGPoint::new(16.0, 13.0), CGSize::new(430.0, 18.0)),
            NSFont::systemFontOfSize_weight(13.0, 0.32),
            NSColor::colorWithCalibratedWhite_alpha(1.0, 0.96),
        );
        card.addSubview(&hdr);

        let summary_lbl = make_single_line_label(
            mtm,
            "Manage per-client MCP allowlists, icons, and setup commands",
            CGRect::new(CGPoint::new(16.0, 35.0), CGSize::new(430.0, 16.0)),
            NSFont::systemFontOfSize_weight(11.0, 0.22),
            NSColor::colorWithSRGBRed_green_blue_alpha(0.42, 0.92, 0.88, 0.92),
            NSLineBreakMode::ByTruncatingTail,
        );
        card.addSubview(&summary_lbl);
        *self.ivars().gateway_summary_lbl.borrow_mut() = Some(summary_lbl);

        let sub = make_single_line_label(
            mtm,
            "Open the dedicated Clients & Gateway tab (or press ⌘G in Launcher → Jobs).",
            CGRect::new(CGPoint::new(16.0, 56.0), CGSize::new(430.0, 14.0)),
            NSFont::systemFontOfSize(10.3),
            NSColor::colorWithCalibratedWhite_alpha(1.0, 0.48),
            NSLineBreakMode::ByTruncatingTail,
        );
        card.addSubview(&sub);

        let jump_btn = McpPillButton::new(
            mtm,
            CGRect::new(CGPoint::new(CARD_W - 178.0, 27.0), CGSize::new(162.0, 32.0)),
            "Clients & Gateway →",
            PillStyle::Selected,
            8.0,
            11.5,
            0.30,
            0,
            self,
            sel!(onOpenGatewayTabClicked:),
        );
        jump_btn.setToolTip(Some(&NSString::from_str(
            "Jump to the Clients & Gateway tab (Clients × Services matrix)",
        )));
        card.addSubview(&jump_btn);

        card
    }

    fn build_gateway_auth_card(&self, mtm: MainThreadMarker, y: f64) -> Retained<McpFlippedView> {
        let card = make_card_view(
            mtm,
            CGRect::new(
                CGPoint::new(CARD_X, y),
                CGSize::new(CARD_W, GATEWAY_AUTH_CARD_H),
            ),
        );

        let hdr = make_label(
            mtm,
            "Transport & Auth Mode",
            CGRect::new(CGPoint::new(16.0, 11.0), CGSize::new(260.0, 18.0)),
            NSFont::systemFontOfSize_weight(12.8, 0.30),
            NSColor::colorWithCalibratedWhite_alpha(1.0, 0.94),
        );
        card.addSubview(&hdr);

        let sub = make_single_line_label(
            mtm,
            "Local-only zero-port IPC · peer UID enforced",
            CGRect::new(CGPoint::new(280.0, 13.0), CGSize::new(CARD_W - 296.0, 14.0)),
            NSFont::systemFontOfSize(10.3),
            NSColor::colorWithCalibratedWhite_alpha(1.0, 0.48),
            NSLineBreakMode::ByTruncatingTail,
        );
        sub.setAlignment(NSTextAlignment::Right);
        card.addSubview(&sub);

        let auth_strip = build_auth_mode_strip(
            mtm,
            CGRect::new(CGPoint::new(16.0, 35.0), CGSize::new(CARD_W - 32.0, 38.0)),
            self.ivars().active_auth_mode.get(),
        );
        card.addSubview(&auth_strip.container);
        *self.ivars().gateway_auth_strip.borrow_mut() = Some(auth_strip);

        let foot = make_single_line_label(
            mtm,
            "Clients connect via stdio (`tyhub --mcp --profile <client>`) over this local Unix socket.",
            CGRect::new(CGPoint::new(16.0, 78.0), CGSize::new(CARD_W - 32.0, 14.0)),
            NSFont::systemFontOfSize(10.0),
            NSColor::colorWithCalibratedWhite_alpha(1.0, 0.44),
            NSLineBreakMode::ByTruncatingTail,
        );
        card.addSubview(&foot);

        card
    }

    fn build_gateway_card(&self, mtm: MainThreadMarker, y: f64) -> Retained<McpFlippedView> {
        let card = make_card_view(
            mtm,
            CGRect::new(CGPoint::new(CARD_X, y), CGSize::new(CARD_W, GATEWAY_H)),
        );

        let hdr = make_label(
            mtm,
            "MCP Gateway · Clients × Services",
            CGRect::new(
                CGPoint::new(GATEWAY_HDR_X, 13.0),
                CGSize::new(GATEWAY_HDR_W, 18.0),
            ),
            NSFont::systemFontOfSize_weight(13.0, 0.32),
            NSColor::colorWithCalibratedWhite_alpha(1.0, 0.96),
        );
        card.addSubview(&hdr);

        // Sleek 2-pill Mode Switcher: Matrix (GUI) ⇄ Policy JSON (Text)
        let mode_seg = make_inset_panel(
            mtm,
            CGRect::new(
                CGPoint::new(GATEWAY_MODE_SEG_X, GATEWAY_MODE_SEG_Y),
                CGSize::new(GATEWAY_MODE_SEG_W, GATEWAY_MODE_SEG_H),
            ),
        );
        let mode_matrix_btn = McpPillButton::new(
            mtm,
            CGRect::new(
                CGPoint::new(4.0, 3.0),
                CGSize::new(GATEWAY_MODE_MATRIX_W, 22.0),
            ),
            "Matrix (GUI)",
            PillStyle::Selected,
            6.0,
            10.5,
            0.28,
            0,
            self,
            sel!(onGatewayModeClicked:),
        );
        mode_matrix_btn.setToolTip(Some(&NSString::from_str(
            "Visual Clients × Services allowlist matrix",
        )));
        mode_seg.addSubview(&mode_matrix_btn);
        *self.ivars().gw_mode_matrix_btn.borrow_mut() = Some(mode_matrix_btn);

        let mode_json_btn = McpPillButton::new(
            mtm,
            CGRect::new(
                CGPoint::new(4.0 + GATEWAY_MODE_MATRIX_W + GATEWAY_MODE_BTN_GAP, 3.0),
                CGSize::new(GATEWAY_MODE_JSON_W, 22.0),
            ),
            "Policy JSON (Text)",
            PillStyle::SidebarIdle,
            6.0,
            10.5,
            0.28,
            1,
            self,
            sel!(onGatewayModeClicked:),
        );
        mode_json_btn.setToolTip(Some(&NSString::from_str(
            "Live declarative gateway-policy.json editor with real-time validation",
        )));
        mode_seg.addSubview(&mode_json_btn);
        *self.ivars().gw_mode_json_btn.borrow_mut() = Some(mode_json_btn);
        card.addSubview(&mode_seg);

        let sub = make_single_line_label(
            mtm,
            "Connect any AI Client once via tyhub — swap agents anytime with zero lock-in.",
            CGRect::new(CGPoint::new(16.0, 38.0), CGSize::new(CARD_W - 32.0, 14.0)),
            NSFont::systemFontOfSize(10.6),
            NSColor::colorWithCalibratedWhite_alpha(1.0, 0.56),
            NSLineBreakMode::ByTruncatingTail,
        );
        card.addSubview(&sub);

        let chk_gw = make_checkbox(
            mtm,
            "Enable MCP Gateway",
            CGRect::new(CGPoint::new(16.0, 54.0), CGSize::new(172.0, 19.0)),
            self,
            sel!(onGatewayToggleChanged:),
        );
        chk_gw.setFont(Some(&NSFont::systemFontOfSize_weight(11.6, 0.28)));
        card.addSubview(&chk_gw);
        *self.ivars().chk_gateway_enabled.borrow_mut() = Some(chk_gw);

        let gw_pill_hint = make_single_line_label(
            mtm,
            "Zero-bloat Lazy search · Keychain isolated",
            CGRect::new(CGPoint::new(196.0, 56.0), CGSize::new(CARD_W - 212.0, 14.0)),
            NSFont::systemFontOfSize(10.2),
            NSColor::colorWithCalibratedWhite_alpha(1.0, 0.44),
            NSLineBreakMode::ByTruncatingTail,
        );
        gw_pill_hint.setAlignment(NSTextAlignment::Right);
        card.addSubview(&gw_pill_hint);
        *self.ivars().gw_pill_hint_lbl.borrow_mut() = Some(gw_pill_hint);

        let gw_toast = make_single_line_label(
            mtm,
            "",
            CGRect::new(CGPoint::new(196.0, 55.0), CGSize::new(CARD_W - 212.0, 16.0)),
            NSFont::systemFontOfSize_weight(10.4, 0.26),
            NSColor::colorWithSRGBRed_green_blue_alpha(0.40, 0.94, 0.72, 0.96),
            NSLineBreakMode::ByTruncatingTail,
        );
        gw_toast.setAlignment(NSTextAlignment::Right);
        card.addSubview(&gw_toast);
        *self.ivars().gateway_toast_lbl.borrow_mut() = Some(gw_toast);

        let div = make_divider(
            mtm,
            CGRect::new(CGPoint::new(16.0, 77.0), CGSize::new(CARD_W - 32.0, 0.75)),
        );
        card.addSubview(&div);

        // ====================================================================
        // Mode A: Matrix (GUI) Container (Clients × Services + Tip Note)
        // ====================================================================
        let matrix_container = McpFlippedView::new(
            mtm,
            CGRect::new(
                CGPoint::new(0.0, GATEWAY_MATRIX_Y),
                CGSize::new(CARD_W, GATEWAY_H - GATEWAY_MATRIX_Y),
            ),
        );

        // Left Column: Registered Clients (~216pt)
        let left_box = make_inset_panel(
            mtm,
            CGRect::new(
                CGPoint::new(GATEWAY_LEFT_X, 0.0),
                CGSize::new(GATEWAY_LEFT_W, GATEWAY_MATRIX_H),
            ),
        );

        let clients_hdr = make_label(
            mtm,
            "AI CLIENTS",
            CGRect::new(CGPoint::new(10.0, 8.0), CGSize::new(124.0, 14.0)),
            NSFont::systemFontOfSize_weight(9.8, 0.35),
            NSColor::colorWithSRGBRed_green_blue_alpha(0.42, 0.90, 0.88, 0.88),
        );
        left_box.addSubview(&clients_hdr);

        let clients_cnt = make_single_line_label(
            mtm,
            "",
            CGRect::new(
                CGPoint::new(GATEWAY_LEFT_W - 76.0, 8.0),
                CGSize::new(66.0, 14.0),
            ),
            NSFont::systemFontOfSize(9.8),
            NSColor::colorWithCalibratedWhite_alpha(1.0, 0.46),
            NSLineBreakMode::ByTruncatingTail,
        );
        clients_cnt.setAlignment(NSTextAlignment::Right);
        left_box.addSubview(&clients_cnt);
        *self.ivars().gw_clients_count_lbl.borrow_mut() = Some(clients_cnt);

        let clients_sv_w = GATEWAY_LEFT_W - 12.0;
        let clients_sv = NSScrollView::initWithFrame(
            mtm.alloc(),
            CGRect::new(
                CGPoint::new(6.0, GATEWAY_CLIENTS_SCROLL_Y),
                CGSize::new(clients_sv_w, GATEWAY_CLIENTS_SCROLL_H),
            ),
        );
        clients_sv.setHasVerticalScroller(true);
        clients_sv.setAutohidesScrollers(true);
        clients_sv.setDrawsBackground(false);
        let clients_doc = McpFlippedView::new(
            mtm,
            CGRect::new(
                CGPoint::new(0.0, 0.0),
                CGSize::new(clients_sv_w, GATEWAY_CLIENTS_SCROLL_H),
            ),
        );
        clients_sv.setDocumentView(Some(&clients_doc));
        left_box.addSubview(&clients_sv);
        *self.ivars().gw_clients_scroll.borrow_mut() = Some(clients_sv);
        *self.ivars().gw_clients_doc.borrow_mut() = Some(clients_doc);

        left_box.addSubview(&make_divider(
            mtm,
            CGRect::new(
                CGPoint::new(8.0, GATEWAY_LEFT_DIV_Y),
                CGSize::new(GATEWAY_LEFT_W - 16.0, 0.75),
            ),
        ));

        let new_client_field = NSTextField::initWithFrame(
            mtm.alloc(),
            CGRect::new(
                CGPoint::new(8.0, GATEWAY_ADD_ROW_Y),
                CGSize::new(GATEWAY_LEFT_W - 74.0, 24.0),
            ),
        );
        new_client_field.setBezeled(true);
        new_client_field.setEditable(true);
        new_client_field.setSelectable(true);
        new_client_field.setUsesSingleLineMode(true);
        new_client_field.setFont(Some(&NSFont::monospacedSystemFontOfSize_weight(10.8, 0.0)));
        new_client_field.setTextColor(Some(&NSColor::whiteColor()));
        new_client_field.setBackgroundColor(Some(&NSColor::colorWithSRGBRed_green_blue_alpha(
            0.036, 0.042, 0.060, 1.0,
        )));
        new_client_field.setPlaceholderString(Some(&NSString::from_str("cursor, gemini-cli…")));
        unsafe {
            new_client_field.setTarget(Some(self));
            new_client_field.setAction(Some(sel!(onGatewayAddClientClicked:)));
        }
        left_box.addSubview(&new_client_field);
        *self.ivars().gw_new_client_field.borrow_mut() = Some(new_client_field);

        let add_btn = McpPillButton::new(
            mtm,
            CGRect::new(
                CGPoint::new(GATEWAY_LEFT_W - 62.0, GATEWAY_ADD_ROW_Y),
                CGSize::new(54.0, 24.0),
            ),
            "+ Add",
            PillStyle::Selected,
            6.5,
            10.8,
            0.28,
            0,
            self,
            sel!(onGatewayAddClientClicked:),
        );
        left_box.addSubview(&add_btn);

        let remove_btn = McpPillButton::new(
            mtm,
            CGRect::new(
                CGPoint::new(8.0, GATEWAY_REMOVE_ROW_Y),
                CGSize::new(96.0, 24.0),
            ),
            "Remove",
            PillStyle::Danger,
            6.5,
            10.5,
            0.24,
            0,
            self,
            sel!(onGatewayRemoveClientClicked:),
        );
        left_box.addSubview(&remove_btn);
        *self.ivars().gw_remove_client_btn.borrow_mut() = Some(remove_btn);

        let remove_hint = make_single_line_label(
            mtm,
            "",
            CGRect::new(
                CGPoint::new(110.0, GATEWAY_REMOVE_ROW_Y + 5.0),
                CGSize::new(GATEWAY_LEFT_W - 118.0, 14.0),
            ),
            NSFont::systemFontOfSize(9.8),
            NSColor::colorWithCalibratedWhite_alpha(1.0, 0.42),
            NSLineBreakMode::ByTruncatingTail,
        );
        remove_hint.setAlignment(NSTextAlignment::Right);
        left_box.addSubview(&remove_hint);
        *self.ivars().gw_remove_hint_lbl.borrow_mut() = Some(remove_hint);

        matrix_container.addSubview(&left_box);

        // ====================================================================
        // Right Column: Selected Client Config & Allowed Services (~382pt)
        // ====================================================================
        let right_box = make_inset_panel(
            mtm,
            CGRect::new(
                CGPoint::new(GATEWAY_RIGHT_X, 0.0),
                CGSize::new(GATEWAY_RIGHT_W, GATEWAY_MATRIX_H),
            ),
        );

        // Selected Client Header (22×22 icon + bold name + Icon… + Reset + Copy Setup)
        let sel_icon_iv = NSImageView::initWithFrame(
            mtm.alloc(),
            CGRect::new(CGPoint::new(10.0, 10.0), CGSize::new(22.0, 22.0)),
        );
        sel_icon_iv.setImageScaling(NSImageScaling::ScaleProportionallyUpOrDown);
        sel_icon_iv.setWantsLayer(true);
        if let Some(l) = sel_icon_iv.layer() {
            l.setCornerRadius(5.0);
            l.setMasksToBounds(true);
        }
        sel_icon_iv.setHidden(true);
        right_box.addSubview(&sel_icon_iv);
        *self.ivars().gw_sel_icon_iv.borrow_mut() = Some(sel_icon_iv);

        let sel_icon_emoji = make_single_line_label(
            mtm,
            "🪶",
            CGRect::new(CGPoint::new(9.0, 10.0), CGSize::new(24.0, 22.0)),
            NSFont::systemFontOfSize(15.5),
            NSColor::whiteColor(),
            NSLineBreakMode::ByClipping,
        );
        sel_icon_emoji.setAlignment(NSTextAlignment::Center);
        right_box.addSubview(&sel_icon_emoji);
        *self.ivars().gw_sel_icon_emoji.borrow_mut() = Some(sel_icon_emoji);

        let sel_name_lbl = make_single_line_label(
            mtm,
            "default",
            CGRect::new(CGPoint::new(38.0, 12.0), CGSize::new(128.0, 18.0)),
            NSFont::systemFontOfSize_weight(12.8, 0.36),
            NSColor::colorWithCalibratedWhite_alpha(1.0, 0.96),
            NSLineBreakMode::ByTruncatingTail,
        );
        right_box.addSubview(&sel_name_lbl);
        *self.ivars().gw_sel_name_lbl.borrow_mut() = Some(sel_name_lbl);

        let icon_btn = McpPillButton::new(
            mtm,
            CGRect::new(CGPoint::new(170.0, 9.0), CGSize::new(54.0, 24.0)),
            "Icon…",
            PillStyle::Neutral,
            6.5,
            10.5,
            0.22,
            0,
            self,
            sel!(onGatewayPickClientIconClicked:),
        );
        icon_btn.setToolTip(Some(&NSString::from_str(
            "Choose local .svg, .png, .jpg, .webp, .icns, or .app icon",
        )));
        right_box.addSubview(&icon_btn);

        let reset_icon_btn = McpPillButton::new(
            mtm,
            CGRect::new(CGPoint::new(228.0, 9.0), CGSize::new(50.0, 24.0)),
            "Reset",
            PillStyle::Neutral,
            6.5,
            10.5,
            0.22,
            0,
            self,
            sel!(onGatewayResetClientIconClicked:),
        );
        reset_icon_btn.setToolTip(Some(&NSString::from_str(
            "Reset to automatic app icon or default emoji",
        )));
        right_box.addSubview(&reset_icon_btn);

        let copy_setup_btn = McpPillButton::new(
            mtm,
            CGRect::new(CGPoint::new(282.0, 9.0), CGSize::new(90.0, 24.0)),
            "Copy Setup",
            PillStyle::Selected,
            6.5,
            10.5,
            0.26,
            0,
            self,
            sel!(onGatewayCopySetupClicked:),
        );
        right_box.addSubview(&copy_setup_btn);
        *self.ivars().gw_copy_setup_btn.borrow_mut() = Some(copy_setup_btn);

        // 3 Client Capability Checkboxes on one compact row
        let chk_en = make_checkbox(
            mtm,
            "Enabled",
            CGRect::new(CGPoint::new(10.0, 40.0), CGSize::new(80.0, 18.0)),
            self,
            sel!(onGatewayClientFlagToggled:),
        );
        chk_en.setFont(Some(&NSFont::systemFontOfSize(11.0)));
        right_box.addSubview(&chk_en);
        *self.ivars().chk_gw_client_enabled.borrow_mut() = Some(chk_en);

        let chk_native = make_checkbox(
            mtm,
            "Native Hub Tools",
            CGRect::new(CGPoint::new(92.0, 40.0), CGSize::new(138.0, 18.0)),
            self,
            sel!(onGatewayClientFlagToggled:),
        );
        chk_native.setFont(Some(&NSFont::systemFontOfSize(11.0)));
        right_box.addSubview(&chk_native);
        *self.ivars().chk_gw_client_native.borrow_mut() = Some(chk_native);

        let chk_gw_srv = make_checkbox(
            mtm,
            "Gateway Services",
            CGRect::new(CGPoint::new(232.0, 40.0), CGSize::new(142.0, 18.0)),
            self,
            sel!(onGatewayClientFlagToggled:),
        );
        chk_gw_srv.setFont(Some(&NSFont::systemFontOfSize(11.0)));
        right_box.addSubview(&chk_gw_srv);
        *self.ivars().chk_gw_client_gateway.borrow_mut() = Some(chk_gw_srv);

        right_box.addSubview(&make_divider(
            mtm,
            CGRect::new(
                CGPoint::new(10.0, 64.0),
                CGSize::new(GATEWAY_RIGHT_W - 20.0, 0.75),
            ),
        ));

        // Allowed Services (MCPs) header + 1-click Manage Services (⌘E) ↗ + All Exposed Services toggle
        let srv_hdr = make_label(
            mtm,
            "ALLOWED SERVICES (MCPS)",
            CGRect::new(
                CGPoint::new(10.0, GATEWAY_SERVICES_HDR_Y + 4.0),
                CGSize::new(172.0, 14.0),
            ),
            NSFont::systemFontOfSize_weight(9.8, 0.35),
            NSColor::colorWithSRGBRed_green_blue_alpha(0.42, 0.90, 0.88, 0.88),
        );
        right_box.addSubview(&srv_hdr);

        let manage_srv_btn = McpPillButton::new(
            mtm,
            CGRect::new(
                CGPoint::new(GATEWAY_RIGHT_W - 166.0, GATEWAY_SERVICES_HDR_Y),
                CGSize::new(156.0, 22.0),
            ),
            "Manage Services (⌘E) ↗",
            PillStyle::Neutral,
            6.0,
            10.2,
            0.26,
            0,
            self,
            sel!(onGatewayManageServicesClicked:),
        );
        manage_srv_btn.setToolTip(Some(&NSString::from_str(
            "Open Jobs & Services Manager (⌘E) to add or configure MCP services",
        )));
        right_box.addSubview(&manage_srv_btn);

        let chk_all_srv = make_checkbox(
            mtm,
            "All Exposed Services",
            CGRect::new(
                CGPoint::new(10.0, GATEWAY_SERVICES_ALL_Y),
                CGSize::new(174.0, 20.0),
            ),
            self,
            sel!(onGatewayAllServicesToggled:),
        );
        chk_all_srv.setFont(Some(&NSFont::systemFontOfSize_weight(11.0, 0.22)));
        right_box.addSubview(&chk_all_srv);
        *self.ivars().chk_gw_all_services.borrow_mut() = Some(chk_all_srv);

        let srv_edit_hint = make_single_line_label(
            mtm,
            "Edit ↗ sets Lazy/Direct & Secrets",
            CGRect::new(
                CGPoint::new(190.0, GATEWAY_SERVICES_ALL_Y + 3.0),
                CGSize::new(GATEWAY_RIGHT_W - 200.0, 14.0),
            ),
            NSFont::systemFontOfSize(9.8),
            NSColor::colorWithCalibratedWhite_alpha(1.0, 0.42),
            NSLineBreakMode::ByTruncatingTail,
        );
        srv_edit_hint.setAlignment(NSTextAlignment::Right);
        right_box.addSubview(&srv_edit_hint);

        // Scrollable Services List
        let srv_sv_w = GATEWAY_RIGHT_W - 16.0;
        let srv_sv = NSScrollView::initWithFrame(
            mtm.alloc(),
            CGRect::new(
                CGPoint::new(8.0, GATEWAY_SERVICES_SCROLL_Y),
                CGSize::new(srv_sv_w, GATEWAY_SERVICES_SCROLL_H),
            ),
        );
        srv_sv.setHasVerticalScroller(true);
        srv_sv.setAutohidesScrollers(true);
        srv_sv.setDrawsBackground(false);
        let srv_doc = McpFlippedView::new(
            mtm,
            CGRect::new(
                CGPoint::new(0.0, 0.0),
                CGSize::new(srv_sv_w, GATEWAY_SERVICES_SCROLL_H),
            ),
        );
        srv_sv.setDocumentView(Some(&srv_doc));
        right_box.addSubview(&srv_sv);
        *self.ivars().gw_services_scroll.borrow_mut() = Some(srv_sv);
        *self.ivars().gw_services_doc.borrow_mut() = Some(srv_doc);

        matrix_container.addSubview(&right_box);

        let note = make_multiline_label(
            mtm,
            "Tip: Downstream MCPs default to Off. Configure exposure (Lazy / Direct), Standby, custom icons, and Keychain secrets in Jobs Manager (⌘E).",
            CGRect::new(
                CGPoint::new(16.0, GATEWAY_NOTE_Y - GATEWAY_MATRIX_Y),
                CGSize::new(CARD_W - 32.0, GATEWAY_NOTE_H),
            ),
            NSFont::systemFontOfSize(10.2),
            NSColor::colorWithCalibratedWhite_alpha(1.0, 0.50),
        );
        matrix_container.addSubview(&note);
        card.addSubview(&matrix_container);
        *self.ivars().gw_matrix_container.borrow_mut() = Some(matrix_container);

        // ====================================================================
        // Mode B: Policy JSON (Text) Real-Time Editor Container
        // ====================================================================
        let policy_container = McpFlippedView::new(
            mtm,
            CGRect::new(
                CGPoint::new(GATEWAY_POLICY_X, GATEWAY_POLICY_Y),
                CGSize::new(GATEWAY_POLICY_W, GATEWAY_POLICY_H),
            ),
        );
        policy_container.setHidden(true);

        // Top Toolbar (Push-bezel-safe >= 10pt gaps)
        let tb = compute_policy_toolbar_layout();
        let apply_btn = McpPillButton::new(
            mtm,
            CGRect::new(
                CGPoint::new(tb.apply_x, GATEWAY_POLICY_TOOLBAR_Y),
                CGSize::new(GATEWAY_POLICY_APPLY_W, GATEWAY_POLICY_TOOLBAR_H),
            ),
            "Apply & Save",
            PillStyle::Emerald,
            6.5,
            10.8,
            0.30,
            0,
            self,
            sel!(onGatewayPolicyApplyClicked:),
        );
        policy_container.addSubview(&apply_btn);
        *self.ivars().gw_policy_apply_btn.borrow_mut() = Some(apply_btn);

        let format_btn = McpPillButton::new(
            mtm,
            CGRect::new(
                CGPoint::new(tb.format_x, GATEWAY_POLICY_TOOLBAR_Y),
                CGSize::new(GATEWAY_POLICY_FORMAT_W, GATEWAY_POLICY_TOOLBAR_H),
            ),
            "Format",
            PillStyle::Neutral,
            6.5,
            10.6,
            0.24,
            0,
            self,
            sel!(onGatewayPolicyFormatClicked:),
        );
        format_btn.setToolTip(Some(&NSString::from_str(
            "Pretty-print valid gateway policy JSON",
        )));
        policy_container.addSubview(&format_btn);

        let reload_btn = McpPillButton::new(
            mtm,
            CGRect::new(
                CGPoint::new(tb.reload_x, GATEWAY_POLICY_TOOLBAR_Y),
                CGSize::new(GATEWAY_POLICY_RELOAD_W, GATEWAY_POLICY_TOOLBAR_H),
            ),
            "Reload",
            PillStyle::Neutral,
            6.5,
            10.6,
            0.24,
            0,
            self,
            sel!(onGatewayPolicyReloadClicked:),
        );
        reload_btn.setToolTip(Some(&NSString::from_str(
            "Reload effective policy from gateway-policy.json / config",
        )));
        policy_container.addSubview(&reload_btn);

        let file_hint_lbl = make_single_line_label(
            mtm,
            "gateway-policy.json",
            CGRect::new(
                CGPoint::new(tb.hint_x, GATEWAY_POLICY_TOOLBAR_Y + 6.0),
                CGSize::new(tb.hint_w, 14.0),
            ),
            NSFont::monospacedSystemFontOfSize_weight(9.8, 0.0),
            NSColor::colorWithCalibratedWhite_alpha(1.0, 0.40),
            NSLineBreakMode::ByTruncatingMiddle,
        );
        file_hint_lbl.setAlignment(NSTextAlignment::Center);
        policy_container.addSubview(&file_hint_lbl);

        let open_file_btn = McpPillButton::new(
            mtm,
            CGRect::new(
                CGPoint::new(tb.open_x, GATEWAY_POLICY_TOOLBAR_Y),
                CGSize::new(GATEWAY_POLICY_OPEN_W, GATEWAY_POLICY_TOOLBAR_H),
            ),
            "Open File",
            PillStyle::Neutral,
            6.5,
            10.5,
            0.24,
            0,
            self,
            sel!(onGatewayPolicyOpenFileClicked:),
        );
        open_file_btn.setToolTip(Some(&NSString::from_str(
            "Reveal ~/.config/tachyon-hub/gateway-policy.json in Finder (writes default if missing)",
        )));
        policy_container.addSubview(&open_file_btn);

        let schema_btn = McpPillButton::new(
            mtm,
            CGRect::new(
                CGPoint::new(tb.schema_x, GATEWAY_POLICY_TOOLBAR_Y),
                CGSize::new(GATEWAY_POLICY_SCHEMA_W, GATEWAY_POLICY_TOOLBAR_H),
            ),
            "Schema",
            PillStyle::Neutral,
            6.5,
            10.5,
            0.24,
            0,
            self,
            sel!(onGatewayPolicyOpenSchemaClicked:),
        );
        schema_btn.setToolTip(Some(&NSString::from_str(
            "Ensure & reveal ~/.config/tachyon-hub/gateway-policy.schema.json (Draft 2020-12)",
        )));
        policy_container.addSubview(&schema_btn);

        // Live Status Strip
        let status_box = McpFlippedView::new(
            mtm,
            CGRect::new(
                CGPoint::new(0.0, GATEWAY_POLICY_STATUS_Y),
                CGSize::new(GATEWAY_POLICY_W, GATEWAY_POLICY_STATUS_H),
            ),
        );
        status_box.setWantsLayer(true);
        if let Some(l) = status_box.layer() {
            l.setCornerRadius(6.5);
            l.setMasksToBounds(true);
            l.setBorderWidth(0.75);
        }
        let status_lbl = make_single_line_label(
            mtm,
            "✓ Valid policy · schema v1",
            CGRect::new(CGPoint::new(10.0, 4.5), CGSize::new(GATEWAY_POLICY_W - 20.0, 15.0)),
            NSFont::systemFontOfSize_weight(10.6, 0.28),
            NSColor::colorWithSRGBRed_green_blue_alpha(0.46, 0.98, 0.76, 1.0),
            NSLineBreakMode::ByTruncatingTail,
        );
        status_box.addSubview(&status_lbl);
        policy_container.addSubview(&status_box);
        *self.ivars().gw_policy_status_box.borrow_mut() = Some(status_box);
        *self.ivars().gw_policy_status_lbl.borrow_mut() = Some(status_lbl);

        // Editable Monospace Dark-Glass JSON Editor (zero smart-quote corruption!)
        let (policy_sv, policy_tv) = make_editable_code_text_view(
            mtm,
            CGRect::new(
                CGPoint::new(0.0, GATEWAY_POLICY_EDITOR_Y),
                CGSize::new(GATEWAY_POLICY_W, GATEWAY_POLICY_EDITOR_H),
            ),
            11.0,
        );
        let nc = NSNotificationCenter::defaultCenter();
        unsafe {
            nc.addObserver_selector_name_object(
                self,
                sel!(onGatewayPolicyTextChanged:),
                Some(NSTextDidChangeNotification),
                Some(&policy_tv),
            );
        }
        policy_container.addSubview(&policy_sv);
        *self.ivars().gw_policy_text_view.borrow_mut() = Some(policy_tv);

        // Compact Scrollable Monospace Diagnostics Box (~82pt)
        let (diag_sv, diag_tv) = make_code_text_view(
            mtm,
            CGRect::new(
                CGPoint::new(0.0, GATEWAY_POLICY_DIAG_Y),
                CGSize::new(GATEWAY_POLICY_W, GATEWAY_POLICY_DIAG_H),
            ),
            10.2,
        );
        diag_sv.setBackgroundColor(&NSColor::colorWithSRGBRed_green_blue_alpha(
            0.034, 0.040, 0.056, 1.0,
        ));
        diag_tv.setBackgroundColor(&NSColor::colorWithSRGBRed_green_blue_alpha(
            0.034, 0.040, 0.056, 1.0,
        ));
        diag_tv.setString(&NSString::from_str("✓ No syntax or semantic issues."));
        policy_container.addSubview(&diag_sv);
        *self.ivars().gw_policy_diag_text_view.borrow_mut() = Some(diag_tv);

        card.addSubview(&policy_container);
        *self.ivars().gw_policy_container.borrow_mut() = Some(policy_container);

        card
    }

    fn build_privacy_card(&self, mtm: MainThreadMarker, y: f64) -> Retained<McpFlippedView> {
        let card = make_card_view(
            mtm,
            CGRect::new(CGPoint::new(CARD_X, y), CGSize::new(CARD_W, PRIVACY_H)),
        );

        let hdr = make_label(
            mtm,
            "Privacy & Hygiene",
            CGRect::new(CGPoint::new(16.0, 12.0), CGSize::new(240.0, 18.0)),
            NSFont::systemFontOfSize_weight(13.0, 0.30),
            NSColor::colorWithCalibratedWhite_alpha(1.0, 0.94),
        );
        card.addSubview(&hdr);

        let sub = make_label(
            mtm,
            "Filtered locally before any response leaves TachyonHub",
            CGRect::new(CGPoint::new(CARD_W - 340.0, 14.0), CGSize::new(324.0, 15.0)),
            NSFont::systemFontOfSize(10.5),
            NSColor::colorWithCalibratedWhite_alpha(1.0, 0.48),
        );
        sub.setAlignment(NSTextAlignment::Right);
        card.addSubview(&sub);

        let chk_w = CARD_W - 32.0;
        let chk_vis = make_checkbox(
            mtm,
            "Respect agent_visibility (hide Incognito windows & private provider items)",
            CGRect::new(CGPoint::new(16.0, 38.0), CGSize::new(chk_w, 20.0)),
            self,
            sel!(onCheckboxToggled:),
        );
        let chk_strip = make_checkbox(
            mtm,
            "Strip URL query strings & fragments (?token=…, #…)",
            CGRect::new(CGPoint::new(16.0, 63.0), CGSize::new(chk_w, 20.0)),
            self,
            sel!(onCheckboxToggled:),
        );
        let chk_urls = make_checkbox(
            mtm,
            "Include browser URLs in Activity (uncheck for titles only)",
            CGRect::new(CGPoint::new(16.0, 88.0), CGSize::new(chk_w, 20.0)),
            self,
            sel!(onCheckboxToggled:),
        );
        let chk_safari = make_checkbox(
            mtm,
            "Exclude all Safari tabs from MCP",
            CGRect::new(CGPoint::new(16.0, 113.0), CGSize::new(chk_w, 20.0)),
            self,
            sel!(onCheckboxToggled:),
        );
        let chk_redact = make_checkbox(
            mtm,
            "Redact API keys & bearer tokens in text / clipboard / job logs",
            CGRect::new(CGPoint::new(16.0, 138.0), CGSize::new(chk_w, 20.0)),
            self,
            sel!(onCheckboxToggled:),
        );

        card.addSubview(&chk_vis);
        card.addSubview(&chk_strip);
        card.addSubview(&chk_urls);
        card.addSubview(&chk_safari);
        card.addSubview(&chk_redact);

        *self.ivars().chk_respect_visibility.borrow_mut() = Some(chk_vis);
        *self.ivars().chk_strip_query.borrow_mut() = Some(chk_strip);
        *self.ivars().chk_include_urls.borrow_mut() = Some(chk_urls);
        *self.ivars().chk_exclude_safari.borrow_mut() = Some(chk_safari);
        *self.ivars().chk_redact_secrets.borrow_mut() = Some(chk_redact);

        let div = make_divider(
            mtm,
            CGRect::new(CGPoint::new(16.0, 167.0), CGSize::new(CARD_W - 32.0, 0.75)),
        );
        card.addSubview(&div);

        let dom_lbl = make_label(
            mtm,
            "Excluded domains / keywords (comma-separated)",
            CGRect::new(CGPoint::new(16.0, 176.0), CGSize::new(400.0, 16.0)),
            NSFont::systemFontOfSize_weight(11.5, 0.22),
            NSColor::colorWithCalibratedWhite_alpha(1.0, 0.76),
        );
        card.addSubview(&dom_lbl);

        let dom_fb = make_label(
            mtm,
            "",
            CGRect::new(CGPoint::new(CARD_W - 196.0, 176.0), CGSize::new(180.0, 16.0)),
            NSFont::systemFontOfSize_weight(11.0, 0.25),
            NSColor::colorWithSRGBRed_green_blue_alpha(0.40, 0.94, 0.72, 0.96),
        );
        dom_fb.setAlignment(NSTextAlignment::Right);
        card.addSubview(&dom_fb);
        *self.ivars().domains_feedback_lbl.borrow_mut() = Some(dom_fb);

        let dom_field = NSTextField::initWithFrame(
            mtm.alloc(),
            CGRect::new(CGPoint::new(16.0, 197.0), CGSize::new(CARD_W - 108.0, 24.0)),
        );
        dom_field.setBezeled(true);
        dom_field.setEditable(true);
        dom_field.setSelectable(true);
        dom_field.setUsesSingleLineMode(true);
        dom_field.setFont(Some(&NSFont::monospacedSystemFontOfSize_weight(11.5, 0.0)));
        dom_field.setTextColor(Some(&NSColor::whiteColor()));
        dom_field.setBackgroundColor(Some(&NSColor::colorWithSRGBRed_green_blue_alpha(
            0.055, 0.064, 0.088, 1.0,
        )));
        dom_field.setPlaceholderString(Some(&NSString::from_str(
            "1password, bitwarden, mail.proton, accounts.google, bank",
        )));
        unsafe {
            dom_field.setTarget(Some(self));
            dom_field.setAction(Some(sel!(onSaveDomainsClicked:)));
        }
        card.addSubview(&dom_field);
        *self.ivars().domains_field.borrow_mut() = Some(dom_field);

        let save_btn = McpPillButton::new(
            mtm,
            CGRect::new(CGPoint::new(CARD_W - 84.0, 196.0), CGSize::new(68.0, 26.0)),
            "Save",
            PillStyle::Selected,
            7.0,
            11.5,
            0.28,
            0,
            self,
            sel!(onSaveDomainsClicked:),
        );
        card.addSubview(&save_btn);

        card
    }

    fn build_capabilities_card(&self, mtm: MainThreadMarker, y: f64) -> Retained<McpFlippedView> {
        let card = make_card_view(
            mtm,
            CGRect::new(CGPoint::new(CARD_X, y), CGSize::new(CARD_W, CAPABILITIES_H)),
        );

        let hdr = make_label(
            mtm,
            "Exposed Capabilities (Services · Context · System)",
            CGRect::new(CGPoint::new(16.0, 12.0), CGSize::new(348.0, 18.0)),
            NSFont::systemFontOfSize_weight(13.0, 0.30),
            NSColor::colorWithCalibratedWhite_alpha(1.0, 0.94),
        );
        card.addSubview(&hdr);

        let sub = make_label(
            mtm,
            "Read-only defaults · sensitive scopes opt-in",
            CGRect::new(CGPoint::new(CARD_W - 264.0, 14.0), CGSize::new(248.0, 15.0)),
            NSFont::systemFontOfSize(10.5),
            NSColor::colorWithCalibratedWhite_alpha(1.0, 0.48),
        );
        sub.setAlignment(NSTextAlignment::Right);
        card.addSubview(&sub);

        let col1_x = 16.0;
        let col1_w = 324.0;
        let col2_x = 354.0;
        let col2_w = CARD_W - col2_x - 16.0; // 270.0

        let left_hdr = make_label(
            mtm,
            "DEFAULT ON · CONTEXT & SYSTEM (READ-ONLY)",
            CGRect::new(CGPoint::new(col1_x, 38.0), CGSize::new(col1_w, 14.0)),
            NSFont::systemFontOfSize_weight(10.0, 0.35),
            NSColor::colorWithSRGBRed_green_blue_alpha(0.42, 0.90, 0.88, 0.86),
        );
        card.addSubview(&left_hdr);

        let right_hdr = make_label(
            mtm,
            "OPT-IN · CONTEXT & FOCUS (SENSITIVE)",
            CGRect::new(CGPoint::new(col2_x, 38.0), CGSize::new(col2_w, 14.0)),
            NSFont::systemFontOfSize_weight(10.0, 0.35),
            NSColor::colorWithSRGBRed_green_blue_alpha(0.98, 0.78, 0.36, 0.90),
        );
        card.addSubview(&right_hdr);

        let vdiv = make_divider(
            mtm,
            CGRect::new(CGPoint::new(col2_x - 10.0, 38.0), CGSize::new(0.75, 92.0)),
        );
        card.addSubview(&vdiv);

        // Left column (Read-Only: Context & System)
        let chk_act = make_checkbox(
            mtm,
            "Context · Activity (tabs, windows & providers)",
            CGRect::new(CGPoint::new(col1_x, 58.0), CGSize::new(col1_w, 20.0)),
            self,
            sel!(onCheckboxToggled:),
        );
        let chk_tasks = make_checkbox(
            mtm,
            "System Processes (Procs) — CPU & RAM",
            CGRect::new(CGPoint::new(col1_x, 84.0), CGSize::new(col1_w, 20.0)),
            self,
            sel!(onCheckboxToggled:),
        );
        let chk_disk = make_checkbox(
            mtm,
            "System · Disk Diagnostics (read-only storage scan)",
            CGRect::new(CGPoint::new(col1_x, 110.0), CGSize::new(col1_w, 20.0)),
            self,
            sel!(onCheckboxToggled:),
        );

        // Right column (Opt-In: Context & Focus)
        let chk_focus = make_checkbox(
            mtm,
            "Context · Focus Actions (switch tab/win)",
            CGRect::new(CGPoint::new(col2_x, 58.0), CGSize::new(col2_w, 20.0)),
            self,
            sel!(onCheckboxToggled:),
        );
        let chk_shots = make_checkbox(
            mtm,
            "Context · Recent Shots (temp metadata)",
            CGRect::new(CGPoint::new(col2_x, 84.0), CGSize::new(col2_w, 20.0)),
            self,
            sel!(onCheckboxToggled:),
        );
        let chk_clip = make_checkbox(
            mtm,
            "Context · Clipboard History (snippets)",
            CGRect::new(CGPoint::new(col2_x, 110.0), CGSize::new(col2_w, 20.0)),
            self,
            sel!(onCheckboxToggled:),
        );

        card.addSubview(&chk_act);
        card.addSubview(&chk_tasks);
        card.addSubview(&chk_disk);
        card.addSubview(&chk_focus);
        card.addSubview(&chk_shots);
        card.addSubview(&chk_clip);

        // Full-width opt-in Services section (default OFF)
        let hdiv = make_divider(
            mtm,
            CGRect::new(CGPoint::new(16.0, 138.0), CGSize::new(CARD_W - 32.0, 0.75)),
        );
        card.addSubview(&hdiv);

        let jobs_hdr = make_label(
            mtm,
            "OPT-IN · SERVICES (LOCAL SERVERS, MCP, CRON & ONE-SHOT)",
            CGRect::new(CGPoint::new(16.0, 147.0), CGSize::new(CARD_W - 32.0, 14.0)),
            NSFont::systemFontOfSize_weight(10.0, 0.35),
            NSColor::colorWithSRGBRed_green_blue_alpha(0.98, 0.78, 0.36, 0.90),
        );
        card.addSubview(&jobs_hdr);

        let chk_jobs_read = make_checkbox(
            mtm,
            "Services · Allow reading Services & Logs (list_jobs, get_job_logs)",
            CGRect::new(CGPoint::new(16.0, 166.0), CGSize::new(CARD_W - 32.0, 20.0)),
            self,
            sel!(onCheckboxToggled:),
        );
        let chk_jobs_ctrl = make_checkbox(
            mtm,
            "Services · Allow managing, controlling & probing Services (register, control, probe)",
            CGRect::new(CGPoint::new(16.0, 192.0), CGSize::new(CARD_W - 32.0, 20.0)),
            self,
            sel!(onCheckboxToggled:),
        );
        let jobs_caution = make_multiline_label(
            mtm,
            "Caution: lets local agents register, remove, start, stop, or run Services & dev servers and send loopback HTTP/MCP probes to localhost ports.",
            CGRect::new(CGPoint::new(34.0, 214.0), CGSize::new(CARD_W - 50.0, 28.0)),
            NSFont::systemFontOfSize(10.5),
            NSColor::colorWithSRGBRed_green_blue_alpha(1.0, 0.80, 0.42, 0.82),
        );

        card.addSubview(&chk_jobs_read);
        card.addSubview(&chk_jobs_ctrl);
        card.addSubview(&jobs_caution);

        *self.ivars().chk_cap_activity.borrow_mut() = Some(chk_act);
        *self.ivars().chk_cap_tasks.borrow_mut() = Some(chk_tasks);
        *self.ivars().chk_cap_disk.borrow_mut() = Some(chk_disk);
        *self.ivars().chk_cap_focus.borrow_mut() = Some(chk_focus);
        *self.ivars().chk_cap_shots.borrow_mut() = Some(chk_shots);
        *self.ivars().chk_cap_clipboard.borrow_mut() = Some(chk_clip);
        *self.ivars().chk_cap_jobs_read.borrow_mut() = Some(chk_jobs_read);
        *self.ivars().chk_cap_jobs_control.borrow_mut() = Some(chk_jobs_ctrl);

        card
    }

    fn build_audit_card(&self, mtm: MainThreadMarker, y: f64) -> Retained<McpFlippedView> {
        let card = make_card_view(
            mtm,
            CGRect::new(CGPoint::new(CARD_X, y), CGSize::new(CARD_W, AUDIT_H)),
        );

        let hdr = make_label(
            mtm,
            "Recent Agent Calls (last 50)",
            CGRect::new(CGPoint::new(16.0, 13.0), CGSize::new(340.0, 18.0)),
            NSFont::systemFontOfSize_weight(13.0, 0.30),
            NSColor::colorWithCalibratedWhite_alpha(1.0, 0.94),
        );
        card.addSubview(&hdr);

        let refresh_btn = McpPillButton::new(
            mtm,
            CGRect::new(CGPoint::new(CARD_W - 166.0, 10.0), CGSize::new(74.0, 24.0)),
            "Refresh",
            PillStyle::Neutral,
            6.5,
            11.0,
            0.24,
            0,
            self,
            sel!(onRefreshAuditClicked:),
        );
        card.addSubview(&refresh_btn);

        let clear_btn = McpPillButton::new(
            mtm,
            CGRect::new(CGPoint::new(CARD_W - 84.0, 10.0), CGSize::new(68.0, 24.0)),
            "Clear",
            PillStyle::Danger,
            6.5,
            11.0,
            0.24,
            0,
            self,
            sel!(onClearAuditClicked:),
        );
        card.addSubview(&clear_btn);

        let (audit_sv, audit_tv) = make_code_text_view(
            mtm,
            CGRect::new(CGPoint::new(16.0, 42.0), CGSize::new(CARD_W - 32.0, AUDIT_H - 56.0)),
            10.8,
        );
        audit_tv.setString(&NSString::from_str("No agent calls recorded yet."));
        card.addSubview(&audit_sv);
        *self.ivars().audit_text_view.borrow_mut() = Some(audit_tv);

        card
    }

    // ========================================================================
    // State Synchronization & Relayout
    // ========================================================================

    fn sync_all_controls(&self, cfg: &AgentApiConfig, serving: bool, force_domains_field: bool) {
        *self.ivars().config.borrow_mut() = cfg.clone();
        self.ivars().serving.set(serving);

        self.update_hero_and_connect_visibility(cfg, serving);
        self.sync_gateway_controls(cfg, false);

        set_checkbox(&self.ivars().chk_respect_visibility, cfg.respect_agent_visibility);
        set_checkbox(&self.ivars().chk_strip_query, cfg.strip_url_query_params);
        set_checkbox(&self.ivars().chk_include_urls, cfg.include_browser_urls);
        set_checkbox(&self.ivars().chk_exclude_safari, cfg.exclude_safari_tabs);
        set_checkbox(&self.ivars().chk_redact_secrets, cfg.redact_secrets);

        set_checkbox(&self.ivars().chk_cap_activity, cfg.allow_activity_read);
        set_checkbox(&self.ivars().chk_cap_tasks, cfg.allow_tasks_read);
        set_checkbox(&self.ivars().chk_cap_disk, cfg.allow_disk_diagnostics);
        set_checkbox(&self.ivars().chk_cap_focus, cfg.allow_focus_actions);
        set_checkbox(&self.ivars().chk_cap_shots, cfg.allow_shots_read);
        set_checkbox(&self.ivars().chk_cap_clipboard, cfg.allow_clipboard_read);
        set_checkbox(&self.ivars().chk_cap_jobs_read, cfg.allow_jobs_read);
        set_checkbox(&self.ivars().chk_cap_jobs_control, cfg.allow_jobs_control);

        let domains_changed = *self.ivars().last_synced_domains.borrow() != cfg.excluded_domains;
        if force_domains_field || domains_changed {
            *self.ivars().last_synced_domains.borrow_mut() = cfg.excluded_domains.clone();
            if let Some(f) = self.ivars().domains_field.borrow().as_ref() {
                f.setStringValue(&NSString::from_str(&format_excluded_domains(
                    &cfg.excluded_domains,
                )));
            }
        }
    }

    fn update_hero_and_connect_visibility(&self, cfg: &AgentApiConfig, serving: bool) {
        if let Some(btn) = self.ivars().serve_toggle_btn.borrow().as_ref() {
            if serving {
                btn.set_label_and_style("● Serving  ON", PillStyle::Emerald);
            } else if cfg.enabled {
                btn.set_label_and_style("◌ Enabled  OFF", PillStyle::Amber);
            } else {
                btn.set_label_and_style("○ Stopped  OFF", PillStyle::Muted);
            }
        }

        if let Some(hero) = self.ivars().hero_card.borrow().as_ref()
            && let Some(l) = hero.layer()
        {
            CATransaction::begin();
            CATransaction::setDisableActions(true);
            let bd = if serving {
                NSColor::colorWithSRGBRed_green_blue_alpha(0.24, 0.84, 0.64, 0.38).CGColor()
            } else {
                NSColor::colorWithCalibratedWhite_alpha(1.0, 0.11).CGColor()
            };
            l.setBorderColor(Some(&bd));
            CATransaction::commit();
        }

        let serve_on = cfg.enabled || serving;
        if let Some(hint) = self.ivars().connect_hint_lbl.borrow().as_ref() {
            hint.setStringValue(&NSString::from_str(if serve_on {
                "1-click install or copy stdio config"
            } else {
                "Paused while Serve MCP is OFF"
            }));
        }
        if let Some(banner) = self.ivars().connect_off_banner.borrow().as_ref() {
            banner.setHidden(serve_on);
        }
        if let Some(body) = self.ivars().connect_on_body.borrow().as_ref() {
            body.setHidden(!serve_on);
        }

        self.relayout_cards(serve_on);
    }

    fn sync_gateway_controls(&self, cfg: &AgentApiConfig, force_rebuild: bool) {
        let effective_doc = gateway_policy::load_effective_policy(cfg);
        self.update_auth_mode_strips(effective_doc.auth_mode);
        set_checkbox(&self.ivars().chk_gateway_enabled, cfg.gateway_enabled);

        let mcp_jobs: Vec<JobDef> = jobs::load_declarative_jobs()
            .into_iter()
            .filter(|j| j.kind == JobKind::Mcp)
            .collect();
        *self.ivars().gateway_mcp_jobs.borrow_mut() = mcp_jobs.clone();

        if let Some(lbl) = self.ivars().gateway_summary_lbl.borrow().as_ref() {
            let line = format_gateway_summary_line(
                cfg.gateway_enabled,
                cfg.agent_profiles.len(),
                &mcp_jobs,
            );
            lbl.setStringValue(&NSString::from_str(&line));
            let color = if cfg.gateway_enabled {
                NSColor::colorWithSRGBRed_green_blue_alpha(0.42, 0.92, 0.88, 0.94)
            } else {
                NSColor::colorWithCalibratedWhite_alpha(1.0, 0.56)
            };
            lbl.setTextColor(Some(&color));
        }

        // Ensure selected client exists in agent_profiles
        let selected_name = {
            let mut sel = self.ivars().selected_gateway_profile.borrow_mut();
            let exists = cfg
                .agent_profiles
                .iter()
                .any(|p| p.name.trim().eq_ignore_ascii_case(&sel));
            if !exists {
                *sel = cfg
                    .agent_profiles
                    .iter()
                    .find(|p| p.name.trim().eq_ignore_ascii_case("default"))
                    .or_else(|| cfg.agent_profiles.first())
                    .map(|p| p.name.clone())
                    .unwrap_or_else(|| "default".to_string());
            }
            sel.clone()
        };

        // Check render cache so re-entrant refresh_status does not rebuild subviews redundantly
        let render_key = GatewayRenderKey {
            profiles: cfg.agent_profiles.clone(),
            selected: selected_name.clone(),
            mcp_jobs: mcp_jobs.clone(),
        };
        if !force_rebuild
            && self
                .ivars()
                .gateway_last_render_key
                .borrow()
                .as_ref()
                == Some(&render_key)
        {
            return;
        }
        *self.ivars().gateway_last_render_key.borrow_mut() = Some(render_key);

        let mtm = MainThreadMarker::from(self);
        self.rebuild_gateway_clients_list(mtm, &cfg.agent_profiles, &selected_name, &mcp_jobs);

        let selected_prof = cfg
            .agent_profiles
            .iter()
            .find(|p| p.name.trim().eq_ignore_ascii_case(&selected_name));

        // Update Remove button & hint (disabled for built-in "default")
        let is_default = selected_name.trim().eq_ignore_ascii_case("default");
        if let Some(btn) = self.ivars().gw_remove_client_btn.borrow().as_ref() {
            btn.set_enabled_with_style(
                !is_default && selected_prof.is_some(),
                if is_default || selected_prof.is_none() {
                    PillStyle::Muted
                } else {
                    PillStyle::Danger
                },
            );
        }
        if let Some(hint) = self.ivars().gw_remove_hint_lbl.borrow().as_ref() {
            hint.setStringValue(&NSString::from_str(if is_default {
                "Built-in default"
            } else {
                ""
            }));
        }

        // Update Right Column Selected Client Header & Checkboxes
        if let Some(prof) = selected_prof {
            if let Some(name_lbl) = self.ivars().gw_sel_name_lbl.borrow().as_ref() {
                name_lbl.setStringValue(&NSString::from_str(&prof.name));
            }
            if let Some(copy_btn) = self.ivars().gw_copy_setup_btn.borrow().as_ref() {
                copy_btn.setToolTip(Some(&NSString::from_str(&format_profile_mcp_command(
                    &prof.name,
                ))));
            }
            let icon_img = icons::load_client_icon(prof);
            if let Some(iv) = self.ivars().gw_sel_icon_iv.borrow().as_ref()
                && let Some(em) = self.ivars().gw_sel_icon_emoji.borrow().as_ref()
            {
                if let Some(img) = icon_img {
                    iv.setImage(Some(&img));
                    iv.setHidden(false);
                    em.setHidden(true);
                } else {
                    iv.setImage(None);
                    iv.setHidden(true);
                    em.setStringValue(&NSString::from_str(prof.effective_icon()));
                    em.setHidden(false);
                }
            }
            set_checkbox(&self.ivars().chk_gw_client_enabled, prof.enabled);
            set_checkbox(&self.ivars().chk_gw_client_native, prof.allow_native_tools);
            set_checkbox(&self.ivars().chk_gw_client_gateway, prof.allow_gateway_tools);
            set_checkbox(
                &self.ivars().chk_gw_all_services,
                prof.allow_gateway_tools && prof.allowed_mcp_jobs.is_empty(),
            );
        }

        self.rebuild_gateway_services_list(mtm, selected_prof, &mcp_jobs);
    }

    fn rebuild_gateway_clients_list(
        &self,
        mtm: MainThreadMarker,
        profiles: &[AgentProfile],
        selected_name: &str,
        mcp_jobs: &[JobDef],
    ) {
        if let Some(cnt_lbl) = self.ivars().gw_clients_count_lbl.borrow().as_ref() {
            let label = format!(
                "{} {}",
                profiles.len(),
                if profiles.len() == 1 { "client" } else { "clients" }
            );
            cnt_lbl.setStringValue(&NSString::from_str(&label));
        }

        let Some(doc) = self.ivars().gw_clients_doc.borrow().clone() else {
            return;
        };
        let saved_y = self
            .ivars()
            .gw_clients_scroll
            .borrow()
            .as_ref()
            .map(|sv| sv.documentVisibleRect().origin.y)
            .unwrap_or(0.0);

        let old_rows = std::mem::take(&mut *self.ivars().gw_client_row_views.borrow_mut());
        for v in old_rows {
            v.removeFromSuperview();
        }

        let doc_w = GATEWAY_LEFT_W - 12.0; // 204.0
        let content_h = (profiles.len() as f64 * GATEWAY_CLIENT_ROW_STRIDE + 4.0)
            .max(GATEWAY_CLIENTS_SCROLL_H);
        doc.setFrame(CGRect::new(
            CGPoint::new(0.0, 0.0),
            CGSize::new(doc_w, content_h),
        ));

        let row_w = doc_w - 8.0; // 196.0
        let mut new_rows = Vec::with_capacity(profiles.len());
        for (idx, prof) in profiles.iter().enumerate() {
            let ry = 2.0 + idx as f64 * GATEWAY_CLIENT_ROW_STRIDE;
            let is_selected = prof.name.trim().eq_ignore_ascii_case(selected_name);
            let row_btn = McpPillButton::new(
                mtm,
                CGRect::new(
                    CGPoint::new(4.0, ry),
                    CGSize::new(row_w, GATEWAY_CLIENT_ROW_H),
                ),
                "",
                if is_selected {
                    PillStyle::Selected
                } else {
                    PillStyle::SidebarIdle
                },
                7.0,
                11.0,
                0.22,
                idx,
                self,
                sel!(onGatewayClientRowClicked:),
            );
            row_btn.setToolTip(Some(&NSString::from_str(&format!(
                "{} — {} ({})",
                prof.name,
                format_profile_scope_label(Some(prof)),
                format_profile_mcp_command(&prof.name)
            ))));

            // 18×18 rounded client icon (real .app / local .svg/.png, or emoji fallback)
            if let Some(img) = icons::load_client_icon(prof) {
                let iv = NSImageView::initWithFrame(
                    mtm.alloc(),
                    CGRect::new(CGPoint::new(7.0, 6.0), CGSize::new(18.0, 18.0)),
                );
                iv.setImageScaling(NSImageScaling::ScaleProportionallyUpOrDown);
                iv.setWantsLayer(true);
                if let Some(l) = iv.layer() {
                    l.setCornerRadius(4.0);
                    l.setMasksToBounds(true);
                }
                iv.setImage(Some(&img));
                row_btn.addSubview(&iv);
            } else {
                let emoji = make_single_line_label(
                    mtm,
                    prof.effective_icon(),
                    CGRect::new(CGPoint::new(6.0, 5.0), CGSize::new(20.0, 20.0)),
                    NSFont::systemFontOfSize(13.0),
                    NSColor::whiteColor(),
                    NSLineBreakMode::ByClipping,
                );
                emoji.setAlignment(NSTextAlignment::Center);
                row_btn.addSubview(&emoji);
            }

            let name_color = if prof.enabled {
                NSColor::colorWithCalibratedWhite_alpha(1.0, if is_selected { 0.98 } else { 0.88 })
            } else {
                NSColor::colorWithCalibratedWhite_alpha(1.0, 0.42)
            };
            let name_lbl = make_single_line_label(
                mtm,
                &prof.name,
                CGRect::new(CGPoint::new(30.0, 7.0), CGSize::new(112.0, 16.0)),
                NSFont::systemFontOfSize_weight(11.2, if is_selected { 0.34 } else { 0.22 }),
                name_color,
                NSLineBreakMode::ByTruncatingTail,
            );
            row_btn.addSubview(&name_lbl);

            let (pill_text, pill_tone) = format_client_scope_pill(prof, mcp_jobs);
            let pill = make_scope_pill(
                mtm,
                CGRect::new(CGPoint::new(row_w - 50.0, 7.0), CGSize::new(44.0, 16.0)),
                &pill_text,
                pill_tone,
            );
            row_btn.addSubview(&pill);

            doc.addSubview(&row_btn);
            new_rows.push(row_btn);
        }
        *self.ivars().gw_client_row_views.borrow_mut() = new_rows;

        let max_y = (content_h - GATEWAY_CLIENTS_SCROLL_H).max(0.0);
        doc.scrollPoint(CGPoint::new(0.0, saved_y.min(max_y)));
    }

    fn rebuild_gateway_services_list(
        &self,
        mtm: MainThreadMarker,
        profile: Option<&AgentProfile>,
        mcp_jobs: &[JobDef],
    ) {
        let Some(doc) = self.ivars().gw_services_doc.borrow().clone() else {
            return;
        };
        let saved_y = self
            .ivars()
            .gw_services_scroll
            .borrow()
            .as_ref()
            .map(|sv| sv.documentVisibleRect().origin.y)
            .unwrap_or(0.0);

        let old_views = std::mem::take(&mut *self.ivars().gw_service_row_views.borrow_mut());
        for v in old_views {
            v.removeFromSuperview();
        }
        self.ivars().gw_service_checkboxes.borrow_mut().clear();

        let doc_w = GATEWAY_RIGHT_W - 16.0; // 366.0
        let content_h = (mcp_jobs.len() as f64 * GATEWAY_SERVICE_ROW_STRIDE + 4.0)
            .max(GATEWAY_SERVICES_SCROLL_H);
        doc.setFrame(CGRect::new(
            CGPoint::new(0.0, 0.0),
            CGSize::new(doc_w, content_h),
        ));

        if mcp_jobs.is_empty() {
            let empty_box = McpFlippedView::new(
                mtm,
                CGRect::new(CGPoint::new(4.0, 26.0), CGSize::new(doc_w - 8.0, 72.0)),
            );
            let empty_lbl = make_multiline_label(
                mtm,
                "No MCP Services registered yet.\nAdd one in Jobs Manager (⌘E) or via `tyhub jobs register --kind mcp`.",
                CGRect::new(CGPoint::new(10.0, 12.0), CGSize::new(doc_w - 28.0, 48.0)),
                NSFont::systemFontOfSize(11.0),
                NSColor::colorWithCalibratedWhite_alpha(1.0, 0.48),
            );
            empty_lbl.setAlignment(NSTextAlignment::Center);
            empty_box.addSubview(&empty_lbl);
            doc.addSubview(&empty_box);
            *self.ivars().gw_service_row_views.borrow_mut() = vec![empty_box];
            return;
        }

        let row_w = doc_w - 10.0; // 356.0
        let mut new_views = Vec::with_capacity(mcp_jobs.len());
        let mut new_chks = Vec::with_capacity(mcp_jobs.len());

        for (idx, job) in mcp_jobs.iter().enumerate() {
            let ry = 2.0 + idx as f64 * GATEWAY_SERVICE_ROW_STRIDE;
            let row = McpFlippedView::new(
                mtm,
                CGRect::new(
                    CGPoint::new(4.0, ry),
                    CGSize::new(row_w, GATEWAY_SERVICE_ROW_H),
                ),
            );
            row.setWantsLayer(true);
            if let Some(l) = row.layer() {
                l.setCornerRadius(6.5);
                l.setMasksToBounds(true);
                let bg = NSColor::colorWithSRGBRed_green_blue_alpha(0.072, 0.084, 0.114, 0.88)
                    .CGColor();
                let bd = NSColor::colorWithCalibratedWhite_alpha(1.0, 0.075).CGColor();
                l.setBackgroundColor(Some(&bg));
                l.setBorderWidth(0.7);
                l.setBorderColor(Some(&bd));
            }

            let is_off = job.gateway_expose == GatewayExposeMode::Off;
            let is_checked = profile.is_some_and(|p| service_is_checked_for_profile(p, job));

            let chk = make_checkbox(
                mtm,
                "",
                CGRect::new(CGPoint::new(6.0, 8.0), CGSize::new(18.0, 18.0)),
                self,
                sel!(onGatewayServiceCheckboxToggled:),
            );
            chk.setTag(idx as isize);
            chk.setState(if is_checked {
                NSControlStateValueOn
            } else {
                NSControlStateValueOff
            });
            row.addSubview(&chk);

            // 16×16 rounded service icon (custom local image/svg or emoji fallback)
            if let Some(img) = icons::load_job_icon(job) {
                let iv = NSImageView::initWithFrame(
                    mtm.alloc(),
                    CGRect::new(CGPoint::new(27.0, 9.0), CGSize::new(16.0, 16.0)),
                );
                iv.setImageScaling(NSImageScaling::ScaleProportionallyUpOrDown);
                iv.setWantsLayer(true);
                if let Some(l) = iv.layer() {
                    l.setCornerRadius(3.5);
                    l.setMasksToBounds(true);
                }
                iv.setImage(Some(&img));
                row.addSubview(&iv);
            } else {
                let em = make_single_line_label(
                    mtm,
                    job.effective_icon(),
                    CGRect::new(CGPoint::new(26.0, 7.0), CGSize::new(18.0, 18.0)),
                    NSFont::systemFontOfSize(12.0),
                    NSColor::whiteColor(),
                    NSLineBreakMode::ByClipping,
                );
                em.setAlignment(NSTextAlignment::Center);
                row.addSubview(&em);
            }

            let edit_x = row_w - GATEWAY_SERVICE_EDIT_W - 6.0;
            let edit_btn = McpPillButton::new(
                mtm,
                CGRect::new(
                    CGPoint::new(edit_x, 7.0),
                    CGSize::new(GATEWAY_SERVICE_EDIT_W, 20.0),
                ),
                "Edit ↗",
                PillStyle::Neutral,
                5.0,
                9.6,
                0.24,
                idx,
                self,
                sel!(onGatewayEditServiceClicked:),
            );
            edit_btn.setToolTip(Some(&NSString::from_str(&format!(
                "Open '{}' in Jobs Manager (⌘E) to configure Lazy/Direct, Standby, or Keychain Secrets",
                job.title
            ))));
            row.addSubview(&edit_btn);

            if is_off {
                let off_w = 34.0;
                let off_x = edit_x - off_w - 6.0;
                let title_w = (off_x - 6.0 - 48.0).max(40.0);
                let title_lbl = make_single_line_label(
                    mtm,
                    &job.title,
                    CGRect::new(CGPoint::new(48.0, 3.0), CGSize::new(title_w, 15.0)),
                    NSFont::systemFontOfSize_weight(11.0, 0.22),
                    NSColor::colorWithCalibratedWhite_alpha(1.0, 0.62),
                    NSLineBreakMode::ByTruncatingTail,
                );
                row.addSubview(&title_lbl);

                let off_hint = make_single_line_label(
                    mtm,
                    "(Off in Jobs Manager)",
                    CGRect::new(CGPoint::new(48.0, 18.0), CGSize::new(title_w, 13.0)),
                    NSFont::systemFontOfSize(9.5),
                    NSColor::colorWithSRGBRed_green_blue_alpha(1.0, 0.80, 0.42, 0.62),
                    NSLineBreakMode::ByTruncatingTail,
                );
                row.addSubview(&off_hint);

                let off_pill = make_badge_pill(
                    mtm,
                    CGRect::new(CGPoint::new(off_x, 9.0), CGSize::new(off_w, 16.0)),
                    "Off",
                    NSColor::colorWithCalibratedWhite_alpha(1.0, 0.08),
                    NSColor::colorWithCalibratedWhite_alpha(1.0, 0.16),
                    NSColor::colorWithCalibratedWhite_alpha(1.0, 0.56),
                );
                row.addSubview(&off_pill);
            } else {
                let expose_w = 44.0;
                let expose_x = edit_x - expose_w - 6.0;
                let (exp_text, exp_bg, exp_bd, exp_fg) = match job.gateway_expose {
                    GatewayExposeMode::Direct => (
                        "Direct",
                        NSColor::colorWithSRGBRed_green_blue_alpha(0.12, 0.72, 0.48, 0.22),
                        NSColor::colorWithSRGBRed_green_blue_alpha(0.32, 0.92, 0.68, 0.48),
                        NSColor::colorWithSRGBRed_green_blue_alpha(0.48, 0.98, 0.78, 1.0),
                    ),
                    _ => (
                        "Lazy",
                        NSColor::colorWithSRGBRed_green_blue_alpha(0.20, 0.72, 0.86, 0.22),
                        NSColor::colorWithSRGBRed_green_blue_alpha(0.38, 0.88, 0.96, 0.48),
                        NSColor::colorWithSRGBRed_green_blue_alpha(0.64, 0.96, 1.0, 1.0),
                    ),
                };
                let exp_pill = make_badge_pill(
                    mtm,
                    CGRect::new(CGPoint::new(expose_x, 9.0), CGSize::new(expose_w, 16.0)),
                    exp_text,
                    exp_bg,
                    exp_bd,
                    exp_fg,
                );
                row.addSubview(&exp_pill);

                let title_right = if job.standby {
                    let st_w = 50.0;
                    let st_x = expose_x - st_w - 4.0;
                    let standby_pill = make_badge_pill(
                        mtm,
                        CGRect::new(CGPoint::new(st_x, 9.0), CGSize::new(st_w, 16.0)),
                        "Standby",
                        NSColor::colorWithSRGBRed_green_blue_alpha(0.95, 0.70, 0.20, 0.18),
                        NSColor::colorWithSRGBRed_green_blue_alpha(0.98, 0.78, 0.34, 0.46),
                        NSColor::colorWithSRGBRed_green_blue_alpha(1.0, 0.86, 0.50, 0.98),
                    );
                    row.addSubview(&standby_pill);
                    st_x - 6.0
                } else {
                    expose_x - 6.0
                };

                let title_lbl = make_single_line_label(
                    mtm,
                    &job.title,
                    CGRect::new(
                        CGPoint::new(48.0, 9.0),
                        CGSize::new((title_right - 48.0).max(40.0), 16.0),
                    ),
                    NSFont::systemFontOfSize_weight(11.2, 0.24),
                    NSColor::colorWithCalibratedWhite_alpha(1.0, if is_checked { 0.94 } else { 0.56 }),
                    NSLineBreakMode::ByTruncatingTail,
                );
                row.addSubview(&title_lbl);
            }

            doc.addSubview(&row);
            new_chks.push((job.id.clone(), chk));
            new_views.push(row);
        }

        *self.ivars().gw_service_checkboxes.borrow_mut() = new_chks;
        *self.ivars().gw_service_row_views.borrow_mut() = new_views;

        let max_y = (content_h - GATEWAY_SERVICES_SCROLL_H).max(0.0);
        doc.scrollPoint(CGPoint::new(0.0, saved_y.min(max_y)));
    }

    fn set_gateway_toast(&self, msg: &str, tone: FeedbackTone) {
        let has_msg = !msg.trim().is_empty();
        if let Some(hint) = self.ivars().gw_pill_hint_lbl.borrow().as_ref() {
            hint.setHidden(has_msg);
        }
        if let Some(lbl) = self.ivars().gateway_toast_lbl.borrow().as_ref() {
            lbl.setStringValue(&NSString::from_str(msg));
            lbl.setTextColor(Some(&tone_color(tone)));
        }
    }

    fn relayout_cards(&self, serve_on: bool) {
        let layout = compute_card_layout(serve_on);
        if let Some(c) = self.ivars().hero_card.borrow().as_ref() {
            c.setFrame(CGRect::new(
                CGPoint::new(CARD_X, layout.hero_y),
                CGSize::new(CARD_W, HERO_H),
            ));
        }
        if let Some(c) = self.ivars().connect_card.borrow().as_ref() {
            c.setFrame(CGRect::new(
                CGPoint::new(CARD_X, layout.connect_y),
                CGSize::new(CARD_W, layout.connect_h),
            ));
        }
        if let Some(c) = self.ivars().gateway_summary_card.borrow().as_ref() {
            c.setFrame(CGRect::new(
                CGPoint::new(CARD_X, layout.gateway_summary_y),
                CGSize::new(CARD_W, GATEWAY_SUMMARY_H),
            ));
        }
        if let Some(c) = self.ivars().privacy_card.borrow().as_ref() {
            c.setFrame(CGRect::new(
                CGPoint::new(CARD_X, layout.privacy_y),
                CGSize::new(CARD_W, PRIVACY_H),
            ));
        }
        if let Some(c) = self.ivars().capabilities_card.borrow().as_ref() {
            c.setFrame(CGRect::new(
                CGPoint::new(CARD_X, layout.capabilities_y),
                CGSize::new(CARD_W, CAPABILITIES_H),
            ));
        }
        if let Some(c) = self.ivars().audit_card.borrow().as_ref() {
            c.setFrame(CGRect::new(
                CGPoint::new(CARD_X, layout.audit_y),
                CGSize::new(CARD_W, AUDIT_H),
            ));
        }
        if let Some(doc) = self.ivars().doc_view.borrow().as_ref() {
            let min_h = self.ivars().window.contentLayoutRect().size.height;
            doc.setFrame(CGRect::new(
                CGPoint::new(0.0, 0.0),
                CGSize::new(CONTENT_W, layout.total_height.max(min_h)),
            ));
        }
        self.update_sidebar_mcp_badge(&self.ivars().config.borrow(), self.ivars().serving.get());
    }

    fn refresh_selected_client(&self, reset_copy_labels: bool) {
        let kind = self.ivars().selected_client.get();
        let status = mcp_clients::inspect_client(kind);

        for (k, btn) in self.ivars().client_buttons.borrow().iter() {
            btn.set_style(if *k == kind {
                PillStyle::Selected
            } else {
                PillStyle::Neutral
            });
        }

        // Update badge
        let (badge_text, badge_bg, badge_bd, badge_fg) = if status.connected {
            (
                "✓ Connected",
                NSColor::colorWithSRGBRed_green_blue_alpha(0.12, 0.72, 0.48, 0.22),
                NSColor::colorWithSRGBRed_green_blue_alpha(0.32, 0.92, 0.68, 0.52),
                NSColor::colorWithSRGBRed_green_blue_alpha(0.46, 0.98, 0.76, 1.0),
            )
        } else if !status.supports_auto_install {
            (
                "Manual setup",
                NSColor::colorWithSRGBRed_green_blue_alpha(0.32, 0.62, 0.92, 0.20),
                NSColor::colorWithSRGBRed_green_blue_alpha(0.48, 0.78, 1.0, 0.44),
                NSColor::colorWithSRGBRed_green_blue_alpha(0.74, 0.90, 1.0, 0.96),
            )
        } else {
            (
                "Not configured",
                NSColor::colorWithSRGBRed_green_blue_alpha(0.95, 0.70, 0.20, 0.18),
                NSColor::colorWithSRGBRed_green_blue_alpha(0.98, 0.78, 0.34, 0.46),
                NSColor::colorWithSRGBRed_green_blue_alpha(1.0, 0.86, 0.48, 1.0),
            )
        };

        if let Some(box_v) = self.ivars().client_badge_box.borrow().as_ref()
            && let Some(l) = box_v.layer()
        {
            CATransaction::begin();
            CATransaction::setDisableActions(true);
            let bg_cg = badge_bg.CGColor();
            let bd_cg = badge_bd.CGColor();
            l.setBackgroundColor(Some(&bg_cg));
            l.setBorderColor(Some(&bd_cg));
            CATransaction::commit();
        }
        if let Some(lbl) = self.ivars().client_badge_lbl.borrow().as_ref() {
            lbl.setStringValue(&NSString::from_str(badge_text));
            lbl.setTextColor(Some(&badge_fg));
        }

        // Update path label
        let path_display = match status.config_path.as_deref() {
            Some(p) => {
                let compact = compact_home_path(p);
                if status.config_exists {
                    compact
                } else {
                    format!("{compact} (new)")
                }
            }
            None => format!(
                "{} — universal stdio JSON / TOML",
                status.display_name
            ),
        };
        if let Some(lbl) = self.ivars().client_path_lbl.borrow().as_ref() {
            lbl.setStringValue(&NSString::from_str(&path_display));
            // Give path label wider room when Install/Remove is hidden
            let path_w = if status.supports_auto_install {
                280.0
            } else {
                374.0
            };
            lbl.setFrame(CGRect::new(
                CGPoint::new(118.0, 12.0),
                CGSize::new(path_w, 16.0),
            ));
        }

        // Update Install / Remove button
        if let Some(btn) = self.ivars().install_remove_btn.borrow().as_ref() {
            if status.supports_auto_install {
                btn.setHidden(false);
                if status.connected {
                    btn.set_label_and_style("Remove", PillStyle::Danger);
                } else {
                    btn.set_label_and_style("Install", PillStyle::Emerald);
                }
            } else {
                btn.setHidden(true);
            }
        }

        if reset_copy_labels {
            if let Some(btn) = self.ivars().copy_snippet_btn.borrow().as_ref() {
                btn.set_label("Copy Snippet");
            }
            if let Some(btn) = self.ivars().copy_cli_btn.borrow().as_ref() {
                btn.set_label("Copy CLI");
            }
        }

        // Update instructions
        if let Some(lbl) = self.ivars().client_instructions_lbl.borrow().as_ref() {
            lbl.setStringValue(&NSString::from_str(&status.instructions));
        }

        // Update optional CLI command strip & snippet scroll height
        let has_cli = status
            .cli_command
            .as_deref()
            .is_some_and(|c| !c.trim().is_empty());
        if let Some(cli_row) = self.ivars().cli_row.borrow().as_ref() {
            cli_row.setHidden(!has_cli);
        }
        if let Some(cli_lbl) = self.ivars().cli_cmd_lbl.borrow().as_ref() {
            if let Some(cli) = status.cli_command.as_deref() {
                cli_lbl.setStringValue(&NSString::from_str(&format!("CLI: {cli}")));
            } else {
                cli_lbl.setStringValue(&NSString::from_str(""));
            }
        }
        let (sy, sh) = if has_cli {
            (162.0, 110.0)
        } else {
            (134.0, 138.0)
        };
        if let Some(sv) = self.ivars().snippet_scroll.borrow().as_ref() {
            sv.setFrame(CGRect::new(
                CGPoint::new(16.0, sy),
                CGSize::new(CARD_W - 32.0, sh),
            ));
        }

        // Update snippet text view
        if let Some(tv) = self.ivars().snippet_text_view.borrow().as_ref() {
            tv.setMinSize(CGSize::new(0.0, sh));
            tv.setFrameSize(CGSize::new((CARD_W - 46.0).max(100.0), sh));
            tv.setString(&NSString::from_str(&status.snippet));
            tv.scrollPoint(CGPoint::new(0.0, 0.0));
        }

        *self.ivars().current_client_status.borrow_mut() = Some(status);
    }

    fn refresh_audit_log(&self) {
        let entries = (self.ivars().callbacks.on_read_audit)();
        let text = format_audit_log(&entries);
        if let Some(tv) = self.ivars().audit_text_view.borrow().as_ref() {
            tv.setString(&NSString::from_str(&text));
            tv.scrollPoint(CGPoint::new(0.0, 0.0));
        }
    }

    fn set_test_feedback(&self, msg: &str, tone: FeedbackTone) {
        if let Some(lbl) = self.ivars().test_feedback_lbl.borrow().as_ref() {
            lbl.setStringValue(&NSString::from_str(msg));
            lbl.setTextColor(Some(&tone_color(tone)));
        }
    }

    fn set_client_toast(&self, msg: &str, tone: FeedbackTone) {
        if let Some(lbl) = self.ivars().client_toast_lbl.borrow().as_ref() {
            lbl.setStringValue(&NSString::from_str(msg));
            lbl.setTextColor(Some(&tone_color(tone)));
        }
    }
}

// ============================================================================
// Pure Layout, Formatting & Parsing Helpers (Unit-Tested)
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq)]
struct CardLayout {
    hero_y: f64,
    connect_y: f64,
    connect_h: f64,
    gateway_summary_y: f64,
    privacy_y: f64,
    capabilities_y: f64,
    audit_y: f64,
    total_height: f64,
}

fn compute_card_layout(serve_on: bool) -> CardLayout {
    let hero_y = TOP_MARGIN;
    let connect_y = hero_y + HERO_H + CARD_GAP;
    let connect_h = if serve_on { CONNECT_ON_H } else { CONNECT_OFF_H };
    let gateway_summary_y = connect_y + connect_h + CARD_GAP;
    let privacy_y = gateway_summary_y + GATEWAY_SUMMARY_H + CARD_GAP;
    let capabilities_y = privacy_y + PRIVACY_H + CARD_GAP;
    let audit_y = capabilities_y + CAPABILITIES_H + CARD_GAP;
    let total_height = audit_y + AUDIT_H + BOTTOM_MARGIN;
    CardLayout {
        hero_y,
        connect_y,
        connect_h,
        gateway_summary_y,
        privacy_y,
        capabilities_y,
        audit_y,
        total_height,
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct GatewayTabLayout {
    gateway_y: f64,
    auth_y: f64,
    total_height: f64,
}

fn compute_gateway_tab_layout() -> GatewayTabLayout {
    let gateway_y = TOP_MARGIN;
    let auth_y = gateway_y + GATEWAY_H + CARD_GAP;
    let total_height = auth_y + GATEWAY_AUTH_CARD_H + BOTTOM_MARGIN;
    GatewayTabLayout {
        gateway_y,
        auth_y,
        total_height,
    }
}

fn format_gateway_summary_line(
    gateway_enabled: bool,
    client_count: usize,
    mcp_jobs: &[JobDef],
) -> String {
    let exposed_count = mcp_jobs
        .iter()
        .filter(|j| j.gateway_expose != GatewayExposeMode::Off)
        .count();
    let standby_count = mcp_jobs
        .iter()
        .filter(|j| j.gateway_expose != GatewayExposeMode::Off && j.standby)
        .count();
    let status = if gateway_enabled {
        "● Gateway ON"
    } else {
        "○ Gateway Paused"
    };
    let client_noun = if client_count == 1 {
        "client"
    } else {
        "clients"
    };
    let mcp_noun = if exposed_count == 1 {
        "exposed MCP"
    } else {
        "exposed MCPs"
    };
    if standby_count > 0 {
        format!(
            "{status} · {client_count} {client_noun} · {exposed_count} {mcp_noun} ({standby_count} standby)"
        )
    } else {
        format!("{status} · {client_count} {client_noun} · {exposed_count} {mcp_noun}")
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct PolicyToolbarLayout {
    apply_x: f64,
    format_x: f64,
    reload_x: f64,
    hint_x: f64,
    hint_w: f64,
    open_x: f64,
    schema_x: f64,
}

fn compute_policy_toolbar_layout() -> PolicyToolbarLayout {
    let apply_x = 0.0;
    let format_x = apply_x + GATEWAY_POLICY_APPLY_W + GATEWAY_POLICY_BTN_GAP;
    let reload_x = format_x + GATEWAY_POLICY_FORMAT_W + GATEWAY_POLICY_BTN_GAP;
    let schema_x = GATEWAY_POLICY_W - GATEWAY_POLICY_SCHEMA_W;
    let open_x = schema_x - GATEWAY_POLICY_BTN_GAP - GATEWAY_POLICY_OPEN_W;
    let hint_x = reload_x + GATEWAY_POLICY_RELOAD_W + GATEWAY_POLICY_BTN_GAP;
    let hint_w = (open_x - GATEWAY_POLICY_BTN_GAP - hint_x).max(0.0);
    PolicyToolbarLayout {
        apply_x,
        format_x,
        reload_x,
        hint_x,
        hint_w,
        open_x,
        schema_x,
    }
}

fn format_auth_mode_strip(mode: AuthMode) -> (&'static str, &'static str, &'static str) {
    match mode {
        AuthMode::UnixSocket => (
            "● Unix Socket (Local · Active)",
            "Auth: 0600 + getpeereid (same-UID local IPC)",
            "Tunnel (future): DPoP [Recommended for Tunnel] · Bearer [Deprecated]",
        ),
        AuthMode::Dpop => (
            "● DPoP (Tunnel)",
            "Auth: Sender-constrained DPoP proof-of-possession (RFC 9449)",
            "Local default: Unix Socket (0600 + getpeereid) · Bearer [Deprecated]",
        ),
        AuthMode::BearerLegacy => (
            "● Bearer (Legacy · Deprecated ⚠)",
            "⚠ Deprecated: migrate to unix_socket (local) or dpop (tunnel)",
            "Local recommended: Unix Socket (0600 + getpeereid) · Tunnel: DPoP",
        ),
    }
}

fn apply_auth_mode_to_strip(strip: &AuthModeStripWidgets, mode: AuthMode) {
    let (pill_text, detail_text, note_text) = format_auth_mode_strip(mode);
    let (bg, bd, fg) = match mode {
        AuthMode::UnixSocket => (
            NSColor::colorWithSRGBRed_green_blue_alpha(0.12, 0.72, 0.48, 0.22),
            NSColor::colorWithSRGBRed_green_blue_alpha(0.32, 0.92, 0.68, 0.52),
            NSColor::colorWithSRGBRed_green_blue_alpha(0.46, 0.98, 0.76, 1.0),
        ),
        AuthMode::Dpop => (
            NSColor::colorWithSRGBRed_green_blue_alpha(0.18, 0.68, 0.84, 0.22),
            NSColor::colorWithSRGBRed_green_blue_alpha(0.38, 0.88, 0.96, 0.52),
            NSColor::colorWithSRGBRed_green_blue_alpha(0.62, 0.96, 1.0, 1.0),
        ),
        AuthMode::BearerLegacy => (
            NSColor::colorWithSRGBRed_green_blue_alpha(0.95, 0.64, 0.16, 0.22),
            NSColor::colorWithSRGBRed_green_blue_alpha(1.0, 0.78, 0.30, 0.56),
            NSColor::colorWithSRGBRed_green_blue_alpha(1.0, 0.86, 0.46, 1.0),
        ),
    };
    if let Some(l) = strip.pill.layer() {
        CATransaction::begin();
        CATransaction::setDisableActions(true);
        let bg_cg = bg.CGColor();
        let bd_cg = bd.CGColor();
        l.setBackgroundColor(Some(&bg_cg));
        l.setBorderColor(Some(&bd_cg));
        CATransaction::commit();
    }
    strip.pill_lbl.setStringValue(&NSString::from_str(pill_text));
    strip.pill_lbl.setTextColor(Some(&fg));
    strip
        .detail_lbl
        .setStringValue(&NSString::from_str(detail_text));
    strip.note_lbl.setStringValue(&NSString::from_str(note_text));
}

fn build_auth_mode_strip(
    mtm: MainThreadMarker,
    frame: CGRect,
    initial_mode: AuthMode,
) -> AuthModeStripWidgets {
    let auth_strip = McpFlippedView::new(mtm, frame);
    auth_strip.setWantsLayer(true);
    if let Some(l) = auth_strip.layer() {
        l.setCornerRadius(8.0);
        l.setMasksToBounds(true);
        let bg = NSColor::colorWithSRGBRed_green_blue_alpha(0.052, 0.060, 0.084, 0.92).CGColor();
        let bd = NSColor::colorWithCalibratedWhite_alpha(1.0, 0.09).CGColor();
        l.setBackgroundColor(Some(&bg));
        l.setBorderWidth(0.75);
        l.setBorderColor(Some(&bd));
    }

    let pill_w = 216.0;
    let auth_pill = McpFlippedView::new(
        mtm,
        CGRect::new(CGPoint::new(8.0, 8.0), CGSize::new(pill_w, 22.0)),
    );
    auth_pill.setWantsLayer(true);
    if let Some(l) = auth_pill.layer() {
        l.setCornerRadius(11.0);
        l.setMasksToBounds(true);
        l.setBorderWidth(0.75);
    }
    let auth_pill_lbl = make_single_line_label(
        mtm,
        "",
        CGRect::new(CGPoint::new(4.0, 4.0), CGSize::new(pill_w - 8.0, 14.0)),
        NSFont::systemFontOfSize_weight(10.3, 0.30),
        NSColor::whiteColor(),
        NSLineBreakMode::ByTruncatingTail,
    );
    auth_pill_lbl.setAlignment(NSTextAlignment::Center);
    auth_pill.addSubview(&auth_pill_lbl);
    auth_strip.addSubview(&auth_pill);

    let detail_x = 8.0 + pill_w + 8.0; // 232.0
    let detail_w = (frame.size.width - detail_x - 8.0).max(160.0);
    let auth_detail = make_single_line_label(
        mtm,
        "",
        CGRect::new(CGPoint::new(detail_x, 4.0), CGSize::new(detail_w, 14.0)),
        NSFont::systemFontOfSize_weight(10.5, 0.22),
        NSColor::colorWithCalibratedWhite_alpha(1.0, 0.80),
        NSLineBreakMode::ByTruncatingTail,
    );
    auth_strip.addSubview(&auth_detail);

    let tunnel_note = make_single_line_label(
        mtm,
        "",
        CGRect::new(CGPoint::new(detail_x, 20.0), CGSize::new(detail_w, 14.0)),
        NSFont::systemFontOfSize(10.0),
        NSColor::colorWithCalibratedWhite_alpha(1.0, 0.48),
        NSLineBreakMode::ByTruncatingTail,
    );
    auth_strip.addSubview(&tunnel_note);

    let widgets = AuthModeStripWidgets {
        container: auth_strip,
        pill: auth_pill,
        pill_lbl: auth_pill_lbl,
        detail_lbl: auth_detail,
        note_lbl: tunnel_note,
    };
    apply_auth_mode_to_strip(&widgets, initial_mode);
    widgets
}

fn format_policy_status_strip(report: &PolicyValidationReport) -> (String, PolicyStatusTone) {
    let error_count = report
        .diagnostics
        .iter()
        .filter(|d| d.severity == DiagnosticSeverity::Error)
        .count();
    let warning_count = report
        .diagnostics
        .iter()
        .filter(|d| d.severity == DiagnosticSeverity::Warning)
        .count();
    let client_noun = if report.client_count == 1 {
        "client"
    } else {
        "clients"
    };
    let rule_noun = if report.rule_count == 1 {
        "rule"
    } else {
        "rules"
    };

    if !report.valid {
        let errs = error_count.max(1);
        let err_noun = if errs == 1 { "error" } else { "errors" };
        (
            format!("✗ {errs} {err_noun} — fix before applying"),
            PolicyStatusTone::Error,
        )
    } else if warning_count > 0 {
        let warn_noun = if warning_count == 1 {
            "warning"
        } else {
            "warnings"
        };
        (
            format!(
                "⚠ Valid with {warning_count} {warn_noun} · {} {client_noun} · {} {rule_noun}",
                report.client_count, report.rule_count
            ),
            PolicyStatusTone::Warning,
        )
    } else {
        (
            format!(
                "✓ Valid policy · {} {client_noun} · {} {rule_noun} · schema v1",
                report.client_count, report.rule_count
            ),
            PolicyStatusTone::Valid,
        )
    }
}

fn display_diagnostic_path(path: &str) -> &str {
    let trimmed = path.trim();
    if let Some(rest) = trimmed.strip_prefix("$.")
        && !rest.is_empty()
    {
        return rest;
    }
    if trimmed.is_empty() || trimmed == "$" {
        "$"
    } else {
        trimmed
    }
}

fn format_policy_diagnostic_line(diag: &PolicyDiagnostic) -> String {
    let sev = match diag.severity {
        DiagnosticSeverity::Error => "ERROR",
        DiagnosticSeverity::Warning => "WARN ",
    };
    let loc = match (diag.line, diag.column) {
        (Some(line), Some(col)) => format!("Line {line}:{col}"),
        (Some(line), None) => format!("Line {line}"),
        (None, _) => "Line -".to_string(),
    };
    let path = display_diagnostic_path(&diag.path);
    let clean_msg = diag.message.replace(['\r', '\n'], " ");
    let msg = clean_msg.trim();
    format!("{sev}  {loc:<10}  [{path}]  {msg}")
}

fn format_policy_diagnostics(report: &PolicyValidationReport) -> String {
    if report.diagnostics.is_empty() {
        return "✓ No syntax or semantic issues.\n  Ready to apply · schema: ~/.config/tachyon-hub/gateway-policy.schema.json (Draft 2020-12)".to_string();
    }
    let mut lines = Vec::with_capacity(report.diagnostics.len());
    for d in report
        .diagnostics
        .iter()
        .filter(|d| d.severity == DiagnosticSeverity::Error)
    {
        lines.push(format_policy_diagnostic_line(d));
    }
    for d in report
        .diagnostics
        .iter()
        .filter(|d| d.severity == DiagnosticSeverity::Warning)
    {
        lines.push(format_policy_diagnostic_line(d));
    }
    lines.join("\n")
}

fn is_universal_glob_pattern(pattern: &str) -> bool {
    !pattern.is_empty() && pattern.chars().all(|c| c == '*')
}

fn has_glob_wildcard(pattern: &str) -> bool {
    pattern.contains('*') || pattern.contains('?')
}

fn find_policy_client_key(doc: &GatewayPolicyDocument, name: &str) -> Option<String> {
    let trimmed = name.trim();
    if doc.clients.contains_key(trimmed) {
        return Some(trimmed.to_string());
    }
    let lower = trimmed.to_ascii_lowercase();
    if doc.clients.contains_key(&lower) {
        return Some(lower);
    }
    doc.clients
        .keys()
        .find(|k| k.trim().eq_ignore_ascii_case(trimmed))
        .cloned()
}

fn ensure_policy_client<'a>(
    doc: &'a mut GatewayPolicyDocument,
    cfg: &AgentApiConfig,
    name: &str,
) -> &'a mut ClientPolicy {
    if let Some(existing_key) = find_policy_client_key(doc, name) {
        return doc.clients.get_mut(&existing_key).expect("existing client key");
    }
    let fallback_doc = GatewayPolicyDocument::from_agent_api_config(cfg);
    let slug = slugify_client_name(name).unwrap_or_else(|| "default".to_string());
    let policy = find_policy_client_key(&fallback_doc, name)
        .and_then(|k| fallback_doc.clients.get(&k).cloned())
        .unwrap_or_else(|| ClientPolicy {
            enabled: true,
            icon: AgentProfile::default_emoji_for(&slug).to_string(),
            icon_path: None,
            allow_native_tools: true,
            allow_gateway_tools: true,
            rules: vec![AclRule {
                effect: RuleEffect::Allow,
                service: "*".to_string(),
                tools: vec!["*".to_string()],
                note: None,
            }],
        });
    doc.clients.entry(slug).or_insert(policy)
}

fn policy_set_gateway_enabled(doc: &mut GatewayPolicyDocument, enabled: bool) {
    doc.gateway_enabled = enabled;
}

fn policy_add_client(doc: &mut GatewayPolicyDocument, raw_name: &str) -> Result<String, String> {
    let Some(slug) = slugify_client_name(raw_name) else {
        return Err("Enter a client name (letters, digits, or hyphens)".to_string());
    };
    if !gateway_policy::is_valid_client_name(&slug) {
        return Err(format!("Invalid client slug '{slug}'"));
    }
    if find_policy_client_key(doc, &slug).is_some() {
        return Err(format!("Client '{slug}' already exists"));
    }
    doc.clients.insert(
        slug.clone(),
        ClientPolicy {
            enabled: true,
            icon: AgentProfile::default_emoji_for(&slug).to_string(),
            icon_path: None,
            allow_native_tools: true,
            allow_gateway_tools: true,
            rules: vec![AclRule {
                effect: RuleEffect::Allow,
                service: "*".to_string(),
                tools: vec!["*".to_string()],
                note: None,
            }],
        },
    );
    Ok(slug)
}

fn policy_remove_client(doc: &mut GatewayPolicyDocument, name: &str) -> Result<String, String> {
    if name.trim().eq_ignore_ascii_case("default") {
        return Err("Built-in 'default' client cannot be removed".to_string());
    }
    let Some(key) = find_policy_client_key(doc, name) else {
        return Err(format!("Client '{name}' not found"));
    };
    doc.clients.remove(&key);
    let next = if doc.clients.contains_key("default") {
        "default".to_string()
    } else {
        doc.clients
            .keys()
            .next()
            .cloned()
            .unwrap_or_else(|| "default".to_string())
    };
    Ok(next)
}

fn policy_set_client_icon_path(
    doc: &mut GatewayPolicyDocument,
    cfg: &AgentApiConfig,
    name: &str,
    icon_path: Option<String>,
    reset_emoji: bool,
) {
    let client = ensure_policy_client(doc, cfg, name);
    client.icon_path = icon_path;
    if reset_emoji {
        client.icon = AgentProfile::default_emoji_for(name).to_string();
    }
}

fn policy_set_client_flags(
    doc: &mut GatewayPolicyDocument,
    cfg: &AgentApiConfig,
    name: &str,
    enabled: bool,
    allow_native_tools: bool,
    allow_gateway_tools: bool,
) {
    let client = ensure_policy_client(doc, cfg, name);
    client.enabled = enabled;
    client.allow_native_tools = allow_native_tools;
    client.allow_gateway_tools = allow_gateway_tools;
}

fn policy_set_all_services_mode(
    doc: &mut GatewayPolicyDocument,
    cfg: &AgentApiConfig,
    name: &str,
    all_checked: bool,
    mcp_jobs: &[JobDef],
) -> Option<String> {
    let client = ensure_policy_client(doc, cfg, name);
    if all_checked {
        client.allow_gateway_tools = true;
        // Preserve custom tool-level and service-specific Deny guards; drop only universal '*' deny
        // and replace Allow rules with a clean wildcard allow.
        let preserved_denies: Vec<AclRule> = client
            .rules
            .iter()
            .filter(|r| {
                r.effect == RuleEffect::Deny
                    && !(is_universal_glob_pattern(&r.service)
                        && r.tools.iter().any(|t| is_universal_glob_pattern(t)))
            })
            .cloned()
            .collect();
        let mut next_rules = vec![AclRule {
            effect: RuleEffect::Allow,
            service: "*".to_string(),
            tools: vec!["*".to_string()],
            note: None,
        }];
        next_rules.extend(preserved_denies);
        client.rules = next_rules;
        Some(format!("'{name}' now allows all exposed services"))
    } else {
        let exposed_ids: Vec<String> = mcp_jobs
            .iter()
            .filter(|j| j.gateway_expose != GatewayExposeMode::Off)
            .map(|j| j.id.clone())
            .collect();
        let target_ids = if !exposed_ids.is_empty() {
            exposed_ids
        } else if !mcp_jobs.is_empty() {
            mcp_jobs.iter().map(|j| j.id.clone()).collect()
        } else {
            Vec::new()
        };

        if target_ids.is_empty() {
            client.allow_gateway_tools = false;
            client.rules.retain(|r| r.effect == RuleEffect::Deny);
            return Some("No MCP services registered yet — paused Gateway Services".to_string());
        }

        let preserved_denies: Vec<AclRule> = client
            .rules
            .iter()
            .filter(|r| r.effect == RuleEffect::Deny)
            .cloned()
            .collect();
        let existing_allows: Vec<AclRule> = client
            .rules
            .iter()
            .filter(|r| r.effect == RuleEffect::Allow)
            .cloned()
            .collect();

        let mut next_rules = Vec::new();
        for id in target_ids {
            let matching: Vec<AclRule> = existing_allows
                .iter()
                .filter(|r| r.service == id)
                .cloned()
                .collect();
            if matching.is_empty() {
                next_rules.push(AclRule {
                    effect: RuleEffect::Allow,
                    service: id,
                    tools: vec!["*".to_string()],
                    note: None,
                });
            } else {
                next_rules.extend(matching);
            }
        }
        next_rules.extend(preserved_denies);
        client.rules = next_rules;
        Some(format!("Switched '{name}' to explicit per-service allowlist"))
    }
}

fn policy_toggle_service(
    doc: &mut GatewayPolicyDocument,
    cfg: &AgentApiConfig,
    name: &str,
    job_id: &str,
    checked: bool,
    mcp_jobs: &[JobDef],
) -> Option<String> {
    let client = ensure_policy_client(doc, cfg, name);

    let is_unconditional_deny_for = |r: &AclRule, target_svc: &str| -> bool {
        r.effect == RuleEffect::Deny
            && r.tools.iter().any(|t| is_universal_glob_pattern(t))
            && gateway_policy::glob_match(&r.service, target_svc)
    };

    if !client.allow_gateway_tools {
        if checked {
            client.allow_gateway_tools = true;
            let mut next_rules: Vec<AclRule> = client
                .rules
                .iter()
                .filter(|r| r.effect == RuleEffect::Deny && !is_unconditional_deny_for(r, job_id))
                .cloned()
                .collect();
            next_rules.insert(
                0,
                AclRule {
                    effect: RuleEffect::Allow,
                    service: job_id.to_string(),
                    tools: vec!["*".to_string()],
                    note: None,
                },
            );
            client.rules = next_rules;
            return Some(format!("Enabled Gateway Services for '{name}' (1 service)"));
        }
        return None;
    }

    let has_wildcard_allow = client
        .rules
        .iter()
        .any(|r| r.effect == RuleEffect::Allow && has_glob_wildcard(&r.service));

    if has_wildcard_allow {
        let mut explicit: Vec<String> = mcp_jobs
            .iter()
            .filter(|j| j.gateway_expose != GatewayExposeMode::Off)
            .map(|j| j.id.clone())
            .collect();
        if checked {
            if !explicit.iter().any(|id| id == job_id) {
                explicit.push(job_id.to_string());
            }
        } else {
            explicit.retain(|id| id != job_id);
        }

        let preserved_denies: Vec<AclRule> = client
            .rules
            .iter()
            .filter(|r| {
                r.effect == RuleEffect::Deny
                    && !(checked && is_unconditional_deny_for(r, job_id))
            })
            .cloned()
            .collect();
        let existing_concrete_allows: Vec<AclRule> = client
            .rules
            .iter()
            .filter(|r| r.effect == RuleEffect::Allow && !has_glob_wildcard(&r.service))
            .cloned()
            .collect();

        if explicit.is_empty() {
            client.allow_gateway_tools = false;
            client.rules = preserved_denies;
            return Some(format!(
                "0 services selected — paused Gateway Services for '{name}'"
            ));
        }

        let mut next_rules = Vec::new();
        for id in explicit {
            let matching: Vec<AclRule> = existing_concrete_allows
                .iter()
                .filter(|r| r.service == id)
                .cloned()
                .collect();
            if matching.is_empty() {
                next_rules.push(AclRule {
                    effect: RuleEffect::Allow,
                    service: id,
                    tools: vec!["*".to_string()],
                    note: None,
                });
            } else {
                next_rules.extend(matching);
            }
        }
        next_rules.extend(preserved_denies);
        client.rules = next_rules;
        return None;
    }

    // Explicit per-service allowlist mode
    if checked {
        client
            .rules
            .retain(|r| !is_unconditional_deny_for(r, job_id));
        if !client
            .rules
            .iter()
            .any(|r| r.effect == RuleEffect::Allow && r.service == job_id)
        {
            client.rules.push(AclRule {
                effect: RuleEffect::Allow,
                service: job_id.to_string(),
                tools: vec!["*".to_string()],
                note: None,
            });
        }
        None
    } else {
        client
            .rules
            .retain(|r| !(r.effect == RuleEffect::Allow && r.service == job_id));
        let any_allow_left = client.rules.iter().any(|r| r.effect == RuleEffect::Allow);
        if !any_allow_left {
            client.allow_gateway_tools = false;
            Some(format!(
                "0 services selected — paused Gateway Services for '{name}'"
            ))
        } else {
            None
        }
    }
}

fn reveal_file_in_finder(path: &Path) -> Result<(), String> {
    let status = std::process::Command::new("/usr/bin/open")
        .arg("-R")
        .arg(path)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .map_err(|e| format!("Failed to reveal file in Finder: {e}"))?;
    if status.success() {
        Ok(())
    } else {
        Err(format!("Finder reveal exited with status {status}"))
    }
}

fn format_profile_mcp_command(profile_name: &str) -> String {
    format!("tyhub --mcp --profile {}", profile_name.trim())
}

fn format_profile_scope_label(profile: Option<&AgentProfile>) -> String {
    match profile {
        None => "Not configured".to_string(),
        Some(p) if p.allowed_mcp_jobs.is_empty() => "All exposed".to_string(),
        Some(p) => {
            let count = p
                .allowed_mcp_jobs
                .iter()
                .filter(|id| {
                    let t = id.trim();
                    !t.is_empty() && t != NONE_ALLOWED_SENTINEL
                })
                .count();
            if count == 1 {
                "1 job allowed".to_string()
            } else {
                format!("{count} jobs allowed")
            }
        }
    }
}

fn slugify_client_name(raw: &str) -> Option<String> {
    let mapped: String = raw
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() {
                c.to_ascii_lowercase()
            } else {
                '-'
            }
        })
        .collect();
    let collapsed = mapped
        .trim_matches('-')
        .split('-')
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join("-");
    let capped: String = collapsed.chars().take(32).collect();
    let trimmed = capped.trim_end_matches('-').to_string();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed)
    }
}

#[cfg(test)]
fn add_agent_profile(profiles: &mut Vec<AgentProfile>, raw_name: &str) -> Result<String, String> {
    let Some(slug) = slugify_client_name(raw_name) else {
        return Err("Enter a client name (letters, digits, or hyphens)".to_string());
    };
    if profiles
        .iter()
        .any(|p| p.name.trim().eq_ignore_ascii_case(&slug))
    {
        return Err(format!("Client '{slug}' already exists"));
    }
    profiles.push(AgentProfile {
        name: slug.clone(),
        icon: AgentProfile::default_emoji_for(&slug).to_string(),
        icon_path: None,
        enabled: true,
        allow_native_tools: true,
        allow_gateway_tools: true,
        allowed_mcp_jobs: Vec::new(),
    });
    Ok(slug)
}

#[cfg(test)]
fn remove_agent_profile(profiles: &mut Vec<AgentProfile>, name: &str) -> Result<String, String> {
    if name.trim().eq_ignore_ascii_case("default") {
        return Err("Built-in 'default' client cannot be removed".to_string());
    }
    let before = profiles.len();
    profiles.retain(|p| !p.name.trim().eq_ignore_ascii_case(name));
    if profiles.len() == before {
        return Err(format!("Client '{name}' not found"));
    }
    let next = profiles
        .iter()
        .find(|p| p.name.trim().eq_ignore_ascii_case("default"))
        .or_else(|| profiles.first())
        .map(|p| p.name.clone())
        .unwrap_or_else(|| "default".to_string());
    Ok(next)
}

fn format_client_scope_pill(profile: &AgentProfile, mcp_jobs: &[JobDef]) -> (String, ScopePillTone) {
    if !profile.enabled || !profile.allow_gateway_tools {
        return ("Off".to_string(), ScopePillTone::Off);
    }
    if profile.allowed_mcp_jobs.is_empty() {
        return ("All".to_string(), ScopePillTone::All);
    }
    let concrete_allowed: Vec<&str> = profile
        .allowed_mcp_jobs
        .iter()
        .map(String::as_str)
        .map(str::trim)
        .filter(|id| !id.is_empty() && *id != NONE_ALLOWED_SENTINEL)
        .collect();
    if concrete_allowed.is_empty() {
        if mcp_jobs.is_empty() {
            return ("0".to_string(), ScopePillTone::Off);
        }
        return (format!("0/{}", mcp_jobs.len()), ScopePillTone::Off);
    }
    if mcp_jobs.is_empty() {
        return (concrete_allowed.len().to_string(), ScopePillTone::Scoped);
    }
    let matched = mcp_jobs
        .iter()
        .filter(|j| concrete_allowed.iter().any(|id| *id == j.id))
        .count();
    (format!("{matched}/{}", mcp_jobs.len()), ScopePillTone::Scoped)
}

fn service_is_checked_for_profile(profile: &AgentProfile, job: &JobDef) -> bool {
    if !profile.allow_gateway_tools {
        return false;
    }
    if profile.allowed_mcp_jobs.is_empty() {
        job.gateway_expose != GatewayExposeMode::Off
    } else {
        profile
            .allowed_mcp_jobs
            .iter()
            .any(|id| id.trim() != NONE_ALLOWED_SENTINEL && id == &job.id)
    }
}

#[cfg(test)]
fn set_profile_all_services_mode(
    profile: &mut AgentProfile,
    all_checked: bool,
    mcp_jobs: &[JobDef],
) -> Option<String> {
    if all_checked {
        profile.allow_gateway_tools = true;
        profile.allowed_mcp_jobs.clear();
        Some(format!("'{}' now allows all exposed services", profile.name))
    } else {
        let exposed_ids: Vec<String> = mcp_jobs
            .iter()
            .filter(|j| j.gateway_expose != GatewayExposeMode::Off)
            .map(|j| j.id.clone())
            .collect();
        if !exposed_ids.is_empty() {
            profile.allowed_mcp_jobs = exposed_ids;
            Some(format!(
                "Switched '{}' to explicit per-service allowlist",
                profile.name
            ))
        } else if !mcp_jobs.is_empty() {
            profile.allowed_mcp_jobs = mcp_jobs.iter().map(|j| j.id.clone()).collect();
            Some(format!(
                "Switched '{}' to explicit per-service allowlist",
                profile.name
            ))
        } else {
            profile.allow_gateway_tools = false;
            profile.allowed_mcp_jobs.clear();
            Some("No MCP services registered yet — paused Gateway Services".to_string())
        }
    }
}

#[cfg(test)]
fn toggle_service_in_profile(
    profile: &mut AgentProfile,
    job_id: &str,
    checked: bool,
    mcp_jobs: &[JobDef],
) -> Option<String> {
    if !profile.allow_gateway_tools {
        if checked {
            profile.allow_gateway_tools = true;
            profile.allowed_mcp_jobs = vec![job_id.to_string()];
            return Some(format!(
                "Enabled Gateway Services for '{}' (1 service)",
                profile.name
            ));
        }
        return None;
    }

    if profile.allowed_mcp_jobs.is_empty() {
        // Materialize explicit allowlist from currently auto-checked (exposed) services first.
        let mut explicit: Vec<String> = mcp_jobs
            .iter()
            .filter(|j| j.gateway_expose != GatewayExposeMode::Off)
            .map(|j| j.id.clone())
            .collect();
        if checked {
            if !explicit.iter().any(|id| id == job_id) {
                explicit.push(job_id.to_string());
            }
        } else {
            explicit.retain(|id| id != job_id);
        }
        if explicit.is_empty() {
            // Fail-closed: never escalate from 0 services back to "All Exposed"!
            profile.allow_gateway_tools = false;
            profile.allowed_mcp_jobs.clear();
            return Some(format!(
                "0 services selected — paused Gateway Services for '{}'",
                profile.name
            ));
        }
        profile.allowed_mcp_jobs = explicit;
        return None;
    }

    profile
        .allowed_mcp_jobs
        .retain(|id| id.trim() != NONE_ALLOWED_SENTINEL);
    if checked {
        if !profile.allowed_mcp_jobs.iter().any(|id| id == job_id) {
            profile.allowed_mcp_jobs.push(job_id.to_string());
        }
        None
    } else {
        profile.allowed_mcp_jobs.retain(|id| id != job_id);
        if profile.allowed_mcp_jobs.is_empty() {
            // Fail-closed: unchecking the last allowed service pauses gateway services instead of opening all.
            profile.allow_gateway_tools = false;
            Some(format!(
                "0 services selected — paused Gateway Services for '{}'",
                profile.name
            ))
        } else {
            None
        }
    }
}

#[cfg(test)]
fn upsert_agent_profile_flags(
    profiles: &mut Vec<AgentProfile>,
    name: &str,
    enabled: bool,
    allow_gateway_tools: bool,
) {
    if let Some(existing) = profiles
        .iter_mut()
        .find(|p| p.name.trim().eq_ignore_ascii_case(name))
    {
        existing.enabled = enabled;
        existing.allow_gateway_tools = allow_gateway_tools;
    } else {
        profiles.push(AgentProfile {
            name: name.to_string(),
            icon: AgentProfile::default_emoji_for(name).to_string(),
            icon_path: None,
            enabled,
            allow_native_tools: true,
            allow_gateway_tools,
            allowed_mcp_jobs: Vec::new(),
        });
    }
}

fn compute_client_pill_widths(clients: &[McpClientKind], total_w: f64, gap: f64) -> Vec<f64> {
    if clients.is_empty() {
        return Vec::new();
    }
    let avail = (total_w - gap * (clients.len().saturating_sub(1) as f64)).max(1.0);
    let weights: Vec<f64> = clients
        .iter()
        .map(|k| (k.display_name().chars().count() as f64 + 3.5).max(8.0))
        .collect();
    let sum_w: f64 = weights.iter().sum();
    let mut out = Vec::with_capacity(clients.len());
    let mut used = 0.0;
    for (i, w) in weights.iter().enumerate() {
        if i + 1 == weights.len() {
            out.push((avail - used).max(48.0));
        } else {
            let px = (avail * (*w / sum_w)).floor().max(48.0);
            used += px;
            out.push(px);
        }
    }
    out
}

fn parse_excluded_domains(raw: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for part in raw.split([',', '\n']) {
        let trimmed = part.trim();
        if trimmed.is_empty() {
            continue;
        }
        let exists = out
            .iter()
            .any(|existing| existing.eq_ignore_ascii_case(trimmed));
        if !exists {
            out.push(trimmed.to_string());
        }
    }
    out
}

fn format_excluded_domains(domains: &[String]) -> String {
    domains.join(", ")
}

fn format_test_feedback(res: &Result<String, String>) -> (String, bool) {
    match res {
        Ok(msg) => {
            let trimmed = msg.trim();
            if trimmed.is_empty() {
                ("✓ MCP server is ready".to_string(), true)
            } else if trimmed.starts_with('✓') {
                (trimmed.to_string(), true)
            } else {
                (format!("✓ {trimmed}"), true)
            }
        }
        Err(err) => {
            let trimmed = err.trim();
            if trimmed.is_empty() {
                ("✗ MCP test failed".to_string(), false)
            } else if trimmed.starts_with('✗') {
                (trimmed.to_string(), false)
            } else {
                (format!("✗ {trimmed}"), false)
            }
        }
    }
}

fn compact_home_path(path: &Path) -> String {
    let home = std::env::var("HOME").ok();
    compact_home_path_with_home(path, home.as_deref())
}

fn compact_home_path_with_home(path: &Path, home: Option<&str>) -> String {
    let s = path.to_string_lossy();
    if let Some(h) = home {
        let h_trimmed = h.trim_end_matches('/');
        if !h_trimmed.is_empty() {
            if s == h_trimmed {
                return "~".to_string();
            }
            if let Some(rest) = s.strip_prefix(h_trimmed)
                && rest.starts_with('/')
            {
                return format!("~{rest}");
            }
        }
    }
    s.into_owned()
}

fn format_local_hms(timestamp_unix: u64) -> String {
    let t = timestamp_unix as libc::time_t;
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    let ok = unsafe { !libc::localtime_r(&t, &mut tm).is_null() };
    if ok {
        format!("{:02}:{:02}:{:02}", tm.tm_hour, tm.tm_min, tm.tm_sec)
    } else {
        let secs_day = timestamp_unix % 86_400;
        let hh = secs_day / 3600;
        let mm = (secs_day % 3600) / 60;
        let ss = secs_day % 60;
        format!("{hh:02}:{mm:02}:{ss:02}")
    }
}

fn format_audit_entry_line(entry: &IpcAuditEntry) -> String {
    let ts = format_local_hms(entry.timestamp_unix);
    let mark = if entry.ok { "✓" } else { "✗" };
    let dur = format!("({}ms)", entry.duration_ms);
    let clean_detail = entry.detail.replace(['\r', '\n'], " ");
    let trimmed_detail = clean_detail.trim();
    if trimmed_detail.is_empty() {
        format!("{ts}  [{mark}]  {:<22}  {dur}", entry.method)
    } else {
        format!(
            "{ts}  [{mark}]  {:<22}  {dur:<8}  {trimmed_detail}",
            entry.method
        )
    }
}

fn format_audit_log(entries: &[IpcAuditEntry]) -> String {
    if entries.is_empty() {
        return "No agent calls recorded yet.".to_string();
    }
    // Present newest first whether the ring buffer arrives chronological (oldest..newest)
    // or already sorted descending (newest..oldest).
    let already_descending = entries.len() >= 2
        && entries.first().map(|e| e.timestamp_unix).unwrap_or(0)
            > entries.last().map(|e| e.timestamp_unix).unwrap_or(0);

    let mut lines = Vec::with_capacity(entries.len().min(50));
    if already_descending {
        for e in entries.iter().take(50) {
            lines.push(format_audit_entry_line(e));
        }
    } else {
        for e in entries.iter().rev().take(50) {
            lines.push(format_audit_entry_line(e));
        }
    }
    lines.join("\n")
}

// ============================================================================
// AppKit Widget Helpers
// ============================================================================

fn tone_color(tone: FeedbackTone) -> Retained<NSColor> {
    match tone {
        FeedbackTone::Muted => NSColor::colorWithCalibratedWhite_alpha(1.0, 0.54),
        FeedbackTone::Success => NSColor::colorWithSRGBRed_green_blue_alpha(0.40, 0.94, 0.72, 0.96),
        FeedbackTone::Error => NSColor::colorWithSRGBRed_green_blue_alpha(1.0, 0.48, 0.48, 0.96),
    }
}

fn copy_text_to_pasteboard(text: &str) {
    let pb = NSPasteboard::generalPasteboard();
    pb.clearContents();
    let _ = pb.setString_forType(&NSString::from_str(text), unsafe { NSPasteboardTypeString });
}

fn pick_local_icon_file(current_icon_path: Option<&str>) -> Option<PathBuf> {
    objc2::rc::autoreleasepool(|_| {
        let cls = AnyClass::get(c"NSOpenPanel")?;
        let panel: Option<Retained<AnyObject>> = unsafe { msg_send![cls, openPanel] };
        let panel = panel?;
        unsafe {
            let _: () = msg_send![&*panel, setCanChooseFiles: true];
            let _: () = msg_send![&*panel, setCanChooseDirectories: false];
            let _: () = msg_send![&*panel, setAllowsMultipleSelection: false];
            let _: () = msg_send![&*panel, setCanCreateDirectories: false];
            let _: () = msg_send![&*panel, setTreatsFilePackagesAsDirectories: false];
            let prompt = NSString::from_str("Choose Icon");
            let _: () = msg_send![&*panel, setPrompt: &*prompt];
            let title = NSString::from_str("Select Local Icon (.svg, .png, .jpg, .webp, .icns, .app)");
            let _: () = msg_send![&*panel, setTitle: &*title];

            let start_dir = current_icon_path
                .and_then(|p| {
                    let expanded = crate::config::expand_tilde(p);
                    expanded.parent().map(Path::to_path_buf)
                })
                .filter(|d| d.is_dir())
                .unwrap_or_else(|| PathBuf::from("/Applications"));
            if let Some(s) = start_dir.to_str() {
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

fn make_inset_panel(mtm: MainThreadMarker, frame: CGRect) -> Retained<McpFlippedView> {
    let v = McpFlippedView::new(mtm, frame);
    v.setWantsLayer(true);
    if let Some(l) = v.layer() {
        l.setCornerRadius(8.0);
        l.setMasksToBounds(true);
        let bg =
            NSColor::colorWithSRGBRed_green_blue_alpha(0.048, 0.056, 0.078, 0.92).CGColor();
        let bd = NSColor::colorWithCalibratedWhite_alpha(1.0, 0.09).CGColor();
        l.setBackgroundColor(Some(&bg));
        l.setBorderWidth(0.75);
        l.setBorderColor(Some(&bd));
    }
    v
}

fn make_badge_pill(
    mtm: MainThreadMarker,
    frame: CGRect,
    text: &str,
    bg: Retained<NSColor>,
    bd: Retained<NSColor>,
    fg: Retained<NSColor>,
) -> Retained<McpFlippedView> {
    let v = McpFlippedView::new(mtm, frame);
    v.setWantsLayer(true);
    if let Some(l) = v.layer() {
        l.setCornerRadius(frame.size.height * 0.5);
        l.setMasksToBounds(true);
        let bg_cg = bg.CGColor();
        let bd_cg = bd.CGColor();
        l.setBackgroundColor(Some(&bg_cg));
        l.setBorderWidth(0.7);
        l.setBorderColor(Some(&bd_cg));
    }
    let lbl = make_single_line_label(
        mtm,
        text,
        CGRect::new(
            CGPoint::new(2.0, 1.5),
            CGSize::new((frame.size.width - 4.0).max(8.0), (frame.size.height - 3.0).max(10.0)),
        ),
        NSFont::systemFontOfSize_weight(9.4, 0.30),
        fg,
        NSLineBreakMode::ByTruncatingTail,
    );
    lbl.setAlignment(NSTextAlignment::Center);
    v.addSubview(&lbl);
    v
}

fn make_scope_pill(
    mtm: MainThreadMarker,
    frame: CGRect,
    text: &str,
    tone: ScopePillTone,
) -> Retained<McpFlippedView> {
    let (bg, bd, fg) = match tone {
        ScopePillTone::All => (
            NSColor::colorWithSRGBRed_green_blue_alpha(0.12, 0.72, 0.48, 0.22),
            NSColor::colorWithSRGBRed_green_blue_alpha(0.32, 0.92, 0.68, 0.48),
            NSColor::colorWithSRGBRed_green_blue_alpha(0.46, 0.98, 0.76, 1.0),
        ),
        ScopePillTone::Scoped => (
            NSColor::colorWithSRGBRed_green_blue_alpha(0.20, 0.72, 0.86, 0.22),
            NSColor::colorWithSRGBRed_green_blue_alpha(0.38, 0.88, 0.96, 0.48),
            NSColor::colorWithSRGBRed_green_blue_alpha(0.68, 0.96, 1.0, 1.0),
        ),
        ScopePillTone::Off => (
            NSColor::colorWithCalibratedWhite_alpha(1.0, 0.08),
            NSColor::colorWithCalibratedWhite_alpha(1.0, 0.16),
            NSColor::colorWithCalibratedWhite_alpha(1.0, 0.56),
        ),
    };
    make_badge_pill(mtm, frame, text, bg, bd, fg)
}

fn checkbox_is_on(cell: &RefCell<Option<Retained<NSButton>>>) -> bool {
    cell.borrow()
        .as_ref()
        .is_some_and(|b| b.state() == NSControlStateValueOn)
}

fn set_checkbox(cell: &RefCell<Option<Retained<NSButton>>>, on: bool) {
    if let Some(b) = cell.borrow().as_ref() {
        b.setState(if on {
            NSControlStateValueOn
        } else {
            NSControlStateValueOff
        });
    }
}

fn make_card_view(mtm: MainThreadMarker, frame: CGRect) -> Retained<McpFlippedView> {
    let v = McpFlippedView::new(mtm, frame);
    v.setWantsLayer(true);
    if let Some(l) = v.layer() {
        l.setCornerRadius(tokens::RADIUS_CARD);
        l.setMasksToBounds(true);
        let bg = tokens::bg_card().CGColor();
        let bd = tokens::border_hairline().CGColor();
        l.setBackgroundColor(Some(&bg));
        l.setBorderWidth(0.85);
        l.setBorderColor(Some(&bd));
    }
    v
}

fn make_divider(mtm: MainThreadMarker, frame: CGRect) -> Retained<NSView> {
    tachyon_ui::make_divider(mtm, frame)
}

fn make_label(
    mtm: MainThreadMarker,
    text: &str,
    frame: CGRect,
    font: Retained<NSFont>,
    color: Retained<NSColor>,
) -> Retained<NSTextField> {
    tachyon_ui::make_label(mtm, text, frame, font, color)
}

fn make_single_line_label(
    mtm: MainThreadMarker,
    text: &str,
    frame: CGRect,
    font: Retained<NSFont>,
    color: Retained<NSColor>,
    mode: NSLineBreakMode,
) -> Retained<NSTextField> {
    let l = make_label(mtm, text, frame, font, color);
    l.setUsesSingleLineMode(true);
    l.setLineBreakMode(mode);
    l
}

fn make_multiline_label(
    mtm: MainThreadMarker,
    text: &str,
    frame: CGRect,
    font: Retained<NSFont>,
    color: Retained<NSColor>,
) -> Retained<NSTextField> {
    let l = make_label(mtm, text, frame, font, color);
    l.setUsesSingleLineMode(false);
    l.setLineBreakMode(NSLineBreakMode::ByWordWrapping);
    l
}

fn make_checkbox(
    mtm: MainThreadMarker,
    title: &str,
    frame: CGRect,
    target: &NSObject,
    action: Sel,
) -> Retained<NSButton> {
    let chk = NSButton::initWithFrame(mtm.alloc(), frame);
    chk.setButtonType(NSButtonType::Switch);
    chk.setTitle(&NSString::from_str(title));
    chk.setFont(Some(&NSFont::systemFontOfSize(11.5)));
    unsafe {
        chk.setTarget(Some(target));
        chk.setAction(Some(action));
    }
    chk
}

fn make_code_text_view(
    mtm: MainThreadMarker,
    frame: CGRect,
    font_size: f64,
) -> (Retained<NSScrollView>, Retained<NSTextView>) {
    make_code_text_view_inner(mtm, frame, font_size, false)
}

fn make_editable_code_text_view(
    mtm: MainThreadMarker,
    frame: CGRect,
    font_size: f64,
) -> (Retained<NSScrollView>, Retained<NSTextView>) {
    make_code_text_view_inner(mtm, frame, font_size, true)
}

fn make_code_text_view_inner(
    mtm: MainThreadMarker,
    frame: CGRect,
    font_size: f64,
    editable: bool,
) -> (Retained<NSScrollView>, Retained<NSTextView>) {
    let sv = NSScrollView::initWithFrame(mtm.alloc(), frame);
    sv.setHasVerticalScroller(true);
    sv.setAutohidesScrollers(true);
    sv.setDrawsBackground(true);
    sv.setBackgroundColor(&NSColor::colorWithSRGBRed_green_blue_alpha(
        0.040, 0.047, 0.066, 1.0,
    ));
    sv.setWantsLayer(true);
    if let Some(l) = sv.layer() {
        l.setCornerRadius(8.0);
        l.setMasksToBounds(true);
        l.setBorderWidth(0.8);
        let bd = NSColor::colorWithCalibratedWhite_alpha(1.0, 0.12).CGColor();
        l.setBorderColor(Some(&bd));
    }

    let inner_w = (frame.size.width - 14.0).max(100.0);
    let inner_h = frame.size.height.max(40.0);
    let tv = NSTextView::initWithFrame(
        mtm.alloc(),
        CGRect::new(CGPoint::new(0.0, 0.0), CGSize::new(inner_w, inner_h)),
    );
    tv.setEditable(editable);
    tv.setSelectable(true);
    tv.setRichText(false);
    if editable {
        tv.setAllowsUndo(true);
        tv.setAutomaticQuoteSubstitutionEnabled(false);
        tv.setAutomaticDashSubstitutionEnabled(false);
        tv.setAutomaticTextReplacementEnabled(false);
        tv.setAutomaticSpellingCorrectionEnabled(false);
        tv.setContinuousSpellCheckingEnabled(false);
        tv.setSmartInsertDeleteEnabled(false);
        tv.setInsertionPointColor(Some(&NSColor::colorWithSRGBRed_green_blue_alpha(
            0.40, 0.92, 0.95, 1.0,
        )));
    }
    tv.setDrawsBackground(true);
    tv.setBackgroundColor(&NSColor::colorWithSRGBRed_green_blue_alpha(
        0.040, 0.047, 0.066, 1.0,
    ));
    tv.setVerticallyResizable(true);
    tv.setHorizontallyResizable(false);
    tv.setMinSize(CGSize::new(0.0, inner_h));
    tv.setMaxSize(CGSize::new(f64::MAX, f64::MAX));
    tv.setTextContainerInset(CGSize::new(8.0, 6.0));
    tv.setFont(Some(&NSFont::monospacedSystemFontOfSize_weight(
        font_size, 0.0,
    )));
    tv.setTextColor(Some(&NSColor::colorWithSRGBRed_green_blue_alpha(
        0.90, 0.95, 0.98, 0.94,
    )));
    sv.setDocumentView(Some(&tv));
    (sv, tv)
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_and_format_excluded_domains_trims_and_deduplicates() {
        let parsed = parse_excluded_domains(
            " 1password, bitwarden , , 1PASSWORD, mail.proton\naccounts.google, bank ",
        );
        assert_eq!(
            parsed,
            vec![
                "1password",
                "bitwarden",
                "mail.proton",
                "accounts.google",
                "bank"
            ]
        );
        assert_eq!(
            format_excluded_domains(&parsed),
            "1password, bitwarden, mail.proton, accounts.google, bank"
        );
        assert!(parse_excluded_domains(" , , \n ").is_empty());
    }

    #[test]
    fn format_audit_log_handles_empty_and_newest_first() {
        assert_eq!(format_audit_log(&[]), "No agent calls recorded yet.");

        let entries = vec![
            IpcAuditEntry {
                timestamp_unix: 1_700_000_001,
                method: "ping".to_string(),
                ok: true,
                duration_ms: 1,
                detail: "ready".to_string(),
            },
            IpcAuditEntry {
                timestamp_unix: 1_700_000_005,
                method: "list_clipboard".to_string(),
                ok: false,
                duration_ms: 0,
                detail: "denied\nextra".to_string(),
            },
        ];
        let rendered = format_audit_log(&entries);
        let lines: Vec<&str> = rendered.lines().collect();
        assert_eq!(lines.len(), 2);
        // Newest entry first
        assert!(lines[0].contains("[✗]"));
        assert!(lines[0].contains("list_clipboard"));
        assert!(lines[0].contains("(0ms)"));
        assert!(lines[0].contains("denied extra"));
        assert!(lines[1].contains("[✓]"));
        assert!(lines[1].contains("ping"));
        assert!(lines[1].contains("(1ms)"));
        assert!(lines[1].contains("ready"));
    }

    #[test]
    fn compact_home_path_replaces_only_home_prefix() {
        assert_eq!(
            compact_home_path_with_home(
                Path::new("/home/demo/.gemini/config/mcp_config.json"),
                Some("/home/demo")
            ),
            "~/.gemini/config/mcp_config.json"
        );
        assert_eq!(
            compact_home_path_with_home(Path::new("/home/demo2/file"), Some("/home/demo")),
            "/home/demo2/file"
        );
        assert_eq!(
            compact_home_path_with_home(Path::new("/etc/hosts"), Some("/home/demo")),
            "/etc/hosts"
        );
    }

    #[test]
    fn format_test_feedback_prefixes_cleanly_without_duplication() {
        assert_eq!(
            format_test_feedback(&Ok("TachyonHub v0.1.0 — Ready".to_string())),
            ("✓ TachyonHub v0.1.0 — Ready".to_string(), true)
        );
        assert_eq!(
            format_test_feedback(&Ok("✓ Already prefixed".to_string())),
            ("✓ Already prefixed".to_string(), true)
        );
        assert_eq!(
            format_test_feedback(&Err("Socket refused".to_string())),
            ("✗ Socket refused".to_string(), false)
        );
    }

    #[test]
    fn settings_tabs_include_dedicated_gateway_tab_in_order() {
        let tabs = SettingsTab::all();
        assert_eq!(tabs.len(), 6);
        assert_eq!(
            tabs,
            &[
                SettingsTab::General,
                SettingsTab::McpAgent,
                SettingsTab::Gateway,
                SettingsTab::ClipboardShots,
                SettingsTab::Permissions,
                SettingsTab::SearchAi,
            ]
        );
        for (i, &tab) in tabs.iter().enumerate() {
            assert_eq!(tab.index(), i);
            assert_eq!(SettingsTab::from_index(i), tab);
            assert!(!tab.label().is_empty());
            assert!(!tab.symbol().is_empty());
        }
        assert_eq!(SettingsTab::Gateway.symbol(), "network");
    }

    #[test]
    fn card_layout_is_monotonic_and_non_overlapping() {
        assert!(
            HERO_H >= 152.0,
            "hero card must fit header, auth mode strip, divider, and Test MCP row without overlap"
        );
        assert!(
            CAPABILITIES_H >= 242.0,
            "capabilities card must fit read-only, sensitive, and Jobs opt-in toggles + caution hint"
        );
        // Gateway Clients × Services 2-column matrix non-overlapping bounds
        assert!(
            GATEWAY_RIGHT_X >= GATEWAY_LEFT_X + GATEWAY_LEFT_W + GATEWAY_COL_GAP,
            "right services column must sit cleanly to the right of left clients column"
        );
        assert!(
            GATEWAY_RIGHT_X + GATEWAY_RIGHT_W <= CARD_W - 16.0 + 0.01,
            "right services column must stay inside card right margin"
        );
        assert!(
            GATEWAY_CLIENTS_SCROLL_Y + GATEWAY_CLIENTS_SCROLL_H < GATEWAY_LEFT_DIV_Y,
            "clients scroll list must not overlap left divider"
        );
        assert!(
            GATEWAY_LEFT_DIV_Y + 1.0 < GATEWAY_ADD_ROW_Y,
            "left divider must not overlap add-client input row"
        );
        assert!(
            GATEWAY_ADD_ROW_Y + 24.0 < GATEWAY_REMOVE_ROW_Y,
            "add-client row must not overlap remove-client row"
        );
        assert!(
            GATEWAY_REMOVE_ROW_Y + 24.0 <= GATEWAY_MATRIX_H,
            "remove-client row must stay inside matrix panel"
        );
        assert!(
            GATEWAY_SERVICES_HDR_Y + 22.0 < GATEWAY_SERVICES_ALL_Y,
            "services header + Manage Services button must not overlap All Exposed Services row"
        );
        assert!(
            GATEWAY_SERVICES_ALL_Y + 20.0 < GATEWAY_SERVICES_SCROLL_Y,
            "All Exposed Services row must not overlap services scroll list"
        );
        assert!(
            GATEWAY_SERVICES_SCROLL_Y + GATEWAY_SERVICES_SCROLL_H <= GATEWAY_MATRIX_H,
            "services scroll list must stay inside right matrix panel"
        );
        // Verify Edit ↗ + Lazy/Direct + Standby pills fit cleanly inside each MCP service row
        let row_w = (GATEWAY_RIGHT_W - 16.0) - 10.0;
        let edit_x = row_w - GATEWAY_SERVICE_EDIT_W - 6.0;
        let expose_x = edit_x - 44.0 - 6.0;
        let standby_x = expose_x - 50.0 - 4.0;
        assert!(
            standby_x - 6.0 - 48.0 >= 100.0,
            "MCP service title must keep >= 100pt width alongside Standby + Expose + Edit ↗"
        );
        assert!(
            GATEWAY_NOTE_Y >= GATEWAY_MATRIX_Y + GATEWAY_MATRIX_H + 4.0,
            "gateway tip note must sit cleanly below 2-column matrix"
        );
        assert!(
            GATEWAY_H >= GATEWAY_NOTE_Y + GATEWAY_NOTE_H + 6.0,
            "gateway card must fit top bar, 2-column matrix, and note without clipping"
        );
        // Dedicated Gateway tab layout: Gateway matrix at top + Auth Mode strip below, zero scrolling needed
        let gl = compute_gateway_tab_layout();
        assert_eq!(gl.gateway_y, TOP_MARGIN);
        assert!(gl.auth_y >= gl.gateway_y + GATEWAY_H + CARD_GAP);
        assert!(gl.total_height >= gl.auth_y + GATEWAY_AUTH_CARD_H + BOTTOM_MARGIN);
        assert!(
            gl.total_height <= WIN_H,
            "Gateway tab (total_height={}) must fit within WIN_H ({WIN_H}) with zero scrolling",
            gl.total_height
        );

        // MCP & Agent tab layout with compact Gateway summary jump card
        for serve_on in [true, false] {
            let l = compute_card_layout(serve_on);
            assert!(l.connect_y >= l.hero_y + HERO_H + CARD_GAP);
            assert!(l.gateway_summary_y >= l.connect_y + l.connect_h + CARD_GAP);
            assert!(l.privacy_y >= l.gateway_summary_y + GATEWAY_SUMMARY_H + CARD_GAP);
            assert!(l.capabilities_y >= l.privacy_y + PRIVACY_H + CARD_GAP);
            assert!(l.audit_y >= l.capabilities_y + CAPABILITIES_H + CARD_GAP);
            assert!(l.total_height >= l.audit_y + AUDIT_H + BOTTOM_MARGIN);
        }

        // Gateway summary line formatting
        let mut exposed_job = JobDef::new_default(JobKind::Mcp, "m1".into(), "M1".into());
        exposed_job.gateway_expose = GatewayExposeMode::Lazy;
        exposed_job.standby = true;
        let off_job = JobDef::new_default(JobKind::Mcp, "m2".into(), "M2".into());
        let line_on = format_gateway_summary_line(true, 4, &[exposed_job.clone(), off_job.clone()]);
        assert!(line_on.contains("● Gateway ON"));
        assert!(line_on.contains("4 clients"));
        assert!(line_on.contains("1 exposed MCP"));
        assert!(line_on.contains("1 standby"));
        let line_off = format_gateway_summary_line(false, 1, &[off_job]);
        assert!(line_off.contains("○ Gateway Paused"));
        assert!(line_off.contains("1 client"));
        assert!(line_off.contains("0 exposed MCPs"));
    }

    #[test]
    fn gateway_profile_helpers_format_commands_scopes_and_preserve_allowlists() {
        assert_eq!(
            format_profile_mcp_command("claude-code"),
            "tyhub --mcp --profile claude-code"
        );
        assert_eq!(
            format_profile_mcp_command("codex"),
            "tyhub --mcp --profile codex"
        );

        let mut profiles = vec![AgentProfile {
            name: "codex".to_string(),
            icon: "🧠".to_string(),
            icon_path: None,
            enabled: true,
            allow_native_tools: false,
            allow_gateway_tools: true,
            allowed_mcp_jobs: vec!["notes-mcp".to_string()],
        }];
        assert_eq!(format_profile_scope_label(profiles.first()), "1 job allowed");
        assert_eq!(format_profile_scope_label(None), "Not configured");

        upsert_agent_profile_flags(&mut profiles, "codex", true, false);
        assert_eq!(profiles.len(), 1);
        assert!(profiles[0].enabled);
        assert!(!profiles[0].allow_native_tools);
        assert!(!profiles[0].allow_gateway_tools);
        assert_eq!(profiles[0].allowed_mcp_jobs, vec!["notes-mcp"]);

        upsert_agent_profile_flags(&mut profiles, "antigravity", true, true);
        assert_eq!(profiles.len(), 2);
        assert_eq!(format_profile_scope_label(profiles.get(1)), "All exposed");
    }

    #[test]
    fn gateway_matrix_client_add_remove_and_service_allowlist_toggling() {
        let mut profiles = crate::config::default_agent_profiles();
        assert_eq!(profiles.len(), 4);

        // Slugify, add, deduplicate
        let added = add_agent_profile(&mut profiles, "  Gemini CLI! ").expect("add gemini-cli");
        assert_eq!(added, "gemini-cli");
        assert_eq!(profiles.len(), 5);
        assert!(add_agent_profile(&mut profiles, "GEMINI-CLI").is_err());
        assert!(add_agent_profile(&mut profiles, "   !!!  ").is_err());

        // Built-in "default" cannot be removed; custom client can be removed
        assert!(remove_agent_profile(&mut profiles, "default").is_err());
        let next_sel = remove_agent_profile(&mut profiles, "gemini-cli").expect("remove custom");
        assert_eq!(next_sel, "default");
        assert_eq!(profiles.len(), 4);

        // Per-service allowlist toggling + fail-closed when unchecking last service
        let mut demo_mcp = JobDef::new_default(
            JobKind::Mcp,
            "demo-mcp".to_string(),
            "Demo MCP (Streamable HTTP)".to_string(),
        );
        demo_mcp.gateway_expose = GatewayExposeMode::Lazy;
        demo_mcp.standby = true;

        let mut git_mcp = JobDef::new_default(
            JobKind::Mcp,
            "git-mcp".to_string(),
            "Git MCP".to_string(),
        );
        git_mcp.gateway_expose = GatewayExposeMode::Direct;

        let mut off_mcp = JobDef::new_default(
            JobKind::Mcp,
            "private-mcp".to_string(),
            "Private MCP".to_string(),
        );
        off_mcp.gateway_expose = GatewayExposeMode::Off;

        let mcp_jobs = vec![demo_mcp.clone(), git_mcp.clone(), off_mcp.clone()];
        let codex = profiles
            .iter_mut()
            .find(|p| p.name == "codex")
            .expect("codex profile");

        // Starts in "All Exposed" mode
        assert_eq!(
            format_client_scope_pill(codex, &mcp_jobs),
            ("All".to_string(), ScopePillTone::All)
        );
        assert!(service_is_checked_for_profile(codex, &demo_mcp));
        assert!(service_is_checked_for_profile(codex, &git_mcp));
        assert!(!service_is_checked_for_profile(codex, &off_mcp));

        // Unchecking one service from "All" switches to explicit allowlist containing only the other exposed service
        toggle_service_in_profile(codex, "demo-mcp", false, &mcp_jobs);
        assert!(codex.allow_gateway_tools);
        assert_eq!(codex.allowed_mcp_jobs, vec!["git-mcp"]);
        assert_eq!(
            format_client_scope_pill(codex, &mcp_jobs),
            ("1/3".to_string(), ScopePillTone::Scoped)
        );
        assert!(!service_is_checked_for_profile(codex, &demo_mcp));
        assert!(service_is_checked_for_profile(codex, &git_mcp));

        // Re-checking demo-mcp adds it to explicit allowlist (2/3)
        toggle_service_in_profile(codex, "demo-mcp", true, &mcp_jobs);
        assert_eq!(codex.allowed_mcp_jobs, vec!["git-mcp", "demo-mcp"]);
        assert_eq!(
            format_client_scope_pill(codex, &mcp_jobs),
            ("2/3".to_string(), ScopePillTone::Scoped)
        );

        // Unchecking all services fails closed (pauses allow_gateway_tools instead of escalating to All!)
        toggle_service_in_profile(codex, "git-mcp", false, &mcp_jobs);
        toggle_service_in_profile(codex, "demo-mcp", false, &mcp_jobs);
        assert!(!codex.allow_gateway_tools);
        assert!(codex.allowed_mcp_jobs.is_empty());
        assert_eq!(
            format_client_scope_pill(codex, &mcp_jobs),
            ("Off".to_string(), ScopePillTone::Off)
        );

        // Checking one service when Gateway Services is Off re-enables strictly for that 1 service
        toggle_service_in_profile(codex, "demo-mcp", true, &mcp_jobs);
        assert!(codex.allow_gateway_tools);
        assert_eq!(codex.allowed_mcp_jobs, vec!["demo-mcp"]);

        // Checking "All Exposed Services" returns to wildcard mode
        set_profile_all_services_mode(codex, true, &mcp_jobs);
        assert!(codex.allow_gateway_tools);
        assert!(codex.allowed_mcp_jobs.is_empty());
        assert_eq!(
            format_client_scope_pill(codex, &mcp_jobs),
            ("All".to_string(), ScopePillTone::All)
        );

        // Unchecking "All Exposed Services" materializes exposed services into explicit allowlist
        set_profile_all_services_mode(codex, false, &mcp_jobs);
        assert_eq!(codex.allowed_mcp_jobs, vec!["demo-mcp", "git-mcp"]);
    }

    #[test]
    fn format_audit_log_preserves_same_second_and_caps_at_50() {
        let same_sec: Vec<IpcAuditEntry> = (1..=3)
            .map(|i| IpcAuditEntry {
                timestamp_unix: 1_700_000_010,
                method: format!("call_{i}"),
                ok: true,
                duration_ms: i,
                detail: String::new(),
            })
            .collect();
        let lines: Vec<String> = format_audit_log(&same_sec)
            .lines()
            .map(String::from)
            .collect();
        assert_eq!(lines.len(), 3);
        assert!(lines[0].contains("call_3"));
        assert!(lines[1].contains("call_2"));
        assert!(lines[2].contains("call_1"));

        let many: Vec<IpcAuditEntry> = (0..65)
            .map(|i| IpcAuditEntry {
                timestamp_unix: 1_700_000_000 + i,
                method: format!("m_{i}"),
                ok: true,
                duration_ms: 1,
                detail: String::new(),
            })
            .collect();
        let capped: Vec<String> = format_audit_log(&many).lines().map(String::from).collect();
        assert_eq!(capped.len(), 50);
        assert!(capped[0].contains("m_64"));
        assert!(capped[49].contains("m_15"));
    }

    #[test]
    fn client_pill_widths_fill_row_without_overflow() {
        let all = McpClientKind::all();
        let widths = compute_client_pill_widths(all, CARD_W - 32.0, 7.0);
        assert_eq!(widths.len(), all.len());
        let sum: f64 = widths.iter().sum::<f64>() + 7.0 * (all.len() - 1) as f64;
        assert!((sum - (CARD_W - 32.0)).abs() < 1.0);
    }

    #[test]
    fn policy_text_editor_geometry_is_non_overlapping_and_zero_scroll() {
        // Mode switcher sits cleanly to the right of Gateway header and inside right card margin
        assert!(
            GATEWAY_MODE_SEG_X >= GATEWAY_HDR_X + GATEWAY_HDR_W + 16.0,
            "mode switcher must not overlap Gateway title header"
        );
        assert!(
            GATEWAY_MODE_SEG_X + GATEWAY_MODE_SEG_W <= CARD_W - 16.0 + 0.01,
            "mode switcher must stay inside Gateway card right margin"
        );
        assert!(
            GATEWAY_MODE_SEG_Y + GATEWAY_MODE_SEG_H <= 37.0,
            "mode switcher must not overlap Gateway subtitle row"
        );
        assert!(
            GATEWAY_MODE_BTN_GAP >= 10.0,
            "mode switcher buttons must maintain >= 10pt gap"
        );
        assert!(
            4.0 + GATEWAY_MODE_MATRIX_W + GATEWAY_MODE_BTN_GAP + GATEWAY_MODE_JSON_W + 4.0
                <= GATEWAY_MODE_SEG_W + 0.01,
            "mode switcher pills must fit cleanly inside segmented container"
        );

        // Policy editor container fits inside Gateway card bounds with zero scroll
        assert_eq!(GATEWAY_POLICY_X, 16.0);
        assert_eq!(GATEWAY_POLICY_Y, GATEWAY_MATRIX_Y);
        assert!(GATEWAY_POLICY_X + GATEWAY_POLICY_W <= CARD_W - 16.0 + 0.01);
        assert!(
            GATEWAY_POLICY_Y + GATEWAY_POLICY_H <= GATEWAY_H - 6.0,
            "policy editor container must stay inside GATEWAY_H"
        );

        // Toolbar Push-bezel-safe >= 10pt gaps across all 5 action buttons
        let tb = compute_policy_toolbar_layout();
        assert_eq!(tb.apply_x, 0.0);
        assert!(
            tb.format_x - (tb.apply_x + GATEWAY_POLICY_APPLY_W) >= 10.0,
            "Apply & Save -> Format gap must be >= 10pt"
        );
        assert!(
            tb.reload_x - (tb.format_x + GATEWAY_POLICY_FORMAT_W) >= 10.0,
            "Format -> Reload gap must be >= 10pt"
        );
        assert!(
            tb.open_x - (tb.reload_x + GATEWAY_POLICY_RELOAD_W) >= 10.0,
            "Reload -> Open File gap must be >= 10pt"
        );
        assert!(
            tb.schema_x - (tb.open_x + GATEWAY_POLICY_OPEN_W) >= 10.0,
            "Open File -> Schema gap must be >= 10pt"
        );
        assert!(
            (tb.schema_x + GATEWAY_POLICY_SCHEMA_W - GATEWAY_POLICY_W).abs() < 0.01,
            "Schema button must align cleanly to right edge of policy container"
        );
        assert!(tb.hint_w >= 120.0, "filename hint must have room between Reload and Open File");

        // Vertical stack inside policy container: toolbar -> status -> editor -> ~82pt diagnostics
        assert!(
            GATEWAY_POLICY_TOOLBAR_Y + GATEWAY_POLICY_TOOLBAR_H < GATEWAY_POLICY_STATUS_Y,
            "toolbar must not overlap status strip"
        );
        assert!(
            GATEWAY_POLICY_STATUS_Y + GATEWAY_POLICY_STATUS_H < GATEWAY_POLICY_EDITOR_Y,
            "status strip must not overlap JSON editor"
        );
        assert!(
            GATEWAY_POLICY_EDITOR_Y + GATEWAY_POLICY_EDITOR_H < GATEWAY_POLICY_DIAG_Y,
            "JSON editor must not overlap diagnostics box"
        );
        assert!(
            (GATEWAY_POLICY_DIAG_H - 82.0).abs() <= 4.0,
            "diagnostics box should be ~82pt tall"
        );
        assert!(
            GATEWAY_POLICY_DIAG_Y + GATEWAY_POLICY_DIAG_H <= GATEWAY_POLICY_H + 0.01,
            "diagnostics box must fit inside policy container"
        );
    }

    #[test]
    fn policy_diagnostics_and_status_strip_formatting_helpers() {
        // 1. Valid clean policy (0 warnings)
        let valid_doc = GatewayPolicyDocument::from_agent_api_config(&AgentApiConfig::default());
        let valid_json = gateway_policy::format_policy_pretty(&valid_doc).unwrap();
        let clean_report = gateway_policy::parse_and_validate_policy_text(&valid_json, &[]);
        assert!(clean_report.valid);
        let (status_ok, tone_ok) = format_policy_status_strip(&clean_report);
        assert_eq!(tone_ok, PolicyStatusTone::Valid);
        assert!(status_ok.starts_with("✓ Valid policy · "));
        assert!(status_ok.contains("4 clients"));
        assert!(status_ok.contains("4 rules"));
        assert!(status_ok.ends_with("schema v1"));
        let diag_ok = format_policy_diagnostics(&clean_report);
        assert!(diag_ok.contains("✓ No syntax or semantic issues"));

        // 2. Valid with warnings (e.g. unknown service ID + bearer_legacy)
        let warn_json = r#"{
  "$schema": "./gateway-policy.schema.json",
  "schemaVersion": "featherhub.gateway.policy/v1",
  "gatewayEnabled": true,
  "authMode": "bearer_legacy",
  "defaults": { "effect": "deny" },
  "clients": {
    "codex": {
      "enabled": true,
      "allowGatewayTools": true,
      "rules": [
        { "effect": "allow", "service": "ghost-mcp", "tools": ["get_*"] }
      ]
    }
  }
}"#;
        let warn_report = gateway_policy::parse_and_validate_policy_text(
            warn_json,
            &["github-mcp".to_string()],
        );
        assert!(warn_report.valid);
        let (status_w, tone_w) = format_policy_status_strip(&warn_report);
        assert_eq!(tone_w, PolicyStatusTone::Warning);
        assert_eq!(status_w, "⚠ Valid with 2 warnings · 1 client · 1 rule");
        let diag_w = format_policy_diagnostics(&warn_report);
        assert!(diag_w.contains("WARN   Line 5:"));
        assert!(diag_w.contains("[authMode]"));
        assert!(diag_w.contains("WARN   Line 12:"));
        assert!(diag_w.contains("[clients.codex.rules[0].service]"));
        assert!(diag_w.contains("ghost-mcp"));

        // 3. Invalid policy with errors & warnings: errors sorted first and formatted cleanly
        let synthetic_report = PolicyValidationReport {
            valid: false,
            document: None,
            diagnostics: vec![
                PolicyDiagnostic {
                    severity: DiagnosticSeverity::Warning,
                    line: Some(22),
                    column: None,
                    path: "$.clients.codex.rules[0].service".to_string(),
                    message: "Unknown service ID 'ghost'".to_string(),
                },
                PolicyDiagnostic {
                    severity: DiagnosticSeverity::Error,
                    line: Some(14),
                    column: Some(9),
                    path: "$.clients.codex".to_string(),
                    message: "unknown field `bogus`\nexpected enabled".to_string(),
                },
            ],
            client_count: 1,
            rule_count: 1,
        };
        let (status_e, tone_e) = format_policy_status_strip(&synthetic_report);
        assert_eq!(tone_e, PolicyStatusTone::Error);
        assert_eq!(status_e, "✗ 1 error — fix before applying");
        let diag_e = format_policy_diagnostics(&synthetic_report);
        let lines: Vec<&str> = diag_e.lines().collect();
        assert_eq!(lines.len(), 2);
        assert_eq!(
            lines[0],
            "ERROR  Line 14:9   [clients.codex]  unknown field `bogus` expected enabled"
        );
        assert_eq!(
            lines[1],
            "WARN   Line 22     [clients.codex.rules[0].service]  Unknown service ID 'ghost'"
        );

        // 4. Auth Mode strip labels
        assert_eq!(
            format_auth_mode_strip(AuthMode::UnixSocket).0,
            "● Unix Socket (Local · Active)"
        );
        assert_eq!(format_auth_mode_strip(AuthMode::Dpop).0, "● DPoP (Tunnel)");
        assert_eq!(
            format_auth_mode_strip(AuthMode::BearerLegacy).0,
            "● Bearer (Legacy · Deprecated ⚠)"
        );
    }

    #[test]
    fn bidirectional_matrix_mutations_preserve_untouched_clients_and_custom_rules() {
        let mut cfg = AgentApiConfig::default();
        let mut doc = GatewayPolicyDocument::from_agent_api_config(&cfg);
        doc.auth_mode = AuthMode::Dpop;

        // Give `codex` custom tool-level allow + deny glob rules
        doc.clients.get_mut("codex").unwrap().rules = vec![
            AclRule {
                effect: RuleEffect::Allow,
                service: "postgres-mcp".to_string(),
                tools: vec!["select_*".to_string()],
                note: Some("Read-only SQL".to_string()),
            },
            AclRule {
                effect: RuleEffect::Deny,
                service: "postgres-mcp".to_string(),
                tools: vec!["drop_*".to_string()],
                note: Some("Never drop tables".to_string()),
            },
        ];

        // Give `claude-code` custom deny guard on secrets-mcp
        let claude_custom_rules = vec![
            AclRule {
                effect: RuleEffect::Allow,
                service: "*".to_string(),
                tools: vec!["*".to_string()],
                note: None,
            },
            AclRule {
                effect: RuleEffect::Deny,
                service: "secrets-mcp".to_string(),
                tools: vec!["*".to_string()],
                note: Some("No secrets".to_string()),
            },
        ];
        doc.clients.get_mut("claude-code").unwrap().rules = claude_custom_rules.clone();

        // 1. Toggling gateway enabled preserves auth_mode & all custom rules
        policy_set_gateway_enabled(&mut doc, true);
        assert!(doc.gateway_enabled);
        assert_eq!(doc.auth_mode, AuthMode::Dpop);
        assert_eq!(doc.clients["claude-code"].rules, claude_custom_rules);

        // 2. Adding and removing a custom client preserves untouched clients' custom rules
        let added = policy_add_client(&mut doc, "Gemini CLI").expect("add gemini-cli");
        assert_eq!(added, "gemini-cli");
        assert!(policy_add_client(&mut doc, "gemini-cli").is_err());
        assert_eq!(doc.clients["claude-code"].rules, claude_custom_rules);
        assert_eq!(doc.clients["codex"].rules.len(), 2);

        // 3. Updating icon & flags on codex preserves codex's custom rules AND claude-code's rules
        policy_set_client_icon_path(
            &mut doc,
            &cfg,
            "codex",
            Some("~/icons/codex.svg".to_string()),
            false,
        );
        policy_set_client_flags(&mut doc, &cfg, "codex", true, false, true);
        assert_eq!(doc.clients["codex"].rules.len(), 2);
        assert_eq!(doc.clients["codex"].rules[0].tools, vec!["select_*"]);
        assert_eq!(doc.clients["codex"].rules[1].tools, vec!["drop_*"]);
        assert_eq!(doc.clients["claude-code"].rules, claude_custom_rules);

        // 4. Toggling an additional service on codex preserves codex's postgres rules AND claude-code's rules
        let mut pg_job = JobDef::new_default(JobKind::Mcp, "postgres-mcp".into(), "Postgres".into());
        pg_job.gateway_expose = GatewayExposeMode::Lazy;
        let mut gh_job = JobDef::new_default(JobKind::Mcp, "github-mcp".into(), "GitHub".into());
        gh_job.gateway_expose = GatewayExposeMode::Direct;
        let mcp_jobs = vec![pg_job, gh_job];

        policy_toggle_service(&mut doc, &cfg, "codex", "github-mcp", true, &mcp_jobs);
        assert_eq!(doc.clients["codex"].rules.len(), 3);
        assert_eq!(doc.clients["codex"].rules[0].tools, vec!["select_*"]);
        assert_eq!(doc.clients["codex"].rules[1].tools, vec!["drop_*"]);
        assert_eq!(doc.clients["codex"].rules[2].service, "github-mcp");
        assert_eq!(doc.clients["claude-code"].rules, claude_custom_rules);

        // 5. Removing gemini-cli works; removing default fails
        assert!(policy_remove_client(&mut doc, "default").is_err());
        let next_sel = policy_remove_client(&mut doc, "gemini-cli").expect("remove gemini-cli");
        assert_eq!(next_sel, "default");
        assert_eq!(doc.clients["claude-code"].rules, claude_custom_rules);

        // 6. Sync back to AgentApiConfig keeps everything consistent and handles __none__ sentinel
        doc.apply_to_agent_api_config(&mut cfg);
        assert!(cfg.gateway_enabled);
        let codex_prof = cfg.resolve_profile(Some("codex")).unwrap();
        assert_eq!(
            codex_prof.allowed_mcp_jobs,
            vec!["github-mcp".to_string(), "postgres-mcp".to_string()]
        );
        assert_eq!(codex_prof.icon_path.as_deref(), Some("~/icons/codex.svg"));
        assert!(!codex_prof.allow_native_tools);

        // Verify __none__ sentinel renders as 0 jobs / Off pill rather than 1
        let locked_prof = AgentProfile {
            name: "locked".to_string(),
            icon: "🔒".to_string(),
            icon_path: None,
            enabled: true,
            allow_native_tools: true,
            allow_gateway_tools: true,
            allowed_mcp_jobs: vec![NONE_ALLOWED_SENTINEL.to_string()],
        };
        assert_eq!(format_profile_scope_label(Some(&locked_prof)), "0 jobs allowed");
        assert_eq!(
            format_client_scope_pill(&locked_prof, &mcp_jobs),
            ("0/2".to_string(), ScopePillTone::Off)
        );
        assert_eq!(
            format_client_scope_pill(&locked_prof, &[]),
            ("0".to_string(), ScopePillTone::Off)
        );
    }
}
