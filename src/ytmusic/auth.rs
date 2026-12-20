//! YouTube Music cookie-auth loader, `SAPISIDHASH` builder, and secret hygiene.
//!
//! Never prints, logs, or returns raw cookie values. On missing/expired cookies,
//! callers degrade gracefully to unauthenticated InnerTube.

use crate::types::now_unix;
use sha1::{Digest, Sha1};
use std::collections::BTreeMap;
use std::path::Path;

pub const YT_MUSIC_ORIGIN: &str = "https://music.youtube.com";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AuthState {
    Unauthenticated,
    Authenticated { has_sapisid: bool, source: String },
    Expired { reason: String },
}

impl AuthState {
    pub fn as_str(&self) -> &'static str {
        match self {
            AuthState::Unauthenticated => "unauthenticated",
            AuthState::Authenticated { .. } => "authenticated",
            AuthState::Expired { .. } => "auth_expired",
        }
    }
}

#[derive(Clone)]
pub struct CookieAuth {
    cookie_header: String,
    sapisid: Option<String>,
    auth_user: String,
    source: String,
    pub mode_warning: Option<String>,
}

// Strict redaction: never leak cookie values via Debug.
impl std::fmt::Debug for CookieAuth {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CookieAuth")
            .field("cookie_header", &"[redacted]")
            .field("has_sapisid", &self.sapisid.is_some())
            .field("auth_user", &self.auth_user)
            .field("source", &self.source)
            .finish()
    }
}

impl CookieAuth {
    /// Parse cookies from either Netscape cookies.txt or a raw `k=v; k2=v2` header.
    pub fn from_text(text: &str, source: &str, mode_warning: Option<String>) -> Option<Self> {
        let mut jar: BTreeMap<String, String> = BTreeMap::new();
        let trimmed = text.trim();
        if trimmed.is_empty() {
            return None;
        }
        let looks_netscape = trimmed.contains("# Netscape HTTP Cookie File")
            || trimmed.lines().any(|l| l.split('\t').count() >= 7);
        if looks_netscape {
            for line in trimmed.lines() {
                let line = line.trim();
                if line.is_empty() || line.starts_with('#') {
                    continue;
                }
                let cols: Vec<&str> = line.split('\t').collect();
                if cols.len() >= 7 {
                    let domain = cols[0];
                    if domain.contains("youtube.com") || domain.contains("google.com") {
                        let name = cols[5].trim();
                        let val = cols[6].trim();
                        if !name.is_empty() && !val.is_empty() {
                            jar.insert(name.to_string(), val.to_string());
                        }
                    }
                }
            }
        } else {
            let body = trimmed
                .strip_prefix("Cookie:")
                .or_else(|| trimmed.strip_prefix("cookie:"))
                .unwrap_or(trimmed);
            for part in body.split(';') {
                if let Some((k, v)) = part.trim().split_once('=') {
                    let name = k.trim();
                    let val = v.trim();
                    if !name.is_empty() && !val.is_empty() {
                        jar.insert(name.to_string(), val.to_string());
                    }
                }
            }
        }
        if jar.is_empty() {
            return None;
        }
        let sapisid = jar
            .get("SAPISID")
            .or_else(|| jar.get("__Secure-3PAPISID"))
            .or_else(|| jar.get("__Secure-1PAPISID"))
            .cloned();
        let cookie_header = jar
            .iter()
            .map(|(k, v)| format!("{k}={v}"))
            .collect::<Vec<_>>()
            .join("; ");
        Some(CookieAuth {
            cookie_header,
            sapisid,
            auth_user: "0".to_string(),
            source: source.to_string(),
            mode_warning,
        })
    }

    pub fn from_file(path: &Path) -> Option<Self> {
        let content = std::fs::read_to_string(path).ok()?;
        let mut warning = None;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            if let Ok(meta) = std::fs::metadata(path) {
                let mode = meta.permissions().mode() & 0o777;
                if mode & 0o077 != 0 {
                    warning = Some(format!(
                        "cookie file mode is {mode:o}; recommended chmod 600"
                    ));
                }
            }
        }
        Self::from_text(&content, &path.to_string_lossy(), warning)
    }

    /// Graceful optional macOS Keychain lookup. Returns `None` if absent.
    pub fn from_keychain(service: &str, account: &str) -> Option<Self> {
        let out = std::process::Command::new("security")
            .args(["find-generic-password", "-s", service, "-a", account, "-w"])
            .output()
            .ok()?;
        if !out.status.success() {
            return None;
        }
        let text = String::from_utf8(out.stdout).ok()?;
        Self::from_text(&text, "keychain", None)
    }

    pub fn state(&self) -> AuthState {
        AuthState::Authenticated {
            has_sapisid: self.sapisid.is_some(),
            source: self.source.clone(),
        }
    }

    pub fn with_auth_user(mut self, auth_user: &str) -> Self {
        self.auth_user = auth_user.to_string();
        self
    }

    /// Compute `SAPISIDHASH <ts>_<sha1(ts + " " + sapisid + " " + origin)>`.
    pub fn authorization_header(&self, origin: &str, ts: i64) -> Option<String> {
        let sapisid = self.sapisid.as_deref()?;
        Some(build_sapisidhash(sapisid, origin, ts))
    }

    pub fn apply_headers(&self, mut req: ureq::Request) -> ureq::Request {
        req = req
            .set("Cookie", &self.cookie_header)
            .set("Origin", YT_MUSIC_ORIGIN)
            .set("X-Origin", YT_MUSIC_ORIGIN)
            .set("X-Goog-AuthUser", &self.auth_user);
        if let Some(auth) = self.authorization_header(YT_MUSIC_ORIGIN, now_unix()) {
            req = req.set("Authorization", &auth);
        }
        req
    }
}

pub fn build_sapisidhash(sapisid: &str, origin: &str, ts: i64) -> String {
    let mut hasher = Sha1::new();
    hasher.update(format!("{ts} {sapisid} {origin}").as_bytes());
    let digest = hasher.finalize();
    let mut hex = String::with_capacity(40);
    for b in digest {
        use std::fmt::Write;
        let _ = write!(hex, "{b:02x}");
    }
    format!("SAPISIDHASH {ts}_{hex}")
}
