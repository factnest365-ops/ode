//! Attachable `ratatui` TUI client (zero direct DB/mpv/ffmpeg ownership).
//!
//! Connects purely over `<state>/deck.sock`. Closing the UI leaves `deckd`
//! playing uninterrupted at 0 MB UI overhead.

pub mod client;
pub mod state;
pub mod theme;
pub mod views;

use crate::config::Paths;
use client::{SocketClient, UiEvent};
use crossterm::event::{self, Event as CEvent, KeyCode, KeyEvent, KeyModifiers};
use crossterm::execute;
use crossterm::terminal::{
    disable_raw_mode, enable_raw_mode, EnterAlternateScreen, LeaveAlternateScreen,
};
use ratatui::backend::CrosstermBackend;
use ratatui::Terminal;
use serde_json::{json, Value};
pub use state::{ActiveTab, UiState};
use std::io;
use std::time::Duration;
pub use theme::{ColorMode, Theme, ThemeKind};
pub use views::render;

/// Attach the interactive TUI to the running daemon over Unix socket.
pub fn run_tui(paths: &Paths) -> Result<(), String> {
    let client = SocketClient::new(paths.clone());
    let mut state = UiState::default();

    // Initial snapshot before entering alt screen.
    if let Ok(resp) = client.call("status", json!({})) {
        if let Some(d) = resp.get("data") {
            state.apply_status(d);
        }
    }
    if let Ok(resp) = client.call("queue_ls", json!({ "limit": 100 })) {
        if let Some(arr) = resp
            .pointer("/data/items")
            .or_else(|| resp.get("data"))
            .and_then(Value::as_array)
        {
            state.apply_event("queue_updated", &json!({ "items": arr }));
        }
    }
    let rx = client.subscribe_events();
    let mode = ColorMode::detect();

    enable_raw_mode().map_err(|e| format!("enable raw mode: {e}"))?;
    let mut stdout = io::stdout();
    execute!(stdout, EnterAlternateScreen).map_err(|e| format!("enter alt screen: {e}"))?;
    let backend = CrosstermBackend::new(stdout);
    let mut terminal = Terminal::new(backend).map_err(|e| format!("init terminal: {e}"))?;

    let result = (|| -> Result<(), String> {
        loop {
            while let Ok(ev) = rx.try_recv() {
                match ev {
                    UiEvent::DaemonEvent { name, data } => state.apply_event(&name, &data),
                    UiEvent::Disconnected(msg) => {
                        state.connected = false;
                        state.status_message = Some(format!("Disconnected: {msg}"));
                    }
                }
            }
            let theme = Theme::build(state.theme_kind, mode);
            terminal
                .draw(|f| render(f, &state, &theme))
                .map_err(|e| format!("draw error: {e}"))?;

            if event::poll(Duration::from_millis(80)).map_err(|e| e.to_string())? {
                if let CEvent::Key(key) = event::read().map_err(|e| e.to_string())? {
                    if handle_key(&mut state, &client, key) {
                        break;
                    }
                }
            }
        }
        Ok(())
    })();

    let _ = disable_raw_mode();
    let _ = execute!(terminal.backend_mut(), LeaveAlternateScreen);
    let _ = terminal.show_cursor();
    result
}

fn handle_key(state: &mut UiState, client: &SocketClient, key: KeyEvent) -> bool {
    if key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('c') {
        return true;
    }
    if state.palette_open {
        match key.code {
            KeyCode::Esc => {
                state.palette_open = false;
            }
            KeyCode::Backspace => {
                state.palette_query.pop();
                state.palette_cursor = 0;
            }
            KeyCode::Up => {
                state.palette_cursor = state.palette_cursor.saturating_sub(1);
            }
            KeyCode::Down => {
                let len = state.filtered_palette().len();
                if state.palette_cursor + 1 < len {
                    state.palette_cursor += 1;
                }
            }
            KeyCode::Enter => {
                let matches = state.filtered_palette();
                if let Some(act) = matches.get(state.palette_cursor) {
                    run_palette_action(state, client, act.id);
                }
                state.palette_open = false;
            }
            KeyCode::Char(c) => {
                state.palette_query.push(c);
                state.palette_cursor = 0;
            }
            _ => {}
        }
        return false;
    }
    if state.browse_editing {
        match key.code {
            KeyCode::Esc => state.browse_editing = false,
            KeyCode::Backspace => {
                state.browse_query.pop();
            }
            KeyCode::Enter => {
                state.browse_editing = false;
                let q = state.browse_query.trim().to_string();
                if !q.is_empty() {
                    if q.contains("spotify.com/playlist/") || q.starts_with("spotify:playlist:") {
                        let _ = client.human_call("import_spotify", json!({ "url": q }));
                        state.status_message = Some("Imported Spotify playlist".to_string());
                    } else if let Ok(v) = client.call("search", json!({ "query": q, "limit": 20 }))
                    {
                        if let Some(arr) = v.pointer("/data/items").and_then(Value::as_array) {
                            state.browse_results = arr
                                .iter()
                                .filter_map(|it| {
                                    Some(state::BrowseResult {
                                        kind: it.get("kind")?.as_str()?.to_string(),
                                        id: it
                                            .get("source_id")
                                            .or_else(|| it.get("browse_id"))?
                                            .as_str()?
                                            .to_string(),
                                        title: it.get("title")?.as_str()?.to_string(),
                                        subtitle: it
                                            .get("artist")
                                            .or_else(|| it.get("subtitle"))
                                            .and_then(Value::as_str)
                                            .unwrap_or("")
                                            .to_string(),
                                    })
                                })
                                .collect();
                        }
                    }
                }
            }
            KeyCode::Char(c) => state.browse_query.push(c),
            _ => {}
        }
        return false;
    }
    if state.help_open && matches!(key.code, KeyCode::Esc | KeyCode::Char('?')) {
        state.help_open = false;
        return false;
    }
    if state.inspect_proposal && key.code == KeyCode::Esc {
        state.inspect_proposal = false;
        return false;
    }

    match key.code {
        KeyCode::Char('q') => return true,
        KeyCode::Char('?') => state.help_open = !state.help_open,
        KeyCode::Char(':') => {
            state.palette_open = true;
            state.palette_query.clear();
            state.palette_cursor = 0;
        }
        KeyCode::Char('p') if key.modifiers.contains(KeyModifiers::CONTROL) => {
            state.palette_open = true;
            state.palette_query.clear();
            state.palette_cursor = 0;
        }
        KeyCode::Char(' ') => {
            let _ = client.human_call("toggle", json!({}));
        }
        KeyCode::Char('n') if state.pending_proposals.is_empty() => {
            let _ = client.human_call("next", json!({}));
        }
        KeyCode::Char('n') => {
            if let Some(p) = state.pending_proposals.first() {
                let tok = p.token.clone();
                let _ = client.human_call("yt_reject", json!({ "token": tok }));
                state.pending_proposals.remove(0);
            }
        }
        KeyCode::Char('y') if !state.pending_proposals.is_empty() => {
            if let Some(p) = state.pending_proposals.first() {
                let tok = p.token.clone();
                let _ = client.human_call("yt_apply", json!({ "token": tok }));
                state.pending_proposals.remove(0);
            }
        }
        KeyCode::Char('v') if !state.pending_proposals.is_empty() => {
            state.inspect_proposal = !state.inspect_proposal;
        }
        KeyCode::Char('p') => {
            let _ = client.human_call("prev", json!({}));
        }
        KeyCode::Char('s') => {
            let _ = client.human_call("stop", json!({}));
        }
        KeyCode::Left => {
            let _ = client.human_call("seek", json!({ "target": "-10" }));
        }
        KeyCode::Right => {
            let _ = client.human_call("seek", json!({ "target": "+10" }));
        }
        KeyCode::Char('+') | KeyCode::Char('=') => {
            let _ = client.human_call("volume", json!({ "value": "+5" }));
        }
        KeyCode::Char('-') => {
            let _ = client.human_call("volume", json!({ "value": "-5" }));
        }
        KeyCode::Char('1') => state.tab = ActiveTab::Queue,
        KeyCode::Char('2') => state.tab = ActiveTab::Lyrics,
        KeyCode::Char('3') => state.tab = ActiveTab::Browse,
        KeyCode::Char('4') => state.tab = ActiveTab::Library,
        KeyCode::Char('5') => state.tab = ActiveTab::Activity,
        KeyCode::Tab => state.tab = state.tab.next(),
        KeyCode::BackTab => state.tab = state.tab.prev(),
        KeyCode::Char('/') => {
            state.tab = ActiveTab::Browse;
            state.browse_editing = true;
        }
        KeyCode::Char('j') | KeyCode::Down => {
            if state.queue_cursor + 1 < state.queue.len() {
                state.queue_cursor += 1;
            }
        }
        KeyCode::Char('k') | KeyCode::Up => {
            state.queue_cursor = state.queue_cursor.saturating_sub(1);
        }
        KeyCode::Char('d') => {
            if let Some(item) = state.queue.get(state.queue_cursor) {
                let id = item.item_id;
                let _ = client.human_call("queue_rm", json!({ "target": id.to_string() }));
            }
        }
        KeyCode::Char('c') => {
            let _ = client.human_call("queue_clear", json!({ "played": true }));
        }
        KeyCode::Char('S') => {
            let _ = client.human_call("queue_shuffle", json!({ "mode": "toggle" }));
        }
        KeyCode::Char('r') => {
            let next = match state.repeat {
                crate::types::RepeatMode::Off => "all",
                crate::types::RepeatMode::All => "one",
                crate::types::RepeatMode::One => "off",
            };
            let _ = client.human_call("queue_repeat", json!({ "mode": next }));
        }
        KeyCode::Char('u') => {
            let _ = client.human_call("undo", json!({}));
        }
        KeyCode::Char('t') => {
            state.theme_kind = state.theme_kind.next();
            state.status_message = Some(format!("Theme: {}", state.theme_kind.as_str()));
        }
        _ => {}
    }
    false
}

fn run_palette_action(state: &mut UiState, client: &SocketClient, id: &str) {
    match id {
        "toggle" | "next" | "prev" | "stop" | "undo" => {
            let _ = client.human_call(id, json!({}));
        }
        "shuffle:toggle" => {
            let _ = client.human_call("queue_shuffle", json!({ "mode": "toggle" }));
        }
        "repeat:cycle" => {
            let next = match state.repeat {
                crate::types::RepeatMode::Off => "all",
                crate::types::RepeatMode::All => "one",
                crate::types::RepeatMode::One => "off",
            };
            let _ = client.human_call("queue_repeat", json!({ "mode": next }));
        }
        "clear:played" => {
            let _ = client.human_call("queue_clear", json!({ "played": true }));
        }
        "normalize:toggle" => {
            let next = if state.normalize { "off" } else { "on" };
            let _ = client.human_call("normalize", json!({ "mode": next }));
        }
        "browse" => {
            state.tab = ActiveTab::Browse;
            state.browse_editing = true;
        }
        s if s.starts_with("eq:") => {
            let preset = &s[3..];
            let _ = client.human_call("eq", json!({ "preset": preset }));
        }
        s if s.starts_with("sleep:") => {
            let arg = &s[6..];
            let _ = client.human_call("sleep", json!({ "value": arg }));
        }
        s if s.starts_with("theme:") => {
            if let Some(k) = ThemeKind::parse(&s[6..]) {
                state.theme_kind = k;
                state.status_message = Some(format!("Theme: {}", k.as_str()));
            }
        }
        _ => {}
    }
}
