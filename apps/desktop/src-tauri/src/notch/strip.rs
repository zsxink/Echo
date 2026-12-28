//! The collapsed notch is an `AppKit` view. Neither a hidden web view nor a
//! second copy of the queue is needed to draw a thumbnail and three bars.
#![allow(unsafe_code)]

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;

use echo_core::application::ports::CoverCache;
use echo_desktop::runtime::player::UiPlayerSnapshot;
use objc2::{
    define_class, msg_send, rc::Retained, runtime::NSObjectProtocol, AllocAnyThread, DefinedClass,
    MainThreadOnly,
};
use objc2_app_kit::{
    NSBackingStoreType, NSBezierPath, NSColor, NSEvent, NSGraphicsContext, NSImage, NSPanel,
    NSTrackingArea, NSTrackingAreaOptions, NSView, NSWindowStyleMask, NSWorkspace,
};
use objc2_foundation::{MainThreadMarker, NSData, NSPoint, NSRect, NSSize, NSTimer};
use tauri::{AppHandle, Manager};

use super::{geometry::WindowGeometry, window, NotchPlayer};

thread_local! {
    static STRIP: RefCell<Option<Rc<Strip>>> = const { RefCell::new(None) };
}

struct Strip {
    panel: Retained<NSPanel>,
    view: Retained<StripView>,
    animation: RefCell<Option<Retained<NSTimer>>>,
}

#[derive(Default)]
struct Appearance {
    key: Option<String>,
    image: Option<Retained<NSImage>>,
    playing: bool,
}

struct StripIvars {
    app: AppHandle,
    appearance: RefCell<Appearance>,
    phase: Cell<f64>,
}

define_class!(
    #[unsafe(super = NSView)]
    #[thread_kind = MainThreadOnly]
    #[ivars = StripIvars]
    struct StripView;

    unsafe impl NSObjectProtocol for StripView {}

    impl StripView {
        #[unsafe(method(mouseEntered:))]
        fn entered(&self, _event: &NSEvent) {
            window::open_panel(&self.ivars().app);
        }

        #[unsafe(method(drawRect:))]
        fn draw(&self, _dirty: NSRect) {
            let bounds = self.bounds();
            let width = bounds.size.width;
            let appearance = self.ivars().appearance.borrow();
            NSColor::blackColor().setFill();
            // Round only the bottom corners, continuing the hardware housing.
            let mut surface = bounds;
            surface.size.height += 9.0;
            rounded(surface, 9.0);
            draw_cover(appearance.image.as_deref());
            if appearance.playing {
                NSColor::colorWithSRGBRed_green_blue_alpha(0.97, 0.24, 0.34, 1.0).setFill();
            } else {
                NSColor::systemGrayColor().setFill();
            }
            let phase = self.ivars().phase.get();
            for (x, height, offset) in [(0.0, 5.0, 0.0), (3.5, 10.0, 0.24), (7.0, 7.0, 0.44)] {
                let scale = if phase == 0.0 {
                    1.0
                } else {
                    0.31_f64.mul_add(((phase + offset) * std::f64::consts::PI / 0.7).cos(), 0.69)
                };
                rounded(rect(width - 22.5 + x, 10.0, 2.0, height * scale), 1.0);
            }
        }
    }
);

const fn rect(x: f64, y: f64, width: f64, height: f64) -> NSRect {
    NSRect::new(NSPoint::new(x, y), NSSize::new(width, height))
}

fn rounded(frame: NSRect, radius: f64) {
    NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(frame, radius, radius).fill();
}

fn draw_cover(image: Option<&NSImage>) {
    let frame = rect(10.0, 8.0, 16.0, 16.0);
    if let Some(image) = image {
        NSGraphicsContext::saveGraphicsState_class();
        NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(frame, 4.0, 4.0).addClip();
        image.drawInRect(frame);
        NSGraphicsContext::restoreGraphicsState_class();
    } else {
        NSColor::darkGrayColor().setFill();
        rounded(frame, 4.0);
        NSColor::lightGrayColor().setFill();
        rounded(rect(15.0, 13.0, 6.0, 6.0), 3.0);
        NSColor::blackColor().setFill();
        rounded(rect(16.0, 14.0, 4.0, 4.0), 2.0);
    }
}

impl Strip {
    fn new(mtm: MainThreadMarker, app: &AppHandle, frame: NSRect) -> Self {
        let panel = NSPanel::initWithContentRect_styleMask_backing_defer(
            NSPanel::alloc(mtm),
            frame,
            NSWindowStyleMask::Borderless | NSWindowStyleMask::NonactivatingPanel,
            NSBackingStoreType::Buffered,
            false,
        );
        panel.setHidesOnDeactivate(false);
        window::configure_chrome(&panel);
        let this = StripView::alloc(mtm).set_ivars(StripIvars {
            app: app.clone(),
            appearance: RefCell::default(),
            phase: Cell::new(0.0),
        });
        // SAFETY: NSView's designated initializer, running on the main thread.
        let view: Retained<StripView> = unsafe {
            msg_send![super(this), initWithFrame: NSRect::new(NSPoint::ZERO, frame.size)]
        };
        // SAFETY: the owner is retained by the panel for the tracking area's lifetime.
        let area = unsafe {
            NSTrackingArea::initWithRect_options_owner_userInfo(
                NSTrackingArea::alloc(),
                NSRect::ZERO,
                NSTrackingAreaOptions::MouseEnteredAndExited
                    | NSTrackingAreaOptions::ActiveAlways
                    | NSTrackingAreaOptions::InVisibleRect,
                Some(&view),
                None,
            )
        };
        view.addTrackingArea(&area);
        panel.setContentView(Some(&view));
        Self {
            panel,
            view,
            animation: RefCell::default(),
        }
    }

    fn sync_animation(&self) {
        let animate = self.panel.isVisible()
            && self.view.ivars().appearance.borrow().playing
            && !NSWorkspace::sharedWorkspace().accessibilityDisplayShouldReduceMotion();
        let mut timer = self.animation.borrow_mut();
        if animate && timer.is_none() {
            let tick = block2::RcBlock::new(|_| {
                if let Some(strip) = current() {
                    let phase = &strip.view.ivars().phase;
                    phase.set((phase.get() + 0.08) % 1.4);
                    let width = strip.view.bounds().size.width;
                    strip
                        .view
                        .setNeedsDisplayInRect(rect(width - 24.0, 9.0, 13.0, 13.0));
                }
            });
            // SAFETY: a capture-free block, scheduled on the AppKit main run loop.
            *timer = Some(unsafe {
                NSTimer::scheduledTimerWithTimeInterval_repeats_block(0.08, true, &tick)
            });
        } else if !animate {
            if let Some(previous) = timer.take() {
                previous.invalidate();
                self.view.ivars().phase.set(0.0);
                self.view.setNeedsDisplay(true);
            }
        }
    }
}

fn current() -> Option<Rc<Strip>> {
    STRIP.with(|slot| slot.borrow().clone())
}

pub(super) fn ensure(app: &AppHandle, target: WindowGeometry) -> Result<(), String> {
    let mtm = MainThreadMarker::new().ok_or("notch strip requires the main thread")?;
    let frame = window::frame(target);
    if let Some(strip) = current() {
        strip.panel.setFrame_display(frame, true);
    } else {
        let strip = Rc::new(Strip::new(mtm, app, frame));
        STRIP.with(|slot| slot.replace(Some(strip)));
        refresh(app);
    }
    Ok(())
}

pub(super) fn is_visible() -> bool {
    current().is_some_and(|strip| strip.panel.isVisible())
}

pub(super) fn show(visible: bool) {
    if let Some(strip) = current() {
        if visible && !strip.panel.isVisible() {
            strip.panel.orderFrontRegardless();
        } else if !visible && strip.panel.isVisible() {
            strip.panel.orderOut(None);
        }
        strip.sync_animation();
    }
}

pub(super) fn remove() {
    show(false);
    STRIP.with(RefCell::take);
}

pub(super) fn refresh_motion() {
    if let Some(strip) = current() {
        strip.sync_animation();
    }
}

fn visible_state(snapshot: &UiPlayerSnapshot) -> (bool, Option<&str>) {
    let current = snapshot.current_queue_entry_id.is_some();
    let key = current
        .then_some(snapshot.current_cover_key.as_deref())
        .flatten();
    (current && snapshot.state == "playing", key)
}

pub(super) fn changed(old: &UiPlayerSnapshot, new: &UiPlayerSnapshot) -> bool {
    visible_state(old) != visible_state(new)
}

pub(super) fn refresh(app: &AppHandle) {
    let Some(strip) = current() else { return };
    let player = app.state::<NotchPlayer>();
    let (playing, key) = {
        let Ok(latest) = player.latest.lock() else {
            return;
        };
        let Some(snapshot) = latest.as_ref() else {
            return;
        };
        let (playing, key) = visible_state(snapshot);
        (playing, key.map(str::to_owned))
    };
    let changed = {
        let mut appearance = strip.view.ivars().appearance.borrow_mut();
        appearance.playing = playing;
        let changed = appearance.key != key;
        if changed {
            appearance.key.clone_from(&key);
            appearance.image = None;
        }
        changed
    };
    strip.sync_animation();
    strip.view.setNeedsDisplay(true);
    if let Some(key) = key.filter(|_| changed) {
        load_thumbnail(app.clone(), key);
    }
}

fn load_thumbnail(app: AppHandle, key: String) {
    tauri::async_runtime::spawn_blocking(move || {
        let cache = app.state::<Arc<dyn CoverCache>>();
        let Ok(Some(bytes)) = cache.thumbnail(&key, false) else {
            return;
        };
        let _ = app.run_on_main_thread(move || {
            let Some(strip) = current() else { return };
            let mut appearance = strip.view.ivars().appearance.borrow_mut();
            if appearance.key.as_deref() != Some(key.as_str()) {
                return;
            }
            appearance.image = NSImage::initWithData(NSImage::alloc(), &NSData::with_bytes(&bytes));
            drop(appearance);
            strip.view.setNeedsDisplay(true);
        });
    });
}
