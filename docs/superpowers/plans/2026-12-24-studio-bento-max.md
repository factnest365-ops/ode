# Ode v3 Studio Bento Max Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Transform `ode`'s TUI and recommendation layer into a rich, animated, mouse-first Spotify/YT Music Studio Bento experience in native Ghostty with zero sidebar art, inline card thumbnails, 60%+ hero Now Playing art, a live music-reactive waveform, empty session queues, and a hybrid YT Music bootstrap -> Ode local taste takeover engine.

**Architecture:** Keep the existing Rust daemon, audio engines (`opus_native` + `ffmpeg` fallback), SQLite store, `SafetyGate`, and CLI JSON envelope intact. Add four cleanly bounded modules: `src/player/envelope.rs` (lock-free 12-band RMS envelope), `src/ytmusic/{home,explore}.rs` + `src/taste/distill.rs` (YT Music bootstrap + local takeover), `src/ui/{fx,art_grid}.rs` (`tachyonfx` shaders + virtualized Kitty/Ghostty image ID pool), and split screen views under `src/ui/views/` with complete `HitMap` mouse handling.

**Tech Stack:** Rust 2021, `ratatui 0.29`, `crossterm 0.28`, `tachyonfx` (pure Rust buffer FX), `rusqlite 0.31`, `ureq 2`, Kitty Graphics Protocol (`t=f` zero-copy on native Ghostty, `t=d` inline fallback on Herdr/Orca).

**Spec:** [docs/superpowers/specs/2026-12-24-studio-bento-max-design.md](../specs/2026-12-24-studio-bento-max-design.md)

## Global Constraints

- Single tiny native Rust binary (`opt-level = "s"`, `lto = true`, `strip = true`).
- NO `tokio`, NO Electron/WebView/Node/Python, NO MCP server, NO FFT/DSP visualizer sidecar.
- Combined playing + UI open RSS budget: `<= 68 MB` on macOS (`ps` / `footprint`).
- Zero expiring stream URLs persisted to disk.
- Cookie-auth YT Music reads remain rate-limited (`<= 1 req/s` + jitter + backoff + circuit breaker).
- Real YT Music writes stay SafetyGate-protected (exit `4`).
- Zero album art in the left sidebar. Cover art lives on the **left side of every card** and as a **>= 60% hero** in Now Playing.
- Fresh `ode` TUI session starts with an **empty session queue** and hidden right rail.
- Every task passes `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`, and `cargo test`.
- Product pillars (record in `AGENTS.md` in Task 1): Beauty/Design, Fun, Max Memory Efficiency, Max Productivity.

---

## File Map

| File | Responsibility |
| --- | --- |
| `AGENTS.md` | Add the 4 product pillars and reconcile `opus_native` / `ffmpeg` docs |
| `Cargo.toml` | Add `tachyonfx` dependency |
| `src/player/envelope.rs` (new) | Fixed-size lock-free 12-band + RMS audio energy snapshot (`< 64 KB`, zero sidecar) |
| `src/player/mod.rs` | Export `envelope` module |
| `src/ytmusic/home.rs` (new) | `FEmusic_home` client + typed `HomeShelf` / `ShelfKind` / `ShelfCard` parser |
| `src/ytmusic/explore.rs` (new) | `FEmusic_explore` client + niche-viral query biasing |
| `src/ytmusic/mod.rs` | Export `home`, `explore`, and expose `browse_home` / `browse_explore` |
| `src/taste/distill.rs` (new) | YT Music bootstrap ingestion + `TasteMode` (`Cold` / `Warm` / `Owned`) handoff & shelf re-ranker |
| `src/taste/mod.rs` | Export `distill` module |
| `src/ui/fx.rs` (new) | `tachyonfx` startup reveal (~0.9s skippable), tab transitions, click pulse, cover accent RGB extractor |
| `src/ui/art_grid.rs` (new) | Virtualized Kitty/Ghostty image ID pool (`t=f` Ghostty, `t=d` Herdr fallback, `d=I` eviction) |
| `src/ui/views/{home,now_playing,footer}.rs` (new) | Focused view modules split out of `src/ui/views.rs` |
| `src/ui/state.rs` | Add `session_started_empty`, `HomeShelf` list, `SearchFilterChip`, `audio_bands`, `accent_rgb`, `intro_active` |
| `src/ui/hit.rs` | Add `HitTarget` variants for shelf cards, mood chips, search filter chips, shelf scroll arrows |
| `src/ui/mod.rs` | Wire startup FX, empty-session launch, 30 fps playing / 0 fps idle wave tick, full mouse click + wheel |
| `tests/studio_bento_tests.rs` (new) | Integration tests for session-empty queue, radio seeding, Search playlist chip, `HitMap` coverage |

---

### Task 1: Record 4 Pillars & Add `tachyonfx` + `src/player/envelope.rs`

**Files:**
- Modify: `AGENTS.md`
- Modify: `Cargo.toml`
- Create: `src/player/envelope.rs`
- Modify: `src/player/mod.rs`

**Interfaces:**
- Produces:
  - `pub const ENVELOPE_BANDS: usize = 12;`
  - `pub struct AudioEnvelope { pub rms: f32, pub bands: [f32; ENVELOPE_BANDS], pub active: bool }`
  - `pub struct EnvelopeMeter` (`Clone`, `Default`, `push_pcm_i16(&self, samples: &[i16], channels: usize)`, `snapshot(&self) -> AudioEnvelope`, `clear(&self)`)
  - `pub fn render_wave_bars(bands: &[f32; ENVELOPE_BANDS], active: bool) -> String`

- [ ] **Step 1: Write failing unit tests inside `src/player/envelope.rs`**

```rust
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn silence_produces_zero_envelope() {
        let meter = EnvelopeMeter::default();
        let silence = vec![0_i16; 2048];
        meter.push_pcm_i16(&silence, 2);
        let snap = meter.snapshot();
        assert_eq!(snap.rms, 0.0);
        assert!(snap.bands.iter().all(|&b| b == 0.0));
        assert!(!snap.active);
    }

    #[test]
    fn loud_pcm_produces_clamped_active_bands() {
        let meter = EnvelopeMeter::default();
        let loud: Vec<i16> = (0..2048)
            .map(|i| if i % 16 < 8 { 24_000 } else { -24_000 })
            .collect();
        meter.push_pcm_i16(&loud, 2);
        let snap = meter.snapshot();
        assert!(snap.active);
        assert!(snap.rms > 0.4 && snap.rms <= 1.0);
        assert!(snap.bands.iter().all(|&b| (0.0..=1.0).contains(&b)));
    }

    #[test]
    fn wave_bars_match_band_count_and_freeze_when_inactive() {
        let bands = [0.0, 0.2, 0.5, 0.8, 1.0, 0.6, 0.3, 0.1, 0.4, 0.7, 0.2, 0.0];
        let active = render_wave_bars(&bands, true);
        let idle = render_wave_bars(&bands, false);
        assert_eq!(active.chars().count(), ENVELOPE_BANDS);
        assert_eq!(idle.chars().count(), ENVELOPE_BANDS);
        assert!(idle.chars().all(|c| c == '▁'));
    }
}
```

- [ ] **Step 2: Run test to verify it fails**

Run: `cargo test player::envelope`
Expected: FAIL (module not wired yet)

- [ ] **Step 3: Implement `src/player/envelope.rs` (atomics only, zero heap allocs on audio thread)**

Use `std::sync::atomic::{AtomicBool, AtomicU32, Ordering}` storing `f32::to_bits` / `f32::from_bits` for `rms` and each of the 12 energy bands (simple frame-bucketed absolute amplitude with lightweight smoothing, zero FFT sidecar). Wire `pub mod envelope;` into `src/player/mod.rs`. Add `tachyonfx = "0.14"` (or latest compatible with `ratatui 0.29`) to `Cargo.toml`. Update `AGENTS.md` with the 4 Product Pillars and reconcile audio backend prose (`opus_native` primary + `ffmpeg` fallback).

- [ ] **Step 4: Run verification**

Run: `cargo fmt --check && cargo clippy --all-targets -- -D warnings && cargo test player::envelope`
Expected: PASS

- [ ] **Step 5: Commit**

```bash
git add AGENTS.md Cargo.toml Cargo.lock src/player/envelope.rs src/player/mod.rs
git commit -m "feat(player): add lock-free 12-band audio envelope and record 4 product pillars"
```

---

### Task 2: YT Music Home & Explore Parsers (`src/ytmusic/home.rs`, `src/ytmusic/explore.rs`)

**Files:**
- Create: `src/ytmusic/home.rs`
- Create: `src/ytmusic/explore.rs`
- Modify: `src/ytmusic/mod.rs`

**Interfaces:**
- Produces:
  - `pub enum ShelfKind { ListenAgain, Mixes, MusicVideos, Albums, Playlists, Shows, CoversRemixes, Trending, Other }`
  - `pub enum CardKind { Track, Video, Album, Playlist, Show, Artist }`
  - `pub struct ShelfCard { pub id: String, pub title: String, pub subtitle: String, pub artwork_url: Option<String>, pub kind: CardKind, pub browse_id: Option<String>, pub video_id: Option<String> }`
  - `pub struct HomeShelf { pub title: String, pub kind: ShelfKind, pub items: Vec<ShelfCard> }`
  - `pub fn classify_shelf_title(title: &str) -> ShelfKind`
  - `pub fn parse_home_shelves(root: &Value) -> Vec<HomeShelf>`
  - `pub fn parse_explore_shelves(root: &Value) -> Vec<HomeShelf>`
  - `pub fn build_niche_explore_queries(top_artists: &[String], mood: Option<&str>) -> Vec<String>`
  - `InnerTubeClient::browse_home(&self) -> Result<Vec<HomeShelf>, YtError>`
  - `InnerTubeClient::browse_explore(&self) -> Result<Vec<HomeShelf>, YtError>`

- [ ] **Step 1: Write failing fixture unit tests in `src/ytmusic/home.rs` and `src/ytmusic/explore.rs`**

Cover:
- `classify_shelf_title` mapping: `"Listen again"` -> `ListenAgain`, `"Mixed for you"` -> `Mixes`, `"Music videos"` -> `MusicVideos`, `"Albums for you"` -> `Albums`, `"Recommended playlists"` -> `Playlists`, `"Podcasts"` / `"Shows"` -> `Shows`, `"Covers & remixes"` -> `CoversRemixes`.
- `parse_home_shelves` extracting `musicCarouselShelfRenderer` items (`musicTwoRowItemRenderer` and `musicResponsiveListItemRenderer`) with `artwork_url`, `video_id`, and `browse_id`, skipping empty shelves.
- `build_niche_explore_queries` combining top artists + optional mood into bounded (`<= 4`) niche-viral queries without duplicates.

- [ ] **Step 2: Run tests to verify they fail**

Run: `cargo test ytmusic::home ytmusic::explore`
Expected: FAIL

- [ ] **Step 3: Implement `src/ytmusic/home.rs`, `src/ytmusic/explore.rs`, and wire `browse_home` / `browse_explore` on `InnerTubeClient`**

Reuse existing `InnerTubeClient::post_json("browse", body, auth)` and `parse::best_thumbnail` helpers so zero HTTP/auth/rate-limit logic is duplicated.

- [ ] **Step 4: Run verification**

Run: `cargo fmt --check && cargo clippy --all-targets -- -D warnings && cargo test ytmusic::`
Expected: PASS

- [ ] **Step 5: Commit**

```bash
git add src/ytmusic/home.rs src/ytmusic/explore.rs src/ytmusic/mod.rs
git commit -m "feat(ytmusic): add FEmusic_home and FEmusic_explore shelf parsers and niche queries"
```

---

### Task 3: Hybrid Recommendation Handoff (`src/taste/distill.rs`)

**Files:**
- Create: `src/taste/distill.rs`
- Modify: `src/taste/mod.rs`

**Interfaces:**
- Consumes: `HomeShelf`, `ShelfCard`, `ShelfKind` from `crate::ytmusic::home`; `SignalKind`, `TasteEngine` from `crate::taste`.
- Produces:
  - `pub const WARM_EVENT_THRESHOLD: i64 = 25;`
  - `pub const OWNED_EVENT_THRESHOLD: i64 = 100;`
  - `pub enum TasteMode { Cold, Warm, Owned }`
  - `pub fn decide_taste_mode(local_events: i64, online: bool) -> TasteMode`
  - `pub fn ingest_shelf_bootstrap(conn: &Connection, shelves: &[HomeShelf], ts: i64) -> Result<usize, String>`
  - `pub fn rank_shelf_cards(cards: &[ShelfCard], artist_scores: &HashMap<String, f64>, mode: TasteMode) -> Vec<ShelfCard>`

- [ ] **Step 1: Write failing unit tests in `src/taste/distill.rs`**

Cover:
- `decide_taste_mode(0, true) == Cold`, `decide_taste_mode(40, true) == Warm`, `decide_taste_mode(120, true) == Owned`, `decide_taste_mode(0, false) == Owned`.
- `rank_shelf_cards` in `Cold` preserves YT Music order.
- `rank_shelf_cards` in `Owned` promotes high-affinity artists and demotes negatively scored (skipped/disliked) artists while preserving diversity (no duplicate IDs).
- `ingest_shelf_bootstrap` records bootstrap items idempotently into existing SQLite tables without blowing past `MAX_TASTE_EVENTS`.

- [ ] **Step 2: Run tests to verify they fail**

Run: `cargo test taste::distill`
Expected: FAIL

- [ ] **Step 3: Implement `src/taste/distill.rs` and export from `src/taste/mod.rs`**

Keep pure functions testable in-memory with `Connection::open_in_memory()`. Zero LLM, zero server, zero extra tables beyond existing `taste_events` / `taste_affinities`.

- [ ] **Step 4: Run verification**

Run: `cargo fmt --check && cargo clippy --all-targets -- -D warnings && cargo test taste::`
Expected: PASS

- [ ] **Step 5: Commit**

```bash
git add src/taste/distill.rs src/taste/mod.rs
git commit -m "feat(taste): add YT Music bootstrap ingestion and cold-to-owned local handoff"
```

---

### Task 4: Virtualized Kitty/Ghostty Art Grid & FX Engine (`src/ui/art_grid.rs`, `src/ui/fx.rs`)

**Files:**
- Create: `src/ui/art_grid.rs`
- Create: `src/ui/fx.rs`
- Modify: `src/ui/mod.rs` (module declarations)

**Interfaces:**
- Consumes: `crate::ui::kitty_art::{preferred_transmit_mode, TransmitMode, kitty_clear_command, kitty_draw_command, kitty_draw_inline_command}`.
- Produces:
  - `pub struct ArtSlot { pub key: String, pub url: String, pub rect: Rect, pub size_px: u16 }`
  - `pub struct ArtGridPool { ... }` with:
    - `pub fn new(max_slots: usize) -> Self`
    - `pub fn sync_visible(&mut self, slots: &[ArtSlot]) -> (Vec<(u32, ArtSlot)>, Vec<u32>)` (returns `(to_draw, to_evict_ids)`)
    - `pub fn clear_all(&mut self) -> Vec<u32>`
    - `pub fn active_count(&self) -> usize`
  - `pub struct StudioFx { ... }` with:
    - `pub fn new_with_intro() -> Self`
    - `pub fn skip_intro(&mut self)`
    - `pub fn intro_active(&self) -> bool`
    - `pub fn trigger_tab_transition(&mut self)`
    - `pub fn trigger_pulse(&mut self, rect: Rect)`
    - `pub fn process(&mut self, elapsed: Duration, buf: &mut Buffer, area: Rect)`
  - `pub fn extract_accent_rgb(rgb_bytes: &[u8]) -> (u8, u8, u8)`

- [ ] **Step 1: Write failing unit tests in `src/ui/art_grid.rs` and `src/ui/fx.rs`**

Cover:
- `ArtGridPool::sync_visible` assigns stable IDs for visible keys, evicts off-screen keys with their exact IDs when scrolling, never exceeds `max_slots`, and `clear_all` returns every live ID.
- `StudioFx::new_with_intro` starts `intro_active() == true`, `skip_intro()` flips it to `false` immediately, and processing past `950ms` finishes the intro cleanly.
- `extract_accent_rgb` returns a vibrant non-black RGB tuple for colorful pixels and a calm fallback teal/slate for empty or near-black input.

- [ ] **Step 2: Run tests to verify they fail**

Run: `cargo test ui::art_grid ui::fx`
Expected: FAIL

- [ ] **Step 3: Implement `src/ui/art_grid.rs` and `src/ui/fx.rs`**

Use `tachyonfx` effects (`fx::dissolve`, `fx::fade_from_fg`, `fx::sweep_in`) on `ratatui::buffer::Buffer`. Zero base64 inline copies when `TransmitMode::LocalFile` (native Ghostty).

- [ ] **Step 4: Run verification**

Run: `cargo fmt --check && cargo clippy --all-targets -- -D warnings && cargo test ui::art_grid ui::fx`
Expected: PASS

- [ ] **Step 5: Commit**

```bash
git add src/ui/art_grid.rs src/ui/fx.rs src/ui/mod.rs
git commit -m "feat(ui): add virtualized Kitty/Ghostty art grid pool and tachyonfx engine"
```

---

### Task 5: Studio Bento Views, Empty Session Queue, 60%+ Hero Now Playing & Full Mouse Control

**Files:**
- Modify: `src/ui/state.rs`
- Modify: `src/ui/hit.rs`
- Create: `src/ui/views/home.rs`
- Create: `src/ui/views/now_playing.rs`
- Create: `src/ui/views/footer.rs`
- Modify: `src/ui/views.rs` (delegate Home, Now Playing, and Footer to the new modules; remove sidebar docked artwork)
- Modify: `src/ui/mod.rs` (wire intro skip, empty session queue on launch, auto-open Now Playing on track click, `ArtGridPool` sync & `d=I` eviction, `StudioFx` render pass, 30 fps playing / 0 fps idle wave loop, complete mouse click + wheel scroll)
- Create: `tests/studio_bento_tests.rs`

**Interfaces:**
- Consumes: `AudioEnvelope`, `render_wave_bars`, `HomeShelf`, `ShelfCard`, `TasteMode`, `ArtGridPool`, `StudioFx`.
- Produces: Complete Studio Bento Max UI with zero sidebar art, inline left-side card thumbnails, 60%+ cover hero, song-specific radio queue, playlist-rich Search filter bar, and 100% mouse-only control.

- [ ] **Step 1: Write failing integration tests in `tests/studio_bento_tests.rs`**

Cover:
- Fresh `UiState` starts with `session_queue_active == false` and hidden right rail (no leftover ancient queue displayed).
- Selecting a track sets `session_queue_active == true`, switches to `ActiveTab::NowPlaying`, and shows the hero cover region covering `>= 60%` of the center stage area at `140x40`.
- `HitMap` registers clickable regions for Home Bento cards, Search filter chips (`All | Songs | Playlists | Albums | Videos | Podcasts`), sidebar playlists, and footer transport/scrubber controls.
- Wheel scroll events move the active shelf/list scroll offset cleanly without out-of-bounds panic.

- [ ] **Step 2: Run tests to verify they fail**

Run: `cargo test --test studio_bento_tests`
Expected: FAIL

- [ ] **Step 3: Implement `state.rs`, `hit.rs`, `views/{home,now_playing,footer}.rs`, and wire `views.rs` + `mod.rs`**

Key rules:
- Sidebar renders **zero** Kitty artwork.
- Every Bento card renders an `ArtSlot` docked on its **left side** (`128px` cached PNG on Ghostty).
- Now Playing hero renders an `ArtSlot` occupying **>= 60%** of the center stage (`256px+` PNG on Ghostty) with dynamic cover accent tinting.
- Right queue rail renders **only when a session track is active** and holds that song's YT Music radio/next queue (never an ancient restored queue).
- Footer renders Play/Pause, Prev/Next, mouse scrubber, Shuffle/Repeat, Volume, and `render_wave_bars(&state.audio_bands, state.is_playing)`.
- Intro skips immediately on any key or mouse click.
- Search displays filter chips (`All | Songs | Playlists | Albums | Videos | Podcasts`) requesting `limit >= 25` playlists when `Playlists` is selected.

- [ ] **Step 4: Run full verification suite**

Run: `cargo fmt --check && cargo clippy --all-targets -- -D warnings && cargo test`
Expected: PASS (all existing + new tests green, zero clippy warnings)

- [ ] **Step 5: Build release binary & measure live macOS RSS**

Run: `cargo build --release && ls -lh target/release/ode`
Check `ps -o pid=,rss=,vsz=,command=` and `footprint <pid>` on native Ghostty while playing to verify combined RSS `<= 68 MB` and `d=I` eviction keeps memory flat on scroll/tab switch.

- [ ] **Step 6: Commit**

```bash
git add src/ui/ tests/studio_bento_tests.rs
git commit -m "feat(ui): ship Studio Bento Max home, 60%+ hero now playing, live wave, and full mouse control"
```

---

## Self-Review Check

- **Spec coverage:**
  - Startup intro (~0.9s skippable): Task 4 + Task 5.
  - Zero sidebar art + inline left-side card thumbnails: Task 4 + Task 5.
  - Empty session queue + song-specific radio queue: Task 5.
  - 60%+ hero cover Now Playing: Task 5.
  - Live zero-sidecar audio wave (30 fps playing, 0 fps idle): Task 1 + Task 5.
  - `FEmusic_home` (Listen Again, Mixes, Videos, Albums, Playlists, Shows, Covers & Remixes) + `FEmusic_explore` (niche-viral): Task 2.
  - Personal playlists + Search playlist filter (`limit >= 25`): Task 2 + Task 5.
  - Hybrid YT Music bootstrap -> Ode local takeover (`src/taste/distill.rs`): Task 3.
  - Dynamic cover accent + `tachyonfx` micro-FX: Task 4 + Task 5.
  - Full mouse-only control + wheel scroll: Task 5.
  - 4 Product Pillars in `AGENTS.md`: Task 1.
  - RSS gate `<= 68 MB` + fmt/clippy/test: Task 5.
- **Placeholders:** None.
- **Type consistency:** `AudioEnvelope`, `EnvelopeMeter`, `HomeShelf`, `ShelfCard`, `ShelfKind`, `TasteMode`, `ArtGridPool`, `ArtSlot`, and `StudioFx` match across every task interface.
