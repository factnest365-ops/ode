# Ode — Roadmap

Canonical vision and non-negotiables: [VISION.md](VISION.md).

## v0.1.x — Ship & Harden (Now)
Goal: reliable first five minutes and a green, reproducible release pipeline.
- [x] Fix CI lint failure, pin Rust toolchain (`1.98.1`), add `--locked` checks (#2).
- [x] Live waveform `audio_bands`/`audio_active` in `progress` event (#4).
- [x] Panic-safe terminal restore, reconnect backoff, negative artwork cache, TTY guard (#3).
- [x] `SafetyGate` target/action binding on `playlist.delete`, `ffprobe` 5s timeout, symlink-safe local scan (#4).
- [x] `ode play` `replace_queue` default, `BrokenPipe` handling, `--version`/`--help`, consistent `daemon start` output (#5).
- [x] `PRAGMA user_version` schema migrations + `.db.bak` backups, `0700`/`0600` state permissions, audio error logging (#6).
- [x] Friendly 404 message in `install.sh`, `ODE_*` env var table, PR template, `Q` quit key docs (#7).
- [x] Fix YouTube Music canonical source & shared rate-limited client in background workers (#8).
- [x] Idle search hint in footer and now-playing views (#1).
- [x] Stabilize `rerank_500_candidates_under_200ms` in debug CI + add release-mode 200 ms check (#9).
- [x] Add `concurrency:` cancel group in `.github/workflows/ci.yml`.
- [ ] Enable required CI check on `main`.
- [ ] Publish first real GitHub Release (`v0.1.1`) so `curl | sh` works end-to-end.

## v0.2 — Feels Native & Effortless (Next)
Goal: never stall playback control, make onboarding painless, and keep the codebase modular.
- [ ] Move remaining blocking network calls (`browse_moods`, `radio`, `related`, `mood`, `self.yt.search_songs` during track resolution and Spotify import matching) off the reducer thread onto a bounded worker pool.
- [ ] Split god-files into focused modules (`src/daemon/server.rs`, `src/ui/views.rs`, `src/ui/mod.rs`, `src/cli/mod.rs`).
- [ ] Prefetch retry on transient error + time-based fallback when track duration is unknown.
- [ ] Reducer health flag so a panic never leaves a zombie socket/accept loop.
- [ ] Guided cookie auth onboarding (`ode auth cookies --from-browser` / `--path`) and clear TUI prompt.
- [ ] `ode cache status|clear` and `ode doctor` diagnostics.
- [ ] Config file support (replacing the unused `settings` table).
- [ ] `ode daemon restart` and live config/cookie/theme reload (mtime check or `daemon reload` RPC, zero extra dependencies).
- [ ] Audit `ode.log` / `ode.lock` to ensure `0600` permissions on creation.

## v0.3 — Mass Adoption & Reach (Later)
Goal: broader platform reach, supply-chain hardening, and polish.
- [ ] Lock-free SPSC ring buffer between decoder and CoreAudio callback (replace mutex).
- [ ] Linux build & compile/test CI job.
- [ ] Homebrew tap + signed/notarized macOS release binaries.
- [ ] `cargo audit` / `cargo deny` security gate in CI.
- [ ] Deeper end-to-end daemon-over-socket and CLI exit-code integration tests.
- [ ] Track replacement path for `block v0.1.6` future-incompat warning.
