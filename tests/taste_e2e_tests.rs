use ode::library::Db;
use ode::safety::{SafetyGate, DEFAULT_PROPOSAL_TTL_SECS};
use ode::taste::{
    artist_entropy, rank_candidates, record_event, reset_taste, taste_status, Candidate,
    ForYouOptions, RankContext, SignalKind, TasteEvent,
};
use ode::types::Track;

fn make_track(id: &str, title: &str, artist: &str, album: &str) -> Track {
    let mut t = Track::yt(id);
    t.title = title.to_string();
    t.artist = Some(artist.to_string());
    t.album = Some(album.to_string());
    t.duration_secs = Some(190);
    t
}

#[test]
fn end_to_end_taste_personas_and_reset_gate() {
    let db = Db::open_in_memory().expect("in-memory db");
    let conn = db.conn();
    let now = 1_798_000_000i64;
    let day = 86_400i64;

    // 1. Cold start: status clean, empty affinities, pivot false.
    let st0 = taste_status(conn, now).expect("status");
    assert_eq!(st0.events_count, 0);
    assert!(!st0.pivot_needed);

    // 2. Persona A: loves "Kryd" (played 20 days ago -> rediscovery candidate)
    //    and dislikes "SpamArtist" -> should drop to the bottom.
    let t_old_fav = make_track("fav1", "Old Favorite", "Kryd", "Night Drive");
    let t_recent = make_track("rec1", "Just Heard", "Kryd", "Night Drive");
    let t_bad = make_track("bad1", "Skip Me", "SpamArtist", "Noise");
    let t_new_1 = make_track("new1", "Fresh Cut 1", "Pharozen", "Drift");
    let t_new_2 = make_track("new2", "Fresh Cut 2", "Daft Punk", "RAM");
    let t_new_3 = make_track("new3", "Fresh Cut 3", "Kavinsky", "OutRun");
    let t_new_4 = make_track("new4", "Fresh Cut 4", "Gesaffelstein", "Aleph");

    record_event(
        conn,
        &TasteEvent {
            track_id: t_old_fav.id.clone(),
            artist: t_old_fav.artist.clone(),
            album: t_old_fav.album.clone(),
            signal: SignalKind::Replay,
            completion_ratio: Some(1.0),
            dwell_secs: Some(190.0),
            mood_tag: Some("hoodtrap".into()),
            session_id: None,
            ts: now - 20 * day,
        },
    )
    .unwrap();

    record_event(
        conn,
        &TasteEvent {
            track_id: t_recent.id.clone(),
            artist: t_recent.artist.clone(),
            album: t_recent.album.clone(),
            signal: SignalKind::Complete,
            completion_ratio: Some(1.0),
            dwell_secs: Some(190.0),
            mood_tag: Some("hoodtrap".into()),
            session_id: None,
            ts: now - 1800, // 30 minutes ago -> cooldown
        },
    )
    .unwrap();

    record_event(
        conn,
        &TasteEvent {
            track_id: t_bad.id.clone(),
            artist: t_bad.artist.clone(),
            album: t_bad.album.clone(),
            signal: SignalKind::Dislike,
            completion_ratio: Some(0.0),
            dwell_secs: Some(4.0),
            mood_tag: None,
            session_id: None,
            ts: now - 300,
        },
    )
    .unwrap();

    let candidates: Vec<Candidate> = vec![
        t_old_fav.clone(),
        t_recent.clone(),
        t_bad.clone(),
        t_new_1,
        t_new_2,
        t_new_3,
        t_new_4,
    ]
    .into_iter()
    .map(|track| Candidate {
        track,
        mood_tag: Some("hoodtrap".into()),
        seed_origin: Some("yt_radio".into()),
    })
    .collect();

    let ctx = RankContext::from_db(conn, now).unwrap();
    let ranked = rank_candidates(
        &candidates,
        &ctx,
        &ForYouOptions {
            count: 7,
            explore: 0.25,
            mood: Some("hoodtrap".into()),
            seed_artist: None,
        },
    );
    assert_eq!(ranked.len(), 7);
    let entropy = artist_entropy(&ranked);
    assert!(entropy >= 0.80, "expected diverse queue, got {entropy:.3}");

    // Disliked artist track must rank behind the old rediscovery favorite.
    let pos_fav = ranked
        .iter()
        .position(|r| r.track.id == t_old_fav.id)
        .unwrap();
    let pos_bad = ranked.iter().position(|r| r.track.id == t_bad.id).unwrap();
    assert!(
        pos_fav < pos_bad,
        "expected favorite ({pos_fav}) ahead of disliked ({pos_bad})"
    );

    // Recent track must have a positive cooldown penalty magnitude (`score = base + rediscovery + ucb - cooldown`).
    let rec_entry = ranked.iter().find(|r| r.track.id == t_recent.id).unwrap();
    assert!(
        rec_entry.cooldown > 0.0,
        "expected positive cooldown penalty magnitude, got {}",
        rec_entry.cooldown
    );

    // 3. Three consecutive early skips trigger mood pivot.
    let mut sid = None;
    for i in 0..3 {
        let out = record_event(
            conn,
            &TasteEvent {
                track_id: format!("yt:skip{i}"),
                artist: Some("SkipArtist".into()),
                album: None,
                signal: SignalKind::EarlySkip,
                completion_ratio: Some(0.03),
                dwell_secs: Some(5.0),
                mood_tag: None,
                session_id: sid,
                ts: now + i,
            },
        )
        .unwrap();
        sid = Some(out.session_id);
        if i == 2 {
            assert!(out.pivot_needed, "3rd skip must trigger mood pivot");
        }
    }

    // 4. SafetyGate-protected reset: single-use token, replay rejected.
    let prop = SafetyGate::create_proposal(
        conn,
        "taste_reset",
        "{}",
        "test reset",
        DEFAULT_PROPOSAL_TTL_SECS,
    )
    .unwrap();
    let claimed = SafetyGate::claim_for_apply(conn, &prop.token).unwrap();
    assert_eq!(claimed.action, "taste_reset");
    reset_taste(conn).unwrap();
    SafetyGate::mark_applied(conn, &prop.token, "{\"reset\":true}").unwrap();
    assert!(SafetyGate::claim_for_apply(conn, &prop.token).is_err());

    let st_after = taste_status(conn, now).unwrap();
    assert_eq!(st_after.events_count, 0);
    assert_eq!(st_after.affinities_count, 0);
    assert!(!st_after.pivot_needed);
}
