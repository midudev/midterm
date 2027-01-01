//! Prueba de extremo a extremo con `WKWebView` real en el hilo principal: verifica que un
//! servidor local `http://localhost` / `http://127.0.0.1` que envía `upgrade-insecure-requests`
//! en `Content-Security-Policy` (y opcionalmente en `<meta>`) carga sus scripts sin saltar a
//! `https://`, conserva las cookies `HttpOnly`, recarga bien, y hace **una sola petición** en
//! las cargas siguientes del mismo origen (caché `UIR_ORIGINS`), además de olvidarlo cuando el
//! servidor deja de enviar la directiva.

use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use core_foundation::runloop::{kCFRunLoopDefaultMode, CFRunLoop};

fn pump_until(timeout: Duration, cond: impl Fn() -> bool) -> bool {
    let deadline = Instant::now() + timeout;
    // SAFETY: constante de CoreFoundation. Con harness = false estamos en el hilo principal.
    let mode = unsafe { kCFRunLoopDefaultMode };
    while !cond() {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return false;
        }
        // Volver en cuanto haya un evento de WebKit, sin agotar el intervalo en cada navegación.
        CFRunLoop::run_in_mode(mode, remaining.min(Duration::from_millis(20)), true);
    }
    true
}

pub fn main() {
    let safari_version = std::thread::spawn(|| {
        let info = "/Applications/Safari.app/Contents/Info";
        let out = std::process::Command::new("/usr/bin/defaults")
            .args(["read", info, "CFBundleShortVersionString"])
            .output()
            .expect("defaults");
        String::from_utf8(out.stdout).unwrap().trim().to_string()
    });
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let port = listener.local_addr().unwrap().port();
    let auth_hits = Arc::new(AtomicUsize::new(0));
    let both_hits = Arc::new(AtomicUsize::new(0));
    let plain_hits = Arc::new(AtomicUsize::new(0));
    let (auth_srv, both_srv, plain_srv) = (auth_hits.clone(), both_hits.clone(), plain_hits.clone());

    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let (auth_hits, both_hits, plain_hits) = (auth_srv.clone(), both_srv.clone(), plain_srv.clone());
            std::thread::spawn(move || {
                let mut s = stream;
                let _ = s.set_read_timeout(Some(Duration::from_secs(2)));
                let mut buf = [0u8; 4096];
                let n = s.read(&mut buf).unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]);
                let first = req.lines().next().unwrap_or("");
                if req.contains("User-Agent: midterm") {
                    return;
                }
                let cookie_ok = req.lines().any(|l| {
                    let low = l.to_ascii_lowercase();
                    low.starts_with("cookie:") && low.contains("sid=ok")
                });
                let resp = if first.contains("GET /app.js ") {
                    let body = "window.__loaded = true; document.title = (window.__prefix || '') + 'JS_OK_' + location.pathname;";
                    format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/javascript\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    )
                } else if first.contains("GET /both ") {
                    let hit = both_hits.fetch_add(1, Ordering::SeqCst) + 1;
                    let body = format!(
                        "<!doctype html><html><head><meta http-equiv=\"Content-Security-Policy\" content=\"upgrade-insecure-requests\"><title>NO_JS</title></head><body><script>window.__prefix = 'H{hit}_';</script><script src=\"/app.js\"></script></body></html>"
                    );
                    format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Security-Policy: default-src 'self' 'unsafe-inline'; upgrade-insecure-requests\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    )
                } else if first.contains("GET /auth ") {
                    auth_hits.fetch_add(1, Ordering::SeqCst);
                    let body = format!(
                        "<!doctype html><html><head><title>NO_JS</title></head><body><script>window.__prefix = 'AUTH_{}_';</script><script src=\"/app.js\"></script></body></html>",
                        if cookie_ok { "YES" } else { "NO" }
                    );
                    format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Security-Policy: default-src 'self' 'unsafe-inline'; upgrade-insecure-requests\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    )
                } else if first.contains("GET /strict ") || first.contains("GET /frame") || first.contains("GET /hop ")
                {
                    // `/strict`: el título dice si ha llegado la cookie `SameSite=Strict`. `/frame`: una
                    // página con un iframe de origen opaco que se la lleva a `/strict` (`/framehop`, por
                    // una redirección).
                    let strict =
                        req.lines().any(|l| l.to_ascii_lowercase().starts_with("cookie:") && l.contains("strict=ok"));
                    let body = if first.contains("/frame") {
                        let to = if first.contains("/framehop ") { "hop" } else { "strict" };
                        format!("<title>FRAME</title><iframe sandbox='allow-scripts allow-top-navigation'
                            srcdoc=\"<script>setTimeout(() => {{ top.location = 'http://localhost:{port}/{to}' }}, 300)</script>\"></iframe>")
                    } else {
                        format!("<title>STRICT_{}</title>", if strict { "YES" } else { "NO" })
                    };
                    let status = if first.contains("/hop ") { "302 Found\r\nLocation: /strict" } else { "200 OK" };
                    format!(
                        "HTTP/1.1 {status}\r\nContent-Type: text/html; charset=utf-8\r\nContent-Security-Policy: default-src 'self' 'unsafe-inline'; upgrade-insecure-requests\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    )
                } else if first.contains("GET /ua ") {
                    // El título es el User-Agent que ha llegado al servidor.
                    let ua = req.lines().find_map(|l| l.strip_prefix("User-Agent: ")).unwrap_or("");
                    let body = format!("<!doctype html><html><head><title>{ua}</title></head><body></body></html>");
                    format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    )
                } else if first.contains("GET /plain ") {
                    plain_hits.fetch_add(1, Ordering::SeqCst);
                    let body = "<!doctype html><html><head><title>PLAIN</title></head><body><script src=\"/app.js\"></script></body></html>";
                    format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    )
                } else {
                    let body = "<!doctype html><html><head><title>NO_JS</title></head><body><script src=\"/app.js\"></script></body></html>";
                    format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Security-Policy: default-src 'self'; upgrade-insecure-requests; script-src 'self'\r\nSet-Cookie: sid=ok; Path=/; HttpOnly\r\nSet-Cookie: strict=ok; Path=/; SameSite=Strict\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    )
                };
                let _ = s.write_all(resp.as_bytes());
            });
        }
    });

    let view = ffi::web::View::new([0.0, 0.0, 0.0], "", "midtermConsole").expect("main thread View");
    assert!(!view.painted(), "fresh view must not draw white background before a real page paints");
    view.load("about:blank");
    // Solo la primera carga espera también el arranque de los procesos de WebKit.
    // Con el sistema ocupado puede superar los 5 s incluso para una página vacía.
    assert!(
        pump_until(Duration::from_secs(15), || {
            assert!(!view.painted(), "about:blank must stay on the default black backdrop");
            !view.loading() && view.url().as_deref() == Some("about:blank")
        }),
        "about:blank did not finish loading (url={:?}, loading={})",
        view.url(),
        view.loading()
    );

    // 1. Primera carga en http://localhost (+ fija cookie HttpOnly y memoriza el origen).
    view.load(&format!("http://localhost:{port}/header"));
    assert!(
        pump_until(Duration::from_secs(5), || view.title().as_deref() == Some("JS_OK_/header")),
        "expected JS_OK_/header, got {:?}",
        view.title()
    );
    assert!(
        pump_until(Duration::from_secs(2), || view.painted()),
        "view should reveal its background once a real page has painted"
    );

    // 2. Segunda carga en el mismo origen: conserva cookie HttpOnly y hace UNA sola petición.
    view.load(&format!("http://localhost:{port}/auth"));
    assert!(
        pump_until(Duration::from_secs(5), || view.title().as_deref() == Some("AUTH_YES_JS_OK_/auth")),
        "expected AUTH_YES_JS_OK_/auth, got {:?}",
        view.title()
    );
    assert_eq!(auth_hits.load(Ordering::SeqCst), 1, "cached UIR origin must only hit server once");

    // 3. Cabecera CSP + <meta> CSP y recarga (`⌘R`): una sola petición por carga.
    view.load(&format!("http://localhost:{port}/both"));
    assert!(
        pump_until(Duration::from_secs(5), || view.title().as_deref() == Some("H1_JS_OK_/both")),
        "expected H1_JS_OK_/both, got {:?}",
        view.title()
    );
    assert_eq!(both_hits.load(Ordering::SeqCst), 1);

    view.reload();
    assert!(
        pump_until(Duration::from_secs(5), || view.title().as_deref() == Some("H2_JS_OK_/both")),
        "expected H2_JS_OK_/both after reload, got {:?}",
        view.title()
    );
    assert_eq!(both_hits.load(Ordering::SeqCst), 2, "reload on cached UIR origin must only hit server once");

    // 4. Cabecera CSP en http://127.0.0.1.
    view.load(&format!("http://127.0.0.1:{port}/ip"));
    assert!(
        pump_until(Duration::from_secs(5), || view.title().as_deref() == Some("JS_OK_/ip")),
        "expected JS_OK_/ip, got {:?}",
        view.title()
    );

    // Las cookies `SameSite=Strict` van si lo pide midterm, aunque haya otra web abierta o el servidor
    // redirija, pero no si viene de otro sitio: tampoco de un iframe de origen opaco (sin host).
    let titled = |what: &str, title: &str| {
        let ok = pump_until(Duration::from_secs(5), || view.title().as_deref() == Some(title));
        assert!(ok, "{what}: expected {title}, got {:?}", view.title());
    };
    let other_site = || {
        view.load(&format!("http://127.0.0.1:{port}/ip"));
        titled("another site", "JS_OK_/ip");
    };
    view.load(&format!("http://localhost:{port}/strict"));
    titled("midterm, from another site", "STRICT_YES");
    other_site();
    view.load(&format!("http://localhost:{port}/hop"));
    titled("midterm, through a redirect", "STRICT_YES");
    for (host, path) in [("127.0.0.1", "frame"), ("localhost", "frame"), ("localhost", "framehop")] {
        other_site();
        view.load(&format!("http://{host}:{port}/{path}"));
        titled("the page with the frame", "FRAME");
        titled(&format!("an opaque frame in {host}/{path}"), "STRICT_NO");
    }

    // 5. Página sin upgrade-insecure-requests: olvida el origen y nunca hace doble petición.
    view.load(&format!("http://localhost:{port}/plain"));
    assert!(
        pump_until(Duration::from_secs(5), || view.title().as_deref() == Some("JS_OK_/plain")),
        "expected JS_OK_/plain, got {:?}",
        view.title()
    );
    assert_eq!(plain_hits.load(Ordering::SeqCst), 1, "plain local page must only be fetched once");

    // 6. El User-Agent es el del Safari instalado.
    let safari = safari_version.join().expect("safari version");
    let ua = format!(
        "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/{safari} Safari/605.1.15"
    );
    view.load(&format!("http://localhost:{port}/ua"));
    assert!(
        pump_until(Duration::from_secs(5), || view.title().as_deref() == Some(ua.as_str())),
        "expected {ua}, got {:?}",
        view.title()
    );
    println!("{ua}");
}
