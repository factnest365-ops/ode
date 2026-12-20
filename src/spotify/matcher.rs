//! Pure Spotify -> YouTube Music `MUSIC_VIDEO_TYPE_ATV` matching scorer.
//!
//! Uses exact Phase 0 thresholds & anti-cover/karaoke/live/remix penalties
//! from `docs/phase0/spotify.md`.

use crate::spotify::SpotifyTrack;
use crate::types::Track;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;

const PENALTY_TERMS: &[&str] = &[
    "live",
    "karaoke",
    "cover",
    "tribute",
    "remix",
    "acoustic",
    "piano",
    "instrumental",
    "sped up",
    "slowed",
    "nightcore",
    "8d",
    "lyrics",
];

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MatchScore {
    pub score: f64,
    pub title_sim: f64,
    pub artist_overlap: f64,
    pub duration_delta_secs: Option<f64>,
    pub is_atv: bool,
    pub penalty_triggered: bool,
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MatchedTrack {
    pub spotify: SpotifyTrack,
    pub track: Track,
    pub match_score: MatchScore,
}

#[derive(Debug, Clone, PartialEq)]
pub enum MatchOutcome {
    Matched(MatchedTrack),
    LowConfidence(MatchedTrack),
    Unmatched(SpotifyTrack),
}

pub fn normalize_text(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let lower = input
        .replace('\u{00a0}', " ")
        .replace('&', " and ")
        .to_lowercase();
    let mut prev_space = true;
    for ch in lower.chars() {
        if ch.is_alphanumeric() {
            out.push(ch);
            prev_space = false;
        } else if !prev_space {
            out.push(' ');
            prev_space = true;
        }
    }
    out.trim().to_string()
}

/// Strip `(feat. ...)`, `[...]`, and trailing `- Remastered...` suffixes for core comparison.
pub fn title_core(input: &str) -> String {
    let mut s = input.replace('\u{00a0}', " ");
    // Drop parenthetical and bracketed groups.
    for (open, close) in [('(', ')'), ('[', ']')] {
        let mut out = String::with_capacity(s.len());
        let mut depth = 0usize;
        for ch in s.chars() {
            if ch == open {
                depth += 1;
            } else if ch == close && depth > 0 {
                depth -= 1;
            } else if depth == 0 {
                out.push(ch);
            }
        }
        s = out;
    }
    let lower = s.to_lowercase();
    for marker in [" feat.", " feat ", " ft.", " ft "] {
        if let Some(idx) = lower.find(marker) {
            s.truncate(idx);
            break;
        }
    }
    if let Some((head, tail)) = s.rsplit_once(" - ") {
        let t = tail.to_lowercase();
        if t.contains("remaster")
            || t.contains("single")
            || t.contains("radio edit")
            || t.contains("version")
            || t.contains("edit")
            || t.contains("mix")
            || t.contains("mono")
            || t.contains("stereo")
        {
            s = head.to_string();
        }
    }
    normalize_text(&s)
}

fn token_set(s: &str) -> HashSet<String> {
    s.split_whitespace()
        .filter(|t| !t.is_empty())
        .map(str::to_string)
        .collect()
}

pub fn token_f1(a: &str, b: &str) -> f64 {
    let sa = token_set(a);
    let sb = token_set(b);
    if sa.is_empty() || sb.is_empty() {
        return 0.0;
    }
    let inter = sa.intersection(&sb).count() as f64;
    if inter == 0.0 {
        return 0.0;
    }
    let prec = inter / sa.len() as f64;
    let rec = inter / sb.len() as f64;
    2.0 * prec * rec / (prec + rec)
}

fn has_term(normalized: &str, term: &str) -> bool {
    if term.contains(' ') {
        normalized.contains(term)
    } else {
        normalized.split_whitespace().any(|tok| tok == term)
    }
}

pub fn score_candidate(sp: &SpotifyTrack, yt: &Track) -> MatchScore {
    let sp_core = title_core(&sp.title);
    let yt_core = title_core(&yt.title);
    let title_sim = token_f1(&sp_core, &yt_core);

    let sp_artists_joined = sp.artists.join(" ");
    let sp_artists_norm = normalize_text(&sp_artists_joined);
    let yt_artists_norm = normalize_text(yt.artist.as_deref().unwrap_or(""));
    let mut artist_overlap = token_f1(&sp_artists_norm, &yt_artists_norm);
    // Phase 0 note: don't let featured-artist bookkeeping demote primary artist recall.
    if let Some(primary) = sp.artists.first() {
        let p_norm = normalize_text(primary);
        if !p_norm.is_empty() && yt_artists_norm.contains(&p_norm) && artist_overlap < 0.55 {
            artist_overlap = 0.55;
        }
    }

    let (duration_score, duration_delta_secs) = match yt.duration_secs {
        Some(yt_secs) => {
            let sp_secs = sp.duration_ms as f64 / 1000.0;
            let delta = (yt_secs as f64 - sp_secs).abs();
            let dscore = if delta <= 2.0 {
                1.0
            } else if delta >= 15.0 {
                0.0
            } else {
                1.0 - (delta - 2.0) / 13.0
            };
            (dscore, Some(delta))
        }
        None => (0.5, None),
    };

    let sp_full_norm = normalize_text(&sp.title);
    let yt_full_norm = normalize_text(&yt.title);
    let mut penalty_triggered = false;
    let mut penalty_term: Option<&str> = None;
    for term in PENALTY_TERMS {
        if has_term(&yt_full_norm, term) && !has_term(&sp_full_norm, term) {
            penalty_triggered = true;
            penalty_term = Some(term);
            break;
        }
    }
    let penalty = if penalty_triggered { 0.25 } else { 0.0 };

    let is_atv = yt.music_video_type.as_deref() == Some("MUSIC_VIDEO_TYPE_ATV");
    let atv_bonus = if is_atv { 0.05 } else { -0.05 };

    let raw = 0.5 * title_sim + 0.3 * artist_overlap + 0.2 * duration_score + atv_bonus - penalty;
    let score = raw.clamp(0.0, 1.0);

    let reason = if let Some(term) = penalty_term {
        format!("penalized variant '{term}'")
    } else if is_atv {
        match duration_delta_secs {
            Some(d) => format!("ATV match (delta {d:.1}s)"),
            None => "ATV match (no duration)".to_string(),
        }
    } else {
        match duration_delta_secs {
            Some(d) => format!("non-ATV match (delta {d:.1}s)"),
            None => "non-ATV match".to_string(),
        }
    };

    MatchScore {
        score,
        title_sim,
        artist_overlap,
        duration_delta_secs,
        is_atv,
        penalty_triggered,
        reason,
    }
}

pub fn pick_best_match(sp: &SpotifyTrack, candidates: &[Track]) -> MatchOutcome {
    let mut best: Option<(Track, MatchScore)> = None;
    for yt in candidates.iter().take(10) {
        let sc = score_candidate(sp, yt);
        if best
            .as_ref()
            .map(|(_, b)| sc.score > b.score)
            .unwrap_or(true)
        {
            best = Some((yt.clone(), sc));
        }
    }
    let Some((track, match_score)) = best else {
        return MatchOutcome::Unmatched(sp.clone());
    };
    let delta_ok = match_score
        .duration_delta_secs
        .map(|d| d <= 5.0)
        .unwrap_or(false);
    let is_high = match_score.score >= 0.85
        && delta_ok
        && match_score.title_sim >= 0.9
        && match_score.artist_overlap >= 0.5
        && match_score.is_atv
        && !match_score.penalty_triggered;

    let mt = MatchedTrack {
        spotify: sp.clone(),
        track,
        match_score,
    };
    if is_high {
        MatchOutcome::Matched(mt)
    } else if mt.match_score.score >= 0.6 {
        MatchOutcome::LowConfidence(mt)
    } else {
        MatchOutcome::Unmatched(sp.clone())
    }
}
