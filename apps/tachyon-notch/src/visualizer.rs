use std::cell::{Cell, RefCell};

use objc2::rc::Retained;
use objc2::{define_class, msg_send, sel, DefinedClass, MainThreadMarker, MainThreadOnly};
use objc2_app_kit::{NSBezierPath, NSColor, NSView};
use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use objc2_foundation::{NSObjectProtocol, NSTimer};
use tachyon_ui::tokens;

/// Ultra-light 4-bar audio equalizer for the right wing of the notch.
/// Runs a low-frequency 12 fps timer ONLY while `animating == true`; completely stops (0% CPU) otherwise.
pub struct VisualizerIvars {
    animating: Cell<bool>,
    phase: Cell<f64>,
    accent: Cell<(f64, f64, f64)>,
    timer: RefCell<Option<Retained<NSTimer>>>,
}

define_class!(
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[ivars = VisualizerIvars]
    pub struct AudioVisualizerView;

    unsafe impl NSObjectProtocol for AudioVisualizerView {}

    impl AudioVisualizerView {
        #[unsafe(method(onTick:))]
        fn on_tick(&self, _timer: Option<&NSTimer>) {
            let p = self.ivars().phase.get() + 0.42;
            self.ivars().phase.set(p);
            self.setNeedsDisplay(true);
        }

        #[unsafe(method(drawRect:))]
        fn draw_rect(&self, _dirty: CGRect) {
            let bounds = self.bounds();
            let w = bounds.size.width;
            let h = bounds.size.height;
            let bar_count = 4usize;
            let bar_w = 2.4;
            let gap = 2.0;
            let total_w = bar_count as f64 * bar_w + (bar_count - 1) as f64 * gap;
            let start_x = (w - total_w) / 2.0;

            let animating = self.ivars().animating.get();
            let p = self.ivars().phase.get();
            let (r, g, b) = self.ivars().accent.get();
            let color = NSColor::colorWithSRGBRed_green_blue_alpha(
                r,
                g,
                b,
                if animating { 0.92 } else { 0.35 },
            );
            color.setFill();

            let freqs = [1.0, 1.37, 0.83, 1.61];
            let offsets = [0.0, 1.4, 2.7, 4.1];

            for i in 0..bar_count {
                let norm = if animating {
                    let wave = ((p * freqs[i] + offsets[i]).sin() * 0.5 + 0.5)
                        * 0.65
                        + ((p * 0.55 + offsets[i] * 1.3).cos() * 0.5 + 0.5) * 0.35;
                    0.22 + wave * 0.78
                } else {
                    0.22
                };
                let bh = (h * norm).clamp(3.0, h);
                let x = start_x + i as f64 * (bar_w + gap);
                let y = (h - bh) / 2.0;
                let rect = CGRect::new(CGPoint::new(x, y), CGSize::new(bar_w, bh));
                let path = NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(
                    rect,
                    bar_w / 2.0,
                    bar_w / 2.0,
                );
                path.fill();
            }
        }
    }
);

impl AudioVisualizerView {
    pub fn new(mtm: MainThreadMarker, frame: CGRect) -> Retained<Self> {
        let this = mtm.alloc::<Self>().set_ivars(VisualizerIvars {
            animating: Cell::new(false),
            phase: Cell::new(0.0),
            accent: Cell::new(tokens::RGB_ACCENT_TEAL),
            timer: RefCell::new(None),
        });
        unsafe { msg_send![super(this), initWithFrame: frame] }
    }

    pub fn set_accent(&self, rgb: (f64, f64, f64)) {
        self.ivars().accent.set(rgb);
        self.setNeedsDisplay(true);
    }

    pub fn set_animating(&self, active: bool) {
        if self.ivars().animating.get() == active {
            return;
        }
        self.ivars().animating.set(active);
        if active {
            if self.ivars().timer.borrow().is_none() {
                let t = unsafe {
                    NSTimer::scheduledTimerWithTimeInterval_target_selector_userInfo_repeats(
                        1.0 / 12.0, // Lightweight 12 fps — smooth yet minimal GPU/CPU load
                        self,
                        sel!(onTick:),
                        None,
                        true,
                    )
                };
                *self.ivars().timer.borrow_mut() = Some(t);
            }
        } else if let Some(t) = self.ivars().timer.borrow_mut().take() {
            t.invalidate();
        }
        self.setNeedsDisplay(true);
    }
}
