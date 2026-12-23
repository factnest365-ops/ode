//! Pure `ratatui` YT Music / Spotify-style TUI app shell — zero box-soup,
//! native Ghostty/Linear calm, responsive from `80×24` up to `200×60+`.
//!
//! Shell anatomy (wide `>= 110×28`):
//!   Top bar (2):    ≡ Ode   [ / Search songs, artists, or Spotify URL ]   ● ON AIR   Queue ›
//!   Body (min):     Left Sidebar (22, collapsible w/ ≡/b) │ Center Stage │ Right Panel (Up Next | Lyrics)
//!                   (cover art hero docked in bottom of Left Sidebar)
//!   Bottom deck (3): Full-width timeline scrubber + transport controls (⏮ ▶/❚❚ ⏭, track, ♥ ✕ ⇆ ↻ 80%)

use crate::types::PlayState;
use crate::ui::hit::{HitMap, HitTarget};
use crate::ui::state::{format_duration, ActiveTab, RightTab, UiState, MOOD_CHIPS};
use crate::ui::theme::{origin_label, play_state_lamp, Theme};
use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Clear, Gauge, List, ListItem, Paragraph, Wrap};
use ratatui::Frame;

const WIDE_MIN_W: u16 = 110;
const WIDE_MIN_H: u16 = 28;
const TOP_BAR_H: u16 = 2;
const BANNER_H: u16 = 2;
const DECK_H: u16 = 3;
const SIDEBAR_W: u16 = 22;

pub fn is_wide_layout(area: Rect) -> bool {
    area.width >= WIDE_MIN_W && area.height >= WIDE_MIN_H
}

fn right_panel_width(area: Rect) -> u16 {
    match area.width {
        0..=119 => 32,
        120..=159 => 36,
        160..=199 => 40,
        _ => 42,
    }
}

fn root_regions(area: Rect, state: &UiState) -> (Rect, Option<Rect>, Rect, Rect) {
    let has_banner = !state.pending_proposals.is_empty();
    let mut constraints = vec![Constraint::Length(TOP_BAR_H)];
    if has_banner {
        constraints.push(Constraint::Length(BANNER_H));
    }
    constraints.push(Constraint::Min(1));
    constraints.push(Constraint::Length(DECK_H));

    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints(constraints)
        .split(area);
    if has_banner {
        (chunks[0], Some(chunks[1]), chunks[2], chunks[3])
    } else {
        (chunks[0], None, chunks[1], chunks[2])
    }
}

struct BodyCols {
    sidebar: Option<Rect>,
    center: Rect,
    right: Option<Rect>,
}

fn body_cols(body: Rect, state: &UiState) -> BodyCols {
    let can_split = body.width >= WIDE_MIN_W && body.height >= 16;
    if !can_split {
        return BodyCols {
            sidebar: None,
            center: body,
            right: None,
        };
    }
    let show_sidebar = state.sidebar_open;
    let show_right = state.queue_rail_open && state.tab != ActiveTab::Queue;

    match (show_sidebar, show_right) {
        (true, true) => {
            let rw = right_panel_width(body).min(body.width.saturating_sub(SIDEBAR_W + 36));
            let cols = Layout::default()
                .direction(Direction::Horizontal)
                .constraints([
                    Constraint::Length(SIDEBAR_W),
                    Constraint::Min(36),
                    Constraint::Length(rw),
                ])
                .split(body);
            BodyCols {
                sidebar: Some(cols[0]),
                center: cols[1],
                right: Some(cols[2]),
            }
        }
        (true, false) => {
            let cols = Layout::default()
                .direction(Direction::Horizontal)
                .constraints([Constraint::Length(SIDEBAR_W), Constraint::Min(40)])
                .split(body);
            BodyCols {
                sidebar: Some(cols[0]),
                center: cols[1],
                right: None,
            }
        }
        (false, true) => {
            let rw = right_panel_width(body).min(body.width.saturating_sub(40));
            let cols = Layout::default()
                .direction(Direction::Horizontal)
                .constraints([Constraint::Min(40), Constraint::Length(rw)])
                .split(body);
            BodyCols {
                sidebar: None,
                center: cols[0],
                right: Some(cols[1]),
            }
        }
        (false, false) => BodyCols {
            sidebar: None,
            center: body,
            right: None,
        },
    }
}

fn sidebar_art_rect(sidebar: Rect) -> Option<Rect> {
    if sidebar.width < 16 || sidebar.height < 22 {
        return None;
    }
    let cols = (sidebar.width.saturating_sub(3)).min(18);
    let cols = if cols % 2 == 1 { cols - 1 } else { cols };
    let rows = (cols / 2).clamp(7, 9);
    let y = (sidebar.y + sidebar.height).saturating_sub(rows + 1);
    if y <= sidebar.y + 10 {
        return None;
    }
    Some(Rect::new(sidebar.x + 1, y, cols, rows))
}

/// Public layout hook so `run_tui` places the Kitty graphics cover art cleanly
/// inside the **left sidebar** (when open & wide), hiding it under overlays.
pub fn artwork_layout(area: Rect, state: &UiState) -> Option<Rect> {
    if !state.show_artwork || state.has_overlay() || !is_wide_layout(area) {
        return None;
    }
    let (_, _, body, _) = root_regions(area, state);
    let cols = body_cols(body, state);
    sidebar_art_rect(cols.sidebar?)
}

/// Exact timeline scrubber rect inside the bottom player deck for mouse click-to-seek.
pub fn progress_bar_rect(area: Rect, state: &UiState) -> Option<Rect> {
    if state.has_overlay() || area.width < 24 || area.height < 6 {
        return None;
    }
    let (_, _, _, deck) = root_regions(area, state);
    // Row 0 of bottom deck: " 1:05 " (7) + bar + " 3:14 " (7)
    let left_pad = 7u16;
    let right_pad = 7u16;
    let w = deck.width.saturating_sub(left_pad + right_pad);
    if w >= 6 {
        Some(Rect::new(deck.x + left_pad, deck.y, w, 1))
    } else {
        None
    }
}

/// Hit-test the hamburger button (`≡`) at top-left.
pub fn hamburger_hit(col: u16, row: u16) -> bool {
    row == 0 && col <= 4
}

/// Hit-test the persistent top search bar.
pub fn search_bar_hit(area: Rect, col: u16, row: u16) -> bool {
    if row != 0 || area.width < 50 {
        return false;
    }
    let start = 11u16;
    let end = area.width.saturating_sub(24);
    col >= start && col < end
}

/// Hit-test top-bar navigation (kept for narrow/test compatibility).
pub fn top_bar_tab_at(area: Rect, _state: &UiState, col: u16, row: u16) -> Option<ActiveTab> {
    if row != 0 || !is_wide_layout(area) {
        return None;
    }
    if (4..=9).contains(&col) {
        return Some(ActiveTab::NowPlaying);
    }
    None
}

/// Hit-test left sidebar primary nav items (`Home`, `Explore`, `Library`).
pub fn sidebar_nav_hit(area: Rect, state: &UiState, col: u16, row: u16) -> Option<ActiveTab> {
    if !is_wide_layout(area) || !state.sidebar_open {
        return None;
    }
    let (_, _, body, _) = root_regions(area, state);
    let cols = body_cols(body, state);
    let sb = cols.sidebar?;
    if col < sb.x || col >= sb.x + sb.width {
        return None;
    }
    match row.checked_sub(sb.y + 1) {
        Some(0) => Some(ActiveTab::NowPlaying),
        Some(1) => Some(ActiveTab::ForYou),
        Some(2) => Some(ActiveTab::Library),
        _ => None,
    }
}

/// Hit-test right panel header tabs (`Up Next` | `Lyrics`).
pub fn right_tab_hit(area: Rect, state: &UiState, col: u16, row: u16) -> Option<RightTab> {
    if !is_wide_layout(area) || !state.queue_rail_open {
        return None;
    }
    let (_, _, body, _) = root_regions(area, state);
    let cols = body_cols(body, state);
    let rp = cols.right?;
    if row != rp.y || col < rp.x + 2 || col >= rp.x + rp.width {
        return None;
    }
    let rel = col - (rp.x + 2);
    if rel <= 8 {
        Some(RightTab::UpNext)
    } else if (10..=18).contains(&rel) {
        Some(RightTab::Lyrics)
    } else {
        None
    }
}

pub fn render(frame: &mut Frame, state: &UiState, theme: &Theme) {
    let mut hits = HitMap::new();
    render_with_hits(frame, state, theme, &mut hits);
}

/// Primary render entry point that also populates `hits` with the exact drawn
/// `Rect` of every interactive element (zero coordinate duplication).
pub fn render_with_hits(frame: &mut Frame, state: &UiState, theme: &Theme, hits: &mut HitMap) {
    hits.clear();
    let area = frame.area();
    frame.render_widget(
        Block::default().style(Style::default().bg(theme.bg_base).fg(theme.fg)),
        area,
    );

    let (top_area, banner_area, body_area, deck_area) = root_regions(area, state);
    render_top_bar(frame, top_area, area, state, theme, hits);
    if let Some(ba) = banner_area {
        render_approval_banner(frame, ba, state, theme);
    }

    let wide = is_wide_layout(area);
    let cols = body_cols(body_area, state);

    if let Some(sb) = cols.sidebar {
        render_sidebar(frame, sb, state, theme, hits);
    }
    render_center_stage(frame, cols.center, wide, state, theme, hits);
    if let Some(rp) = cols.right {
        render_right_panel(frame, rp, state, theme, hits);
    } else if !wide && state.queue_drawer_open {
        render_queue_drawer(frame, body_area, state, theme, hits);
    }

    render_player_deck(frame, deck_area, state, theme, hits);

    if state.inspect_proposal {
        hits.push(area, HitTarget::OverlayClose);
        render_proposal_modal(frame, area, state, theme);
    } else if state.palette_open {
        hits.push(area, HitTarget::OverlayClose);
        render_palette(frame, area, state, theme, hits);
    } else if state.help_open {
        hits.push(area, HitTarget::OverlayClose);
        render_help(frame, area, theme);
    } else if state.creating_playlist {
        hits.push(area, HitTarget::OverlayClose);
        render_new_playlist_modal(frame, area, state, theme);
    }
}

fn render_top_bar(
    frame: &mut Frame,
    area: Rect,
    full: Rect,
    state: &UiState,
    theme: &Theme,
    hits: &mut HitMap,
) {
    if area.height == 0 {
        return;
    }
    let bar = Rect::new(area.x, area.y, area.width, 1);
    let wide = is_wide_layout(full);
    let lamp_color = match state.state {
        PlayState::Playing => theme.on_air,
        PlayState::Paused => theme.paused,
        PlayState::Stopped => theme.fg_dim,
    };
    let lamp = play_state_lamp(state.state.as_str());

    let queue_hint = if wide {
        if state.queue_rail_open {
            "Queue ›"
        } else {
            "Queue ‹"
        }
    } else if state.queue_drawer_open {
        "Queue ×"
    } else {
        "Queue ‹"
    };

    let right_w = (lamp.chars().count() + queue_hint.chars().count() + 4) as u16;
    let right_x = bar.x + bar.width.saturating_sub(right_w);

    frame.render_widget(
        Block::default().style(Style::default().bg(theme.bg_base)),
        bar,
    );

    // Left: hamburger + Ode logo
    let ham_fg = if state.sidebar_open && wide {
        theme.fg
    } else {
        theme.fg_muted
    };
    let brand_line = Line::from(vec![
        Span::raw(" "),
        Span::styled("≡ ", Style::default().fg(ham_fg)),
        Span::styled(
            "Ode",
            Style::default().fg(theme.fg).add_modifier(Modifier::BOLD),
        ),
    ]);
    frame.render_widget(
        Paragraph::new(brand_line),
        Rect::new(bar.x, bar.y, 10.min(bar.width), 1),
    );
    hits.push(
        Rect::new(bar.x, bar.y, 4.min(bar.width), 1),
        HitTarget::ToggleSidebar,
    );
    if bar.width > 4 {
        hits.push(
            Rect::new(bar.x + 4, bar.y, 6.min(bar.width - 4), 1),
            HitTarget::NavTab(ActiveTab::NowPlaying),
        );
    }

    // Center: persistent search bar (clickable or `/`)
    let search_x = bar.x + 11;
    let search_w = right_x.saturating_sub(search_x + 2);
    if search_w >= 18 {
        let search_rect = Rect::new(search_x, bar.y, search_w, 1);
        hits.push(search_rect, HitTarget::FocusSearch);
        let bg = if state.browse_editing {
            theme.bg_raise
        } else {
            theme.bg_panel
        };
        let content = if state.browse_query.is_empty() && !state.browse_editing {
            Line::from(vec![
                Span::styled(" / ", Style::default().fg(theme.accent)),
                Span::styled(
                    "Search songs, artists, albums, or Spotify URL",
                    Style::default().fg(theme.fg_dim),
                ),
            ])
        } else {
            Line::from(vec![
                Span::styled(" / ", Style::default().fg(theme.accent)),
                Span::styled(state.browse_query.clone(), Style::default().fg(theme.fg)),
                Span::styled(
                    if state.browse_editing { "▎" } else { "" },
                    Style::default().fg(theme.accent),
                ),
            ])
        };
        frame.render_widget(
            Paragraph::new(content).style(Style::default().bg(bg)),
            search_rect,
        );
    }

    // Right: status lamp + Queue rail toggle
    let right_line = Line::from(vec![
        Span::styled(
            lamp,
            Style::default().fg(lamp_color).add_modifier(Modifier::BOLD),
        ),
        Span::raw("   "),
        Span::styled(queue_hint, Style::default().fg(theme.fg_muted)),
        Span::raw(" "),
    ]);
    frame.render_widget(
        Paragraph::new(right_line),
        Rect::new(right_x, bar.y, right_w.min(bar.width), 1),
    );
    let q_w = (queue_hint.chars().count() + 2) as u16;
    if bar.width >= q_w {
        hits.push(
            Rect::new(bar.x + bar.width - q_w, bar.y, q_w, 1),
            HitTarget::ToggleRightPanel,
        );
    }

    if area.height >= 2 {
        render_hairline(frame, Rect::new(area.x, area.y + 1, area.width, 1), theme);
    }
}

fn render_hairline(frame: &mut Frame, area: Rect, theme: &Theme) {
    if area.width == 0 || area.height == 0 {
        return;
    }
    frame.render_widget(
        Paragraph::new(Span::styled(
            "─".repeat(area.width as usize),
            Style::default().fg(theme.border),
        )),
        area,
    );
}

fn render_sidebar(
    frame: &mut Frame,
    area: Rect,
    state: &UiState,
    theme: &Theme,
    hits: &mut HitMap,
) {
    frame.render_widget(
        Block::default().style(Style::default().bg(theme.bg_rail).fg(theme.fg)),
        area,
    );
    // Single vertical divider on the right edge (zero box soup).
    for row in area.y..area.y + area.height {
        frame.render_widget(
            Paragraph::new(Span::styled("│", Style::default().fg(theme.border))),
            Rect::new(area.x + area.width - 1, row, 1, 1),
        );
    }
    let inner_w = area.width.saturating_sub(2);
    let inner_x = area.x + 1;
    let mut y = area.y + 1;

    // Primary nav: Home / Explore / Library
    let nav_items = [
        (ActiveTab::NowPlaying, "Home"),
        (ActiveTab::ForYou, "Explore"),
        (ActiveTab::Library, "Library"),
    ];
    for (tab, label) in nav_items {
        if y >= area.y + area.height {
            break;
        }
        let active = state.tab == tab;
        let bg = if active {
            theme.bg_raise
        } else {
            theme.bg_rail
        };
        let line = Line::from(vec![
            Span::styled(
                if active { "▌ " } else { "  " },
                Style::default().fg(theme.accent),
            ),
            Span::styled(
                label,
                Style::default()
                    .fg(if active { theme.fg } else { theme.fg_muted })
                    .add_modifier(if active {
                        Modifier::BOLD
                    } else {
                        Modifier::empty()
                    }),
            ),
        ]);
        let nav_rect = Rect::new(inner_x, y, inner_w, 1);
        frame.render_widget(
            Paragraph::new(line).style(Style::default().bg(bg)),
            nav_rect,
        );
        hits.push(nav_rect, HitTarget::NavTab(tab));
        y += 1;
    }

    y += 1;
    if y < area.y + area.height {
        render_hairline(
            frame,
            Rect::new(inner_x, y, inner_w.saturating_sub(1), 1),
            theme,
        );
        y += 1;
    }
    if y < area.y + area.height {
        frame.render_widget(
            Paragraph::new(Span::styled(
                " Playlists",
                Style::default()
                    .fg(theme.fg_dim)
                    .add_modifier(Modifier::BOLD),
            )),
            Rect::new(inner_x, y, inner_w, 1),
        );
        y += 1;
    }
    let art_top = sidebar_art_rect(area)
        .map(|r| r.y.saturating_sub(1))
        .unwrap_or(area.y + area.height);
    for pl in &state.sidebar_playlists {
        if y >= art_top {
            break;
        }
        let name = truncate_chars(&pl.name, inner_w.saturating_sub(3) as usize);
        let pl_rect = Rect::new(inner_x, y, inner_w, 1);
        frame.render_widget(
            Paragraph::new(Line::from(vec![
                Span::styled("  ♫ ", Style::default().fg(theme.fg_dim)),
                Span::styled(name, Style::default().fg(theme.fg_muted)),
            ])),
            pl_rect,
        );
        hits.push(pl_rect, HitTarget::Playlist(pl.id));
        y += 1;
    }
    if y < art_top {
        let new_rect = Rect::new(inner_x, y, inner_w, 1);
        frame.render_widget(
            Paragraph::new(Line::from(vec![
                Span::styled("  + ", Style::default().fg(theme.accent)),
                Span::styled("New playlist", Style::default().fg(theme.fg_muted)),
            ])),
            new_rect,
        );
        hits.push(new_rect, HitTarget::NewPlaylist);
    }

    // Cover art hero docked cleanly at the bottom of the left sidebar!
    if let Some(art) = sidebar_art_rect(area) {
        render_art_placeholder(frame, art, state, theme);
    }
}

fn render_approval_banner(frame: &mut Frame, area: Rect, state: &UiState, theme: &Theme) {
    let p = &state.pending_proposals[0];
    let count = state.pending_proposals.len();
    frame.render_widget(
        Block::default().style(Style::default().bg(theme.bg_raise)),
        area,
    );
    let l1 = Line::from(vec![
        Span::styled("▌ ", Style::default().fg(theme.warn)),
        Span::styled(
            format!("APPROVAL REQUIRED ({count})"),
            Style::default().fg(theme.warn).add_modifier(Modifier::BOLD),
        ),
        Span::styled(
            format!("  {} — {}", p.action, p.reason),
            Style::default().fg(theme.fg),
        ),
    ]);
    frame.render_widget(
        Paragraph::new(l1).wrap(Wrap { trim: true }),
        Rect::new(area.x, area.y, area.width, 1),
    );
    if area.height >= 2 {
        let l2 = Line::from(vec![
            Span::styled("▌ ", Style::default().fg(theme.warn)),
            Span::styled(
                "y",
                Style::default().fg(theme.fg).add_modifier(Modifier::BOLD),
            ),
            Span::styled(" approve   ", Style::default().fg(theme.fg_muted)),
            Span::styled(
                "n",
                Style::default().fg(theme.fg).add_modifier(Modifier::BOLD),
            ),
            Span::styled(" reject   ", Style::default().fg(theme.fg_muted)),
            Span::styled(
                "v",
                Style::default().fg(theme.fg).add_modifier(Modifier::BOLD),
            ),
            Span::styled(" inspect   ", Style::default().fg(theme.fg_muted)),
            Span::styled(
                format!("token {}", p.token),
                Style::default().fg(theme.fg_dim),
            ),
        ]);
        frame.render_widget(
            Paragraph::new(l2),
            Rect::new(area.x, area.y + 1, area.width, 1),
        );
    }
}

fn render_center_stage(
    frame: &mut Frame,
    area: Rect,
    wide: bool,
    state: &UiState,
    theme: &Theme,
    hits: &mut HitMap,
) {
    frame.render_widget(
        Block::default().style(Style::default().bg(theme.bg_panel).fg(theme.fg)),
        area,
    );
    match state.tab {
        ActiveTab::NowPlaying => render_home(frame, area, wide, state, theme, hits),
        ActiveTab::Queue => render_queue_list(frame, area, state, theme, true, hits),
        ActiveTab::Lyrics => render_lyrics(frame, area, state, theme, true),
        ActiveTab::ForYou => render_for_you(frame, area, state, theme, hits),
        ActiveTab::Browse => render_browse(frame, area, state, theme, hits),
        ActiveTab::Library => render_library(frame, area, state, theme, hits),
        ActiveTab::Activity => render_activity(frame, area, state, theme),
        ActiveTab::Playlist => render_playlist(frame, area, state, theme, hits),
    }
}

fn render_mood_chips(
    frame: &mut Frame,
    area: Rect,
    state: &UiState,
    theme: &Theme,
    hits: &mut HitMap,
) {
    let mut spans = Vec::new();
    let mut x = area.x;
    for (idx, label) in MOOD_CHIPS.iter().enumerate() {
        let active = idx == state.active_mood_chip;
        let style = if active {
            Style::default()
                .bg(theme.bg_raise)
                .fg(theme.fg)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default().bg(theme.bg_panel).fg(theme.fg_muted)
        };
        let chip_txt = format!(" {label} ");
        let cw = chip_txt.chars().count() as u16;
        if x + cw <= area.x + area.width {
            hits.push(Rect::new(x, area.y, cw, 1), HitTarget::MoodChip(idx));
        }
        x = x.saturating_add(cw + 1);
        spans.push(Span::styled(chip_txt, style));
        spans.push(Span::raw(" "));
    }
    frame.render_widget(Paragraph::new(Line::from(spans)), area);
}

fn render_home(
    frame: &mut Frame,
    area: Rect,
    _wide: bool,
    state: &UiState,
    theme: &Theme,
    hits: &mut HitMap,
) {
    let pad = if area.width >= 60 { 3 } else { 1 };
    let inner = Rect::new(
        area.x + pad,
        area.y + 1,
        area.width.saturating_sub(pad * 2),
        area.height.saturating_sub(1),
    );
    if inner.height < 4 || inner.width < 16 {
        return;
    }

    let mut y = inner.y;
    // Row 0: Mood chips (YouTube Music style)
    render_mood_chips(
        frame,
        Rect::new(inner.x, y, inner.width, 1),
        state,
        theme,
        hits,
    );
    y += 2;

    // Now playing quick strip when sidebar is closed or screen narrow
    if !state.sidebar_open || area.width < WIDE_MIN_W {
        if let Some(cur) = &state.current {
            if y < inner.y + inner.height {
                let artist = cur.track.artist.as_deref().unwrap_or("");
                let line = Line::from(vec![
                    Span::styled("▶ ", Style::default().fg(theme.accent)),
                    Span::styled(
                        cur.track.title.clone(),
                        Style::default().fg(theme.fg).add_modifier(Modifier::BOLD),
                    ),
                    Span::styled(
                        if artist.is_empty() {
                            String::new()
                        } else {
                            format!("  ·  {artist}")
                        },
                        Style::default().fg(theme.fg_muted),
                    ),
                ]);
                frame.render_widget(Paragraph::new(line), Rect::new(inner.x, y, inner.width, 1));
                y += 2;
            }
        }
    }

    // Section: Quick Picks / Recommended For You
    if y >= inner.y + inner.height {
        return;
    }
    let ctx = state
        .for_you_context
        .as_deref()
        .unwrap_or("personalized · local taste");
    let hdr = Line::from(vec![
        Span::styled(
            "Quick picks",
            Style::default().fg(theme.fg).add_modifier(Modifier::BOLD),
        ),
        Span::styled(format!("  {ctx}"), Style::default().fg(theme.fg_dim)),
    ]);
    frame.render_widget(Paragraph::new(hdr), Rect::new(inner.x, y, inner.width, 1));
    y += 1;
    if y < inner.y + inner.height {
        render_hairline(frame, Rect::new(inner.x, y, inner.width, 1), theme);
        y += 1;
    }

    let remaining = (inner.y + inner.height).saturating_sub(y);
    if remaining == 0 {
        return;
    }
    // Reserve space for a "Your playlists" section when playlists exist.
    let playlist_section_h: u16 = if !state.sidebar_playlists.is_empty() {
        // header + hairline + up to 4 playlist rows (2 lines per row = spacious) capped by remaining
        let rows = (state.sidebar_playlists.len().min(4) as u16).saturating_mul(2);
        (2 + rows).min(remaining.saturating_sub(4))
    } else {
        0
    };
    let list_h = remaining.saturating_sub(playlist_section_h);
    let list_area = Rect::new(inner.x, y, inner.width, list_h);

    if !state.for_you_items.is_empty() {
        let row_h: u16 = 2; // spacious rows
        let visible = (list_area.height / row_h).max(1) as usize;
        let total = state.for_you_items.len();
        let sel_idx = state.for_you_cursor.min(total.saturating_sub(1));
        let off = if visible == 0 {
            0
        } else if sel_idx >= visible {
            sel_idx + 1 - visible
        } else {
            0
        };
        for (row_i, item_i) in (off..(off + visible).min(total)).enumerate() {
            let item = &state.for_you_items[item_i];
            let sel = item_i == state.for_you_cursor && !state.queue_focus;
            let row_y = list_area.y + (row_i as u16 * row_h);
            if row_y + row_h > list_area.y + list_area.height {
                break;
            }
            let bg = if sel { theme.bg_raise } else { theme.bg_panel };
            frame.render_widget(
                Block::default().style(Style::default().bg(bg)),
                Rect::new(list_area.x, row_y, list_area.width, row_h),
            );
            let dur = item
                .duration_secs
                .map(|d| format_duration(d as f64))
                .unwrap_or_default();
            let reason = origin_label(&item.reason);
            let title = truncate_chars(
                &item.title,
                list_area
                    .width
                    .saturating_sub(dur.chars().count() as u16 + 12) as usize,
            );
            let gap = list_area
                .width
                .saturating_sub((title.chars().count() + dur.chars().count() + 8) as u16)
                as usize;
            let l1 = Line::from(vec![
                Span::styled(
                    if sel { "▌ " } else { "  " },
                    Style::default().fg(theme.accent),
                ),
                Span::styled(
                    format!("{:02}  ", item_i + 1),
                    Style::default().fg(theme.fg_dim),
                ),
                Span::styled(
                    title,
                    Style::default().fg(theme.fg).add_modifier(if sel {
                        Modifier::BOLD
                    } else {
                        Modifier::empty()
                    }),
                ),
                Span::raw(" ".repeat(gap)),
                Span::styled(dur, Style::default().fg(theme.fg_dim)),
            ]);
            let sub_left = truncate_chars(
                &item.artist,
                list_area
                    .width
                    .saturating_sub(reason.chars().count() as u16 + 10) as usize,
            );
            let sub_gap = list_area
                .width
                .saturating_sub((sub_left.chars().count() + reason.chars().count() + 6) as u16)
                as usize;
            let l2 = Line::from(vec![
                Span::styled("    ", Style::default().fg(theme.fg_dim)),
                Span::styled(sub_left, Style::default().fg(theme.fg_muted)),
                Span::raw(" ".repeat(sub_gap)),
                Span::styled(reason, Style::default().fg(theme.fg_dim)),
            ]);
            frame.render_widget(
                Paragraph::new(l1),
                Rect::new(list_area.x, row_y, list_area.width, 1),
            );
            if row_y + 1 < list_area.y + list_area.height {
                frame.render_widget(
                    Paragraph::new(l2),
                    Rect::new(list_area.x, row_y + 1, list_area.width, 1),
                );
            }
            hits.push(
                Rect::new(
                    list_area.x,
                    row_y,
                    list_area.width,
                    row_h.min((list_area.y + list_area.height).saturating_sub(row_y)),
                ),
                HitTarget::ForYouRow(item_i),
            );
        }
    } else if !state.queue.is_empty() {
        let count = state.queue.len().min((list_h as usize).max(1));
        let items: Vec<ListItem> = state
            .queue
            .iter()
            .take(count)
            .map(|q| {
                let is_cur = state
                    .current
                    .as_ref()
                    .map(|c| c.item_id == q.item_id)
                    .unwrap_or(false);
                let artist = q.track.artist.as_deref().unwrap_or("");
                let orig = origin_label(&q.origin);
                let dur = q
                    .track
                    .duration_secs
                    .map(|d| format_duration(d as f64))
                    .unwrap_or_default();
                let left = if artist.is_empty() {
                    q.track.title.clone()
                } else {
                    format!("{}  ·  {}", q.track.title, artist)
                };
                let left = truncate_chars(
                    &left,
                    list_area
                        .width
                        .saturating_sub(dur.chars().count() as u16 + 10)
                        as usize,
                );
                let gap = list_area.width.saturating_sub(
                    (left.chars().count() + dur.chars().count() + orig.chars().count() + 8) as u16,
                ) as usize;
                let line = Line::from(vec![
                    Span::styled(
                        if is_cur { "▶ " } else { "  " },
                        Style::default().fg(theme.accent),
                    ),
                    Span::styled(
                        left,
                        Style::default().fg(if is_cur { theme.accent } else { theme.fg }),
                    ),
                    Span::raw(" ".repeat(gap)),
                    Span::styled(format!("{orig}  "), Style::default().fg(theme.fg_dim)),
                    Span::styled(dur, Style::default().fg(theme.fg_dim)),
                ]);
                ListItem::new(line)
            })
            .collect();
        frame.render_widget(List::new(items), list_area);
        for row_i in 0..(count.min(list_area.height as usize)) {
            hits.push(
                Rect::new(list_area.x, list_area.y + row_i as u16, list_area.width, 1),
                HitTarget::QueueRow(row_i),
            );
        }
    } else {
        frame.render_widget(
            Paragraph::new(vec![
                Line::raw(""),
                Line::from(Span::styled(
                    "Press / to search YouTube Music or paste a Spotify playlist URL.",
                    Style::default().fg(theme.fg_muted),
                )),
                Line::from(Span::styled(
                    "Press R on Explore to generate your local For You mix.",
                    Style::default().fg(theme.fg_dim),
                )),
            ]),
            list_area,
        );
    }

    // Section: Your playlists (when they exist)
    if !state.sidebar_playlists.is_empty() && playlist_section_h >= 4 {
        let mut py = list_area.y + list_area.height;
        if py + 2 <= inner.y + inner.height {
            let hdr = Line::from(vec![
                Span::styled(
                    "Your playlists",
                    Style::default().fg(theme.fg).add_modifier(Modifier::BOLD),
                ),
                Span::styled(
                    format!("  {}", state.sidebar_playlists.len()),
                    Style::default().fg(theme.fg_dim),
                ),
            ]);
            frame.render_widget(Paragraph::new(hdr), Rect::new(inner.x, py, inner.width, 1));
            py += 1;
            if py < inner.y + inner.height {
                render_hairline(frame, Rect::new(inner.x, py, inner.width, 1), theme);
                py += 1;
            }
            for pl in state.sidebar_playlists.iter().take(4) {
                if py + 1 > inner.y + inner.height {
                    break;
                }
                let meta = format!("{} tracks", pl.item_count);
                let name = truncate_chars(
                    &pl.name,
                    inner.width.saturating_sub(meta.chars().count() as u16 + 10) as usize,
                );
                let gap = inner
                    .width
                    .saturating_sub((name.chars().count() + meta.chars().count() + 6) as u16)
                    as usize;
                let line = Line::from(vec![
                    Span::styled("  ♫ ", Style::default().fg(theme.fg_dim)),
                    Span::styled(name, Style::default().fg(theme.fg)),
                    Span::raw(" ".repeat(gap)),
                    Span::styled(meta, Style::default().fg(theme.fg_dim)),
                ]);
                let row = Rect::new(inner.x, py, inner.width, 1);
                frame.render_widget(Paragraph::new(line), row);
                hits.push(row, HitTarget::Playlist(pl.id));
                py += 1;
            }
        }
    }
}

fn render_art_placeholder(frame: &mut Frame, art: Rect, state: &UiState, theme: &Theme) {
    frame.render_widget(
        Block::default().style(Style::default().bg(theme.bg_raise)),
        art,
    );
    let cy = art.y + art.height / 2;
    let glyph = if state.current.is_some() { "♪" } else { "·" };
    let gx = art.x + art.width / 2;
    if gx < art.x + art.width && cy < art.y + art.height {
        frame.render_widget(
            Paragraph::new(Span::styled(glyph, Style::default().fg(theme.fg_dim))),
            Rect::new(gx, cy, 1, 1),
        );
    }
}

fn render_right_panel(
    frame: &mut Frame,
    area: Rect,
    state: &UiState,
    theme: &Theme,
    hits: &mut HitMap,
) {
    frame.render_widget(
        Block::default().style(Style::default().bg(theme.bg_rail).fg(theme.fg)),
        area,
    );
    for row in area.y..area.y + area.height {
        frame.render_widget(
            Paragraph::new(Span::styled("│", Style::default().fg(theme.border))),
            Rect::new(area.x, row, 1, 1),
        );
    }
    let inner = Rect::new(
        area.x + 2,
        area.y,
        area.width.saturating_sub(3),
        area.height,
    );
    if inner.height < 3 || inner.width < 12 {
        return;
    }

    // Header: Up Next | Lyrics   (q hide)
    let up_next_style = if state.right_tab == RightTab::UpNext {
        Style::default().fg(theme.fg).add_modifier(Modifier::BOLD)
    } else {
        Style::default().fg(theme.fg_dim)
    };
    let lyr_style = if state.right_tab == RightTab::Lyrics {
        Style::default().fg(theme.fg).add_modifier(Modifier::BOLD)
    } else {
        Style::default().fg(theme.fg_dim)
    };
    let hide = "q hide";
    let gap = (inner.width as usize).saturating_sub(18 + hide.len());
    let hdr = Line::from(vec![
        Span::styled("Up Next", up_next_style),
        Span::styled("  │  ", Style::default().fg(theme.border)),
        Span::styled("Lyrics", lyr_style),
        Span::raw(" ".repeat(gap)),
        Span::styled(hide, Style::default().fg(theme.fg_dim)),
    ]);
    frame.render_widget(
        Paragraph::new(hdr),
        Rect::new(inner.x, inner.y, inner.width, 1),
    );
    hits.push(
        Rect::new(inner.x, inner.y, 9.min(inner.width), 1),
        HitTarget::RightTab(RightTab::UpNext),
    );
    if inner.width > 12 {
        hits.push(
            Rect::new(inner.x + 12, inner.y, 7.min(inner.width - 12), 1),
            HitTarget::RightTab(RightTab::Lyrics),
        );
    }
    if inner.width >= 8 {
        hits.push(
            Rect::new(inner.x + inner.width - 7, inner.y, 7, 1),
            HitTarget::ToggleRightPanel,
        );
    }
    render_hairline(
        frame,
        Rect::new(inner.x, inner.y + 1, inner.width, 1),
        theme,
    );

    let body = Rect::new(
        inner.x,
        inner.y + 2,
        inner.width,
        inner.height.saturating_sub(2),
    );
    match state.right_tab {
        RightTab::UpNext => render_queue_items(frame, body, state, theme, false, hits),
        RightTab::Lyrics => render_lyrics(frame, body, state, theme, false),
    }
}

fn render_queue_drawer(
    frame: &mut Frame,
    body: Rect,
    state: &UiState,
    theme: &Theme,
    hits: &mut HitMap,
) {
    let dw = body.width.saturating_sub(14).clamp(32, 48).min(body.width);
    let drawer = Rect::new(body.x + body.width - dw, body.y, dw, body.height);
    frame.render_widget(Clear, drawer);
    render_right_panel(frame, drawer, state, theme, hits);
}

fn render_queue_list(
    frame: &mut Frame,
    area: Rect,
    state: &UiState,
    theme: &Theme,
    full_page: bool,
    hits: &mut HitMap,
) {
    let pad = if area.width >= 60 { 3 } else { 1 };
    let inner = Rect::new(
        area.x + pad,
        area.y + 1,
        area.width.saturating_sub(pad * 2),
        area.height.saturating_sub(1),
    );
    if inner.height < 3 {
        return;
    }
    let hdr = Line::from(vec![
        Span::styled(
            "Queue",
            Style::default().fg(theme.fg).add_modifier(Modifier::BOLD),
        ),
        Span::styled(
            format!("  {}", state.queue.len()),
            Style::default().fg(theme.fg_dim),
        ),
    ]);
    frame.render_widget(
        Paragraph::new(hdr),
        Rect::new(inner.x, inner.y, inner.width, 1),
    );
    render_hairline(
        frame,
        Rect::new(inner.x, inner.y + 1, inner.width, 1),
        theme,
    );
    let body = Rect::new(
        inner.x,
        inner.y + 2,
        inner.width,
        inner.height.saturating_sub(2),
    );
    render_queue_items(frame, body, state, theme, full_page, hits);
}

fn render_queue_items(
    frame: &mut Frame,
    list_area: Rect,
    state: &UiState,
    theme: &Theme,
    full_page: bool,
    hits: &mut HitMap,
) {
    if list_area.height == 0 || list_area.width < 8 {
        return;
    }
    if state.queue.is_empty() {
        frame.render_widget(
            Paragraph::new(vec![
                Line::raw(""),
                Line::from(Span::styled(
                    "Nothing queued.",
                    Style::default().fg(theme.fg_muted),
                )),
                Line::from(Span::styled(
                    "Search above or press F for For You.",
                    Style::default().fg(theme.fg_dim),
                )),
            ]),
            list_area,
        );
        return;
    }
    let two_line = list_area.height >= 10 && list_area.width >= 24;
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
            let is_sel = idx == state.queue_cursor && (state.queue_focus || full_page);
            let sel_bar = if is_sel { "▌" } else { " " };
            let play_mark = if is_cur { "▶" } else { " " };
            let dur = q
                .track
                .duration_secs
                .map(|d| format_duration(d as f64))
                .unwrap_or_default();
            let artist = q.track.artist.as_deref().unwrap_or("");
            let bg = if is_sel {
                theme.bg_raise
            } else if full_page {
                theme.bg_panel
            } else {
                theme.bg_rail
            };
            let title_fg = if is_cur { theme.accent } else { theme.fg };

            if two_line {
                let prefix_len = 3;
                let max_t = (list_area.width as usize)
                    .saturating_sub(prefix_len + dur.len() + 1)
                    .max(6);
                let t = truncate_chars(&q.track.title, max_t);
                let gap = (list_area.width as usize)
                    .saturating_sub(prefix_len + t.chars().count() + dur.len());
                let l1 = Line::from(vec![
                    Span::styled(
                        sel_bar,
                        Style::default().fg(if is_sel { theme.accent } else { theme.fg_dim }),
                    ),
                    Span::styled(
                        format!("{play_mark} "),
                        Style::default().fg(if is_cur { theme.accent } else { theme.fg_dim }),
                    ),
                    Span::styled(
                        t,
                        Style::default()
                            .fg(title_fg)
                            .add_modifier(if is_cur || is_sel {
                                Modifier::BOLD
                            } else {
                                Modifier::empty()
                            }),
                    ),
                    Span::raw(" ".repeat(gap)),
                    Span::styled(dur, Style::default().fg(theme.fg_dim)),
                ]);
                let sub = truncate_chars(artist, (list_area.width as usize).saturating_sub(3));
                let l2 = Line::from(vec![
                    Span::styled(
                        if is_sel { "▌  " } else { "   " },
                        Style::default().fg(theme.accent),
                    ),
                    Span::styled(sub, Style::default().fg(theme.fg_muted)),
                ]);
                ListItem::new(vec![l1, l2]).style(Style::default().bg(bg))
            } else {
                let max_t = (list_area.width as usize).saturating_sub(4 + dur.len());
                let t = truncate_chars(&q.track.title, max_t.max(6));
                let gap =
                    (list_area.width as usize).saturating_sub(3 + t.chars().count() + dur.len());
                ListItem::new(Line::from(vec![
                    Span::styled(
                        format!("{sel_bar}{play_mark} "),
                        Style::default().fg(if is_cur || is_sel {
                            theme.accent
                        } else {
                            theme.fg_dim
                        }),
                    ),
                    Span::styled(t, Style::default().fg(title_fg)),
                    Span::raw(" ".repeat(gap)),
                    Span::styled(dur, Style::default().fg(theme.fg_dim)),
                ]))
                .style(Style::default().bg(bg))
            }
        })
        .collect();
    let mut ls = ratatui::widgets::ListState::default();
    let sel = if state.queue_focus || full_page {
        state.queue_cursor
    } else {
        state
            .current
            .as_ref()
            .and_then(|c| state.queue.iter().position(|q| q.item_id == c.item_id))
            .unwrap_or(state.queue_cursor)
    };
    ls.select(Some(sel.min(state.queue.len().saturating_sub(1))));
    frame.render_stateful_widget(List::new(items), list_area, &mut ls);
    let off = ls.offset();
    let row_h: u16 = if two_line { 2 } else { 1 };
    let vis = (list_area.height / row_h) as usize;
    for r in 0..vis {
        let idx = off + r;
        if idx < state.queue.len() {
            hits.push(
                Rect::new(
                    list_area.x,
                    list_area.y + (r as u16) * row_h,
                    list_area.width,
                    row_h,
                ),
                HitTarget::QueueRow(idx),
            );
        }
    }
}

fn render_lyrics(frame: &mut Frame, area: Rect, state: &UiState, theme: &Theme, full_page: bool) {
    if area.height == 0 || area.width == 0 {
        return;
    }
    let inner = if full_page {
        let pad = if area.width >= 60 { 5 } else { 2 };
        let hdr = Rect::new(
            area.x + pad,
            area.y + 1,
            area.width.saturating_sub(pad * 2),
            1,
        );
        frame.render_widget(
            Paragraph::new(Span::styled(
                "Lyrics",
                Style::default()
                    .fg(theme.fg_muted)
                    .add_modifier(Modifier::BOLD),
            )),
            hdr,
        );
        Rect::new(
            area.x + pad,
            area.y + 3,
            area.width.saturating_sub(pad * 2),
            area.height.saturating_sub(4),
        )
    } else {
        area
    };
    if inner.height == 0 || inner.width == 0 {
        return;
    }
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
                    Line::from(vec![
                        Span::styled("▸ ", Style::default().fg(theme.accent)),
                        Span::styled(
                            l.text.clone(),
                            Style::default().fg(theme.fg).add_modifier(Modifier::BOLD),
                        ),
                    ])
                } else if i < active {
                    Line::from(Span::styled(
                        format!("  {}", l.text),
                        Style::default().fg(theme.fg_muted),
                    ))
                } else {
                    Line::from(Span::styled(
                        format!("  {}", l.text),
                        Style::default().fg(theme.fg_dim),
                    ))
                }
            })
            .collect();
        frame.render_widget(Paragraph::new(lines), inner);
    } else if let Some(plain) = &state.plain_lyrics {
        frame.render_widget(
            Paragraph::new(plain.as_str())
                .style(Style::default().fg(theme.fg_muted))
                .wrap(Wrap { trim: false }),
            inner,
        );
    } else {
        frame.render_widget(
            Paragraph::new("No lyrics for this track.").style(Style::default().fg(theme.fg_dim)),
            inner,
        );
    }
}

fn render_for_you(
    frame: &mut Frame,
    area: Rect,
    state: &UiState,
    theme: &Theme,
    hits: &mut HitMap,
) {
    let pad = if area.width >= 60 { 3 } else { 1 };
    let inner = Rect::new(
        area.x + pad,
        area.y + 1,
        area.width.saturating_sub(pad * 2),
        area.height.saturating_sub(1),
    );
    if inner.height < 4 {
        return;
    }
    render_mood_chips(
        frame,
        Rect::new(inner.x, inner.y, inner.width, 1),
        state,
        theme,
        hits,
    );

    let ctx = state
        .for_you_context
        .as_deref()
        .unwrap_or("local taste · bandit + mmr");
    let hints = "Enter play  a queue  R refresh";
    let gap = (inner.width as usize).saturating_sub("For You  ".len() + ctx.len() + hints.len());
    let hdr = Line::from(vec![
        Span::styled(
            "For You",
            Style::default().fg(theme.fg).add_modifier(Modifier::BOLD),
        ),
        Span::styled(format!("  {ctx}"), Style::default().fg(theme.fg_dim)),
        Span::raw(" ".repeat(gap)),
        Span::styled(hints, Style::default().fg(theme.fg_dim)),
    ]);
    frame.render_widget(
        Paragraph::new(hdr),
        Rect::new(inner.x, inner.y + 2, inner.width, 1),
    );
    render_hairline(
        frame,
        Rect::new(inner.x, inner.y + 3, inner.width, 1),
        theme,
    );

    let list_area = Rect::new(
        inner.x,
        inner.y + 4,
        inner.width,
        inner.height.saturating_sub(4),
    );
    if state.for_you_loading {
        frame.render_widget(
            Paragraph::new("Ranking recommendations...").style(Style::default().fg(theme.fg_muted)),
            list_area,
        );
        return;
    }
    if state.for_you_items.is_empty() {
        frame.render_widget(
            Paragraph::new(vec![
                Line::raw(""),
                Line::from(Span::styled(
                    "Building your taste profile.",
                    Style::default().fg(theme.fg_muted),
                )),
                Line::from(Span::styled(
                    "Play a few tracks, or press R to fetch fresh picks.",
                    Style::default().fg(theme.fg_dim),
                )),
            ]),
            list_area,
        );
        return;
    }
    let items: Vec<ListItem> = state
        .for_you_items
        .iter()
        .enumerate()
        .map(|(i, item)| {
            let sel = i == state.for_you_cursor;
            let bar = if sel { "▌" } else { " " };
            let bg = if sel { theme.bg_raise } else { theme.bg_panel };
            let dur = item
                .duration_secs
                .map(|d| format_duration(d as f64))
                .unwrap_or_default();
            let reason = format!("[{}]", item.reason);
            let l1 = Line::from(vec![
                Span::styled(bar, Style::default().fg(theme.accent)),
                Span::styled(
                    format!(" {:02}  ", i + 1),
                    Style::default().fg(theme.fg_dim),
                ),
                Span::styled(
                    item.title.clone(),
                    Style::default().fg(theme.fg).add_modifier(if sel {
                        Modifier::BOLD
                    } else {
                        Modifier::empty()
                    }),
                ),
                Span::raw("  "),
                Span::styled(dur, Style::default().fg(theme.fg_dim)),
            ]);
            let l2 = Line::from(vec![
                Span::styled(bar, Style::default().fg(theme.accent)),
                Span::raw("     "),
                Span::styled(item.artist.clone(), Style::default().fg(theme.fg_muted)),
                Span::raw("  "),
                Span::styled(reason, Style::default().fg(theme.fg_dim)),
            ]);
            ListItem::new(vec![l1, l2]).style(Style::default().bg(bg))
        })
        .collect();
    let mut ls = ratatui::widgets::ListState::default();
    ls.select(Some(
        state
            .for_you_cursor
            .min(state.for_you_items.len().saturating_sub(1)),
    ));
    frame.render_stateful_widget(List::new(items), list_area, &mut ls);
    let off = ls.offset();
    let vis = (list_area.height / 2) as usize;
    for r in 0..vis {
        let idx = off + r;
        if idx < state.for_you_items.len() {
            hits.push(
                Rect::new(
                    list_area.x,
                    list_area.y + (r as u16) * 2,
                    list_area.width,
                    2,
                ),
                HitTarget::ForYouRow(idx),
            );
        }
    }
}

fn render_browse(frame: &mut Frame, area: Rect, state: &UiState, theme: &Theme, hits: &mut HitMap) {
    let pad = if area.width >= 60 { 3 } else { 1 };
    let inner = Rect::new(
        area.x + pad,
        area.y + 1,
        area.width.saturating_sub(pad * 2),
        area.height.saturating_sub(1),
    );
    if inner.height < 3 {
        return;
    }
    let hdr = Line::from(vec![
        Span::styled(
            "Search results",
            Style::default().fg(theme.fg).add_modifier(Modifier::BOLD),
        ),
        Span::styled(
            format!("  {} items", state.browse_results.len()),
            Style::default().fg(theme.fg_dim),
        ),
    ]);
    frame.render_widget(
        Paragraph::new(hdr),
        Rect::new(inner.x, inner.y, inner.width, 1),
    );
    render_hairline(
        frame,
        Rect::new(inner.x, inner.y + 1, inner.width, 1),
        theme,
    );
    let list_area = Rect::new(
        inner.x,
        inner.y + 2,
        inner.width,
        inner.height.saturating_sub(2),
    );
    if state.browse_results.is_empty() {
        frame.render_widget(
            Paragraph::new(
                "Type in the search bar above (/) to find songs, albums, or paste a Spotify URL.",
            )
            .style(Style::default().fg(theme.fg_dim)),
            list_area,
        );
        return;
    }
    let items: Vec<ListItem> = state
        .browse_results
        .iter()
        .enumerate()
        .map(|(i, r)| {
            let sel = i == state.browse_cursor;
            let bar = if sel { "▌ " } else { "  " };
            let bg = if sel { theme.bg_raise } else { theme.bg_panel };
            ListItem::new(Line::from(vec![
                Span::styled(bar, Style::default().fg(theme.accent)),
                Span::styled(format!("{:<8}", r.kind), Style::default().fg(theme.fg_dim)),
                Span::styled(
                    r.title.clone(),
                    Style::default().fg(theme.fg).add_modifier(if sel {
                        Modifier::BOLD
                    } else {
                        Modifier::empty()
                    }),
                ),
                Span::styled(
                    if r.subtitle.is_empty() {
                        String::new()
                    } else {
                        format!("  ·  {}", r.subtitle)
                    },
                    Style::default().fg(theme.fg_muted),
                ),
            ]))
            .style(Style::default().bg(bg))
        })
        .collect();
    let mut ls = ratatui::widgets::ListState::default();
    ls.select(Some(
        state
            .browse_cursor
            .min(state.browse_results.len().saturating_sub(1)),
    ));
    frame.render_stateful_widget(List::new(items), list_area, &mut ls);
    let off = ls.offset();
    for r in 0..list_area.height as usize {
        let idx = off + r;
        if idx < state.browse_results.len() {
            hits.push(
                Rect::new(list_area.x, list_area.y + r as u16, list_area.width, 1),
                HitTarget::BrowseRow(idx),
            );
        }
    }
}

fn render_library(
    frame: &mut Frame,
    area: Rect,
    state: &UiState,
    theme: &Theme,
    hits: &mut HitMap,
) {
    let pad = if area.width >= 60 { 3 } else { 1 };
    let inner = Rect::new(
        area.x + pad,
        area.y + 1,
        area.width.saturating_sub(pad * 2),
        area.height.saturating_sub(1),
    );
    if inner.height < 3 {
        return;
    }
    frame.render_widget(
        Paragraph::new(Span::styled(
            "Library",
            Style::default().fg(theme.fg).add_modifier(Modifier::BOLD),
        )),
        Rect::new(inner.x, inner.y, inner.width, 1),
    );
    render_hairline(
        frame,
        Rect::new(inner.x, inner.y + 1, inner.width, 1),
        theme,
    );
    let list_area = Rect::new(
        inner.x,
        inner.y + 2,
        inner.width,
        inner.height.saturating_sub(2),
    );
    if state.library_items.is_empty() {
        frame.render_widget(
            Paragraph::new("No library cache yet. Run `ode yt sync` or create playlists.")
                .style(Style::default().fg(theme.fg_dim)),
            list_area,
        );
        return;
    }
    let items: Vec<ListItem> = state
        .library_items
        .iter()
        .enumerate()
        .map(|(i, e)| {
            let sel = i == state.library_cursor;
            let bar = if sel { "▌ " } else { "  " };
            let bg = if sel { theme.bg_raise } else { theme.bg_panel };
            ListItem::new(Line::from(vec![
                Span::styled(bar, Style::default().fg(theme.accent)),
                Span::styled(
                    format!("{:<9}", e.section),
                    Style::default().fg(theme.fg_dim),
                ),
                Span::styled(
                    e.title.clone(),
                    Style::default().fg(theme.fg).add_modifier(if sel {
                        Modifier::BOLD
                    } else {
                        Modifier::empty()
                    }),
                ),
                Span::styled(
                    if e.subtitle.is_empty() {
                        String::new()
                    } else {
                        format!("  ·  {}", e.subtitle)
                    },
                    Style::default().fg(theme.fg_muted),
                ),
            ]))
            .style(Style::default().bg(bg))
        })
        .collect();
    let mut ls = ratatui::widgets::ListState::default();
    ls.select(Some(
        state
            .library_cursor
            .min(state.library_items.len().saturating_sub(1)),
    ));
    frame.render_stateful_widget(List::new(items), list_area, &mut ls);
    let off = ls.offset();
    for r in 0..list_area.height as usize {
        let idx = off + r;
        if idx < state.library_items.len() {
            hits.push(
                Rect::new(list_area.x, list_area.y + r as u16, list_area.width, 1),
                HitTarget::LibraryRow(idx),
            );
        }
    }
}

fn render_activity(frame: &mut Frame, area: Rect, state: &UiState, theme: &Theme) {
    let pad = if area.width >= 60 { 3 } else { 1 };
    let inner = Rect::new(
        area.x + pad,
        area.y + 1,
        area.width.saturating_sub(pad * 2),
        area.height.saturating_sub(1),
    );
    if inner.height < 3 {
        return;
    }
    let hdr = Line::from(vec![
        Span::styled(
            "Activity",
            Style::default().fg(theme.fg).add_modifier(Modifier::BOLD),
        ),
        Span::styled("   u undo", Style::default().fg(theme.fg_dim)),
    ]);
    frame.render_widget(
        Paragraph::new(hdr),
        Rect::new(inner.x, inner.y, inner.width, 1),
    );
    render_hairline(
        frame,
        Rect::new(inner.x, inner.y + 1, inner.width, 1),
        theme,
    );
    let list_area = Rect::new(
        inner.x,
        inner.y + 2,
        inner.width,
        inner.height.saturating_sub(2),
    );
    if state.audit_log.is_empty() {
        frame.render_widget(
            Paragraph::new("No activity yet.").style(Style::default().fg(theme.fg_dim)),
            list_area,
        );
        return;
    }
    let items: Vec<ListItem> = state
        .audit_log
        .iter()
        .map(|a| {
            ListItem::new(Line::from(vec![
                Span::styled(format!("#{:<4} ", a.id), Style::default().fg(theme.fg_dim)),
                Span::styled(
                    format!("{:<7}", a.actor),
                    Style::default().fg(theme.fg_muted),
                ),
                Span::styled(format!("{}  ", a.action), Style::default().fg(theme.fg)),
                Span::styled(a.result.clone(), Style::default().fg(theme.fg_dim)),
            ]))
        })
        .collect();
    frame.render_widget(List::new(items), list_area);
}

fn render_player_deck(
    frame: &mut Frame,
    area: Rect,
    state: &UiState,
    theme: &Theme,
    hits: &mut HitMap,
) {
    frame.render_widget(
        Block::default().style(Style::default().bg(theme.bg_base).fg(theme.fg)),
        area,
    );
    if area.height == 0 {
        return;
    }

    // Row 0: full-width timeline scrubber (`1:05 ━━━━────── 3:14`)
    let dur = state.duration_secs.unwrap_or(0.0);
    let ratio = if dur > 0.0 {
        (state.position_secs / dur).clamp(0.0, 1.0)
    } else {
        0.0
    };
    let elapsed = format!(" {:>4} ", format_duration(state.position_secs));
    let total = if dur > 0.0 {
        format!(" {:>4} ", format_duration(dur))
    } else {
        " --:--".to_string()
    };
    let bar_w = area.width.saturating_sub(14);
    frame.render_widget(
        Paragraph::new(Span::styled(elapsed, Style::default().fg(theme.fg_dim))),
        Rect::new(area.x, area.y, 7.min(area.width), 1),
    );
    if bar_w >= 4 {
        let gauge_rect = Rect::new(area.x + 7, area.y, bar_w, 1);
        let gauge = Gauge::default()
            .gauge_style(Style::default().fg(theme.accent).bg(theme.bg_raise))
            .ratio(ratio)
            .label("");
        frame.render_widget(gauge, gauge_rect);
        hits.push(gauge_rect, HitTarget::SeekBar);
    }
    if area.width >= 14 {
        frame.render_widget(
            Paragraph::new(Span::styled(total, Style::default().fg(theme.fg_dim))),
            Rect::new(area.x + area.width - 7, area.y, 7, 1),
        );
    }

    // Row 1: transport controls + song/artist/album + right action controls
    if area.height >= 2 {
        let play_glyph = match state.state {
            PlayState::Playing => "❚❚",
            _ => "▶",
        };
        let (title, sub) = match &state.current {
            Some(c) => {
                let a = c.track.artist.as_deref().unwrap_or("");
                let al = c.track.album.as_deref().unwrap_or("");
                let s = if al.is_empty() {
                    a.to_string()
                } else {
                    format!("{a} · {al}")
                };
                (c.track.title.clone(), s)
            }
            None => ("Nothing playing".to_string(), "".to_string()),
        };
        let repeat_glyph = match state.repeat {
            crate::types::RepeatMode::Off => "·",
            crate::types::RepeatMode::All => "↻",
            crate::types::RepeatMode::One => "①",
        };
        let rw: u16 = 27; // "♥  ✕  ⇆  ↻  100% " max
        let max_left = area.width.saturating_sub(rw + 1);
        let left_line = Line::from(vec![
            Span::raw("  "),
            Span::styled("⏮  ", Style::default().fg(theme.fg_muted)),
            Span::styled(
                format!("{play_glyph}  "),
                Style::default()
                    .fg(theme.accent)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled("⏭   ", Style::default().fg(theme.fg_muted)),
            Span::styled(
                truncate_chars(&title, max_left.saturating_sub(14).min(36) as usize),
                Style::default().fg(theme.fg).add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                if sub.is_empty() {
                    String::new()
                } else {
                    format!("  ·  {}", truncate_chars(&sub, 28))
                },
                Style::default().fg(theme.fg_muted),
            ),
        ]);
        frame.render_widget(
            Paragraph::new(left_line),
            Rect::new(area.x, area.y + 1, max_left, 1),
        );
        // Transport buttons on row 1: "  ⏮  ▶  ⏭"
        let ty = area.y + 1;
        hits.push(Rect::new(area.x + 1, ty, 4, 1), HitTarget::Prev);
        hits.push(Rect::new(area.x + 5, ty, 4, 1), HitTarget::Toggle);
        hits.push(Rect::new(area.x + 9, ty, 4, 1), HitTarget::Next);
        if area.width > rw {
            let rx = area.x + area.width - rw;
            let vol = format!("{:>3}% ", state.volume);
            let like_style = if state.liked_current {
                Style::default()
                    .fg(theme.accent)
                    .add_modifier(Modifier::BOLD)
            } else {
                Style::default().fg(theme.fg_muted)
            };
            let controls = Line::from(vec![
                Span::styled("♥  ", like_style),
                Span::styled("✕  ", Style::default().fg(theme.fg_muted)),
                Span::styled(
                    "⇆  ",
                    Style::default().fg(if state.shuffle {
                        theme.accent
                    } else {
                        theme.fg_muted
                    }),
                ),
                Span::styled(
                    format!("{repeat_glyph}  "),
                    Style::default().fg(if state.repeat == crate::types::RepeatMode::Off {
                        theme.fg_muted
                    } else {
                        theme.accent
                    }),
                ),
                Span::styled(vol, Style::default().fg(theme.fg_muted)),
            ]);
            frame.render_widget(Paragraph::new(controls), Rect::new(rx, ty, rw, 1));
            // Right action controls: "♥  ✕  ⇆  ↻  80% "
            hits.push(Rect::new(rx, ty, 3, 1), HitTarget::Like);
            hits.push(Rect::new(rx + 3, ty, 3, 1), HitTarget::Dislike);
            hits.push(Rect::new(rx + 6, ty, 3, 1), HitTarget::Shuffle);
            hits.push(Rect::new(rx + 9, ty, 3, 1), HitTarget::Repeat);
            if rw > 12 {
                hits.push(Rect::new(rx + 12, ty, rw - 12, 1), HitTarget::Volume);
            }
        }
    }

    // Row 2: quiet status / key hints
    if area.height >= 3 {
        let (msg, color) = if let Some(m) = &state.status_message {
            let c = if m.starts_with("ERR") || m.starts_with("Disconnected") {
                theme.danger
            } else {
                theme.ok
            };
            (format!(" {m}"), c)
        } else {
            (
                " b sidebar  / search  Space play/pause  l like  x skip  L lyrics  q queue  : cmd  ? help"
                    .to_string(),
                theme.fg_dim,
            )
        };
        frame.render_widget(
            Paragraph::new(Span::styled(msg, Style::default().fg(color))),
            Rect::new(area.x, area.y + 2, area.width, 1),
        );
    }
}

fn centered_rect(width: u16, height: u16, area: Rect) -> Rect {
    let w = width.min(area.width.saturating_sub(4)).max(12);
    let h = height.min(area.height.saturating_sub(4)).max(5);
    let x = area.x + area.width.saturating_sub(w) / 2;
    let y = area.y + area.height.saturating_sub(h) / 2;
    Rect::new(x, y, w, h)
}

fn render_proposal_modal(frame: &mut Frame, area: Rect, state: &UiState, theme: &Theme) {
    let Some(p) = state.pending_proposals.first() else {
        return;
    };
    let rect = centered_rect(64, 11, area);
    frame.render_widget(Clear, rect);
    let text = format!(
        "Action  {}\nToken   {}\nReason  {}\nTarget  {}\n\ny approve once   n reject   Esc close",
        p.action, p.token, p.reason, p.target_json
    );
    let block = Block::default()
        .title(Span::styled(
            " Inspect proposal ",
            Style::default().fg(theme.warn).add_modifier(Modifier::BOLD),
        ))
        .borders(Borders::ALL)
        .border_style(Style::default().fg(theme.border_focus))
        .style(Style::default().bg(theme.bg_raise).fg(theme.fg));
    frame.render_widget(
        Paragraph::new(text).block(block).wrap(Wrap { trim: true }),
        rect,
    );
}

fn render_palette(
    frame: &mut Frame,
    area: Rect,
    state: &UiState,
    theme: &Theme,
    hits: &mut HitMap,
) {
    let rect = centered_rect(68, 16, area);
    frame.render_widget(Clear, rect);
    let block = Block::default()
        .borders(Borders::ALL)
        .border_style(Style::default().fg(theme.border_focus))
        .style(Style::default().bg(theme.bg_panel).fg(theme.fg));
    let inner = block.inner(rect);
    frame.render_widget(block, rect);
    if inner.height < 2 {
        return;
    }
    let input = Line::from(vec![
        Span::styled(" > ", Style::default().fg(theme.accent)),
        Span::styled(state.palette_query.clone(), Style::default().fg(theme.fg)),
        Span::styled("▎", Style::default().fg(theme.accent)),
    ]);
    frame.render_widget(
        Paragraph::new(input),
        Rect::new(inner.x, inner.y, inner.width, 1),
    );
    render_hairline(
        frame,
        Rect::new(inner.x, inner.y + 1, inner.width, 1),
        theme,
    );
    let list_area = Rect::new(
        inner.x,
        inner.y + 2,
        inner.width,
        inner.height.saturating_sub(2),
    );
    let matches = state.filtered_palette();
    let items: Vec<ListItem> = matches
        .iter()
        .enumerate()
        .map(|(i, a)| {
            let sel = i == state.palette_cursor;
            let bar = if sel { "▌ " } else { "  " };
            let bg = if sel { theme.bg_raise } else { theme.bg_panel };
            let gap =
                (list_area.width as usize).saturating_sub(2 + a.label.len() + a.hint.len() + 1);
            ListItem::new(Line::from(vec![
                Span::styled(bar, Style::default().fg(theme.accent)),
                Span::styled(
                    a.label,
                    Style::default().fg(theme.fg).add_modifier(if sel {
                        Modifier::BOLD
                    } else {
                        Modifier::empty()
                    }),
                ),
                Span::raw(" ".repeat(gap)),
                Span::styled(a.hint, Style::default().fg(theme.fg_dim)),
            ]))
            .style(Style::default().bg(bg))
        })
        .collect();
    let mut ls = ratatui::widgets::ListState::default();
    ls.select(Some(
        state.palette_cursor.min(matches.len().saturating_sub(1)),
    ));
    frame.render_stateful_widget(List::new(items), list_area, &mut ls);
    let off = ls.offset();
    for r in 0..list_area.height as usize {
        let idx = off + r;
        if idx < matches.len() {
            hits.push(
                Rect::new(list_area.x, list_area.y + r as u16, list_area.width, 1),
                HitTarget::PaletteRow(idx),
            );
        }
    }
}

fn render_playlist(
    frame: &mut Frame,
    area: Rect,
    state: &UiState,
    theme: &Theme,
    hits: &mut HitMap,
) {
    let pad = if area.width >= 60 { 3 } else { 1 };
    let inner = Rect::new(
        area.x + pad,
        area.y + 1,
        area.width.saturating_sub(pad * 2),
        area.height.saturating_sub(1),
    );
    if inner.height < 4 || inner.width < 16 {
        return;
    }

    let Some(pl) = &state.active_playlist else {
        frame.render_widget(
            Paragraph::new(vec![
                Line::from(Span::styled(
                    "Playlist",
                    Style::default().fg(theme.fg).add_modifier(Modifier::BOLD),
                )),
                Line::raw(""),
                Line::from(Span::styled(
                    "Select a playlist from the sidebar to open it.",
                    Style::default().fg(theme.fg_muted),
                )),
            ]),
            inner,
        );
        return;
    };

    let mut y = inner.y;
    let title = truncate_chars(&pl.name, inner.width.saturating_sub(2) as usize);
    frame.render_widget(
        Paragraph::new(Line::from(vec![
            Span::styled("Playlist  ", Style::default().fg(theme.fg_dim)),
            Span::styled(
                title,
                Style::default().fg(theme.fg).add_modifier(Modifier::BOLD),
            ),
        ])),
        Rect::new(inner.x, y, inner.width, 1),
    );
    y += 1;

    let meta = format!("{} tracks", pl.tracks.len());
    let play_label = "  Play all  ";
    let play_w = play_label.chars().count() as u16;
    let meta_line = Line::from(vec![
        Span::styled(meta, Style::default().fg(theme.fg_muted)),
        Span::raw("   "),
        Span::styled(
            play_label,
            Style::default()
                .bg(theme.accent)
                .fg(theme.bg_base)
                .add_modifier(Modifier::BOLD),
        ),
    ]);
    frame.render_widget(
        Paragraph::new(meta_line),
        Rect::new(inner.x, y, inner.width, 1),
    );
    let play_x = inner.x + (format!("{} tracks   ", pl.tracks.len()).chars().count() as u16);
    if play_x + play_w <= inner.x + inner.width {
        hits.push(Rect::new(play_x, y, play_w, 1), HitTarget::PlaylistPlayAll);
    }
    y += 2;

    if y < inner.y + inner.height {
        render_hairline(frame, Rect::new(inner.x, y, inner.width, 1), theme);
        y += 1;
    }

    let list_h = (inner.y + inner.height).saturating_sub(y);
    if list_h == 0 {
        return;
    }
    let list_area = Rect::new(inner.x, y, inner.width, list_h);

    if pl.tracks.is_empty() {
        frame.render_widget(
            Paragraph::new(Line::from(Span::styled(
                "This playlist is empty. Press / to search and add tracks.",
                Style::default().fg(theme.fg_muted),
            ))),
            list_area,
        );
        return;
    }

    let items: Vec<ListItem> = pl
        .tracks
        .iter()
        .enumerate()
        .map(|(i, t)| {
            let sel = i == state.active_playlist_cursor;
            let dur = t
                .duration_secs
                .map(|d| format_duration(d as f64))
                .unwrap_or_default();
            let dur_w = dur.chars().count();
            let left_w = inner.width.saturating_sub(dur_w as u16 + 8) as usize;
            let artist = if t.artist.is_empty() {
                ""
            } else {
                t.artist.as_str()
            };
            let label = if artist.is_empty() {
                t.title.clone()
            } else {
                format!("{}  ·  {}", t.title, artist)
            };
            let label = truncate_chars(&label, left_w);
            let pad = inner
                .width
                .saturating_sub((label.chars().count() + dur_w + 6) as u16)
                as usize;
            let line = Line::from(vec![
                Span::styled(
                    if sel { "▌ " } else { "  " },
                    Style::default().fg(theme.accent),
                ),
                Span::styled(format!("{:02}  ", i + 1), Style::default().fg(theme.fg_dim)),
                Span::styled(
                    label,
                    Style::default()
                        .fg(if sel { theme.fg } else { theme.fg_muted })
                        .add_modifier(if sel {
                            Modifier::BOLD
                        } else {
                            Modifier::empty()
                        }),
                ),
                Span::raw(" ".repeat(pad)),
                Span::styled(dur, Style::default().fg(theme.fg_dim)),
            ]);
            ListItem::new(line).style(Style::default().bg(if sel {
                theme.bg_raise
            } else {
                theme.bg_panel
            }))
        })
        .collect();
    frame.render_widget(List::new(items), list_area);
    for row_i in 0..(pl.tracks.len().min(list_area.height as usize)) {
        hits.push(
            Rect::new(list_area.x, list_area.y + row_i as u16, list_area.width, 1),
            HitTarget::PlaylistTrackRow(row_i),
        );
    }
}

fn render_new_playlist_modal(frame: &mut Frame, area: Rect, state: &UiState, theme: &Theme) {
    let rect = centered_rect(56, 7, area);
    frame.render_widget(Clear, rect);
    let block = Block::default()
        .title(Span::styled(
            " New playlist ",
            Style::default().fg(theme.fg).add_modifier(Modifier::BOLD),
        ))
        .borders(Borders::ALL)
        .border_style(Style::default().fg(theme.border))
        .style(Style::default().bg(theme.bg_panel).fg(theme.fg));
    let inner = block.inner(rect);
    frame.render_widget(block, rect);
    if inner.height < 3 {
        return;
    }
    let lines = vec![
        Line::from(Span::styled(
            "Name your playlist",
            Style::default().fg(theme.fg_muted),
        )),
        Line::raw(""),
        Line::from(vec![
            Span::styled("  ", Style::default().fg(theme.fg_dim)),
            Span::styled(
                state.new_playlist_name.clone(),
                Style::default().fg(theme.fg).add_modifier(Modifier::BOLD),
            ),
            Span::styled("▎", Style::default().fg(theme.accent)),
        ]),
        Line::raw(""),
        Line::from(vec![
            Span::styled(
                "Enter",
                Style::default()
                    .fg(theme.accent)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(" create   ", Style::default().fg(theme.fg_muted)),
            Span::styled(
                "Esc",
                Style::default().fg(theme.fg).add_modifier(Modifier::BOLD),
            ),
            Span::styled(" cancel", Style::default().fg(theme.fg_muted)),
        ]),
    ];
    frame.render_widget(Paragraph::new(lines), inner);
}

fn render_help(frame: &mut Frame, area: Rect, theme: &Theme) {
    let rect = centered_rect(60, 19, area);
    frame.render_widget(Clear, rect);
    let help = "\
b / ≡       Toggle left sidebar (Home/Explore/Library)
/           Focus top search bar (YT Music / Spotify)
Space       Play / Pause
n / p       Next / Previous track
s           Stop playback
← / →       Seek -10s / +10s
+ / -       Volume +5% / -5%
1-7         Home / Queue / Lyrics / Explore / Search / ...
L           Toggle Lyrics in right panel
F / R       Open Explore (For You) / Refresh picks
q           Toggle right panel (Up Next / Lyrics)
Tab         Switch focus (main / queue)
j / k       Move cursor      Enter  Play selected
l / x       Like / Dislike & skip (local taste)
a           Queue next (Search / Explore)
d / J / K   Remove / Move down / Move up in queue
: / Ctrl+P  Command palette (EQ, sleep, themes)
y / n / v   Approve / Reject / Inspect proposal
Q / Ctrl+C  Detach UI (audio keeps playing)";
    let block = Block::default()
        .title(Span::styled(
            " Keybindings ",
            Style::default().fg(theme.fg).add_modifier(Modifier::BOLD),
        ))
        .borders(Borders::ALL)
        .border_style(Style::default().fg(theme.border))
        .style(Style::default().bg(theme.bg_panel).fg(theme.fg));
    frame.render_widget(Paragraph::new(help).block(block), rect);
}

fn truncate_chars(s: &str, max_chars: usize) -> String {
    if max_chars == 0 {
        return String::new();
    }
    let count = s.chars().count();
    if count <= max_chars {
        return s.to_string();
    }
    let mut out: String = s.chars().take(max_chars.saturating_sub(1)).collect();
    out.push('…');
    out
}
