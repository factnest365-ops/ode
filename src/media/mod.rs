//! Disk-first artwork cache (50 MB LRU cap) and macOS Now Playing / media keys.

use crate::types::stable_hash;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, Receiver};
use std::time::{Duration, SystemTime};

pub const DEFAULT_ART_CACHE_BYTES: u64 = 50 * 1024 * 1024; // 50 MB
pub const MAX_ART_IMAGE_BYTES: u64 = 2 * 1024 * 1024; // 2 MB

pub fn is_ssh_session() -> bool {
    std::env::var_os("SSH_CONNECTION").is_some()
        || std::env::var_os("SSH_CLIENT").is_some()
        || std::env::var_os("SSH_TTY").is_some()
}

pub struct ArtworkCache {
    dir: PathBuf,
    max_bytes: u64,
}

impl ArtworkCache {
    pub fn new(cache_root: &Path, max_bytes: u64) -> Self {
        let dir = cache_root.join("art");
        let _ = std::fs::create_dir_all(&dir);
        ArtworkCache {
            dir,
            max_bytes: max_bytes.max(1024),
        }
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    pub fn path_for(&self, url: &str) -> PathBuf {
        self.dir.join(format!("{}.img", stable_hash(url)))
    }

    pub fn get_cached(&self, url: &str) -> Option<PathBuf> {
        let p = self.path_for(url);
        if p.is_file() {
            Some(p)
        } else {
            None
        }
    }

    pub fn put_bytes(&self, url: &str, bytes: &[u8]) -> Result<PathBuf, String> {
        if bytes.len() as u64 > MAX_ART_IMAGE_BYTES {
            return Err("artwork exceeds 2 MiB safety cap".to_string());
        }
        std::fs::create_dir_all(&self.dir).map_err(|e| format!("create art cache: {e}"))?;
        let path = self.path_for(url);
        std::fs::write(&path, bytes).map_err(|e| format!("write art cache: {e}"))?;
        self.evict_lru();
        Ok(path)
    }

    pub fn fetch_or_get(&self, url: &str) -> Result<PathBuf, String> {
        if is_ssh_session() {
            return Err("artwork disabled over SSH session".to_string());
        }
        if let Some(p) = self.get_cached(url) {
            return Ok(p);
        }
        let agent = ureq::AgentBuilder::new()
            .timeout_connect(Duration::from_secs(5))
            .timeout(Duration::from_secs(10))
            .build();
        let resp = agent
            .get(url)
            .call()
            .map_err(|e| format!("artwork fetch failed: {e}"))?;
        let mut bytes = Vec::new();
        resp.into_reader()
            .take(MAX_ART_IMAGE_BYTES + 1)
            .read_to_end(&mut bytes)
            .map_err(|e| format!("artwork read failed: {e}"))?;
        if bytes.len() as u64 > MAX_ART_IMAGE_BYTES {
            return Err("artwork exceeds 2 MiB safety cap".to_string());
        }
        self.put_bytes(url, &bytes)
    }

    /// Evict oldest-mtime files until total directory size <= `max_bytes`.
    pub fn evict_lru(&self) -> u64 {
        let Ok(entries) = std::fs::read_dir(&self.dir) else {
            return 0;
        };
        let mut files: Vec<(PathBuf, u64, SystemTime)> = Vec::new();
        let mut total = 0u64;
        for e in entries.flatten() {
            let p = e.path();
            if let Ok(meta) = e.metadata() {
                if meta.is_file() {
                    let len = meta.len();
                    let mtime = meta.modified().unwrap_or(SystemTime::UNIX_EPOCH);
                    total += len;
                    files.push((p, len, mtime));
                }
            }
        }
        if total <= self.max_bytes {
            return 0;
        }
        files.sort_by_key(|(_, _, t)| *t);
        let mut evicted = 0u64;
        for (p, len, _) in files {
            if total <= self.max_bytes {
                break;
            }
            if std::fs::remove_file(&p).is_ok() {
                total = total.saturating_sub(len);
                evicted += len;
            }
        }
        evicted
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum MediaKeyEvent {
    Play,
    Pause,
    Toggle,
    Next,
    Previous,
    Stop,
}

/// Graceful wrapper around `souvlaki::MediaControls`. Acts as a safe no-op
/// when `DECK_NO_MEDIA_KEYS=1` or when macOS media controls are unavailable.
pub struct NowPlayingBridge {
    controls: Option<souvlaki::MediaControls>,
    rx: Receiver<MediaKeyEvent>,
}

impl NowPlayingBridge {
    pub fn new() -> Self {
        Self::with_waker(|| {})
    }

    pub fn with_waker<F>(wake: F) -> Self
    where
        F: Fn() + Send + Sync + 'static,
    {
        let (tx, rx) = channel();
        let disabled = std::env::var("DECK_NO_MEDIA_KEYS")
            .map(|v| v == "1" || v.eq_ignore_ascii_case("true"))
            .unwrap_or(false);
        if disabled {
            return NowPlayingBridge { controls: None, rx };
        }
        let cfg = souvlaki::PlatformConfig {
            dbus_name: "deck",
            display_name: "Deck",
            hwnd: None,
        };
        let controls = match souvlaki::MediaControls::new(cfg) {
            Ok(mut c) => {
                let attach = c.attach(move |ev| {
                    let mapped = match ev {
                        souvlaki::MediaControlEvent::Play => Some(MediaKeyEvent::Play),
                        souvlaki::MediaControlEvent::Pause => Some(MediaKeyEvent::Pause),
                        souvlaki::MediaControlEvent::Toggle => Some(MediaKeyEvent::Toggle),
                        souvlaki::MediaControlEvent::Next => Some(MediaKeyEvent::Next),
                        souvlaki::MediaControlEvent::Previous => Some(MediaKeyEvent::Previous),
                        souvlaki::MediaControlEvent::Stop => Some(MediaKeyEvent::Stop),
                        _ => None,
                    };
                    if let Some(m) = mapped {
                        let _ = tx.send(m);
                        wake();
                    }
                });
                if attach.is_ok() {
                    Some(c)
                } else {
                    None
                }
            }
            Err(_) => None,
        };
        NowPlayingBridge { controls, rx }
    }

    pub fn is_active(&self) -> bool {
        self.controls.is_some()
    }

    pub fn update_metadata(
        &mut self,
        title: &str,
        artist: Option<&str>,
        album: Option<&str>,
        duration_secs: Option<u64>,
        cover_url: Option<&str>,
    ) {
        if let Some(c) = &mut self.controls {
            let _ = c.set_metadata(souvlaki::MediaMetadata {
                title: Some(title),
                artist,
                album,
                duration: duration_secs.map(Duration::from_secs),
                cover_url,
            });
        }
    }

    pub fn update_playback(&mut self, playing: bool, pos_secs: Option<f64>) {
        if let Some(c) = &mut self.controls {
            let progress =
                pos_secs.map(|s| souvlaki::MediaPosition(Duration::from_secs_f64(s.max(0.0))));
            let pb = if playing {
                souvlaki::MediaPlayback::Playing { progress }
            } else {
                souvlaki::MediaPlayback::Paused { progress }
            };
            let _ = c.set_playback(pb);
        }
    }

    pub fn try_recv(&self) -> Option<MediaKeyEvent> {
        self.rx.try_recv().ok()
    }
}

impl Default for NowPlayingBridge {
    fn default() -> Self {
        Self::new()
    }
}
