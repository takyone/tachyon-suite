use std::cell::{Cell, RefCell};
use std::path::PathBuf;

use objc2::rc::{Retained, Weak};
use objc2::runtime::ProtocolObject;
use objc2::{define_class, msg_send, sel, DefinedClass, MainThreadMarker, MainThreadOnly};
use objc2_app_kit::{
    NSAutoresizingMaskOptions, NSBezierPath, NSColor, NSDragOperation, NSDraggingDestination,
    NSDraggingInfo, NSEvent, NSPasteboardTypeFileURL, NSTrackingArea, NSTrackingAreaOptions,
    NSView,
};
use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use objc2_foundation::{NSArray, NSObject, NSObjectProtocol, NSURL};
use tachyon_ui::tokens;

pub struct NotchSurfaceIvars {
    top_ear_radius: Cell<f64>,
    bottom_radius: Cell<f64>,
    expanded: Cell<bool>,
    drag_hover: Cell<bool>,
    airdrop_hover: Cell<bool>,
    accent: Cell<(f64, f64, f64)>,
    controller: RefCell<Option<Weak<NSObject>>>,
    last_dropped_paths: RefCell<Vec<PathBuf>>,
    last_drop_was_airdrop: Cell<bool>,
    airdrop_zone_x: Cell<f64>,
}

define_class!(
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[ivars = NotchSurfaceIvars]
    pub struct NotchSurfaceView;

    unsafe impl NSObjectProtocol for NotchSurfaceView {}

    unsafe impl NSDraggingDestination for NotchSurfaceView {
        #[unsafe(method(draggingEntered:))]
        fn dragging_entered(
            &self,
            sender: &ProtocolObject<dyn NSDraggingInfo>,
        ) -> NSDragOperation {
            if extract_file_paths(sender).is_empty() {
                return NSDragOperation::None;
            }
            self.ivars().drag_hover.set(true);
            self.update_airdrop_hover_from_drag(sender);
            self.setNeedsDisplay(true);
            self.notify_controller(sel!(onNotchDragEntered:));
            NSDragOperation::Copy
        }

        #[unsafe(method(draggingUpdated:))]
        fn dragging_updated(
            &self,
            sender: &ProtocolObject<dyn NSDraggingInfo>,
        ) -> NSDragOperation {
            self.update_airdrop_hover_from_drag(sender);
            self.notify_controller(sel!(onNotchDragUpdated:));
            NSDragOperation::Copy
        }

        #[unsafe(method(draggingExited:))]
        fn dragging_exited(&self, _sender: Option<&ProtocolObject<dyn NSDraggingInfo>>) {
            self.ivars().drag_hover.set(false);
            self.ivars().airdrop_hover.set(false);
            self.setNeedsDisplay(true);
            self.notify_controller(sel!(onNotchDragExited:));
        }

        #[unsafe(method(performDragOperation:))]
        fn perform_drag_operation(
            &self,
            sender: &ProtocolObject<dyn NSDraggingInfo>,
        ) -> objc2::runtime::Bool {
            let paths = extract_file_paths(sender);
            let is_airdrop = self.is_over_airdrop_zone(sender);
            self.ivars().drag_hover.set(false);
            self.ivars().airdrop_hover.set(false);
            self.setNeedsDisplay(true);

            if paths.is_empty() {
                return objc2::runtime::Bool::NO;
            }
            *self.ivars().last_dropped_paths.borrow_mut() = paths;
            self.ivars().last_drop_was_airdrop.set(is_airdrop);
            self.notify_controller(sel!(onNotchFilesDropped:));
            objc2::runtime::Bool::YES
        }
    }

    impl NotchSurfaceView {
        #[unsafe(method(acceptsFirstMouse:))]
        fn accepts_first_mouse(&self, _event: Option<&NSEvent>) -> bool {
            true
        }

        #[unsafe(method(mouseEntered:))]
        fn mouse_entered(&self, _event: &NSEvent) {
            self.notify_controller(sel!(onNotchMouseEntered:));
        }

        #[unsafe(method(mouseExited:))]
        fn mouse_exited(&self, _event: &NSEvent) {
            self.notify_controller(sel!(onNotchMouseExited:));
        }

        #[unsafe(method(mouseDown:))]
        fn mouse_down(&self, event: &NSEvent) {
            if event.modifierFlags().contains(objc2_app_kit::NSEventModifierFlags::Control) {
                self.notify_controller(sel!(onNotchContextMenu:));
            } else {
                self.notify_controller(sel!(onNotchClicked:));
            }
        }

        #[unsafe(method(rightMouseDown:))]
        fn right_mouse_down(&self, _event: &NSEvent) {
            self.notify_controller(sel!(onNotchContextMenu:));
        }

        #[unsafe(method(setFrameSize:))]
        fn set_frame_size(&self, new_size: CGSize) {
            let _: () = unsafe { msg_send![super(self), setFrameSize: new_size] };
            self.setNeedsDisplay(true);
        }

        /// Draw authentic MacBook hardware-notch silhouette:
        /// Concave outward fillets along top-left & top-right edge melting directly into the bezel,
        /// paired with smooth rounded lower corners and a hairline luminous dark-glass rim when expanded.
        #[unsafe(method(drawRect:))]
        fn draw_rect(&self, _dirty: CGRect) {
            let b = self.bounds();
            let w = b.size.width;
            let h = b.size.height;
            if w < 10.0 || h < 10.0 {
                return;
            }

            let ear = self.ivars().top_ear_radius.get().min(w * 0.12).min(h * 0.45);
            let br = self
                .ivars()
                .bottom_radius
                .get()
                .min((w - ear * 2.0) * 0.45)
                .min(h - 2.0);
            let inset_bottom = 1.0;

            let path = build_notch_path(w, h, ear, br, inset_bottom);

            // Pure hardware-notch obsidian black
            NSColor::blackColor().setFill();
            path.fill();

            // Subtle crisp hairline rim when expanded or receiving a file drag
            let expanded = self.ivars().expanded.get();
            let drag_hover = self.ivars().drag_hover.get();
            if expanded || drag_hover {
                let (r, g, bl) = self.ivars().accent.get();
                let rim = if drag_hover {
                    tokens::srgb_color(tokens::RGB_ACCENT_CYAN, 0.55)
                } else {
                    // Ultra-subtle luminous tint blended with neutral white
                    NSColor::colorWithSRGBRed_green_blue_alpha(
                        0.75 + r * 0.25,
                        0.75 + g * 0.25,
                        0.75 + bl * 0.25,
                        0.15,
                    )
                };
                rim.setStroke();
                path.setLineWidth(if drag_hover { 1.4 } else { 0.85 });
                path.stroke();
            }
        }
    }
);

impl NotchSurfaceView {
    pub fn new(mtm: MainThreadMarker, frame: CGRect, controller: &NSObject) -> Retained<Self> {
        let this = mtm.alloc::<Self>().set_ivars(NotchSurfaceIvars {
            top_ear_radius: Cell::new(9.0),
            bottom_radius: Cell::new(12.0),
            expanded: Cell::new(false),
            drag_hover: Cell::new(false),
            airdrop_hover: Cell::new(false),
            accent: Cell::new(tokens::RGB_ACCENT_TEAL),
            controller: RefCell::new(Some(Weak::new(controller))),
            last_dropped_paths: RefCell::new(Vec::new()),
            last_drop_was_airdrop: Cell::new(false),
            airdrop_zone_x: Cell::new(310.0),
        });
        let view: Retained<Self> = unsafe { msg_send![super(this), initWithFrame: frame] };
        view.setAutoresizingMask(
            NSAutoresizingMaskOptions::ViewWidthSizable
                | NSAutoresizingMaskOptions::ViewHeightSizable,
        );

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

        // Register for native Cocoa file drag-and-drop (0% CPU when not dragging!)
        let types = NSArray::from_slice(&[unsafe { NSPasteboardTypeFileURL }]);
        view.registerForDraggedTypes(&types);

        view
    }

    pub fn set_visual_state(&self, expanded: bool, top_ear: f64, bottom_radius: f64) {
        self.ivars().expanded.set(expanded);
        self.ivars().top_ear_radius.set(top_ear);
        self.ivars().bottom_radius.set(bottom_radius);
        self.setNeedsDisplay(true);
    }

    pub fn set_accent(&self, rgb: (f64, f64, f64)) {
        self.ivars().accent.set(rgb);
        self.setNeedsDisplay(true);
    }

    pub fn set_airdrop_split_x(&self, x: f64) {
        self.ivars().airdrop_zone_x.set(x);
    }

    pub fn is_airdrop_hovered(&self) -> bool {
        self.ivars().airdrop_hover.get()
    }

    pub fn is_drag_hovered(&self) -> bool {
        self.ivars().drag_hover.get()
    }

    pub fn take_dropped_files(&self) -> (Vec<PathBuf>, bool) {
        let paths = self.ivars().last_dropped_paths.borrow_mut().drain(..).collect();
        let airdrop = self.ivars().last_drop_was_airdrop.replace(false);
        (paths, airdrop)
    }

    fn is_over_airdrop_zone(&self, sender: &ProtocolObject<dyn NSDraggingInfo>) -> bool {
        if !self.ivars().expanded.get() {
            return false;
        }
        let loc_win = sender.draggingLocation();
        let loc = self.convertPoint_fromView(loc_win, None);
        loc.x >= self.ivars().airdrop_zone_x.get() && loc.y <= self.bounds().size.height - 34.0
    }

    fn update_airdrop_hover_from_drag(&self, sender: &ProtocolObject<dyn NSDraggingInfo>) {
        let over = self.is_over_airdrop_zone(sender);
        if self.ivars().airdrop_hover.get() != over {
            self.ivars().airdrop_hover.set(over);
        }
    }

    fn notify_controller(&self, action: objc2::runtime::Sel) {
        let target = self
            .ivars()
            .controller
            .borrow()
            .as_ref()
            .and_then(|w| w.load());
        let Some(target) = target else { return };
        unsafe {
            let _: () = msg_send![&*target, performSelector: action, withObject: self];
        }
    }
}

/// Build the authentic hardware-notch shape with top outward concave ears and bottom rounded corners.
fn build_notch_path(w: f64, h: f64, ear: f64, br: f64, bottom_y: f64) -> Retained<NSBezierPath> {
    let p = NSBezierPath::bezierPath();
    // Start at top-left outer tip (0, h)
    p.moveToPoint(CGPoint::new(0.0, h));
    // Concave ear curving smoothly inward & downward to (ear, h - ear)
    p.curveToPoint_controlPoint1_controlPoint2(
        CGPoint::new(ear, h - ear),
        CGPoint::new(ear * 0.62, h),
        CGPoint::new(ear, h - ear * 0.38),
    );
    // Left vertical side down to bottom-left corner start
    p.lineToPoint(CGPoint::new(ear, bottom_y + br));
    // Smooth bottom-left corner
    p.curveToPoint_controlPoint1_controlPoint2(
        CGPoint::new(ear + br, bottom_y),
        CGPoint::new(ear, bottom_y + br * 0.42),
        CGPoint::new(ear + br * 0.42, bottom_y),
    );
    // Bottom horizontal edge
    p.lineToPoint(CGPoint::new(w - ear - br, bottom_y));
    // Smooth bottom-right corner
    p.curveToPoint_controlPoint1_controlPoint2(
        CGPoint::new(w - ear, bottom_y + br),
        CGPoint::new(w - ear - br * 0.42, bottom_y),
        CGPoint::new(w - ear, bottom_y + br * 0.42),
    );
    // Right vertical side up to top-right ear start
    p.lineToPoint(CGPoint::new(w - ear, h - ear));
    // Concave top-right ear curving smoothly outward to top-right tip (w, h)
    p.curveToPoint_controlPoint1_controlPoint2(
        CGPoint::new(w, h),
        CGPoint::new(w - ear, h - ear * 0.38),
        CGPoint::new(w - ear * 0.62, h),
    );
    p.closePath();
    p
}

fn extract_file_paths(sender: &ProtocolObject<dyn NSDraggingInfo>) -> Vec<PathBuf> {
    let pb = sender.draggingPasteboard();
    let Some(items) = pb.pasteboardItems() else {
        return Vec::new();
    };
    let mut paths = Vec::new();
    for item in items.iter() {
        let Some(url_str) = item.stringForType(unsafe { NSPasteboardTypeFileURL }) else {
            continue;
        };
        if let Some(url) = NSURL::URLWithString(&url_str) {
            if let Some(path_ns) = url.path() {
                let p = PathBuf::from(path_ns.to_string());
                if p.exists() && !paths.contains(&p) {
                    paths.push(p);
                }
            }
        }
    }
    paths
}
