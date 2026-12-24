//! Studio Bento Home view: YT Music-style shelves with inline left-side artwork slots.
//!
//! Falls back cleanly to `for_you_items` (under `"Quick picks"`) and `queue`
//! when `home_shelves` have not loaded yet. Zero box-soup corners.

use crate::ui::art_grid::ArtSlot;
use crate::ui::hit::{HitMap, HitTarget};
use crate::ui::kitty_art::preferred_transmit_mode;
use crate::ui::kitty_art::TransmitMode;
use crate::ui::state::{format_duration, UiState, MOOD_CHIPS};
use crate::ui::theme::{origin_label, Theme};
use crate::ytmusic::home::{CardKind, ShelfCard};
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, List, ListItem, Paragraph};
use ratatui::Frame;

const CARD_ART_W: u16 = 6;
const CARD_ART_H: u16 = 3;
const CARD_GAP_X: u16 = 2;
const SHELF_BLOCK_H: u16 = 5; // 1 heading + 3 card rows + 1 spacer

fn card_art_size_px() -> u16 {
    match preferred_transmit_mode() {
        TransmitMode::LocalFile => 128,
        TransmitMode::DirectInline => 64,
    }
}

fn card_width(container_w: u16) -> u16 {
    if container_w >= 110 {
        32
    } else if container_w >= 72 {
        28
    } else {
        container_w.saturating_sub(2).max(16)
    }
}

fn inner_home_rect(area: Rect) -> Rect {
    let pad = if area.width >= 60 { 3 } else { 1 };
    Rect::new(
        area.x + pad,
        area.y + 1,
        area.width.saturating_sub(pad * 2),
        area.height.saturating_sub(1),
    )
}

/// Collect visible inline left-side `ArtSlot`s for Home Bento cards.
pub fn collect_art_slots(center: Rect, state: &UiState) -> Vec<ArtSlot> {
    if state.home_shelves.is_empty() || !state.show_artwork || state.has_overlay() {
        return Vec::new();
    }
    let inner = inner_home_rect(center);
    if inner.height < 6 || inner.width < 20 {
        return Vec::new();
    }

    let cw = card_width(inner.width);
    let cols_per_row = ((inner.width + CARD_GAP_X) / (cw + CARD_GAP_X)).max(1) as usize;
    let size_px = card_art_size_px();
    let mut slots = Vec::new();
    let mut y = inner.y + 2; // below mood chips

    for (shelf_idx, shelf) in state
        .home_shelves
        .iter()
        .enumerate()
        .skip(state.home_scroll)
    {
        if y + 1 + CARD_ART_H > inner.y + inner.height {
            break;
        }
        let card_y = y + 1;
        for (item_idx, card) in shelf.items.iter().take(cols_per_row).enumerate() {
            let Some(url) = card.artwork_url.as_deref() else {
                continue;
            };
            if url.is_empty() {
                continue;
            }
            let x = inner.x + (item_idx as u16) * (cw + CARD_GAP_X);
            if x + cw > inner.x + inner.width && item_idx > 0 {
                break;
            }
            let art_rect = Rect::new(x, card_y, CARD_ART_W.min(cw), CARD_ART_H);
            slots.push(ArtSlot {
                key: format!("shelf:{shelf_idx}:{item_idx}:{}", card.id),
                url: url.to_string(),
                rect: art_rect,
                size_px,
            });
        }
        y += SHELF_BLOCK_H;
    }

    slots
}

pub fn render_mood_chips(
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

pub fn render_home(
    frame: &mut Frame,
    area: Rect,
    state: &UiState,
    theme: &Theme,
    hits: &mut HitMap,
) {
    let inner = inner_home_rect(area);
    if inner.height < 4 || inner.width < 16 {
        return;
    }

    let mut y = inner.y;
    render_mood_chips(
        frame,
        Rect::new(inner.x, y, inner.width, 1),
        state,
        theme,
        hits,
    );
    y += 2;

    if !state.home_shelves.is_empty() {
        render_bento_shelves(
            frame,
            Rect::new(
                inner.x,
                y,
                inner.width,
                (inner.y + inner.height).saturating_sub(y),
            ),
            state,
            theme,
            hits,
        );
        return;
    }

    // Fallback: Quick picks + optional playlists when YT Music shelves haven't loaded yet.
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
        super::render_hairline(frame, Rect::new(inner.x, y, inner.width, 1), theme);
        y += 1;
    }

    let remaining = (inner.y + inner.height).saturating_sub(y);
    if remaining == 0 {
        return;
    }
    let playlist_section_h: u16 = if !state.sidebar_playlists.is_empty() {
        let rows = (state.sidebar_playlists.len().min(4) as u16).saturating_mul(2);
        (2 + rows).min(remaining.saturating_sub(4))
    } else {
        0
    };
    let list_h = remaining.saturating_sub(playlist_section_h);
    let list_area = Rect::new(inner.x, y, inner.width, list_h);

    if !state.for_you_items.is_empty() {
        let row_h: u16 = 2;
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
            let title = super::truncate_chars(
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
            let sub_left = super::truncate_chars(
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
                let left = super::truncate_chars(
                    &left,
                    list_area
                        .width
                        .saturating_sub(dur.chars().count() as u16 + 10)
                        as usize,
                );
                let gap = list_area.width.saturating_sub(
                    (left.chars().count() + dur.chars().count() + orig.chars().count() + 8) as u16,
                ) as usize;
                ListItem::new(Line::from(vec![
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
                ]))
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
                super::render_hairline(frame, Rect::new(inner.x, py, inner.width, 1), theme);
                py += 1;
            }
            for pl in state.sidebar_playlists.iter().take(4) {
                if py + 1 > inner.y + inner.height {
                    break;
                }
                let meta = format!("{} tracks", pl.item_count);
                let name = super::truncate_chars(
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

fn render_bento_shelves(
    frame: &mut Frame,
    area: Rect,
    state: &UiState,
    theme: &Theme,
    hits: &mut HitMap,
) {
    let cw = card_width(area.width);
    let cols_per_row = ((area.width + CARD_GAP_X) / (cw + CARD_GAP_X)).max(1) as usize;
    let mut y = area.y;

    for (shelf_idx, shelf) in state
        .home_shelves
        .iter()
        .enumerate()
        .skip(state.home_scroll)
    {
        if y + 1 + CARD_ART_H > area.y + area.height {
            break;
        }
        let header = Line::from(vec![
            Span::styled(
                shelf.title.clone(),
                Style::default().fg(theme.fg).add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                format!("  {}", shelf.items.len()),
                Style::default().fg(theme.fg_dim),
            ),
        ]);
        frame.render_widget(Paragraph::new(header), Rect::new(area.x, y, area.width, 1));
        let card_y = y + 1;

        for (item_idx, card) in shelf.items.iter().take(cols_per_row).enumerate() {
            let x = area.x + (item_idx as u16) * (cw + CARD_GAP_X);
            if x + cw > area.x + area.width && item_idx > 0 {
                break;
            }
            let w = cw.min((area.x + area.width).saturating_sub(x));
            let rect = Rect::new(x, card_y, w, CARD_ART_H);
            render_bento_card(frame, rect, card, theme);
            hits.push(
                rect,
                HitTarget::ShelfCard {
                    shelf: shelf_idx,
                    item: item_idx,
                },
            );
        }

        y += SHELF_BLOCK_H;
    }
}

fn render_bento_card(frame: &mut Frame, rect: Rect, card: &ShelfCard, theme: &Theme) {
    frame.render_widget(
        Block::default().style(Style::default().bg(theme.bg_raise)),
        rect,
    );
    let art_w = CARD_ART_W.min(rect.width);
    let art_rect = Rect::new(rect.x, rect.y, art_w, rect.height);
    frame.render_widget(
        Block::default().style(Style::default().bg(theme.bg_base)),
        art_rect,
    );
    let glyph = card_kind_glyph(card.kind);
    let gx = art_rect.x + art_rect.width / 2;
    let gy = art_rect.y + art_rect.height / 2;
    if gx < art_rect.x + art_rect.width && gy < art_rect.y + art_rect.height {
        frame.render_widget(
            Paragraph::new(Span::styled(glyph, Style::default().fg(theme.accent))),
            Rect::new(gx, gy, 1, 1),
        );
    }

    let text_x = rect.x + art_w + 1;
    let text_w = rect.width.saturating_sub(art_w + 1);
    if text_w < 4 {
        return;
    }
    let badge = card_kind_badge(card.kind);
    let t = super::truncate_chars(&card.title, text_w as usize);
    let s = super::truncate_chars(&card.subtitle, text_w as usize);

    frame.render_widget(
        Paragraph::new(Span::styled(
            t,
            Style::default().fg(theme.fg).add_modifier(Modifier::BOLD),
        )),
        Rect::new(text_x, rect.y, text_w, 1),
    );
    if rect.height >= 2 {
        frame.render_widget(
            Paragraph::new(Span::styled(s, Style::default().fg(theme.fg_muted))),
            Rect::new(text_x, rect.y + 1, text_w, 1),
        );
    }
    if rect.height >= 3 {
        frame.render_widget(
            Paragraph::new(Span::styled(badge, Style::default().fg(theme.accent))),
            Rect::new(text_x, rect.y + 2, text_w, 1),
        );
    }
}

fn card_kind_glyph(kind: CardKind) -> &'static str {
    match kind {
        CardKind::Track => "♪",
        CardKind::Video => "▸",
        CardKind::Album => "◎",
        CardKind::Playlist => "♫",
        CardKind::Show => "◉",
        CardKind::Artist => "✦",
    }
}

fn card_kind_badge(kind: CardKind) -> &'static str {
    match kind {
        CardKind::Track => "Track",
        CardKind::Video => "Video",
        CardKind::Album => "Album",
        CardKind::Playlist => "Playlist",
        CardKind::Show => "Show",
        CardKind::Artist => "Artist",
    }
}
