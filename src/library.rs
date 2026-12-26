use chrono::{DateTime, Local};
use rand::seq::SliceRandom;
use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

pub const ALL_CLIPS_LABEL: &str = "All clips (newest first)";
pub const TOP_LEVEL_LABEL: &str = "Top-level clips";
pub const ALL_ARCHIVE_LABEL: &str = "All Archive Clips";
pub const ARCHIVE_TOP_LEVEL_LABEL: &str = "Archive top-level";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AutoOrderPreset {
    HookFinale,
    Chronological,
    Alphabetical,
    GroupByTagOrFolder,
    Shuffle,
}

impl AutoOrderPreset {
    pub const ALL: [AutoOrderPreset; 5] = [
        AutoOrderPreset::HookFinale,
        AutoOrderPreset::Chronological,
        AutoOrderPreset::Alphabetical,
        AutoOrderPreset::GroupByTagOrFolder,
        AutoOrderPreset::Shuffle,
    ];

    pub fn label(self) -> &'static str {
        match self {
            AutoOrderPreset::HookFinale => "Hook -> Finale",
            AutoOrderPreset::Chronological => "Chronological",
            AutoOrderPreset::Alphabetical => "Alphabetical",
            AutoOrderPreset::GroupByTagOrFolder => "Group by tag / folder",
            AutoOrderPreset::Shuffle => "Shuffle",
        }
    }
}

#[derive(Debug, Clone)]
pub struct ClipEntry {
    pub path: PathBuf,
    pub name: String,
    pub subfolder: String,
    pub size: u64,
    pub mtime: SystemTime,
    pub included: bool,
    pub duration: Option<f64>,
    pub width: Option<u32>,
    pub height: Option<u32>,
    /// Auto-trim result: Some((start, end))
    pub trim_range: Option<(f64, f64)>,
}

impl ClipEntry {
    pub fn effective_duration(&self, auto_trim_enabled: bool) -> Option<f64> {
        if auto_trim_enabled {
            if let Some((s, e)) = self.trim_range {
                return Some((e - s).max(0.0));
            }
        }
        self.duration
    }
}

#[derive(Debug, Clone)]
pub struct CompiledVideoEntry {
    pub path: PathBuf,
    pub name: String,
    pub size: u64,
    pub mtime: SystemTime,
    pub duration: Option<f64>,
    pub width: Option<u32>,
    pub height: Option<u32>,
}

pub fn is_video_file(path: &Path) -> bool {
    path.is_file()
        && path
            .extension()
            .and_then(|s| s.to_str())
            .map(|e| matches!(e.to_ascii_lowercase().as_str(), "mp4" | "mkv" | "mov"))
            .unwrap_or(false)
}

fn excluded_dir_names(output_dir: &Path, archive_dir: &Path) -> HashSet<String> {
    let mut set = HashSet::new();
    set.insert("_clipfarm".to_string());
    set.insert("_compiled".to_string());
    set.insert("_used".to_string());
    set.insert("_music".to_string());
    if let Some(n) = output_dir.file_name().and_then(|s| s.to_str()) {
        set.insert(n.to_ascii_lowercase());
    }
    if let Some(n) = archive_dir.file_name().and_then(|s| s.to_str()) {
        set.insert(n.to_ascii_lowercase());
    }
    set
}

pub fn list_subfolders(clips_dir: &Path, output_dir: &Path, archive_dir: &Path) -> Vec<String> {
    list_subfolders_ex(clips_dir, output_dir, archive_dir, None)
}

pub fn list_subfolders_ex(
    clips_dir: &Path,
    output_dir: &Path,
    archive_dir: &Path,
    music_dir: Option<&Path>,
) -> Vec<String> {
    let mut excluded = excluded_dir_names(output_dir, archive_dir);
    if let Some(n) = music_dir.and_then(|m| m.file_name()).and_then(|s| s.to_str()) {
        excluded.insert(n.to_ascii_lowercase());
    }
    let mut folders = Vec::new();
    if let Ok(entries) = std::fs::read_dir(clips_dir) {
        for e in entries.flatten() {
            let p = e.path();
            if p.is_dir() {
                if let Some(name) = p.file_name().and_then(|s| s.to_str()) {
                    if !name.starts_with('.') && !excluded.contains(&name.to_ascii_lowercase()) {
                        folders.push(name.to_string());
                    }
                }
            }
        }
    }
    // Sort newest folder names first (great for YYYY-MM-DD date folders)
    folders.sort_by(|a, b| b.to_ascii_lowercase().cmp(&a.to_ascii_lowercase()));
    folders
}

pub fn scan_clips(
    clips_dir: &Path,
    output_dir: &Path,
    archive_dir: &Path,
    selection: &str,
) -> Vec<ClipEntry> {
    scan_clips_ex(clips_dir, output_dir, archive_dir, None, selection)
}

pub fn scan_clips_ex(
    clips_dir: &Path,
    output_dir: &Path,
    archive_dir: &Path,
    music_dir: Option<&Path>,
    selection: &str,
) -> Vec<ClipEntry> {
    let mut excluded = excluded_dir_names(output_dir, archive_dir);
    if let Some(n) = music_dir.and_then(|m| m.file_name()).and_then(|s| s.to_str()) {
        excluded.insert(n.to_ascii_lowercase());
    }
    let mut out = Vec::new();

    if selection == TOP_LEVEL_LABEL {
        collect_dir_videos(clips_dir, "", &mut out);
    } else if selection == ALL_CLIPS_LABEL {
        collect_dir_videos(clips_dir, "", &mut out);
        if let Ok(entries) = std::fs::read_dir(clips_dir) {
            for e in entries.flatten() {
                let p = e.path();
                if p.is_dir() {
                    if let Some(name) = p.file_name().and_then(|s| s.to_str()) {
                        if !name.starts_with('.') && !excluded.contains(&name.to_ascii_lowercase()) {
                            collect_dir_videos(&p, name, &mut out);
                        }
                    }
                }
            }
        }
    } else {
        let sub = clips_dir.join(selection);
        collect_dir_videos(&sub, selection, &mut out);
    }

    // Default sort: newest first
    out.sort_by(|a, b| b.mtime.cmp(&a.mtime).then_with(|| a.name.cmp(&b.name)));
    out
}

fn collect_dir_videos(dir: &Path, subfolder: &str, out: &mut Vec<ClipEntry>) {
    if let Ok(entries) = std::fs::read_dir(dir) {
        for e in entries.flatten() {
            let p = e.path();
            if is_video_file(&p) {
                let meta = std::fs::metadata(&p).ok();
                let size = meta.as_ref().map(|m| m.len()).unwrap_or(0);
                let mtime = meta
                    .and_then(|m| m.modified().ok())
                    .unwrap_or(SystemTime::UNIX_EPOCH);
                let name = p
                    .file_name()
                    .and_then(|s| s.to_str())
                    .unwrap_or("clip.mp4")
                    .to_string();
                out.push(ClipEntry {
                    path: p,
                    name,
                    subfolder: subfolder.to_string(),
                    size,
                    mtime,
                    included: true,
                    duration: None,
                    width: None,
                    height: None,
                    trim_range: None,
                });
            }
        }
    }
}

fn collect_dir_videos_recursive(
    root: &Path,
    dir: &Path,
    out: &mut Vec<ClipEntry>,
) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for e in entries.flatten() {
        let p = e.path();
        if p.is_dir() {
            if let Some(name) = p.file_name().and_then(|s| s.to_str()) {
                if !name.starts_with('.') {
                    collect_dir_videos_recursive(root, &p, out);
                }
            }
        } else if is_video_file(&p) {
            let meta = std::fs::metadata(&p).ok();
            let size = meta.as_ref().map(|m| m.len()).unwrap_or(0);
            let mtime = meta
                .and_then(|m| m.modified().ok())
                .unwrap_or(SystemTime::UNIX_EPOCH);
            let name = p
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or("clip.mp4")
                .to_string();
            let subfolder = p
                .parent()
                .and_then(|par| par.strip_prefix(root).ok())
                .map(|rel| {
                    rel.components()
                        .map(|c| c.as_os_str().to_string_lossy().into_owned())
                        .collect::<Vec<_>>()
                        .join("/")
                })
                .unwrap_or_default();
            out.push(ClipEntry {
                path: p,
                name,
                subfolder,
                size,
                mtime,
                included: true,
                duration: None,
                width: None,
                height: None,
                trim_range: None,
            });
        }
    }
}

fn collect_archive_subfolders_recursive(root: &Path, dir: &Path, out: &mut Vec<String>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for e in entries.flatten() {
        let p = e.path();
        if p.is_dir() {
            if let Some(name) = p.file_name().and_then(|s| s.to_str()) {
                if name.starts_with('.') {
                    continue;
                }
            }
            if let Ok(rel) = p.strip_prefix(root) {
                let rel_str = rel
                    .components()
                    .map(|c| c.as_os_str().to_string_lossy().into_owned())
                    .collect::<Vec<_>>()
                    .join("/");
                if !rel_str.is_empty() {
                    out.push(rel_str);
                }
            }
            collect_archive_subfolders_recursive(root, &p, out);
        }
    }
}

/// List all non-hidden subfolders inside the archive directory (`_used`),
/// including nested session folders, sorted newest/descending by name.
pub fn list_archive_subfolders(archive_dir: &Path) -> Vec<String> {
    let mut folders = Vec::new();
    if archive_dir.is_dir() {
        collect_archive_subfolders_recursive(archive_dir, archive_dir, &mut folders);
    }
    folders.sort_by(|a, b| b.to_ascii_lowercase().cmp(&a.to_ascii_lowercase()));
    folders
}

/// Fast recursive count of video clips inside the archive directory (`_used`).
pub fn count_archive_clips(archive_dir: &Path) -> usize {
    fn walk(dir: &Path) -> usize {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return 0;
        };
        let mut count = 0usize;
        for e in entries.flatten() {
            let p = e.path();
            if p.is_dir() {
                if let Some(name) = p.file_name().and_then(|s| s.to_str()) {
                    if !name.starts_with('.') {
                        count += walk(&p);
                    }
                }
            } else if is_video_file(&p) {
                count += 1;
            }
        }
        count
    }
    if archive_dir.is_dir() {
        walk(archive_dir)
    } else {
        0
    }
}

/// Recursively scan archived video clips from `archive_dir` (`_used`).
/// - `ALL_ARCHIVE_LABEL`: all videos across `archive_dir` and every nested subfolder.
/// - `ARCHIVE_TOP_LEVEL_LABEL`: only videos directly inside `archive_dir`.
/// - any relative subfolder path: all videos recursively inside `archive_dir/<selection>`.
pub fn scan_archive_clips(archive_dir: &Path, selection: &str) -> Vec<ClipEntry> {
    let mut out = Vec::new();
    if !archive_dir.is_dir() {
        return out;
    }
    if selection == ARCHIVE_TOP_LEVEL_LABEL {
        collect_dir_videos(archive_dir, "", &mut out);
    } else if selection == ALL_ARCHIVE_LABEL {
        collect_dir_videos_recursive(archive_dir, archive_dir, &mut out);
    } else {
        let mut sub = archive_dir.to_path_buf();
        for part in selection.split('/').filter(|s| !s.is_empty()) {
            sub.push(part);
        }
        if sub.is_dir() {
            collect_dir_videos_recursive(archive_dir, &sub, &mut out);
        }
    }
    out.sort_by(|a, b| b.mtime.cmp(&a.mtime).then_with(|| a.name.cmp(&b.name)));
    out
}

pub fn scan_compiled_videos(output_dir: &Path) -> Vec<CompiledVideoEntry> {
    let mut out = Vec::new();
    if let Ok(entries) = std::fs::read_dir(output_dir) {
        for e in entries.flatten() {
            let p = e.path();
            if is_video_file(&p) {
                let meta = std::fs::metadata(&p).ok();
                let size = meta.as_ref().map(|m| m.len()).unwrap_or(0);
                let mtime = meta
                    .and_then(|m| m.modified().ok())
                    .unwrap_or(SystemTime::UNIX_EPOCH);
                let name = p
                    .file_name()
                    .and_then(|s| s.to_str())
                    .unwrap_or("video.mp4")
                    .to_string();
                out.push(CompiledVideoEntry {
                    path: p,
                    name,
                    size,
                    mtime,
                    duration: None,
                    width: None,
                    height: None,
                });
            }
        }
    }
    out.sort_by(|a, b| b.mtime.cmp(&a.mtime).then_with(|| a.name.cmp(&b.name)));
    out
}

/// Extract a grouping tag from filename or subfolder:
/// - For "Recorder-Target-System.mp4" (3+ dash parts, not starting with YYYY-MM-DD), uses the 3rd+ part ("System").
/// - Otherwise uses subfolder name if non-empty, or "Other".
pub fn group_key(clip: &ClipEntry) -> String {
    let stem = clip
        .path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("");
    let looks_dated = stem.len() >= 10
        && stem.as_bytes()[4] == b'-'
        && stem.as_bytes()[7] == b'-'
        && stem[0..4].chars().all(|c| c.is_ascii_digit());
    let looks_generic = stem.to_ascii_lowercase().starts_with("replay")
        || stem.to_ascii_lowercase().starts_with("desktop");
    if !looks_dated && !looks_generic {
        let parts: Vec<&str> = stem.split('-').collect();
        if parts.len() >= 3 {
            let tag = parts[2..].join("-").trim().to_string();
            if !tag.is_empty() {
                return tag;
            }
        }
    }
    if !clip.subfolder.is_empty() {
        return clip.subfolder.clone();
    }
    "Other".to_string()
}

pub fn apply_auto_order(clips: &mut Vec<ClipEntry>, preset: AutoOrderPreset) {
    if clips.len() <= 1 {
        return;
    }
    match preset {
        AutoOrderPreset::Chronological => {
            clips.sort_by(|a, b| a.mtime.cmp(&b.mtime).then_with(|| a.name.cmp(&b.name)));
        }
        AutoOrderPreset::Alphabetical => {
            clips.sort_by(|a, b| a.name.to_ascii_lowercase().cmp(&b.name.to_ascii_lowercase()));
        }
        AutoOrderPreset::HookFinale => {
            // Shortest punchy clip as hook first, then ascending duration to biggest finale
            let all_have_dur = clips.iter().all(|c| c.duration.is_some());
            clips.sort_by(|a, b| {
                let ma = if all_have_dur {
                    a.duration.unwrap_or(0.0)
                } else {
                    a.size as f64
                };
                let mb = if all_have_dur {
                    b.duration.unwrap_or(0.0)
                } else {
                    b.size as f64
                };
                ma.partial_cmp(&mb)
                    .unwrap_or(std::cmp::Ordering::Equal)
                    .then_with(|| a.mtime.cmp(&b.mtime))
            });
        }
        AutoOrderPreset::GroupByTagOrFolder => {
            clips.sort_by(|a, b| a.mtime.cmp(&b.mtime).then_with(|| a.name.cmp(&b.name)));
            let mut groups: BTreeMap<String, Vec<ClipEntry>> = BTreeMap::new();
            for c in clips.drain(..) {
                let k = group_key(&c).to_ascii_lowercase();
                groups.entry(k).or_default().push(c);
            }
            let other = groups.remove("other");
            for (_k, mut g) in groups {
                clips.append(&mut g);
            }
            if let Some(mut g) = other {
                clips.append(&mut g);
            }
        }
        AutoOrderPreset::Shuffle => {
            let mut rng = rand::thread_rng();
            clips.shuffle(&mut rng);
        }
    }
}

pub fn human_size(bytes: u64) -> String {
    let mut n = bytes as f64;
    for unit in ["B", "KB", "MB", "GB", "TB"] {
        if n < 1024.0 || unit == "TB" {
            return if matches!(unit, "B" | "KB") {
                format!("{n:.0} {unit}")
            } else {
                format!("{n:.1} {unit}")
            };
        }
        n /= 1024.0;
    }
    format!("{n:.1} TB")
}

pub fn fmt_dur(secs: f64) -> String {
    let total = secs.max(0.0).round() as u64;
    let h = total / 3600;
    let m = (total % 3600) / 60;
    let s = total % 60;
    if h > 0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m}:{s:02}")
    }
}

pub fn fmt_total_dur(secs: f64) -> String {
    let total = secs.max(0.0).round() as u64;
    let h = total / 3600;
    let m = (total % 3600) / 60;
    let s = total % 60;
    if h > 0 {
        format!("{h}h {m:02}m {s:02}s")
    } else {
        format!("{m}m {s:02}s")
    }
}

pub fn fmt_ts(secs: f64) -> String {
    let t = secs.max(0.0);
    let m = (t / 60.0).floor() as u64;
    let s = t - (m as f64) * 60.0;
    let h = m / 60;
    let m = m % 60;
    if h > 0 {
        format!("{h}:{m:02}:{s:04.1}")
    } else {
        format!("{m}:{s:04.1}")
    }
}

pub fn fmt_mtime(t: SystemTime) -> String {
    let dt: DateTime<Local> = t.into();
    dt.format("%Y-%m-%d %H:%M").to_string()
}

/// Saved thumbnail JPGs (`*_thumb.jpg` / `*_thumb_N.jpg`) in the output folder, newest first.
#[derive(Debug, Clone)]
pub struct SavedThumbEntry {
    pub path: PathBuf,
    pub name: String,
    pub size: u64,
    pub mtime: SystemTime,
}

pub fn scan_saved_thumbnails(output_dir: &Path) -> Vec<SavedThumbEntry> {
    let mut out = Vec::new();
    if let Ok(entries) = std::fs::read_dir(output_dir) {
        for e in entries.flatten() {
            let p = e.path();
            if !p.is_file() {
                continue;
            }
            let is_jpg = p
                .extension()
                .and_then(|s| s.to_str())
                .map(|x| matches!(x.to_ascii_lowercase().as_str(), "jpg" | "jpeg"))
                .unwrap_or(false);
            let stem = p
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("")
                .to_ascii_lowercase();
            if !is_jpg || !stem.contains("_thumb") {
                continue;
            }
            let meta = std::fs::metadata(&p).ok();
            out.push(SavedThumbEntry {
                path: p.clone(),
                name: p
                    .file_name()
                    .and_then(|s| s.to_str())
                    .unwrap_or("thumb.jpg")
                    .to_string(),
                size: meta.as_ref().map(|m| m.len()).unwrap_or(0),
                mtime: meta
                    .and_then(|m| m.modified().ok())
                    .unwrap_or(SystemTime::UNIX_EPOCH),
            });
        }
    }
    out.sort_by(|a, b| b.mtime.cmp(&a.mtime).then_with(|| a.name.cmp(&b.name)));
    out
}
