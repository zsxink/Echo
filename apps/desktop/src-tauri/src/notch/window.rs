//! Keep the native strip visible until its on-demand controls have subscribed.
//! The panel owns no session and is destroyed once its collapse animation ends.
#![allow(unsafe_code)]

use echo_desktop::ipc::events::PLAYER_SNAPSHOT_EVENT;
use echo_desktop::runtime::player::UiPlayerSnapshot;
use objc2_app_kit::{
    NSColor, NSStatusWindowLevel, NSWindow, NSWindowCollectionBehavior, NSWindowStyleMask,
    NSWorkspace, NSWorkspaceAccessibilityDisplayOptionsDidChangeNotification,
};
use objc2_foundation::{MainThreadMarker, NSPoint, NSSize};
use tauri::{AppHandle, Emitter, Manager, WebviewUrl, WebviewWindow, WebviewWindowBuilder};

use super::geometry::{self, WindowGeometry};
use super::{detect, strip, NotchPlayer};

pub const LABEL: &str = "notch";
pub use echo_desktop::ipc::events::NOTCH_HOVER_EVENT as HOVER_EVENT;

/// A paused player may not publish again after a freshly-created panel opens.
/// Retain only its latest transport frame. Position ticks never redraw the strip.
pub fn publish(app: &AppHandle, snapshot: UiPlayerSnapshot) {
    let Some(player) = app.try_state::<NotchPlayer>() else {
        return;
    };
    let changed = {
        let Ok(mut latest) = player.latest.lock() else {
            return;
        };
        let changed = latest
            .as_ref()
            .is_none_or(|old| strip::changed(old, &snapshot));
        *latest = Some(snapshot);
        changed
    };
    if changed && player.available() && player.enabled() {
        let handle = app.clone();
        let _ = app.run_on_main_thread(move || strip::refresh(&handle));
    }
}

pub(super) const fn frame(target: WindowGeometry) -> NSRect {
    NSRect::new(
        NSPoint::new(target.x, target.y),
        NSSize::new(target.width, target.height),
    )
}

fn geometry(expanded: bool) -> Result<WindowGeometry, String> {
    let detected = detect::detect().ok_or("no display reports a camera housing")?;
    Ok(geometry::window_geometry(
        detected.screen,
        detected.notch,
        expanded,
    ))
}

pub fn ensure(app: &AppHandle, expanded: bool) -> Result<(), String> {
    strip::ensure(app, geometry(false)?)?;
    if let Some(window) = app.get_webview_window(LABEL) {
        let rect = frame(geometry(expanded)?);
        with_window(&window, |native| native.setFrame_display(rect, true))?;
    }
    strip::show(!expanded);
    Ok(())
}

/// The tracking area is active even when Echo is not the frontmost application.
pub(super) fn open_panel(app: &AppHandle) {
    let Some(player) = app.try_state::<NotchPlayer>() else {
        return;
    };
    if !player.available() || !player.enabled() || app.get_webview_window(LABEL).is_some() {
        return;
    }
    if let Err(error) = build_panel(app) {
        tracing::warn!(%error, "could not open the notch controls");
        remove_panel(app);
    }
}

fn build_panel(app: &AppHandle) -> Result<(), String> {
    let target = geometry(true)?;
    let mtm = MainThreadMarker::new().ok_or("notch controls require the main thread")?;
    let window = WebviewWindowBuilder::new(app, LABEL, WebviewUrl::App("notch.html".into()))
        .title("Echo")
        .inner_size(target.width, target.height)
        .decorations(false)
        .transparent(true)
        .shadow(false)
        .resizable(false)
        .maximizable(false)
        .minimizable(false)
        .closable(false)
        .always_on_top(true)
        .skip_taskbar(true)
        .focused(false)
        .visible(false)
        .build()
        .map_err(|error| error.to_string())?;
    with_window(&window, |native| {
        native.setStyleMask(NSWindowStyleMask::Borderless);
        configure_chrome(native);
        native.setFrame_display(frame(target), true);
        install_hover_catcher(mtm, native, app);
    })?;
    let handle = app.clone();
    window.on_window_event(move |event| {
        if matches!(event, tauri::WindowEvent::Destroyed) {
            // Tauri removes its label after dispatching the destruction event.
            // Recheck afterwards if the pointer came back during that handoff.
            let app = handle.clone();
            tauri::async_runtime::spawn_blocking(move || {
                let callback = app.clone();
                let _ = app.run_on_main_thread(move || {
                    if strip::is_visible()
                        && callback.get_webview_window(LABEL).is_none()
                        && geometry(false).is_ok_and(contains_pointer)
                    {
                        open_panel(&callback);
                    }
                });
            });
        }
    });
    Ok(())
}

fn with_window(window: &WebviewWindow, action: impl FnOnce(&NSWindow)) -> Result<(), String> {
    let _mtm = MainThreadMarker::new().ok_or("notch controls require the main thread")?;
    let ptr = window.ns_window().map_err(|error| error.to_string())?;
    // SAFETY: the live Tauri window owns this NSWindow for the duration of the call.
    action(unsafe { &*ptr.cast::<NSWindow>() });
    Ok(())
}

pub(super) fn configure_chrome(window: &NSWindow) {
    window.setLevel(NSStatusWindowLevel);
    window.setCollectionBehavior(
        NSWindowCollectionBehavior::CanJoinAllSpaces
            | NSWindowCollectionBehavior::Stationary
            | NSWindowCollectionBehavior::IgnoresCycle
            | NSWindowCollectionBehavior::FullScreenAuxiliary,
    );
    window.setHasShadow(false);
    window.setOpaque(false);
    window.setBackgroundColor(Some(&NSColor::clearColor()));
}

pub fn remove(app: &AppHandle) {
    strip::remove();
    remove_panel(app);
}

fn remove_panel(app: &AppHandle) {
    if let Some(window) = app.get_webview_window(LABEL) {
        if let Err(error) = window.destroy() {
            tracing::warn!(%error, "notch window could not be destroyed");
        }
    }
}

fn contains_pointer(target: WindowGeometry) -> bool {
    let point = NSEvent::mouseLocation();
    point.x >= target.x
        && point.x < target.x + target.width
        && point.y >= target.y
        && point.y <= target.y + target.height
}

/// The existing resize command doubles as a renderer-ready handshake. Leave
/// the native strip visible while the page loads, including during a fast exit.
pub fn set_expanded(app: &AppHandle, expanded: bool) -> Result<(), String> {
    let window = app
        .get_webview_window(LABEL)
        .ok_or("notch window is not open")?;
    if !expanded {
        strip::show(true);
        return window.destroy().map_err(|error| error.to_string());
    }
    let target = geometry(true)?;
    if !contains_pointer(target) {
        remove_panel(app);
        return Err("the pointer left while the controls were loading".into());
    }
    let snapshot = app
        .state::<NotchPlayer>()
        .latest
        .lock()
        .ok()
        .and_then(|latest| latest.clone());
    if let Some(snapshot) = snapshot {
        window
            .emit_to(LABEL, PLAYER_SNAPSHOT_EVENT, snapshot)
            .map_err(|error| error.to_string())?;
    }
    with_window(&window, |native| {
        native.setFrame_display(frame(target), true);
        native.orderFrontRegardless();
    })?;
    strip::show(false);
    Ok(())
}

// --- hover capture -----------------------------------------------------------
//
// `WKWebView`'s tracking areas are active only while the app is active, so a
// pointer hovering the bar while another app is frontmost produced no event and
// the user had to click Echo first. An `.activeAlways` tracking area on a view
// we own fires regardless of activation; it only reports "inside / outside" and
// the renderer keeps owning the animation.

use objc2::{
    define_class, msg_send, rc::Retained, runtime::NSObjectProtocol, AllocAnyThread, DefinedClass,
    MainThreadOnly,
};
use objc2_app_kit::{NSEvent, NSTrackingArea, NSTrackingAreaOptions, NSView};
use objc2_foundation::{NSObject, NSRect};

struct HoverIvars {
    app: AppHandle,
}

define_class!(
    #[unsafe(super = NSView)]
    #[thread_kind = MainThreadOnly]
    #[ivars = HoverIvars]
    struct HoverCatcher;

    unsafe impl NSObjectProtocol for HoverCatcher {}

    impl HoverCatcher {
        #[unsafe(method(mouseEntered:))]
        fn entered(&self, _event: &NSEvent) {
            let _ = self.ivars().app.emit(HOVER_EVENT, true);
        }

        #[unsafe(method(mouseExited:))]
        fn exited(&self, _event: &NSEvent) {
            let _ = self.ivars().app.emit(HOVER_EVENT, false);
        }
    }
);

/// Install the hover catcher under the web view. Tracking is position based, so
/// sitting below the web view does not stop it from firing, and it can never
/// swallow a click meant for the panel.
fn install_hover_catcher(
    mtm: objc2_foundation::MainThreadMarker,
    ns_window: &objc2_app_kit::NSWindow,
    app: &AppHandle,
) {
    use objc2_app_kit::{NSAutoresizingMaskOptions, NSWindowOrderingMode};

    let Some(content) = ns_window.contentView() else {
        return;
    };
    let this = HoverCatcher::alloc(mtm).set_ivars(HoverIvars { app: app.clone() });
    // SAFETY: `initWithFrame:` is NSView's designated initializer for this subclass.
    let catcher: Retained<HoverCatcher> =
        unsafe { msg_send![super(this), initWithFrame: content.bounds()] };
    catcher.setAutoresizingMask(
        NSAutoresizingMaskOptions::ViewWidthSizable | NSAutoresizingMaskOptions::ViewHeightSizable,
    );
    // SAFETY: the area's owner is the catcher, which outlives it (retained by the
    // view hierarchy), and `.inVisibleRect` keeps the rect in sync with the view.
    let area = unsafe {
        NSTrackingArea::initWithRect_options_owner_userInfo(
            NSTrackingArea::alloc(),
            NSRect::ZERO,
            NSTrackingAreaOptions::MouseEnteredAndExited
                | NSTrackingAreaOptions::ActiveAlways
                | NSTrackingAreaOptions::InVisibleRect,
            Some(&catcher),
            None,
        )
    };
    catcher.addTrackingArea(&area);
    content.addSubview_positioned_relativeTo(&catcher, NSWindowOrderingMode::Below, None);
}

// --- screen parameter observer ----------------------------------------------
//
// Plugging/unplugging a display, changing arrangement or resolution, or
// closing/opening the lid all republish the screen list. The notch can appear
// or disappear in that moment, so the window is re-evaluated rather than left
// at a stale frame.

use std::cell::RefCell;

use objc2_app_kit::NSApplicationDidChangeScreenParametersNotification;
use objc2_foundation::{NSNotification, NSNotificationCenter};

thread_local! {
    static OBSERVER: RefCell<Option<Retained<ScreenObserver>>> = const { RefCell::new(None) };
}

struct ObserverIvars {
    app: AppHandle,
}

define_class!(
    #[unsafe(super = NSObject)]
    #[thread_kind = MainThreadOnly]
    #[ivars = ObserverIvars]
    struct ScreenObserver;

    unsafe impl NSObjectProtocol for ScreenObserver {}

    impl ScreenObserver {
        #[unsafe(method(displayOptionsChanged:))]
        fn display_options_changed(&self, _notification: &NSNotification) {
            strip::refresh_motion();
        }

        #[unsafe(method(screenParametersChanged:))]
        fn screen_parameters_changed(&self, _notification: &NSNotification) {
            let app = self.ivars().app.clone();
            // The notification can arrive while `AppKit` is mid-update; defer the
            // work so the screen list is settled and the window frame is applied
            // outside the notification delivery.
            std::thread::spawn(move || {
                let callback_app = app.clone();
                let _ = app.run_on_main_thread(move || {
                    if let Some(player) = callback_app.try_state::<super::NotchPlayer>() {
                        player.refresh_screen(&callback_app);
                    }
                });
            });
        }
    }
);

/// Deregister one observer. `addObserver:selector:name:object:` keeps an
/// unretained reference, so the center must be told before the `Retained` is
/// dropped; otherwise it later messages freed memory.
fn unregister(observer: &ScreenObserver) {
    // SAFETY: the observer is alive for this call and was registered with the
    // default center.
    unsafe {
        NSNotificationCenter::defaultCenter().removeObserver(observer);
        NSWorkspace::sharedWorkspace()
            .notificationCenter()
            .removeObserver(observer);
    }
}

/// Move the current registration out of `slot`, deregistering it before it can
/// be dropped, and hand it back to the caller. Both the replacement path and
/// the shutdown path go through this one sequence, so a future edit cannot
/// introduce a second deregistration order. Generic over the slot value so the
/// transition is testable without the `AppKit` main thread.
fn take_registration<T>(slot: &RefCell<Option<T>>, deregister: impl FnOnce(&T)) -> Option<T> {
    let previous = slot.borrow_mut().take();
    if let Some(previous) = &previous {
        deregister(previous);
    }
    previous
}

/// Observe screen-parameter changes for the lifetime of the app.
///
/// Idempotent: a second install replaces the stored observer instead of
/// stacking a second notification registration.
pub fn install_screen_observer(app: &AppHandle) -> Result<(), String> {
    let mtm = objc2_foundation::MainThreadMarker::new()
        .ok_or_else(|| "screen observer must be installed on the main thread".to_owned())?;
    let this = ScreenObserver::alloc(mtm).set_ivars(ObserverIvars { app: app.clone() });
    // SAFETY: NSObject's designated initializer is valid for this subclass.
    let observer: Retained<ScreenObserver> = unsafe { msg_send![super(this), init] };
    // Registering a replacement must first deregister the previous observer:
    // the center holds it without retaining it, so dropping the old slot value
    // without this step leaves a dangling registration behind.
    drop(OBSERVER.with(|slot| take_registration(slot, |previous| unregister(previous))));
    let center = NSNotificationCenter::defaultCenter();
    // SAFETY: the selector is implemented above and the observer outlives the
    // registration (kept in the thread-local slot).
    unsafe {
        NSWorkspace::sharedWorkspace()
            .notificationCenter()
            .addObserver_selector_name_object(
                &observer,
                objc2::sel!(displayOptionsChanged:),
                Some(NSWorkspaceAccessibilityDisplayOptionsDidChangeNotification),
                None,
            );
        center.addObserver_selector_name_object(
            &observer,
            objc2::sel!(screenParametersChanged:),
            Some(NSApplicationDidChangeScreenParametersNotification),
            None,
        );
    }
    OBSERVER.with(|slot| *slot.borrow_mut() = Some(observer));
    Ok(())
}

/// Remove the observer (called on explicit shutdown in tests and on exit).
pub fn unregister_screen_observer() {
    strip::remove();
    drop(OBSERVER.with(|slot| take_registration(slot, |previous| unregister(previous))));
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `install_screen_observer` needs the `AppKit` main thread and a live
    /// notification center, neither of which the test harness provides. The
    /// regression lives in the slot transition, so drive that with stand-in
    /// values and count deregistrations through the same seam the real
    /// install uses.
    #[test]
    fn reinstalling_the_screen_observer_removes_the_previous_registration() {
        let slot = RefCell::new(None::<&'static str>);
        let deregistered = RefCell::new(Vec::new());
        // The closure only borrows the log, so it is `Copy` and can be handed
        // to each call by value — the same way the real install passes
        // `unregister` as a fresh `FnOnce`.
        let deregister = |value: &&'static str| deregistered.borrow_mut().push(*value);

        assert_eq!(take_registration(&slot, deregister), None);
        slot.replace(Some("first"));
        // A second install replaces: the previous registration is deregistered
        // before the replacement is stored, so the center never keeps a pointer
        // to a dropped observer.
        assert_eq!(take_registration(&slot, deregister), Some("first"));
        slot.replace(Some("second"));
        assert_eq!(*deregistered.borrow(), vec!["first"]);
        assert_eq!(
            *slot.borrow(),
            Some("second"),
            "exactly one registration remains after two installs"
        );

        // Shutdown uses the same sequence and leaves an empty slot.
        assert_eq!(take_registration(&slot, deregister), Some("second"));
        assert_eq!(*deregistered.borrow(), vec!["first", "second"]);
        assert_eq!(*slot.borrow(), None);
    }
}
