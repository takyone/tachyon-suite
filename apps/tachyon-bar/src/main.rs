mod accessibility;
mod app;
mod config;
mod floating_panel;
mod i18n;
mod native_hider;
mod option_drag;

use objc2::MainThreadMarker;
use objc2_app_kit::{NSApplication, NSApplicationActivationPolicy};

fn main() {
    let _ = tachyon_i18n::init_from_disk();

    let mtm = MainThreadMarker::new().expect("TachyonBar must run on the main thread");
    let app = NSApplication::sharedApplication(mtm);
    app.setActivationPolicy(NSApplicationActivationPolicy::Accessory);

    let _controller = app::TachyonBarController::new(mtm);
    app.run();
}
