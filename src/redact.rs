//! Secret / signed-URL redaction. Applied to every log line, daemon event,
//! error message and stderr capture before it leaves the daemon. Resolved
//! stream URLs (which embed the client IP and a signature) must never be
//! persisted or broadcast.

const REDACTED: &str = "[redacted]";

/// Redact cookie values, SAPISIDHASH headers and signed-URL query params.
pub fn redact(input: &str) -> String {
    let mut s = input.to_string();
    s = redact_sapisidhash(&s);
    s = redact_cookie_headers(&s);
    s = redact_signed_params(&s);
    s = redact_videoplayback(&s);
    s
}

fn redact_sapisidhash(s: &str) -> String {
    // SAPISIDHASH <ts>_<sha1>  ->  SAPISIDHASH [redacted]
    let lower = s.to_ascii_lowercase();
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    let mut lrest = lower.as_str();
    loop {
        match lrest.find("sapisidhash") {
            None => {
                out.push_str(rest);
                break;
            }
            Some(idx) => {
                let after = idx + "sapisidhash".len();
                out.push_str(&rest[..after]);
                let tail = &rest[after..];
                let tail_l = &lrest[after..];
                // Skip whitespace + the token itself.
                let trimmed = tail.trim_start_matches([' ', '\t']);
                let skipped_ws = tail.len() - trimmed.len();
                let token_len = trimmed
                    .char_indices()
                    .take_while(|(_, c)| !c.is_whitespace() && *c != '"' && *c != '\'')
                    .map(|(i, c)| i + c.len_utf8())
                    .last()
                    .unwrap_or(0);
                out.push(' ');
                out.push_str(REDACTED);
                let consume = skipped_ws + token_len;
                rest = &tail[consume..];
                lrest = &tail_l[consume..];
            }
        }
    }
    out
}

fn redact_cookie_headers(s: &str) -> String {
    // 1. Redact entire `Cookie: ...` header values (case-insensitive) up to newline/quote/end.
    let mut out = redact_cookie_header_lines(s);
    // 2. Also scrub bare `NAME=value` for known cookie names.
    let names = [
        "SAPISID",
        "__Secure-3PAPISID",
        "__Secure-1PAPISID",
        "__Secure-1PSID",
        "__Secure-3PSID",
        "VISITOR_INFO1_LIVE",
        "YSC",
        "APISID",
        "SID",
        "HSID",
        "SSID",
        "LOGIN_INFO",
    ];
    for name in names.iter().chain(std::iter::once(&"Cookie")) {
        out = replace_name_value(&out, name);
    }
    out
}

fn redact_cookie_header_lines(s: &str) -> String {
    let lower = s.to_ascii_lowercase();
    let needle = "cookie:";
    let bytes = s.as_bytes();
    let mut out = String::with_capacity(s.len());
    let mut i = 0usize;
    while i < s.len() {
        if let Some(rel) = lower[i..].find(needle) {
            let start = i + rel;
            let prev_ok = start == 0 || {
                let b = bytes[start - 1];
                !(b.is_ascii_alphanumeric() || b == b'_')
            };
            if !prev_ok {
                let end = start + needle.len();
                out.push_str(&s[i..end]);
                i = end;
                continue;
            }
            let after_colon = start + needle.len();
            out.push_str(&s[i..after_colon]);
            let tail = &s[after_colon..];
            let trimmed = tail.trim_start_matches([' ', '\t']);
            let skipped_ws = tail.len() - trimmed.len();
            let val_len = trimmed
                .find(['\n', '\r', '"', '\''])
                .unwrap_or(trimmed.len());
            out.push(' ');
            out.push_str(REDACTED);
            i = after_colon + skipped_ws + val_len;
        } else {
            out.push_str(&s[i..]);
            break;
        }
    }
    out
}

fn replace_name_value(s: &str, name: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let bytes = s.as_bytes();
    let mut i = 0usize;
    // Small hand scanner: find `name=` not preceded by an identifier char.
    while i < s.len() {
        if s[i..].starts_with(name) {
            let eq = i + name.len();
            let prev_ok = i == 0 || {
                let b = bytes[i - 1];
                !(b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
            };
            if prev_ok && s[eq..].starts_with('=') {
                out.push_str(name);
                out.push('=');
                out.push_str(REDACTED);
                let mut j = eq + 1;
                while j < s.len() {
                    let c = s[j..].chars().next().unwrap();
                    if c == ';' || c.is_whitespace() || c == '"' || c == '\'' {
                        break;
                    }
                    j += c.len_utf8();
                }
                i = j;
                continue;
            }
        }
        let c = s[i..].chars().next().unwrap();
        out.push(c);
        i += c.len_utf8();
    }
    out
}

fn redact_signed_params(s: &str) -> String {
    let mut out = s.to_string();
    for param in ["sig", "lsig", "ip", "expire", "ei"] {
        out = replace_name_value(&out, param);
    }
    out
}

fn redact_videoplayback(s: &str) -> String {
    // Any remaining googlevideo `videoplayback?...` query becomes `?[redacted]`.
    let marker = "videoplayback?";
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    loop {
        match rest.find(marker) {
            None => {
                out.push_str(rest);
                break;
            }
            Some(idx) => {
                let qstart = idx + marker.len();
                out.push_str(&rest[..idx]);
                out.push_str("videoplayback?");
                out.push_str(REDACTED);
                let tail = &rest[qstart..];
                let end = tail
                    .find(|c: char| c.is_whitespace() || c == '"' || c == '\'' || c == '<')
                    .unwrap_or(tail.len());
                rest = &tail[end..];
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn redacts_sapisidhash() {
        let out = redact("Authorization: SAPISIDHASH 1700000000_5c020344c5720d1c3af");
        assert!(out.contains("SAPISIDHASH"), "{out}");
        assert!(!out.contains("1700000000_5c020344"), "{out}");
        assert!(!out.contains("5c020344"), "{out}");
    }

    #[test]
    fn redacts_cookie_values() {
        let out = redact("Cookie: SAPISID=secretvalue123; SID=abc; other=keep");
        assert!(!out.contains("secretvalue123"), "{out}");
        assert!(!out.contains("SID=abc"), "{out}");
        assert!(!out.contains("other=keep"), "{out}");
        assert_eq!(out, "Cookie: [redacted]");

        let bare = redact("SAPISID=secretvalue123; SID=abc; other=keep");
        assert!(!bare.contains("secretvalue123"), "{bare}");
        assert!(!bare.contains("SID=abc"), "{bare}");
        assert!(bare.contains("other=keep"), "{bare}");
    }

    #[test]
    fn redacts_cookie_header_with_psid_and_pref() {
        let out = redact("Cookie: __Secure-1PSID=TOP_SECRET_PSID; PREF=f4=4000000; SAPISID=abc");
        assert!(!out.contains("TOP_SECRET_PSID"), "{out}");
        assert!(!out.contains("f4=4000000"), "{out}");
        assert!(!out.contains("SAPISID=abc"), "{out}");
        assert_eq!(out, "Cookie: [redacted]");

        let mixed =
            redact("headers: \"cookie: __Secure-3PSID=xyz; VISITOR_INFO1_LIVE=v1\"\nnext line");
        assert!(!mixed.contains("xyz"), "{mixed}");
        assert!(!mixed.contains("v1"), "{mixed}");
        assert!(
            mixed.contains("\"cookie: [redacted]\"\nnext line"),
            "{mixed}"
        );

        let bare_new =
            redact("__Secure-1PSID=s1; __Secure-3PSID=s3; VISITOR_INFO1_LIVE=vis; YSC=y1; keep=ok");
        assert!(!bare_new.contains("s1"), "{bare_new}");
        assert!(!bare_new.contains("s3"), "{bare_new}");
        assert!(!bare_new.contains("vis"), "{bare_new}");
        assert!(!bare_new.contains("y1"), "{bare_new}");
        assert!(bare_new.contains("keep=ok"), "{bare_new}");
    }

    #[test]
    fn redacts_signed_videoplayback_url() {
        let url = "https://rr10---sn-x.googlevideo.com/videoplayback?expire=1797789756&ei=zzz&ip=1.2.3.4&sig=abc123&itag=251";
        let out = redact(&format!("stream: {url} done"));
        assert!(!out.contains("sig=abc123"), "{out}");
        assert!(!out.contains("1.2.3.4"), "{out}");
        assert!(!out.contains("abc123"), "{out}");
        assert!(out.contains("videoplayback?"), "{out}");
    }

    #[test]
    fn leaves_plain_text_alone() {
        let out = redact("now playing some song by an artist");
        assert_eq!(out, "now playing some song by an artist");
    }
}
