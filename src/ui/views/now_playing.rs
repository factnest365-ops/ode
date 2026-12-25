//! Full-stage Hero Now Playing view (>= 60% cover artwork region).
//!
//! Displayed inside the center stage whenever a session track is active on
//! `ActiveTab::NowPlaying`. Paints a Sonora-style atmospheric accent gradient
//! behind the stage, and when `state.fullscreen_mode` is `true`, splits into
//! Left (~48%) Hero cover + metadata and Right (~52%) auto-scrolling synced lyrics.

use crate::ui::fx::render_accent_gradient;
use crate::ui::hit::{HitMap, HitTarget};
use crate::ui::state::{format_duration, UiState};
use crate::ui::theme::Theme;
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Paragraph, Wrap};
use ratatui::Frame;

fn color_to_rgb(color: Color) -> (u8, u8, u8) {
    match color {
        Color::Rgb(r, g, b) => (r, g, b),
        _ => (14, 16, 22),
    }
}

/// Compute the centered hero artwork region covering at least **60%** of `center`.
pub fn hero_cover_rect(center: Rect) -> Rect {
    if center.width == 0 || center.height == 0 {
        return Rect::default();
    }
    let w = ((u32::from(center.width) * 84) / 100)
        .max(1)
        .min(u32::from(center.width)) as u16;
    let h = ((u32::from(center.height) * 76) / 100)
        .max(1)
        .min(u32::from(center.height)) as u16;
    let x = center.x + center.width.saturating_sub(w) / 2;
    let y = center.y + center.height.saturating_sub(h).saturating_sub(3) / 2;
    Rect::new(x, y, w, h)
}

/// Hero artwork rect for Sonora-style fullscreen split view (left ~48%).
pub fn fullscreen_hero_rect(center: Rect) -> Rect {
    if center.width < 20 || center.height < 8 {
        return hero_cover_rect(center);
    }
    let left_w = ((u32::from(center.width) * 48) / 100) as u16;
    let pad_x = 3.min(left_w / 6);
    let w = left_w.saturating_sub(pad_x * 2).max(8);
    let h = center.height.saturating_sub(7).clamp(4, 24);
    let y = center.y + 2;
    Rect::new(center.x + pad_x, y, w, h)
}

pub fn render_now_playing(
    frame: &mut Frame,
    center: Rect,
    state: &UiState,
    theme: &Theme,
    hits: &mut HitMap,
) {
    if center.width < 12 || center.height < 6 {
        return;
    }

    let (ar, ag, ab) = state.accent_rgb;
    let accent = Color::Rgb(ar, ag, ab);
    let base_rgb = color_to_rgb(theme.bg_panel);
    render_accent_gradient(frame.buffer_mut(), center, state.accent_rgb, base_rgb);

    if state.fullscreen_mode && center.width >= 56 {
        render_fullscreen_split(frame, center, state, theme, accent, hits);
        return;
    }

    let hero = hero_cover_rect(center);
    render_hero_block(frame, hero, state, accent);
    render_track_meta_and_actions(
        frame,
        Rect::new(
            hero.x,
            hero.y + hero.height + 1,
            hero.width,
            (center.y + center.height).saturating_sub(hero.y + hero.height + 1),
        ),
        state,
        theme,
        accent,
        false,
        hits,
    );
}

fn render_fullscreen_split(
    frame: &mut Frame,
    center: Rect,
    state: &UiState,
    theme: &Theme,
    accent: Color,
    hits: &mut HitMap,
) {
    let left_w = ((u32::from(center.width) * 48) / 100) as u16;
    let hero = fullscreen_hero_rect(center);
    render_hero_block(frame, hero, state, accent);

    let meta_y = hero.y + hero.height + 1;
    render_track_meta_and_actions(
        frame,
        Rect::new(
            hero.x,
            meta_y,
            hero.width,
            (center.y + center.height).saturating_sub(meta_y),
        ),
        state,
        theme,
        accent,
        true,
        hits,
    );

    // Subtle divider between hero and lyrics.
    let div_x = center.x + left_w;
    if div_x < center.x + center.width {
        for row in (center.y + 1)..(center.y + center.height).saturating_sub(1) {
            frame.render_widget(
                Paragraph::new(Span::styled("│", Style::default().fg(theme.border))),
                Rect::new(div_x, row, 1, 1),
            );
        }
    }

    let right_x = div_x.saturating_add(3);
    let right_w = (center.x + center.width).saturating_sub(right_x + 2);
    let right_h = center.height.saturating_sub(4);
    if right_w < 12 || right_h < 3 {
        return;
    }

    frame.render_widget(
        Paragraph::new(Span::styled(
            "Lyrics",
            Style::default().fg(accent).add_modifier(Modifier::BOLD),
        )),
        Rect::new(right_x, center.y + 1, right_w, 1),
    );
    let lyr_area = Rect::new(right_x, center.y + 3, right_w, right_h);

    if !state.synced_lyrics.is_empty() {
        let active = state.active_lyric_index().unwrap_or(0);
        let h = lyr_area.height as usize;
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
                        Span::styled("▸ ", Style::default().fg(accent)),
                        Span::styled(
                            super::truncate_chars(&l.text, right_w.saturating_sub(2) as usize),
                            Style::default().fg(accent).add_modifier(Modifier::BOLD),
                        ),
                    ])
                } else if i < active {
                    Line::from(Span::styled(
                        format!(
                            "  {}",
                            super::truncate_chars(&l.text, right_w.saturating_sub(2) as usize)
                        ),
                        Style::default().fg(theme.fg_muted),
                    ))
                } else {
                    Line::from(Span::styled(
                        format!(
                            "  {}",
                            super::truncate_chars(&l.text, right_w.saturating_sub(2) as usize)
                        ),
                        Style::default().fg(theme.fg_dim),
                    ))
                }
            })
            .collect();
        frame.render_widget(Paragraph::new(lines), lyr_area);
    } else if let Some(plain) = &state.plain_lyrics {
        frame.render_widget(
            Paragraph::new(plain.as_str())
                .style(Style::default().fg(theme.fg_muted))
                .wrap(Wrap { trim: false }),
            lyr_area,
        );
    } else {
        frame.render_widget(
            Paragraph::new("No lyrics for this track.").style(Style::default().fg(theme.fg_dim)),
            lyr_area,
        );
    }
}

fn render_hero_block(frame: &mut Frame, hero: Rect, state: &UiState, accent: Color) {
    let (ar, ag, ab) = state.accent_rgb;
    let backdrop = Color::Rgb(ar / 8, ag / 8, ab / 8);
    frame.render_widget(Block::default().style(Style::default().bg(backdrop)), hero);
    let glyph = if state.current.is_some() { "♪" } else { "·" };
    let gx = hero.x + hero.width / 2;
    let gy = hero.y + hero.height / 2;
    if gx < hero.x + hero.width && gy < hero.y + hero.height {
        frame.render_widget(
            Paragraph::new(Span::styled(
                glyph,
                Style::default().fg(accent).add_modifier(Modifier::BOLD),
            )),
            Rect::new(gx, gy, 1, 1),
        );
    }
}

fn render_track_meta_and_actions(
    frame: &mut Frame,
    area: Rect,
    state: &UiState,
    theme: &Theme,
    accent: Color,
    is_fullscreen: bool,
    hits: &mut HitMap,
) {
    if area.height == 0 || area.width == 0 {
        return;
    }
    let max_w = area.width;
    let (title, artist, album, dur_str) = match &state.current {
        Some(c) => {
            let dur = state
                .duration_secs
                .or_else(|| c.track.duration_secs.map(|d| d as f64))
                .map(format_duration)
                .unwrap_or_else(|| "--:--".to_string());
            (
                c.track.title.clone(),
                c.track.artist.clone().unwrap_or_default(),
                c.track.album.clone().unwrap_or_default(),
                dur,
            )
        }
        None => (
            "Nothing playing".to_string(),
            "Press / to search for music".to_string(),
            String::new(),
            "--:--".to_string(),
        ),
    };

    frame.render_widget(
        Paragraph::new(Line::from(Span::styled(
            super::truncate_chars(&title, max_w as usize),
            Style::default().fg(theme.fg).add_modifier(Modifier::BOLD),
        ))),
        Rect::new(area.x, area.y, max_w, 1),
    );

    if area.height >= 2 {
        let mut sub_parts = Vec::new();
        if !artist.is_empty() {
            sub_parts.push(artist);
        }
        if !album.is_empty() {
            sub_parts.push(album);
        }
        sub_parts.push(dur_str);
        let sub = sub_parts.join("  ·  ");
        frame.render_widget(
            Paragraph::new(Line::from(Span::styled(
                super::truncate_chars(&sub, max_w as usize),
                Style::default().fg(theme.fg_muted),
            ))),
            Rect::new(area.x, area.y + 1, max_w, 1),
        );
    }

    if area.height >= 3 {
        let like_lbl = if state.liked_current {
            " ♥ Liked "
        } else {
            " ♥ Like "
        };
        let dislike_lbl = " ✕ Skip ";
        let full_lbl = if is_fullscreen {
            " Exit Full "
        } else {
            " Full "
        };
        let like_w = like_lbl.chars().count() as u16;
        let dislike_w = dislike_lbl.chars().count() as u16;
        let full_w = full_lbl.chars().count() as u16;

        let mut spans = vec![
            Span::styled(
                like_lbl,
                Style::default()
                    .bg(if state.liked_current {
                        accent
                    } else {
                        theme.bg_raise
                    })
                    .fg(if state.liked_current {
                        theme.bg_base
                    } else {
                        theme.fg
                    })
                    .add_modifier(Modifier::BOLD),
            ),
            Span::raw("  "),
            Span::styled(
                dislike_lbl,
                Style::default().bg(theme.bg_raise).fg(theme.fg_muted),
            ),
        ];
        if like_w <= max_w {
            hits.push(Rect::new(area.x, area.y + 2, like_w, 1), HitTarget::Like);
        }
        let dx = area.x + like_w + 2;
        if dx + dislike_w <= area.x + max_w {
            hits.push(Rect::new(dx, area.y + 2, dislike_w, 1), HitTarget::Dislike);
        }
        let fx = dx + dislike_w + 2;
        if fx + full_w <= area.x + max_w {
            spans.push(Span::raw("  "));
            spans.push(Span::styled(
                full_lbl,
                Style::default()
                    .bg(if is_fullscreen {
                        accent
                    } else {
                        theme.bg_raise
                    })
                    .fg(if is_fullscreen {
                        theme.bg_base
                    } else {
                        theme.fg_muted
                    }),
            ));
            hits.push(
                Rect::new(fx, area.y + 2, full_w, 1),
                HitTarget::ToggleFullscreen,
            );
        }
        frame.render_widget(
            Paragraph::new(Line::from(spans)),
            Rect::new(area.x, area.y + 2, max_w, 1),
        );
    }
}
