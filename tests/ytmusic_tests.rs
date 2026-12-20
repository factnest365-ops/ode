use deck::library::Db;
use deck::types::Track;
use deck::ytmusic::auth::{build_sapisidhash, CookieAuth};
use deck::ytmusic::mutate;
use deck::ytmusic::parse::{
    is_signin_required, parse_lyrics, parse_player_stream_url, parse_playlist_browse,
    parse_radio_next, parse_search, parse_watch_tabs, LyricsResult, SearchItem,
};
use deck::ytmusic::sync::{
    cache_lyrics, read_cached_lyrics, read_history, read_likes, write_track_cache,
};
use deck::ytmusic::url_cache::{parse_expire_param, UrlTtlCache};
use deck::ytmusic::{normalize_playlist_browse_id, InnerTubeClient, SearchFilter, YtError};
use serde_json::json;

#[test]
fn search_parser_extracts_atv_and_omv_and_album() {
    let fixture = json!({
        "contents": {
            "tabbedSearchResultsRenderer": {
                "tabs": [{
                    "tabRenderer": {
                        "content": {
                            "sectionListRenderer": {
                                "contents": [{
                                    "musicShelfRenderer": {
                                        "contents": [
                                            {
                                                "musicResponsiveListItemRenderer": {
                                                    "flexColumns": [
                                                        { "musicResponsiveListItemFlexColumnRenderer": { "text": { "runs": [{ "text": "Get Lucky" }] } } },
                                                        { "musicResponsiveListItemFlexColumnRenderer": { "text": { "runs": [{ "text": "Daft Punk • Random Access Memories • 6:10" }] } } }
                                                    ],
                                                    "overlay": {
                                                        "musicItemThumbnailOverlayRenderer": {
                                                            "content": {
                                                                "musicPlayButtonRenderer": {
                                                                    "playNavigationEndpoint": {
                                                                        "watchEndpoint": {
                                                                            "videoId": "4D7u5KF7SP8",
                                                                            "watchEndpointMusicSupportedConfigs": {
                                                                                "watchEndpointMusicConfig": { "musicVideoType": "MUSIC_VIDEO_TYPE_ATV" }
                                                                            }
                                                                        }
                                                                    }
                                                                }
                                                            }
                                                        }
                                                    },
                                                    "thumbnail": { "musicThumbnailRenderer": { "thumbnail": { "thumbnails": [{ "url": "https://img/60", "width": 60 }, { "url": "https://img/120", "width": 120 }] } } }
                                                }
                                            },
                                            {
                                                "musicResponsiveListItemRenderer": {
                                                    "flexColumns": [
                                                        { "musicResponsiveListItemFlexColumnRenderer": { "text": { "runs": [{ "text": "Random Access Memories" }] } } },
                                                        { "musicResponsiveListItemFlexColumnRenderer": { "text": { "runs": [{ "text": "Album • Daft Punk" }] } } }
                                                    ],
                                                    "navigationEndpoint": {
                                                        "browseEndpoint": {
                                                            "browseId": "MPREb_K8qWMWVqXGi",
                                                            "browseEndpointContextSupportedConfigs": {
                                                                "browseEndpointContextMusicConfig": { "pageType": "MUSIC_PAGE_TYPE_ALBUM" }
                                                            }
                                                        }
                                                    }
                                                }
                                            }
                                        ],
                                        "continuations": [{ "nextContinuationData": { "continuation": "tok123" } }]
                                    }
                                }]
                            }
                        }
                    }
                }]
            }
        }
    });
    let page = parse_search(&fixture);
    assert_eq!(page.continuation.as_deref(), Some("tok123"));
    assert_eq!(page.items.len(), 2);
    match &page.items[0] {
        SearchItem::Track(t) => {
            assert_eq!(t.source_id, "4D7u5KF7SP8");
            assert_eq!(t.artist.as_deref(), Some("Daft Punk"));
            assert_eq!(t.album.as_deref(), Some("Random Access Memories"));
            assert_eq!(t.duration_secs, Some(370));
            assert_eq!(t.music_video_type.as_deref(), Some("MUSIC_VIDEO_TYPE_ATV"));
            assert_eq!(t.artwork_url.as_deref(), Some("https://img/120"));
        }
        other => panic!("expected track, got {other:?}"),
    }
    assert!(
        matches!(&page.items[1], SearchItem::Album { browse_id, .. } if browse_id == "MPREb_K8qWMWVqXGi")
    );
    assert_eq!(SearchFilter::Album.params(), Some("EgWKAQIYAw%3D%3D"));
}

#[test]
fn playlist_browse_flags_truncated_at_100_without_continuation() {
    let items: Vec<_> = (0..100)
        .map(|i| {
            json!({
                "musicResponsiveListItemRenderer": {
                    "flexColumns": [
                        { "musicResponsiveListItemFlexColumnRenderer": { "text": { "runs": [{ "text": format!("Track {i}") }] } } },
                        { "musicResponsiveListItemFlexColumnRenderer": { "text": { "runs": [{ "text": "Artist" }] } } }
                    ],
                    "fixedColumns": [{ "musicResponsiveListItemFixedColumnRenderer": { "text": { "runs": [{ "text": "3:00" }] } } }],
                    "overlay": { "musicItemThumbnailOverlayRenderer": { "content": { "musicPlayButtonRenderer": { "playNavigationEndpoint": { "watchEndpoint": { "videoId": format!("vid{i:08}") } } } } } }
                }
            })
        })
        .collect();
    let fixture = json!({
        "microformat": { "microformatDataRenderer": { "title": "Big List" } },
        "musicPlaylistShelfRenderer": {
            "playlistId": "PLbig",
            "contents": items
        }
    });
    let page = parse_playlist_browse(&fixture, "VLPLbig");
    assert_eq!(page.tracks.len(), 100);
    assert!(page.truncated);
    assert_eq!(normalize_playlist_browse_id("PLabc"), "VLPLabc");
    assert_eq!(
        normalize_playlist_browse_id("https://music.youtube.com/playlist?list=PLxyz&si=1"),
        "VLPLxyz"
    );
}

#[test]
fn radio_next_and_tabs_and_lyrics_parse() {
    let next_fixture = json!({
        "contents": {
            "singleColumnMusicWatchNextResultsRenderer": {
                "tabbedRenderer": {
                    "watchNextTabbedResultsRenderer": {
                        "tabs": [
                            {
                                "tabRenderer": {
                                    "title": "Up next",
                                    "content": {
                                        "musicQueueRenderer": {
                                            "content": {
                                                "playlistPanelRenderer": {
                                                    "contents": [{
                                                        "playlistPanelVideoRenderer": {
                                                            "videoId": "abc12345678",
                                                            "title": { "runs": [{ "text": "Instant Crush" }] },
                                                            "longBylineText": { "runs": [{ "text": "Daft Punk • RAM" }] },
                                                            "lengthText": { "runs": [{ "text": "5:37" }] }
                                                        }
                                                    }],
                                                    "continuations": [{ "nextRadioContinuationData": { "continuation": "rtok" } }]
                                                }
                                            }
                                        }
                                    }
                                }
                            },
                            { "tabRenderer": { "title": "Lyrics", "endpoint": { "browseEndpoint": { "browseId": "MPLYt_123" } } } },
                            { "tabRenderer": { "title": "Related", "endpoint": { "browseEndpoint": { "browseId": "MPTRt_456" } } } }
                        ]
                    }
                }
            }
        }
    });
    let radio = parse_radio_next(&next_fixture);
    assert_eq!(radio.tracks.len(), 1);
    assert_eq!(radio.tracks[0].duration_secs, Some(337));
    assert_eq!(radio.continuation.as_deref(), Some("rtok"));
    let tabs = parse_watch_tabs(&next_fixture);
    assert_eq!(tabs.lyrics_browse_id.as_deref(), Some("MPLYt_123"));
    assert_eq!(tabs.related_browse_id.as_deref(), Some("MPTRt_456"));

    let plain = parse_lyrics(&json!({
        "musicDescriptionShelfRenderer": { "description": { "runs": [{ "text": "hello world" }] } }
    }));
    assert!(plain.synced_lrc.is_none());
    assert_eq!(plain.plain_text.as_deref(), Some("hello world"));

    let synced = parse_lyrics(&json!({
        "timedLyricsData": [
            { "lyricLine": "First line", "cueRange": { "startTimeMilliseconds": "65430" } }
        ]
    }));
    assert_eq!(synced.synced_lrc.as_deref(), Some("[01:05.43] First line"));
}

#[test]
fn detects_http_200_signin_message_renderer() {
    let fixture = json!({
        "contents": {
            "messageRenderer": {
                "text": { "runs": [{ "text": "Sign in to view your liked music" }] },
                "button": { "buttonRenderer": { "navigationEndpoint": { "signInEndpoint": {} } } }
            }
        }
    });
    assert!(is_signin_required(&fixture));
    assert!(!is_signin_required(&json!({ "contents": {} })));
}

#[test]
fn cookie_auth_redacts_debug_and_builds_sapisidhash() {
    let netscape = "# Netscape HTTP Cookie File\n.youtube.com\tTRUE\t/\tTRUE\t0\tSAPISID\tsupersecret\n.youtube.com\tTRUE\t/\tTRUE\t0\tSID\tsidval\n";
    let auth = CookieAuth::from_text(netscape, "test", None).expect("parse netscape");
    let dbg = format!("{auth:?}");
    assert!(!dbg.contains("supersecret"), "{dbg}");
    assert!(!dbg.contains("sidval"), "{dbg}");
    let h = build_sapisidhash("supersecret", "https://music.youtube.com", 1700000000);
    assert!(h.starts_with("SAPISIDHASH 1700000000_"));
    assert_eq!(h.len(), "SAPISIDHASH 1700000000_".len() + 40);
}

#[test]
fn url_ttl_cache_evicts_and_expires() {
    let mut cache = UrlTtlCache::new(2);
    cache.insert_at("a", "https://x/a?expire=2000".into(), Some(2000), 1000);
    cache.insert_at("b", "https://x/b?expire=2000".into(), Some(2000), 1000);
    cache.insert_at("c", "https://x/c?expire=2000".into(), Some(2000), 1000);
    assert_eq!(cache.len(), 2);
    assert!(cache.get_at("a", 1000).is_none());
    assert!(cache.get_at("b", 1000).is_some());
    // Within 300 s safety margin -> expired.
    assert!(cache.get_at("b", 1750).is_none());
    assert_eq!(
        parse_expire_param("https://rr.googlevideo.com/videoplayback?expire=1797790058&itag=251"),
        Some(1797790058)
    );
}

#[test]
fn player_stream_parser_skips_ciphered_and_prefers_webm() {
    let fixture = json!({
        "streamingData": {
            "adaptiveFormats": [
                { "mimeType": "audio/webm; codecs=opus", "bitrate": 160000, "signatureCipher": "s=abc" },
                { "mimeType": "audio/mp4; codecs=mp4a", "bitrate": 128000, "url": "https://x/m4a?expire=9999999999" },
                { "mimeType": "audio/webm; codecs=opus", "bitrate": 130000, "url": "https://x/webm?expire=9999999999" }
            ]
        }
    });
    let (url, exp) = parse_player_stream_url(&fixture).expect("url");
    assert!(url.contains("/webm"));
    assert_eq!(exp, Some(9999999999));
}

#[test]
fn sync_cache_and_lyrics_roundtrip_and_mutate_refuses_empty_token() {
    let _db = Db::open_in_memory().expect("db");
    // Use an isolated standalone schema connection to verify SQL helpers directly.
    let conn = rusqlite::Connection::open_in_memory().expect("conn");
    conn.execute_batch(
        "CREATE TABLE tracks (id TEXT PRIMARY KEY, source TEXT, source_id TEXT, source_url TEXT, title TEXT, artist TEXT, album TEXT, duration_secs INT, artwork_url TEXT, music_video_type TEXT, updated_at INT);
         CREATE TABLE yt_sync_cache (kind TEXT, scope_id TEXT, pos INT, track_id TEXT, payload_min TEXT, synced_at INT);
         CREATE TABLE lyrics_cache (track_id TEXT PRIMARY KEY, synced_lrc TEXT, plain_text TEXT, fetched_at INT);",
    )
    .expect("schema");
    let mut t = Track::yt("4D7u5KF7SP8");
    t.title = "Get Lucky".into();
    write_track_cache(&conn, "like", "FEmusic_liked_videos", &[t.clone()], 100).unwrap();
    let likes = read_likes(&conn, 10).unwrap();
    assert_eq!(likes.len(), 1);
    assert_eq!(likes[0].title, "Get Lucky");
    assert!(read_history(&conn, 10).unwrap().is_empty());

    cache_lyrics(
        &conn,
        &t.id,
        &LyricsResult {
            synced_lrc: None,
            plain_text: Some("We're up all night".into()),
        },
    )
    .unwrap();
    let l = read_cached_lyrics(&conn, &t.id).unwrap().unwrap();
    assert_eq!(l.plain_text.as_deref(), Some("We're up all night"));

    let client = InnerTubeClient::new(None);
    let err = mutate::like(&client, "4D7u5KF7SP8", "").unwrap_err();
    assert!(matches!(err, YtError::ConfirmationRequired(_)));
    assert_eq!(err.exit_code(), 4);
}
