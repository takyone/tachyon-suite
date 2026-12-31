use std::cell::{Cell, RefCell};
use std::fs;
use std::path::{Path, PathBuf};

use objc2::rc::{Retained, Weak};
use objc2::runtime::ProtocolObject;
use objc2::{define_class, msg_send, sel, DefinedClass, MainThreadMarker, MainThreadOnly};
use objc2_app_kit::{
    NSColor, NSDragOperation, NSDraggingItem, NSDraggingSession, NSDraggingSource, NSEvent, NSFont,
    NSImageScaling, NSImageView, NSPasteboardWriting, NSSharingService,
    NSSharingServiceNameSendViaAirDrop, NSTextAlignment, NSTextField, NSTrackingArea,
    NSTrackingAreaOptions, NSView, NSWorkspace,
};
use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use objc2_foundation::{NSArray, NSObject, NSObjectProtocol, NSString, NSURL};
use objc2_quartz_core::CATransaction;
use serde::{Deserialize, Serialize};

const MAX_SHELF_ITEMS: usize = 20;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ShelfItem {
    pub path: PathBuf,
    pub name: String,
}

impl ShelfItem {
    pub fn from_path(path: PathBuf) -> Self {
        let name = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("File")
            .to_string();
        Self { path, name }
    }
}

#[derive(Debug, Default, Serialize, Deserialize)]
pub struct ShelfStore {
    pub items: Vec<ShelfItem>,
}

impl ShelfStore {
    fn store_path() -> Option<PathBuf> {
        let home = std::env::var_os("HOME")?;
        Some(
            PathBuf::from(home)
                .join("Library")
                .join("Application Support")
                .join("FeatherNotch")
                .join("shelf.json"),
        )
    }

    pub fn load() -> Self {
        let Some(p) = Self::store_path() else {
            return Self::default();
        };
        let Ok(raw) = fs::read_to_string(p) else {
            return Self::default();
        };
        let mut store: Self = serde_json::from_str(&raw).unwrap_or_default();
        store.items.retain(|it| it.path.exists());
        store
    }

    pub fn save(&self) {
        let Some(p) = Self::store_path() else { return };
        if let Some(parent) = p.parent() {
            let _ = fs::create_dir_all(parent);
        }
        if let Ok(json) = serde_json::to_string_pretty(self) {
            let _ = fs::write(p, json);
        }
    }

    pub fn add_paths(&mut self, paths: &[PathBuf]) -> bool {
        let mut changed = false;
        for p in paths {
            if !p.exists() {
                continue;
            }
            if !self.items.iter().any(|it| it.path == *p) {
                self.items.insert(0, ShelfItem::from_path(p.clone()));
                changed = true;
            }
        }
        if self.items.len() > MAX_SHELF_ITEMS {
            self.items.truncate(MAX_SHELF_ITEMS);
        }
        if changed {
            self.save();
        }
        changed
    }

    pub fn remove_at(&mut self, idx: usize) -> bool {
        if idx < self.items.len() {
            self.items.remove(idx);
            self.save();
            true
        } else {
            false
        }
    }

    pub fn clear(&mut self) {
        if !self.items.is_empty() {
            self.items.clear();
            self.save();
        }
    }

    pub fn all_existing_paths(&self) -> Vec<PathBuf> {
        self.items
            .iter()
            .filter(|it| it.path.exists())
            .map(|it| it.path.clone())
            .collect()
    }
}

/// Launch macOS native AirDrop sheet for one or more local files (`NSSharingServiceNameSendViaAirDrop`).
pub fn trigger_airdrop(paths: &[PathBuf]) -> bool {
    let urls: Vec<Retained<NSURL>> = paths
        .iter()
        .filter(|p| p.exists())
        .map(|p| NSURL::fileURLWithPath(&NSString::from_str(&p.to_string_lossy())))
        .collect();
    if urls.is_empty() {
        return false;
    }

    let Some(service) =
        NSSharingService::sharingServiceNamed(unsafe { NSSharingServiceNameSendViaAirDrop })
    else {
        return false;
    };

    let any_refs: Vec<&objc2::runtime::AnyObject> = urls
        .iter()
        .map(|u| unsafe { &*(Retained::as_ptr(u) as *const objc2::runtime::AnyObject) })
        .collect();
    let arr = NSArray::from_slice(&any_refs);

    unsafe {
        if service.canPerformWithItems(Some(&arr)) {
            service.performWithItems(&arr);
            return true;
        }
    }
    false
}

/// Reveal a staged file in Finder.
pub fn reveal_in_finder(path: &Path) {
    let url = NSURL::fileURLWithPath(&NSString::from_str(&path.to_string_lossy()));
    let arr = NSArray::from_slice(&[&*url]);
    NSWorkspace::sharedWorkspace().activateFileViewerSelectingURLs(&arr);
}

/// Interactive file card inside FeatherNotch's Shelf:
/// - Click to reveal in Finder
/// - Drag OUT into any app (Mail, Slack, Finder, Browser) via native `NSDraggingSession`
/// - Click top-right `×` badge (or right-click) to remove from Shelf
pub struct ShelfTileIvars {
    item_index: Cell<usize>,
    path: RefCell<PathBuf>,
    hovered: Cell<bool>,
    down_pt: Cell<CGPoint>,
    started_drag: Cell<bool>,
    close_badge: RefCell<Option<Retained<NSTextField>>>,
    controller: RefCell<Option<Weak<NSObject>>>,
}

define_class!(
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[ivars = ShelfTileIvars]
    pub struct ShelfFileTile;

    unsafe impl NSObjectProtocol for ShelfFileTile {}

    unsafe impl NSDraggingSource for ShelfFileTile {
        #[unsafe(method(draggingSession:sourceOperationMaskForDraggingContext:))]
        fn dragging_session_source_operation_mask(
            &self,
            _session: &NSDraggingSession,
            _context: objc2_app_kit::NSDraggingContext,
        ) -> NSDragOperation {
            NSDragOperation::Copy | NSDragOperation::Move
        }
    }

    impl ShelfFileTile {
        #[unsafe(method(acceptsFirstMouse:))]
        fn accepts_first_mouse(&self, _event: Option<&NSEvent>) -> bool {
            true
        }

        #[unsafe(method(mouseEntered:))]
        fn mouse_entered(&self, _event: &NSEvent) {
            self.ivars().hovered.set(true);
            self.refresh_style();
        }

        #[unsafe(method(mouseExited:))]
        fn mouse_exited(&self, _event: &NSEvent) {
            self.ivars().hovered.set(false);
            self.refresh_style();
        }

        #[unsafe(method(mouseDown:))]
        fn mouse_down(&self, event: &NSEvent) {
            let pt = self.convertPoint_fromView(event.locationInWindow(), None);
            let b = self.bounds();
            // Top-right 18x18 corner removes item cleanly
            if pt.x >= b.size.width - 18.0 && pt.y >= b.size.height - 18.0 {
                self.notify_controller(sel!(onShelfRemoveTile:));
                return;
            }
            self.ivars().down_pt.set(pt);
            self.ivars().started_drag.set(false);
        }

        #[unsafe(method(mouseDragged:))]
        fn mouse_dragged(&self, event: &NSEvent) {
            if self.ivars().started_drag.get() {
                return;
            }
            let pt = self.convertPoint_fromView(event.locationInWindow(), None);
            let start = self.ivars().down_pt.get();
            if ((pt.x - start.x).powi(2) + (pt.y - start.y).powi(2)).sqrt() < 4.0 {
                return;
            }
            self.ivars().started_drag.set(true);

            let path = self.ivars().path.borrow().clone();
            if !path.exists() {
                return;
            }
            let url = NSURL::fileURLWithPath(&NSString::from_str(&path.to_string_lossy()));
            let writer: &ProtocolObject<dyn NSPasteboardWriting> =
                ProtocolObject::from_ref(&*url);
            let mtm = MainThreadMarker::from(self);
            let drag_item =
                NSDraggingItem::initWithPasteboardWriter(mtm.alloc(), writer);
            let icon = NSWorkspace::sharedWorkspace()
                .iconForFile(&NSString::from_str(&path.to_string_lossy()));
            let frame = CGRect::new(
                CGPoint::new((self.bounds().size.width - 42.0) / 2.0, 22.0),
                CGSize::new(42.0, 42.0),
            );
            unsafe {
                drag_item.setDraggingFrame_contents(
                    frame,
                    Some(&*(Retained::as_ptr(&icon) as *const objc2::runtime::AnyObject)),
                );
            }
            let items = NSArray::from_slice(&[&*drag_item]);
            let source: &ProtocolObject<dyn NSDraggingSource> = ProtocolObject::from_ref(self);
            let _ = self.beginDraggingSessionWithItems_event_source(&items, event, source);
        }

        #[unsafe(method(mouseUp:))]
        fn mouse_up(&self, _event: &NSEvent) {
            if !self.ivars().started_drag.get() {
                let path = self.ivars().path.borrow().clone();
                if path.exists() {
                    reveal_in_finder(&path);
                }
            }
        }

        #[unsafe(method(rightMouseDown:))]
        fn right_mouse_down(&self, _event: &NSEvent) {
            self.notify_controller(sel!(onShelfRemoveTile:));
        }
    }
);

impl ShelfFileTile {
    pub fn new(
        mtm: MainThreadMarker,
        frame: CGRect,
        index: usize,
        item: &ShelfItem,
        controller: &NSObject,
    ) -> Retained<Self> {
        let this = mtm.alloc::<Self>().set_ivars(ShelfTileIvars {
            item_index: Cell::new(index),
            path: RefCell::new(item.path.clone()),
            hovered: Cell::new(false),
            down_pt: Cell::new(CGPoint::new(0.0, 0.0)),
            started_drag: Cell::new(false),
            close_badge: RefCell::new(None),
            controller: RefCell::new(Some(Weak::new(controller))),
        });
        let tile: Retained<Self> = unsafe { msg_send![super(this), initWithFrame: frame] };
        tile.setWantsLayer(true);
        tile.setToolTip(Some(&NSString::from_str(&format!(
            "{}\nDrag out to drop anywhere • Click to reveal • Right-click to remove",
            item.name
        ))));

        if let Some(layer) = tile.layer() {
            layer.setCornerRadius(10.0);
            layer.setMasksToBounds(true);
            let bg = NSColor::colorWithCalibratedWhite_alpha(1.0, 0.06).CGColor();
            layer.setBackgroundColor(Some(&bg));
        }

        let icon = NSWorkspace::sharedWorkspace()
            .iconForFile(&NSString::from_str(&item.path.to_string_lossy()));
        let icon_view = NSImageView::initWithFrame(
            mtm.alloc(),
            CGRect::new(
                CGPoint::new((frame.size.width - 36.0) / 2.0, frame.size.height - 46.0),
                CGSize::new(36.0, 36.0),
            ),
        );
        icon_view.setImageScaling(NSImageScaling::ScaleProportionallyUpOrDown);
        icon_view.setImage(Some(&icon));
        tile.addSubview(&icon_view);

        let name_lbl = NSTextField::initWithFrame(
            mtm.alloc(),
            CGRect::new(CGPoint::new(4.0, 6.0), CGSize::new(frame.size.width - 8.0, 15.0)),
        );
        name_lbl.setStringValue(&NSString::from_str(&truncate_name(&item.name, 10)));
        name_lbl.setBezeled(false);
        name_lbl.setDrawsBackground(false);
        name_lbl.setEditable(false);
        name_lbl.setSelectable(false);
        name_lbl.setAlignment(NSTextAlignment::Center);
        name_lbl.setFont(Some(&NSFont::systemFontOfSize(9.5)));
        name_lbl.setTextColor(Some(&NSColor::colorWithCalibratedWhite_alpha(1.0, 0.80)));
        tile.addSubview(&name_lbl);

        // Subtle hover `×` badge in top-right corner
        let badge = NSTextField::initWithFrame(
            mtm.alloc(),
            CGRect::new(
                CGPoint::new(frame.size.width - 17.0, frame.size.height - 17.0),
                CGSize::new(14.0, 14.0),
            ),
        );
        badge.setStringValue(&NSString::from_str("×"));
        badge.setBezeled(false);
        badge.setDrawsBackground(false);
        badge.setEditable(false);
        badge.setSelectable(false);
        badge.setAlignment(NSTextAlignment::Center);
        badge.setFont(Some(&NSFont::systemFontOfSize_weight(10.5, 0.3)));
        badge.setTextColor(Some(&NSColor::colorWithCalibratedWhite_alpha(1.0, 0.75)));
        badge.setHidden(true);
        tile.addSubview(&badge);
        *tile.ivars().close_badge.borrow_mut() = Some(badge);

        let opts = NSTrackingAreaOptions::MouseEnteredAndExited
            | NSTrackingAreaOptions::ActiveAlways
            | NSTrackingAreaOptions::InVisibleRect;
        let area = unsafe {
            NSTrackingArea::initWithRect_options_owner_userInfo(
                mtm.alloc(),
                tile.bounds(),
                opts,
                Some(&tile),
                None,
            )
        };
        tile.addTrackingArea(&area);
        tile
    }

    pub fn item_index(&self) -> usize {
        self.ivars().item_index.get()
    }

    fn refresh_style(&self) {
        let hovered = self.ivars().hovered.get();
        if let Some(badge) = self.ivars().close_badge.borrow().as_ref() {
            badge.setHidden(!hovered);
        }
        if let Some(layer) = self.layer() {
            CATransaction::begin();
            CATransaction::setDisableActions(true);
            let bg = NSColor::colorWithCalibratedWhite_alpha(1.0, if hovered { 0.13 } else { 0.06 })
                .CGColor();
            layer.setBackgroundColor(Some(&bg));
            CATransaction::commit();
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

fn truncate_name(s: &str, max_chars: usize) -> String {
    let chars: Vec<char> = s.chars().collect();
    if chars.len() <= max_chars {
        s.to_string()
    } else {
        let prefix: String = chars[..max_chars.saturating_sub(1)].iter().collect();
        format!("{prefix}…")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shelf_store_dedup_and_remove() {
        let mut store = ShelfStore::default();
        let p1 = PathBuf::from("/System/Library");
        let p2 = PathBuf::from("/Applications");
        assert!(store.add_paths(&[p1.clone(), p2.clone()]));
        assert_eq!(store.items.len(), 2);
        // Duplicate add is a no-op
        assert!(!store.add_paths(&[p1.clone()]));
        assert_eq!(store.items.len(), 2);
        assert!(store.remove_at(0));
        assert_eq!(store.items.len(), 1);
        store.clear();
        assert!(store.items.is_empty());
    }
}
