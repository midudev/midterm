//! macOS: Notification Center via UserNotifications (`objc2-user-notifications`; delegate in
//! `ffi::notify`). Only works inside Midterm.app: the system requires a bundle identifier (`cargo
//! run` has none, and `UNUserNotificationCenter` would throw an exception), so without one this is
//! a no-op.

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

/// Notifications shown per pane, so they can be dismissed.
static SHOWN: Mutex<Vec<(usize, String)>> = Mutex::new(Vec::new());
static SEQ: AtomicU64 = AtomicU64::new(1);

fn center() -> objc2::rc::Retained<UNUserNotificationCenter> {
    UNUserNotificationCenter::currentNotificationCenter()
}

pub fn init() -> bool {
    autoreleasepool(|_| {
        if NSBundle::mainBundle().bundleIdentifier().is_none() {
            return false;
        }
        ffi::notify::set_delegate(&center(), |id| {
            if let (Some(pane), Some(cb)) = (pane_of(id), super::ON_CLICK.get()) {
                cb(pane);
            }
        });
        true
    })
}

pub fn request_permission() {
    autoreleasepool(|_| {
        // The response is not needed.
        let done = RcBlock::new(|_granted: Bool, _error: *mut NSError| {});
        let options = UNAuthorizationOptions::Sound | UNAuthorizationOptions::Alert;
        center().requestAuthorizationWithOptions_completionHandler(options, &done);
    });
}

pub fn send(pane: usize, title: &str, body: &str) {
    let id = identifier(pane, SEQ.fetch_add(1, Ordering::Relaxed));
    autoreleasepool(|_| {
        let content = UNMutableNotificationContent::new();
        content.setTitle(&NSString::from_str(title));
        content.setBody(&NSString::from_str(body));
        content.setThreadIdentifier(&NSString::from_str(&format!("midterm.{pane}")));
        if super::sound_enabled() {
            content.setSound(Some(&UNNotificationSound::defaultSound()));
        }
        let request =
            UNNotificationRequest::requestWithIdentifier_content_trigger(&NSString::from_str(&id), &content, None);
        center().addNotificationRequest_withCompletionHandler(&request, None);
    });
    let mut shown = SHOWN.lock().unwrap_or_else(|e| e.into_inner());
    shown.push((pane, id));
    // Only recent ones matter: Notification Center already groups and expires older ones.
    let excess = shown.len().saturating_sub(64);
    shown.drain(..excess);
}

pub fn clear(pane: usize) {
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

/// Identifier for each notification: `midterm.<pane>.<seq>`.
fn identifier(pane: usize, seq: u64) -> String {
    format!("midterm.{pane}.{seq}")
}

fn pane_of(identifier: &str) -> Option<usize> {
    identifier.strip_prefix("midterm.")?.split('.').next()?.parse().ok()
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
        // `cargo test` does not run inside a .app: notifications are unavailable and calls are no-ops.
        assert!(!super::super::init(|_| {}));
        super::super::send(1, "a", "b");
        super::super::clear(1);
    }
}
