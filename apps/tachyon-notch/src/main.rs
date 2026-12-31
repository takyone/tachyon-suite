mod app;
mod i18n;
mod media;
mod notch_view;
mod power;
mod shelf;
mod timer;
mod visualizer;
mod volume;

use objc2::MainThreadMarker;
use objc2_app_kit::{NSApplication, NSApplicationActivationPolicy};

fn main() {
    let _ = tachyon_i18n::init_from_disk();
    let mtm = MainThreadMarker::new().expect("TachyonNotch must run on the main thread");
    let app = NSApplication::sharedApplication(mtm);
    app.setActivationPolicy(NSApplicationActivationPolicy::Accessory);

    let _controller = app::TachyonNotchController::new(mtm);
    app.run();
}
