//! Bounded in-RAM transient stream URL TTL cache.
//!
//! Stream URLs expire (~6 h) and embed signed IP/sig parameters. They are
//! NEVER persisted to SQLite or disk and are dropped immediately on exit.

use std::collections::{HashMap, VecDeque};
use std::time::{SystemTime, UNIX_EPOCH};

pub const DEFAULT_CAPACITY: usize = 64;
/// Safety margin subtracted from `expire=` so we never hand out an
/// about-to-expire URL.
pub const EXPIRY_MARGIN_SECS: i64 = 300;
/// Fallback TTL when no `expire=` query parameter is present.
pub const DEFAULT_TTL_SECS: i64 = 3600;

#[derive(Debug, Clone)]
struct CacheEntry {
    url: String,
    expires_at: i64,
}

#[derive(Debug)]
pub struct UrlTtlCache {
    capacity: usize,
    entries: HashMap<String, CacheEntry>,
    order: VecDeque<String>,
}

impl Default for UrlTtlCache {
    fn default() -> Self {
        Self::new(DEFAULT_CAPACITY)
    }
}

impl UrlTtlCache {
    pub fn new(capacity: usize) -> Self {
        UrlTtlCache {
            capacity: capacity.max(1),
            entries: HashMap::new(),
            order: VecDeque::new(),
        }
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn get(&mut self, video_id: &str) -> Option<String> {
        self.get_at(video_id, now_unix())
    }

    pub fn get_at(&mut self, video_id: &str, now: i64) -> Option<String> {
        let entry = self.entries.get(video_id)?;
        if now + EXPIRY_MARGIN_SECS >= entry.expires_at {
            self.entries.remove(video_id);
            self.order.retain(|k| k != video_id);
            return None;
        }
        let url = entry.url.clone();
        self.touch(video_id);
        Some(url)
    }

    pub fn insert(&mut self, video_id: &str, url: String, expires_at: Option<i64>) {
        self.insert_at(video_id, url, expires_at, now_unix());
    }

    pub fn insert_at(&mut self, video_id: &str, url: String, expires_at: Option<i64>, now: i64) {
        let exp = expires_at.unwrap_or(now + DEFAULT_TTL_SECS);
        if now + EXPIRY_MARGIN_SECS >= exp {
            return;
        }
        if self.entries.contains_key(video_id) {
            self.entries.insert(
                video_id.to_string(),
                CacheEntry {
                    url,
                    expires_at: exp,
                },
            );
            self.touch(video_id);
            return;
        }
        while self.entries.len() >= self.capacity {
            if let Some(oldest) = self.order.pop_front() {
                self.entries.remove(&oldest);
            } else {
                break;
            }
        }
        let key = video_id.to_string();
        self.entries.insert(
            key.clone(),
            CacheEntry {
                url,
                expires_at: exp,
            },
        );
        self.order.push_back(key);
    }

    pub fn remove(&mut self, video_id: &str) {
        self.entries.remove(video_id);
        self.order.retain(|k| k != video_id);
    }

    pub fn clear(&mut self) {
        self.entries.clear();
        self.order.clear();
    }

    fn touch(&mut self, video_id: &str) {
        self.order.retain(|k| k != video_id);
        self.order.push_back(video_id.to_string());
    }
}

impl Drop for UrlTtlCache {
    fn drop(&mut self) {
        self.clear();
    }
}

/// Extract integer `expire=<unix>` from a googlevideo stream URL.
pub fn parse_expire_param(url: &str) -> Option<i64> {
    let query = url.split_once('?')?.1;
    let query = query.split('#').next().unwrap_or(query);
    for pair in query.split('&') {
        if let Some(v) = pair.strip_prefix("expire=") {
            return v.parse::<i64>().ok();
        }
    }
    None
}

fn now_unix() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}
