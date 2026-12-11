//! Barra de menús nativa de macOS (`NSMenu`) y panel «Acerca de».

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
use objc2_foundation::{
    NSAttributedString, NSDictionary, NSMutableAttributedString, NSRange, NSString, NSURL,
};

type OnAction = Box<dyn Fn(isize) + Send + Sync>;

static ON_ACTION: OnceLock<OnAction> = OnceLock::new();
static TARGET: OnceLock<usize> = OnceLock::new();

/// Modificadores del atajo de un elemento del menú.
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

/// Qué dispara un elemento del menú al pulsarlo o activar su atajo.
#[derive(Clone, Debug)]
pub enum Target {
    /// Acción propia de midterm: llega a la función `on_action` con su identificador.
    Action(isize),
    /// Selector estándar de AppKit enviado al First Responder (p. ej. `hide:`, `performMiniaturize:`).
    Standard(&'static str),
    /// Intenta primero el selector estándar en el First Responder (WKWebView, NSOpenPanel…);
    /// si nadie en la cadena responde (WinitView está enfocado), dispara `Action(fallback_id)`.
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

/// Una entrada dentro de un menú.
#[derive(Clone, Debug)]
pub enum Entry {
    Item { title: String, key: String, mods: Modifiers, target: Target },
    Separator,
    Submenu(MenuSpec),
}

/// Papel especial que AppKit reconoce para añadir entradas del sistema (Servicios, lista de
/// ventanas abiertas, buscador de Ayuda).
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

/// Datos para el panel nativo «Acerca de».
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
    // NSWindow acepta undo: y redo: incluso sin cambios nativos. Si el teclado está en la
    // vista de winit, el historial lo lleva Midterm. WebKit y los campos nativos son otras
    // vistas y deben seguir recibiendo la acción por la cadena de respuesta.
    let midterm_history = (sel == sel!(undo:) || sel == sel!(redo:))
        && app.keyWindow().is_some_and(|window| {
            let (Some(view), Some(first)) = (window.contentView(), window.firstResponder()) else { return false };
            std::ptr::eq(Retained::as_ptr(&view).cast(), Retained::as_ptr(&first))
        });
    // SAFETY: enviamos un selector estándar de edición (copy:, paste:, etc.) al First Responder
    // (`to: nil`) con el elemento del menú como remitente. Nuestro `MenuTarget` no está en la
    // cadena de respuesta, así que nunca puede reentrar aquí.
    let handled = !midterm_history && unsafe { app.sendAction_to_from(sel, None, Some(sender)) };
    if !handled {
        if let Some(f) = ON_ACTION.get() {
            f(sender.tag());
        }
    }
}

define_class!(
    // SAFETY: NSObject no pide nada a sus subclases, y esta no implementa `Drop`.
    #[unsafe(super(NSObject))]
    #[name = "MidtermMenuTarget"]
    struct MenuTarget;

    // SAFETY: lo cumple cualquier subclase de NSObject.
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
        // SAFETY: `init` de una subclase de NSObject sin campos. Se retiene para toda la vida del
        // proceso porque los `NSMenuItem` guardan su `target` como referencia débil.
        let obj: Retained<MenuTarget> = unsafe { msg_send![MenuTarget::alloc(), init] };
        Retained::into_raw(obj) as usize
    });
    // SAFETY: el puntero viene de `Retained::into_raw` y nunca se libera.
    unsafe { &*(ptr as *const MenuTarget) }
}

/// Registra el callback (solo la primera vez) e instala la barra de menús en `NSApplication`.
/// Puede llamarse de nuevo más adelante (por ejemplo, al cambiar de idioma) para reconstruirla.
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
                // SAFETY: `initWithTitle:action:keyEquivalent:` es el inicializador designado.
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
                // SAFETY: inicializador designado de `NSMenuItem` en el hilo principal.
                let item = unsafe {
                    NSMenuItem::initWithTitle_action_keyEquivalent(NSMenuItem::alloc(mtm), &ns_title, sel, &ns_key)
                };
                if !key.is_empty() {
                    item.setKeyEquivalentModifierMask(mods.to_flags());
                }
                if use_target {
                    // SAFETY: `MenuTarget` vive durante todo el proceso y responde al selector.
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

/// Abre el panel nativo «Acerca de» con descripción, enlaces clicables y copyright.
pub fn show_about(info: &AboutInfo<'_>) {
    let Some(mtm) = MainThreadMarker::new() else { return };
    let app = NSApplication::sharedApplication(mtm);

    let name = NSString::from_str(info.name);
    let version = NSString::from_str(info.version);
    let build = NSString::from_str(info.build);
    let copyright_key = NSString::from_str("Copyright");
    let copyright = NSString::from_str(info.copyright);
    let credits = build_credits(info.tagline, info.links);

    // SAFETY: todas las claves son `NSAboutPanelOptionKey` estándar de AppKit (incluida
    // `"Copyright"`, documentada en `orderFrontStandardAboutPanelWithOptions:`) y los valores
    // tienen el tipo que documenta Apple (`NSString` y `NSAttributedString`).
    let options = unsafe {
        let keys: [&NSString; 5] = [
            NSAboutPanelOptionApplicationName,
            NSAboutPanelOptionApplicationVersion,
            NSAboutPanelOptionVersion,
            NSAboutPanelOptionCredits,
            &copyright_key,
        ];
        let vals: [&AnyObject; 5] = [
            name.as_ref(),
            version.as_ref(),
            build.as_ref(),
            credits.as_ref(),
            copyright.as_ref(),
        ];
        NSDictionary::from_slices(&keys, &vals)
    };

    // SAFETY: `orderFrontStandardAboutPanelWithOptions:` espera un diccionario con claves
    // `NSAboutPanelOptionKey` y se llama en el hilo principal.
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
        // SAFETY: los atributos son las constantes estándar de AppKit con sus tipos documentados.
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
