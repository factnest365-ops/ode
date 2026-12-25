use std::path::PathBuf;

/// Filesystem layout. Env overrides (used heavily by tests for isolation):
/// `ODE_CONFIG_DIR`, `ODE_STATE_DIR`, `ODE_CACHE_DIR`.
#[derive(Debug, Clone)]
pub struct Paths {
    pub config_dir: PathBuf,
    pub state_dir: PathBuf,
    pub cache_dir: PathBuf,
}

fn env_dir(key: &str, fallback_suffix: &str) -> PathBuf {
    if let Ok(v) = std::env::var(key) {
        if !v.is_empty() {
            return PathBuf::from(v);
        }
    }
    let home = std::env::var("HOME").unwrap_or_else(|_| ".".to_string());
    let mut p = PathBuf::from(home);
    p.push(fallback_suffix);
    p.push("ode");
    p
}

impl Paths {
    pub fn from_env() -> Self {
        Paths {
            config_dir: env_dir("ODE_CONFIG_DIR", ".config"),
            state_dir: env_dir("ODE_STATE_DIR", ".local/state"),
            cache_dir: env_dir("ODE_CACHE_DIR", ".cache"),
        }
    }

    pub fn ensure(&self) -> std::io::Result<()> {
        for d in [&self.config_dir, &self.state_dir, &self.cache_dir] {
            std::fs::create_dir_all(d)?;
            set_private_mode(d, 0o700);
        }
        Ok(())
    }

    pub fn socket_path(&self) -> PathBuf {
        self.state_dir.join("ode.sock")
    }
    pub fn lock_path(&self) -> PathBuf {
        self.state_dir.join("ode.lock")
    }
    pub fn db_path(&self) -> PathBuf {
        self.state_dir.join("ode.db")
    }
    pub fn log_path(&self) -> PathBuf {
        self.state_dir.join("ode.log")
    }
}

/// Restrict a file or directory's POSIX permissions (no-op on non-Unix).
pub fn set_private_mode(path: &std::path::Path, mode: u32) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if let Ok(meta) = std::fs::metadata(path) {
            let mut perms = meta.permissions();
            perms.set_mode(mode);
            let _ = std::fs::set_permissions(path, perms);
        }
    }
    #[cfg(not(unix))]
    {
        let _ = (path, mode);
    }
}

/// Idle auto-exit budget in seconds (default 300). Env: `ODE_IDLE_TIMEOUT_SECS`.
pub fn idle_timeout_secs() -> u64 {
    std::env::var("ODE_IDLE_TIMEOUT_SECS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(300)
}

/// Audio sink selector: `null` (silent test sink) or `coreaudio` (default).
pub fn audio_sink() -> String {
    std::env::var("ODE_AUDIO_SINK").unwrap_or_else(|_| "coreaudio".to_string())
}

/// Format a Unix epoch second as `YYYY-MM-DDTHH:MM:SSZ` (zero external deps).
pub fn format_utc_iso(ts: i64) -> String {
    let secs = ts.rem_euclid(86_400);
    let h = secs / 3600;
    let m = (secs % 3600) / 60;
    let s = secs % 60;
    // Howard Hinnant's civil-from-days algorithm
    let z = ts.div_euclid(86_400) + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let mo = if mp < 10 { mp + 3 } else { mp - 9 };
    let yr = if mo <= 2 { y + 1 } else { y };
    format!("{yr:04}-{mo:02}-{d:02}T{h:02}:{m:02}:{s:02}Z")
}

/// Append a timestamped, redacted line to `<state>/ode.log`, rotating at 5 MB
/// (single `.1` backup, overwritten on rotation).
pub fn append_log(paths: &Paths, line: &str) {
    let _ = paths.ensure();
    let log = paths.log_path();
    if let Ok(meta) = std::fs::metadata(&log) {
        if meta.len() > 5_000_000 {
            let old = paths.state_dir.join("ode.log.1");
            let _ = std::fs::rename(&log, &old);
        }
    }
    let ts = format_utc_iso(crate::types::now_unix());
    use std::io::Write;
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&log)
    {
        let _ = writeln!(f, "{ts} {}", crate::redact::redact(line));
    }
}

/// Read the last `limit` lines from `<state>/ode.log` (works even if `oded` is stopped).
pub fn read_log_tail(paths: &Paths, limit: usize) -> Vec<String> {
    let Ok(content) = std::fs::read_to_string(paths.log_path()) else {
        return Vec::new();
    };
    let all: Vec<&str> = content.lines().collect();
    let start = all.len().saturating_sub(limit.max(1));
    all[start..].iter().map(|s| (*s).to_string()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn env_overrides_win() {
        std::env::set_var("ODE_STATE_DIR", "/tmp/ode-test-state-xyz");
        let p = Paths::from_env();
        assert_eq!(p.state_dir, PathBuf::from("/tmp/ode-test-state-xyz"));
        std::env::remove_var("ODE_STATE_DIR");
    }

    #[test]
    fn formats_utc_iso_epoch() {
        assert_eq!(format_utc_iso(0), "1970-01-01T00:00:00Z");
        assert_eq!(format_utc_iso(1_700_000_000), "2023-11-14T22:13:20Z");
    }
}
