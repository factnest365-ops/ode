use ode::player::envelope::{render_wave_bars, ENVELOPE_BANDS};
use ode::types::{PlayState, QueueItem, Track};
use ode::ui::hit::{HitMap, HitTarget};
use ode::ui::state::{ActiveTab, PlaylistSummary, SearchFilterChip};
use ode::ui::views::center_stage_rect;
use ode::ui::views::home::collect_art_slots;
use ode::ui::views::now_playing::hero_cover_rect;
use ode::ui::{artwork_layout, render_with_hits, ColorMode, Theme, ThemeKind, UiState};
use ode::ytmusic::home::{CardKind, HomeShelf, ShelfCard, ShelfKind};
use ratatui::backend::TestBackend;
use ratatui::layout::Rect;
use ratatui::Terminal;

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

fn sample_shelves() -> Vec<HomeShelf> {
    vec![HomeShelf {
        title: "Listen again".into(),
        kind: ShelfKind::ListenAgain,
        items: vec![
            ShelfCard {
                id: "v1".into(),
                title: "Get Lucky".into(),
                subtitle: "Daft Punk".into(),
                artwork_url: Some("https://example.com/1.jpg".into()),
                kind: CardKind::Track,
                browse_id: None,
                video_id: Some("v1".into()),
            },
            ShelfCard {
                id: "v2".into(),
                title: "Instant Crush".into(),
                subtitle: "Daft Punk".into(),
                artwork_url: Some("https://example.com/2.jpg".into()),
                kind: CardKind::Track,
                browse_id: None,
                video_id: Some("v2".into()),
            },
        ],
    }]
}

fn sample_track() -> QueueItem {
    let mut t = Track::yt("4D7u5KF7SP8");
    t.title = "Get Lucky".into();
    t.artist = Some("Daft Punk".into());
    t.album = Some("RAM".into());
    t.duration_secs = Some(370);
    QueueItem {
        item_id: 1,
        pos: 0,
        track_id: t.id.clone(),
        track: t,
        origin: "radio".into(),
        origin_detail: None,
        added_at: 100,
    }
}

#[test]
fn fresh_ui_state_starts_empty_with_hidden_right_rail() {
    let s = UiState::default();
    assert!(!s.session_queue_active);

    let theme = Theme::build(ThemeKind::Bakelite, ColorMode::TrueColor);
    let mut term = Terminal::new(TestBackend::new(140, 40)).unwrap();
    term.draw(|f| {
        let mut hits = HitMap::new();
        render_with_hits(f, &s, &theme, &mut hits);
        assert!(hits.find(HitTarget::ToggleRightPanel).is_some());
        assert!(hits.find(HitTarget::QueueRow(0)).is_none());
    })
    .unwrap();

    let txt = buffer_text(&term);
    assert!(
        !txt.contains("q hide"),
        "right rail must be hidden on fresh launch"
    );
    assert!(artwork_layout(Rect::new(0, 0, 140, 40), &s).is_none());
}

#[test]
fn active_track_hero_cover_covers_at_least_60_percent_of_center_stage() {
    let mut s = UiState {
        state: PlayState::Playing,
        current: Some(sample_track()),
        queue: vec![sample_track()],
        tab: ActiveTab::NowPlaying,
        session_queue_active: true,
        queue_rail_open: true,
        show_artwork: true,
        ..Default::default()
    };
    let screen = Rect::new(0, 0, 140, 40);
    let center = center_stage_rect(screen, &s);
    let hero = hero_cover_rect(center);

    let center_area = u32::from(center.width) * u32::from(center.height);
    let hero_area = u32::from(hero.width) * u32::from(hero.height);
    assert!(center_area > 0);
    assert!(
        hero_area * 100 >= center_area * 60,
        "hero ({}x{}={hero_area}) must cover >= 60% of center ({}x{}={center_area})",
        hero.width,
        hero.height,
        center.width,
        center.height
    );
    assert_eq!(artwork_layout(screen, &s), Some(hero));

    s.sidebar_open = false;
    assert_eq!(
        artwork_layout(screen, &s),
        Some(hero_cover_rect(center_stage_rect(screen, &s)))
    );
}

#[test]
fn hit_map_covers_bento_cards_search_chips_playlists_and_footer() {
    let theme = Theme::build(ThemeKind::Bakelite, ColorMode::TrueColor);
    let mut s = UiState {
        tab: ActiveTab::NowPlaying,
        sidebar_open: true,
        home_shelves: sample_shelves(),
        sidebar_playlists: vec![PlaylistSummary {
            id: 9,
            name: "Night Drive".into(),
            item_count: 14,
        }],
        ..Default::default()
    };

    let mut term = Terminal::new(TestBackend::new(140, 40)).unwrap();
    let mut home_hits = HitMap::new();
    term.draw(|f| render_with_hits(f, &s, &theme, &mut home_hits))
        .unwrap();

    for target in [
        HitTarget::ShelfCard { shelf: 0, item: 0 },
        HitTarget::ShelfCard { shelf: 0, item: 1 },
        HitTarget::Playlist(9),
        HitTarget::Prev,
        HitTarget::Toggle,
        HitTarget::Next,
        HitTarget::SeekBar,
        HitTarget::Volume,
    ] {
        assert!(
            home_hits.find(target).is_some(),
            "missing home hit target: {target:?}"
        );
    }

    s.tab = ActiveTab::Search;
    let mut search_hits = HitMap::new();
    term.draw(|f| render_with_hits(f, &s, &theme, &mut search_hits))
        .unwrap();

    for (idx, _chip) in SearchFilterChip::ALL.iter().enumerate() {
        assert!(
            search_hits.find(HitTarget::SearchFilter(idx)).is_some(),
            "missing SearchFilter({idx}) hit target"
        );
    }
}

#[test]
fn home_bento_shelves_emit_left_side_art_slots_and_zero_sidebar_art() {
    let s = UiState {
        tab: ActiveTab::NowPlaying,
        sidebar_open: true,
        show_artwork: true,
        session_queue_active: false,
        home_shelves: sample_shelves(),
        ..Default::default()
    };
    let screen = Rect::new(0, 0, 140, 40);
    let center = center_stage_rect(screen, &s);
    let slots = collect_art_slots(center, &s);

    assert_eq!(slots.len(), 2);
    for slot in &slots {
        assert!(
            slot.rect.x >= center.x,
            "art slot must not live in left sidebar (slot.x={}, center.x={})",
            slot.rect.x,
            center.x
        );
        assert!(slot.rect.width > 0 && slot.rect.height > 0);
    }
    assert!(slots[1].rect.x > slots[0].rect.x);
    assert!(artwork_layout(screen, &s).is_none());
}

#[test]
fn footer_renders_live_wave_bars_playing_and_frozen_paused() {
    let theme = Theme::build(ThemeKind::Bakelite, ColorMode::TrueColor);
    let bands: [f32; ENVELOPE_BANDS] = [0.0, 0.2, 0.4, 0.6, 0.8, 1.0, 0.7, 0.5, 0.3, 0.2, 0.1, 0.0];
    let playing_wave = render_wave_bars(&bands, true);
    let paused_wave = render_wave_bars(&bands, false);

    let mut s = UiState {
        state: PlayState::Playing,
        current: Some(sample_track()),
        audio_bands: bands,
        audio_active: true,
        ..Default::default()
    };

    let mut term = Terminal::new(TestBackend::new(140, 40)).unwrap();
    term.draw(|f| {
        let mut hits = HitMap::new();
        render_with_hits(f, &s, &theme, &mut hits);
    })
    .unwrap();
    let playing_txt = buffer_text(&term);
    assert!(
        playing_txt.contains(&playing_wave),
        "expected active wave bars {playing_wave:?} in footer"
    );

    s.state = PlayState::Paused;
    s.audio_active = false;
    term.draw(|f| {
        let mut hits = HitMap::new();
        render_with_hits(f, &s, &theme, &mut hits);
    })
    .unwrap();
    let paused_txt = buffer_text(&term);
    assert!(
        paused_txt.contains(&paused_wave),
        "expected frozen wave bars {paused_wave:?} in footer"
    );
}

#[test]
fn daemon_shaped_progress_event_updates_waveform_bands() {
    let mut s = UiState::default();
    assert!(!s.audio_active);
    assert!(s.audio_bands.iter().all(|&b| b == 0.0));
    let payload = serde_json::json!({
        "position_secs": 12.4,
        "duration_secs": 180.0,
        "state": "playing",
        "current_item_id": 7,
        "audio_bands": [0.1, 0.2, 0.3, 0.4, 0.5, 0.6, 0.7, 0.8, 0.9, 1.0, 0.5, 0.2],
        "audio_active": true,
    });
    s.apply_event("progress", &payload);
    assert!(s.audio_active);
    assert!((s.audio_bands[5] - 0.6).abs() < 1e-5);
    assert!((s.audio_bands[9] - 1.0).abs() < 1e-5);
}

#[test]
fn fullscreen_mode_renders_hero_and_synced_lyrics_with_toggle() {
    use ode::ui::state::parse_lrc;

    let theme = Theme::build(ThemeKind::Bakelite, ColorMode::TrueColor);
    let s = UiState {
        state: PlayState::Playing,
        current: Some(sample_track()),
        position_secs: 65.0,
        duration_secs: Some(370.0),
        tab: ActiveTab::NowPlaying,
        session_queue_active: true,
        fullscreen_mode: true,
        synced_lyrics: parse_lrc(
            "[00:10.00] Line one\n[01:00.00] Active lyric line\n[02:00.00] Line three",
        ),
        ..Default::default()
    };

    let mut term = Terminal::new(TestBackend::new(140, 40)).unwrap();
    let mut hits = HitMap::new();
    term.draw(|f| render_with_hits(f, &s, &theme, &mut hits))
        .unwrap();

    let txt = buffer_text(&term);
    assert!(
        txt.contains("Get Lucky"),
        "expected track title in fullscreen"
    );
    assert!(
        txt.contains("Active lyric line"),
        "expected synced lyrics in fullscreen split view"
    );
    assert!(
        hits.find(HitTarget::ToggleFullscreen).is_some(),
        "expected ToggleFullscreen hit target"
    );
}

#[test]
fn mini_mode_renders_cover_wave_and_transport_controls() {
    use ode::ui::views::mini::mini_cover_rect;

    let theme = Theme::build(ThemeKind::Bakelite, ColorMode::TrueColor);
    let bands: [f32; ENVELOPE_BANDS] = [0.1, 0.3, 0.5, 0.7, 0.9, 1.0, 0.8, 0.6, 0.4, 0.2, 0.1, 0.0];
    let expected_wave = render_wave_bars(&bands, true);
    let s = UiState {
        state: PlayState::Playing,
        current: Some(sample_track()),
        position_secs: 42.0,
        duration_secs: Some(370.0),
        audio_bands: bands,
        audio_active: true,
        mini_mode: true,
        ..Default::default()
    };

    let area = Rect::new(0, 0, 60, 10);
    let cover = mini_cover_rect(area);
    assert!(cover.width >= 6 && cover.height >= 3);
    assert_eq!(artwork_layout(area, &s), Some(cover));

    let mut term = Terminal::new(TestBackend::new(60, 10)).unwrap();
    let mut hits = HitMap::new();
    term.draw(|f| render_with_hits(f, &s, &theme, &mut hits))
        .unwrap();

    let txt = buffer_text(&term);
    assert!(txt.contains("Get Lucky"), "expected title in mini player");
    assert!(
        txt.contains(&expected_wave),
        "expected wave bars {expected_wave:?} in mini player"
    );
    for target in [
        HitTarget::Prev,
        HitTarget::Toggle,
        HitTarget::Next,
        HitTarget::ToggleFullscreen,
        HitTarget::ToggleMini,
    ] {
        assert!(
            hits.find(target).is_some(),
            "missing mini-player hit target: {target:?}"
        );
    }
}

#[test]
fn eq_open_registers_clickable_preset_buttons() {
    use ode::types::EqPreset;

    let theme = Theme::build(ThemeKind::Bakelite, ColorMode::TrueColor);
    let s = UiState {
        state: PlayState::Playing,
        current: Some(sample_track()),
        tab: ActiveTab::NowPlaying,
        eq_open: true,
        ..Default::default()
    };

    let mut term = Terminal::new(TestBackend::new(140, 40)).unwrap();
    let mut hits = HitMap::new();
    term.draw(|f| render_with_hits(f, &s, &theme, &mut hits))
        .unwrap();

    assert!(
        hits.find(HitTarget::ToggleEq).is_some(),
        "missing ToggleEq button"
    );
    for (idx, _preset) in EqPreset::ALL.iter().enumerate() {
        assert!(
            hits.find(HitTarget::EqPreset(idx)).is_some(),
            "missing EqPreset({idx}) button"
        );
    }
}
