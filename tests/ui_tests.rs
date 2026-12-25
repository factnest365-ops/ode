use ode::types::{PlayState, QueueItem, Track};
use ode::ui::state::{
    format_duration, fuzzy_matches, parse_lrc, ActiveTab, AuditLine, BrowseResult, LibraryEntry,
    ProposalSummary,
};
use ode::ui::{render, ColorMode, Theme, ThemeKind, UiState};
use ratatui::backend::TestBackend;
use ratatui::Terminal;
use serde_json::json;

fn sample_state() -> UiState {
    let mut t1 = Track::yt("4D7u5KF7SP8");
    t1.title = "Get Lucky".into();
    t1.artist = Some("Daft Punk".into());
    t1.album = Some("RAM".into());
    t1.duration_secs = Some(370);
    let q1 = QueueItem {
        item_id: 1,
        pos: 0,
        track_id: t1.id.clone(),
        track: t1,
        origin: "radio".into(),
        origin_detail: Some("seed:4D7u".into()),
        added_at: 100,
    };
    UiState {
        state: PlayState::Playing,
        current: Some(q1.clone()),
        queue: vec![q1],
        position_secs: 65.0,
        duration_secs: Some(370.0),
        volume: 75,
        active_mood: Some("late night focus".into()),
        rss_kb: Some(29400),
        synced_lyrics: parse_lrc(
            "[00:10.00] Line one\n[01:00.00] Active lyric\n[02:00.00] Line three",
        ),
        browse_results: vec![BrowseResult {
            kind: "song".into(),
            id: "xyz".into(),
            title: "Instant Crush".into(),
            subtitle: "Daft Punk".into(),
            artwork_url: None,
        }],
        library_items: vec![LibraryEntry {
            section: "like".into(),
            id: "id1".into(),
            title: "Digital Love".into(),
            subtitle: "Daft Punk".into(),
        }],
        audit_log: vec![AuditLine {
            id: 7,
            actor: "agent".into(),
            action: "radio".into(),
            result: "ok".into(),
        }],
        connected: true,
        ..Default::default()
    }
}

fn buffer_text(term: &Terminal<TestBackend>) -> String {
    let buf = term.backend().buffer();
    let mut out = String::new();
    for y in 0..buf.area.height {
        for x in 0..buf.area.width {
            out.push_str(buf[(x, y)].symbol());
        }
        out.push('\n');
    }
    out
}

#[test]
fn renders_all_sizes_tabs_themes_and_color_modes_without_panic() {
    for (w, h) in [(80, 24), (120, 40), (200, 60)] {
        for tab in ActiveTab::ALL {
            for kind in ThemeKind::ALL {
                for mode in [ColorMode::TrueColor, ColorMode::Ansi256, ColorMode::Ansi16] {
                    let mut s = sample_state();
                    s.tab = tab;
                    s.theme_kind = kind;
                    let theme = Theme::build(kind, mode);
                    let mut term = Terminal::new(TestBackend::new(w, h)).unwrap();
                    term.draw(|f| render(f, &s, &theme)).unwrap();
                    let text = buffer_text(&term);
                    assert!(text.contains("ON AIR"), "missing ON AIR at {w}x{h}");
                }
            }
        }
    }
}

#[test]
fn renders_approval_banner_modal_palette_and_help() {
    let theme = Theme::build(ThemeKind::Bakelite, ColorMode::TrueColor);
    let mut s = sample_state();
    s.pending_proposals.push(ProposalSummary {
        token: "tok123".into(),
        action: "yt_like".into(),
        target_json: r#"{"video_id":"4D7u5KF7SP8"}"#.into(),
        reason: "requested".into(),
    });
    let mut term = Terminal::new(TestBackend::new(120, 40)).unwrap();
    term.draw(|f| render(f, &s, &theme)).unwrap();
    assert!(buffer_text(&term).contains("APPROVAL REQUIRED"));

    s.inspect_proposal = true;
    term.draw(|f| render(f, &s, &theme)).unwrap();
    assert!(buffer_text(&term).contains("tok123"));

    s.inspect_proposal = false;
    s.palette_open = true;
    s.palette_query = "bass".into();
    term.draw(|f| render(f, &s, &theme)).unwrap();
    assert!(buffer_text(&term).contains("Bass"));

    s.palette_open = false;
    s.help_open = true;
    term.draw(|f| render(f, &s, &theme)).unwrap();
    assert!(buffer_text(&term).contains("Keybindings"));
}

#[test]
fn helpers_and_event_reducer_work() {
    assert_eq!(format_duration(65.9), "1:05");
    assert_eq!(format_duration(0.0), "0:00");
    assert!(fuzzy_matches("lgn", "late night focus") || fuzzy_matches("lnf", "late night focus"));
    assert!(!fuzzy_matches("zzz", "bass"));

    let mut s = sample_state();
    assert_eq!(s.active_lyric_index(), Some(1));
    s.apply_event("progress", &json!({ "position_secs": 125.0 }));
    assert_eq!(s.active_lyric_index(), Some(2));
    s.apply_event(
        "proposal_created",
        &json!({ "token": "t1", "action": "yt_like", "target_json": "{}", "reason": "x" }),
    );
    assert_eq!(s.pending_proposals.len(), 1);
    s.apply_event("proposal_applied", &json!({ "token": "t1" }));
    assert!(s.pending_proposals.is_empty());
    s.apply_event("human_override", &json!({}));
    assert!(s.status_message.as_deref().unwrap_or("").contains("Human"));
}

#[test]
fn for_you_loading_clears_on_rpc_failures() {
    use ode::ui::rpc::apply_action_outcome;
    use ode::ui::ActionOutcome;

    let mut state = UiState {
        for_you_loading: true,
        ..Default::default()
    };
    apply_action_outcome(
        &mut state,
        ActionOutcome {
            method: "for_you".into(),
            resp: Err("daemon unavailable".into()),
        },
    );
    assert!(!state.for_you_loading);

    state.for_you_loading = true;
    apply_action_outcome(
        &mut state,
        ActionOutcome {
            method: "for_you".into(),
            resp: Ok(json!({
                "ok": false,
                "error": {"code": "network_error", "message": "offline"}
            })),
        },
    );
    assert!(!state.for_you_loading);
}

#[test]
fn ui_action_params_match_daemon_contract() {
    use ode::ui::build_action_params;
    let (m, p) = build_action_params("seek:back").unwrap();
    assert_eq!(m, "seek");
    assert_eq!(p["delta"], -10.0);
    let (m, p) = build_action_params("seek:fwd").unwrap();
    assert_eq!(m, "seek");
    assert_eq!(p["delta"], 10.0);
    let (m, p) = build_action_params("vol:up").unwrap();
    assert_eq!(m, "volume");
    assert_eq!(p["delta"], 5);
    let (m, p) = build_action_params("vol:down").unwrap();
    assert_eq!(m, "volume");
    assert_eq!(p["delta"], -5);
    let (m, p) = build_action_params("sleep:30").unwrap();
    assert_eq!(m, "sleep");
    assert_eq!(p["minutes"], 30);
    let (m, p) = build_action_params("sleep:off").unwrap();
    assert_eq!(m, "sleep");
    assert!(p["minutes"].is_null());
    let (m, p) = build_action_params("normalize:on").unwrap();
    assert_eq!(m, "normalize");
    assert_eq!(p["value"], "on");
    let (m, p) = build_action_params("normalize:off").unwrap();
    assert_eq!(m, "normalize");
    assert_eq!(p["value"], "off");
    let (m, p) = build_action_params("for_you:enqueue").unwrap();
    assert_eq!(m, "for_you");
    assert_eq!(p["count"], 25);
    assert_eq!(p["enqueue"], true);
    let (m, p) = build_action_params("shuffle:toggle").unwrap();
    assert_eq!(m, "queue_shuffle");
    assert_eq!(p["mode"], "toggle");
    let (m, p) = build_action_params("clear:played").unwrap();
    assert_eq!(m, "queue_clear");
    assert_eq!(p["played"], true);
}

#[test]
fn apply_status_clears_stale_fields_and_queue_syncs_shuffle() {
    let mut s = sample_state();
    s.active_radio_seed = Some("seed1".into());
    s.apply_status(&json!({
        "state": "stopped",
        "current": null,
        "active_mood": null,
        "active_radio_seed": null,
    }));
    assert!(s.current.is_none());
    assert!(s.duration_secs.is_none());
    assert_eq!(s.position_secs, 0.0);
    assert!(s.active_mood.is_none());
    assert!(s.active_radio_seed.is_none());

    s.apply_event("queue_updated", &json!({ "shuffle": true, "items": [] }));
    assert!(s.shuffle);
    assert!(s.queue.is_empty());
}

#[test]
fn studio_queue_rail_toggle_and_artwork_layout() {
    use ode::ui::artwork_layout;
    use ratatui::layout::Rect;

    let theme = Theme::build(ThemeKind::Bakelite, ColorMode::TrueColor);
    let mut s = sample_state();
    s.tab = ActiveTab::NowPlaying;
    s.session_queue_active = true;
    s.queue_rail_open = true;

    let mut term = Terminal::new(TestBackend::new(120, 40)).unwrap();
    term.draw(|f| render(f, &s, &theme)).unwrap();
    let open_text = buffer_text(&term);
    assert!(open_text.contains("q hide"), "expected open queue rail");
    let art_open = artwork_layout(Rect::new(0, 0, 120, 40), &s).expect("hero art slot");
    assert!(art_open.width >= 30 && art_open.height >= 15);
    assert!(
        art_open.x >= 22,
        "hero artwork must live in center stage, not sidebar (x={})",
        art_open.x
    );

    // Collapsing the right panel hides `q hide` and widens the hero artwork.
    s.queue_rail_open = false;
    term.draw(|f| render(f, &s, &theme)).unwrap();
    let closed_text = buffer_text(&term);
    assert!(!closed_text.contains("q hide"), "expected collapsed panel");
    let art_closed = artwork_layout(Rect::new(0, 0, 120, 40), &s).expect("hero art");
    assert!(art_closed.width >= art_open.width);

    // Collapsing the left sidebar keeps hero artwork visible (zero sidebar art).
    s.sidebar_open = false;
    assert!(artwork_layout(Rect::new(0, 0, 120, 40), &s).is_some());
    s.sidebar_open = true;

    // Inactive session queue and overlays suppress hero artwork emission.
    s.session_queue_active = false;
    assert!(artwork_layout(Rect::new(0, 0, 120, 40), &s).is_none());
    s.session_queue_active = true;

    s.palette_open = true;
    assert!(artwork_layout(Rect::new(0, 0, 120, 40), &s).is_none());
    s.palette_open = false;
}

#[test]
fn for_you_view_renders_items_and_empty_state() {
    let theme = Theme::build(ThemeKind::Bakelite, ColorMode::TrueColor);
    let mut s = sample_state();
    s.tab = ActiveTab::Explore;
    s.for_you_context = Some("evening · local taste".into());

    let mut term = Terminal::new(TestBackend::new(120, 40)).unwrap();
    term.draw(|f| render(f, &s, &theme)).unwrap();
    assert!(buffer_text(&term).contains("Building your taste profile"));

    s.for_you_items.push(ode::ui::state::ForYouItem {
        track_id: "yt:abc".into(),
        source: "youtube_music".into(),
        input: "abc".into(),
        title: "Veridis Quo".into(),
        artist: "Daft Punk".into(),
        duration_secs: Some(345),
        reason: "rediscovery".into(),
        artwork_url: Some("https://example.com/fy.jpg".into()),
    });
    assert_eq!(
        s.active_artwork_url().as_deref(),
        Some("https://example.com/fy.jpg")
    );
    term.draw(|f| render(f, &s, &theme)).unwrap();
    let txt = buffer_text(&term);
    assert!(txt.contains("Veridis Quo"));
    assert!(txt.contains("[rediscovery]"));
}

#[test]
fn now_playing_removes_box_soup_and_keeps_clean_chrome() {
    let theme = Theme::build(ThemeKind::Bakelite, ColorMode::TrueColor);
    let mut s = sample_state();
    s.tab = ActiveTab::NowPlaying;
    s.session_queue_active = true;
    let mut term = Terminal::new(TestBackend::new(120, 40)).unwrap();
    term.draw(|f| render(f, &s, &theme)).unwrap();
    let txt = buffer_text(&term);
    // Studio layout uses zero box corners (┌ / ┐ / └ / ┘) on the main screen.
    assert!(!txt.contains('┌'), "unexpected box corner in main layout");
    assert!(!txt.contains('┘'), "unexpected box corner in main layout");
    assert!(txt.contains("Get Lucky"));
    assert!(txt.contains("ON AIR"));
    assert!(txt.contains("Up Next"));
    assert!(txt.contains("Lyrics"));
    assert!(txt.contains("≡"));
    assert!(txt.contains("Like"));
}

#[test]
fn progress_bar_rect_tracks_now_playing_and_hides_on_overlay() {
    use ode::ui::views::progress_bar_rect;
    use ratatui::layout::Rect;

    let mut s = sample_state();
    s.tab = ActiveTab::NowPlaying;
    let bar = progress_bar_rect(Rect::new(0, 0, 120, 40), &s).expect("bar rect");
    assert_eq!(bar.height, 1);
    assert!(bar.width >= 20);
    s.palette_open = true;
    assert!(progress_bar_rect(Rect::new(0, 0, 120, 40), &s).is_none());
}

#[test]
fn top_bar_tab_hit_test_and_extreme_sizes_never_panic() {
    use ode::ui::hit::{HitMap, HitTarget};
    use ode::ui::render_with_hits;

    let mut s = sample_state();
    s.tab = ActiveTab::NowPlaying;
    let theme = Theme::build(ThemeKind::Bakelite, ColorMode::TrueColor);
    let mut hits = HitMap::new();
    let mut term = Terminal::new(TestBackend::new(120, 40)).unwrap();
    term.draw(|f| render_with_hits(f, &s, &theme, &mut hits))
        .unwrap();
    assert!(hits
        .find(HitTarget::NavTab(ActiveTab::NowPlaying))
        .is_some());

    for (w, h) in [(30, 10), (40, 12), (60, 18), (80, 24), (240, 70)] {
        for tab in ActiveTab::ALL {
            let mut st = sample_state();
            st.tab = tab;
            let mut term = Terminal::new(TestBackend::new(w, h)).unwrap();
            term.draw(|f| render(f, &st, &theme)).unwrap();
        }
    }
}

#[test]
fn hit_map_covers_all_controls_and_lists() {
    use ode::ui::hit::{HitMap, HitTarget};
    use ode::ui::render_with_hits;

    let theme = Theme::build(ThemeKind::Bakelite, ColorMode::TrueColor);
    let mut s = sample_state();
    s.tab = ActiveTab::NowPlaying;
    s.sidebar_open = true;
    s.queue_rail_open = true;
    s.sidebar_playlists.push(ode::ui::state::PlaylistSummary {
        id: 7,
        name: "Late Night".into(),
        item_count: 12,
    });
    s.for_you_items.push(ode::ui::state::ForYouItem {
        track_id: "yt:fy1".into(),
        source: "youtube_music".into(),
        input: "fy1".into(),
        title: "Instant Crush".into(),
        artist: "Daft Punk".into(),
        duration_secs: Some(337),
        reason: "favorite".into(),
        artwork_url: None,
    });

    // Home (inactive session queue) covers sidebar, mood chips, Quick picks, and footer.
    let mut home_hits = HitMap::new();
    let mut term = Terminal::new(TestBackend::new(120, 40)).unwrap();
    term.draw(|f| render_with_hits(f, &s, &theme, &mut home_hits))
        .unwrap();

    for expected in [
        HitTarget::ToggleSidebar,
        HitTarget::FocusSearch,
        HitTarget::ToggleRightPanel,
        HitTarget::NavTab(ActiveTab::NowPlaying),
        HitTarget::NavTab(ActiveTab::Explore),
        HitTarget::NavTab(ActiveTab::Library),
        HitTarget::Playlist(7),
        HitTarget::NewPlaylist,
        HitTarget::MoodChip(0),
        HitTarget::ForYouRow(0),
        HitTarget::SeekBar,
        HitTarget::Prev,
        HitTarget::Toggle,
        HitTarget::Next,
        HitTarget::Like,
        HitTarget::Dislike,
        HitTarget::Shuffle,
        HitTarget::Repeat,
        HitTarget::Volume,
    ] {
        assert!(
            home_hits.find(expected).is_some(),
            "missing home hit target: {expected:?}"
        );
    }

    // Active session queue reveals the right rail tabs and queue rows.
    s.session_queue_active = true;
    let mut np_hits = HitMap::new();
    term.draw(|f| render_with_hits(f, &s, &theme, &mut np_hits))
        .unwrap();
    for expected in [
        HitTarget::RightTab(ode::ui::state::RightTab::UpNext),
        HitTarget::RightTab(ode::ui::state::RightTab::Lyrics),
        HitTarget::QueueRow(0),
    ] {
        assert!(
            np_hits.find(expected).is_some(),
            "missing now-playing hit target: {expected:?}"
        );
    }
}

#[test]
fn sidebar_has_new_playlist_hit_target() {
    use ode::ui::hit::{HitMap, HitTarget};
    use ode::ui::render_with_hits;

    let theme = Theme::build(ThemeKind::Bakelite, ColorMode::TrueColor);
    let mut s = sample_state();
    s.tab = ActiveTab::NowPlaying;
    s.sidebar_open = true;
    s.queue_rail_open = true;
    let mut hits = HitMap::new();
    let mut term = Terminal::new(TestBackend::new(120, 40)).unwrap();
    term.draw(|f| render_with_hits(f, &s, &theme, &mut hits))
        .unwrap();
    assert!(
        hits.find(HitTarget::NewPlaylist).is_some(),
        "missing NewPlaylist hit target"
    );
}

#[test]
fn playlist_detail_renders_tracks_and_play_all() {
    use ode::ui::hit::{HitMap, HitTarget};
    use ode::ui::render_with_hits;
    use ode::ui::state::{ActivePlaylist, PlaylistTrack};

    let theme = Theme::build(ThemeKind::Bakelite, ColorMode::TrueColor);
    let mut s = sample_state();
    s.tab = ActiveTab::Playlist;
    s.active_playlist = Some(ActivePlaylist {
        id: 42,
        name: "Focus Mix".into(),
        tracks: vec![
            PlaylistTrack {
                id: "yt:abc".into(),
                title: "First Track".into(),
                artist: "Artist A".into(),
                duration_secs: Some(200),
                input: "abc".into(),
            },
            PlaylistTrack {
                id: "yt:def".into(),
                title: "Second Track".into(),
                artist: "Artist B".into(),
                duration_secs: Some(245),
                input: "def".into(),
            },
        ],
    });
    let mut hits = HitMap::new();
    let mut term = Terminal::new(TestBackend::new(120, 40)).unwrap();
    term.draw(|f| render_with_hits(f, &s, &theme, &mut hits))
        .unwrap();
    let txt = buffer_text(&term);
    assert!(txt.contains("Focus Mix"), "playlist title missing");
    assert!(txt.contains("Play all"), "Play all missing");
    assert!(txt.contains("First Track"), "track row missing");
    assert!(txt.contains("Second Track"), "track row missing");
    assert!(txt.contains("Artist A"), "artist missing");
    assert!(
        hits.find(HitTarget::PlaylistPlayAll).is_some(),
        "missing Play all hit target"
    );
    assert!(
        hits.find(HitTarget::PlaylistTrackRow(0)).is_some(),
        "missing playlist track row hit target"
    );
}

#[test]
fn playlist_and_modal_states_never_panic_across_sizes() {
    use ode::ui::state::{ActivePlaylist, PlaylistTrack};

    let theme = Theme::build(ThemeKind::Bakelite, ColorMode::TrueColor);
    for (w, h) in [(30, 10), (40, 12), (60, 18), (80, 24), (120, 40), (240, 70)] {
        let mut st = sample_state();
        st.tab = ActiveTab::Playlist;
        st.active_playlist = Some(ActivePlaylist {
            id: 1,
            name: "Road Trip".into(),
            tracks: vec![PlaylistTrack {
                id: "yt:x".into(),
                title: "Song".into(),
                artist: "Band".into(),
                duration_secs: Some(120),
                input: "x".into(),
            }],
        });
        let mut term = Terminal::new(TestBackend::new(w, h)).unwrap();
        term.draw(|f| render(f, &st, &theme)).unwrap();

        let mut st2 = sample_state();
        st2.creating_playlist = true;
        st2.new_playlist_name = "My Mix".into();
        let mut term2 = Terminal::new(TestBackend::new(w, h)).unwrap();
        term2.draw(|f| render(f, &st2, &theme)).unwrap();
    }
}

#[test]
fn home_view_has_no_box_soup_corners() {
    let theme = Theme::build(ThemeKind::Bakelite, ColorMode::TrueColor);
    let mut st = sample_state();
    st.tab = ActiveTab::NowPlaying;
    st.sidebar_playlists = vec![ode::ui::state::PlaylistSummary {
        id: 1,
        name: "Chill".into(),
        item_count: 3,
    }];
    let mut term = Terminal::new(TestBackend::new(120, 35)).unwrap();
    term.draw(|f| render(f, &st, &theme)).unwrap();
    let txt = buffer_text(&term);
    for banned in [
        '┌', '┐', '└', '┘', '├', '┤', '┬', '┴', '┼', '╭', '╮', '╯', '╰',
    ] {
        assert!(
            !txt.contains(banned),
            "home should not contain box-drawing char {banned:?}"
        );
    }
}

#[test]
fn regression_fixes_browse_artist_fullscreen_eq_like_explore_and_overlay() {
    use ode::types::EqPreset;
    use ode::ui::rpc::{apply_action_outcome, ActionOutcome};
    use ode::ui::views::{artwork_layout, center_stage_rect, deck_height, now_playing};
    use ratatui::layout::Rect;
    use serde_json::json;

    // 1. Search preserves Artist results that serialize `name` instead of `title`.
    let mut st = sample_state();
    st.apply_search_results(&json!({
        "items": [
            {"kind": "artist", "browse_id": "UC123", "name": "Daft Punk", "subtitle": "Artist"}
        ]
    }));
    assert_eq!(st.browse_results.len(), 1);
    assert_eq!(st.browse_results[0].title, "Daft Punk");

    // 2. browse.playlist / browse.album / browse.artist open ActivePlaylist view.
    apply_action_outcome(
        &mut st,
        ActionOutcome {
            method: "browse.artist".to_string(),
            resp: Ok(json!({
                "ok": true,
                "data": {
                    "browse_id": "UC123",
                    "name": "Daft Punk",
                    "top_tracks": [{"id": "yt:abc", "source_id": "abc", "title": "Voyager", "artist": "Daft Punk"}]
                }
            })),
        },
    );
    assert_eq!(st.tab, ActiveTab::Playlist);
    assert_eq!(st.active_playlist.as_ref().unwrap().name, "Daft Punk");
    assert_eq!(st.active_playlist.as_ref().unwrap().tracks.len(), 1);

    // 3. Fullscreen artwork_layout uses left-split fullscreen_hero_rect (never overlaps lyrics).
    st.tab = ActiveTab::NowPlaying;
    st.session_queue_active = true;
    st.fullscreen_mode = true;
    let area = Rect::new(0, 0, 140, 44);
    let center = center_stage_rect(area, &st);
    assert_eq!(
        artwork_layout(area, &st),
        Some(now_playing::fullscreen_hero_rect(center))
    );

    // 4. apply_status syncs eq_index with eq.
    st.apply_status(&json!({"eq": "bass"}));
    assert_eq!(st.eq, EqPreset::Bass);
    assert_eq!(
        st.eq_index,
        EqPreset::ALL
            .iter()
            .position(|p| *p == EqPreset::Bass)
            .unwrap()
    );

    // 5. taste.like sets liked_current, taste.dislike clears it, track change resets it.
    apply_action_outcome(
        &mut st,
        ActionOutcome {
            method: "taste.like".to_string(),
            resp: Ok(json!({"ok": true, "data": {"title": "Voyager"}})),
        },
    );
    assert!(st.liked_current);
    apply_action_outcome(
        &mut st,
        ActionOutcome {
            method: "taste.dislike".to_string(),
            resp: Ok(json!({"ok": true, "data": {"title": "Voyager", "pivot_needed": false}})),
        },
    );
    assert!(!st.liked_current);

    // 6. explore does NOT overwrite home_shelves.
    apply_action_outcome(
        &mut st,
        ActionOutcome {
            method: "home".to_string(),
            resp: Ok(json!({
                "ok": true,
                "data": {"shelves": [{"kind": "listen_again", "title": "Listen again", "items": []}]}
            })),
        },
    );
    apply_action_outcome(
        &mut st,
        ActionOutcome {
            method: "explore".to_string(),
            resp: Ok(json!({
                "ok": true,
                "data": {"shelves": [{"kind": "other", "title": "Explore shelf", "items": []}]}
            })),
        },
    );
    assert_eq!(st.home_shelves.len(), 1);
    assert_eq!(st.home_shelves[0].title, "Listen again");
    assert_eq!(st.explore_shelves.len(), 1);
    assert_eq!(st.explore_shelves[0].title, "Explore shelf");

    // 7. creating_playlist counts as an overlay and deck_height grows when eq_open is true.
    st.creating_playlist = true;
    assert!(st.has_overlay());
    assert_eq!(deck_height(&st), 3);
    st.eq_open = true;
    assert_eq!(deck_height(&st), 4);
}
