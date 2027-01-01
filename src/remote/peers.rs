//! El relé asigna identificadores de transporte. Solo el saludo cifrado de un móvil
//! lo incorpora a la lista de la App. Cada conexión tiene su propia sesión.
use std::collections::HashMap;

use serde_json::Value;

use super::{link, Phone, FRESH_MS};

const MAX_PHONES: usize = 8;
const MAX_SEEN: usize = 32_768;

#[derive(Default)]
pub(super) struct Peers {
    connected: HashMap<String, bool>,
    active: HashMap<String, Peer>,
    // También se conservan al reconectar el WebSocket del Mac.
    seen: HashMap<String, i64>,
    last_cleanup: i64,
}

struct Peer {
    name: String,
    session: Session,
}

struct Session {
    hello: String,
    id: String,
    received: u64,
    sent: u64,
    /// El móvil numera al enviar y sin saltos: si falta un número, es que alguien se ha quedado
    /// un mensaje por el camino. La web de antes podía saltarse alguno.
    strict: bool,
}

/// Qué hacer con un mensaje que llega de un móvil.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Check {
    Accept,
    Ignore,
    /// Falta un mensaje anterior: nada de lo que venga detrás en esta sesión vale.
    Gap,
    /// Saluda con otra hora: el reloj del móvil (o el nuestro) va mal.
    Clock,
}

fn token(s: &str, len: usize) -> bool {
    s.len() == len && s.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
}

impl Peers {
    pub fn clear(&mut self) {
        self.connected.clear();
        self.active.clear();
    }

    pub fn is_empty(&self) -> bool {
        self.active.is_empty()
    }

    pub fn is_connected(&self, id: &str) -> bool {
        self.connected.contains_key(id)
    }

    pub fn visible(&self, id: &str) -> bool {
        self.active.contains_key(id) && self.connected.get(id) == Some(&true)
    }

    pub fn phones(&self) -> Vec<Phone> {
        self.active
            .iter()
            .map(|(id, p)| Phone { id: id.clone(), name: p.name.clone(), visible: self.visible(id) })
            .collect()
    }

    pub fn update(&mut self, list: &Value) {
        self.connected.clear();
        if let Some(items) = list.as_array().filter(|a| a.len() <= MAX_PHONES) {
            for item in items {
                if let (Some(id), Some(visible)) = (item["id"].as_str(), item["visible"].as_bool()) {
                    if token(id, 8) {
                        self.connected.insert(id.to_owned(), visible);
                    }
                }
            }
        }
        self.active.retain(|id, _| self.connected.contains_key(id));
    }

    /// Se acabó la sesión de este móvil. Para seguir tiene que conectarse y saludar otra vez.
    pub fn end(&mut self, id: &str) {
        self.active.remove(id);
    }

    /// Solo se llama después de autenticar el mensaje con la clave del QR.
    pub fn check(&mut self, phone: &str, msg: &Value, now: i64) -> Check {
        let (Some(ts), Some(n)) = (msg["ts"].as_i64(), msg["n"].as_str()) else { return Check::Ignore };
        if !self.connected.contains_key(phone)
            || !token(n, 12)
            || self.seen.contains_key(n)
        {
            return Check::Ignore;
        }
        if now.abs_diff(ts) > FRESH_MS {
            let greeting = msg["t"] == "hi" && msg["phone"].as_str() == Some(phone) && !self.active.contains_key(phone);
            return if greeting { Check::Clock } else { Check::Ignore };
        }
        if now.abs_diff(self.last_cleanup) >= 1_000 {
            self.last_cleanup = now;
            self.seen.retain(|_, t| t.saturating_add_unsigned(FRESH_MS) >= now);
        }
        if self.seen.len() >= MAX_SEEN {
            return Check::Ignore;
        }
        if msg["phone"].as_str() != Some(phone) {
            return Check::Ignore;
        }
        let mut check = Check::Accept;
        if msg["t"] == "hi" {
            if self.active.contains_key(phone) || msg.get("session").is_some() || msg.get("seq").is_some() {
                return Check::Ignore;
            }
            let mut bytes = [0; 16];
            if getrandom::fill(&mut bytes).is_err() {
                return Check::Ignore;
            }
            let strict = msg["strict"] == true;
            let session = Session { hello: n.to_owned(), id: link::b64(&bytes), received: 0, sent: 0, strict };
            let name = msg["name"]
                .as_str()
                .filter(|s| matches!(*s, "iPhone" | "iPad" | "Android" | "Navegador"))
                .unwrap_or_default();
            self.active.insert(phone.to_owned(), Peer { session, name: name.to_owned() });
        } else {
            let visible = self.visible(phone);
            let Some(Peer { session, .. }) = self.active.get_mut(phone) else { return Check::Ignore };
            let Some(seq) = msg["seq"].as_u64() else { return Check::Ignore };
            if msg["session"].as_str() != Some(session.id.as_str()) || seq <= session.received {
                return Check::Ignore;
            }
            if session.strict && seq != session.received + 1 {
                return Check::Gap;
            }
            // Con el móvil escondido no se obedece, pero el número queda gastado: no falta.
            if !visible {
                if !session.strict {
                    return Check::Ignore;
                }
                check = Check::Ignore;
            }
            session.received = seq;
        }
        self.seen.insert(n.to_owned(), ts);
        check
    }

    /// Las respuestas se vinculan al saludo original, también las de pantalla e historial.
    pub fn replies(&mut self, to: Option<&str>, msg: &mut Value, mut send: impl FnMut(&str, &Value)) {
        for (phone, peer) in &mut self.active {
            if to.is_some_and(|id| id != phone) {
                continue;
            }
            peer.session.sent += 1;
            msg["hello"] = Value::String(peer.session.hello.clone());
            msg["session"] = Value::String(peer.session.id.clone());
            msg["seq"] = Value::from(peer.session.sent);
            send(phone, msg);
            if let Some(obj) = msg.as_object_mut() {
                obj.remove("hello");
                obj.remove("session");
                obj.remove("seq");
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const ID: &str = "phone_01";
    const NOW: i64 = 1_000_000;

    impl Peers {
        fn accept(&mut self, phone: &str, msg: &Value, now: i64) -> bool {
            self.check(phone, msg, now) == Check::Accept
        }
    }

    fn present(p: &mut Peers, visible: bool) {
        p.update(&json!([{"id":ID,"visible":visible,"name":"relay"}]));
    }

    fn hello(n: &str) -> Value {
        json!({"t":"hi","n":n,"ts":NOW,"phone":ID,"name":"iPhone"})
    }

    fn session(p: &mut Peers, n: &str) -> String {
        present(p, true);
        assert!(p.accept(ID, &hello(n), NOW));
        let mut reply = Value::Null;
        p.replies(Some(ID), &mut json!({"t":"state"}), |_, m| reply = m.clone());
        assert_eq!(reply["hello"], n);
        assert_eq!(reply["seq"], 1);
        reply["session"].as_str().unwrap().to_string()
    }

    #[test]
    fn only_a_valid_encrypted_greeting_activates_a_connected_phone() {
        let mut p = Peers::default();
        let hi = hello("123456789abc");
        assert!(!p.accept(ID, &hi, NOW));
        present(&mut p, true);
        assert!(p.is_empty());
        assert!(!p.accept(ID, &json!({"t":"view","n":"123456789abc","ts":NOW}), NOW));
        for ts in [i64::MIN, i64::MAX, NOW - 120_001, NOW + 120_001] {
            let mut other = hi.clone();
            other["ts"] = ts.into();
            assert!(!p.accept(ID, &other, NOW));
        }
        assert!(!p.accept(ID, &hello(""), NOW));
        assert!(p.accept(ID, &hi, NOW));
        assert_eq!(p.phones()[0].name, "iPhone");
        assert!(!p.accept(ID, &hi, NOW));
        p.clear();
        present(&mut p, true);
        assert!(!p.accept(ID, &hi, NOW));
        p.update(&json!([{"id":"********","visible":true}]));
        assert!(p.connected.is_empty());
    }

    #[test]
    fn commands_are_bound_to_the_visible_phone_and_current_session_in_order() {
        let mut p = Peers::default();
        let id = session(&mut p, "000000000001");
        let mut cmd = json!({"t":"view","ts":NOW,"n":"000000000002","phone":ID,"session":id,"seq":1});
        assert!(!p.accept(ID, &json!({"t":"view","ts":NOW,"n":"000000000002"}), NOW));
        assert!(p.accept(ID, &cmd, NOW));
        assert!(!p.accept(ID, &cmd, NOW));
        cmd["n"] = "000000000003".into();
        assert!(!p.accept(ID, &cmd, NOW));
        cmd["seq"] = 2.into();
        cmd["phone"] = "phone_02".into();
        assert!(!p.accept(ID, &cmd, NOW));
        cmd["phone"] = ID.into();
        present(&mut p, false);
        assert!(!p.accept(ID, &cmd, NOW));
        present(&mut p, true);
        assert!(p.accept(ID, &cmd, NOW));
        p.update(&json!([]));
        assert!(p.is_empty());
        let next = session(&mut p, "000000000004");
        assert_ne!(id, next);
        cmd["n"] = "000000000005".into();
        assert!(!p.accept(ID, &cmd, NOW));
        cmd["session"] = next.into();
        assert!(p.accept(ID, &cmd, NOW));
    }

    #[test]
    fn a_missing_message_ends_the_session_of_a_phone_that_counts() {
        let mut p = Peers::default();
        present(&mut p, true);
        let mut hi = hello("000000000001");
        hi["strict"] = true.into();
        assert!(p.accept(ID, &hi, NOW));
        let mut id = Value::Null;
        p.replies(Some(ID), &mut json!({"t":"state"}), |_, m| id = m["session"].clone());
        let cmd = |seq: u64| {
            json!({"t":"text","ts":NOW,"n":format!("a{seq:011}"),"phone":ID,"session":id.clone(),"seq":seq})
        };
        assert_eq!(p.check(ID, &cmd(1), NOW), Check::Accept);
        // Repetir uno no rompe nada: se ignora.
        assert_eq!(p.check(ID, &cmd(1), NOW), Check::Ignore);
        // Escondido no se obedece, pero no cuenta como que falta.
        present(&mut p, false);
        assert_eq!(p.check(ID, &cmd(2), NOW), Check::Ignore);
        present(&mut p, true);
        assert_eq!(p.check(ID, &cmd(3), NOW), Check::Accept);
        // El 4 no ha llegado.
        assert_eq!(p.check(ID, &cmd(5), NOW), Check::Gap);
        p.end(ID);
        assert!(p.is_empty());
        assert_eq!(p.check(ID, &cmd(6), NOW), Check::Ignore);
    }

    #[test]
    fn a_phone_with_the_wrong_time_is_told_but_not_let_in() {
        let mut p = Peers::default();
        let mut hi = hello("000000000001");
        hi["ts"] = (NOW - 3_600_000).into();
        assert_eq!(p.check(ID, &hi, NOW), Check::Ignore);
        present(&mut p, true);
        assert_eq!(p.check(ID, &hi, NOW), Check::Clock);
        assert!(p.is_empty());
        // Un saludo grabado de otra conexión no recibe ni la hora.
        hi["phone"] = "phone_02".into();
        assert_eq!(p.check(ID, &hi, NOW), Check::Ignore);
        // Con la hora corregida entra, y desde ahí una hora vieja se descarta sin más.
        assert_eq!(p.check(ID, &hello("000000000002"), NOW), Check::Accept);
        hi["phone"] = ID.into();
        assert_eq!(p.check(ID, &hi, NOW), Check::Ignore);
    }

    #[test]
    fn a_phone_with_the_old_page_can_still_skip_numbers() {
        let mut p = Peers::default();
        let id = session(&mut p, "000000000001");
        for (seq, ok) in [(1, true), (4, true), (3, false), (5, true)] {
            let n = format!("{:012}", seq + 10);
            let cmd = json!({"t":"text","ts":NOW,"n":n,"phone":ID,"session":id,"seq":seq});
            assert_eq!(p.accept(ID, &cmd, NOW), ok, "{seq}");
        }
    }

    #[test]
    fn replies_are_separate_and_only_for_authenticated_phones() {
        let mut p = Peers::default();
        session(&mut p, "000000000001");
        p.update(&json!([{"id":ID,"visible":true},{"id":"phone_02","visible":true},{"id":"phone_03","visible":true}]));
        // Un saludo sin identificador de transporte (sin sesión) se rechaza siempre.
        assert!(!p.accept("phone_02", &json!({"t":"hi","ts":NOW,"n":"000000000002"}), NOW));
        assert!(!p.accept("phone_02", &json!({"t":"hi","ts":NOW,"n":"000000000002","phone":"phone_02","seq":1}), NOW));
        assert!(p.accept("phone_02", &json!({"t":"hi","ts":NOW,"n":"000000000002","phone":"phone_02"}), NOW));
        let mut recipients = Vec::new();
        let mut sessions = Vec::new();
        p.replies(None, &mut json!({"t":"state"}), |id, m| {
            assert!(m["session"].is_string());
            recipients.push(id.to_owned());
            sessions.push(m["session"].as_str().unwrap().to_owned());
        });
        crate::sort::ascending(&mut recipients);
        assert_eq!(recipients, [ID, "phone_02"]);
        assert_ne!(sessions[0], sessions[1]);
        assert!(!p.accept("phone_02", &json!({"t":"view","ts":NOW,"n":"000000000003","phone":"phone_02"}), NOW));
    }
}
