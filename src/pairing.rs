//! Sidecar pairing persistence between a main 16:9 render and its companion 9:16 Short.
//! Stored next to the main output as `<main_stem>.pair.json` so pairings survive app restarts
//! and even moving the output folder.
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PairSidecar {
    pub main_video: String,
    pub companion_short: String,
    #[serde(default)]
    pub created_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PairedOutput {
    pub main_video: PathBuf,
    pub companion_short: PathBuf,
    pub created_at: String,
}

/// Sidecar path for a main video (e.g. `highlight_20261228.mp4` -> `highlight_20261228.pair.json`).
pub fn pair_sidecar_path(main_video: &Path) -> PathBuf {
    let stem = main_video
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("video");
    main_video
        .parent()
        .unwrap_or_else(|| Path::new("."))
        .join(format!("{stem}.pair.json"))
}

/// Persist a main + companion Short pairing beside the main video.
/// Stores filenames when both live in the same directory so moving the folder preserves the link.
pub fn save_pair_sidecar(main_video: &Path, companion_short: &Path) -> Result<PathBuf, String> {
    let same_dir = main_video.parent() == companion_short.parent();
    let main_ref = if same_dir {
        main_video
            .file_name()
            .and_then(|s| s.to_str())
            .map(|s| s.to_string())
            .unwrap_or_else(|| main_video.to_string_lossy().to_string())
    } else {
        main_video.to_string_lossy().to_string()
    };
    let short_ref = if same_dir {
        companion_short
            .file_name()
            .and_then(|s| s.to_str())
            .map(|s| s.to_string())
            .unwrap_or_else(|| companion_short.to_string_lossy().to_string())
    } else {
        companion_short.to_string_lossy().to_string()
    };

    let sidecar = PairSidecar {
        main_video: main_ref,
        companion_short: short_ref,
        created_at: chrono::Local::now().to_rfc3339(),
    };
    let path = pair_sidecar_path(main_video);
    let json = serde_json::to_string_pretty(&sidecar)
        .map_err(|e| format!("Failed to serialize pair sidecar: {e}"))?;
    std::fs::write(&path, json).map_err(|e| format!("Failed to write pair sidecar: {e}"))?;
    Ok(path)
}

fn resolve_entry(base_dir: &Path, entry: &str) -> PathBuf {
    let p = PathBuf::from(entry);
    if p.is_absolute() && p.is_file() {
        return p;
    }
    let joined = base_dir.join(entry);
    if joined.is_file() {
        return joined;
    }
    if let Some(name) = p.file_name() {
        let fallback = base_dir.join(name);
        if fallback.is_file() {
            return fallback;
        }
    }
    joined
}

fn parse_sidecar_file(sidecar_path: &Path) -> Option<PairedOutput> {
    let text = std::fs::read_to_string(sidecar_path).ok()?;
    let sc: PairSidecar = serde_json::from_str(&text).ok()?;
    let dir = sidecar_path.parent().unwrap_or_else(|| Path::new("."));
    let main_video = resolve_entry(dir, &sc.main_video);
    let companion_short = resolve_entry(dir, &sc.companion_short);
    if main_video.is_file() && companion_short.is_file() {
        Some(PairedOutput {
            main_video,
            companion_short,
            created_at: sc.created_at,
        })
    } else {
        None
    }
}

/// Look up a persisted main + companion Short pairing given EITHER the main video path
/// OR the companion Short path. Returns `None` if no valid pairing exists on disk.
pub fn load_pair_for_video(video_path: &Path) -> Option<PairedOutput> {
    // Direct check if video_path is the main video
    let direct = pair_sidecar_path(video_path);
    if direct.is_file() {
        if let Some(pair) = parse_sidecar_file(&direct) {
            return Some(pair);
        }
    }

    // Reverse lookup: scan sibling *.pair.json files in case video_path is the companion Short
    let dir = video_path.parent()?;
    let target_name = video_path.file_name()?.to_string_lossy().to_ascii_lowercase();
    let entries = std::fs::read_dir(dir).ok()?;
    for entry in entries.flatten() {
        let p = entry.path();
        if !p.is_file() {
            continue;
        }
        let fname = p
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("");
        if !fname.to_ascii_lowercase().ends_with(".pair.json") {
            continue;
        }
        if let Some(pair) = parse_sidecar_file(&p) {
            let main_match = pair
                .main_video
                .file_name()
                .map(|s| s.to_string_lossy().to_ascii_lowercase() == target_name)
                .unwrap_or(false);
            let short_match = pair
                .companion_short
                .file_name()
                .map(|s| s.to_string_lossy().to_ascii_lowercase() == target_name)
                .unwrap_or(false);
            if main_match || short_match {
                return Some(pair);
            }
        }
    }
    None
}
