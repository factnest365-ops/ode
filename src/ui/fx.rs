//! Zero-dependency buffer FX engine operating directly on `ratatui::buffer::Buffer`.
//!
//! Provides:
//! - A skippable ~900ms startup intro (dissolve + horizontal soundwave sweep forming `"ODE"`).
//! - A ~160ms tab transition fade/slide shimmer.
//! - A ~260ms click/hover pulse highlight for Bento cards.
//! - Dominant vibrant RGB accent extraction from raw cover-art pixels.

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use std::collections::HashMap;
use std::time::Duration;

const INTRO_DURATION: Duration = Duration::from_millis(900);
const TAB_TRANSITION_DURATION: Duration = Duration::from_millis(160);
const PULSE_DURATION: Duration = Duration::from_millis(260);

/// Calm teal accent used when artwork bytes are empty, grayscale, or near-black.
pub const DEFAULT_ACCENT_RGB: (u8, u8, u8) = (72, 180, 172);

const ODE_WORDMARK: [&str; 5] = [
    " ██████  ██████  ███████",
    "██    ██ ██   ██ ██     ",
    "██    ██ ██   ██ █████  ",
    "██    ██ ██   ██ ██     ",
    " ██████  ██████  ███████",
];

/// Stateful FX processor applied after widgets draw into the frame buffer.
pub struct StudioFx {
    intro_elapsed: Option<Duration>,
    tab_elapsed: Option<Duration>,
    pulse: Option<(Rect, Duration)>,
    accent_rgb: (u8, u8, u8),
}

impl Default for StudioFx {
    fn default() -> Self {
        Self::new_with_intro()
    }
}

impl StudioFx {
    /// Start with the ~900ms startup dissolve + soundwave reveal active.
    pub fn new_with_intro() -> Self {
        Self {
            intro_elapsed: Some(Duration::ZERO),
            tab_elapsed: None,
            pulse: None,
            accent_rgb: DEFAULT_ACCENT_RGB,
        }
    }

    /// Immediately dismiss the startup intro on any key or mouse click.
    pub fn skip_intro(&mut self) {
        self.intro_elapsed = None;
    }

    /// Returns `true` while the startup intro animation is still playing.
    pub fn intro_active(&self) -> bool {
        self.intro_elapsed.is_some()
    }

    /// Trigger a smooth ~160ms fade/slide transition across the active view.
    pub fn trigger_tab_transition(&mut self) {
        self.tab_elapsed = Some(Duration::ZERO);
    }

    /// Trigger a ~260ms highlight pulse around a clicked or hovered card rect.
    pub fn trigger_pulse(&mut self, rect: Rect) {
        if rect.width > 0 && rect.height > 0 {
            self.pulse = Some((rect, Duration::ZERO));
        }
    }

    /// Advance active FX by `elapsed` and composite them onto `buf`.
    pub fn process(&mut self, elapsed: Duration, buf: &mut Buffer, area: Rect) {
        let bounds = buf.area().intersection(area);

        if let Some(cur) = self.intro_elapsed {
            let next = cur.saturating_add(elapsed);
            if next >= INTRO_DURATION {
                self.intro_elapsed = None;
            } else {
                self.intro_elapsed = Some(next);
                let progress = next.as_secs_f32() / INTRO_DURATION.as_secs_f32();
                self.render_intro(buf, bounds, progress);
            }
        }

        if let Some(cur) = self.tab_elapsed {
            let next = cur.saturating_add(elapsed);
            if next >= TAB_TRANSITION_DURATION {
                self.tab_elapsed = None;
            } else {
                self.tab_elapsed = Some(next);
                let progress = next.as_secs_f32() / TAB_TRANSITION_DURATION.as_secs_f32();
                self.render_tab_transition(buf, bounds, progress);
            }
        }

        if let Some((rect, cur)) = self.pulse {
            let next = cur.saturating_add(elapsed);
            if next >= PULSE_DURATION {
                self.pulse = None;
            } else {
                self.pulse = Some((rect, next));
                let progress = next.as_secs_f32() / PULSE_DURATION.as_secs_f32();
                let target = bounds.intersection(rect);
                self.render_pulse(buf, target, progress);
            }
        }
    }

    fn render_intro(&self, buf: &mut Buffer, area: Rect, progress: f32) {
        if area.width == 0 || area.height == 0 {
            return;
        }
        let (ar, ag, ab) = self.accent_rgb;
        let bg = Color::Rgb(11, 14, 18);
        let center_y = area.y + area.height / 2;
        let wave_phase = progress * std::f32::consts::TAU * 1.8;

        // Final 28% dissolves out cleanly into the rendered Bento UI.
        let dissolve_threshold = if progress > 0.72 {
            (progress - 0.72) / 0.28
        } else {
            0.0
        };
        let sweep_x = area.x as f32 + area.width as f32 * (progress / 0.72).min(1.0);

        for y in area.y..area.bottom() {
            for x in area.x..area.right() {
                if dissolve_threshold > 0.0 && cell_hash(x, y) < dissolve_threshold {
                    continue;
                }
                if let Some(cell) = buf.cell_mut((x, y)) {
                    let dist_y = (y as f32 - center_y as f32).abs();
                    let rel_x = (x.saturating_sub(area.x)) as f32;
                    let env = (1.0 - (rel_x / area.width.max(1) as f32 - 0.5).abs() * 2.0)
                        .clamp(0.15, 1.0);
                    let wave_amp = (1.0 + env * 3.0) * (1.0 - (progress * 0.65).min(0.65));
                    let wave = ((rel_x * 0.35 - wave_phase).sin().abs()) * wave_amp;

                    if (x as f32) <= sweep_x && dist_y <= wave {
                        let intensity = (1.0 - dist_y / (wave + 0.6)).clamp(0.15, 1.0);
                        let r = lerp_u8(20, ar, intensity);
                        let g = lerp_u8(28, ag, intensity);
                        let b = lerp_u8(34, ab, intensity);
                        cell.set_symbol(if dist_y < 0.6 { "━" } else { "─" });
                        cell.set_style(Style::default().fg(Color::Rgb(r, g, b)).bg(bg));
                    } else {
                        cell.set_symbol(" ");
                        cell.set_style(Style::default().bg(bg));
                    }
                }
            }
        }

        // Reveal the centered "ODE" wordmark as the soundwave sweeps across.
        let wm_h = ODE_WORDMARK.len() as u16;
        let wm_w = ODE_WORDMARK[0].chars().count() as u16;
        if area.width >= wm_w + 2 && area.height >= wm_h + 2 {
            let start_x = area.x + (area.width - wm_w) / 2;
            let start_y = area.y + (area.height - wm_h) / 2;
            let reveal_cols = ((progress / 0.58).min(1.0) * wm_w as f32) as u16;

            for (row_idx, line) in ODE_WORDMARK.iter().enumerate() {
                let y = start_y + row_idx as u16;
                for (col_idx, ch) in line.chars().enumerate() {
                    if ch == ' ' || col_idx as u16 >= reveal_cols {
                        continue;
                    }
                    let x = start_x + col_idx as u16;
                    if dissolve_threshold > 0.0 && cell_hash(x, y) < dissolve_threshold {
                        continue;
                    }
                    if let Some(cell) = buf.cell_mut((x, y)) {
                        let lift = 0.65 + 0.35 * (row_idx as f32 / wm_h.max(1) as f32);
                        cell.set_symbol(match ch {
                            '█' => "█",
                            _ => " ",
                        });
                        cell.set_style(
                            Style::default()
                                .fg(Color::Rgb(
                                    lerp_u8(245, ar, lift * 0.45),
                                    lerp_u8(250, ag, lift * 0.45),
                                    lerp_u8(255, ab, lift * 0.45),
                                ))
                                .bg(bg)
                                .add_modifier(Modifier::BOLD),
                        );
                    }
                }
            }
        }
    }

    fn render_tab_transition(&self, buf: &mut Buffer, area: Rect, progress: f32) {
        if area.width == 0 || area.height == 0 {
            return;
        }
        let fade = 1.0 - progress;
        let sweep_col = area.x + ((area.width.saturating_sub(1)) as f32 * progress).round() as u16;
        let (ar, ag, ab) = self.accent_rgb;

        for y in area.y..area.bottom() {
            for x in area.x..area.right() {
                if let Some(cell) = buf.cell_mut((x, y)) {
                    if x == sweep_col {
                        let blended = blend_color(cell.fg, (ar, ag, ab), fade * 0.55);
                        cell.set_fg(blended);
                    } else if fade > 0.25 {
                        cell.set_fg(dim_color(cell.fg, 1.0 - fade * 0.35));
                    }
                }
            }
        }
    }

    fn render_pulse(&self, buf: &mut Buffer, rect: Rect, progress: f32) {
        if rect.width == 0 || rect.height == 0 {
            return;
        }
        let strength = (1.0 - progress).powf(1.5) * 0.65;
        let tint = self.accent_rgb;

        for y in rect.y..rect.bottom() {
            for x in rect.x..rect.right() {
                let on_edge =
                    x == rect.x || x + 1 == rect.right() || y == rect.y || y + 1 == rect.bottom();
                if let Some(cell) = buf.cell_mut((x, y)) {
                    let k = if on_edge { strength } else { strength * 0.28 };
                    cell.set_bg(blend_color(cell.bg, tint, k));
                    if on_edge {
                        cell.set_fg(blend_color(cell.fg, (240, 250, 250), strength * 0.6));
                    }
                }
            }
        }
    }
}

#[derive(Default)]
struct ColorBin {
    sum_r: u64,
    sum_g: u64,
    sum_b: u64,
    count: u64,
    score: f64,
}

/// Extract a vibrant dominant RGB accent tuple from raw interleaved RGB bytes.
/// Falls back to [`DEFAULT_ACCENT_RGB`] for empty, near-black, or desaturated input.
pub fn extract_accent_rgb(rgb_bytes: &[u8]) -> (u8, u8, u8) {
    if rgb_bytes.len() < 3 {
        return DEFAULT_ACCENT_RGB;
    }

    // Coarse 11-step RGB quantization bins to find the dominant vibrant hue.
    let mut bins: HashMap<(u8, u8, u8), ColorBin> = HashMap::new();
    for px in rgb_bytes.as_chunks::<3>().0 {
        let r = px[0];
        let g = px[1];
        let b = px[2];
        let max_c = r.max(g).max(b);
        let min_c = r.min(g).min(b);
        // Skip near-black, near-white, and flat grayscale pixels.
        if max_c < 45 || min_c > 225 {
            continue;
        }
        let sat = (max_c - min_c) as f64 / max_c as f64;
        if sat < 0.22 {
            continue;
        }
        let lum = max_c as f64 / 255.0;
        let weight = sat * sat * (0.4 + 0.6 * lum);
        let key = (r / 24, g / 24, b / 24);
        let entry = bins.entry(key).or_default();
        entry.sum_r += r as u64;
        entry.sum_g += g as u64;
        entry.sum_b += b as u64;
        entry.count += 1;
        entry.score += weight;
    }

    let Some(best) = bins.values().max_by(|a, b| a.score.total_cmp(&b.score)) else {
        return DEFAULT_ACCENT_RGB;
    };
    if best.count == 0 {
        return DEFAULT_ACCENT_RGB;
    }
    let avg_r = (best.sum_r / best.count) as u8;
    let avg_g = (best.sum_g / best.count) as u8;
    let avg_b = (best.sum_b / best.count) as u8;
    (avg_r, avg_g, avg_b)
}

/// Extract a dominant vibrant RGB accent from a local PNG file via `ffmpeg`.
/// Falls back gracefully to [`DEFAULT_ACCENT_RGB`] if `ffmpeg` is missing or fails.
pub fn extract_accent_from_png(png_path: &std::path::Path) -> (u8, u8, u8) {
    let Ok(output) = std::process::Command::new("ffmpeg")
        .args([
            "-v",
            "error",
            "-i",
            &png_path.to_string_lossy(),
            "-vf",
            "scale=16:16",
            "-f",
            "rawvideo",
            "-pix_fmt",
            "rgb24",
            "-",
        ])
        .stderr(std::process::Stdio::null())
        .output()
    else {
        return DEFAULT_ACCENT_RGB;
    };
    if output.status.success() && !output.stdout.is_empty() {
        extract_accent_rgb(&output.stdout)
    } else {
        DEFAULT_ACCENT_RGB
    }
}

/// Paint a smooth vertical/radial atmospheric glow derived from `accent` blended
/// gently into `base` (Sonora-style truecolor backdrop with zero harsh neon).
pub fn render_accent_gradient(
    buf: &mut Buffer,
    area: Rect,
    accent: (u8, u8, u8),
    base: (u8, u8, u8),
) {
    let bounds = buf.area().intersection(area);
    if bounds.width == 0 || bounds.height == 0 {
        return;
    }
    let w = bounds.width as f32;
    let h = bounds.height as f32;
    let cx = bounds.x as f32 + w * 0.42;
    let cy = bounds.y as f32 + h * 0.24;
    let max_d = ((w * 0.72).powi(2) + (h * 0.85).powi(2)).sqrt().max(1.0);

    for y in bounds.y..bounds.bottom() {
        let vy = (y.saturating_sub(bounds.y)) as f32 / h;
        // Fade vertically toward base so the bottom stays calm and grounded.
        let v_falloff = (1.0 - vy).clamp(0.0, 1.0).powf(1.35);
        for x in bounds.x..bounds.right() {
            let dx = x as f32 - cx;
            let dy = (y as f32 - cy) * 1.45;
            let d = (dx * dx + dy * dy).sqrt();
            let radial = (1.0 - (d / max_d)).clamp(0.0, 1.0).powf(1.4);
            let k = (0.28 * v_falloff * (0.45 + 0.55 * radial)).clamp(0.0, 0.28);
            if let Some(cell) = buf.cell_mut((x, y)) {
                cell.set_bg(Color::Rgb(
                    lerp_u8(base.0, accent.0, k),
                    lerp_u8(base.1, accent.1, k),
                    lerp_u8(base.2, accent.2, k),
                ));
            }
        }
    }
}

fn cell_hash(x: u16, y: u16) -> f32 {
    let mut n = (x as u32).wrapping_mul(374_761_393) ^ (y as u32).wrapping_mul(668_265_263);
    n = (n ^ (n >> 13)).wrapping_mul(1_274_126_177);
    ((n ^ (n >> 16)) & 0xFFFF) as f32 / 65_535.0
}

fn lerp_u8(a: u8, b: u8, t: f32) -> u8 {
    let clamped = t.clamp(0.0, 1.0);
    (a as f32 + (b as f32 - a as f32) * clamped).round() as u8
}

fn blend_color(base: Color, target: (u8, u8, u8), amount: f32) -> Color {
    let (br, bg, bb) = match base {
        Color::Rgb(r, g, b) => (r, g, b),
        _ => (18, 22, 28),
    };
    Color::Rgb(
        lerp_u8(br, target.0, amount),
        lerp_u8(bg, target.1, amount),
        lerp_u8(bb, target.2, amount),
    )
}

fn dim_color(base: Color, factor: f32) -> Color {
    let k = factor.clamp(0.0, 1.0);
    match base {
        Color::Rgb(r, g, b) => Color::Rgb(
            (r as f32 * k).round() as u8,
            (g as f32 * k).round() as u8,
            (b as f32 * k).round() as u8,
        ),
        other => other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn intro_starts_active_and_skips_immediately() {
        let mut fx = StudioFx::new_with_intro();
        assert!(fx.intro_active());
        fx.skip_intro();
        assert!(!fx.intro_active());
    }

    #[test]
    fn intro_finishes_cleanly_after_duration() {
        let area = Rect::new(0, 0, 48, 16);
        let mut buf = Buffer::empty(area);
        let mut fx = StudioFx::new_with_intro();

        fx.process(Duration::from_millis(300), &mut buf, area);
        assert!(fx.intro_active());
        fx.process(Duration::from_millis(650), &mut buf, area);
        assert!(!fx.intro_active());
    }

    #[test]
    fn tab_transition_and_pulse_complete_without_panic() {
        let area = Rect::new(0, 0, 32, 10);
        let mut buf = Buffer::empty(area);
        let mut fx = StudioFx::new_with_intro();
        fx.skip_intro();

        fx.trigger_tab_transition();
        fx.trigger_pulse(Rect::new(2, 2, 12, 4));
        fx.process(Duration::from_millis(80), &mut buf, area);
        fx.process(Duration::from_millis(250), &mut buf, area);
        assert!(!fx.intro_active());
    }

    #[test]
    fn extract_accent_rgb_handles_fallback_and_vibrant_pixels() {
        assert_eq!(extract_accent_rgb(&[]), DEFAULT_ACCENT_RGB);
        assert_eq!(
            extract_accent_rgb(&[4, 5, 6, 10, 10, 12, 0, 0, 0]),
            DEFAULT_ACCENT_RGB
        );

        // Dominant vibrant magenta with a tiny stray cyan pixel.
        let mut rgb = Vec::new();
        for _ in 0..20 {
            rgb.extend_from_slice(&[220, 40, 140]);
        }
        rgb.extend_from_slice(&[20, 200, 240]);
        let (r, g, b) = extract_accent_rgb(&rgb);
        assert!(r > 180 && g < 80 && b > 100);
    }

    #[test]
    fn render_accent_gradient_blends_top_and_fades_bottom() {
        let area = Rect::new(0, 0, 40, 16);
        let mut buf = Buffer::empty(area);
        let accent = (200, 80, 160);
        let base = (12, 14, 18);
        render_accent_gradient(&mut buf, area, accent, base);

        let top_bg = buf.cell((16, 2)).map(|c| c.bg);
        let bot_bg = buf.cell((39, 15)).map(|c| c.bg);
        match (top_bg, bot_bg) {
            (Some(Color::Rgb(tr, _, tb)), Some(Color::Rgb(br, _, bb))) => {
                assert!(tr > base.0 && tb > base.2, "top should glow toward accent");
                assert!(tr > br && tb >= bb, "bottom should fade closer to base");
            }
            other => panic!("expected RGB gradient cells, got {other:?}"),
        }
    }
}
