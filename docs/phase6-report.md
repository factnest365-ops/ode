# Deck v1 — Phase 6 Acceptance & Verification Report

Date: 2026-12-20 | Host: macOS 27.2.1 (arm64) | Binary: `target/release/deck` (**4.3 MB**, `opt-level = "s"`, `lto = true`, `strip = true`)

## Test & Static Checks
- `cargo fmt` — clean
- `cargo clippy --all-targets -- -D warnings` — clean (0 warnings)
- `cargo test` — **43 passed, 0 failed**:
  - `lib` unit tests: **25 passed**
  - `tests/ytmusic_tests.rs`: **8 passed**
  - `tests/safety_http_tests.rs`: **4 passed**
  - `tests/spotify_tests.rs`: **3 passed**
  - `tests/ui_tests.rs`: **3 passed** (135 renders across `80×24`, `120×40`, `200×60` × 5 tabs × 3 themes × 3 color modes)
- Zero MCP code, zero taste-engine code (only reference to `taste_profiles` is a DB unit test asserting the table does **not** exist).

## Real Measured macOS Memory & Performance (Release Binary)
| Check | Result | Gate | Verdict |
|---|---|---|---|
| Idle / paused `deckd` (restored from SQLite) | **7.05 MB RSS** (`ffmpeg` = 0 MB, `yt-dlp` = 0 MB) | ≤ 12 MB | **PASS** |
| Playing live YT Music (`normalize=ON` with `dynaudnorm=f=250:g=31:p=0.95`) | `deckd` **18.20 MB** + `ffmpeg` **31.56 MB** = **49.77 MB RSS** | ≤ 60 MB | **PASS** |
| `yt-dlp` idle | **0 MB** (`NONE`) | 0 MB | **PASS** |
| 100-track YT Music playlist browse | **1.49 s**, `tracks=100`, `truncated=true` | < 3 s | **PASS** |
| Live Spotify public playlist import (Today's Top Hits, 50 tracks) | **49 matched (ATV) / 1 low / 0 unmatched**, 32 s, no login | unauth ATV match | **PASS** |
| Safety gate (`yt like --propose`) | **Exit code `4`**, pending token listed & rejected | Exit `4` | **PASS** |
| Opt-in localhost HTTP/1.1 API (`DECK_HTTP_PORT`) | `401` unauth, `200` valid Bearer token | Auth-gated | **PASS** |

## Bugs Caught & Fixed in Phase 6
1. **`loudnorm` → `dynaudnorm=f=250:g=31:p=0.95`:** cut `ffmpeg` RSS with `normalize=ON` from **71.5 MB → 31.6 MB** (keeping normalization on by default while clearing the ≤ 60 MB gate).
2. **`O_NONBLOCK` inheritance on macOS Unix sockets:** clearing `set_nonblocking(false)` in `handle_conn` fixed reply truncation at 16 KB (100-track playlists and Spotify imports).
3. **`import spotify` client read timeout:** bumped default to `120 s` (matching 50 tracks takes ~32 s).

## Remaining Items (Not Run / External)
- **2-hour continuous memory soak test:** not yet executed in this session (ready to run unattended against the release binary).
- **Live cookie-auth `deck yt sync` / `deck yt apply --confirm <token>`:** implemented & unit/fixture-tested; requires user-provisioned `~/.config/deck/cookies.txt` (`chmod 600`, dedicated secondary account recommended).
