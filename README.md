# Ode

> Formerly `deck` (binary `ode`, daemon `oded`, env prefix `ODE_*`, XDG dirs `~/.config/ode`, `~/.local/state/ode`, `~/.cache/ode`).

Agent-first music client for macOS. One tiny native Rust binary (`ode`):
- **`oded`** — wake-on-demand daemon owning pure-Rust WebM/Opus playback (with `ffmpeg` fallback), YouTube Music (InnerTube), on-demand `yt-dlp`, Spotify public playlist import, SQLite state, local **Ode For You** recommendations, and the confirmation/audit gate.
- **`ode <cmd> --json`** — sharp agent CLI + Unix socket (`0600`) + NDJSON event stream + opt-in localhost HTTP API (**no MCP**).
- **`ode` / `ode ui`** — **Studio** `ratatui` TUI: zero box-soup, crisp Ghostty/Kitty 256px hero artwork, toggleable Queue rail/drawer (`q`), For You feed (`F`), synced lyrics (`L`), mouse seek/scroll, and 0 MB overhead when detached.

## Quick Start
```sh
ode                                    # open Studio TUI
ode play "late night jazz" --json      # search & play immediately
ode for-you --count 25 --enqueue       # local EWMA + UCB1 + MMR recommendations
ode taste status --json                # inspect local taste profile
ode taste like current --json          # local like (no YT account write)
ode taste dislike current --skip       # local dislike + skip (3 skips pivot vibe)
ode help --agent                       # full machine-readable discovery
```

Canonical v1 spec: [docs/v1-spec.md](docs/v1-spec.md)  
Ode For You v2 spec: [docs/v2-taste-spec.md](docs/v2-taste-spec.md)  
Repo operating contract: [AGENTS.md](AGENTS.md)
