//! Bottom player deck: scrubber, transport controls, live 12-band wave bars,
//! shuffle/repeat, volume, `[EQ]` / `[Mini]` / `[Full]` mode buttons, and an
//! expandable EQ preset strip when `state.eq_open` is `true`.

use crate::player::envelope::{render_wave_bars, ENVELOPE_BANDS};
use crate::types::{EqPreset, PlayState, RepeatMode};
use crate::ui::hit::{HitMap, HitTarget};
use crate::ui::state::{format_duration, UiState};
use crate::ui::theme::Theme;
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Gauge, Paragraph};
use ratatui::Frame;

pub fn render_player_deck(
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

    let (ar, ag, ab) = state.accent_rgb;
    let accent = Color::Rgb(ar, ag, ab);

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
            .gauge_style(Style::default().fg(accent).bg(theme.bg_raise))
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

    // Row 1: transport controls + song metadata + live wave bars + right controls + mode chips
    if area.height >= 2 {
        let is_playing = state.state == PlayState::Playing;
        let play_glyph = if is_playing { "❚❚" } else { "▶" };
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
            None => (
                "Nothing playing".to_string(),
                "press / to search".to_string(),
            ),
        };
        let repeat_glyph = match state.repeat {
            RepeatMode::Off => "·",
            RepeatMode::All => "↻",
            RepeatMode::One => "①",
        };
        let show_modes = area.width >= 106;
        let modes_w: u16 = if show_modes { 19 } else { 0 }; // " [EQ] [Mini] [Full]"
        let wave_w = if area.width >= 96 {
            ENVELOPE_BANDS as u16 + 2
        } else {
            0
        };
        let rw: u16 = 27 + wave_w + modes_w;
        let max_left = area.width.saturating_sub(rw + 1);
        let left_line = Line::from(vec![
            Span::raw("  "),
            Span::styled("⏮  ", Style::default().fg(theme.fg_muted)),
            Span::styled(
                format!("{play_glyph}  "),
                Style::default().fg(accent).add_modifier(Modifier::BOLD),
            ),
            Span::styled("⏭   ", Style::default().fg(theme.fg_muted)),
            Span::styled(
                super::truncate_chars(&title, max_left.saturating_sub(14).min(36) as usize),
                Style::default().fg(theme.fg).add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                if sub.is_empty() {
                    String::new()
                } else {
                    format!("  ·  {}", super::truncate_chars(&sub, 24))
                },
                Style::default().fg(theme.fg_muted),
            ),
        ]);
        frame.render_widget(
            Paragraph::new(left_line),
            Rect::new(area.x, area.y + 1, max_left, 1),
        );
        let ty = area.y + 1;
        hits.push(Rect::new(area.x + 1, ty, 4, 1), HitTarget::Prev);
        hits.push(Rect::new(area.x + 5, ty, 4, 1), HitTarget::Toggle);
        hits.push(Rect::new(area.x + 9, ty, 4, 1), HitTarget::Next);

        if area.width > rw {
            let rx = area.x + area.width - rw;
            let vol = format!("{:>3}% ", state.volume);
            let like_style = if state.liked_current {
                Style::default().fg(accent).add_modifier(Modifier::BOLD)
            } else {
                Style::default().fg(theme.fg_muted)
            };
            let mut spans = Vec::new();
            if wave_w > 0 {
                let wave_live = is_playing
                    && (state.audio_active || state.audio_bands.iter().any(|&b| b > 0.01));
                let wave = render_wave_bars(&state.audio_bands, wave_live);
                spans.push(Span::styled(
                    wave,
                    Style::default().fg(if wave_live { accent } else { theme.fg_dim }),
                ));
                spans.push(Span::raw("  "));
            }
            spans.push(Span::styled("♥  ", like_style));
            spans.push(Span::styled("✕  ", Style::default().fg(theme.fg_muted)));
            spans.push(Span::styled(
                "⇆  ",
                Style::default().fg(if state.shuffle {
                    accent
                } else {
                    theme.fg_muted
                }),
            ));
            spans.push(Span::styled(
                format!("{repeat_glyph}  "),
                Style::default().fg(if state.repeat == RepeatMode::Off {
                    theme.fg_muted
                } else {
                    accent
                }),
            ));
            spans.push(Span::styled(vol, Style::default().fg(theme.fg_muted)));

            let cx = rx + wave_w;
            hits.push(Rect::new(cx, ty, 3, 1), HitTarget::Like);
            hits.push(Rect::new(cx + 3, ty, 3, 1), HitTarget::Dislike);
            hits.push(Rect::new(cx + 6, ty, 3, 1), HitTarget::Shuffle);
            hits.push(Rect::new(cx + 9, ty, 3, 1), HitTarget::Repeat);
            hits.push(Rect::new(cx + 12, ty, 5, 1), HitTarget::Volume);

            if show_modes {
                let eq_style = if state.eq_open {
                    Style::default().fg(accent).add_modifier(Modifier::BOLD)
                } else {
                    Style::default().fg(theme.fg_muted)
                };
                let mini_style = if state.mini_mode {
                    Style::default().fg(accent).add_modifier(Modifier::BOLD)
                } else {
                    Style::default().fg(theme.fg_muted)
                };
                let full_style = if state.fullscreen_mode {
                    Style::default().fg(accent).add_modifier(Modifier::BOLD)
                } else {
                    Style::default().fg(theme.fg_muted)
                };
                spans.push(Span::styled(" [EQ]", eq_style));
                spans.push(Span::styled(" [Mini]", mini_style));
                spans.push(Span::styled(" [Full]", full_style));

                let mx = cx + 18;
                hits.push(Rect::new(mx, ty, 4, 1), HitTarget::ToggleEq);
                hits.push(Rect::new(mx + 5, ty, 6, 1), HitTarget::ToggleMini);
                hits.push(Rect::new(mx + 12, ty, 6, 1), HitTarget::ToggleFullscreen);
            }

            frame.render_widget(Paragraph::new(Line::from(spans)), Rect::new(rx, ty, rw, 1));
        }
    }

    // Row 2: EQ preset strip when open, otherwise quiet status / key hints.
    if area.height >= 3 {
        let row2 = Rect::new(area.x, area.y + 2, area.width, 1);
        if state.eq_open {
            render_eq_strip(frame, row2, state, theme, accent, hits);
        } else {
            let (msg, color) = if let Some(m) = &state.status_message {
                let c = if m.starts_with("ERR") || m.starts_with("Disconnected") {
                    theme.danger
                } else {
                    theme.ok
                };
                (format!(" {m}"), c)
            } else {
                (
                    " b sidebar  / search  Space play/pause  l like  E eq  M mini  F full  q queue  : cmd  ? help"
                        .to_string(),
                    theme.fg_dim,
                )
            };
            frame.render_widget(
                Paragraph::new(Span::styled(msg, Style::default().fg(color))),
                row2,
            );
        }
    }
}

fn render_eq_strip(
    frame: &mut Frame,
    area: Rect,
    state: &UiState,
    theme: &Theme,
    accent: Color,
    hits: &mut HitMap,
) {
    let mut spans = vec![Span::styled(
        " EQ  ",
        Style::default().fg(accent).add_modifier(Modifier::BOLD),
    )];
    let mut x = area.x + 5;
    for (i, preset) in EqPreset::ALL.iter().enumerate() {
        let active = i == state.eq_index;
        let lbl = format!(" {} ", preset.as_str());
        let w = lbl.chars().count() as u16;
        if x + w > area.x + area.width {
            break;
        }
        let style = if active {
            Style::default()
                .bg(accent)
                .fg(theme.bg_base)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default().bg(theme.bg_raise).fg(theme.fg_muted)
        };
        spans.push(Span::styled(lbl, style));
        spans.push(Span::raw(" "));
        hits.push(Rect::new(x, area.y, w, 1), HitTarget::EqPreset(i));
        x = x.saturating_add(w + 1);
    }
    frame.render_widget(Paragraph::new(Line::from(spans)), area);
}
