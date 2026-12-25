//! Error-driven integration invariants: ensure core capabilities are actually
//! wired into production call sites (ignoring `#[cfg(test)]` modules and line comments).

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

fn collect_rs_files(dir: &Path, root: &Path, out: &mut BTreeMap<String, String>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path: PathBuf = entry.path();
        if path.is_dir() {
            collect_rs_files(&path, root, out);
        } else if path.extension().and_then(|s| s.to_str()) == Some("rs") {
            let rel = path
                .strip_prefix(root)
                .unwrap_or(&path)
                .to_string_lossy()
                .replace('\\', "/");
            if let Ok(content) = fs::read_to_string(&path) {
                out.insert(rel, content);
            }
        }
    }
}

/// Remove `#[cfg(test)]` items (modules/functions) and `//` line comments so
/// unit tests and prose comments never count as production callers.
fn strip_cfg_test_and_comments(src: &str) -> String {
    let mut out = String::with_capacity(src.len());
    let mut skipping_block = false;
    let mut brace_depth: i32 = 0;
    let mut saw_open_brace = false;
    let mut pending_cfg_test = false;

    for line in src.lines() {
        let trimmed = line.trim();

        if skipping_block {
            let code = strip_line_comment(line);
            for ch in code.chars() {
                if ch == '{' {
                    brace_depth += 1;
                    saw_open_brace = true;
                } else if ch == '}' {
                    brace_depth -= 1;
                }
            }
            if saw_open_brace && brace_depth <= 0 {
                skipping_block = false;
                brace_depth = 0;
                saw_open_brace = false;
            }
            continue;
        }

        if trimmed.starts_with("#[cfg(test)]") {
            pending_cfg_test = true;
            // Handle inline `#[cfg(test)] mod tests {` on the same line.
            let after_attr = trimmed.trim_start_matches("#[cfg(test)]").trim();
            if !after_attr.is_empty() {
                if after_attr.ends_with(';') && !after_attr.contains('{') {
                    pending_cfg_test = false;
                    continue;
                }
                pending_cfg_test = false;
                skipping_block = true;
                brace_depth = 0;
                saw_open_brace = false;
                for ch in strip_line_comment(after_attr).chars() {
                    if ch == '{' {
                        brace_depth += 1;
                        saw_open_brace = true;
                    } else if ch == '}' {
                        brace_depth -= 1;
                    }
                }
                if saw_open_brace && brace_depth <= 0 {
                    skipping_block = false;
                    brace_depth = 0;
                    saw_open_brace = false;
                }
            }
            continue;
        }

        if pending_cfg_test {
            if trimmed.is_empty() || trimmed.starts_with('#') || trimmed.starts_with("//") {
                continue;
            }
            pending_cfg_test = false;
            if trimmed.ends_with(';') && !trimmed.contains('{') {
                continue;
            }
            skipping_block = true;
            brace_depth = 0;
            saw_open_brace = false;
            for ch in strip_line_comment(line).chars() {
                if ch == '{' {
                    brace_depth += 1;
                    saw_open_brace = true;
                } else if ch == '}' {
                    brace_depth -= 1;
                }
            }
            if saw_open_brace && brace_depth <= 0 {
                skipping_block = false;
                brace_depth = 0;
                saw_open_brace = false;
            }
            continue;
        }

        let code = strip_line_comment(line);
        if !code.trim().is_empty() {
            out.push_str(code);
            out.push('\n');
        }
    }

    out
}

fn strip_line_comment(line: &str) -> &str {
    let mut in_str = false;
    let mut escaped = false;
    let bytes = line.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        if in_str {
            if escaped {
                escaped = false;
            } else if b == b'\\' {
                escaped = true;
            } else if b == b'"' {
                in_str = false;
            }
        } else if b == b'"' {
            in_str = true;
        } else if b == b'/' && i + 1 < bytes.len() && bytes[i + 1] == b'/' {
            return &line[..i];
        }
        i += 1;
    }
    line
}

fn has_ident_outside(files: &BTreeMap<String, String>, symbol: &str, excluded: &[&str]) -> bool {
    files.iter().any(|(path, prod_src)| {
        !excluded.contains(&path.as_str()) && contains_ident(prod_src, symbol)
    })
}

fn contains_ident(haystack: &str, ident: &str) -> bool {
    let is_word = |b: u8| b.is_ascii_alphanumeric() || b == b'_';
    let h = haystack.as_bytes();
    let n = ident.as_bytes();
    if n.is_empty() || h.len() < n.len() {
        return false;
    }
    let mut i = 0;
    while i + n.len() <= h.len() {
        if &h[i..i + n.len()] == n {
            let left_ok = i == 0 || !is_word(h[i - 1]);
            let right_ok = i + n.len() == h.len() || !is_word(h[i + n.len()]);
            if left_ok && right_ok {
                return true;
            }
        }
        i += 1;
    }
    false
}

fn load_prod_src() -> BTreeMap<String, String> {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let mut raw = BTreeMap::new();
    collect_rs_files(&root.join("src"), &root, &mut raw);
    raw.into_iter()
        .map(|(k, v)| (k, strip_cfg_test_and_comments(&v)))
        .collect()
}

#[test]
fn strip_cfg_test_removes_tests_but_keeps_prod() {
    let sample = r#"
pub fn real_fn() -> i32 {
    // fake_comment_call()
    42
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn t() {
        let _ = test_only_call();
    }
}
"#;
    let prod = strip_cfg_test_and_comments(sample);
    assert!(contains_ident(&prod, "real_fn"));
    assert!(!contains_ident(&prod, "fake_comment_call"));
    assert!(!contains_ident(&prod, "test_only_call"));
}

#[test]
fn core_capabilities_have_production_callers() {
    let files = load_prod_src();
    assert!(!files.is_empty(), "expected Rust sources under src/");

    let checks: &[(&str, &[&str], &str)] = &[
        (
            "browse_home",
            &["src/ytmusic/mod.rs", "src/ytmusic/home.rs"],
            "wire self.yt.browse_home() into the \"home\" RPC handler in src/daemon/server.rs",
        ),
        (
            "browse_explore",
            &["src/ytmusic/mod.rs", "src/ytmusic/explore.rs"],
            "wire self.yt.browse_explore() into the \"explore\" RPC handler in src/daemon/server.rs",
        ),
        (
            "ingest_shelf_bootstrap",
            &["src/taste/distill.rs"],
            "call taste::distill::ingest_shelf_bootstrap from src/daemon/server.rs \"home\" handler",
        ),
        (
            "rank_shelf_cards",
            &["src/taste/distill.rs"],
            "call taste::distill::rank_shelf_cards from src/daemon/server.rs \"home\" handler",
        ),
        (
            "all_artist_scores",
            &["src/taste/mod.rs"],
            "call taste::all_artist_scores from src/daemon/server.rs \"home\" handler",
        ),
        (
            "real_local_event_count",
            &["src/taste/distill.rs"],
            "call taste::distill::real_local_event_count from src/daemon/server.rs \"home\" handler",
        ),
        (
            "EnvelopeMeter",
            &["src/player/envelope.rs"],
            "wire EnvelopeMeter into src/player/engine.rs",
        ),
        (
            "collect_art_slots",
            &["src/ui/views/home.rs"],
            "call views::home::collect_art_slots from src/ui/mod.rs draw loop",
        ),
        (
            "collect_browse_art_slots",
            &["src/ui/views.rs"],
            "call views::collect_browse_art_slots from src/ui/mod.rs draw loop for ActiveTab::Search",
        ),
        (
            "render_wave_bars",
            &["src/player/envelope.rs"],
            "call render_wave_bars from src/ui/views/footer.rs",
        ),
        (
            "render_accent_gradient",
            &["src/ui/fx.rs"],
            "call fx::render_accent_gradient from src/ui/views/now_playing.rs and src/ui/views/mini.rs",
        ),
        (
            "render_mini_player",
            &["src/ui/views/mini.rs"],
            "call views::mini::render_mini_player from src/ui/views.rs when state.mini_mode is true",
        ),
    ];

    for (symbol, excluded, hint) in checks {
        assert!(
            has_ident_outside(&files, symbol, excluded),
            "ORPHANED CAPABILITY `{symbol}` has no production caller outside {excluded:?}. Fix: {hint}"
        );
    }

    // `extract_accent_rgb`: either called directly outside `src/ui/fx.rs`, OR
    // called in prod inside `src/ui/fx.rs` via `extract_accent_from_png`, which
    // itself is called outside `src/ui/fx.rs`.
    let direct_accent = has_ident_outside(&files, "extract_accent_rgb", &["src/ui/fx.rs"]);
    let fx_prod = files.get("src/ui/fx.rs").map(String::as_str).unwrap_or("");
    let wrapped_accent = contains_ident(fx_prod, "extract_accent_rgb")
        && contains_ident(fx_prod, "extract_accent_from_png")
        && has_ident_outside(&files, "extract_accent_from_png", &["src/ui/fx.rs"]);
    assert!(
        direct_accent || wrapped_accent,
        "ORPHANED CAPABILITY `extract_accent_rgb` has no production caller outside src/ui/fx.rs (nor via extract_accent_from_png). Fix: call fx::extract_accent_from_png from src/ui/mod.rs when the hero PNG is cached"
    );
}

#[test]
fn home_and_explore_rpc_wired_in_ui_and_daemon() {
    let files = load_prod_src();
    let ui_rpc = files.get("src/ui/rpc.rs").expect("missing src/ui/rpc.rs");
    let server = files
        .get("src/daemon/server.rs")
        .expect("missing src/daemon/server.rs");

    for action in ["\"home\"", "\"explore\""] {
        assert!(
            ui_rpc.contains(action),
            "ORPHANED RPC ACTION {action} missing in src/ui/rpc.rs. Fix: fetch and handle {action} ActionOutcome in src/ui/rpc.rs"
        );
        assert!(
            server.contains(action),
            "ORPHANED RPC ACTION {action} missing in src/daemon/server.rs. Fix: add {action} handler in src/daemon/server.rs"
        );
    }
}

#[test]
fn youtube_music_workers_use_canonical_source_and_shared_client() {
    let files = load_prod_src();
    let server = files
        .get("src/daemon/server.rs")
        .expect("missing src/daemon/server.rs");

    assert!(
        contains_ident(server, "select_for_you_seed")
            && contains_ident(server, "is_youtube_music"),
        "REGRESSION: For You seed selection must use the canonical YouTube Music source predicate"
    );
    assert!(
        !server.contains("source == \"yt\""),
        "REGRESSION: For You must not filter canonical tracks using the legacy `yt` source name"
    );
    assert!(
        server.contains("let yt = self.yt.clone();"),
        "REGRESSION: background For You fetch must clone the daemon's shared InnerTube client"
    );
    assert!(
        !server.contains("InnerTubeClient::new(None)")
            && !server.contains("InnerTubeClient::with_agent(None"),
        "REGRESSION: background YouTube Music workers must not create unauthenticated clients"
    );
    for (alias, canonical) in [
        ("\"queue_shuffle\" => \"queue.shuffle\"", "queue.shuffle"),
        ("\"queue_clear\" => \"queue.clear\"", "queue.clear"),
    ] {
        assert!(
            server.contains(alias),
            "REGRESSION: UI queue alias must normalize to {canonical}"
        );
    }
}

#[test]
fn audit_regression_gates_stay_wired() {
    let files = load_prod_src();
    let ui_rpc = files.get("src/ui/rpc.rs").expect("missing src/ui/rpc.rs");
    let ui_mod = files.get("src/ui/mod.rs").expect("missing src/ui/mod.rs");
    let state = files
        .get("src/ui/state.rs")
        .expect("missing src/ui/state.rs");
    let views = files
        .get("src/ui/views.rs")
        .expect("missing src/ui/views.rs");

    assert!(
        contains_ident(ui_rpc, "apply_browse_page") && contains_ident(state, "apply_browse_page"),
        "REGRESSION: browse.playlist/album/artist outcomes must dispatch to UiState::apply_browse_page"
    );
    assert!(
        contains_ident(ui_rpc, "apply_search_results") && state.contains("\"name\""),
        "REGRESSION: search parser must read `name` for SearchItem::Artist"
    );
    assert!(
        contains_ident(views, "fullscreen_hero_rect"),
        "REGRESSION: artwork_layout must use fullscreen_hero_rect when fullscreen_mode is active"
    );
    assert!(
        ui_rpc.contains("liked_current = true"),
        "REGRESSION: taste.like must update state.liked_current"
    );
    assert!(
        ui_rpc.contains("explore_shelves"),
        "REGRESSION: explore responses must write explore_shelves, never overwrite home_shelves"
    );
    assert!(
        contains_ident(ui_mod, "deck_height"),
        "REGRESSION: handle_mouse must use views::deck_height instead of hardcoded 3"
    );
    assert!(
        views.contains("pub fn deck_height"),
        "REGRESSION: views.rs must expose deck_height as single source of truth"
    );
    assert!(
        !views.contains("pub fn hamburger_hit") && !views.contains("pub fn sidebar_nav_hit"),
        "REGRESSION: legacy duplicate hit-test helpers must not return alongside HitMap"
    );
}

#[test]
fn search_cards_do_not_regress_to_text_kind_column() {
    let files = load_prod_src();
    let views = files
        .get("src/ui/views.rs")
        .expect("missing src/ui/views.rs");
    assert!(
        !views.contains("format!(\"{:<8}\", r.kind)"),
        "REGRESSION: src/ui/views.rs renders literal `format!(\"{{:<8}}\", r.kind)` in the Search artwork column. Fix: render 6x3 Kitty/Ghostty artwork via collect_browse_art_slots instead"
    );
}

#[test]
fn sonora_mode_targets_wired_in_ui_mod() {
    let files = load_prod_src();
    let ui_mod = files.get("src/ui/mod.rs").expect("missing src/ui/mod.rs");
    for target in ["ToggleFullscreen", "ToggleMini", "ToggleEq"] {
        assert!(
            contains_ident(ui_mod, target),
            "ORPHANED HIT TARGET `{target}` missing in src/ui/mod.rs. Fix: handle HitTarget::{target} in src/ui/mod.rs"
        );
    }
}

#[test]
fn ui_daemon_ipc_params_match() {
    let files = load_prod_src();
    let ui_mod = files.get("src/ui/mod.rs").expect("missing src/ui/mod.rs");
    assert!(
        !ui_mod.contains("\"pos_secs\""),
        "IPC MISMATCH: src/ui/mod.rs sends `\"pos_secs\"` instead of `\"sec\"` for SeekBar"
    );
    assert!(
        !ui_mod.contains("\"enqueue\": \"end\""),
        "IPC MISMATCH: src/ui/mod.rs sends `\"enqueue\": \"end\"` instead of `\"next\": false` for PlaylistPlayAll"
    );
    // Ensure no `"search"` call passes `"browse_id":` (must dispatch to browse.playlist/album/artist).
    for (idx, _) in ui_mod.match_indices("\"search\"") {
        let end = (idx + 240).min(ui_mod.len());
        let window = &ui_mod[idx..end];
        if let Some(semi) = window.find(';') {
            let call = &window[..semi];
            assert!(
                !call.contains("\"browse_id\":"),
                "IPC MISMATCH: src/ui/mod.rs passes `\"browse_id\":` inside a `\"search\"` call; use `browse.playlist`/`browse.album`/`browse.artist`"
            );
        }
    }
}
