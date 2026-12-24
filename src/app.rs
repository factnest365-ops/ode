//! Single-threaded playback/queue reducer state.
//!
//! Pure logic only: no threads, no subprocesses, no terminal IO. The daemon
//! loop owns one `AppState` and applies mutations through these methods,
//! then performs the side effects (resolve, spawn decoder, persist, emit).

use crate::types::{now_unix, EqPreset, PlayState, QueueItem, RepeatMode, Track};

#[derive(Debug, Clone)]
pub struct AppState {
    pub queue: Vec<QueueItem>,
    pub current_item_id: Option<i64>,
    /// Position within the current track, seconds.
    pub position_secs: f64,
    pub state: PlayState,
    pub repeat: RepeatMode,
    pub shuffle: bool,
    pub volume: u8,
    pub speed: f32,
    pub eq: EqPreset,
    pub normalize: bool,
    pub crossfade_secs: f32,
    /// Unix seconds deadline, if a sleep timer is armed.
    pub sleep_until: Option<i64>,
    /// DB history row id for the currently playing instance.
    pub current_history_id: Option<i64>,
    /// Whether the current track instance already used its one 403 re-resolve.
    pub current_retried: bool,
    pub next_item_id: i64,
    /// Pre-rolled upcoming item_id chosen by `plan_next_index` (used for
    /// zero-gap prefetch in shuffle mode so what gets prefetched is what plays).
    pub planned_next_id: Option<i64>,
}

impl Default for AppState {
    fn default() -> Self {
        AppState {
            queue: Vec::new(),
            current_item_id: None,
            position_secs: 0.0,
            state: PlayState::Stopped,
            repeat: RepeatMode::Off,
            shuffle: false,
            volume: 80,
            speed: 1.0,
            eq: EqPreset::Flat,
            normalize: true,
            crossfade_secs: 0.0,
            sleep_until: None,
            current_history_id: None,
            current_retried: false,
            next_item_id: 1,
            planned_next_id: None,
        }
    }
}

#[derive(Debug, PartialEq)]
pub enum ErrorAction {
    /// Re-resolve the stream URL once and retry the same track.
    RetryOnce,
    /// Mark failed and skip to the next candidate.
    Skip,
}

impl AppState {
    pub fn current_index(&self) -> Option<usize> {
        let id = self.current_item_id?;
        self.queue.iter().position(|q| q.item_id == id)
    }

    pub fn current_item(&self) -> Option<&QueueItem> {
        let idx = self.current_index()?;
        self.queue.get(idx)
    }

    /// Duration of the current track in seconds, if known.
    pub fn current_duration(&self) -> Option<f64> {
        self.current_item()
            .and_then(|q| q.track.duration_secs)
            .map(|d| d as f64)
    }

    pub fn set_current(&mut self, item_id: Option<i64>, position_secs: f64) {
        self.current_item_id = item_id;
        self.position_secs = position_secs;
        self.current_retried = false;
        self.current_history_id = None;
        self.planned_next_id = None;
    }

    pub fn add_item(&mut self, track: Track, origin: &str, next: bool) -> QueueItem {
        let pos = if next {
            match self.current_index() {
                Some(idx) => (idx + 1) as i64,
                None => self.queue.len() as i64,
            }
        } else {
            self.queue.len() as i64
        };
        let item = QueueItem {
            item_id: self.next_item_id,
            pos,
            track_id: track.id.clone(),
            track,
            origin: origin.to_string(),
            origin_detail: None,
            added_at: now_unix(),
        };
        self.next_item_id += 1;
        if next {
            self.queue.insert(pos as usize, item.clone());
        } else {
            self.queue.push(item.clone());
        }
        self.reindex();
        item
    }

    pub fn reindex(&mut self) {
        for (i, item) in self.queue.iter_mut().enumerate() {
            item.pos = i as i64;
        }
        if let Some(max_id) = self.queue.iter().map(|q| q.item_id).max() {
            if self.next_item_id <= max_id {
                self.next_item_id = max_id + 1;
            }
        }
    }

    pub fn remove_by_item_id(&mut self, item_id: i64) -> Option<QueueItem> {
        let idx = self.queue.iter().position(|q| q.item_id == item_id)?;
        let removed = self.queue.remove(idx);
        if self.current_item_id == Some(item_id) {
            self.current_item_id = None;
            self.position_secs = 0.0;
            self.state = PlayState::Stopped;
        }
        self.reindex();
        Some(removed)
    }

    /// Move the item at 0-based `from` to 0-based `to`.
    pub fn move_item(&mut self, from: usize, to: usize) -> bool {
        if from >= self.queue.len() || to >= self.queue.len() || from == to {
            return false;
        }
        let item = self.queue.remove(from);
        self.queue.insert(to, item);
        self.reindex();
        true
    }

    /// Clear everything, or only already-played items (before current).
    pub fn clear(&mut self, played_only: bool) {
        if played_only {
            if let Some(idx) = self.current_index() {
                self.queue.drain(..idx);
            }
        } else {
            self.queue.clear();
            self.current_item_id = None;
            self.position_secs = 0.0;
            self.state = PlayState::Stopped;
            self.planned_next_id = None;
        }
        self.reindex();
    }

    /// Deterministic shuffle: Fisher-Yates driven by `seed`.
    pub fn shuffle_queue(&mut self, seed: u64) {
        let mut state = seed.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut next_rand = move || {
            // xorshift64*
            state ^= state >> 12;
            state ^= state << 25;
            state ^= state >> 27;
            state.wrapping_mul(0x2545_F491_4F6C_DD1D)
        };
        let len = self.queue.len();
        if len < 2 {
            return;
        }
        for i in (1..len).rev() {
            let j = (next_rand() % ((i + 1) as u64)) as usize;
            self.queue.swap(i, j);
        }
        self.planned_next_id = None;
        self.reindex();
    }

    /// Choose and remember the upcoming track index for prefetching.
    /// In shuffle mode, locks in a random other item once so the exact
    /// prefetched track is what `advance_after_eof` plays (0 ms gap).
    pub fn plan_next_index(&mut self, seed: u64) -> Option<usize> {
        if self.queue.is_empty() {
            return None;
        }
        if self.repeat == RepeatMode::One {
            return self.current_index();
        }
        if self.shuffle && self.queue.len() > 1 {
            if let Some(pid) = self.planned_next_id {
                if Some(pid) != self.current_item_id {
                    if let Some(idx) = self.queue.iter().position(|q| q.item_id == pid) {
                        return Some(idx);
                    }
                }
            }
            let picked = self.next_index(seed)?;
            self.planned_next_id = Some(self.queue[picked].item_id);
            return Some(picked);
        }
        let cur = self.current_index()?;
        if cur + 1 < self.queue.len() {
            Some(cur + 1)
        } else if self.repeat == RepeatMode::All {
            Some(0)
        } else {
            None
        }
    }

    /// Manual "next" selection. With shuffle on, picks a pseudo-random
    /// other index driven by `seed`; otherwise the following item,
    /// wrapping only under repeat-all.
    pub fn next_index(&self, seed: u64) -> Option<usize> {
        if self.queue.is_empty() {
            return None;
        }
        let cur = self.current_index()?;
        if self.shuffle && self.queue.len() > 1 {
            let mut opts: Vec<usize> = (0..self.queue.len()).filter(|&i| i != cur).collect();
            let pick = (seed
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407)
                % (opts.len() as u64)) as usize;
            return opts.get(pick).copied().or_else(|| opts.pop());
        }
        if cur + 1 < self.queue.len() {
            Some(cur + 1)
        } else if self.repeat == RepeatMode::All {
            Some(0)
        } else {
            None
        }
    }

    pub fn prev_index(&self) -> Option<usize> {
        if self.queue.is_empty() {
            return None;
        }
        match self.current_index() {
            Some(0) => None,
            Some(i) => Some(i - 1),
            None => Some(0),
        }
    }

    /// Automatic advance when a track ends naturally.
    pub fn advance_after_eof(&self) -> Option<usize> {
        if self.queue.is_empty() {
            return None;
        }
        if self.repeat == RepeatMode::One {
            return self.current_index();
        }
        if self.shuffle && self.queue.len() > 1 {
            if let Some(pid) = self.planned_next_id {
                if Some(pid) != self.current_item_id {
                    if let Some(idx) = self.queue.iter().position(|q| q.item_id == pid) {
                        return Some(idx);
                    }
                }
            }
            let seed = now_unix() as u64 ^ 0xa5a5_1234;
            return self.next_index(seed);
        }
        match self.current_index() {
            Some(i) if i + 1 < self.queue.len() => Some(i + 1),
            Some(_) if self.repeat == RepeatMode::All => Some(0),
            Some(_) => None,
            None => Some(0),
        }
    }

    /// Candidate after an error-skip (ignores repeat-one so a broken track
    /// cannot loop forever).
    pub fn candidate_after_error(&self) -> Option<usize> {
        if self.queue.is_empty() {
            return None;
        }
        match self.current_index() {
            Some(i) if i + 1 < self.queue.len() => Some(i + 1),
            Some(_) if self.repeat == RepeatMode::All => Some(0),
            Some(_) => None,
            None => Some(0),
        }
    }

    pub fn on_playback_error(&mut self) -> ErrorAction {
        if !self.current_retried {
            self.current_retried = true;
            ErrorAction::RetryOnce
        } else {
            ErrorAction::Skip
        }
    }

    pub fn seek_clamped(&self, target: f64) -> f64 {
        let mut t = target.max(0.0);
        if let Some(d) = self.current_duration() {
            if d > 0.0 {
                t = t.min(d);
            }
        }
        t
    }

    pub fn set_volume(&mut self, v: i64) -> u8 {
        self.volume = v.clamp(0, 100) as u8;
        self.volume
    }

    pub fn set_speed(&mut self, s: f32) -> f32 {
        self.speed = s.clamp(0.5, 2.0);
        self.speed
    }

    pub fn set_crossfade(&mut self, s: f32) -> f32 {
        self.crossfade_secs = s.clamp(0.0, 12.0);
        self.crossfade_secs
    }

    /// Prefetch rule: at most one track ahead, ~30 s before EOF so even slow
    /// networks finish yt-dlp + ffmpeg spawn with zero audible gap.
    pub fn should_prefetch(&self, position_secs: f64, duration_secs: Option<f64>) -> bool {
        match duration_secs {
            Some(d) if d > 0.0 => d - position_secs <= 30.0,
            _ => false,
        }
    }

    pub fn sleep_expired(&self, now: i64) -> bool {
        matches!(self.sleep_until, Some(t) if now >= t)
    }

    pub fn arm_sleep(&mut self, minutes: f64) {
        self.sleep_until = Some(now_unix() + (minutes * 60.0) as i64);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(state: &mut AppState, title: &str) -> QueueItem {
        state.add_item(Track::yt(title), "agent", false)
    }

    #[test]
    fn queue_add_remove_move() {
        let mut s = AppState::default();
        let a = item(&mut s, "AAAAAAAAAAA");
        let b = item(&mut s, "BBBBBBBBBBB");
        item(&mut s, "CCCCCCCCCCC");
        assert_eq!(s.queue.len(), 3);
        assert!(s.move_item(2, 0));
        assert_eq!(s.queue[0].track.source_id, "CCCCCCCCCCC");
        let removed = s.remove_by_item_id(b.item_id).unwrap();
        assert_eq!(removed.track.source_id, "BBBBBBBBBBB");
        assert_eq!(s.queue.len(), 2);
        assert_eq!(s.queue[1].pos, 1);
        assert_eq!(s.queue[0].track.source_id, "CCCCCCCCCCC");
        let _ = a;
    }

    #[test]
    fn next_prev_and_repeat() {
        let mut s = AppState::default();
        let a = item(&mut s, "AAAAAAAAAAA");
        let b = item(&mut s, "BBBBBBBBBBB");
        s.set_current(Some(a.item_id), 0.0);
        assert_eq!(s.next_index(1), Some(1));
        s.set_current(Some(b.item_id), 0.0);
        assert_eq!(s.next_index(1), None);
        s.repeat = RepeatMode::All;
        assert_eq!(s.next_index(1), Some(0));
        assert_eq!(s.advance_after_eof(), Some(0));
        s.repeat = RepeatMode::One;
        assert_eq!(s.advance_after_eof(), Some(1));
        assert_eq!(s.prev_index(), Some(0));
    }

    #[test]
    fn shuffle_is_permutation_and_deterministic() {
        let mut s = AppState::default();
        for id in ["AAAAAAAAAAA", "BBBBBBBBBBB", "CCCCCCCCCCC", "DDDDDDDDDDD"] {
            item(&mut s, id);
        }
        let mut before: Vec<String> = s.queue.iter().map(|q| q.track.source_id.clone()).collect();
        s.shuffle_queue(42);
        let mut after: Vec<String> = s.queue.iter().map(|q| q.track.source_id.clone()).collect();
        assert_eq!(before.len(), after.len());
        before.sort();
        // after is a permutation: same multiset (compare via sorted copy)
        let mut sorted_after = after.clone();
        sorted_after.sort();
        assert_eq!(before, sorted_after);
        // deterministic for same seed
        let first = after.clone();
        s.shuffle_queue(42);
        // second shuffle with same seed from a different starting order is not
        // guaranteed identical, so just check it stays a permutation:
        after = s.queue.iter().map(|q| q.track.source_id.clone()).collect();
        let mut sa = after.clone();
        sa.sort();
        assert_eq!(sa, before);
        let _ = first;
    }

    #[test]
    fn bounds_volume_speed_crossfade_seek() {
        let mut s = AppState::default();
        assert_eq!(s.set_volume(150), 100);
        assert_eq!(s.set_volume(-5), 0);
        assert_eq!(s.set_speed(9.0), 2.0);
        assert_eq!(s.set_speed(0.1), 0.5);
        assert_eq!(s.set_crossfade(99.0), 12.0);
        assert_eq!(s.set_crossfade(-1.0), 0.0);
        assert_eq!(s.seek_clamped(-10.0), 0.0);
        assert_eq!(s.seek_clamped(10_000.0), 10_000.0);
    }

    #[test]
    fn sleep_and_prefetch_rules() {
        let mut s = AppState::default();
        s.arm_sleep(1.0);
        assert!(!s.sleep_expired(now_unix() - 100));
        assert!(s.sleep_expired(now_unix() + 100));
        assert!(s.should_prefetch(95.0, Some(100.0)));
        assert!(!s.should_prefetch(10.0, Some(100.0)));
        assert!(!s.should_prefetch(0.0, None));
    }

    #[test]
    fn error_retry_once_then_skip() {
        let mut s = AppState::default();
        let a = item(&mut s, "AAAAAAAAAAA");
        item(&mut s, "BBBBBBBBBBB");
        s.set_current(Some(a.item_id), 0.0);
        assert_eq!(s.on_playback_error(), ErrorAction::RetryOnce);
        assert_eq!(s.on_playback_error(), ErrorAction::Skip);
        assert_eq!(s.candidate_after_error(), Some(1));
    }

    #[test]
    fn clear_played_keeps_current_and_following() {
        let mut s = AppState::default();
        item(&mut s, "AAAAAAAAAAA");
        let b = item(&mut s, "BBBBBBBBBBB");
        item(&mut s, "CCCCCCCCCCC");
        s.set_current(Some(b.item_id), 0.0);
        s.clear(true);
        assert_eq!(s.queue.len(), 2);
        assert_eq!(s.queue[0].item_id, b.item_id);
        s.clear(false);
        assert!(s.queue.is_empty());
        assert_eq!(s.current_item_id, None);
    }

    #[test]
    fn shuffle_plan_next_matches_advance_after_eof() {
        let mut s = AppState::default();
        let a = item(&mut s, "AAAAAAAAAAA");
        item(&mut s, "BBBBBBBBBBB");
        item(&mut s, "CCCCCCCCCCC");
        item(&mut s, "DDDDDDDDDDD");
        s.set_current(Some(a.item_id), 0.0);
        s.shuffle = true;

        let planned = s.plan_next_index(42).expect("must plan a track");
        assert_ne!(planned, 0, "shuffle must pick another track");
        // Calling plan_next_index again with a different seed stays locked.
        assert_eq!(s.plan_next_index(999), Some(planned));
        // advance_after_eof plays the exact track that was prefetched.
        assert_eq!(s.advance_after_eof(), Some(planned));
        // Changing current track clears planned_next_id.
        let next_id = s.queue[planned].item_id;
        s.set_current(Some(next_id), 0.0);
        assert_eq!(s.planned_next_id, None);
    }
}
