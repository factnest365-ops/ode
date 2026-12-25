# Ode

[![CI](https://github.com/factnest365-ops/ode/actions/workflows/ci.yml/badge.svg)](https://github.com/factnest365-ops/ode/actions/workflows/ci.yml)
[![Release](https://img.shields.io/github/v/release/factnest365-ops/ode)](https://github.com/factnest365-ops/ode/releases)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](LICENSE)

> Local-only, macOS-first, **agent-first music client** in a single tiny native Rust binary (~4.9 MB, no `tokio`, no Electron, no MCP server).

- **`oded`** — wake-on-demand daemon owning pure-Rust WebM/Opus playback (with `ffmpeg` fallback), YouTube Music (InnerTube), on-demand `yt-dlp`, Spotify public playlist import, SQLite state, local **Ode For You** recommendations (EWMA + UCB1 + MMR), and a confirmation/audit gate.
- **`ode <cmd> --json`** — sharp agent CLI + Unix socket (`0600`) + NDJSON event stream + opt-in localhost HTTP API (**no MCP**).
- **`ode` / `ode ui`** — **Studio Bento Max** `ratatui` TUI: zero box-soup, Ghostty/Kitty hero artwork, inline left-side shelf thumbnails, live 12-band waveform, fullscreen synced lyrics (`F`), compact mini-player (`M`), EQ strip (`E`), toggleable Queue rail (`q`), sidebar (`b`), mouse seek/scroll, and 0 MB overhead when detached.

## Install (macOS)

### `curl` one-liner (recommended)
```sh
curl -fsSL https://raw.githubusercontent.com/factnest365-ops/ode/main/install.sh | sh
```
Pin a specific version or install path:
```sh
ODE_VERSION=v0.1.1 ODE_INSTALL_DIR=/usr/local/bin \
  curl -fsSL https://raw.githubusercontent.com/factnest365-ops/ode/main/install.sh | sh
```

### Cargo (from GitHub)
```sh
cargo install --git https://github.com/factnest365-ops/ode.git
```

### Homebrew (via generated formula in Releases)
Each tagged release publishes a ready-to-use `ode.rb` formula alongside the `aarch64-apple-darwin` and `x86_64-apple-darwin` tarballs and `SHA256SUMS` on the [Releases page](https://github.com/factnest365-ops/ode/releases).

## Quick Start
```sh
ode                                    # open Studio Bento TUI
ode play "late night jazz" --json      # search & play immediately
ode for-you --count 25 --enqueue       # local EWMA + UCB1 + MMR recommendations
ode taste status --json                # inspect local taste profile
ode taste like current --json          # local like (no YT account write)
ode taste dislike current --skip       # local dislike + skip (3 skips pivot vibe)
ode help --agent                       # full machine-readable discovery
```

### TUI Shortcuts
| Key | Action |
| --- | --- |
| `/` | Search songs, albums, artists, playlists, or paste a Spotify playlist URL |
| `Space` | Play / pause |
| `l` / `x` | Like / dislike (+ skip) current track |
| `E` | Toggle EQ preset strip |
| `M` | Toggle compact mini-player |
| `F` | Toggle fullscreen hero + synced lyrics |
| `q` | Toggle Queue rail / drawer |
| `Q` | Quit TUI |
| `b` | Toggle sidebar |
| `:` | Command palette |
| `?` | Help overlay |

## Environment Variables
| Variable | Purpose |
| --- | --- |
| `ODE_STATE_DIR` | Override state directory (`ode.db`, `ode.log`, `oded.sock`) |
| `ODE_CACHE_DIR` | Override cache directory (audio & artwork caches) |
| `ODE_CONFIG_DIR` | Override config directory |
| `ODE_IDLE_TIMEOUT_SECS` | Daemon idle auto-exit timeout in seconds |
| `ODE_AUDIO_SINK` | Audio backend sink override (e.g., `null` for headless tests) |
| `ODE_AUDIO_CACHE` | Enable/disable local audio LRU cache (`0`/`false` disables) |
| `ODE_AUDIO_CACHE_MAX_MB` | Audio cache cap in MB (default: `256`) |
| `ODE_NO_NATIVE_OPUS` | Force `ffmpeg` fallback instead of native WebM/Opus |
| `ODE_NULL_FAST` | Speed up null sink during tests |
| `ODE_AUTOPLAY` | Override end-of-queue autoplay behavior |
| `ODE_YT_COOKIES` | Path to YouTube Music `cookies.txt` |
| `ODE_HTTP_PORT` | Enable opt-in localhost HTTP API on the given port |
| `ODE_NO_MEDIA_KEYS` | Disable macOS media key integration |
| `ODE_WORDMARK` | Toggle TUI wordmark style |
| `ODE_ART_TRANSMIT` | Override Kitty/Ghostty artwork transmission mode |

## Local Cache & Privacy
Ode caches downloaded audio locally (default cap **256 MB**, configurable via `ODE_AUDIO_CACHE_MAX_MB` or disabled via `ODE_AUDIO_CACHE=0`) and album artwork (**50 MB**) inside `ODE_CACHE_DIR`. No telemetry or listening history leaves your machine.

## Docs
- Getting started: [docs/getting-started.md](docs/getting-started.md)
- Glossary & shared language: [GLOSSARY.md](GLOSSARY.md)
- Vision: [VISION.md](VISION.md)
- Roadmap: [ROADMAP.md](ROADMAP.md)
- Architecture: [docs/architecture.md](docs/architecture.md)
- Contributing: [CONTRIBUTING.md](CONTRIBUTING.md)
- Canonical v1 spec: [docs/v1-spec.md](docs/v1-spec.md)
- Ode For You v2 spec: [docs/v2-taste-spec.md](docs/v2-taste-spec.md)
- Operating contract: [AGENTS.md](AGENTS.md)

## License
[MIT](LICENSE)
