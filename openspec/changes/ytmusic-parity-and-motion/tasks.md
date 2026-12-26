# Implementation Tasks — `ytmusic-parity-and-motion`

## Phase 1: Playback Reliability & Auth Onboarding
- [ ] **1.1** Fix `512 KiB` HTTP `Range` `403` stutter in `src/player/opus_native.rs` (continuous GET or seamless refresh/`ffmpeg` fallback) + unit test.
- [ ] **1.2** Add `ode auth cookies --path <file>` command (enforces `0600` perms, validates cookie header without logging secrets).
- [ ] **1.3** Display non-blocking unauthenticated banner on Home view when `auth_state == "unauthenticated"`.

## Phase 2: Perceptual Color System & Spring Physics
- [ ] **2.1** Add pure-Rust sRGB ↔ OKLab ↔ OKLCH helper + luminance-normalized dominant color extractor in `src/ui/fx.rs` with unit tests for pure black, pure white, and saturated red/yellow covers.
- [ ] **2.2** Add pre-computed subtle ambient tint/backdrop per track load (zero per-frame blur cost, no glass-on-glass).
- [ ] **2.3** Add critically-damped spring helper for carousel paging, tab slides, scrubber thumb smoothing, waveform peak decay, and synced lyric scroll easing.

## Phase 3: YouTube Music Layout Parity
- [ ] **3.1** Home: 3-column × 4-row `Song mixes` dense track grid + `Play all` + carousel `< >` pagination.
- [ ] **3.2** Now Playing right rail: `UP NEXT | LYRICS | RELATED` tabs, `"Playing from <Mix>"` + `Save` playlist action, and local filter chips (`All`, `Familiar`, `Popular`, `Discover`, `Deep cuts`, `Downbeat`).
- [ ] **3.3** Explore: 4 quick-action cards (`New releases`, `Charts`, `Moods & genres`, `Podcasts`), `New albums & singles` carousel, and color-striped `Moods & genres` grid.
- [ ] **3.4** Add deterministic fallback cover tiles while artwork loads or fails conversion.

## Phase 4: Verification & Release
- [ ] **4.1** Update `tests/wiring_invariants.rs` and `tests/studio_bento_tests.rs` for new tabs/chips/grid/OKLCH invariants.
- [ ] **4.2** Run `cargo fmt --check`, `cargo clippy --locked --all-targets -- -D warnings`, `cargo test --locked`, and release timing test.
- [ ] **4.3** Run `no-mistakes axi run` (`agy`) + real Goldfish review in Herdr / `FM_ALLOW_SUBAGENT=1` session before merging.
- [ ] **4.4** Tag and publish `v0.1.2` (includes PR #13 headphone fix + PR #14 event/artwork fix).
