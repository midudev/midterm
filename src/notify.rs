//! System notifications: an agent needs you or finished while you are using another app. Clicking
//! the notification brings Midterm to the front with that agent's pane. Each platform sends them
//! its own way (`macos.rs`, `linux.rs`, `windows.rs`) behind the same API.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
use linux as sys;

#[cfg(windows)]
mod windows;
#[cfg(windows)]
use windows as sys;

#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "macos")]
use macos as sys;

/// Called when a notification is clicked; receives the pane id.
type OnClick = Box<dyn Fn(usize) + Send + Sync>;

static ON_CLICK: OnceLock<OnClick> = OnceLock::new();
static AVAILABLE: OnceLock<bool> = OnceLock::new();
static SOUND: AtomicBool = AtomicBool::new(true);

pub fn set_sound(enabled: bool) {
    SOUND.store(enabled, Ordering::Relaxed);
}

#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub(crate) fn sound_enabled() -> bool {
    SOUND.load(Ordering::Relaxed)
}

/// Maximum notifications allowed per pane within each `WINDOW`. Agent status (`OSC 7501`) is text
/// any program can write: a single file must not flood Notification Center. Leaving room for a
/// small burst ensures a permission prompt right after a finished turn is not dropped.
const BURST: usize = 4;
const WINDOW: Duration = Duration::from_secs(12);
/// Timestamps of recently sent notifications, paired with their pane.
static SENT: Mutex<Vec<(usize, Instant)>> = Mutex::new(Vec::new());

/// Sets up notifications (on the main thread, after app creation). Returns whether they are
/// available.
pub fn init(on_click: impl Fn(usize) + Send + Sync + 'static) -> bool {
    *AVAILABLE.get_or_init(|| {
        let _ = ON_CLICK.set(Box::new(on_click));
        sys::init()
    })
}

pub fn available() -> bool {
    AVAILABLE.get().copied().unwrap_or(false)
}

/// Requests permission to show notifications (the OS only prompts the first time).
pub fn request_permission() {
    static ASKED: OnceLock<()> = OnceLock::new();
    if available() && ASKED.set(()).is_ok() {
        sys::request_permission();
    }
}

/// Shows a notification for `pane`. Notifications from the same pane are grouped.
pub fn send(pane: usize, title: &str, body: &str) {
    if available() && allow(&mut SENT.lock().unwrap_or_else(|e| e.into_inner()), pane, Instant::now()) {
        sys::send(pane, title, body);
    }
}

/// Whether another mobile push notification is allowed for `pane`. Tracked separately so desktop
/// alerts do not consume its budget.
pub fn allow_push(pane: usize) -> bool {
    static PUSHED: Mutex<Vec<(usize, Instant)>> = Mutex::new(Vec::new());
    allow(&mut PUSHED.lock().unwrap_or_else(|e| e.into_inner()), pane, Instant::now())
}

/// Whether another notification is allowed for `pane`. If allowed, records it.
fn allow(sent: &mut Vec<(usize, Instant)>, pane: usize, now: Instant) -> bool {
    sent.retain(|(_, at)| now.saturating_duration_since(*at) < WINDOW);
    if sent.iter().filter(|(p, _)| *p == pane).count() >= BURST {
        return false;
    }
    sent.push((pane, now));
    true
}

/// Dismisses notifications for `pane` from Notification Center (you are already viewing it).
pub fn clear(pane: usize) {
    if available() {
        sys::clear(pane);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_pane_cannot_flood_the_notifications() {
        let (mut sent, start) = (Vec::new(), Instant::now());
        let at = |ms: u64| start + Duration::from_millis(ms);
        // A finished turn followed immediately by a permission prompt: both go through.
        assert!(allow(&mut sent, 1, at(0)) && allow(&mut sent, 1, at(200)));
        // A one-minute burst without starving another pane.
        let shown = (1..6000).filter(|i| allow(&mut sent, 1, at(200 + i * 10))).count();
        assert!((16..=22).contains(&shown), "{shown}");
        assert!(allow(&mut sent, 2, at(60_200)));
        assert!(sent.len() <= BURST + 1);
        // Once the burst passes, notifications resume.
        assert!(allow(&mut sent, 1, at(80_000)));
    }
}
