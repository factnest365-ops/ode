//! Themes & color-depth fallback (`TrueColor`, `Ansi256`, `Ansi16`).
//!
//! Default theme: **Studio Dark** (`ThemeKind::Bakelite` kept for config/test compat).
//! Design rule: monochrome graphite surfaces, single restrained Signal accent,
//! zero box-soup, and color is never the only channel.

use ratatui::style::Color;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ColorMode {
    TrueColor,
    Ansi256,
    Ansi16,
}

impl ColorMode {
    pub fn detect() -> Self {
        let colorterm = std::env::var("COLORTERM")
            .unwrap_or_default()
            .to_ascii_lowercase();
        let term = std::env::var("TERM")
            .unwrap_or_default()
            .to_ascii_lowercase();
        Self::from_env(&colorterm, &term)
    }

    pub fn from_env(colorterm: &str, term: &str) -> Self {
        if colorterm.contains("truecolor") || colorterm.contains("24bit") {
            ColorMode::TrueColor
        } else if term.contains("256color") {
            ColorMode::Ansi256
        } else {
            ColorMode::Ansi16
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ThemeKind {
    /// Studio Dark (default). Variant name kept for config/CLI compatibility.
    Bakelite,
    StudioLight,
    Native,
}

impl ThemeKind {
    pub const ALL: [ThemeKind; 3] = [
        ThemeKind::Bakelite,
        ThemeKind::StudioLight,
        ThemeKind::Native,
    ];

    pub fn as_str(&self) -> &'static str {
        match self {
            ThemeKind::Bakelite => "studio-dark",
            ThemeKind::StudioLight => "studio-light",
            ThemeKind::Native => "native",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s.to_ascii_lowercase().as_str() {
            "bakelite" | "dark" | "studio-dark" | "studio" => Some(ThemeKind::Bakelite),
            "light" | "studio-light" => Some(ThemeKind::StudioLight),
            "native" | "ansi" => Some(ThemeKind::Native),
            _ => None,
        }
    }

    pub fn next(&self) -> Self {
        match self {
            ThemeKind::Bakelite => ThemeKind::StudioLight,
            ThemeKind::StudioLight => ThemeKind::Native,
            ThemeKind::Native => ThemeKind::Bakelite,
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct Theme {
    pub kind: ThemeKind,
    pub mode: ColorMode,
    pub bg_base: Color,
    pub bg_panel: Color,
    pub bg_rail: Color,
    pub bg_raise: Color,
    pub bg_scrim: Color,
    pub border: Color,
    pub border_focus: Color,
    pub fg: Color,
    pub fg_muted: Color,
    pub fg_dim: Color,
    pub accent: Color,
    pub accent_soft: Color,
    pub on_air: Color,
    pub paused: Color,
    pub ok: Color,
    pub warn: Color,
    pub danger: Color,
    pub ice: Color,
}

impl Theme {
    pub fn build(kind: ThemeKind, mode: ColorMode) -> Self {
        match (kind, mode) {
            (ThemeKind::Bakelite, ColorMode::TrueColor) => Theme {
                kind,
                mode,
                bg_base: Color::Rgb(0x10, 0x11, 0x13),
                bg_panel: Color::Rgb(0x16, 0x18, 0x1B),
                bg_rail: Color::Rgb(0x13, 0x15, 0x18),
                bg_raise: Color::Rgb(0x1E, 0x22, 0x27),
                bg_scrim: Color::Rgb(0x0B, 0x0C, 0x0E),
                border: Color::Rgb(0x2A, 0x2F, 0x36),
                border_focus: Color::Rgb(0xC9, 0x8A, 0x43),
                fg: Color::Rgb(0xF2, 0xF3, 0xF5),
                fg_muted: Color::Rgb(0xA6, 0xAD, 0xB7),
                fg_dim: Color::Rgb(0x6E, 0x76, 0x81),
                accent: Color::Rgb(0xD7, 0x9A, 0x52),
                accent_soft: Color::Rgb(0x8A, 0x64, 0x38),
                on_air: Color::Rgb(0x7F, 0xD4, 0x8A),
                paused: Color::Rgb(0xD2, 0xB0, 0x6A),
                ok: Color::Rgb(0x7F, 0xD4, 0x8A),
                warn: Color::Rgb(0xE3, 0xB0, 0x6A),
                danger: Color::Rgb(0xE0, 0x7A, 0x73),
                ice: Color::Rgb(0x8F, 0xB7, 0xC9),
            },
            (ThemeKind::Bakelite, ColorMode::Ansi256) => Theme {
                kind,
                mode,
                bg_base: Color::Indexed(234),
                bg_panel: Color::Indexed(235),
                bg_rail: Color::Indexed(234),
                bg_raise: Color::Indexed(237),
                bg_scrim: Color::Indexed(233),
                border: Color::Indexed(240),
                border_focus: Color::Indexed(179),
                fg: Color::Indexed(255),
                fg_muted: Color::Indexed(249),
                fg_dim: Color::Indexed(244),
                accent: Color::Indexed(179),
                accent_soft: Color::Indexed(137),
                on_air: Color::Indexed(114),
                paused: Color::Indexed(186),
                ok: Color::Indexed(114),
                warn: Color::Indexed(179),
                danger: Color::Indexed(174),
                ice: Color::Indexed(110),
            },
            (ThemeKind::StudioLight, ColorMode::TrueColor) => Theme {
                kind,
                mode,
                bg_base: Color::Rgb(0xF6, 0xF7, 0xF8),
                bg_panel: Color::Rgb(0xFF, 0xFF, 0xFF),
                bg_rail: Color::Rgb(0xF1, 0xF3, 0xF5),
                bg_raise: Color::Rgb(0xE8, 0xEB, 0xEF),
                bg_scrim: Color::Rgb(0xD9, 0xDD, 0xE3),
                border: Color::Rgb(0xD4, 0xDA, 0xE1),
                border_focus: Color::Rgb(0xA8, 0x61, 0x10),
                fg: Color::Rgb(0x17, 0x1A, 0x1F),
                fg_muted: Color::Rgb(0x5A, 0x64, 0x70),
                fg_dim: Color::Rgb(0x7A, 0x85, 0x92),
                accent: Color::Rgb(0xA8, 0x61, 0x10),
                accent_soft: Color::Rgb(0xD6, 0xB8, 0x92),
                on_air: Color::Rgb(0x1F, 0x7A, 0x45),
                paused: Color::Rgb(0x8A, 0x65, 0x08),
                ok: Color::Rgb(0x1F, 0x7A, 0x45),
                warn: Color::Rgb(0xA8, 0x61, 0x10),
                danger: Color::Rgb(0xB3, 0x3A, 0x3A),
                ice: Color::Rgb(0x2B, 0x6F, 0x86),
            },
            (ThemeKind::StudioLight, ColorMode::Ansi256) => Theme {
                kind,
                mode,
                bg_base: Color::Indexed(254),
                bg_panel: Color::Indexed(231),
                bg_rail: Color::Indexed(255),
                bg_raise: Color::Indexed(252),
                bg_scrim: Color::Indexed(250),
                border: Color::Indexed(250),
                border_focus: Color::Indexed(130),
                fg: Color::Indexed(235),
                fg_muted: Color::Indexed(241),
                fg_dim: Color::Indexed(245),
                accent: Color::Indexed(130),
                accent_soft: Color::Indexed(180),
                on_air: Color::Indexed(29),
                paused: Color::Indexed(136),
                ok: Color::Indexed(29),
                warn: Color::Indexed(130),
                danger: Color::Indexed(131),
                ice: Color::Indexed(31),
            },
            (ThemeKind::Native, _) | (_, ColorMode::Ansi16) => Theme {
                kind,
                mode,
                bg_base: Color::Reset,
                bg_panel: Color::Reset,
                bg_rail: Color::Reset,
                bg_raise: Color::DarkGray,
                bg_scrim: Color::Reset,
                border: Color::DarkGray,
                border_focus: Color::Yellow,
                fg: Color::Reset,
                fg_muted: Color::Gray,
                fg_dim: Color::DarkGray,
                accent: Color::Yellow,
                accent_soft: Color::DarkGray,
                on_air: Color::Green,
                paused: Color::Yellow,
                ok: Color::Green,
                warn: Color::Yellow,
                danger: Color::Red,
                ice: Color::Cyan,
            },
        }
    }
}

pub fn origin_badge(origin: &str) -> &'static str {
    match origin {
        "human" => "[H]",
        "agent" => "[A]",
        "radio" => "[R]",
        "for_you" => "[F]",
        "playlist" => "[P]",
        "spotify_import" => "[S]",
        "local" => "[L]",
        _ => "[?]",
    }
}

pub fn origin_label(origin: &str) -> &'static str {
    match origin {
        "human" => "Queue",
        "agent" => "Agent",
        "radio" => "Radio",
        "for_you" => "For You",
        "playlist" => "Playlist",
        "spotify_import" => "Spotify",
        "local" => "Local",
        _ => "Stream",
    }
}

pub fn play_state_lamp(state: &str) -> &'static str {
    match state {
        "playing" => "● ON AIR",
        "paused" => "◫ PAUSED",
        _ => "○ STOPPED",
    }
}
