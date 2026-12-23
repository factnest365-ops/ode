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
