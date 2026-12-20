use deck::spotify::{
    extract_embed_playlist, import_playlist, parse_playlist_id, pick_best_match, score_candidate,
    MatchOutcome, SpotifyError, SpotifyTrack,
};
use deck::types::Track;
use serde_json::json;

fn yt_candidate(id: &str, title: &str, artist: &str, dur: i64, mv_type: &str) -> Track {
    let mut t = Track::yt(id);
    t.title = title.into();
    t.artist = Some(artist.into());
    t.duration_secs = Some(dur);
    t.music_video_type = Some(mv_type.into());
    t
}

#[test]
fn parses_valid_and_rejects_invalid_playlist_inputs() {
    let id = "37i9dQZF1DXcBWIGoYBM5M";
    assert_eq!(
        parse_playlist_id(&format!("https://open.spotify.com/playlist/{id}")).unwrap(),
        id
    );
    assert_eq!(
        parse_playlist_id(&format!(
            "https://open.spotify.com/intl-de/playlist/{id}?si=abc&utm_source=x"
        ))
        .unwrap(),
        id
    );
    assert_eq!(
        parse_playlist_id(&format!("https://open.spotify.com/embed/playlist/{id}")).unwrap(),
        id
    );
    assert_eq!(
        parse_playlist_id(&format!("spotify:playlist:{id}")).unwrap(),
        id
    );
    assert!(matches!(
        parse_playlist_id("https://open.spotify.com/album/37i9dQZF1DXcBWIGoYBM5M"),
        Err(SpotifyError::InvalidUrl(_))
    ));
    assert!(matches!(
        parse_playlist_id("spotify:track:37i9dQZF1DXcBWIGoYBM5M"),
        Err(SpotifyError::InvalidUrl(_))
    ));
}

#[test]
fn extracts_embed_html_and_flags_100_track_truncation() {
    let tracks: Vec<_> = (0..100)
        .map(|i| {
            json!({
                "title": format!("Song {i}"),
                "subtitle": "Artist A,\u{00a0}Artist B",
                "duration": 180_000,
                "uri": format!("spotify:track:0000000000000000000{:03}", i)
            })
        })
        .collect();
    let payload = json!({
        "props": {
            "pageProps": {
                "state": {
                    "data": {
                        "entity": {
                            "name": "Big Hits",
                            "uri": "spotify:playlist:37i9dQZF1DXcBWIGoYBM5M",
                            "trackList": tracks
                        }
                    }
                }
            }
        }
    });
    let html = format!(
        r#"<html><head><script id="__NEXT_DATA__" type="application/json">{payload}</script></head></html>"#
    );
    let pl = extract_embed_playlist(&html).unwrap();
    assert_eq!(pl.title, "Big Hits");
    assert_eq!(pl.tracks.len(), 100);
    assert!(pl.truncated);
    assert_eq!(pl.tracks[0].artists, vec!["Artist A", "Artist B"]);

    // Missing state -> NotFound
    let dead =
        r#"<script id="__NEXT_DATA__" type="application/json">{"props":{"pageProps":{}}}</script>"#;
    assert!(matches!(
        extract_embed_playlist(dead),
        Err(SpotifyError::NotFound(_))
    ));
    assert!(matches!(
        extract_embed_playlist("<html></html>"),
        Err(SpotifyError::Parse(_))
    ));
}

#[test]
fn matcher_prefers_atv_penalizes_covers_and_respects_duration() {
    let sp = SpotifyTrack {
        track_id: "sp1".into(),
        title: "Get Lucky (feat. Pharrell Williams)".into(),
        artists: vec!["Daft Punk".into(), "Pharrell Williams".into()],
        album: None,
        duration_ms: 369_600,
    };
    let cover = yt_candidate(
        "cov1",
        "Get Lucky (Acoustic Cover)",
        "Random Cover Band",
        370,
        "MUSIC_VIDEO_TYPE_UGC",
    );
    let omv = yt_candidate(
        "omv1",
        "Get Lucky",
        "Daft Punk",
        370,
        "MUSIC_VIDEO_TYPE_OMV",
    );
    let atv = yt_candidate(
        "atv1",
        "Get Lucky (feat. Pharrell Williams)",
        "Daft Punk",
        370,
        "MUSIC_VIDEO_TYPE_ATV",
    );
    let sc_cover = score_candidate(&sp, &cover);
    assert!(sc_cover.penalty_triggered);
    let sc_omv = score_candidate(&sp, &omv);
    let sc_atv = score_candidate(&sp, &atv);
    assert!(sc_atv.score > sc_omv.score);
    assert!(sc_omv.score > sc_cover.score);

    match pick_best_match(&sp, &[cover, omv, atv.clone()]) {
        MatchOutcome::Matched(m) => assert_eq!(m.track.source_id, "atv1"),
        other => panic!("expected Matched ATV, got {other:?}"),
    }

    // Explicit remix requested in Spotify title is NOT penalized.
    let sp_remix = SpotifyTrack {
        track_id: "sp2".into(),
        title: "Song X - Remix".into(),
        artists: vec!["Artist".into()],
        album: None,
        duration_ms: 200_000,
    };
    let yt_remix = yt_candidate(
        "rmx1",
        "Song X (Remix)",
        "Artist",
        200,
        "MUSIC_VIDEO_TYPE_ATV",
    );
    assert!(!score_candidate(&sp_remix, &yt_remix).penalty_triggered);

    // Big duration delta demotes to LowConfidence.
    let wrong_dur = yt_candidate("d1", "Get Lucky", "Daft Punk", 420, "MUSIC_VIDEO_TYPE_ATV");
    assert!(matches!(
        pick_best_match(&sp, &[wrong_dur]),
        MatchOutcome::LowConfidence(_)
    ));

    // Full import report buckets.
    let pl = deck::spotify::SpotifyPlaylist {
        playlist_id: "37i9dQZF1DXcBWIGoYBM5M".into(),
        title: "Mix".into(),
        source_url: "https://open.spotify.com/playlist/37i9dQZF1DXcBWIGoYBM5M".into(),
        tracks: vec![
            sp,
            SpotifyTrack {
                track_id: "sp3".into(),
                title: "Totally Missing Track".into(),
                artists: vec!["Nobody".into()],
                album: None,
                duration_ms: 180_000,
            },
        ],
        truncated: false,
    };
    let report = import_playlist(&pl, |q| {
        if q.contains("Get Lucky") {
            vec![atv.clone()]
        } else {
            vec![]
        }
    });
    assert_eq!(report.matched.len(), 1);
    assert_eq!(report.unmatched.len(), 1);
}
