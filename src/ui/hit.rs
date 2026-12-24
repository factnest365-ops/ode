//! Single-source-of-truth mouse hit map populated directly by `views::render_with_hits`.
//!
//! Zero hardcoded coordinates: every clickable element registers the exact `Rect`
//! it drew, and lookups scan in reverse draw order so overlays win automatically.

use crate::ui::state::{ActiveTab, RightTab};
use ratatui::layout::Rect;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HitTarget {
    ToggleSidebar,
    FocusSearch,
    ToggleRightPanel,
    ToggleFullscreen,
    ToggleMini,
    ToggleEq,
    EqPreset(usize),
    NavTab(ActiveTab),
    Playlist(i64),
    NewPlaylist,
    PlaylistPlayAll,
    PlaylistTrackRow(usize),
    RightTab(RightTab),
    MoodChip(usize),
    ShelfCard { shelf: usize, item: usize },
    SearchFilter(usize),
    QueueRow(usize),
    ForYouRow(usize),
    BrowseRow(usize),
    LibraryRow(usize),
    SeekBar,
    Prev,
    Toggle,
    Next,
    Like,
    Dislike,
    Shuffle,
    Repeat,
    Volume,
    PaletteRow(usize),
    OverlayClose,
}

#[derive(Debug, Clone, Copy)]
pub struct HitRegion {
    pub rect: Rect,
    pub target: HitTarget,
}

#[derive(Debug, Default, Clone)]
pub struct HitMap {
    regions: Vec<HitRegion>,
}

impl HitMap {
    pub fn new() -> Self {
        Self {
            regions: Vec::with_capacity(64),
        }
    }

    pub fn clear(&mut self) {
        self.regions.clear();
    }

    pub fn push(&mut self, rect: Rect, target: HitTarget) {
        if rect.width > 0 && rect.height > 0 {
            self.regions.push(HitRegion { rect, target });
        }
    }

    pub fn hit(&self, col: u16, row: u16) -> Option<(Rect, HitTarget)> {
        self.regions.iter().rev().find_map(|r| {
            if col >= r.rect.x
                && col < r.rect.x + r.rect.width
                && row >= r.rect.y
                && row < r.rect.y + r.rect.height
            {
                Some((r.rect, r.target))
            } else {
                None
            }
        })
    }

    pub fn find(&self, target: HitTarget) -> Option<Rect> {
        self.regions
            .iter()
            .rev()
            .find(|r| r.target == target)
            .map(|r| r.rect)
    }

    pub fn len(&self) -> usize {
        self.regions.len()
    }

    pub fn is_empty(&self) -> bool {
        self.regions.is_empty()
    }
}
