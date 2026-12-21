//! Pure `ratatui` views — responsive from `80×24` up to `200×60+`.

use crate::types::PlayState;
use crate::ui::state::{format_duration, ActiveTab, UiState};
use crate::ui::theme::{origin_badge, play_state_lamp, Theme};
use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Clear, Gauge, List, ListItem, Paragraph, Tabs, Wrap};
use ratatui::Frame;

pub fn render(frame: &mut Frame, state: &UiState, theme: &Theme) {
    let area = frame.area();
    frame.render_widget(
        Block::default().style(Style::default().bg(theme.bg_base).fg(theme.fg)),
        area,
    );

    let has_banner = !state.pending_proposals.is_empty();
    let compact = area.width < 110 || area.height < 30;

    let mut top_constraints = Vec::new();
    if has_banner {
        top_constraints.push(Constraint::Length(3));
    }
    if compact {
        top_constraints.push(Constraint::Length(6)); // Transmitter
        top_constraints.push(Constraint::Length(2)); // Tab bar
        top_constraints.push(Constraint::Min(6)); // Active content
        top_constraints.push(Constraint::Length(1)); // Keybind rail
    } else {
        top_constraints.push(Constraint::Length(7)); // Transmitter
        top_constraints.push(Constraint::Length(2)); // Tab bar
        top_constraints.push(Constraint::Min(10)); // Split studio body
        top_constraints.push(Constraint::Length(1)); // Keybind rail
    }

    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints(top_constraints)
        .split(area);

    let mut i = 0;
    if has_banner {
        render_approval_banner(frame, chunks[i], state, theme);
        i += 1;
    }
    render_transmitter(frame, chunks[i], state, theme);
    i += 1;
    render_tabs(frame, chunks[i], state, theme);
    i += 1;

    if compact {
        render_active_tab(frame, chunks[i], state, theme);
    } else {
        let body = Layout::default()
            .direction(Direction::Horizontal)
            .constraints([Constraint::Percentage(48), Constraint::Percentage(52)])
            .split(chunks[i]);
        render_queue(frame, body[0], state, theme);
        let right_tab = if state.tab == ActiveTab::Queue {
            ActiveTab::Lyrics
        } else {
            state.tab
        };
        render_tab_content(frame, body[1], right_tab, state, theme);
    }
    i += 1;
    render_footer(frame, chunks[i], state, theme);

    if state.inspect_proposal {
        render_proposal_modal(frame, area, state, theme);
    } else if state.palette_open {
        render_palette(frame, area, state, theme);
    } else if state.help_open {
        render_help(frame, area, theme);
    }
}

fn render_approval_banner(frame: &mut Frame, area: Rect, state: &UiState, theme: &Theme) {
    let p = &state.pending_proposals[0];
    let count = state.pending_proposals.len();
    let txt = format!(
        " ! APPROVAL REQUIRED ({count}): {} — {}   [y] Approve  [n] Reject  [v] Inspect",
        p.action, p.reason
    );
    let block = Block::default()
        .borders(Borders::ALL)
        .border_style(Style::default().fg(theme.warn))
        .style(Style::default().bg(theme.bg_raise).fg(theme.fg));
    let para = Paragraph::new(txt).block(block).wrap(Wrap { trim: true });
    frame.render_widget(para, area);
}

fn render_transmitter(frame: &mut Frame, area: Rect, state: &UiState, theme: &Theme) {
    let lamp_color = match state.state {
        PlayState::Playing => theme.on_air,
        PlayState::Paused => theme.paused,
        PlayState::Stopped => theme.fg_muted,
    };
    let lamp = play_state_lamp(state.state.as_str());
    let title = format!(" NOW PLAYING  {lamp} ");
    let block = Block::default()
        .title(Span::styled(
            title,
            Style::default().fg(lamp_color).add_modifier(Modifier::BOLD),
        ))
        .borders(Borders::ALL)
        .border_style(Style::default().fg(theme.border_focus))
        .style(Style::default().bg(theme.bg_panel).fg(theme.fg));
    let inner = block.inner(area);
    frame.render_widget(block, area);

    // Reserve a crisp 10-cell artwork slot on wide terminals (Kitty/Ghostty t=f).
    let text_area = if area.width >= 110 && inner.height >= 5 {
        let cols = Layout::default()
            .direction(Direction::Horizontal)
            .constraints([Constraint::Length(12), Constraint::Min(10)])
            .split(inner);
        cols[1]
    } else {
        inner
    };

    let rows = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(1),
            Constraint::Length(1),
            Constraint::Length(1),
            Constraint::Min(0),
        ])
        .split(text_area);

    let (track_line, context_line, source_label) = match &state.current {
        Some(item) => {
            let t = &item.track;
            let artist = t.artist.as_deref().unwrap_or("Unknown artist");
            let album = t.album.as_deref().unwrap_or("");
            let line = if album.is_empty() {
                format!("{} — {}", t.title, artist)
            } else {
                format!("{} — {}  ·  {}", t.title, artist, album)
            };
            let badge = origin_badge(&item.origin);
            let ctx = match (&state.active_mood, &state.active_radio_seed) {
                (Some(m), Some(s)) => format!("{badge} radio from {s} · mood: {m}"),
                (Some(m), None) => format!("{badge} mood: {m}"),
                (None, Some(s)) => format!("{badge} radio from {s}"),
                (None, None) => format!(
                    "{badge} {} · {}",
                    item.origin,
                    item.origin_detail.as_deref().unwrap_or("direct")
                ),
            };
            (line, ctx, t.source.as_str())
        }
        None => (
            "No track loaded — press / to search or Space to resume".to_string(),
            "idle · deckd ready".to_string(),
            "-",
        ),
    };

    frame.render_widget(
        Paragraph::new(Line::from(Span::styled(
            track_line,
            Style::default().fg(theme.fg).add_modifier(Modifier::BOLD),
        ))),
        rows[0],
    );

    let dur = state.duration_secs.unwrap_or(0.0);
    let ratio = if dur > 0.0 {
        (state.position_secs / dur).clamp(0.0, 1.0)
    } else {
        0.0
    };
    let label = if dur > 0.0 {
        format!(
            "{} / {}",
            format_duration(state.position_secs),
            format_duration(dur)
        )
    } else {
        format!("{} / --:--", format_duration(state.position_secs))
    };
    let gauge = Gauge::default()
        .gauge_style(Style::default().fg(theme.accent).bg(theme.bg_rail))
        .ratio(ratio)
        .label(label);
    frame.render_widget(gauge, rows[1]);

    let norm = if state.normalize { "NORM" } else { "RAW" };
    let rss = state
        .rss_kb
        .map(|k| format!("{:.1}MB", k as f64 / 1024.0))
        .unwrap_or_else(|| "--".to_string());
    let badges = format!(
        "VOL {:>3}%  SPD {:.2}x  EQ {}  {}  SHF {}  RPT {}  SRC {}  MEM {}",
        state.volume,
        state.speed,
        state.eq.as_str().to_uppercase(),
        norm,
        if state.shuffle { "ON" } else { "OFF" },
        state.repeat.as_str().to_uppercase(),
        source_label,
        rss
    );
    frame.render_widget(
        Paragraph::new(Span::styled(badges, Style::default().fg(theme.fg_muted))),
        rows[2],
    );

    if rows[3].height > 0 {
        frame.render_widget(
            Paragraph::new(Span::styled(context_line, Style::default().fg(theme.ice))),
            rows[3],
        );
    }
}

fn render_tabs(frame: &mut Frame, area: Rect, state: &UiState, theme: &Theme) {
    let titles: Vec<Line> = ActiveTab::ALL
        .iter()
        .map(|t| Line::from(format!(" {} ", t.title())))
        .collect();
    let tabs = Tabs::new(titles)
        .select(state.tab.index())
        .style(Style::default().bg(theme.bg_rail).fg(theme.fg_muted))
        .highlight_style(
            Style::default()
                .bg(theme.bg_raise)
                .fg(theme.accent)
                .add_modifier(Modifier::BOLD),
        )
        .divider("│");
    frame.render_widget(tabs, area);
}

fn render_active_tab(frame: &mut Frame, area: Rect, state: &UiState, theme: &Theme) {
    render_tab_content(frame, area, state.tab, state, theme);
}

fn render_tab_content(
    frame: &mut Frame,
    area: Rect,
    tab: ActiveTab,
    state: &UiState,
    theme: &Theme,
) {
    match tab {
        ActiveTab::Queue => render_queue(frame, area, state, theme),
        ActiveTab::Lyrics => render_lyrics(frame, area, state, theme),
        ActiveTab::Browse => render_browse(frame, area, state, theme),
        ActiveTab::Library => render_library(frame, area, state, theme),
        ActiveTab::Activity => render_activity(frame, area, state, theme),
    }
}

fn render_queue(frame: &mut Frame, area: Rect, state: &UiState, theme: &Theme) {
    let block = Block::default()
        .title(format!(" QUEUE ({}) ", state.queue.len()))
        .borders(Borders::ALL)
        .border_style(Style::default().fg(theme.border))
        .style(Style::default().bg(theme.bg_panel).fg(theme.fg));
    if state.queue.is_empty() {
        frame.render_widget(
            Paragraph::new("Queue is empty. Press / to search YT Music or import a Spotify URL.")
                .block(block)
                .style(Style::default().fg(theme.fg_muted)),
            area,
        );
        return;
    }
    let items: Vec<ListItem> = state
        .queue
        .iter()
        .enumerate()
        .map(|(idx, q)| {
            let is_cur = state
                .current
                .as_ref()
                .map(|c| c.item_id == q.item_id)
                .unwrap_or(false);
            let marker = if is_cur { "▶" } else { " " };
            let badge = origin_badge(&q.origin);
            let dur = q
                .track
                .duration_secs
                .map(|d| format_duration(d as f64))
                .unwrap_or_else(|| "--:--".to_string());
            let artist = q.track.artist.as_deref().unwrap_or("");
            let line = if artist.is_empty() {
                format!("{marker} {badge} {}  [{dur}]", q.track.title)
            } else {
                format!("{marker} {badge} {} — {}  [{dur}]", q.track.title, artist)
            };
            let style = if idx == state.queue_cursor {
                Style::default()
                    .bg(theme.bg_raise)
                    .fg(theme.accent)
                    .add_modifier(Modifier::BOLD)
            } else if is_cur {
                Style::default().fg(theme.ok)
            } else {
                Style::default().fg(theme.fg)
            };
            ListItem::new(line).style(style)
        })
        .collect();
    let mut list_state = ratatui::widgets::ListState::default();
    let sel = state
        .current
        .as_ref()
        .and_then(|c| state.queue.iter().position(|q| q.item_id == c.item_id))
        .unwrap_or(state.queue_cursor);
    let target = if state.queue_cursor > 0 {
        state.queue_cursor
    } else {
        sel
    };
    list_state.select(Some(target.min(state.queue.len().saturating_sub(1))));
    frame.render_stateful_widget(List::new(items).block(block), area, &mut list_state);
}

fn render_lyrics(frame: &mut Frame, area: Rect, state: &UiState, theme: &Theme) {
    let block = Block::default()
        .title(" LYRICS ")
        .borders(Borders::ALL)
        .border_style(Style::default().fg(theme.border))
        .style(Style::default().bg(theme.bg_panel).fg(theme.fg));
    let inner = block.inner(area);
    frame.render_widget(block, area);

    if !state.synced_lyrics.is_empty() {
        let active = state.active_lyric_index().unwrap_or(0);
        let h = inner.height as usize;
        let start = active.saturating_sub(h / 3);
        let lines: Vec<Line> = state
            .synced_lyrics
            .iter()
            .enumerate()
            .skip(start)
            .take(h)
            .map(|(i, l)| {
                if i == active {
                    Line::from(Span::styled(
                        format!("▸ {}", l.text),
                        Style::default()
                            .fg(theme.accent)
                            .add_modifier(Modifier::BOLD),
                    ))
                } else {
                    Line::from(Span::styled(
                        format!("  {}", l.text),
                        Style::default().fg(theme.fg_muted),
                    ))
                }
            })
            .collect();
        frame.render_widget(Paragraph::new(lines), inner);
    } else if let Some(plain) = &state.plain_lyrics {
        frame.render_widget(
            Paragraph::new(plain.as_str()).wrap(Wrap { trim: false }),
            inner,
        );
    } else {
        frame.render_widget(
            Paragraph::new("No lyrics loaded for this track.")
                .style(Style::default().fg(theme.fg_muted)),
            inner,
        );
    }
}

fn render_browse(frame: &mut Frame, area: Rect, state: &UiState, theme: &Theme) {
    let block = Block::default()
        .title(" BROWSE (YT Music / Spotify URL) ")
        .borders(Borders::ALL)
        .border_style(Style::default().fg(theme.border))
        .style(Style::default().bg(theme.bg_panel).fg(theme.fg));
    let inner = block.inner(area);
    frame.render_widget(block, area);

    let rows = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Length(1), Constraint::Min(1)])
        .split(inner);
    let cursor = if state.browse_editing { "_" } else { "" };
    let input_txt = format!("Query / Spotify URL: {}{cursor}", state.browse_query);
    frame.render_widget(
        Paragraph::new(Span::styled(
            input_txt,
            Style::default().bg(theme.bg_rail).fg(theme.accent),
        )),
        rows[0],
    );
    if state.browse_results.is_empty() {
        frame.render_widget(
            Paragraph::new("Press / to search YT Music songs/albums/playlists or paste open.spotify.com/playlist/...")
                .style(Style::default().fg(theme.fg_muted)),
            rows[1],
        );
    } else {
        let items: Vec<ListItem> = state
            .browse_results
            .iter()
            .enumerate()
            .map(|(i, r)| {
                let s = if i == state.browse_cursor {
                    Style::default().bg(theme.bg_raise).fg(theme.accent)
                } else {
                    Style::default().fg(theme.fg)
                };
                ListItem::new(format!("[{}] {} — {}", r.kind, r.title, r.subtitle)).style(s)
            })
            .collect();
        frame.render_widget(List::new(items), rows[1]);
    }
}

fn render_library(frame: &mut Frame, area: Rect, state: &UiState, theme: &Theme) {
    let block = Block::default()
        .title(" LIBRARY (Playlists / YT Mirror) ")
        .borders(Borders::ALL)
        .border_style(Style::default().fg(theme.border))
        .style(Style::default().bg(theme.bg_panel).fg(theme.fg));
    if state.library_items.is_empty() {
        frame.render_widget(
            Paragraph::new("No cached items yet. Run `deck yt sync` or create local playlists.")
                .block(block)
                .style(Style::default().fg(theme.fg_muted)),
            area,
        );
        return;
    }
    let items: Vec<ListItem> = state
        .library_items
        .iter()
        .enumerate()
        .map(|(i, e)| {
            let s = if i == state.library_cursor {
                Style::default().bg(theme.bg_raise).fg(theme.accent)
            } else {
                Style::default().fg(theme.fg)
            };
            ListItem::new(format!("[{}] {} — {}", e.section, e.title, e.subtitle)).style(s)
        })
        .collect();
    let mut list_state = ratatui::widgets::ListState::default();
    list_state.select(Some(
        state
            .library_cursor
            .min(state.library_items.len().saturating_sub(1)),
    ));
    frame.render_stateful_widget(List::new(items).block(block), area, &mut list_state);
}

fn render_activity(frame: &mut Frame, area: Rect, state: &UiState, theme: &Theme) {
    let block = Block::default()
        .title(" ACTIVITY (Audit · [u] Undo) ")
        .borders(Borders::ALL)
        .border_style(Style::default().fg(theme.border))
        .style(Style::default().bg(theme.bg_panel).fg(theme.fg));
    if state.audit_log.is_empty() {
        frame.render_widget(
            Paragraph::new("No audit entries yet.")
                .block(block)
                .style(Style::default().fg(theme.fg_muted)),
            area,
        );
        return;
    }
    let items: Vec<ListItem> = state
        .audit_log
        .iter()
        .map(|a| {
            ListItem::new(format!(
                "#{} [{}] {} — {}",
                a.id, a.actor, a.action, a.result
            ))
        })
        .collect();
    frame.render_widget(List::new(items).block(block), area);
}

fn render_footer(frame: &mut Frame, area: Rect, state: &UiState, theme: &Theme) {
    let text = if let Some(msg) = &state.status_message {
        format!(" {msg}")
    } else {
        " Space Play/Pause  Enter Play  n/p Skip  J/K Reorder  1-5 Tabs  / Search  : Palette  ? Help  q Detach"
            .to_string()
    };
    frame.render_widget(
        Paragraph::new(text).style(Style::default().bg(theme.bg_rail).fg(theme.fg_muted)),
        area,
    );
}

fn centered_rect(width: u16, height: u16, area: Rect) -> Rect {
    let w = width.min(area.width.saturating_sub(2)).max(10);
    let h = height.min(area.height.saturating_sub(2)).max(5);
    let x = area.x + area.width.saturating_sub(w) / 2;
    let y = area.y + area.height.saturating_sub(h) / 2;
    Rect::new(x, y, w, h)
}

fn render_proposal_modal(frame: &mut Frame, area: Rect, state: &UiState, theme: &Theme) {
    let Some(p) = state.pending_proposals.first() else {
        return;
    };
    let rect = centered_rect(64, 10, area);
    frame.render_widget(Clear, rect);
    let text = format!(
        "Action: {}\nToken:  {}\nReason: {}\nTarget: {}\n\n[y] Approve & Apply Once   [n] Reject   [Esc] Close",
        p.action, p.token, p.reason, p.target_json
    );
    let block = Block::default()
        .title(" Inspect Proposal ")
        .borders(Borders::ALL)
        .border_style(Style::default().fg(theme.warn))
        .style(Style::default().bg(theme.bg_panel).fg(theme.fg));
    frame.render_widget(
        Paragraph::new(text).block(block).wrap(Wrap { trim: true }),
        rect,
    );
}

fn render_palette(frame: &mut Frame, area: Rect, state: &UiState, theme: &Theme) {
    let rect = centered_rect(60, 14, area);
    frame.render_widget(Clear, rect);
    let block = Block::default()
        .title(" Command Palette (Esc close · Enter run) ")
        .borders(Borders::ALL)
        .border_style(Style::default().fg(theme.border_focus))
        .style(Style::default().bg(theme.bg_panel).fg(theme.fg));
    let inner = block.inner(rect);
    frame.render_widget(block, rect);
    let rows = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Length(1), Constraint::Min(1)])
        .split(inner);
    frame.render_widget(
        Paragraph::new(format!("> {}_", state.palette_query))
            .style(Style::default().bg(theme.bg_rail).fg(theme.accent)),
        rows[0],
    );
    let matches = state.filtered_palette();
    let items: Vec<ListItem> = matches
        .iter()
        .enumerate()
        .map(|(i, a)| {
            let line = if a.hint.is_empty() {
                a.label.to_string()
            } else {
                format!("{}  [{}]", a.label, a.hint)
            };
            let s = if i == state.palette_cursor {
                Style::default().bg(theme.bg_raise).fg(theme.accent)
            } else {
                Style::default().fg(theme.fg)
            };
            ListItem::new(line).style(s)
        })
        .collect();
    frame.render_widget(List::new(items), rows[1]);
}

fn render_help(frame: &mut Frame, area: Rect, theme: &Theme) {
    let rect = centered_rect(58, 16, area);
    frame.render_widget(Clear, rect);
    let help = "\
Space       Play / Pause (human override)
n / p       Next / Previous track
s           Stop playback
← / →       Seek -10s / +10s
+ / -       Volume +5% / -5%
1-5 / Tab   Switch tab (Queue/Lyrics/Browse/Library/Activity)
j / k       Move cursor
Enter       Play selected item
d / J / K   Remove / Move down / Move up in queue
c / S / r   Clear played / Shuffle / Cycle repeat
/           Search YT Music or import Spotify URL
: / Ctrl+P  Command palette (EQ, sleep, themes)
y / n / v   Approve / Reject / Inspect YT proposal
u           Undo last audited action
q / Ctrl+C  Detach UI (audio keeps playing)";
    let block = Block::default()
        .title(" Keybindings (? or Esc close) ")
        .borders(Borders::ALL)
        .border_style(Style::default().fg(theme.ice))
        .style(Style::default().bg(theme.bg_panel).fg(theme.fg));
    frame.render_widget(Paragraph::new(help).block(block), rect);
}
