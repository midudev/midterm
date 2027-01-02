//! Linux: `notify-send` (libnotify), understood by GNOME, KDE, and other desktops. With a default
//! action and `--wait`, clicking the notification focuses midterm on that pane. On WSL there is no
//! Linux notification daemon: notifications go to Windows via PowerShell (without click handling).

use std::io::{BufRead, BufReader};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};

#[derive(Clone, Copy, PartialEq, Debug)]
enum Via {
    NotifySend,
    Windows,
}

/// Notifications currently shown per pane (their notification server IDs), so they can be
/// dismissed.
static SHOWN: Mutex<Vec<(usize, u32)>> = Mutex::new(Vec::new());
/// Cap on concurrent subprocesses, in addition to the per-pane rate limit (see `super::send`).
static IN_FLIGHT: AtomicUsize = AtomicUsize::new(0);
const MAX_IN_FLIGHT: usize = 4;

fn via() -> Option<Via> {
    static VIA: OnceLock<Option<Via>> = OnceLock::new();
    *VIA.get_or_init(|| {
        let has = |p: &str| if p.ends_with(".exe") { platform::windows_exe(p).is_some() } else { platform::in_path(p) };
        choose(platform::is_wsl(), has)
    })
}

fn choose(wsl: bool, has: impl Fn(&str) -> bool) -> Option<Via> {
    if wsl && has("powershell.exe") {
        Some(Via::Windows)
    } else if has("notify-send") {
        Some(Via::NotifySend)
    } else {
        None
    }
}

pub fn init() -> bool {
    via().is_some()
}

/// Linux requires no notification permission prompt.
pub fn request_permission() {}

pub fn send(pane: usize, title: &str, body: &str) {
    let Some(via) = via() else { return };
    let acquired = {
        let mut cur = IN_FLIGHT.load(Ordering::Acquire);
        loop {
            if cur >= MAX_IN_FLIGHT {
                break false;
            }
            match IN_FLIGHT.compare_exchange_weak(cur, cur + 1, Ordering::AcqRel, Ordering::Acquire) {
                Ok(_) => break true,
                Err(next) => cur = next,
            }
        }
    };
    if !acquired {
        return;
    }
    clear(pane);
    let (title, body) = (title.to_string(), body.to_string());
    let spawned = std::thread::Builder::new().name("notify".into()).spawn(move || {
        struct Guard;
        impl Drop for Guard {
            fn drop(&mut self) {
                IN_FLIGHT.fetch_sub(1, Ordering::AcqRel);
            }
        }
        let _guard = Guard;
        match via {
            Via::NotifySend => notify_send(pane, &title, &body),
            Via::Windows => windows_toast(&title, &body),
        }
    });
    if spawned.is_err() {
        IN_FLIGHT.fetch_sub(1, Ordering::AcqRel);
    }
}

/// Spawns `notify-send` and waits for the notification to close: if clicked, outputs the action.
fn notify_send(pane: usize, title: &str, body: &str) {
    let body = markup_escape(body);
    let child = Command::new("notify-send")
        .args(["--app-name=Midterm", "--icon=midterm", "--print-id", "--action=default=Midterm", "--wait", "--"])
        .args([title, &body])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn();
    let Ok(mut child) = child else { return };
    let mut id = None;
    if let Some(out) = child.stdout.take() {
        for line in BufReader::new(out).lines().map_while(Result::ok) {
            let line = line.trim();
            if id.is_none() {
                if let Ok(n) = line.parse::<u32>() {
                    id = Some(n);
                    remember(pane, n);
                    continue;
                }
            }
            if line == "default" {
                if let Some(cb) = super::ON_CLICK.get() {
                    cb(pane);
                }
            }
        }
    }
    let ok = child.wait().is_ok_and(|s| s.success());
    if let Some(n) = id {
        forget(n);
    } else if !ok {
        // Older libnotify (without actions or `--wait`): send a plain notification.
        let _ = Command::new("notify-send").args(["--app-name=Midterm", "--icon=midterm", "--", title, &body]).status();
    }
}

fn remember(pane: usize, id: u32) {
    let mut shown = SHOWN.lock().unwrap_or_else(|e| e.into_inner());
    shown.push((pane, id));
    let excess = shown.len().saturating_sub(64);
    shown.drain(..excess);
}

fn forget(id: u32) {
    SHOWN.lock().unwrap_or_else(|e| e.into_inner()).retain(|(_, n)| *n != id);
}

/// Notification bodies support basic HTML markup: escape agent output so it renders verbatim.
fn markup_escape(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

/// Sends a Windows toast notification from WSL. Title and body are passed via environment
/// variables (WSL forwards them to Windows when listed in `WSLENV`), avoiding PowerShell
/// escaping. Uses PowerShell's AppUserModelID, which Windows already recognizes (a custom one
/// would not display).
fn windows_toast(title: &str, body: &str) {
    const SCRIPT: &str = r#"
[Windows.UI.Notifications.ToastNotificationManager, Windows.UI.Notifications, ContentType = WindowsRuntime] | Out-Null
$x = [Windows.UI.Notifications.ToastNotificationManager]::GetTemplateContent([Windows.UI.Notifications.ToastTemplateType]::ToastText02)
$t = $x.GetElementsByTagName('text')
$t.Item(0).AppendChild($x.CreateTextNode($env:MIDTERM_TITLE)) | Out-Null
$t.Item(1).AppendChild($x.CreateTextNode($env:MIDTERM_BODY)) | Out-Null
$app = '{1AC14E77-02E7-4E5D-B744-2EB1AE5198B7}\WindowsPowerShell\v1.0\powershell.exe'
[Windows.UI.Notifications.ToastNotificationManager]::CreateToastNotifier($app).Show([Windows.UI.Notifications.ToastNotification]::new($x))
"#;
    let Some(powershell) = platform::windows_exe("powershell.exe") else { return };
    let _ = Command::new(powershell)
        .args(["-NoProfile", "-NonInteractive", "-Command", SCRIPT])
        .env("WSLENV", wslenv(&std::env::var("WSLENV").unwrap_or_default()))
        .env("MIDTERM_TITLE", title)
        .env("MIDTERM_BODY", body)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
}

/// Builds `WSLENV` including the title and body. Windows Terminal leaves a trailing `:`
/// (`WT_SESSION:WT_PROFILE_ID:`): avoid empty entries.
fn wslenv(current: &str) -> String {
    let ours = ["MIDTERM_TITLE/u", "MIDTERM_BODY/u"];
    current.split(':').filter(|v| !v.is_empty()).chain(ours).collect::<Vec<_>>().join(":")
}

/// Dismisses any visible notifications for `pane` (you are already viewing it). On Windows they
/// remain.
pub fn clear(pane: usize) {
    let ids: Vec<u32> = {
        let mut shown = SHOWN.lock().unwrap_or_else(|e| e.into_inner());
        let ids = shown.iter().filter(|(p, _)| *p == pane).map(|(_, n)| *n).collect();
        shown.retain(|(p, _)| *p != pane);
        ids
    };
    for id in ids {
        let mut cmd = Command::new("gdbus");
        cmd.args([
            "call",
            "--session",
            "--dest=org.freedesktop.Notifications",
            "--object-path=/org/freedesktop/Notifications",
            "--method=org.freedesktop.Notifications.CloseNotification",
        ])
        .arg(id.to_string())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
        platform::spawn_reaped(&mut cmd);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chooses_how_to_notify() {
        let only = |names: &'static [&'static str]| move |p: &str| names.contains(&p);
        assert_eq!(choose(false, only(&["notify-send"])), Some(Via::NotifySend));
        assert_eq!(choose(true, only(&["notify-send", "powershell.exe"])), Some(Via::Windows));
        assert_eq!(choose(true, only(&["notify-send"])), Some(Via::NotifySend));
        assert_eq!(choose(false, only(&[])), None);
    }

    #[test]
    fn passes_title_and_body_to_windows() {
        assert_eq!(wslenv(""), "MIDTERM_TITLE/u:MIDTERM_BODY/u");
        assert_eq!(wslenv("WT_SESSION:WT_PROFILE_ID:"), "WT_SESSION:WT_PROFILE_ID:MIDTERM_TITLE/u:MIDTERM_BODY/u");
    }

    #[test]
    fn escapes_the_body() {
        assert_eq!(markup_escape("a <b> & c"), "a &lt;b&gt; &amp; c");
    }
}
