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

/// Append a redacted line to `<state>/ode.log`, rotating at 5 MB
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
    use std::io::Write;
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&log)
    {
        let _ = writeln!(f, "{}", crate::redact::redact(line));
    }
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
}
