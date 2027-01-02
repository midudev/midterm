//! Native macOS menu bar (`NSMenu`) and "About" panel.

use std::ffi::CString;
use std::sync::OnceLock;

use objc2::rc::Retained;
use objc2::runtime::{AnyObject, NSObject, NSObjectProtocol, Sel};
use objc2::{define_class, msg_send, sel, AllocAnyThread, MainThreadMarker, MainThreadOnly};
use objc2_app_kit::{
    NSAboutPanelOptionApplicationName, NSAboutPanelOptionApplicationVersion, NSAboutPanelOptionCredits,
    NSAboutPanelOptionVersion, NSApplication, NSColor, NSEventModifierFlags, NSFont, NSFontAttributeName,
    NSForegroundColorAttributeName, NSLinkAttributeName, NSMenu, NSMenuItem, NSMutableParagraphStyle,
    NSParagraphStyleAttributeName, NSTextAlignment,
};
use objc2_foundation::{NSAttributedString, NSDictionary, NSMutableAttributedString, NSRange, NSString, NSURL};

type OnAction = Box<dyn Fn(isize) + Send + Sync>;

static ON_ACTION: OnceLock<OnAction> = OnceLock::new();
static TARGET: OnceLock<usize> = OnceLock::new();

/// Shortcut modifiers for a menu item.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Modifiers {
    pub cmd: bool,
    pub shift: bool,
    pub alt: bool,
    pub ctrl: bool,
}

impl Modifiers {
    fn to_flags(self) -> NSEventModifierFlags {
        let mut f = NSEventModifierFlags::empty();
        if self.cmd {
            f |= NSEventModifierFlags::Command;
        }
        if self.shift {
            f |= NSEventModifierFlags::Shift;
        }
        if self.alt {
            f |= NSEventModifierFlags::Option;
        }
        if self.ctrl {
            f |= NSEventModifierFlags::Control;
        }
        f
    }
}

/// What a menu item triggers when clicked or invoked via its shortcut.
#[derive(Clone, Debug)]
pub enum Target {
    /// Custom midterm action: dispatched to `on_action` with its ID.
    Action(isize),
    /// Standard AppKit selector sent to the First Responder (e.g. `hide:`, `performMiniaturize:`).
    Standard(&'static str),
    /// Tries the standard selector on the First Responder first (WKWebView, NSOpenPanel…);
    /// if nothing in the responder chain handles it (WinitView is focused), fires `Action(fallback_id)`.
    ResponderOr { kind: ResponderKind, fallback_id: isize },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ResponderKind {
    Undo,
    Redo,
    Cut,
    Copy,
    Paste,
    SelectAll,
}

/// An entry inside a menu.
#[derive(Clone, Debug)]
pub enum Entry {
    Item { title: String, key: String, mods: Modifiers, target: Target },
    Separator,
    Submenu(MenuSpec),
}

/// Special role recognized by AppKit to inject system items (Services, open windows list,
/// Help search bar).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    Normal,
    Services,
    Window,
    Help,
}

#[derive(Clone, Debug)]
pub struct MenuSpec {
    pub title: String,
    pub role: Role,
    pub items: Vec<Entry>,
}

/// Data for the native "About" panel.
pub struct AboutInfo<'a> {
    pub name: &'a str,
    pub version: &'a str,
    pub build: &'a str,
    pub tagline: &'a str,
    pub links: &'a [(&'a str, &'a str)],
    pub copyright: &'a str,
}

fn dispatch_or_fallback(mtm: MainThreadMarker, sel: Sel, sender: &NSMenuItem) {
    let app = NSApplication::sharedApplication(mtm);
    // NSWindow accepts `undo:` and `redo:` even with no native edits. When keyboard focus is in
    // the winit view, Midterm owns undo history. WebKit and native text fields are separate views
    // and must continue receiving the action through the responder chain.
    let midterm_history = (sel == sel!(undo:) || sel == sel!(redo:))
        && app.keyWindow().is_some_and(|window| {
            let (Some(view), Some(first)) = (window.contentView(), window.firstResponder()) else { return false };
            std::ptr::eq(Retained::as_ptr(&view).cast(), Retained::as_ptr(&first))
        });
    // SAFETY: sends a standard editing selector (`copy:`, `paste:`, etc.) to the First Responder
    // (`to: nil`) with the menu item as sender. Our `MenuTarget` is not in the responder chain, so
    // it can never re-enter here.
    let handled = !midterm_history && unsafe { app.sendAction_to_from(sel, None, Some(sender)) };
    if !handled {
        if let Some(f) = ON_ACTION.get() {
            f(sender.tag());
        }
    }
}

define_class!(
    // SAFETY: `NSObject` imposes no subclassing requirements, and this class does not implement `Drop`.
    #[unsafe(super(NSObject))]
    #[name = "MidtermMenuTarget"]
    struct MenuTarget;

    // SAFETY: satisfied by every `NSObject` subclass.
    unsafe impl NSObjectProtocol for MenuTarget {}

    impl MenuTarget {
        #[unsafe(method(onCustomAction:))]
        fn on_custom_action(&self, sender: &NSMenuItem) {
            if let Some(f) = ON_ACTION.get() {
                f(sender.tag());
            }
        }

        #[unsafe(method(onUndo:))]
        fn on_undo(&self, sender: &NSMenuItem) {
            if let Some(mtm) = MainThreadMarker::new() {
                dispatch_or_fallback(mtm, sel!(undo:), sender);
            }
        }

        #[unsafe(method(onRedo:))]
        fn on_redo(&self, sender: &NSMenuItem) {
            if let Some(mtm) = MainThreadMarker::new() {
                dispatch_or_fallback(mtm, sel!(redo:), sender);
            }
        }

        #[unsafe(method(onCut:))]
        fn on_cut(&self, sender: &NSMenuItem) {
            if let Some(mtm) = MainThreadMarker::new() {
                dispatch_or_fallback(mtm, sel!(cut:), sender);
            }
        }

        #[unsafe(method(onCopy:))]
        fn on_copy(&self, sender: &NSMenuItem) {
            if let Some(mtm) = MainThreadMarker::new() {
                dispatch_or_fallback(mtm, sel!(copy:), sender);
            }
        }

        #[unsafe(method(onPaste:))]
        fn on_paste(&self, sender: &NSMenuItem) {
            if let Some(mtm) = MainThreadMarker::new() {
                dispatch_or_fallback(mtm, sel!(paste:), sender);
            }
        }

        #[unsafe(method(onSelectAll:))]
        fn on_select_all(&self, sender: &NSMenuItem) {
            if let Some(mtm) = MainThreadMarker::new() {
                dispatch_or_fallback(mtm, sel!(selectAll:), sender);
            }
        }
    }
);

fn target_object() -> &'static MenuTarget {
    let ptr = *TARGET.get_or_init(|| {
        // SAFETY: `init` on a fieldless `NSObject` subclass. Kept alive for the lifetime of the
        // process because `NSMenuItem` holds its `target` weakly.
        let obj: Retained<MenuTarget> = unsafe { msg_send![MenuTarget::alloc(), init] };
        Retained::into_raw(obj) as usize
    });
    // SAFETY: pointer comes from `Retained::into_raw` and is never freed.
    unsafe { &*(ptr as *const MenuTarget) }
}

/// Registers the callback (first call only) and installs the menu bar on `NSApplication`.
/// Can be called again later (e.g. after switching language) to rebuild it.
pub fn install(menus: &[MenuSpec], on_action: Option<Box<dyn Fn(isize) + Send + Sync>>) {
    let Some(mtm) = MainThreadMarker::new() else { return };
    if let Some(cb) = on_action {
        let _ = ON_ACTION.set(cb);
    }
    let app = NSApplication::sharedApplication(mtm);
    let target = target_object();
    let main_menu = NSMenu::new(mtm);

    let mut services_menu: Option<Retained<NSMenu>> = None;
    let mut window_menu: Option<Retained<NSMenu>> = None;
    let mut help_menu: Option<Retained<NSMenu>> = None;

    for spec in menus {
        let top_item = NSMenuItem::new(mtm);
        let submenu = build_menu(mtm, spec, target, &mut services_menu, &mut window_menu, &mut help_menu);
        top_item.setSubmenu(Some(&submenu));
        main_menu.addItem(&top_item);
    }

    app.setMainMenu(Some(&main_menu));
    if let Some(m) = services_menu {
        app.setServicesMenu(Some(&m));
    }
    if let Some(m) = window_menu {
        app.setWindowsMenu(Some(&m));
    }
    if let Some(m) = help_menu {
        app.setHelpMenu(Some(&m));
    }
}

fn build_menu(
    mtm: MainThreadMarker,
    spec: &MenuSpec,
    target: &MenuTarget,
    services_menu: &mut Option<Retained<NSMenu>>,
    window_menu: &mut Option<Retained<NSMenu>>,
    help_menu: &mut Option<Retained<NSMenu>>,
) -> Retained<NSMenu> {
    let title = NSString::from_str(&spec.title);
    let menu = NSMenu::initWithTitle(NSMenu::alloc(mtm), &title);

    for entry in &spec.items {
        match entry {
            Entry::Separator => {
                menu.addItem(&NSMenuItem::separatorItem(mtm));
            },
            Entry::Submenu(sub) => {
                let sub_title = NSString::from_str(&sub.title);
                let empty = NSString::from_str("");
                // SAFETY: `initWithTitle:action:keyEquivalent:` is the designated initializer.
                let item = unsafe {
                    NSMenuItem::initWithTitle_action_keyEquivalent(NSMenuItem::alloc(mtm), &sub_title, None, &empty)
                };
                let sub_menu = build_menu(mtm, sub, target, services_menu, window_menu, help_menu);
                item.setSubmenu(Some(&sub_menu));
                menu.addItem(&item);
            },
            Entry::Item { title, key, mods, target: tgt } => {
                let ns_title = NSString::from_str(title);
                let ns_key = NSString::from_str(key);
                let (sel, use_target, tag) = match tgt {
                    Target::Action(id) => (Some(sel!(onCustomAction:)), true, *id),
                    Target::Standard(name) => {
                        let s = CString::new(*name).ok().map(|c| Sel::register(&c));
                        (s, false, 0)
                    },
                    Target::ResponderOr { kind, fallback_id } => {
                        let s = match kind {
                            ResponderKind::Undo => sel!(onUndo:),
                            ResponderKind::Redo => sel!(onRedo:),
                            ResponderKind::Cut => sel!(onCut:),
                            ResponderKind::Copy => sel!(onCopy:),
                            ResponderKind::Paste => sel!(onPaste:),
                            ResponderKind::SelectAll => sel!(onSelectAll:),
                        };
                        (Some(s), true, *fallback_id)
                    },
                };
                // SAFETY: designated initializer of `NSMenuItem` on the main thread.
                let item = unsafe {
                    NSMenuItem::initWithTitle_action_keyEquivalent(NSMenuItem::alloc(mtm), &ns_title, sel, &ns_key)
                };
                if !key.is_empty() {
                    item.setKeyEquivalentModifierMask(mods.to_flags());
                }
                if use_target {
                    // SAFETY: `MenuTarget` lives for the entire process and responds to the selector.
                    unsafe { item.setTarget(Some(target)) };
                    item.setTag(tag);
                }
                menu.addItem(&item);
            },
        }
    }

    match spec.role {
        Role::Normal => {},
        Role::Services => *services_menu = Some(menu.clone()),
        Role::Window => *window_menu = Some(menu.clone()),
        Role::Help => *help_menu = Some(menu.clone()),
    }
    menu
}

/// Opens the native "About" panel with description, clickable links, and copyright.
pub fn show_about(info: &AboutInfo<'_>) {
    let Some(mtm) = MainThreadMarker::new() else { return };
    let app = NSApplication::sharedApplication(mtm);

    let name = NSString::from_str(info.name);
    let version = NSString::from_str(info.version);
    let build = NSString::from_str(info.build);
    let copyright_key = NSString::from_str("Copyright");
    let copyright = NSString::from_str(info.copyright);
    let credits = build_credits(info.tagline, info.links);

    // SAFETY: all keys are standard AppKit `NSAboutPanelOptionKey` values (including `"Copyright"`,
    // documented on `orderFrontStandardAboutPanelWithOptions:`) and values match Apple's documented
    // types (`NSString` and `NSAttributedString`).
    let options = unsafe {
        let keys: [&NSString; 5] = [
            NSAboutPanelOptionApplicationName,
            NSAboutPanelOptionApplicationVersion,
            NSAboutPanelOptionVersion,
            NSAboutPanelOptionCredits,
            &copyright_key,
        ];
        let vals: [&AnyObject; 5] =
            [name.as_ref(), version.as_ref(), build.as_ref(), credits.as_ref(), copyright.as_ref()];
        NSDictionary::from_slices(&keys, &vals)
    };

    // SAFETY: `orderFrontStandardAboutPanelWithOptions:` expects a dictionary keyed by
    // `NSAboutPanelOptionKey` and is called on the main thread.
    unsafe {
        app.orderFrontStandardAboutPanelWithOptions(&options);
    }
}

fn build_credits(tagline: &str, links: &[(&str, &str)]) -> Retained<NSAttributedString> {
    let credits = NSMutableAttributedString::new();

    let style = NSMutableParagraphStyle::new();
    style.setAlignment(NSTextAlignment::Center);
    style.setLineSpacing(3.0);

    let font = NSFont::systemFontOfSize(11.0);
    let muted = NSColor::secondaryLabelColor();

    let append = |buf: &NSMutableAttributedString, text: &str, url: Option<&str>| {
        let ns_text = NSString::from_str(text);
        let part = NSMutableAttributedString::initWithString(NSMutableAttributedString::alloc(), &ns_text);
        let range = NSRange::new(0, ns_text.length());
        // SAFETY: attributes are standard AppKit constants paired with their documented value types.
        unsafe {
            part.addAttribute_value_range(NSFontAttributeName, font.as_ref(), range);
            part.addAttribute_value_range(NSParagraphStyleAttributeName, style.as_ref(), range);
            if let Some(u) = url {
                let ns_u = NSString::from_str(u);
                if let Some(ns_url) = NSURL::URLWithString(&ns_u) {
                    part.addAttribute_value_range(NSLinkAttributeName, ns_url.as_ref(), range);
                }
            } else {
                part.addAttribute_value_range(NSForegroundColorAttributeName, muted.as_ref(), range);
            }
        }
        buf.appendAttributedString(&part);
    };

    if !tagline.is_empty() {
        append(&credits, tagline, None);
    }
    if !links.is_empty() {
        if !tagline.is_empty() {
            append(&credits, "\n\n", None);
        }
        for (i, (label, url)) in links.iter().enumerate() {
            if i > 0 {
                append(&credits, "  ·  ", None);
            }
            append(&credits, label, Some(url));
        }
    }

    credits.into_super()
}

#[cfg(test)]
mod tests {
    use objc2::{sel, ClassType};

    #[test]
    fn menu_target_class_exposes_all_actions() {
        let cls = super::MenuTarget::class();
        assert_eq!(cls.name().to_str(), Ok("MidtermMenuTarget"));
        for s in [
            sel!(onCustomAction:),
            sel!(onUndo:),
            sel!(onRedo:),
            sel!(onCut:),
            sel!(onCopy:),
            sel!(onPaste:),
            sel!(onSelectAll:),
        ] {
            assert!(cls.instance_method(s).is_some(), "missing selector {s:?}");
        }
    }
}
