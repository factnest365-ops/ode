//! Pure `ratatui` Studio views — Linear-minimal surfaces with a bold Ghostty/Kitty
//! album-art hero, zero box-soup, and responsive from `80×24` up to `200×60+`.

use crate::types::PlayState;
use crate::ui::state::{format_duration, ActiveTab, UiState};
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
const FOOTER_H: u16 = 1;

pub fn is_wide_layout(area: Rect) -> bool {
    area.width >= WIDE_MIN_W && area.height >= WIDE_MIN_H
}

fn queue_rail_width(area: Rect) -> u16 {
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
    constraints.push(Constraint::Length(FOOTER_H));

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

fn body_split(body: Rect, state: &UiState) -> (Rect, Option<Rect>) {
    if (is_wide_layout(body) || (body.width >= WIDE_MIN_W && body.height >= 20))
        && state.queue_rail_open
        && state.tab != ActiveTab::Queue
    {
        let rw = queue_rail_width(body).min(body.width.saturating_sub(50));
        let cols = Layout::default()
            .direction(Direction::Horizontal)
            .constraints([Constraint::Min(40), Constraint::Length(rw)])
            .split(body);
        return (cols[0], Some(cols[1]));
    }
    (body, None)
}

fn hero_art_rect(main: Rect, wide: bool) -> Option<Rect> {
    if !wide || main.width < 68 || main.height < 18 {
        return None;
    }
    let cols = (((main.width as f32) * 0.36).round() as u16).clamp(24, 46);
    let cols = if cols % 2 == 1 { cols - 1 } else { cols };
    let max_rows_by_h = main.height.saturating_sub(3);
    let rows = (cols / 2).clamp(12, 23).min(max_rows_by_h);
    let cols = (rows * 2).min(main.width.saturating_sub(36));
    if cols < 20 || rows < 10 {
        return None;
    }
    Some(Rect::new(main.x + 2, main.y + 2, cols, rows))
}

/// Hit-test top-bar navigation tabs in wide mode (`row == 0`).
pub fn top_bar_tab_at(area: Rect, state: &UiState, col: u16, row: u16) -> Option<ActiveTab> {
    if row != 0 || !is_wide_layout(area) {
        return None;
    }
    // Matches `render_top_bar`: " " (1) + "Ode" (3) + "   " (3) = 7
    let mut x: u16 = 7;
    for tab in ActiveTab::ALL {
        let dot_w: u16 = if state.tab == tab { 1 } else { 0 };
        let label_w = tab.title().chars().count() as u16 + 1; // trailing space
        let end = x + dot_w + label_w;
        if col >= x && col < end {
            return Some(tab);
        }
        x = end + 1; // separator space
    }
    None
}

/// Exact progress bar rect on `NowPlaying` so mouse click-to-seek matches rendering.
pub fn progress_bar_rect(area: Rect, state: &UiState) -> Option<Rect> {
    if state.tab != ActiveTab::NowPlaying || state.has_overlay() {
        return None;
    }
    let wide = is_wide_layout(area);
    let (_, _, body, _) = root_regions(area, state);
    let (main, _) = body_split(body, state);
    let art_opt = if state.show_artwork {
        hero_art_rect(main, wide)
    } else {
        None
    };
    let (tx, tw, ty, th) = if let Some(art) = art_opt {
        let rx = art.x + art.width + 3;
        let rw = (main.x + main.width).saturating_sub(rx + 2);
        (rx, rw, art.y, 10u16.min(main.height.saturating_sub(2)))
    } else {
        let pad_x = if main.width >= 90 { 4 } else { 2 };
        let rw = main.width.saturating_sub(pad_x * 2);
        (
            main.x + pad_x,
            rw,
            main.y + 1,
            8u16.min(main.height.saturating_sub(2)),
        )
    };
    // Offset: context(0) + blank(1) + title(2) + artist(3) + blank(4) + gauge(5)
    if th >= 6 && tw >= 4 {
        Some(Rect::new(tx, ty + 5, tw, 1))
    } else {
        None
    }
}

/// Public layout hook so `run_tui` places the Kitty graphics hero in the exact
/// reserved slot and hides it whenever overlays cover the main stage.
pub fn artwork_layout(area: Rect, state: &UiState) -> Option<Rect> {
    if !state.show_artwork || state.has_overlay() || state.tab != ActiveTab::NowPlaying {
        return None;
    }
    if !is_wide_layout(area) {
        return None;
    }
    let (_, _, body, _) = root_regions(area, state);
    let (main, _) = body_split(body, state);
    hero_art_rect(main, true)
}

pub fn render(frame: &mut Frame, state: &UiState, theme: &Theme) {
    let area = frame.area();
    frame.render_widget(
        Block::default().style(Style::default().bg(theme.bg_base).fg(theme.fg)),
        area,
    );

    let (top_area, banner_area, body_area, footer_area) = root_regions(area, state);
    render_top_bar(frame, top_area, area, state, theme);
    if let Some(ba) = banner_area {
        render_approval_banner(frame, ba, state, theme);
    }

    let wide = is_wide_layout(area);
    let (main_area, rail_area) = body_split(body_area, state);
    render_main_stage(frame, main_area, wide, state, theme);
    if let Some(ra) = rail_area {
        render_queue_rail(frame, ra, state, theme, false);
    } else if !wide && state.queue_drawer_open {
        render_queue_drawer(frame, body_area, state, theme);
    }

    render_footer(frame, footer_area, state, theme);

    if state.inspect_proposal {
        render_proposal_modal(frame, area, state, theme);
    } else if state.palette_open {
        render_palette(frame, area, state, theme);
    } else if state.help_open {
        render_help(frame, area, theme);
    }
}

fn render_top_bar(frame: &mut Frame, area: Rect, full: Rect, state: &UiState, theme: &Theme) {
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

    let mut left_spans = vec![
        Span::raw(" "),
        Span::styled(
            "Ode",
            Style::default().fg(theme.fg).add_modifier(Modifier::BOLD),
        ),
        Span::raw("   "),
    ];

    if wide {
        for tab in ActiveTab::ALL {
            // In wide mode with the rail open, Queue sits in the right rail; still addressable.
            let is_active = state.tab == tab;
            let style = if is_active {
                Style::default().fg(theme.fg).add_modifier(Modifier::BOLD)
            } else {
                Style::default().fg(theme.fg_dim)
            };
            let label = format!("{} ", tab.title());
            if is_active {
                left_spans.push(Span::styled("·", Style::default().fg(theme.accent)));
            }
            left_spans.push(Span::styled(label, style));
            left_spans.push(Span::raw(" "));
        }
    } else {
        left_spans.push(Span::styled(
            state.tab.title(),
            Style::default().fg(theme.fg).add_modifier(Modifier::BOLD),
        ));
    }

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
    let right_txt = format!("{lamp}   {queue_hint} ");
    let right_w = right_txt.chars().count() as u16;
    let right_x = bar.x + bar.width.saturating_sub(right_w);

    frame.render_widget(
        Block::default().style(Style::default().bg(theme.bg_base)),
        bar,
    );
    frame.render_widget(
        Paragraph::new(Line::from(left_spans)),
        Rect::new(bar.x, bar.y, bar.width.saturating_sub(right_w + 1), 1),
    );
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

    if area.height >= 2 {
        render_hairline(frame, Rect::new(area.x, area.y + 1, area.width, 1), theme);
    }
}

fn render_hairline(frame: &mut Frame, area: Rect, theme: &Theme) {
    if area.width == 0 || area.height == 0 {
        return;
    }
    let rule = "─".repeat(area.width as usize);
    frame.render_widget(
        Paragraph::new(Span::styled(rule, Style::default().fg(theme.border))),
        area,
    );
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

fn render_main_stage(frame: &mut Frame, area: Rect, wide: bool, state: &UiState, theme: &Theme) {
    frame.render_widget(
        Block::default().style(Style::default().bg(theme.bg_panel).fg(theme.fg)),
        area,
    );
    match state.tab {
        ActiveTab::NowPlaying => render_now_playing(frame, area, wide, state, theme),
        ActiveTab::Queue => render_queue_rail(frame, area, state, theme, true),
        ActiveTab::Lyrics => render_lyrics(frame, area, state, theme, true),
        ActiveTab::ForYou => render_for_you(frame, area, state, theme),
        ActiveTab::Browse => render_browse(frame, area, state, theme),
        ActiveTab::Library => render_library(frame, area, state, theme),
        ActiveTab::Activity => render_activity(frame, area, state, theme),
    }
}

fn render_now_playing(frame: &mut Frame, area: Rect, wide: bool, state: &UiState, theme: &Theme) {
    let art_opt = if state.show_artwork {
        hero_art_rect(area, wide)
    } else {
        None
    };

    let (title, artist_album, context_line, source_label) = match &state.current {
        Some(item) => {
            let t = &item.track;
            let artist = t.artist.as_deref().unwrap_or("Unknown artist");
            let album = t.album.as_deref().unwrap_or("");
            let sub = if album.is_empty() {
                artist.to_string()
            } else {
                format!("{artist}  ·  {album}")
            };
            let orig = origin_label(&item.origin).to_uppercase();
            let ctx = match (&state.active_mood, &state.active_radio_seed) {
                (Some(m), Some(s)) => format!("{orig}  ·  {m}  ·  seed {s}"),
                (Some(m), None) => format!("{orig}  ·  {m}"),
                (None, Some(s)) => format!("{orig}  ·  from {s}"),
                (None, None) => orig,
            };
            (t.title.clone(), sub, ctx, t.source.as_str())
        }
        None => (
            "Nothing playing".to_string(),
            "Press / to search or F for For You".to_string(),
            "IDLE  ·  ODED READY".to_string(),
            "-",
        ),
    };

    let (text_area, secondary_area) = if let Some(art) = art_opt {
        render_art_placeholder(frame, art, state, theme);
        let right_x = art.x + art.width + 3;
        let right_w = area.x + area.width - right_x;
        let right_w = right_w.saturating_sub(2);
        let top_y = art.y;
        let transport_h = 10u16.min(area.height.saturating_sub(2));
        let ta = Rect::new(right_x, top_y, right_w, transport_h);
        let sec_y = top_y + transport_h + 1;
        let sec_h = (area.y + area.height).saturating_sub(sec_y + 1);
        let sa = if sec_h >= 4 {
            Some(Rect::new(right_x, sec_y, right_w, sec_h))
        } else {
            None
        };
        (ta, sa)
    } else {
        let pad_x = if area.width >= 90 { 4 } else { 2 };
        let inner_w = area.width.saturating_sub(pad_x * 2);
        let inner_y = area.y + 1;
        let transport_h = 8u16.min(area.height.saturating_sub(2));
        let ta = Rect::new(area.x + pad_x, inner_y, inner_w, transport_h);
        let sec_y = inner_y + transport_h + 1;
        let sec_h = (area.y + area.height).saturating_sub(sec_y);
        let sa = if sec_h >= 3 {
            Some(Rect::new(area.x + pad_x, sec_y, inner_w, sec_h))
        } else {
            None
        };
        (ta, sa)
    };

    // Context label
    let mut y = text_area.y;
    let max_y = text_area.y + text_area.height;
    if y < max_y {
        frame.render_widget(
            Paragraph::new(Span::styled(
                context_line,
                Style::default().fg(theme.fg_dim),
            )),
            Rect::new(text_area.x, y, text_area.width, 1),
        );
        y += 2;
    }

    // Track title (H1 bold)
    if y < max_y {
        frame.render_widget(
            Paragraph::new(Span::styled(
                title,
                Style::default().fg(theme.fg).add_modifier(Modifier::BOLD),
            )),
            Rect::new(text_area.x, y, text_area.width, 1),
        );
        y += 1;
    }

    // Artist · Album
    if y < max_y {
        frame.render_widget(
            Paragraph::new(Span::styled(
                artist_album,
                Style::default().fg(theme.fg_muted),
            )),
            Rect::new(text_area.x, y, text_area.width, 1),
        );
        y += 2;
    }

    // Clean thin progress bar (no noisy centered text inside bar)
    let dur = state.duration_secs.unwrap_or(0.0);
    let ratio = if dur > 0.0 {
        (state.position_secs / dur).clamp(0.0, 1.0)
    } else {
        0.0
    };
    if y < max_y {
        let gauge = Gauge::default()
            .gauge_style(Style::default().fg(theme.accent).bg(theme.bg_raise))
            .ratio(ratio)
            .label("");
        frame.render_widget(gauge, Rect::new(text_area.x, y, text_area.width, 1));
        y += 1;
    }

    // Elapsed / remaining timestamps on row below bar
    if y < max_y {
        let elapsed = format_duration(state.position_secs);
        let right = if dur > 0.0 {
            let rem = (dur - state.position_secs).max(0.0);
            format!("-{}", format_duration(rem))
        } else {
            "--:--".to_string()
        };
        let left = if dur > 0.0 {
            format!("{elapsed} / {}", format_duration(dur))
        } else {
            elapsed
        };
        let gap = (text_area.width as usize).saturating_sub(left.len() + right.len());
        let line = format!("{left}{}{right}", " ".repeat(gap));
        frame.render_widget(
            Paragraph::new(Span::styled(line, Style::default().fg(theme.fg_dim))),
            Rect::new(text_area.x, y, text_area.width, 1),
        );
        y += 2;
    }

    // Compact calm state line
    if y < max_y {
        let lamp_color = match state.state {
            PlayState::Playing => theme.on_air,
            PlayState::Paused => theme.paused,
            PlayState::Stopped => theme.fg_dim,
        };
        let mut meta_parts = vec![format!("{}%", state.volume)];
        if (state.speed - 1.0).abs() > 0.01 || wide {
            meta_parts.push(format!("{:.1}×", state.speed));
        }
        meta_parts.push(state.eq.as_str().to_string());
        if state.normalize && wide {
            meta_parts.push("norm".to_string());
        }
        if state.shuffle {
            meta_parts.push("shuffle".to_string());
        }
        if wide {
            meta_parts.push(source_label.to_string());
        }
        let meta = format!("   {}", meta_parts.join("   "));
        let line = Line::from(vec![
            Span::styled(
                play_state_lamp(state.state.as_str()),
                Style::default().fg(lamp_color).add_modifier(Modifier::BOLD),
            ),
            Span::styled(meta, Style::default().fg(theme.fg_muted)),
        ]);
        frame.render_widget(
            Paragraph::new(line),
            Rect::new(text_area.x, y, text_area.width, 1),
        );
    }

    // Secondary synced lyrics preview directly beneath transport
    if let Some(sec) = secondary_area {
        render_hairline(frame, Rect::new(sec.x, sec.y, sec.width, 1), theme);
        if sec.height >= 3 {
            let lyr_area = Rect::new(sec.x, sec.y + 1, sec.width, sec.height - 1);
            render_lyrics(frame, lyr_area, state, theme, false);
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
    let line = Line::from(Span::styled(glyph, Style::default().fg(theme.fg_dim)));
    let gx = art.x + art.width / 2;
    if gx < art.x + art.width && cy < art.y + art.height {
        frame.render_widget(Paragraph::new(line), Rect::new(gx, cy, 1, 1));
    }
    if art.height >= 4 {
        let hint = if state.current.is_some() {
            "cover"
        } else {
            "ode"
        };
        let hw = hint.len() as u16;
        let hx = art.x + art.width.saturating_sub(hw) / 2;
        if cy + 2 < art.y + art.height {
            frame.render_widget(
                Paragraph::new(Span::styled(hint, Style::default().fg(theme.fg_dim))),
                Rect::new(hx, cy + 2, hw.min(art.width), 1),
            );
        }
    }
}

fn render_queue_drawer(frame: &mut Frame, body: Rect, state: &UiState, theme: &Theme) {
    let dw = body.width.saturating_sub(14).clamp(32, 48).min(body.width);
    let drawer = Rect::new(body.x + body.width - dw, body.y, dw, body.height);
    frame.render_widget(Clear, drawer);
    render_queue_rail(frame, drawer, state, theme, false);
}

fn render_queue_rail(
    frame: &mut Frame,
    area: Rect,
    state: &UiState,
    theme: &Theme,
    full_page: bool,
) {
    frame.render_widget(
        Block::default().style(Style::default().bg(theme.bg_rail).fg(theme.fg)),
        area,
    );

    let inner = if !full_page && area.width > 4 {
        // Draw a single clean vertical hairline on the left edge (zero box soup).
        let div_color = if state.queue_focus {
            theme.border_focus
        } else {
            theme.border
        };
        for row in area.y..area.y + area.height {
            frame.render_widget(
                Paragraph::new(Span::styled("│", Style::default().fg(div_color))),
                Rect::new(area.x, row, 1, 1),
            );
        }
        Rect::new(
            area.x + 2,
            area.y,
            area.width.saturating_sub(3),
            area.height,
        )
    } else {
        let pad = if area.width >= 90 { 4 } else { 2 };
        Rect::new(
            area.x + pad,
            area.y,
            area.width.saturating_sub(pad * 2),
            area.height,
        )
    };

    if inner.height < 2 || inner.width < 10 {
        return;
    }

    // Header
    let left_hdr = format!("Queue  {}", state.queue.len());
    let right_hdr = if full_page {
        "j/k move  Enter play"
    } else {
        "q hide"
    };
    let gap = (inner.width as usize).saturating_sub(left_hdr.len() + right_hdr.len());
    let hdr_line = Line::from(vec![
        Span::styled(
            "Queue",
            Style::default().fg(theme.fg).add_modifier(Modifier::BOLD),
        ),
        Span::styled(
            format!("  {}", state.queue.len()),
            Style::default().fg(theme.fg_dim),
        ),
        Span::raw(" ".repeat(gap)),
        Span::styled(right_hdr, Style::default().fg(theme.fg_dim)),
    ]);
    frame.render_widget(
        Paragraph::new(hdr_line),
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
    if state.queue.is_empty() {
        frame.render_widget(
            Paragraph::new(vec![
                Line::raw(""),
                Line::from(Span::styled(
                    "Nothing queued.",
                    Style::default().fg(theme.fg_muted),
                )),
                Line::from(Span::styled(
                    "Press / to search or F for For You.",
                    Style::default().fg(theme.fg_dim),
                )),
            ]),
            list_area,
        );
        return;
    }

    let two_line = list_area.height >= 12 && list_area.width >= 26;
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
                .unwrap_or_else(|| "".to_string());
            let artist = q.track.artist.as_deref().unwrap_or("");
            let bg = if is_sel {
                theme.bg_raise
            } else {
                theme.bg_rail
            };
            let title_fg = if is_cur { theme.accent } else { theme.fg };

            if two_line {
                let prefix_len = 3;
                let max_title = (list_area.width as usize)
                    .saturating_sub(prefix_len + dur.len() + 1)
                    .max(6);
                let title_trunc = truncate_chars(&q.track.title, max_title);
                let gap = (list_area.width as usize)
                    .saturating_sub(prefix_len + title_trunc.chars().count() + dur.len());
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
                        title_trunc,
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
                let sub_trunc =
                    truncate_chars(artist, (list_area.width as usize).saturating_sub(3));
                let l2 = Line::from(vec![
                    Span::styled(
                        if is_sel { "▌  " } else { "   " },
                        Style::default().fg(theme.accent),
                    ),
                    Span::styled(sub_trunc, Style::default().fg(theme.fg_muted)),
                ]);
                ListItem::new(vec![l1, l2]).style(Style::default().bg(bg))
            } else {
                let max_t = (list_area.width as usize).saturating_sub(4 + dur.len());
                let title_trunc = truncate_chars(&q.track.title, max_t.max(6));
                let gap = (list_area.width as usize)
                    .saturating_sub(3 + title_trunc.chars().count() + dur.len());
                let l1 = Line::from(vec![
                    Span::styled(
                        format!("{sel_bar}{play_mark} "),
                        Style::default().fg(if is_cur || is_sel {
                            theme.accent
                        } else {
                            theme.fg_dim
                        }),
                    ),
                    Span::styled(title_trunc, Style::default().fg(title_fg)),
                    Span::raw(" ".repeat(gap)),
                    Span::styled(dur, Style::default().fg(theme.fg_dim)),
                ]);
                ListItem::new(l1).style(Style::default().bg(bg))
            }
        })
        .collect();

    let mut list_state = ratatui::widgets::ListState::default();
    let sel = if state.queue_focus || full_page {
        state.queue_cursor
    } else {
        state
            .current
            .as_ref()
            .and_then(|c| state.queue.iter().position(|q| q.item_id == c.item_id))
            .unwrap_or(state.queue_cursor)
    };
    list_state.select(Some(sel.min(state.queue.len().saturating_sub(1))));
    frame.render_stateful_widget(List::new(items), list_area, &mut list_state);
}

fn render_lyrics(frame: &mut Frame, area: Rect, state: &UiState, theme: &Theme, full_page: bool) {
    if area.height == 0 || area.width == 0 {
        return;
    }
    let inner = if full_page {
        let pad = if area.width >= 90 { 6 } else { 2 };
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
        frame.render_widget(
            Paragraph::new(Span::styled("Lyrics", Style::default().fg(theme.fg_dim))),
            Rect::new(area.x, area.y, area.width, 1),
        );
        Rect::new(
            area.x,
            area.y + 2,
            area.width,
            area.height.saturating_sub(2),
        )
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

fn render_for_you(frame: &mut Frame, area: Rect, state: &UiState, theme: &Theme) {
    let pad = if area.width >= 90 { 4 } else { 2 };
    let inner = Rect::new(
        area.x + pad,
        area.y + 1,
        area.width.saturating_sub(pad * 2),
        area.height.saturating_sub(2),
    );
    if inner.height < 3 {
        return;
    }

    let ctx = state
        .for_you_context
        .as_deref()
        .unwrap_or("local taste · bandit + mmr");
    let hints = "Enter play  a queue  R refresh";
    let left_len = "For You  ".len() + ctx.len();
    let gap = (inner.width as usize).saturating_sub(left_len + hints.len());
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
}

fn render_browse(frame: &mut Frame, area: Rect, state: &UiState, theme: &Theme) {
    let pad = if area.width >= 90 { 4 } else { 2 };
    let inner = Rect::new(
        area.x + pad,
        area.y + 1,
        area.width.saturating_sub(pad * 2),
        area.height.saturating_sub(2),
    );
    if inner.height < 3 {
        return;
    }

    let cursor = if state.browse_editing { "▎" } else { "" };
    let input_line = if state.browse_query.is_empty() && !state.browse_editing {
        Line::from(vec![
            Span::styled("/  ", Style::default().fg(theme.accent)),
            Span::styled(
                "Search music or paste a Spotify playlist URL",
                Style::default().fg(theme.fg_dim),
            ),
        ])
    } else {
        Line::from(vec![
            Span::styled("/  ", Style::default().fg(theme.accent)),
            Span::styled(state.browse_query.clone(), Style::default().fg(theme.fg)),
            Span::styled(cursor, Style::default().fg(theme.accent)),
        ])
    };
    frame.render_widget(
        Paragraph::new(input_line),
        Rect::new(inner.x, inner.y, inner.width, 1),
    );
    let rule_color = if state.browse_editing {
        theme.border_focus
    } else {
        theme.border
    };
    frame.render_widget(
        Paragraph::new(Span::styled(
            "─".repeat(inner.width as usize),
            Style::default().fg(rule_color),
        )),
        Rect::new(inner.x, inner.y + 1, inner.width, 1),
    );

    let list_area = Rect::new(
        inner.x,
        inner.y + 2,
        inner.width,
        inner.height.saturating_sub(2),
    );
    if state.browse_results.is_empty() {
        frame.render_widget(
            Paragraph::new("Search YouTube Music or paste a Spotify URL.")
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
}

fn render_library(frame: &mut Frame, area: Rect, state: &UiState, theme: &Theme) {
    let pad = if area.width >= 90 { 4 } else { 2 };
    let inner = Rect::new(
        area.x + pad,
        area.y + 1,
        area.width.saturating_sub(pad * 2),
        area.height.saturating_sub(2),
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
            Paragraph::new("No library cache yet. Run `ode yt sync`.")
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
}

fn render_activity(frame: &mut Frame, area: Rect, state: &UiState, theme: &Theme) {
    let pad = if area.width >= 90 { 4 } else { 2 };
    let inner = Rect::new(
        area.x + pad,
        area.y + 1,
        area.width.saturating_sub(pad * 2),
        area.height.saturating_sub(2),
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

fn render_footer(frame: &mut Frame, area: Rect, state: &UiState, theme: &Theme) {
    let (left, left_color) = if let Some(msg) = &state.status_message {
        let color = if msg.starts_with("ERR") || msg.starts_with("Disconnected") {
            theme.danger
        } else {
            theme.ok
        };
        (format!(" {msg}"), color)
    } else {
        (
            " Space play/pause   n/p next   / search   F for you   : command   q queue   ? help"
                .to_string(),
            theme.fg_dim,
        )
    };
    let dur = state.duration_secs.unwrap_or(0.0);
    let right = if dur > 0.0 {
        format!(
            "{} / {} ",
            format_duration(state.position_secs),
            format_duration(dur)
        )
    } else {
        String::new()
    };
    let rw = right.len() as u16;
    frame.render_widget(
        Block::default().style(Style::default().bg(theme.bg_base)),
        area,
    );
    frame.render_widget(
        Paragraph::new(Span::styled(left, Style::default().fg(left_color))),
        Rect::new(area.x, area.y, area.width.saturating_sub(rw), 1),
    );
    if rw > 0 && area.width > rw {
        frame.render_widget(
            Paragraph::new(Span::styled(right, Style::default().fg(theme.fg_dim))),
            Rect::new(area.x + area.width - rw, area.y, rw, 1),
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

fn render_palette(frame: &mut Frame, area: Rect, state: &UiState, theme: &Theme) {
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
}

fn render_help(frame: &mut Frame, area: Rect, theme: &Theme) {
    let rect = centered_rect(60, 18, area);
    frame.render_widget(Clear, rect);
    let help = "\
Space       Play / Pause
n / p       Next / Previous track
s           Stop playback
← / →       Seek -10s / +10s
+ / -       Volume +5% / -5%
1-7         Now Playing / Queue / Lyrics / For You / ...
L / F / A   Lyrics focus / For You / Toggle artwork
q           Toggle Queue rail (wide) or drawer (narrow)
Tab         Switch focus (main / queue) or cycle view
j / k       Move cursor      Enter  Play selected
l / x       Like / Dislike & skip (local taste)
a           Queue next (Browse / For You)
d / J / K   Remove / Move down / Move up in queue
c / S / r   Clear played / Shuffle / Repeat
/           Search YT Music or paste Spotify URL
: / Ctrl+P  Command palette (EQ, sleep, themes)
y / n / v   Approve / Reject / Inspect proposal
u           Undo last action
t           Cycle theme
Mouse       Click progress to seek · scroll lists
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
