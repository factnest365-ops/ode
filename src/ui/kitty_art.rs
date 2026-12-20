//! Native Kitty / Ghostty (`libghostty`) Graphics Protocol album art renderer.
//!
//! Uses `t=f,f=100` (direct PNG file transmission) from the 50 MB LRU disk
//! cache (`~/.cache/deck/art/`) so decoded image RAM inside `deck` is **0 MB**.
//! Automatically disabled over SSH or on terminals without Kitty graphics.

use crate::media::{is_ssh_session, ArtworkCache, DEFAULT_ART_CACHE_BYTES};
use crate::types::stable_hash;
use std::io::Write;
use std::path::{Path, PathBuf};

/// True if this terminal supports the Kitty Graphics Protocol (Kitty, Ghostty /
/// `libghostty`, Orca, WezTerm with kitty proto) and we are not over SSH.
pub fn supports_kitty_graphics() -> bool {
    if is_ssh_session() {
        return false;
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
    proto == "kitty"
        || term_prog.contains("ghostty")
        || term_prog.contains("kitty")
        || term.contains("kitty")
        || std::env::var_os("KITTY_WINDOW_ID").is_some()
}

/// Ensure a compact `256px` PNG exists in the disk cache for `url`.
pub fn ensure_art_png(cache_root: &Path, url: &str) -> Result<PathBuf, String> {
    let cache = ArtworkCache::new(cache_root, DEFAULT_ART_CACHE_BYTES);
    let png_path = cache.dir().join(format!("{}.png", stable_hash(url)));
    if png_path.is_file() {
        return Ok(png_path);
    }
    let raw_path = cache.fetch_or_get(url)?;
    #[cfg(target_os = "macos")]
    {
        let status = std::process::Command::new("/usr/bin/sips")
            .args([
                "-s",
                "format",
                "png",
                "-Z",
                "256",
                &raw_path.to_string_lossy(),
                "--out",
                &png_path.to_string_lossy(),
            ])
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .map_err(|e| format!("sips failed: {e}"))?;
        if status.success() && png_path.is_file() {
            let _ = cache.evict_lru();
            return Ok(png_path);
        }
    }
    Ok(raw_path)
}

/// Format a Kitty Graphics Protocol escape sequence to display `png_path` at
/// `(col, row)` (1-based) sized `cols × rows` terminal cells (`t=f,f=100`).
pub fn kitty_draw_command(
    png_path: &Path,
    col: u16,
    row: u16,
    cols: u16,
    rows: u16,
    id: u32,
) -> String {
    let b64 = b64_encode(png_path.to_string_lossy().as_bytes());
    // Save cursor, move, delete prior id, transmit file + place, restore cursor.
    format!(
        "\x1b7\x1b[{row};{col}H\x1b_Ga=d,d=i,i={id},q=2\x1b\\\x1b_Ga=T,f=100,t=f,i={id},c={cols},r={rows},q=2;{b64}\x1b\\\x1b8"
    )
}

pub fn kitty_clear_command(id: u32) -> String {
    format!("\x1b_Ga=d,d=i,i={id},q=2\x1b\\")
}

pub fn emit_kitty_art<W: Write>(
    w: &mut W,
    png_path: &Path,
    col: u16,
    row: u16,
    cols: u16,
    rows: u16,
    id: u32,
) {
    let seq = kitty_draw_command(png_path, col, row, cols, rows, id);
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
        assert!(seq.contains("a=T,f=100,t=f,i=42,c=10,r=5,q=2;L3RtcC9hLnBuZw=="));
        assert!(kitty_clear_command(42).contains("a=d,d=i,i=42"));
    }
}
