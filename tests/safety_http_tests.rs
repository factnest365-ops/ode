use deck::daemon::http::{ct_eq, load_or_create_token, start_http_server, MAX_BODY_BYTES};
use deck::library::local::{is_supported_audio, scan_path};
use deck::media::{ArtworkCache, NowPlayingBridge};
use deck::safety::{SafetyError, SafetyGate, UndoAction};
use rusqlite::Connection;
use serde_json::json;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::Path;
use std::sync::mpsc::channel;
use std::sync::Arc;
use std::time::{Duration, SystemTime};

fn setup_conn() -> Connection {
    let conn = Connection::open_in_memory().unwrap();
    conn.execute_batch(
        "CREATE TABLE proposals (token TEXT PRIMARY KEY, action TEXT, target_json TEXT, reason TEXT, status TEXT, created_at INT, expires_at INT, result_json TEXT);
         CREATE TABLE audit_log (id INTEGER PRIMARY KEY, ts INT, actor TEXT, action TEXT, params_min TEXT, undo_payload TEXT, result TEXT);",
    )
    .unwrap();
    conn
}

#[test]
fn safety_gate_single_apply_reject_expiry_audit_undo() {
    let conn = setup_conn();
    let p = SafetyGate::create_proposal(
        &conn,
        "yt_like",
        r#"{"video_id":"4D7u5KF7SP8"}"#,
        "user asked",
        60,
    )
    .unwrap();
    assert_eq!(
        SafetyGate::list_proposals(&conn, Some("pending"), 10)
            .unwrap()
            .len(),
        1
    );
    let err_env = SafetyGate::confirmation_required_error("yt_like", &p.token);
    assert_eq!(err_env["error"]["code"], "confirmation_required");

    // First claim succeeds; second fails (no double execute).
    let claimed = SafetyGate::claim_for_apply(&conn, &p.token).unwrap();
    assert_eq!(claimed.token, p.token);
    assert!(matches!(
        SafetyGate::claim_for_apply(&conn, &p.token),
        Err(SafetyError::AlreadyHandled(_))
    ));
    SafetyGate::mark_applied(&conn, &p.token, r#"{"ok":true}"#).unwrap();

    // Reject flow blocks apply.
    let p2 = SafetyGate::create_proposal(&conn, "yt_unlike", "{}", "test", 60).unwrap();
    SafetyGate::reject_proposal(&conn, &p2.token).unwrap();
    assert!(matches!(
        SafetyGate::claim_for_apply(&conn, &p2.token),
        Err(SafetyError::AlreadyHandled(_))
    ));

    // Expired proposal rejected.
    let p3 = SafetyGate::create_proposal(&conn, "yt_like", "{}", "exp", 10).unwrap();
    assert!(matches!(
        SafetyGate::claim_for_apply_at(&conn, &p3.token, p3.expires_at + 5),
        Err(SafetyError::Expired(_))
    ));

    // Audit redacts secrets + undo lookup works.
    let id = SafetyGate::record_audit(
        &conn,
        "agent:test",
        "set_volume",
        "Cookie: SAPISID=secret999; vol=50",
        Some(&UndoAction::SetVolume { prev: 80 }),
        Some("ok"),
    )
    .unwrap();
    let entries = SafetyGate::list_audit(&conn, 10).unwrap();
    assert!(!entries[0].params_min.contains("secret999"));
    let (uid, ua) = SafetyGate::get_undo_target(&conn, None).unwrap().unwrap();
    assert_eq!(uid, id);
    assert_eq!(ua, UndoAction::SetVolume { prev: 80 });
    SafetyGate::mark_undone(&conn, id).unwrap();
    assert!(SafetyGate::get_undo_target(&conn, Some(id))
        .unwrap()
        .is_none());
}

fn http_send(addr: std::net::SocketAddr, req: &str) -> String {
    let mut s = TcpStream::connect(addr).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
    s.write_all(req.as_bytes()).unwrap();
    s.flush().unwrap();
    let mut buf = String::new();
    let _ = s.read_to_string(&mut buf);
    buf
}

#[test]
fn http_server_enforces_bearer_and_body_cap_and_routes() {
    assert!(ct_eq("abc123", "abc123"));
    assert!(!ct_eq("abc123", "abc124"));
    let dir = std::env::temp_dir().join(format!("deck-http-test-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let tok = load_or_create_token(&dir.join("api.token")).unwrap();
    assert!(!tok.is_empty());

    let mut srv = start_http_server(
        0,
        tok.clone(),
        Arc::new(|method, params| json!({"ok":true,"data":{"method":method,"params":params}})),
        Arc::new(|| channel().1),
    )
    .unwrap();
    let addr = srv.addr();
    assert!(addr.ip().is_loopback());

    let no_auth = http_send(addr, "GET /status HTTP/1.1\r\nHost: localhost\r\n\r\n");
    assert!(no_auth.starts_with("HTTP/1.1 401"), "{no_auth}");

    let bad_auth = http_send(
        addr,
        "GET /status HTTP/1.1\r\nHost: localhost\r\nAuthorization: Bearer wrong\r\n\r\n",
    );
    assert!(bad_auth.starts_with("HTTP/1.1 401"), "{bad_auth}");

    let ok_status = http_send(
        addr,
        &format!("GET /status HTTP/1.1\r\nHost: localhost\r\nAuthorization: Bearer {tok}\r\n\r\n"),
    );
    assert!(ok_status.starts_with("HTTP/1.1 200"), "{ok_status}");
    assert!(ok_status.contains(r#""method":"status""#), "{ok_status}");

    let body = r#"{"method":"pause","params":{}}"#;
    let ok_rpc = http_send(
        addr,
        &format!(
            "POST /rpc HTTP/1.1\r\nHost: localhost\r\nAuthorization: Bearer {tok}\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        ),
    );
    assert!(ok_rpc.starts_with("HTTP/1.1 200"), "{ok_rpc}");
    assert!(ok_rpc.contains(r#""method":"pause""#), "{ok_rpc}");

    let too_big = http_send(
        addr,
        &format!(
            "POST /rpc HTTP/1.1\r\nHost: localhost\r\nAuthorization: Bearer {tok}\r\nContent-Length: {}\r\n\r\n",
            MAX_BODY_BYTES + 10
        ),
    );
    assert!(too_big.starts_with("HTTP/1.1 413"), "{too_big}");

    srv.shutdown();
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn local_scanner_filters_extensions_and_skips_hidden() {
    let dir = std::env::temp_dir().join(format!("deck-local-test-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("song.flac"), b"dummy").unwrap();
    std::fs::write(dir.join(".hidden.mp3"), b"dummy").unwrap();
    std::fs::write(dir.join("notes.txt"), b"hello").unwrap();

    assert!(is_supported_audio(Path::new("a.opus")));
    assert!(!is_supported_audio(Path::new("a.txt")));
    let tracks = scan_path(&dir, 10);
    assert_eq!(tracks.len(), 1);
    assert_eq!(tracks[0].title, "song");
    assert!(tracks[0].id.starts_with("local:"));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn artwork_cache_lru_evicts_oldest_and_media_bridge_noop() {
    let dir = std::env::temp_dir().join(format!("deck-art-test-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let cache = ArtworkCache::new(&dir, 1500);
    let p1 = cache.put_bytes("https://img/1", &vec![1u8; 800]).unwrap();
    // Ensure distinct mtime.
    std::thread::sleep(Duration::from_millis(20));
    let p2 = cache.put_bytes("https://img/2", &vec![2u8; 800]).unwrap();
    assert!(
        !p1.exists(),
        "oldest file should be evicted (mtime {:?})",
        SystemTime::now()
    );
    assert!(p2.exists());

    std::env::set_var("DECK_NO_MEDIA_KEYS", "1");
    let mut bridge = NowPlayingBridge::new();
    assert!(!bridge.is_active());
    bridge.update_metadata("T", Some("A"), Some("Al"), Some(120), None);
    bridge.update_playback(true, Some(5.0));
    assert!(bridge.try_recv().is_none());
    let _ = std::fs::remove_dir_all(&dir);
}
