mod app;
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
    let mtm = MainThreadMarker::new().expect("FeatherNotch must run on the main thread");
    let app = NSApplication::sharedApplication(mtm);
    app.setActivationPolicy(NSApplicationActivationPolicy::Accessory);

    let _controller = app::FeatherNotchController::new(mtm);
    app.run();
}
