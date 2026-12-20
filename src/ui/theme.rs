//! Themes & color-depth fallback (`TrueColor`, `Ansi256`, `Ansi16`).
//!
//! Default theme: **Bakelite** (`After Hours Broadcast` warm near-black studio).
//! Rule: color is never the only channel — every state/origin carries a glyph.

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
            ThemeKind::Bakelite => "bakelite",
            ThemeKind::StudioLight => "light",
            ThemeKind::Native => "native",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s.to_ascii_lowercase().as_str() {
            "bakelite" | "dark" => Some(ThemeKind::Bakelite),
            "light" | "studio" | "studio-light" => Some(ThemeKind::StudioLight),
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
    pub border: Color,
    pub border_focus: Color,
    pub fg: Color,
    pub fg_muted: Color,
    pub accent: Color,
    pub on_air: Color,
    pub paused: Color,
    pub ok: Color,
    pub warn: Color,
    pub ice: Color,
}

impl Theme {
    pub fn build(kind: ThemeKind, mode: ColorMode) -> Self {
        match (kind, mode) {
            (ThemeKind::Bakelite, ColorMode::TrueColor) => Theme {
                kind,
                mode,
                bg_base: Color::Rgb(0x0F, 0x0D, 0x0C),
                bg_panel: Color::Rgb(0x18, 0x14, 0x12),
                bg_rail: Color::Rgb(0x22, 0x1C, 0x18),
                bg_raise: Color::Rgb(0x2C, 0x24, 0x20),
                border: Color::Rgb(0x3D, 0x32, 0x2B),
                border_focus: Color::Rgb(0xE8, 0x9C, 0x3C),
                fg: Color::Rgb(0xF3, 0xEA, 0xDC),
                fg_muted: Color::Rgb(0x9C, 0x8C, 0x7D),
                accent: Color::Rgb(0xE8, 0x9C, 0x3C),
                on_air: Color::Rgb(0xE0, 0x46, 0x38),
                paused: Color::Rgb(0xD9, 0xA4, 0x41),
                ok: Color::Rgb(0x6F, 0xBF, 0x73),
                warn: Color::Rgb(0xE8, 0x9C, 0x3C),
                ice: Color::Rgb(0x7E, 0xC4, 0xCF),
            },
            (ThemeKind::Bakelite, ColorMode::Ansi256) => Theme {
                kind,
                mode,
                bg_base: Color::Indexed(233),
                bg_panel: Color::Indexed(234),
                bg_rail: Color::Indexed(235),
                bg_raise: Color::Indexed(236),
                border: Color::Indexed(239),
                border_focus: Color::Indexed(214),
                fg: Color::Indexed(223),
                fg_muted: Color::Indexed(137),
                accent: Color::Indexed(214),
                on_air: Color::Indexed(167),
                paused: Color::Indexed(179),
                ok: Color::Indexed(108),
                warn: Color::Indexed(214),
                ice: Color::Indexed(110),
            },
            (ThemeKind::StudioLight, ColorMode::TrueColor) => Theme {
                kind,
                mode,
                bg_base: Color::Rgb(0xF6, 0xF1, 0xE7),
                bg_panel: Color::Rgb(0xFF, 0xFC, 0xF5),
                bg_rail: Color::Rgb(0xE9, 0xE1, 0xD2),
                bg_raise: Color::Rgb(0xDF, 0xD4, 0xC0),
                border: Color::Rgb(0xB8, 0xAA, 0x94),
                border_focus: Color::Rgb(0xB3, 0x5A, 0x00),
                fg: Color::Rgb(0x1E, 0x18, 0x12),
                fg_muted: Color::Rgb(0x63, 0x56, 0x48),
                accent: Color::Rgb(0xB3, 0x5A, 0x00),
                on_air: Color::Rgb(0xB9, 0x1C, 0x1C),
                paused: Color::Rgb(0x9A, 0x67, 0x00),
                ok: Color::Rgb(0x16, 0x65, 0x34),
                warn: Color::Rgb(0xB3, 0x5A, 0x00),
                ice: Color::Rgb(0x0F, 0x62, 0x7A),
            },
            (ThemeKind::StudioLight, ColorMode::Ansi256) => Theme {
                kind,
                mode,
                bg_base: Color::Indexed(230),
                bg_panel: Color::Indexed(231),
                bg_rail: Color::Indexed(223),
                bg_raise: Color::Indexed(187),
                border: Color::Indexed(144),
                border_focus: Color::Indexed(130),
                fg: Color::Indexed(234),
                fg_muted: Color::Indexed(241),
                accent: Color::Indexed(130),
                on_air: Color::Indexed(124),
                paused: Color::Indexed(136),
                ok: Color::Indexed(28),
                warn: Color::Indexed(130),
                ice: Color::Indexed(24),
            },
            (ThemeKind::Native, _) | (_, ColorMode::Ansi16) => Theme {
                kind,
                mode,
                bg_base: Color::Reset,
                bg_panel: Color::Reset,
                bg_rail: Color::Reset,
                bg_raise: Color::DarkGray,
                border: Color::DarkGray,
                border_focus: Color::Yellow,
                fg: Color::Reset,
                fg_muted: Color::Gray,
                accent: Color::Yellow,
                on_air: Color::Red,
                paused: Color::Yellow,
                ok: Color::Green,
                warn: Color::Yellow,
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
        "playlist" => "[P]",
        "spotify_import" => "[S]",
        "local" => "[L]",
        _ => "[?]",
    }
}

pub fn play_state_lamp(state: &str) -> &'static str {
    match state {
        "playing" => "● ON AIR",
        "paused" => "❚❚ PAUSED",
        _ => "■ STOPPED",
    }
}
