//! YT Music `FEmusic_explore` shelf parser and niche-viral query biasing.

use crate::ytmusic::home::{parse_home_shelves, HomeShelf};
use serde_json::Value;

pub const MAX_EXPLORE_QUERIES: usize = 4;

pub fn parse_explore_shelves(root: &Value) -> Vec<HomeShelf> {
    parse_home_shelves(root)
}

/// Build up to 4 deduplicated niche-viral discovery queries from top artists and an optional mood.
pub fn build_niche_explore_queries(top_artists: &[String], mood: Option<&str>) -> Vec<String> {
    let mut artists: Vec<&str> = Vec::new();
    for raw in top_artists {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            continue;
        }
        if !artists.iter().any(|a| a.eq_ignore_ascii_case(trimmed)) {
            artists.push(trimmed);
        }
    }
    let mood = mood.map(str::trim).filter(|m| !m.is_empty());

    let mut candidates: Vec<String> = Vec::new();
    match (artists.as_slice(), mood) {
        ([], Some(m)) => {
            candidates.push(format!("{m} hidden gems"));
            candidates.push(format!("{m} indie viral"));
        }
        ([a0, a1, ..], Some(m)) => {
            candidates.push(format!("{a0} {m}"));
            candidates.push(format!("{a1} {m}"));
            candidates.push(format!("{m} hidden gems"));
            candidates.push(format!("{a0} rare remixes"));
        }
        ([a0], Some(m)) => {
            candidates.push(format!("{a0} {m}"));
            candidates.push(format!("{m} hidden gems"));
            candidates.push(format!("{a0} rare remixes"));
        }
        ([a0, a1, a2, ..], None) => {
            candidates.push(format!("{a0} deep cuts"));
            candidates.push(format!("{a1} similar artists"));
            candidates.push(format!("{a2} underground"));
            candidates.push(format!("{a0} rare remixes"));
        }
        ([a0, a1], None) => {
            candidates.push(format!("{a0} deep cuts"));
            candidates.push(format!("{a1} similar artists"));
            candidates.push(format!("{a0} rare remixes"));
        }
        ([a0], None) => {
            candidates.push(format!("{a0} deep cuts"));
            candidates.push(format!("{a0} similar artists"));
        }
        ([], None) => {}
    }

    let mut out: Vec<String> = Vec::new();
    for q in candidates {
        if out.len() >= MAX_EXPLORE_QUERIES {
            break;
        }
        if !out.iter().any(|existing| existing.eq_ignore_ascii_case(&q)) {
            out.push(q);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ytmusic::home::ShelfKind;
    use serde_json::json;

    #[test]
    fn explore_shelves_delegate_to_home_parser() {
        let fixture = json!({
            "musicCarouselShelfRenderer": {
                "header": {
                    "musicCarouselShelfBasicHeaderRenderer": {
                        "title": { "runs": [{ "text": "Covers & remixes" }] }
                    }
                },
                "contents": [{
                    "musicTwoRowItemRenderer": {
                        "title": { "runs": [{ "text": "Acoustic Flip" }] },
                        "subtitle": { "runs": [{ "text": "Bedroom Artist" }] },
                        "navigationEndpoint": {
                            "watchEndpoint": { "videoId": "flip1" }
                        }
                    }
                }]
            }
        });
        let shelves = parse_explore_shelves(&fixture);
        assert_eq!(shelves.len(), 1);
        assert_eq!(shelves[0].kind, ShelfKind::CoversRemixes);
        assert_eq!(shelves[0].items[0].video_id.as_deref(), Some("flip1"));
    }

    #[test]
    fn niche_queries_are_bounded_and_deduplicated() {
        let artists = vec![
            "Nujabes".to_string(),
            "nujabes".to_string(),
            "J Dilla".to_string(),
            "Uyama Hiroto".to_string(),
        ];
        let q = build_niche_explore_queries(&artists, Some("late night"));
        assert!(!q.is_empty() && q.len() <= MAX_EXPLORE_QUERIES);
        assert!(q.iter().any(|s| s == "Nujabes late night"));
        assert!(q.iter().any(|s| s == "J Dilla late night"));
        let unique: std::collections::HashSet<String> =
            q.iter().map(|s| s.to_ascii_lowercase()).collect();
        assert_eq!(unique.len(), q.len());
    }

    #[test]
    fn niche_queries_handle_empty_and_mood_only() {
        assert!(build_niche_explore_queries(&[], None).is_empty());
        let mood_only = build_niche_explore_queries(&[], Some("  focus  "));
        assert_eq!(mood_only.len(), 2);
        assert_eq!(mood_only[0], "focus hidden gems");
    }
}
