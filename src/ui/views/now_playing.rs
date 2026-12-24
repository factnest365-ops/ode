//! Full-stage Hero Now Playing view (>= 60% cover artwork region).
//!
//! Displayed inside the center stage whenever a session track is active on
//! `ActiveTab::NowPlaying`. Uses dynamic cover accent tinting and exposes
//! quick Like / Dislike mouse buttons beneath the hero artwork.

use crate::ui::hit::{HitMap, HitTarget};
use crate::ui::state::{format_duration, UiState};
use crate::ui::theme::Theme;
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Paragraph};
use ratatui::Frame;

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

    let hero = hero_cover_rect(center);
    let (ar, ag, ab) = state.accent_rgb;
    let accent = Color::Rgb(ar, ag, ab);
    let backdrop = Color::Rgb(ar / 8, ag / 8, ab / 8);

    frame.render_widget(Block::default().style(Style::default().bg(backdrop)), hero);

    // Subtle placeholder glyph inside the hero region (Kitty art paints directly over it).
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

    let meta_y = hero.y + hero.height + 1;
    let max_w = hero.width;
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
            String::new(),
            String::new(),
            "--:--".to_string(),
        ),
    };

    if meta_y < center.y + center.height {
        frame.render_widget(
            Paragraph::new(Line::from(Span::styled(
                super::truncate_chars(&title, max_w as usize),
                Style::default().fg(theme.fg).add_modifier(Modifier::BOLD),
            ))),
            Rect::new(hero.x, meta_y, max_w, 1),
        );
    }

    if meta_y + 1 < center.y + center.height {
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
            Rect::new(hero.x, meta_y + 1, max_w, 1),
        );
    }

    if meta_y + 2 < center.y + center.height {
        let like_lbl = if state.liked_current {
            " ♥ Liked "
        } else {
            " ♥ Like "
        };
        let dislike_lbl = " ✕ Skip ";
        let like_w = like_lbl.chars().count() as u16;
        let dislike_w = dislike_lbl.chars().count() as u16;

        let line = Line::from(vec![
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
        ]);
        frame.render_widget(
            Paragraph::new(line),
            Rect::new(hero.x, meta_y + 2, max_w, 1),
        );
        if like_w <= max_w {
            hits.push(Rect::new(hero.x, meta_y + 2, like_w, 1), HitTarget::Like);
        }
        let dx = hero.x + like_w + 2;
        if dx + dislike_w <= hero.x + max_w {
            hits.push(Rect::new(dx, meta_y + 2, dislike_w, 1), HitTarget::Dislike);
        }
    }
}
