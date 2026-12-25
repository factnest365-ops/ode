//! On-demand `yt-dlp` stream resolver.
//!
//! Phase 0 locked flags (primary fast path):
//! `yt-dlp --ignore-config --no-js-runtimes -f bestaudio -g --no-playlist --no-warnings <canonical>`
//! with a 20 s timeout and immediate reap. One retry without
//! `--no-js-runtimes` on failure (the deno JS path), per the Phase 0 spike.
//! The resolved URL is transient: returned to the caller for immediate
//! playback use, never persisted, never logged unredacted.

use std::io::Read;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

pub const RESOLVE_TIMEOUT: Duration = Duration::from_secs(20);
const TRANSIENT_RETRY_BACKOFF: Duration = Duration::from_millis(500);

/// Returns true if an error message looks like a transient network/TLS failure.
pub fn is_transient_error(msg: &str) -> bool {
    let lower = msg.to_ascii_lowercase();
    [
        "tlsv1 alert",
        "sslerror",
        "ssl:",
        "connection reset",
        "timed out",
        "temporary failure",
        "network is unreachable",
        "eof occurred",
    ]
    .iter()
    .any(|needle| lower.contains(needle))
}

#[derive(Debug, Clone)]
pub enum ResolveError {
    MissingBinary(String),
    Unavailable(String),
    InvalidId(String),
    Timeout,
    Failed(String),
}

impl ResolveError {
    pub fn code(&self) -> &'static str {
        match self {
            ResolveError::MissingBinary(_) => "missing_binary",
            ResolveError::Unavailable(_) => "not_found",
            ResolveError::InvalidId(_) => "invalid_argument",
            ResolveError::Timeout => "resolve_timeout",
            ResolveError::Failed(_) => "resolve_failed",
        }
    }
    pub fn retryable(&self) -> bool {
        match self {
            ResolveError::Timeout => true,
            ResolveError::Failed(msg) => is_transient_error(msg),
            _ => false,
        }
    }
    pub fn message(&self) -> String {
        match self {
            ResolveError::MissingBinary(m)
            | ResolveError::Unavailable(m)
            | ResolveError::InvalidId(m)
            | ResolveError::Failed(m) => crate::redact::redact(m),
            ResolveError::Timeout => "yt-dlp timed out after 20s".to_string(),
        }
    }
}

impl std::fmt::Display for ResolveError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.code(), self.message())
    }
}
impl std::error::Error for ResolveError {}

/// Locate an executable on PATH.
pub fn binary_in_path(name: &str) -> Option<String> {
    let path_var = std::env::var("PATH").unwrap_or_default();
    for dir in path_var.split(':') {
        if dir.is_empty() {
            continue;
        }
        let candidate = std::path::Path::new(dir).join(name);
        if candidate.is_file() {
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                if let Ok(m) = candidate.metadata() {
                    if m.permissions().mode() & 0o111 == 0 {
                        continue;
                    }
                }
            }
            return Some(candidate.to_string_lossy().into_owned());
        }
    }
    None
}

fn is_valid_video_id(s: &str) -> bool {
    s.len() == 11
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

/// Extract an 11-char video id from a bare id or any YouTube / YouTube Music
/// watch/share URL. Bare playlist URLs (`playlist?list=...` with no `v=`)
/// return `None` - playlist expansion is never the resolver's job.
pub fn extract_video_id(input: &str) -> Option<String> {
    let s = input.trim();
    if is_valid_video_id(s) {
        return Some(s.to_string());
    }
    // youtu.be/<id>
    if let Some(rest) = s
        .strip_prefix("https://youtu.be/")
        .or_else(|| s.strip_prefix("http://youtu.be/"))
    {
        let id: String = rest
            .chars()
            .take_while(|c| *c != '?' && *c != '/' && *c != '&')
            .collect();
        if is_valid_video_id(&id) {
            return Some(id);
        }
        return None;
    }
    // /shorts/<id>, /embed/<id>, /live/<id>
    for prefix in ["/shorts/", "/embed/", "/live/"] {
        if let Some(pos) = s.find(prefix) {
            let rest = &s[pos + prefix.len()..];
            let id: String = rest
                .chars()
                .take_while(|c| *c != '?' && *c != '/' && *c != '&')
                .collect();
            if is_valid_video_id(&id) {
                return Some(id);
            }
        }
    }
    // watch?v=<id> (params may appear in any order; list= is ignored/stripped)
    if s.contains("watch?") || s.contains("/watch?") {
        for pair in s.split(['?', '&']) {
            if let Some(v) = pair.strip_prefix("v=") {
                let id = v.trim_end_matches(['#', ' ']);
                if is_valid_video_id(id) {
                    return Some(id.to_string());
                }
            }
        }
    }
    None
}

pub fn canonical_watch_url(video_id: &str) -> String {
    format!("https://music.youtube.com/watch?v={video_id}")
}

/// Canonicalize any accepted input to `https://music.youtube.com/watch?v=<id>`.
pub fn canonicalize_url(input: &str) -> Option<String> {
    extract_video_id(input).map(|id| canonical_watch_url(&id))
}

fn ytdlp_args(canonical: &str, no_js: bool) -> Vec<String> {
    let mut args = vec!["--ignore-config".to_string()];
    if no_js {
        args.push("--no-js-runtimes".to_string());
    }
    for a in [
        "-f",
        "bestaudio",
        "-g",
        "--no-playlist",
        "--no-warnings",
        "--no-progress",
        "--",
    ] {
        args.push(a.to_string());
    }
    args.push(canonical.to_string());
    args
}

struct AttemptOutcome {
    status_ok: bool,
    stdout: String,
    stderr: String,
    timed_out: bool,
}

fn run_attempt(binary: &str, args: &[String]) -> AttemptOutcome {
    let spawned = Command::new(binary)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn();
    let mut child = match spawned {
        Ok(c) => c,
        Err(e) => {
            return AttemptOutcome {
                status_ok: false,
                stdout: String::new(),
                stderr: format!("spawn failed: {e}"),
                timed_out: false,
            }
        }
    };
    let mut out_pipe = child.stdout.take();
    let mut err_pipe = child.stderr.take();
    let out_thread = std::thread::spawn(move || {
        let mut buf = String::new();
        if let Some(p) = out_pipe.as_mut() {
            let _ = p.read_to_string(&mut buf);
        }
        buf
    });
    let err_thread = std::thread::spawn(move || {
        let mut buf = String::new();
        if let Some(p) = err_pipe.as_mut() {
            let _ = p.read_to_string(&mut buf);
        }
        buf
    });
    let deadline = Instant::now() + RESOLVE_TIMEOUT;
    let mut timed_out = false;
    let status_ok = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status.success(),
            Ok(None) => {
                if Instant::now() >= deadline {
                    timed_out = true;
                    let _ = child.kill();
                    let _ = child.wait();
                    break false;
                }
                std::thread::sleep(Duration::from_millis(50));
            }
            Err(_) => break false,
        }
    };
    let stdout = out_thread.join().unwrap_or_default();
    let stderr = err_thread.join().unwrap_or_default();
    AttemptOutcome {
        status_ok,
        stdout,
        stderr,
        timed_out,
    }
}

fn classify(stderr: &str) -> Option<ResolveError> {
    let lower = stderr.to_ascii_lowercase();
    if lower.contains("this video is unavailable")
        || lower.contains("video unavailable")
        || lower.contains("private video")
    {
        Some(ResolveError::Unavailable(crate::redact::redact(
            stderr.trim(),
        )))
    } else if lower.contains("unsupported url") {
        Some(ResolveError::InvalidId(
            "unsupported or malformed URL".to_string(),
        ))
    } else {
        None
    }
}

/// Resolve a canonical watch URL to a transient https stream URL.
/// Serialized by the caller (the daemon reducer is single-threaded).
pub fn resolve_stream_url(canonical: &str) -> Result<String, ResolveError> {
    resolve_stream_url_with(input_video_id(canonical).as_deref(), canonical)
}

fn input_video_id(canonical: &str) -> Option<String> {
    extract_video_id(canonical)
}

fn resolve_stream_url_with(
    video_id: Option<&str>,
    canonical: &str,
) -> Result<String, ResolveError> {
    if let Some(id) = video_id {
        if !is_valid_video_id(id) {
            return Err(ResolveError::InvalidId(format!("invalid video id: {id}")));
        }
    }
    let binary = binary_in_path("yt-dlp").ok_or_else(|| {
        ResolveError::MissingBinary("yt-dlp binary not found on PATH".to_string())
    })?;

    // Primary fast path, then one retry without --no-js-runtimes, plus one
    // extra retry with backoff if both attempts failed on a transient error.
    let mut last_err: Option<ResolveError> = None;
    let mut all_transient = true;
    let mut attempt_idx = 0usize;
    let schedule = [true, false];
    loop {
        let no_js = if attempt_idx < schedule.len() {
            schedule[attempt_idx]
        } else if all_transient && attempt_idx == schedule.len() {
            false
        } else {
            break;
        };
        if last_err.as_ref().is_some_and(ResolveError::retryable) {
            std::thread::sleep(TRANSIENT_RETRY_BACKOFF);
        }
        let args = ytdlp_args(canonical, no_js);
        let outcome = run_attempt(&binary, &args);
        if outcome.timed_out {
            last_err = Some(ResolveError::Timeout);
            attempt_idx += 1;
            continue;
        }
        if let Some(classified) = classify(&outcome.stderr) {
            // Unavailable / invalid will not heal on retry.
            return Err(classified);
        }
        if outcome.status_ok {
            let lines: Vec<&str> = outcome
                .stdout
                .lines()
                .map(|l| l.trim())
                .filter(|l| !l.is_empty())
                .collect();
            if lines.len() == 1 && lines[0].starts_with("https://") {
                return Ok(lines[0].to_string());
            }
        }
        let err = ResolveError::Failed(format!(
            "yt-dlp failed: {}",
            crate::redact::redact(outcome.stderr.trim())
        ));
        if !err.retryable() {
            all_transient = false;
        }
        last_err = Some(err);
        attempt_idx += 1;
    }
    Err(last_err.unwrap_or_else(|| ResolveError::Failed("yt-dlp failed".to_string())))
}

/// Probe duration (seconds) with ffprobe when present; `None` if unavailable or timed out.
pub fn probe_duration_secs(source: &str) -> Option<i64> {
    let ffprobe = binary_in_path("ffprobe")?;
    let mut child = Command::new(&ffprobe)
        .args([
            "-v",
            "error",
            "-show_entries",
            "format=duration",
            "-of",
            "csv=p=0",
            "--",
            source,
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                if !status.success() {
                    return None;
                }
                let mut stdout = String::new();
                if let Some(mut out) = child.stdout.take() {
                    use std::io::Read;
                    let _ = out.read_to_string(&mut stdout);
                }
                return stdout.trim().parse::<f64>().ok().map(|d| d.round() as i64);
            }
            Ok(None) => {
                if std::time::Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    return None;
                }
                std::thread::sleep(std::time::Duration::from_millis(25));
            }
            Err(_) => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn canonicalizes_watch_and_share_urls() {
        assert_eq!(
            canonicalize_url("https://www.youtube.com/watch?v=dQw4w9WgXcQ&t=42s").as_deref(),
            Some("https://music.youtube.com/watch?v=dQw4w9WgXcQ")
        );
        assert_eq!(
            canonicalize_url(
                "https://music.youtube.com/watch?v=dQw4w9WgXcQ&list=RDAMVM60ItHLz5WEA"
            )
            .as_deref(),
            Some("https://music.youtube.com/watch?v=dQw4w9WgXcQ")
        );
        assert_eq!(
            canonicalize_url("https://youtu.be/dQw4w9WgXcQ?si=xyz").as_deref(),
            Some("https://music.youtube.com/watch?v=dQw4w9WgXcQ")
        );
        assert_eq!(
            canonicalize_url("dQw4w9WgXcQ").as_deref(),
            Some("https://music.youtube.com/watch?v=dQw4w9WgXcQ")
        );
        assert_eq!(
            canonicalize_url("https://music.youtube.com/shorts/dQw4w9WgXcQ").as_deref(),
            Some("https://music.youtube.com/watch?v=dQw4w9WgXcQ")
        );
    }

    #[test]
    fn rejects_bare_playlist_and_bad_ids() {
        assert_eq!(
            canonicalize_url(
                "https://music.youtube.com/playlist?list=PLMC9KNkIncKtPzgY-5rmhvj7fax8fdxoj"
            ),
            None
        );
        assert_eq!(
            canonicalize_url("https://music.youtube.com/watch?v=!!!invalid!!!"),
            None
        );
        assert_eq!(canonicalize_url("not a url at all"), None);
        assert_eq!(canonicalize_url("short"), None);
    }

    #[test]
    fn primary_args_match_phase0() {
        let args = ytdlp_args("https://music.youtube.com/watch?v=dQw4w9WgXcQ", true);
        assert_eq!(
            args,
            vec![
                "--ignore-config",
                "--no-js-runtimes",
                "-f",
                "bestaudio",
                "-g",
                "--no-playlist",
                "--no-warnings",
                "--no-progress",
                "--",
                "https://music.youtube.com/watch?v=dQw4w9WgXcQ"
            ]
        );
        let retry = ytdlp_args("https://music.youtube.com/watch?v=dQw4w9WgXcQ", false);
        assert!(!retry.iter().any(|a| a == "--no-js-runtimes"));
    }

    #[test]
    fn transient_errors_are_retryable() {
        let ssl = ResolveError::Failed(
            "yt-dlp failed: ERROR: [youtube] abc: Unable to download API page: [SSL: TLSV1_ALERT_INTERNAL_ERROR] tlsv1 alert internal error".to_string(),
        );
        assert!(ssl.retryable());
        assert!(ResolveError::Timeout.retryable());

        for msg in [
            "tlsv1 alert internal error",
            "SSLError: bad handshake",
            "SSL: CERTIFICATE_VERIFY_FAILED",
            "Connection reset by peer",
            "Request timed out",
            "Temporary failure in name resolution",
            "Network is unreachable",
            "EOF occurred in violation of protocol",
        ] {
            assert!(is_transient_error(msg), "expected transient: {msg}");
            assert!(ResolveError::Failed(msg.to_string()).retryable());
        }

        assert!(!is_transient_error("this video is unavailable"));
        assert!(!ResolveError::Failed("generic exit 1".to_string()).retryable());
        assert!(!ResolveError::Unavailable("gone".to_string()).retryable());
        assert!(!ResolveError::InvalidId("bad".to_string()).retryable());
        assert!(!ResolveError::MissingBinary("no yt-dlp".to_string()).retryable());
    }
}
