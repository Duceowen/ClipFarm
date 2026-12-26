//! Auto YouTube Chapters — timestamp calculation, target/clip name parsing, and sidecar I/O.

use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// How ClipFarm derives each chapter title from a clip's filename.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ChapterNamingMode {
    /// If the filename has `Player-Target-Location` (2+ hyphens and not a date/time stamp),
    /// extract the middle target segment; otherwise clean the filename stem.
    Auto,
    /// Always split on the first `-` and last `-` (`<first>-<middle>-<last>`) so hyphens
    /// inside the middle target name stay intact. Falls back to cleaned filename if < 2 hyphens.
    MiddleSegment,
    /// Use the cleaned filename stem (underscores converted to spaces).
    Filename,
}

impl Default for ChapterNamingMode {
    fn default() -> Self {
        ChapterNamingMode::Auto
    }
}

impl ChapterNamingMode {
    pub const ALL: [ChapterNamingMode; 3] = [
        ChapterNamingMode::Auto,
        ChapterNamingMode::MiddleSegment,
        ChapterNamingMode::Filename,
    ];

    pub fn label(self) -> &'static str {
        match self {
            ChapterNamingMode::Auto => "Auto (Target if Player-Target-Place, else Filename)",
            ChapterNamingMode::MiddleSegment => "Middle Segment (Player-Target-Place)",
            ChapterNamingMode::Filename => "Filename",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChapterConfig {
    pub mode: ChapterNamingMode,
    pub prefix: String,
    pub include_location: bool,
}

impl Default for ChapterConfig {
    fn default() -> Self {
        Self {
            mode: ChapterNamingMode::Auto,
            prefix: String::new(),
            include_location: false,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct ChapterEntry {
    pub start_secs: f64,
    pub label: String,
}

/// Format seconds as `M:SS` (or `H:MM:SS` when `use_hours` is true).
pub fn format_timestamp(secs: f64, use_hours: bool) -> String {
    let total = secs.max(0.0).round() as u64;
    let h = total / 3600;
    let m = (total % 3600) / 60;
    let s = total % 60;
    if use_hours || h > 0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m}:{s:02}")
    }
}

/// Clean a filename stem for display (replace underscores with spaces, collapse whitespace).
pub fn clean_stem(stem: &str) -> String {
    let replaced = stem.replace('_', " ");
    let collapsed = replaced.split_whitespace().collect::<Vec<_>>().join(" ");
    if collapsed.is_empty() {
        "Clip".to_string()
    } else {
        collapsed
    }
}

/// Returns true if the first segment before `-` looks like a 4-digit year (e.g. `2026-12-26 14-22-10`
/// or `Replay_2026-12-26_14-22-10`), so `Auto` mode does not falsely treat OBS date-time filenames
/// as `Player-Target-Place`.
pub fn looks_like_datetime_stem(stem: &str) -> bool {
    let s = stem.trim();
    if let Some(first_dash) = s.find('-') {
        let head = s[..first_dash].trim();
        // Pure 4-digit year at the start: "2026-12-26 ..."
        if head.len() == 4 && head.bytes().all(|b| b.is_ascii_digit()) {
            if let Ok(year) = head.parse::<u32>() {
                if (1900..=2199).contains(&year) {
                    return true;
                }
            }
        }
        // Prefix ending in separator + 4-digit year: "Replay_2026-12-26_14-22-10", "OBS 2026-12-26"
        if head.len() >= 5 {
            let tail4 = &head[head.len() - 4..];
            let before = head.as_bytes()[head.len() - 5];
            if matches!(before, b'_' | b' ' | b'.')
                && tail4.bytes().all(|b| b.is_ascii_digit())
            {
                if let Ok(year) = tail4.parse::<u32>() {
                    if (1900..=2199).contains(&year) {
                        return true;
                    }
                }
            }
        }
    }
    false
}

/// Split `<first>-<middle>-<last>` on the FIRST `-` and LAST `-` so hyphens inside `<middle>`
/// stay intact. Returns `Some((middle, last))` when all three parts are non-empty.
pub fn extract_middle_and_location(stem: &str) -> Option<(String, String)> {
    let first = stem.find('-')?;
    let last = stem.rfind('-')?;
    if last <= first {
        return None;
    }
    let first_part = stem[..first].trim();
    let middle_part = stem[first + 1..last].trim();
    let last_part = stem[last + 1..].trim();
    if first_part.is_empty() || middle_part.is_empty() || last_part.is_empty() {
        return None;
    }
    Some((middle_part.to_string(), last_part.to_string()))
}

/// Derive a clean chapter label for a clip path according to `cfg`.
pub fn parse_chapter_name(path: &Path, cfg: &ChapterConfig) -> String {
    let stem = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("Clip");

    let (base_name, location) = match cfg.mode {
        ChapterNamingMode::Filename => (clean_stem(stem), None),
        ChapterNamingMode::MiddleSegment => match extract_middle_and_location(stem) {
            Some((mid, loc)) => (mid, Some(loc)),
            None => (clean_stem(stem), None),
        },
        ChapterNamingMode::Auto => {
            if !looks_like_datetime_stem(stem) {
                match extract_middle_and_location(stem) {
                    Some((mid, loc)) => (mid, Some(loc)),
                    None => (clean_stem(stem), None),
                }
            } else {
                (clean_stem(stem), None)
            }
        }
    };

    let prefix = cfg.prefix.trim();
    let mut label = if prefix.is_empty() {
        base_name
    } else {
        format!("{prefix} {base_name}")
    };

    if cfg.include_location {
        if let Some(loc) = location {
            let loc_clean = clean_stem(&loc);
            if !loc_clean.is_empty() {
                label.push_str(&format!(" ({loc_clean})"));
            }
        }
    }

    label
}

/// Compute exact chapter start timestamps matching `stitch::run_stitch`'s timeline math
/// (including `xfade` overlap subtraction when `transition_xfade` is true).
/// Returns `(entries, total_duration_secs)`.
pub fn compute_chapter_timestamps(
    clips: &[(PathBuf, f64)],
    transition_xfade: bool,
    transition_dur: f64,
    cfg: &ChapterConfig,
) -> (Vec<ChapterEntry>, f64) {
    if clips.is_empty() {
        return (Vec::new(), 0.0);
    }

    let mut entries = Vec::with_capacity(clips.len());
    let first_dur = clips[0].1.max(0.2);
    entries.push(ChapterEntry {
        start_secs: 0.0,
        label: parse_chapter_name(&clips[0].0, cfg),
    });

    let mut acc_dur = first_dur;
    for (path, raw_dur) in clips.iter().skip(1) {
        let next_dur = (*raw_dur).max(0.2);
        let start = if transition_xfade {
            let d = transition_dur
                .clamp(0.15, 1.5)
                .min(acc_dur * 0.45)
                .min(next_dur * 0.45)
                .max(0.1);
            let offset = (acc_dur - d).max(0.05);
            acc_dur = offset + next_dur;
            offset
        } else {
            let s = acc_dur;
            acc_dur += next_dur;
            s
        };
        entries.push(ChapterEntry {
            start_secs: start,
            label: parse_chapter_name(path, cfg),
        });
    }

    (entries, acc_dur)
}

/// True if any clip/chapter interval is shorter than 10 seconds (YouTube requires >= 10s
/// per chapter to draw scrub-bar dividers, though timestamps in the description remain clickable).
pub fn has_short_chapter_gap(entries: &[ChapterEntry], total_dur: f64) -> bool {
    if entries.len() < 2 {
        return false;
    }
    for i in 0..entries.len() {
        let start = entries[i].start_secs;
        let end = if i + 1 < entries.len() {
            entries[i + 1].start_secs
        } else {
            total_dur
        };
        if (end - start) < 10.0 - 1e-6 {
            return true;
        }
    }
    false
}

/// True if a raw formatted chapters text block has any consecutive timestamp gap under 10 seconds.
pub fn chapters_text_has_short_gap(text: &str) -> bool {
    let mut times: Vec<u64> = Vec::new();
    for line in text.lines() {
        let trimmed = line.trim();
        let Some(tok) = trimmed.split_whitespace().next() else {
            continue;
        };
        if let Some(secs) = parse_timestamp_secs(tok) {
            times.push(secs);
        }
    }
    if times.len() < 2 {
        return false;
    }
    for w in times.windows(2) {
        if w[1].saturating_sub(w[0]) < 10 {
            return true;
        }
    }
    false
}

fn parse_timestamp_secs(tok: &str) -> Option<u64> {
    let parts: Vec<&str> = tok.split(':').collect();
    match parts.len() {
        2 => {
            let m: u64 = parts[0].parse().ok()?;
            let s: u64 = parts[1].parse().ok()?;
            if s < 60 { Some(m * 60 + s) } else { None }
        }
        3 => {
            let h: u64 = parts[0].parse().ok()?;
            let m: u64 = parts[1].parse().ok()?;
            let s: u64 = parts[2].parse().ok()?;
            if m < 60 && s < 60 { Some(h * 3600 + m * 60 + s) } else { None }
        }
        _ => None,
    }
}

/// Format chapter entries as newline-separated `0:00 Label` lines ready for YouTube descriptions.
pub fn format_chapters_text(entries: &[ChapterEntry], total_dur: f64) -> String {
    if entries.is_empty() {
        return String::new();
    }
    let use_hours = total_dur >= 3600.0;
    entries
        .iter()
        .enumerate()
        .map(|(i, e)| {
            let t = if i == 0 { 0.0 } else { e.start_secs };
            format!("{} {}", format_timestamp(t, use_hours), e.label)
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// Sidecar path beside a rendered video: `video.mp4` -> `video.chapters.txt`.
pub fn chapters_sidecar_path(video_path: &Path) -> PathBuf {
    let stem = video_path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("video");
    match video_path.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => {
            parent.join(format!("{stem}.chapters.txt"))
        }
        _ => PathBuf::from(format!("{stem}.chapters.txt")),
    }
}

/// Save generated chapters to `<stem>.chapters.txt` beside the video.
pub fn save_chapters_sidecar(video_path: &Path, chapters_text: &str) -> Result<PathBuf, String> {
    let sidecar = chapters_sidecar_path(video_path);
    std::fs::write(&sidecar, chapters_text)
        .map_err(|e| format!("Could not write chapters sidecar {}: {e}", sidecar.display()))?;
    Ok(sidecar)
}

/// Load a `.chapters.txt` sidecar beside `video_path` if it exists and is non-empty.
pub fn load_chapters_sidecar(video_path: &Path) -> Option<String> {
    let sidecar = chapters_sidecar_path(video_path);
    let text = std::fs::read_to_string(sidecar).ok()?;
    let trimmed = text.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_string())
    }
}

/// Merge a chapters block into a YouTube video description without duplicating
/// if the description already contains the chapters (e.g. after re-syncing).
pub fn merge_description_with_chapters(
    description: &str,
    chapters: &str,
    include_chapters: bool,
) -> String {
    let base = description.trim();
    let ch = chapters.trim();
    if !include_chapters || ch.is_empty() {
        return base.to_string();
    }
    let first_line = ch.lines().next().unwrap_or("").trim();
    if !first_line.is_empty() && base.contains(first_line) {
        return base.to_string();
    }
    if base.is_empty() {
        format!("Chapters:\n{ch}")
    } else {
        format!("{base}\n\nChapters:\n{ch}")
    }
}
