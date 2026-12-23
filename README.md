# Ode

> Formerly `deck` (binary `ode`, daemon `oded`, env prefix `ODE_*`, XDG dirs `~/.config/ode`, `~/.local/state/ode`, `~/.cache/ode`).

Agent-first music client for macOS. One tiny native Rust binary (`ode`):
- **`oded`** — wake-on-demand daemon owning `mpv`, YouTube Music (InnerTube), on-demand `yt-dlp`, Spotify public playlist import, SQLite state, and the confirmation/audit gate.
- **`ode <cmd> --json`** — sharp agent CLI + Unix socket (`0600`) + NDJSON event stream + opt-in localhost HTTP API (**no MCP**).
- **`ode` / `ode ui`** — attachable, polished `ratatui` TUI (0 MB detached).

Canonical v1 spec: [docs/v1-spec.md](docs/v1-spec.md)  
Repo operating contract: [AGENTS.md](AGENTS.md)

*(Earlier `docs/scope.md` and `docs/build-plan.md` are retained only as historical context and are superseded by `docs/v1-spec.md`.)*
