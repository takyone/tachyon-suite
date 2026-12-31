mod app;
mod apps;
mod browser;
mod capture_inbox;
mod clipboard;
mod config;
mod disk_mgr;
mod fuzzy;
#[forbid(unsafe_code)]
mod gateway_policy;
mod hotkeys;
mod i18n;
mod icons;
mod ipc;
mod job_probe;
mod jobs;
mod mcp_cli;
#[forbid(unsafe_code)]
mod mcp_clients;
mod mcp_gateway;
#[forbid(unsafe_code)]
mod mcp_polyfill;
mod mcp_settings_window;
#[forbid(unsafe_code)]
mod policy;
mod process_mgr;
mod provider;
mod recording;
mod screenshot;
mod script_manager;
mod scroll_capture;
mod search;
#[forbid(unsafe_code)]
mod search_engine;
mod settings;
mod window_mgr;

use objc2::{sel, MainThreadMarker};
use objc2_app_kit::{
    NSApplication, NSApplicationActivationPolicy, NSEventModifierFlags, NSMenu, NSMenuItem,
};
use objc2_foundation::NSString;

/// Install a minimal hidden standard Edit menu on `NSApplication` so `⌘V` / `⌘C` / `⌘X` / `⌘A`
/// / `⌘Z` / `⇧⌘Z` work natively across every `NSTextField` and `NSTextView` in this Accessory app.
fn install_standard_edit_menu(mtm: MainThreadMarker, app: &NSApplication) {
    let main_menu = NSMenu::new(mtm);

    let app_item = NSMenuItem::new(mtm);
    let app_sub = NSMenu::new(mtm);
    app_item.setSubmenu(Some(&app_sub));
    main_menu.addItem(&app_item);

    let edit_item = NSMenuItem::new(mtm);
    let edit_sub = NSMenu::initWithTitle(mtm.alloc(), &NSString::from_str("Edit"));

    let add_cmd = |title: &str, action: objc2::runtime::Sel, key: &str, shift: bool| {
        let mi = unsafe {
            NSMenuItem::initWithTitle_action_keyEquivalent(
                mtm.alloc(),
                &NSString::from_str(title),
                Some(action),
                &NSString::from_str(key),
            )
        };
        if shift {
            mi.setKeyEquivalentModifierMask(
                NSEventModifierFlags::Command | NSEventModifierFlags::Shift,
            );
        } else {
            mi.setKeyEquivalentModifierMask(NSEventModifierFlags::Command);
        }
        edit_sub.addItem(&mi);
    };

    add_cmd("Undo", sel!(undo:), "z", false);
    add_cmd("Redo", sel!(redo:), "z", true);
    edit_sub.addItem(&NSMenuItem::separatorItem(mtm));
    add_cmd("Cut", sel!(cut:), "x", false);
    add_cmd("Copy", sel!(copy:), "c", false);
    add_cmd("Paste", sel!(paste:), "v", false);
    add_cmd("Select All", sel!(selectAll:), "a", false);

    edit_item.setSubmenu(Some(&edit_sub));
    main_menu.addItem(&edit_item);
    app.setMainMenu(Some(&main_menu));
}

fn main() {
    tachyon_i18n::init_from_disk();

    // Headless single-binary CLI & MCP stdio entrypoint (zero Cocoa / GUI overhead!)
    let args: Vec<String> = std::env::args().collect();
    if let Some(exit_code) = mcp_cli::try_run_cli_or_mcp(&args) {
        std::process::exit(exit_code);
    }

    let mtm = MainThreadMarker::new().expect("TachyonHub must run on the main thread");
    let app = NSApplication::sharedApplication(mtm);
    app.setActivationPolicy(NSApplicationActivationPolicy::Accessory);
    install_standard_edit_menu(mtm, &app);

    let _controller = app::FeatherHubController::new(mtm);
    app.run();
}
