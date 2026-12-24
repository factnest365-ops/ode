//! Bounded LRU disk cache for complete WebM/Opus audio streams.
//!
//! Files live at `<cache_dir>/audio/<key>.webm`. Partial downloads stream to
//! `<key>.<pid>.part` on disk (zero extra RAM buffer) and atomically rename to
//! `<key>.webm` only after the full `Content-Length` is received.
//!
//! Env controls:
//! - `ODE_AUDIO_CACHE=0` disables caching.
//! - `ODE_AUDIO_CACHE_MAX_MB` sets the LRU cap in MiB (default: 256, max: 4096).

use crate::config::Paths;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

const DEFAULT_MAX_MB: u64 = 256;
const MAX_ALLOWED_MB: u64 = 4096;
const MAX_SINGLE_FILE_BYTES: u64 = 24 * 1024 * 1024; // 24 MiB cap per track

pub fn enabled() -> bool {
    !std::env::var("ODE_AUDIO_CACHE")
        .map(|v| v == "0" || v.eq_ignore_ascii_case("false"))
        .unwrap_or(false)
}

pub fn max_bytes() -> u64 {
    let mb = std::env::var("ODE_AUDIO_CACHE_MAX_MB")
        .ok()
        .and_then(|v| v.parse::<u64>().ok())
        .unwrap_or(DEFAULT_MAX_MB)
        .clamp(1, MAX_ALLOWED_MB);
    mb * 1024 * 1024
}

pub fn audio_dir(paths: &Paths) -> PathBuf {
    paths.cache_dir.join("audio")
}

/// Sanitize a cache key (e.g. YouTube video ID) into a safe filename stem.
pub fn safe_key(raw: &str) -> Option<String> {
    let s: String = raw
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
        .collect();
    if s.is_empty() || s.len() > 64 {
        None
    } else {
        Some(s)
    }
}

pub fn entry_path(paths: &Paths, key: &str) -> Option<PathBuf> {
    let k = safe_key(key)?;
    Some(audio_dir(paths).join(format!("{k}.webm")))
}

/// Return the cached local `.webm` file path if present and non-empty.
/// Touches the file mtime on hit so LRU eviction keeps frequently played tracks.
pub fn lookup(paths: &Paths, key: &str) -> Option<PathBuf> {
    if !enabled() {
        return None;
    }
    let p = entry_path(paths, key)?;
    let meta = std::fs::metadata(&p).ok()?;
    if !meta.is_file() || meta.len() == 0 {
        return None;
    }
    touch_mtime(&p);
    Some(p)
}

/// Best-effort mtime bump without extra crates (sets accessed/modified via File::set_modified).
fn touch_mtime(path: &Path) {
    if let Ok(f) = std::fs::OpenOptions::new().write(true).open(path) {
        let _ = f.set_modified(SystemTime::now());
    }
}

/// Atomically persist a complete audio file and enforce the LRU byte cap.
pub fn store_bytes(paths: &Paths, key: &str, bytes: &[u8]) -> io::Result<Option<PathBuf>> {
    if !enabled() || bytes.is_empty() || bytes.len() as u64 > MAX_SINGLE_FILE_BYTES {
        return Ok(None);
    }
    let Some(final_path) = entry_path(paths, key) else {
        return Ok(None);
    };
    let dir = audio_dir(paths);
    std::fs::create_dir_all(&dir)?;
    let tmp_path = dir.join(format!(
        "{}.{}.part",
        safe_key(key).unwrap_or_default(),
        std::process::id()
    ));
    std::fs::write(&tmp_path, bytes)?;
    std::fs::rename(&tmp_path, &final_path)?;
    evict_lru(paths, max_bytes());
    Ok(Some(final_path))
}

/// Create a temp `.part` file for sequential write-through caching.
pub fn start_part_file(paths: &Paths, key: &str) -> Option<(PathBuf, PathBuf, std::fs::File)> {
    if !enabled() {
        return None;
    }
    let k = safe_key(key)?;
    let final_path = audio_dir(paths).join(format!("{k}.webm"));
    if final_path.is_file() {
        return None;
    }
    let dir = audio_dir(paths);
    std::fs::create_dir_all(&dir).ok()?;
    let tmp_path = dir.join(format!("{k}.{}.part", std::process::id()));
    let file = std::fs::File::create(&tmp_path).ok()?;
    Some((tmp_path, final_path, file))
}

/// Commit a completed `.part` file to `.webm` and evict LRU entries over budget.
pub fn commit_part_file(paths: &Paths, tmp_path: &Path, final_path: &Path, total_len: u64) {
    if total_len == 0 || total_len > MAX_SINGLE_FILE_BYTES {
        let _ = std::fs::remove_file(tmp_path);
        return;
    }
    if let Ok(meta) = std::fs::metadata(tmp_path) {
        if meta.len() == total_len {
            let _ = std::fs::rename(tmp_path, final_path);
            evict_lru(paths, max_bytes());
            return;
        }
    }
    let _ = std::fs::remove_file(tmp_path);
}

/// Remove oldest `.webm` files until total directory size fits within `budget`.
/// Also cleans stale `.part` files older than 10 minutes.
pub fn evict_lru(paths: &Paths, budget: u64) -> u64 {
    let dir = audio_dir(paths);
    let Ok(rd) = std::fs::read_dir(&dir) else {
        return 0;
    };
    let mut entries: Vec<(PathBuf, u64, SystemTime)> = Vec::new();
    let mut total: u64 = 0;
    let now = SystemTime::now();
    for ent in rd.flatten() {
        let p = ent.path();
        let Ok(meta) = ent.metadata() else {
            continue;
        };
        if !meta.is_file() {
            continue;
        }
        let mtime = meta.modified().unwrap_or(SystemTime::UNIX_EPOCH);
        let ext = p.extension().and_then(|e| e.to_str()).unwrap_or("");
        if ext == "part" {
            if now.duration_since(mtime).unwrap_or(Duration::ZERO) > Duration::from_secs(600) {
                let _ = std::fs::remove_file(&p);
            }
            continue;
        }
        if ext == "webm" {
            let len = meta.len();
            total = total.saturating_add(len);
            entries.push((p, len, mtime));
        }
    }
    if total <= budget {
        return 0;
    }
    // Oldest first.
    entries.sort_by_key(|(_, _, mtime)| *mtime);
    let mut evicted = 0u64;
    for (p, len, _) in entries {
        if total <= budget {
            break;
        }
        if std::fs::remove_file(&p).is_ok() {
            total = total.saturating_sub(len);
            evicted += 1;
        }
    }
    evicted
}

/// Return `(file_count, total_bytes)` for `status --json`.
pub fn stats(paths: &Paths) -> (usize, u64) {
    let dir = audio_dir(paths);
    let Ok(rd) = std::fs::read_dir(&dir) else {
        return (0, 0);
    };
    let mut count = 0usize;
    let mut total = 0u64;
    for ent in rd.flatten() {
        let p = ent.path();
        if p.extension().and_then(|e| e.to_str()) != Some("webm") {
            continue;
        }
        if let Ok(meta) = ent.metadata() {
            if meta.is_file() {
                count += 1;
                total = total.saturating_add(meta.len());
            }
        }
    }
    (count, total)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, SystemTime};

    fn temp_paths(name: &str) -> Paths {
        let base = std::env::temp_dir().join(format!(
            "ode-audio-cache-test-{}-{}",
            name,
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&base);
        let p = Paths {
            config_dir: base.join("config"),
            state_dir: base.join("state"),
            cache_dir: base.join("cache"),
        };
        p.ensure().unwrap();
        p
    }

    #[test]
    fn safe_key_rejects_traversal() {
        assert_eq!(safe_key("abc-123_XYZ"), Some("abc-123_XYZ".to_string()));
        assert_eq!(safe_key("../etc/passwd"), Some("etcpasswd".to_string()));
        assert_eq!(safe_key("///"), None);
    }

    #[test]
    fn store_lookup_and_lru_eviction() {
        let paths = temp_paths("lru");
        let a = store_bytes(&paths, "trackA", &[1u8; 40]).unwrap().unwrap();
        let b = store_bytes(&paths, "trackB", &[2u8; 40]).unwrap().unwrap();
        let c = store_bytes(&paths, "trackC", &[3u8; 40]).unwrap().unwrap();

        // Force deterministic ages: A oldest, B middle, C newest.
        let now = SystemTime::now();
        std::fs::File::open(&a)
            .and_then(|f| f.set_modified(now - Duration::from_secs(300)))
            .ok();
        // Open write handles to set mtime reliably on macOS.
        for (p, age) in [(&a, 300u64), (&b, 150u64), (&c, 10u64)] {
            std::fs::OpenOptions::new()
                .write(true)
                .open(p)
                .unwrap()
                .set_modified(now - Duration::from_secs(age))
                .unwrap();
        }

        let evicted = evict_lru(&paths, 80);
        assert_eq!(evicted, 1);
        assert!(!a.exists(), "oldest entry trackA should be evicted");
        assert!(b.exists());
        assert!(c.exists());
        let (count, bytes) = stats(&paths);
        assert_eq!(count, 2);
        assert_eq!(bytes, 80);

        let _ = std::fs::remove_dir_all(paths.cache_dir.parent().unwrap());
    }
}
