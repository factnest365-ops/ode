//! YT Music `FEmusic_home` shelf parser and card classifier.

use crate::ytmusic::parse::{parse_responsive_item, SearchItem};
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ShelfKind {
    ListenAgain,
    Mixes,
    MusicVideos,
    Albums,
    Playlists,
    Shows,
    CoversRemixes,
    Trending,
    Other,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CardKind {
    Track,
    Video,
    Album,
    Playlist,
    Show,
    Artist,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShelfCard {
    pub id: String,
    pub title: String,
    pub subtitle: String,
    pub artwork_url: Option<String>,
    pub kind: CardKind,
    pub browse_id: Option<String>,
    pub video_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HomeShelf {
    pub title: String,
    pub kind: ShelfKind,
    pub items: Vec<ShelfCard>,
}

pub fn classify_shelf_title(title: &str) -> ShelfKind {
    let lower = title.trim().to_ascii_lowercase();
    if lower.contains("cover") || lower.contains("remix") {
        ShelfKind::CoversRemixes
    } else if lower.contains("listen again") {
        ShelfKind::ListenAgain
    } else if lower.contains("podcast") || lower.contains("shows") || lower.contains("episode") {
        ShelfKind::Shows
    } else if lower.contains("music video") || lower.contains("videos") {
        ShelfKind::MusicVideos
    } else if lower.contains("trending") || lower.contains("chart") {
        ShelfKind::Trending
    } else if lower.contains("mixed for you")
        || lower.contains("mixes")
        || lower.contains("supermix")
        || lower.contains("mix")
    {
        ShelfKind::Mixes
    } else if lower.contains("album") {
        ShelfKind::Albums
    } else if lower.contains("playlist") {
        ShelfKind::Playlists
    } else {
        ShelfKind::Other
    }
}

pub fn parse_home_shelves(root: &Value) -> Vec<HomeShelf> {
    let mut shelves = Vec::new();
    walk(root, &mut |v| {
        let Some(carousel) = v.get("musicCarouselShelfRenderer") else {
            return;
        };
        let title =
            runs_text(carousel.pointer("/header/musicCarouselShelfBasicHeaderRenderer/title"))
                .unwrap_or_default();
        let kind = classify_shelf_title(&title);

        let mut items = Vec::new();
        if let Some(contents) = carousel.get("contents").and_then(Value::as_array) {
            for entry in contents {
                if let Some(card) = entry
                    .get("musicTwoRowItemRenderer")
                    .and_then(|r| parse_two_row_item(r, kind))
                {
                    items.push(card);
                } else if let Some(card) = entry
                    .get("musicResponsiveListItemRenderer")
                    .and_then(|r| parse_responsive_card(r, kind))
                {
                    items.push(card);
                }
            }
        }

        if !items.is_empty() {
            shelves.push(HomeShelf { title, kind, items });
        }
    });
    shelves
}

fn parse_two_row_item(r: &Value, shelf_kind: ShelfKind) -> Option<ShelfCard> {
    let title = runs_text(r.get("title"))?;
    let subtitle = runs_text(r.get("subtitle")).unwrap_or_default();
    let artwork_url =
        best_thumbnail(r.pointer("/thumbnailRenderer/musicThumbnailRenderer/thumbnail/thumbnails"));

    let watch = r
        .pointer("/navigationEndpoint/watchEndpoint")
        .or_else(|| {
            r.pointer(
                "/thumbnailOverlay/musicItemThumbnailOverlayRenderer/content/musicPlayButtonRenderer/playNavigationEndpoint/watchEndpoint",
            )
        });
    let video_id = watch
        .and_then(|w| w.get("videoId"))
        .and_then(Value::as_str)
        .map(str::to_string);
    let music_video_type = watch
        .and_then(|w| {
            w.pointer("/watchEndpointMusicSupportedConfigs/watchEndpointMusicConfig/musicVideoType")
        })
        .and_then(Value::as_str);

    let browse = r.pointer("/navigationEndpoint/browseEndpoint");
    let browse_id = browse
        .and_then(|b| b.get("browseId"))
        .and_then(Value::as_str)
        .map(str::to_string);
    let page_type = browse
        .and_then(|b| {
            b.pointer(
                "/browseEndpointContextSupportedConfigs/browseEndpointContextMusicConfig/pageType",
            )
        })
        .and_then(Value::as_str)
        .unwrap_or("");

    let kind = if video_id.is_some() {
        let is_video = matches!(
            music_video_type,
            Some("MUSIC_VIDEO_TYPE_OMV") | Some("MUSIC_VIDEO_TYPE_UGC")
        ) || shelf_kind == ShelfKind::MusicVideos;
        if is_video {
            CardKind::Video
        } else {
            CardKind::Track
        }
    } else if let Some(bid) = browse_id.as_deref() {
        if bid.starts_with("MPREb_") || page_type == "MUSIC_PAGE_TYPE_ALBUM" {
            CardKind::Album
        } else if bid.starts_with("UC") || page_type == "MUSIC_PAGE_TYPE_ARTIST" {
            CardKind::Artist
        } else if bid.starts_with("MPSPP")
            || page_type == "MUSIC_PAGE_TYPE_PODCAST_SHOW_DETAIL_PAGE"
            || shelf_kind == ShelfKind::Shows
        {
            CardKind::Show
        } else {
            CardKind::Playlist
        }
    } else if shelf_kind == ShelfKind::Shows {
        CardKind::Show
    } else {
        CardKind::Playlist
    };

    let id = video_id
        .as_deref()
        .map(|vid| format!("yt:{vid}"))
        .or_else(|| browse_id.clone())
        .unwrap_or_else(|| title.clone());

    Some(ShelfCard {
        id,
        title,
        subtitle,
        artwork_url,
        kind,
        browse_id,
        video_id,
    })
}

fn parse_responsive_card(r: &Value, shelf_kind: ShelfKind) -> Option<ShelfCard> {
    match parse_responsive_item(r)? {
        SearchItem::Track(t) => {
            let is_video = matches!(
                t.music_video_type.as_deref(),
                Some("MUSIC_VIDEO_TYPE_OMV") | Some("MUSIC_VIDEO_TYPE_UGC")
            ) || shelf_kind == ShelfKind::MusicVideos;
            let subtitle = match (&t.artist, &t.album) {
                (Some(a), Some(al)) => format!("{a} • {al}"),
                (Some(a), None) => a.clone(),
                (None, Some(al)) => al.clone(),
                (None, None) => String::new(),
            };
            Some(ShelfCard {
                id: t.id,
                title: t.title,
                subtitle,
                artwork_url: t.artwork_url,
                kind: if is_video {
                    CardKind::Video
                } else {
                    CardKind::Track
                },
                browse_id: None,
                video_id: Some(t.source_id),
            })
        }
        SearchItem::Album {
            browse_id,
            title,
            subtitle,
            artwork_url,
        } => Some(ShelfCard {
            id: browse_id.clone(),
            title,
            subtitle,
            artwork_url,
            kind: CardKind::Album,
            browse_id: Some(browse_id),
            video_id: None,
        }),
        SearchItem::Artist {
            browse_id,
            name,
            subtitle,
            artwork_url,
        } => Some(ShelfCard {
            id: browse_id.clone(),
            title: name,
            subtitle,
            artwork_url,
            kind: CardKind::Artist,
            browse_id: Some(browse_id),
            video_id: None,
        }),
        SearchItem::Playlist {
            browse_id,
            title,
            subtitle,
            artwork_url,
        } => Some(ShelfCard {
            id: browse_id.clone(),
            title,
            subtitle,
            artwork_url,
            kind: if shelf_kind == ShelfKind::Shows {
                CardKind::Show
            } else {
                CardKind::Playlist
            },
            browse_id: Some(browse_id),
            video_id: None,
        }),
    }
}

fn runs_text(v: Option<&Value>) -> Option<String> {
    let v = v?;
    if let Some(simple) = v.get("simpleText").and_then(Value::as_str) {
        return Some(simple.to_string());
    }
    let arr = v.get("runs").and_then(Value::as_array)?;
    let joined: String = arr
        .iter()
        .filter_map(|r| r.get("text").and_then(Value::as_str))
        .collect();
    if joined.is_empty() {
        None
    } else {
        Some(joined)
    }
}

fn best_thumbnail(v: Option<&Value>) -> Option<String> {
    let arr = v?.as_array()?;
    arr.iter()
        .max_by_key(|t| t.get("width").and_then(Value::as_u64).unwrap_or(0))
        .and_then(|t| t.get("url").and_then(Value::as_str))
        .map(str::to_string)
}

fn walk<F: FnMut(&Value)>(v: &Value, f: &mut F) {
    match v {
        Value::Object(map) => {
            f(v);
            for val in map.values() {
                walk(val, f);
            }
        }
        Value::Array(arr) => {
            for item in arr {
                walk(item, f);
            }
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn classify_every_shelf_kind() {
        assert_eq!(classify_shelf_title("Listen again"), ShelfKind::ListenAgain);
        assert_eq!(classify_shelf_title("Mixed for you"), ShelfKind::Mixes);
        assert_eq!(classify_shelf_title("Music videos"), ShelfKind::MusicVideos);
        assert_eq!(classify_shelf_title("Albums for you"), ShelfKind::Albums);
        assert_eq!(
            classify_shelf_title("Recommended playlists"),
            ShelfKind::Playlists
        );
        assert_eq!(classify_shelf_title("Podcasts"), ShelfKind::Shows);
        assert_eq!(classify_shelf_title("Shows for you"), ShelfKind::Shows);
        assert_eq!(
            classify_shelf_title("Covers & remixes"),
            ShelfKind::CoversRemixes
        );
        assert_eq!(classify_shelf_title("Trending songs"), ShelfKind::Trending);
        assert_eq!(classify_shelf_title("Quick picks"), ShelfKind::Other);
    }

    #[test]
    fn parse_two_row_and_responsive_and_skip_empty_shelves() {
        let fixture = json!({
            "contents": {
                "singleColumnBrowseResultsRenderer": {
                    "tabs": [{
                        "tabRenderer": {
                            "content": {
                                "sectionListRenderer": {
                                    "contents": [
                                        {
                                            "musicCarouselShelfRenderer": {
                                                "header": {
                                                    "musicCarouselShelfBasicHeaderRenderer": {
                                                        "title": { "runs": [{ "text": "Empty shelf" }] }
                                                    }
                                                },
                                                "contents": []
                                            }
                                        },
                                        {
                                            "musicCarouselShelfRenderer": {
                                                "header": {
                                                    "musicCarouselShelfBasicHeaderRenderer": {
                                                        "title": { "runs": [{ "text": "Listen again" }] }
                                                    }
                                                },
                                                "contents": [
                                                    {
                                                        "musicTwoRowItemRenderer": {
                                                            "title": { "runs": [{ "text": "Night Drive" }] },
                                                            "subtitle": { "runs": [{ "text": "Neon" }] },
                                                            "thumbnailRenderer": {
                                                                "musicThumbnailRenderer": {
                                                                    "thumbnail": {
                                                                        "thumbnails": [
                                                                            { "url": "https://img/sm.jpg", "width": 120 },
                                                                            { "url": "https://img/lg.jpg", "width": 544 }
                                                                        ]
                                                                    }
                                                                }
                                                            },
                                                            "navigationEndpoint": {
                                                                "watchEndpoint": {
                                                                    "videoId": "vid123",
                                                                    "watchEndpointMusicSupportedConfigs": {
                                                                        "watchEndpointMusicConfig": {
                                                                            "musicVideoType": "MUSIC_VIDEO_TYPE_ATV"
                                                                        }
                                                                    }
                                                                }
                                                            }
                                                        }
                                                    },
                                                    {
                                                        "musicTwoRowItemRenderer": {
                                                            "title": { "runs": [{ "text": "Midnight Album" }] },
                                                            "subtitle": { "runs": [{ "text": "Artist A • 2026" }] },
                                                            "navigationEndpoint": {
                                                                "browseEndpoint": {
                                                                    "browseId": "MPREb_abc",
                                                                    "browseEndpointContextSupportedConfigs": {
                                                                        "browseEndpointContextMusicConfig": {
                                                                            "pageType": "MUSIC_PAGE_TYPE_ALBUM"
                                                                        }
                                                                    }
                                                                }
                                                            }
                                                        }
                                                    }
                                                ]
                                            }
                                        },
                                        {
                                            "musicCarouselShelfRenderer": {
                                                "header": {
                                                    "musicCarouselShelfBasicHeaderRenderer": {
                                                        "title": { "runs": [{ "text": "Trending songs" }] }
                                                    }
                                                },
                                                "contents": [
                                                    {
                                                        "musicResponsiveListItemRenderer": {
                                                            "flexColumns": [
                                                                {
                                                                    "musicResponsiveListItemFlexColumnRenderer": {
                                                                        "text": {
                                                                            "runs": [{
                                                                                "text": "Pulse",
                                                                                "navigationEndpoint": {
                                                                                    "watchEndpoint": { "videoId": "vid999" }
                                                                                }
                                                                            }]
                                                                        }
                                                                    }
                                                                },
                                                                {
                                                                    "musicResponsiveListItemFlexColumnRenderer": {
                                                                        "text": {
                                                                            "runs": [{ "text": "Song • Synth Kid • 3:21" }]
                                                                        }
                                                                    }
                                                                }
                                                            ],
                                                            "thumbnail": {
                                                                "musicThumbnailRenderer": {
                                                                    "thumbnail": {
                                                                        "thumbnails": [
                                                                            { "url": "https://img/pulse.jpg", "width": 226 }
                                                                        ]
                                                                    }
                                                                }
                                                            }
                                                        }
                                                    }
                                                ]
                                            }
                                        }
                                    ]
                                }
                            }
                        }
                    }]
                }
            }
        });

        let shelves = parse_home_shelves(&fixture);
        assert_eq!(shelves.len(), 2);

        assert_eq!(shelves[0].title, "Listen again");
        assert_eq!(shelves[0].kind, ShelfKind::ListenAgain);
        assert_eq!(shelves[0].items.len(), 2);
        assert_eq!(shelves[0].items[0].video_id.as_deref(), Some("vid123"));
        assert_eq!(
            shelves[0].items[0].artwork_url.as_deref(),
            Some("https://img/lg.jpg")
        );
        assert_eq!(shelves[0].items[0].kind, CardKind::Track);
        assert_eq!(shelves[0].items[1].browse_id.as_deref(), Some("MPREb_abc"));
        assert_eq!(shelves[0].items[1].kind, CardKind::Album);

        assert_eq!(shelves[1].title, "Trending songs");
        assert_eq!(shelves[1].kind, ShelfKind::Trending);
        assert_eq!(shelves[1].items.len(), 1);
        assert_eq!(shelves[1].items[0].video_id.as_deref(), Some("vid999"));
        assert_eq!(
            shelves[1].items[0].artwork_url.as_deref(),
            Some("https://img/pulse.jpg")
        );
    }

    #[test]
    fn parse_music_videos_and_shows_kinds() {
        let fixture = json!({
            "items": [
                {
                    "musicCarouselShelfRenderer": {
                        "header": {
                            "musicCarouselShelfBasicHeaderRenderer": {
                                "title": { "runs": [{ "text": "Music videos" }] }
                            }
                        },
                        "contents": [{
                            "musicTwoRowItemRenderer": {
                                "title": { "runs": [{ "text": "Skyline MV" }] },
                                "subtitle": { "runs": [{ "text": "Sky" }] },
                                "navigationEndpoint": {
                                    "watchEndpoint": {
                                        "videoId": "mv01",
                                        "watchEndpointMusicSupportedConfigs": {
                                            "watchEndpointMusicConfig": {
                                                "musicVideoType": "MUSIC_VIDEO_TYPE_OMV"
                                            }
                                        }
                                    }
                                }
                            }
                        }]
                    }
                },
                {
                    "musicCarouselShelfRenderer": {
                        "header": {
                            "musicCarouselShelfBasicHeaderRenderer": {
                                "title": { "runs": [{ "text": "Shows" }] }
                            }
                        },
                        "contents": [{
                            "musicTwoRowItemRenderer": {
                                "title": { "runs": [{ "text": "Deep Work FM" }] },
                                "subtitle": { "runs": [{ "text": "Host" }] },
                                "navigationEndpoint": {
                                    "browseEndpoint": { "browseId": "MPSPP123" }
                                }
                            }
                        }]
                    }
                }
            ]
        });

        let shelves = parse_home_shelves(&fixture);
        assert_eq!(shelves.len(), 2);
        assert_eq!(shelves[0].items[0].kind, CardKind::Video);
        assert_eq!(shelves[1].items[0].kind, CardKind::Show);
    }
}
