//! Compact Sonora-style Mini Player view (`mini_mode = true`).
//!
//! Displays an atmospheric accent gradient, left-side square cover art slot,
//! track title + artist, live 12-band audio waveform, and clickable transport
//! + mode buttons (`Full`, `Exit Mini`).

use crate::player::envelope::render_wave_bars;
use crate::types::PlayState;
use crate::ui::fx::render_accent_gradient;
use crate::ui::hit::{HitMap, HitTarget};
use crate::ui::state::{format_duration, UiState};
use crate::ui::theme::Theme;
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Paragraph};
use ratatui::Frame;

fn color_to_rgb(color: Color) -> (u8, u8, u8) {
    match color {
        Color::Rgb(r, g, b) => (r, g, b),
        _ => (14, 16, 22),
    }
}

/// Square cover art region on the left edge of the compact mini-player.
pub fn mini_cover_rect(area: Rect) -> Rect {
    if area.width < 12 || area.height < 4 {
        return Rect::default();
    }
    let inner_h = area.height.saturating_sub(2).clamp(3, 8);
    // Terminal cells are ~2:1 tall, so double width gives a crisp visual square.
    let w = (inner_h.saturating_mul(2)).min(area.width / 3).max(6);
    Rect::new(area.x + 2, area.y + 1, w, inner_h)
}

pub fn render_mini_player(
    frame: &mut Frame,
    area: Rect,
    state: &UiState,
    theme: &Theme,
    hits: &mut HitMap,
) {
    if area.width == 0 || area.height == 0 {
        return;
    }

    let (ar, ag, ab) = state.accent_rgb;
    let accent = Color::Rgb(ar, ag, ab);
    let base_rgb = color_to_rgb(theme.bg_base);
    render_accent_gradient(frame.buffer_mut(), area, state.accent_rgb, base_rgb);

    let cover = mini_cover_rect(area);
    let text_x = if cover.width > 0 {
        let backdrop = Color::Rgb(ar / 7, ag / 7, ab / 7);
        frame.render_widget(Block::default().style(Style::default().bg(backdrop)), cover);
        let glyph = if state.current.is_some() { "♪" } else { "·" };
        let gx = cover.x + cover.width / 2;
        let gy = cover.y + cover.height / 2;
        if gx < cover.x + cover.width && gy < cover.y + cover.height {
            frame.render_widget(
                Paragraph::new(Span::styled(
                    glyph,
                    Style::default().fg(accent).add_modifier(Modifier::BOLD),
                )),
                Rect::new(gx, gy, 1, 1),
            );
        }
        cover.x + cover.width + 2
    } else {
        area.x + 2
    };

    let text_w = (area.x + area.width).saturating_sub(text_x + 2);
    if text_w < 8 {
        return;
    }

    let is_playing = state.state == PlayState::Playing;
    let (title, artist, dur_str) = match &state.current {
        Some(c) => {
            let dur = state
                .duration_secs
                .or_else(|| c.track.duration_secs.map(|d| d as f64))
                .map(format_duration)
                .unwrap_or_else(|| "--:--".to_string());
            (
                c.track.title.clone(),
                c.track.artist.clone().unwrap_or_default(),
                dur,
            )
        }
        None => (
            "Nothing playing".to_string(),
            String::new(),
            "--:--".to_string(),
        ),
    };

    let start_y = if cover.height > 0 {
        cover.y
    } else {
        area.y + 1
    };
    let bottom_y = area.y + area.height;

    // Row 0: Title
    if start_y < bottom_y {
        frame.render_widget(
            Paragraph::new(Span::styled(
                super::truncate_chars(&title, text_w as usize),
                Style::default().fg(theme.fg).add_modifier(Modifier::BOLD),
            )),
            Rect::new(text_x, start_y, text_w, 1),
        );
    }

    // Row 1: Artist · elapsed / total
    if start_y + 1 < bottom_y {
        let time_txt = format!("{} / {}", format_duration(state.position_secs), dur_str);
        let sub = if artist.is_empty() {
            time_txt
        } else {
            format!("{artist}  ·  {time_txt}")
        };
        frame.render_widget(
            Paragraph::new(Span::styled(
                super::truncate_chars(&sub, text_w as usize),
                Style::default().fg(theme.fg_muted),
            )),
            Rect::new(text_x, start_y + 1, text_w, 1),
        );
    }

    // Row 2: Live 12-band waveform
    let wave_y = start_y + 2;
    if wave_y < bottom_y {
        let wave = render_wave_bars(&state.audio_bands, is_playing);
        frame.render_widget(
            Paragraph::new(Span::styled(
                wave,
                Style::default().fg(if is_playing { accent } else { theme.fg_dim }),
            )),
            Rect::new(text_x, wave_y, text_w, 1),
        );
    }

    // Controls row: Prev | Play/Pause | Next | Full | Exit Mini
    let ctrl_y = (start_y + 3).min(bottom_y.saturating_sub(1));
    if ctrl_y < bottom_y && ctrl_y > start_y {
        let play_lbl = if is_playing { " ❚❚ " } else { " ▶ " };
        let prev_lbl = " ⏮ ";
        let next_lbl = " ⏭ ";
        let full_lbl = " Full ";
        let exit_lbl = " Exit Mini ";

        let mut spans = vec![
            Span::styled(prev_lbl, Style::default().bg(theme.bg_raise).fg(theme.fg)),
            Span::raw(" "),
            Span::styled(
                play_lbl,
                Style::default()
                    .bg(accent)
                    .fg(theme.bg_base)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::raw(" "),
            Span::styled(next_lbl, Style::default().bg(theme.bg_raise).fg(theme.fg)),
        ];

        let mut cx = text_x;
        let pw = prev_lbl.chars().count() as u16;
        hits.push(Rect::new(cx, ctrl_y, pw, 1), HitTarget::Prev);
        cx += pw + 1;

        let tw = play_lbl.chars().count() as u16;
        hits.push(Rect::new(cx, ctrl_y, tw, 1), HitTarget::Toggle);
        cx += tw + 1;

        let nw = next_lbl.chars().count() as u16;
        hits.push(Rect::new(cx, ctrl_y, nw, 1), HitTarget::Next);
        cx += nw;

        let fw = full_lbl.chars().count() as u16;
        let ew = exit_lbl.chars().count() as u16;
        if cx + 2 + fw + 1 + ew <= text_x + text_w {
            spans.push(Span::raw("  "));
            cx += 2;
            spans.push(Span::styled(
                full_lbl,
                Style::default().bg(theme.bg_raise).fg(theme.fg_muted),
            ));
            hits.push(Rect::new(cx, ctrl_y, fw, 1), HitTarget::ToggleFullscreen);
            cx += fw + 1;

            spans.push(Span::raw(" "));
            spans.push(Span::styled(
                exit_lbl,
                Style::default().bg(theme.bg_raise).fg(theme.fg_muted),
            ));
            hits.push(Rect::new(cx, ctrl_y, ew, 1), HitTarget::ToggleMini);
        }

        frame.render_widget(
            Paragraph::new(Line::from(spans)),
            Rect::new(text_x, ctrl_y, text_w, 1),
        );
    }
}
