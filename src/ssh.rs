//! SSH profile discovery from `~/.ssh/config` (including `Include` directives).
//! Surfaces named hosts directly in the command palette (`⌘P`).

use std::collections::HashSet;
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SshHost {
    pub alias: String,
    pub hostname: Option<String>,
    pub user: Option<String>,
    pub port: Option<u16>,
}

impl SshHost {
    pub fn detail(&self) -> String {
        let mut s = String::new();
        if let Some(u) = &self.user {
            s.push_str(u);
            s.push('@');
        }
        s.push_str(self.hostname.as_deref().unwrap_or(&self.alias));
        if let Some(p) = self.port.filter(|&p| p != 22) {
            s.push(':');
            s.push_str(&p.to_string());
        }
        s
    }

    pub fn command(&self) -> String {
        format!("ssh {}", crate::input::shell_quote(&self.alias))
    }
}

/// Loads SSH hosts from `~/.ssh/config`.
pub fn load_hosts() -> Vec<SshHost> {
    let ssh_dir = crate::config::home_dir().join(".ssh");
    let path = ssh_dir.join("config");
    let mut visited = HashSet::new();
    let mut out = Vec::new();
    load_file(&path, &ssh_dir, &mut visited, &mut out);
    out
}

fn load_file(path: &Path, ssh_dir: &Path, visited: &mut HashSet<PathBuf>, out: &mut Vec<SshHost>) {
    let canon = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
    if !visited.insert(canon) {
        return;
    }
    let Ok(text) = crate::config::read_text(path) else { return };
    parse_into(&text, ssh_dir, visited, out);
}

fn parse_into(text: &str, ssh_dir: &Path, visited: &mut HashSet<PathBuf>, out: &mut Vec<SshHost>) {
    let mut active_indices: Vec<usize> = Vec::new();

    for raw in text.lines() {
        let line = raw.split('#').next().unwrap_or("").trim();
        if line.is_empty() {
            continue;
        }
        let Some((key, val)) = split_kv(line) else { continue };
        match key.to_ascii_lowercase().as_str() {
            "include" => {
                for pat in val.split_whitespace() {
                    let full = if Path::new(pat).is_absolute() {
                        PathBuf::from(pat)
                    } else if let Some(rest) = pat.strip_prefix("~/") {
                        crate::config::home_dir().join(rest)
                    } else {
                        ssh_dir.join(pat)
                    };
                    if let Some(prefix) = full.to_str().and_then(|s| s.strip_suffix("/*")) {
                        if let Ok(rd) = std::fs::read_dir(prefix) {
                            for e in rd.flatten() {
                                if e.path().is_file() {
                                    load_file(&e.path(), ssh_dir, visited, out);
                                }
                            }
                        }
                    } else if full.is_file() {
                        load_file(&full, ssh_dir, visited, out);
                    }
                }
            },
            "host" => {
                active_indices.clear();
                for token in val.split_whitespace() {
                    // Skip wildcard or negated patterns (`*`, `*.prod`, `!bastion`), and names that
                    // `ssh` would read as an option.
                    if token.contains(['*', '?', '!']) || token.starts_with('-') {
                        continue;
                    }
                    if let Some(pos) = out.iter().position(|h| h.alias == token) {
                        active_indices.push(pos);
                    } else {
                        let idx = out.len();
                        out.push(SshHost { alias: token.to_string(), hostname: None, user: None, port: None });
                        active_indices.push(idx);
                    }
                }
            },
            "match" => {
                active_indices.clear();
            },
            "hostname" => {
                for &i in &active_indices {
                    if out[i].hostname.is_none() {
                        out[i].hostname = Some(val.to_string());
                    }
                }
            },
            "user" => {
                for &i in &active_indices {
                    if out[i].user.is_none() {
                        out[i].user = Some(val.to_string());
                    }
                }
            },
            "port" => {
                if let Ok(p) = val.parse::<u16>() {
                    for &i in &active_indices {
                        if out[i].port.is_none() {
                            out[i].port = Some(p);
                        }
                    }
                }
            },
            _ => {},
        }
    }
}

fn split_kv(line: &str) -> Option<(&str, &str)> {
    let idx = line.find(|c: char| c.is_whitespace() || c == '=')?;
    let key = line[..idx].trim();
    let val = line[idx + 1..].trim().trim_start_matches('=').trim().trim_matches('"');
    (!key.is_empty() && !val.is_empty()).then_some((key, val))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_ssh_config_and_skips_wildcards() {
        let cfg = r#"
# Global defaults
Host *
    ServerAliveInterval 60

Host prod-api staging -oProxyCommand=evil
    HostName 10.0.0.10
    User deploy
    Port 2222

Host homebox
    HostName 192.168.1.5
    User midu
"#;
        let dir = tempfile::tempdir().unwrap();
        let mut visited = HashSet::new();
        let mut hosts = Vec::new();
        parse_into(cfg, dir.path(), &mut visited, &mut hosts);
        assert_eq!(hosts.len(), 3);
        assert_eq!(hosts[0].alias, "prod-api");
        assert_eq!(hosts[0].detail(), "deploy@10.0.0.10:2222");
        assert_eq!(hosts[1].alias, "staging");
        assert_eq!(hosts[2].alias, "homebox");
        assert_eq!(hosts[2].detail(), "midu@192.168.1.5");
        assert_eq!(hosts[2].command(), "ssh homebox");
    }
}
