//! macOS: AppKit window with content extending under the titlebar and traffic-light buttons
//! centered vertically in the tab bar.

use winit::platform::macos::{OptionAsAlt, WindowAttributesExtMacOS, WindowExtMacOS};
use winit::window::{Window, WindowAttributes};

use crate::config::Config;

/// Dock icon badge counting panes waiting for user input across all windows.
pub fn dock_waiting(count: usize) {
    use objc2::MainThreadMarker;
    use objc2_app_kit::NSApplication;
    use objc2_foundation::NSString;

    let Some(mtm) = MainThreadMarker::new() else { return };
    let label = (count > 0).then(|| NSString::from_str(&count.to_string()));
    NSApplication::sharedApplication(mtm).dockTile().setBadgeLabel(label.as_deref());
}

fn option_as_alt(cfg: &Config) -> OptionAsAlt {
    match cfg.option_as_alt.as_str() {
        "both" => OptionAsAlt::Both,
        "left" => OptionAsAlt::OnlyLeft,
        "right" => OptionAsAlt::OnlyRight,
        _ => OptionAsAlt::None,
    }
}

/// macOS window creation attributes: full-size content under a transparent titleless titlebar
/// (the tab bar acts as the titlebar), and ⌥ treated as Alt if configured.
pub fn window_attrs(attrs: WindowAttributes, cfg: &Config) -> WindowAttributes {
    attrs
        .with_titlebar_transparent(true)
        .with_fullsize_content_view(true)
        .with_title_hidden(true)
        .with_option_as_alt(option_as_alt(cfg))
}

/// Updates an open window when config changes: ⌥ as Alt.
pub fn apply_config(window: &Window, cfg: &Config) {
    window.set_option_as_alt(option_as_alt(cfg));
}

/// The title bar is transparent: the tab bar underneath already uses the theme.
pub fn set_title_bar_dark(_window: &Window, _dark: bool) {}

/// Vertically centers the standard window buttons (close, miniaturize, zoom) in a `bar_h`-point
/// bar. AppKit places them at its shorter titlebar height and repositions them on resize, focus,
/// or fullscreen changes, so this must be re-applied after each change. No-op in fullscreen
/// where there are no buttons in the bar.
pub fn center_window_buttons(window: &Window, bar_h: f32) {
    use objc2_app_kit::NSWindowButton;

    if window.fullscreen().is_some() || bar_h <= 0.0 {
        return;
    }
    let Some(ns_window) = ffi::appkit::view(window).and_then(|v| v.window()) else { return };
    let (bar_h, scale) = (bar_h as f64, window.scale_factor());
    let buttons = [NSWindowButton::CloseButton, NSWindowButton::MiniaturizeButton, NSWindowButton::ZoomButton]
        .map(|kind| ns_window.standardWindowButton(kind));
    let Some(close) = &buttons[0] else { return };
    let Some(titlebar) = ffi::appkit::superview(close) else { return };
    let Some(container) = ffi::appkit::superview(&titlebar) else { return };
    // Resize the titlebar container to match the tab bar height, pinned to the top (AppKit y grows
    // upward); otherwise the buttons would fall outside its bounds and stop receiving clicks.
    let win = ns_window.frame();
    let mut frame = container.frame();
    let top = win.size.height - bar_h;
    if frame.size.height != bar_h || frame.origin.y != top {
        frame.size.height = bar_h;
        frame.origin.y = top;
        container.setFrame(frame);
    }
    let tb = titlebar.frame();
    for b in buttons.iter().flatten() {
        let mut origin = b.frame().origin;
        let y = ((tb.size.height - b.frame().size.height) / 2.0 * scale).round() / scale;
        if origin.y != y {
            origin.y = y;
            b.setFrameOrigin(origin);
        }
    }
}

/// Zooms or restores the window, like Option-clicking the green button (or double-clicking the
/// tab bar). On macOS `Window::set_maximized` runs the entire zoom animation synchronously inside
/// the current event handler, so winit queues every intermediate `Resized` until it finishes and
/// the content lags behind. Deferring it to the next run-loop turn lets each step render on time
/// (see `WindowEvent::Resized`).
pub fn toggle_zoom(window: &Window) {
    if let Some(ns_window) = ffi::appkit::view(window).and_then(|v| v.window()) {
        ffi::appkit::zoom_later(&ns_window);
    }
}

/// With animations disabled (`anim::off`), macOS opens and closes the window without its zoom
/// effect; otherwise uses the default behavior.
pub fn set_window_animation(window: &Window) {
    use objc2_app_kit::NSWindowAnimationBehavior;
    if let Some(ns_window) = ffi::appkit::view(window).and_then(|v| v.window()) {
        let off = crate::anim::off();
        ns_window.setAnimationBehavior(if off {
            NSWindowAnimationBehavior::None
        } else {
            NSWindowAnimationBehavior::Default
        });
    }
}

/// Shows a window created hidden, matching winit's default: brought to front and, if `active`,
/// given keyboard focus.
pub fn show_window(window: &Window, active: bool) {
    if let Some(ns_window) = ffi::appkit::view(window).and_then(|v| v.window()) {
        if active {
            ns_window.makeKeyAndOrderFront(None);
        } else {
            ns_window.orderFront(None);
        }
    }
}

/// Prevents macOS from dragging the window on its own when clicking inside our view. With content
/// under the titlebar stretched to the full tab bar height by `center_window_buttons`, AppKit asks
/// the view whether clicks there can move the window; non-opaque `NSView`s answer yes, causing the
/// window server to drag on tab clicks and handle double-clicks in conflict with ours. This gives
/// us full ownership of the bar: `tab_bar_click` drags from empty gaps and handles double-clicks.
pub fn keep_window_still(window: &Window) {
    if let Some(view) = ffi::appkit::view(window) {
        ffi::appkit::keep_window_still(&view);
    }
}

/// Tab bar double-click action: honors System Settings (Desktop & Dock, "Double-click a window's
/// title bar to") — minimize, do nothing, or otherwise zoom via `toggle_zoom`.
pub fn titlebar_double_click(window: &Window) {
    use objc2_foundation::{NSString, NSUserDefaults};

    let key = NSString::from_str("AppleActionOnDoubleClick");
    let action = NSUserDefaults::standardUserDefaults().stringForKey(&key).map(|s| s.to_string());
    match action.as_deref() {
        Some("Minimize") => window.set_minimized(true),
        Some("None") => {},
        _ => toggle_zoom(window),
    }
}

/// Current pointer position inside the window, in physical pixels with origin at top-left (like
/// `CursorMoved`). macOS stops sending mouse-moved events while dragging a file from another app,
/// so we query the position on drop.
pub fn mouse_in_window(window: &Window) -> Option<(f32, f32)> {
    let view = ffi::appkit::view(window)?;
    let in_window = view.window()?.mouseLocationOutsideOfEventStream();
    // Winit's view is flipped (`isFlipped`), so after conversion y already grows downward.
    let p = view.convertPoint_fromView(in_window, None);
    let scale = window.scale_factor();
    Some(((p.x * scale) as f32, (p.y * scale) as f32))
}

/// Tests: window server window number (used by `ffi::shot` captures).
#[cfg(feature = "bench")]
pub fn window_number(window: &Window) -> Option<isize> {
    Some(ffi::appkit::view(window)?.window()?.windowNumber())
}

/// Tests: window `number` as composited by the system (RGB).
#[cfg(feature = "bench")]
pub fn shot(number: isize) -> Result<(usize, usize, Vec<u8>), &'static str> {
    ffi::shot::window(number)
}

/// Writes to `path` (PPM) the window as composited by the system, including its Core Animation
/// layers: what is actually on screen. A process can capture its own windows without screen
/// recording permission.
#[cfg(feature = "bench")]
pub fn window_shot(window: &Window, path: &str) {
    let Some(number) = window_number(window) else { return };
    match ffi::shot::window(number) {
        Ok((w, h, rgb)) => {
            let mut out = format!("P6\n{w} {h}\n255\n").into_bytes();
            out.extend_from_slice(&rgb);
            let _ = std::fs::write(path, out);
            elog!("shot: {w}x{h}");
        },
        Err(e) => elog!("shot: {e}"),
    }
}

/// Tests: sends a key (`t`, `c`, `l`, `escape`…, with `+`-separated `cmd`, `shift`, `alt`, or
/// `ctrl` modifiers) as an `NSEvent` to the window, taking the same path as real input while
/// staying in-process.
#[cfg(feature = "bench")]
pub fn send_key(window: &Window, key: &str, mods: &str) {
    use objc2_app_kit::{NSEvent, NSEventModifierFlags, NSEventType};
    use objc2_foundation::{NSPoint, NSString};
    let (code, chars): (u16, &str) = match key {
        "z" => (6, "z"),
        "s" => (1, "s"),
        "y" => (16, "y"),
        "tab" => (48, "\t"),
        "enter" => (36, "\r"),
        "up" => (126, "\u{f700}"),
        "down" => (125, "\u{f701}"),
        "space" => (49, " "),
        "t" => (17, "t"),
        "c" => (8, "c"),
        "l" => (37, "l"),
        "r" => (15, "r"),
        "w" => (13, "w"),
        "escape" => (53, "\u{1b}"),
        _ => return,
    };
    let mut flags = 0usize;
    for m in mods.split('+') {
        flags |= match m {
            "cmd" => 1 << 20,
            "shift" => 1 << 17,
            "alt" => 1 << 19,
            "ctrl" => 1 << 18,
            _ => 0,
        };
    }
    let Some(window) = ffi::appkit::view(window).and_then(|v| v.window()) else { return };
    let s = NSString::from_str(chars);
    let ev = NSEvent::keyEventWithType_location_modifierFlags_timestamp_windowNumber_context_characters_charactersIgnoringModifiers_isARepeat_keyCode(
        NSEventType::KeyDown,
        NSPoint::new(0.0, 0.0),
        NSEventModifierFlags(flags),
        0.0,
        window.windowNumber(),
        None,
        &s,
        &s,
        false,
        code,
    );
    if let Some(ev) = ev {
        window.sendEvent(&ev);
    }
}

/// Tests: sends a click (mouse down and up) as `NSEvent` at (`x`, `y`) from the window's top-left;
/// unlike `click`, it is delivered to whatever view sits there (such as a web page).
#[cfg(feature = "bench")]
pub fn send_click(window: &Window, x: f64, y: f64) {
    use objc2_app_kit::{NSEvent, NSEventModifierFlags, NSEventType};
    use objc2_foundation::NSPoint;
    let Some(view) = ffi::appkit::view(window) else { return };
    let Some(window) = view.window() else { return };
    let at = NSPoint::new(x, view.frame().size.height - y);
    for (kind, pressure) in [(NSEventType::LeftMouseDown, 1.0), (NSEventType::LeftMouseUp, 0.0)] {
        let ev = NSEvent::mouseEventWithType_location_modifierFlags_timestamp_windowNumber_context_eventNumber_clickCount_pressure(
            kind,
            at,
            NSEventModifierFlags(0),
            objc2_foundation::NSProcessInfo::processInfo().systemUptime(),
            window.windowNumber(),
            None,
            0,
            1,
            pressure,
        );
        // Dispatch directly to the view: `sendEvent` swallows the first click on an inactive window.
        let (Some(ev), Some(hit)) = (ev, view.hitTest(at)) else { return };
        match kind {
            NSEventType::LeftMouseDown => hit.mouseDown(&ev),
            _ => hit.mouseUp(&ev),
        }
    }
}

/// Tests: whether the window is visible (neither occluded nor minimized).
#[cfg(feature = "bench")]
pub fn window_visible(window: &Window) -> Option<bool> {
    let w = ffi::appkit::view(window)?.window()?;
    Some(w.occlusionState().contains(objc2_app_kit::NSWindowOcclusionState::Visible))
}
