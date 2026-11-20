//! Avisos del Centro de notificaciones de macOS: un agente te necesita o ha terminado mientras
//! usas otra app. Pulsar el aviso trae Midterm al frente con el panel de ese agente.
//!
//! UserNotifications con `objc2-user-notifications` (el delegado, en `ffi::notify`). Solo funciona dentro
//! de Midterm.app: el sistema pide un identificador de bundle (con `cargo run` no hay, y
//! `UNUserNotificationCenter` lanzaría una excepción), así que sin él no se hace nada.

use std::sync::OnceLock;

/// Lo que se hace al pulsar un aviso: recibe el panel.
type OnClick = Box<dyn Fn(usize) + Send + Sync>;

static ON_CLICK: OnceLock<OnClick> = OnceLock::new();
static AVAILABLE: OnceLock<bool> = OnceLock::new();

/// Prepara los avisos (desde el hilo principal, con la app ya creada). Devuelve si hay.
pub fn init(on_click: impl Fn(usize) + Send + Sync + 'static) -> bool {
    *AVAILABLE.get_or_init(|| {
        let _ = ON_CLICK.set(Box::new(on_click));
        mac::init()
    })
}

pub fn available() -> bool {
    AVAILABLE.get().copied().unwrap_or(false)
}

/// Pide permiso para mostrar avisos (el sistema solo pregunta la primera vez).
pub fn request_permission() {
    static ASKED: OnceLock<()> = OnceLock::new();
    if available() && ASKED.set(()).is_ok() {
        mac::request_permission();
    }
}

/// Muestra un aviso del panel `pane`. Los de un mismo panel se agrupan.
pub fn send(pane: usize, title: &str, body: &str) {
    if available() {
        mac::send(pane, title, body);
    }
}

/// Quita del Centro de notificaciones los avisos del panel (ya lo estás viendo).
pub fn clear(pane: usize) {
    if available() {
        mac::clear(pane);
    }
}

/// Identificador de cada aviso: `midterm.<panel>.<número>`.
fn identifier(pane: usize, seq: u64) -> String {
    format!("midterm.{pane}.{seq}")
}

fn pane_of(identifier: &str) -> Option<usize> {
    identifier.strip_prefix("midterm.")?.split('.').next()?.parse().ok()
}

mod mac {
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::Mutex;

    use block2::RcBlock;
    use objc2::rc::{autoreleasepool, Retained};
    use objc2::runtime::Bool;
    use objc2_foundation::{NSArray, NSBundle, NSError, NSString};
    use objc2_user_notifications::{
        UNAuthorizationOptions, UNMutableNotificationContent, UNNotificationRequest, UNNotificationSound,
        UNUserNotificationCenter,
    };

    /// Avisos mostrados de cada panel, para poder quitarlos.
    static SHOWN: Mutex<Vec<(usize, String)>> = Mutex::new(Vec::new());
    static SEQ: AtomicU64 = AtomicU64::new(1);

    fn center() -> objc2::rc::Retained<UNUserNotificationCenter> {
        UNUserNotificationCenter::currentNotificationCenter()
    }

    pub(super) fn init() -> bool {
        autoreleasepool(|_| {
            if NSBundle::mainBundle().bundleIdentifier().is_none() {
                return false;
            }
            ffi::notify::set_delegate(&center(), |id| {
                if let (Some(pane), Some(cb)) = (super::pane_of(id), super::ON_CLICK.get()) {
                    cb(pane);
                }
            });
            true
        })
    }

    pub(super) fn request_permission() {
        autoreleasepool(|_| {
            // La respuesta no hace falta.
            let done = RcBlock::new(|_granted: Bool, _error: *mut NSError| {});
            let options = UNAuthorizationOptions::Sound | UNAuthorizationOptions::Alert;
            center().requestAuthorizationWithOptions_completionHandler(options, &done);
        });
    }

    pub(super) fn send(pane: usize, title: &str, body: &str) {
        let id = super::identifier(pane, SEQ.fetch_add(1, Ordering::Relaxed));
        autoreleasepool(|_| {
            let content = UNMutableNotificationContent::new();
            content.setTitle(&NSString::from_str(title));
            content.setBody(&NSString::from_str(body));
            content.setThreadIdentifier(&NSString::from_str(&format!("midterm.{pane}")));
            content.setSound(Some(&UNNotificationSound::defaultSound()));
            let request = UNNotificationRequest::requestWithIdentifier_content_trigger(&NSString::from_str(&id), &content, None);
            center().addNotificationRequest_withCompletionHandler(&request, None);
        });
        let mut shown = SHOWN.lock().unwrap_or_else(|e| e.into_inner());
        shown.push((pane, id));
        // Solo importan los recientes: el Centro de notificaciones ya agrupa y caduca los viejos.
        let excess = shown.len().saturating_sub(64);
        shown.drain(..excess);
    }

    pub(super) fn clear(pane: usize) {
        let ids: Vec<String> = {
            let mut shown = SHOWN.lock().unwrap_or_else(|e| e.into_inner());
            let ids = shown.iter().filter(|(p, _)| *p == pane).map(|(_, id)| id.clone()).collect();
            shown.retain(|(p, _)| *p != pane);
            ids
        };
        if ids.is_empty() {
            return;
        }
        autoreleasepool(|_| {
            let ids: Vec<Retained<NSString>> = ids.iter().map(|s| NSString::from_str(s)).collect();
            center().removeDeliveredNotificationsWithIdentifiers(&NSArray::from_retained_slice(&ids));
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identifiers_carry_the_pane() {
        assert_eq!(pane_of(&identifier(42, 7)), Some(42));
        assert_eq!(pane_of("other.1.2"), None);
        assert_eq!(pane_of("midterm.x.2"), None);
    }

    #[test]
    fn nothing_happens_without_a_bundle() {
        // `cargo test` no corre dentro de un .app: no hay avisos y no pasa nada al pedirlos.
        assert!(!init(|_| {}));
        send(1, "a", "b");
        clear(1);
    }
}
