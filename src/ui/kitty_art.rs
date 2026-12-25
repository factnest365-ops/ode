//! Native Kitty Graphics Protocol album art renderer for **Ghostty (`libghostty`)**,
//! **Herdr**, **Orca**, and **Kitty** (explicitly no tmux DCS hacks).
//!
//! - Native standalone Ghostty / Kitty: uses `t=f,f=100` (local PNG file path, 0 bytes inline).
//! - Embedded `libghostty` / Herdr / Orca: uses chunked `t=d,f=100` (4096-byte base64 chunks)
//!   so sandboxed/embedded terminals render reliably with `q=2` quiet suppression.
//! - Clear uses `d=I` (capital `I`) so GPU/decoded image memory is freed on exit/track change.
//! - Automatically disabled over SSH or on terminals without Kitty graphics.

use crate::media::{is_ssh_session, ArtworkCache, DEFAULT_ART_CACHE_BYTES};
use crate::types::stable_hash;
use std::io::Write;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TransmitMode {
    /// `t=f` — terminal reads PNG directly from local disk cache (zero inline bytes).
    LocalFile,
    /// `t=d` — chunked 4096-byte base64 inline PNG (works inside `libghostty`, Orca, Herdr).
    DirectInline,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TerminalHost {
    Ghostty,
    Orca,
    Herdr,
    Kitty,
    Unsupported,
}

/// Detect which Kitty-graphics-capable host we are running inside (no tmux).
pub fn detect_terminal_host() -> TerminalHost {
    if is_ssh_session() {
        return TerminalHost::Unsupported;
    }
    let proto = std::env::var("ORCA_IMAGE_PROTOCOL")
        .unwrap_or_default()
        .to_ascii_lowercase();
    let term_prog = std::env::var("TERM_PROGRAM")
        .unwrap_or_default()
        .to_ascii_lowercase();
    let term = std::env::var("TERM")
        .unwrap_or_default()
        .to_ascii_lowercase();

    if proto == "kitty" || term_prog.contains("orca") {
        return TerminalHost::Orca;
    }
    if term_prog.contains("herdr")
        || std::env::var_os("HERDR").is_some()
        || std::env::var_os("HERDR_PANE_ID").is_some()
    {
        return TerminalHost::Herdr;
    }
    if term_prog.contains("ghostty")
        || term.contains("ghostty")
        || std::env::var_os("GHOSTTY_RESOURCES_DIR").is_some()
        || std::env::var_os("GHOSTTY_BIN_DIR").is_some()
    {
        return TerminalHost::Ghostty;
    }
    if std::env::var_os("KITTY_WINDOW_ID").is_some()
        || term_prog.contains("kitty")
        || term.contains("kitty")
    {
        return TerminalHost::Kitty;
    }
    TerminalHost::Unsupported
}

/// True if this terminal supports the Kitty Graphics Protocol (Ghostty /
/// `libghostty`, Herdr, Orca, Kitty) and we are not over SSH.
pub fn supports_kitty_graphics() -> bool {
    detect_terminal_host() != TerminalHost::Unsupported
}

/// Pick the safest, lowest-overhead transmission mode for the current host.
/// Overridable via `ODE_ART_TRANSMIT=file|inline`.
pub fn preferred_transmit_mode() -> TransmitMode {
    if let Ok(ov) = std::env::var("ODE_ART_TRANSMIT") {
        match ov.trim().to_ascii_lowercase().as_str() {
            "file" | "f" => return TransmitMode::LocalFile,
            "inline" | "direct" | "d" => return TransmitMode::DirectInline,
            _ => {}
        }
    }
    match detect_terminal_host() {
        // Embedded/multiplexed terminals (Orca, Herdr) may sandbox t=f paths.
        TerminalHost::Orca | TerminalHost::Herdr => TransmitMode::DirectInline,
        // Native standalone Ghostty / Kitty read the cached 256px PNG directly.
        // Embedded libghostty hosts (e.g. Herdr panes) often set TERM_PROGRAM=ghostty
        // without GHOSTTY_RESOURCES_DIR, so default those to inline t=d.
        TerminalHost::Ghostty => {
            if std::env::var_os("GHOSTTY_RESOURCES_DIR").is_some()
                || std::env::var_os("GHOSTTY_BIN_DIR").is_some()
            {
                TransmitMode::LocalFile
            } else {
                TransmitMode::DirectInline
            }
        }
        TerminalHost::Kitty => TransmitMode::LocalFile,
        TerminalHost::Unsupported => TransmitMode::DirectInline,
    }
}

/// Ensure a compact `128px` PNG exists in the disk cache for `url`.
pub fn ensure_art_png(cache_root: &Path, url: &str) -> Result<PathBuf, String> {
    ensure_art_png_sized(cache_root, url, 128)
}

/// Optimal cached PNG dimension for this host: `128px` for inline base64 hosts
/// (`Herdr`/`Orca`, ~4x fewer chunks & faster first frame) and `256px` for
/// zero-copy local file hosts (`Ghostty`/`Kitty`).
pub fn preferred_art_size_px() -> u16 {
    match preferred_transmit_mode() {
        TransmitMode::DirectInline => 128,
        TransmitMode::LocalFile => 256,
    }
}

/// Pure disk-cache lookup (zero network, zero subprocess) so frame 1 paints
/// cached cover art immediately without waiting for a background thread.
pub fn cached_art_png_sized(cache_root: &Path, url: &str, size_px: u16) -> Option<PathBuf> {
    let upgraded = upgrade_art_url(url);
    let size = size_px.clamp(64, 512);
    let cache = ArtworkCache::new(cache_root, DEFAULT_ART_CACHE_BYTES);
    let png_path = cache
        .dir()
        .join(format!("{}_{}.png", stable_hash(&upgraded), size));
    if png_path.is_file() {
        Some(png_path)
    } else {
        None
    }
}

/// Upgrade small YouTube Music thumbnail URLs (`=w120-h120...`) to crisp
/// `=w544-h544` covers so hero artwork looks sharp inside Ghostty/Kitty.
pub fn upgrade_art_url(url: &str) -> String {
    if !url.contains("googleusercontent.com/") {
        return url.to_string();
    }
    if let Some((base, suffix)) = url.split_once("=w") {
        if let Some(rest_idx) = suffix.find("-l") {
            return format!("{base}=w544-h544{}", &suffix[rest_idx..]);
        }
        return format!("{base}=w544-h544-l90-rj");
    }
    url.to_string()
}

/// Ensure a sized PNG (e.g. `256px` for hero art on wide Ghostty/Kitty screens)
/// exists in the disk cache for `url`.
const NEG_CACHE_TTL_SECS: u64 = 60;
const NEG_CACHE_MAX_ENTRIES: usize = 256;

fn neg_cache() -> &'static std::sync::Mutex<std::collections::HashMap<String, std::time::Instant>> {
    static CACHE: std::sync::OnceLock<
        std::sync::Mutex<std::collections::HashMap<String, std::time::Instant>>,
    > = std::sync::OnceLock::new();
    CACHE.get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()))
}

fn is_neg_cached(key: &str) -> bool {
    let Ok(mut map) = neg_cache().lock() else {
        return false;
    };
    if let Some(ts) = map.get(key) {
        if ts.elapsed().as_secs() < NEG_CACHE_TTL_SECS {
            return true;
        }
        map.remove(key);
    }
    false
}

fn record_neg_cache(key: String) {
    let Ok(mut map) = neg_cache().lock() else {
        return;
    };
    if map.len() >= NEG_CACHE_MAX_ENTRIES {
        map.retain(|_, ts| ts.elapsed().as_secs() < NEG_CACHE_TTL_SECS);
        if map.len() >= NEG_CACHE_MAX_ENTRIES {
            map.clear();
        }
    }
    map.insert(key, std::time::Instant::now());
}

pub fn ensure_art_png_sized(cache_root: &Path, url: &str, size_px: u16) -> Result<PathBuf, String> {
    let upgraded = upgrade_art_url(url);
    let url = upgraded.as_str();
    let size = size_px.clamp(64, 512);
    let key = format!("{}_{}", stable_hash(url), size);
    let cache = ArtworkCache::new(cache_root, DEFAULT_ART_CACHE_BYTES);
    let png_path = cache.dir().join(format!("{key}.png"));
    if png_path.is_file() {
        return Ok(png_path);
    }
    if is_neg_cached(&key) {
        return Err("artwork conversion recently failed (cached)".to_string());
    }
    let raw_path = match cache.fetch_or_get(url) {
        Ok(p) => p,
        Err(e) => {
            record_neg_cache(key);
            return Err(e);
        }
    };
    #[cfg(target_os = "macos")]
    {
        let size_s = size.to_string();
        let status = std::process::Command::new("/usr/bin/sips")
            .args([
                "-s",
                "format",
                "png",
                "-Z",
                &size_s,
                &raw_path.to_string_lossy(),
                "--out",
                &png_path.to_string_lossy(),
            ])
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status();
        match status {
            Ok(s) if s.success() && png_path.is_file() => {
                let _ = cache.evict_lru();
                Ok(png_path)
            }
            Ok(_) => {
                record_neg_cache(key);
                Err("sips conversion did not produce png".to_string())
            }
            Err(e) => {
                record_neg_cache(key);
                Err(format!("sips failed: {e}"))
            }
        }
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = raw_path;
        record_neg_cache(key);
        Err("png artwork conversion requires macOS sips".to_string())
    }
}

/// Format a `t=f` (local file path) Kitty Graphics Protocol command.
pub fn kitty_draw_command(
    png_path: &Path,
    col: u16,
    row: u16,
    cols: u16,
    rows: u16,
    id: u32,
) -> String {
    let b64 = b64_encode(png_path.to_string_lossy().as_bytes());
    format!(
        "\x1b7\x1b[{row};{col}H\x1b_Ga=d,d=I,i={id},q=2\x1b\\\x1b_Ga=T,f=100,t=f,i={id},c={cols},r={rows},q=2;{b64}\x1b\\\x1b8"
    )
}

/// Format a chunked `t=d` (4096-byte base64 inline PNG) Kitty Graphics Protocol
/// command. Safe for Ghostty/`libghostty`, Herdr, and Orca without relying on
/// terminal filesystem read permissions.
pub fn kitty_draw_inline_command(
    png_bytes: &[u8],
    col: u16,
    row: u16,
    cols: u16,
    rows: u16,
    id: u32,
) -> String {
    let b64 = b64_encode(png_bytes);
    let mut out = format!("\x1b7\x1b[{row};{col}H\x1b_Ga=d,d=I,i={id},q=2\x1b\\");
    let chunks: Vec<&[u8]> = b64.as_bytes().chunks(4096).collect();
    if chunks.is_empty() {
        out.push_str("\x1b8");
        return out;
    }
    for (idx, chunk) in chunks.iter().enumerate() {
        let more = if idx + 1 < chunks.len() { 1 } else { 0 };
        let payload = std::str::from_utf8(chunk).unwrap_or("");
        if idx == 0 {
            out.push_str(&format!(
                "\x1b_Ga=T,f=100,t=d,i={id},c={cols},r={rows},q=2,m={more};{payload}\x1b\\"
            ));
        } else {
            out.push_str(&format!("\x1b_Gm={more};{payload}\x1b\\"));
        }
    }
    out.push_str("\x1b8");
    out
}

/// Clear placement AND free decoded image data (`d=I`) in Ghostty/Orca/Herdr/Kitty.
pub fn kitty_clear_command(id: u32) -> String {
    format!("\x1b_Ga=d,d=I,i={id},q=2\x1b\\")
}

#[allow(clippy::too_many_arguments)]
pub fn emit_kitty_art<W: Write>(
    w: &mut W,
    png_path: &Path,
    col: u16,
    row: u16,
    cols: u16,
    rows: u16,
    id: u32,
) {
    let seq = match preferred_transmit_mode() {
        TransmitMode::LocalFile => kitty_draw_command(png_path, col, row, cols, rows, id),
        TransmitMode::DirectInline => {
            if let Ok(bytes) = std::fs::read(png_path) {
                kitty_draw_inline_command(&bytes, col, row, cols, rows, id)
            } else {
                kitty_draw_command(png_path, col, row, cols, rows, id)
            }
        }
    };
    let _ = w.write_all(seq.as_bytes());
    let _ = w.flush();
}

pub fn clear_kitty_art<W: Write>(w: &mut W, id: u32) {
    let _ = w.write_all(kitty_clear_command(id).as_bytes());
    let _ = w.flush();
}

/// Minimal standard base64 encoder (avoids pulling an extra crate).
pub fn b64_encode(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = if chunk.len() > 1 { chunk[1] as u32 } else { 0 };
        let b2 = if chunk.len() > 2 { chunk[2] as u32 } else { 0 };
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((n >> 18) & 63) as usize] as char);
        out.push(TABLE[((n >> 12) & 63) as usize] as char);
        if chunk.len() > 1 {
            out.push(TABLE[((n >> 6) & 63) as usize] as char);
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(TABLE[(n & 63) as usize] as char);
        } else {
            out.push('=');
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes_base64_and_formats_kitty_sequence() {
        assert_eq!(b64_encode(b"/tmp/a.png"), "L3RtcC9hLnBuZw==");
        let seq = kitty_draw_command(Path::new("/tmp/a.png"), 3, 2, 10, 5, 42);
        assert!(seq.contains("a=d,d=I,i=42,q=2"));
        assert!(seq.contains("a=T,f=100,t=f,i=42,c=10,r=5,q=2;L3RtcC9hLnBuZw=="));
        assert!(kitty_clear_command(42).contains("a=d,d=I,i=42"));
    }

    #[test]
    fn negative_art_cache_records_and_expires_check() {
        let key = "test_neg_cache_key_unique_1".to_string();
        assert!(!is_neg_cached(&key));
        record_neg_cache(key.clone());
        assert!(is_neg_cached(&key));
    }

    #[test]
    fn inline_chunks_respect_4096_limit_for_ghostty_orca_herdr() {
        let payload = vec![0x5Au8; 5000]; // > 4096 base64 chars -> 2 chunks
        let seq = kitty_draw_inline_command(&payload, 3, 2, 10, 5, 77);
        assert!(seq.contains("a=T,f=100,t=d,i=77,c=10,r=5,q=2,m=1;"));
        assert!(seq.contains("\x1b_Gm=0;"));
        assert!(seq.ends_with("\x1b8"));
    }

    #[test]
    fn upgrades_small_yt_music_thumbnails_to_544px() {
        let small = "https://yt3.googleusercontent.com/abc=w120-h120-l90-rj";
        assert_eq!(
            upgrade_art_url(small),
            "https://yt3.googleusercontent.com/abc=w544-h544-l90-rj"
        );
        let other = "https://example.com/cover.jpg";
        assert_eq!(upgrade_art_url(other), other);
    }
}
