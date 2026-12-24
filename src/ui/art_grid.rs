//! Virtualized Kitty/Ghostty image ID pool for inline album art cards.
//!
//! Assigns dedicated image IDs starting at [`MIN_GRID_ID`] so card thumbnails
//! never collide with the legacy hero artwork ID (`1` or `777`). Tracks active
//! visible slots across scroll/tab changes, triggers redraws only when a slot's
//! URL, rect, or pixel size changes, and returns evicted IDs for `d=I` cleanup.

use crate::ui::kitty_art::kitty_clear_command;
use ratatui::layout::Rect;
use std::collections::{HashMap, HashSet};
use std::io::Write;

/// First image ID reserved for virtualized card thumbnails.
/// Hero artwork uses ID `1` (and legacy code uses `777`).
pub const MIN_GRID_ID: u32 = 100;

/// Legacy hero ID skipped during pool allocation to guarantee zero collision.
const RESERVED_LEGACY_HERO_ID: u32 = 777;

/// Descriptor for a single visible artwork slot on screen.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArtSlot {
    pub key: String,
    pub url: String,
    pub rect: Rect,
    pub size_px: u16,
}

#[derive(Debug, Clone)]
struct PoolEntry {
    id: u32,
    slot: ArtSlot,
}

/// Bounded virtualized pool mapping visible slot keys to stable Kitty image IDs.
pub struct ArtGridPool {
    max_slots: usize,
    next_id: u32,
    free_ids: Vec<u32>,
    active: HashMap<String, PoolEntry>,
}

impl ArtGridPool {
    /// Create a pool holding at most `max_slots` simultaneous decoded images.
    pub fn new(max_slots: usize) -> Self {
        Self {
            max_slots,
            next_id: MIN_GRID_ID,
            free_ids: Vec::new(),
            active: HashMap::new(),
        }
    }

    /// Reconcile active image slots against the currently visible `slots`.
    ///
    /// Returns `(to_draw, to_evict_ids)`:
    /// - `to_draw`: newly visible slots or slots whose `url`, `rect`, or `size_px` changed.
    /// - `to_evict_ids`: image IDs that scrolled off-screen or exceeded `max_slots`.
    pub fn sync_visible(&mut self, slots: &[ArtSlot]) -> (Vec<(u32, ArtSlot)>, Vec<u32>) {
        if self.max_slots == 0 {
            let evicted = self.clear_all();
            return (Vec::new(), evicted);
        }

        // Deduplicate by key while enforcing the max_slots cap.
        let mut seen = HashSet::new();
        let mut visible: Vec<&ArtSlot> = Vec::with_capacity(slots.len().min(self.max_slots));
        for slot in slots {
            if visible.len() >= self.max_slots {
                break;
            }
            if seen.insert(slot.key.as_str()) {
                visible.push(slot);
            }
        }

        // Evict entries that are no longer visible.
        let evicted_keys: Vec<String> = self
            .active
            .keys()
            .filter(|k| !seen.contains(k.as_str()))
            .cloned()
            .collect();
        let mut to_evict = Vec::with_capacity(evicted_keys.len());
        for key in evicted_keys {
            if let Some(entry) = self.active.remove(&key) {
                to_evict.push(entry.id);
                self.free_ids.push(entry.id);
            }
        }

        // Assign stable IDs and detect slots that need redrawing.
        let mut to_draw = Vec::new();
        for slot in visible {
            if let Some(entry) = self.active.get_mut(&slot.key) {
                if entry.slot != *slot {
                    entry.slot = slot.clone();
                    to_draw.push((entry.id, slot.clone()));
                }
            } else {
                let id = self.alloc_id();
                self.active.insert(
                    slot.key.clone(),
                    PoolEntry {
                        id,
                        slot: slot.clone(),
                    },
                );
                to_draw.push((id, slot.clone()));
            }
        }

        (to_draw, to_evict)
    }

    /// Remove every active slot and return all live IDs for `d=I` clearing.
    pub fn clear_all(&mut self) -> Vec<u32> {
        let mut ids: Vec<u32> = self.active.values().map(|e| e.id).collect();
        ids.sort_unstable();
        self.active.clear();
        self.free_ids.clear();
        self.next_id = MIN_GRID_ID;
        ids
    }

    /// Number of currently active image slots in the pool.
    pub fn active_count(&self) -> usize {
        self.active.len()
    }

    /// Look up the assigned Kitty image ID for a visible slot key.
    pub fn id_for(&self, key: &str) -> Option<u32> {
        self.active.get(key).map(|e| e.id)
    }

    fn alloc_id(&mut self) -> u32 {
        if let Some(id) = self.free_ids.pop() {
            return id;
        }
        let mut id = self.next_id;
        if id == RESERVED_LEGACY_HERO_ID {
            id = id.saturating_add(1);
        }
        self.next_id = id.saturating_add(1);
        id
    }
}

/// Emit Kitty `a=d,d=I` clear commands for every evicted image ID in one write.
pub fn emit_slot_clear_commands<W: Write>(w: &mut W, ids: &[u32]) {
    if ids.is_empty() {
        return;
    }
    let mut batch = String::with_capacity(ids.len() * 28);
    for &id in ids {
        batch.push_str(&kitty_clear_command(id));
    }
    let _ = w.write_all(batch.as_bytes());
    let _ = w.flush();
}

#[cfg(test)]
mod tests {
    use super::*;

    fn slot(key: &str, url: &str, x: u16, y: u16) -> ArtSlot {
        ArtSlot {
            key: key.to_string(),
            url: url.to_string(),
            rect: Rect::new(x, y, 6, 3),
            size_px: 128,
        }
    }

    #[test]
    fn assigns_stable_ids_starting_above_hero_range() {
        let mut pool = ArtGridPool::new(8);
        let first = vec![slot("a", "https://example.com/a.jpg", 2, 2)];
        let (draw1, evict1) = pool.sync_visible(&first);
        assert!(evict1.is_empty());
        assert_eq!(draw1.len(), 1);
        let id_a = draw1[0].0;
        assert!(id_a >= MIN_GRID_ID);
        assert_eq!(pool.id_for("a"), Some(id_a));
        assert_eq!(pool.active_count(), 1);

        // Identical frame needs no redraw and keeps the exact same ID.
        let (draw2, evict2) = pool.sync_visible(&first);
        assert!(draw2.is_empty());
        assert!(evict2.is_empty());
        assert_eq!(pool.id_for("a"), Some(id_a));
    }

    #[test]
    fn changed_rect_or_url_triggers_redraw_with_same_id() {
        let mut pool = ArtGridPool::new(8);
        let s1 = vec![slot("card-1", "https://example.com/1.jpg", 2, 4)];
        let (draw1, _) = pool.sync_visible(&s1);
        let id = draw1[0].0;

        // Moved rect triggers redraw with same ID.
        let s2 = vec![slot("card-1", "https://example.com/1.jpg", 2, 8)];
        let (draw2, evict2) = pool.sync_visible(&s2);
        assert!(evict2.is_empty());
        assert_eq!(draw2.len(), 1);
        assert_eq!(draw2[0].0, id);
        assert_eq!(draw2[0].1.rect.y, 8);

        // Changed URL triggers redraw with same ID.
        let s3 = vec![slot("card-1", "https://example.com/2.jpg", 2, 8)];
        let (draw3, evict3) = pool.sync_visible(&s3);
        assert!(evict3.is_empty());
        assert_eq!(draw3.len(), 1);
        assert_eq!(draw3[0].0, id);
        assert_eq!(draw3[0].1.url, "https://example.com/2.jpg");
    }

    #[test]
    fn scrolling_evicts_offscreen_ids() {
        let mut pool = ArtGridPool::new(8);
        let page1 = vec![
            slot("a", "u/a", 0, 0),
            slot("b", "u/b", 0, 4),
            slot("c", "u/c", 0, 8),
        ];
        let (draw1, _) = pool.sync_visible(&page1);
        let id_a = draw1[0].0;
        let id_b = draw1[1].0;
        let id_c = draw1[2].0;

        let page2 = vec![slot("b", "u/b", 0, 0), slot("c", "u/c", 0, 4)];
        let (draw2, evict2) = pool.sync_visible(&page2);
        assert_eq!(evict2, vec![id_a]);
        assert_eq!(pool.id_for("a"), None);
        assert_eq!(pool.id_for("b"), Some(id_b));
        assert_eq!(pool.id_for("c"), Some(id_c));
        assert_eq!(draw2.len(), 2);
        assert_eq!(pool.active_count(), 2);
    }

    #[test]
    fn enforces_max_slots_cap() {
        let mut pool = ArtGridPool::new(2);
        let slots = vec![
            slot("a", "u/a", 0, 0),
            slot("b", "u/b", 0, 4),
            slot("c", "u/c", 0, 8),
        ];
        let (draw, evict) = pool.sync_visible(&slots);
        assert!(evict.is_empty());
        assert_eq!(draw.len(), 2);
        assert_eq!(pool.active_count(), 2);
        assert!(pool.id_for("a").is_some());
        assert!(pool.id_for("b").is_some());
        assert!(pool.id_for("c").is_none());
    }

    #[test]
    fn clear_all_returns_every_live_id_and_emits_d_i_commands() {
        let mut pool = ArtGridPool::new(4);
        let slots = vec![slot("a", "u/a", 0, 0), slot("b", "u/b", 0, 4)];
        let (draw, _) = pool.sync_visible(&slots);
        let mut expected: Vec<u32> = draw.iter().map(|(id, _)| *id).collect();
        expected.sort_unstable();

        let cleared = pool.clear_all();
        assert_eq!(cleared, expected);
        assert_eq!(pool.active_count(), 0);
        assert!(pool.id_for("a").is_none());

        let mut buf = Vec::new();
        emit_slot_clear_commands(&mut buf, &cleared);
        let out = String::from_utf8_lossy(&buf);
        for id in cleared {
            assert!(out.contains(&format!("a=d,d=I,i={id},q=2")));
        }
    }
}
