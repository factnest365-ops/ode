//! Local audio file/folder metadata scanner via `lofty` with filename fallback.

use crate::types::{now_unix, stable_hash, Track};
use lofty::file::{AudioFile, TaggedFileExt};
use lofty::probe::Probe;
use lofty::tag::Accessor;
use std::path::{Path, PathBuf};

pub const DEFAULT_MAX_FILES: usize = 5000;
const SUPPORTED_EXTS: &[&str] = &[
    "mp3", "flac", "m4a", "mp4", "ogg", "opus", "wav", "aiff", "aac",
];

pub fn is_supported_audio(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .map(|ext| SUPPORTED_EXTS.contains(&ext.to_ascii_lowercase().as_str()))
        .unwrap_or(false)
}

pub fn scan_path(path: &Path, max_files: usize) -> Vec<Track> {
    let cap = if max_files == 0 {
        DEFAULT_MAX_FILES
    } else {
        max_files
    };
    let mut files = Vec::new();
    collect_files(path, cap, &mut files);
    files.sort();
    files.into_iter().map(|p| read_track_metadata(&p)).collect()
}

const MAX_SCAN_DEPTH: usize = 32;

fn collect_files(path: &Path, max_files: usize, out: &mut Vec<PathBuf>) {
    collect_files_depth(path, max_files, 0, out);
}

fn collect_files_depth(path: &Path, max_files: usize, depth: usize, out: &mut Vec<PathBuf>) {
    if out.len() >= max_files || depth > MAX_SCAN_DEPTH {
        return;
    }
    let Ok(meta) = std::fs::symlink_metadata(path) else {
        return;
    };
    if meta.file_type().is_symlink() {
        return;
    }
    if meta.is_file() {
        if is_supported_audio(path) {
            out.push(path.to_path_buf());
        }
        return;
    }
    if !meta.is_dir() {
        return;
    }
    let Ok(entries) = std::fs::read_dir(path) else {
        return;
    };
    for entry in entries.flatten() {
        if out.len() >= max_files {
            break;
        }
        let p = entry.path();
        let hidden = p
            .file_name()
            .and_then(|n| n.to_str())
            .map(|s| s.starts_with('.'))
            .unwrap_or(false);
        if hidden {
            continue;
        }
        let Ok(entry_meta) = std::fs::symlink_metadata(&p) else {
            continue;
        };
        if entry_meta.file_type().is_symlink() {
            continue;
        }
        if entry_meta.is_dir() {
            collect_files_depth(&p, max_files, depth + 1, out);
        } else if entry_meta.is_file() && is_supported_audio(&p) {
            out.push(p);
        }
    }
}

pub fn read_track_metadata(path: &Path) -> Track {
    let path_str = path.to_string_lossy().into_owned();
    let fallback_title = path
        .file_stem()
        .or_else(|| path.file_name())
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| path_str.clone());

    let mut title = fallback_title;
    let mut artist = None;
    let mut album = None;
    let mut duration_secs = None;

    if let Ok(tagged_file) = Probe::open(path).and_then(|p| p.read()) {
        let secs = tagged_file.properties().duration().as_secs();
        if secs > 0 {
            duration_secs = Some(secs as i64);
        }
        if let Some(tag) = tagged_file
            .primary_tag()
            .or_else(|| tagged_file.first_tag())
        {
            if let Some(t) = tag.title() {
                let s = t.trim();
                if !s.is_empty() {
                    title = s.to_string();
                }
            }
            if let Some(a) = tag.artist() {
                let s = a.trim();
                if !s.is_empty() {
                    artist = Some(s.to_string());
                }
            }
            if let Some(al) = tag.album() {
                let s = al.trim();
                if !s.is_empty() {
                    album = Some(s.to_string());
                }
            }
        }
    }

    Track {
        id: format!("local:{}", stable_hash(&path_str)),
        source: "local".to_string(),
        source_id: path_str.clone(),
        source_url: path_str,
        title,
        artist,
        album,
        duration_secs,
        artwork_url: None,
        music_video_type: None,
        updated_at: now_unix(),
    }
}
