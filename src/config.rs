use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum OutputPreset {
    Original,
    YouTube1080p,
    YouTube4K,
}

impl OutputPreset {
    pub const ALL: [OutputPreset; 3] = [
        OutputPreset::Original,
        OutputPreset::YouTube1080p,
        OutputPreset::YouTube4K,
    ];

    pub fn label(self) -> &'static str {
        match self {
            OutputPreset::Original => "Original (keep resolution)",
            OutputPreset::YouTube1080p => "YouTube 1080p (1920x1080)",
            OutputPreset::YouTube4K => "YouTube 4K (3840x2160)",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum EncoderChoice {
    Auto,
    Nvenc,
    Amf,
    Qsv,
    Cpu,
}

impl EncoderChoice {
    pub const ALL: [EncoderChoice; 5] = [
        EncoderChoice::Auto,
        EncoderChoice::Nvenc,
        EncoderChoice::Amf,
        EncoderChoice::Qsv,
        EncoderChoice::Cpu,
    ];

    pub fn label(self) -> &'static str {
        match self {
            EncoderChoice::Auto => "Auto-detect",
            EncoderChoice::Nvenc => "NVIDIA NVENC (h264_nvenc)",
            EncoderChoice::Amf => "AMD AMF (h264_amf)",
            EncoderChoice::Qsv => "Intel Quick Sync (h264_qsv)",
            EncoderChoice::Cpu => "CPU (libx264)",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum TransitionPreset {
    InstantCut,
    QuickFade,
    FlashWhite,
    ZoomIn,
    WhipLeft,
    WhipRight,
    Dissolve,
}

impl TransitionPreset {
    pub const ALL: [TransitionPreset; 7] = [
        TransitionPreset::InstantCut,
        TransitionPreset::QuickFade,
        TransitionPreset::FlashWhite,
        TransitionPreset::ZoomIn,
        TransitionPreset::WhipLeft,
        TransitionPreset::WhipRight,
        TransitionPreset::Dissolve,
    ];

    pub fn label(self) -> &'static str {
        match self {
            TransitionPreset::InstantCut => "Instant Cut",
            TransitionPreset::QuickFade => "Quick Fade",
            TransitionPreset::FlashWhite => "Flash White",
            TransitionPreset::ZoomIn => "Zoom In",
            TransitionPreset::WhipLeft => "Whip Left",
            TransitionPreset::WhipRight => "Whip Right",
            TransitionPreset::Dissolve => "Dissolve",
        }
    }

    pub fn xfade_name(self) -> Option<&'static str> {
        match self {
            TransitionPreset::InstantCut => None,
            TransitionPreset::QuickFade => Some("fade"),
            TransitionPreset::FlashWhite => Some("fadewhite"),
            TransitionPreset::ZoomIn => Some("zoomin"),
            TransitionPreset::WhipLeft => Some("slideleft"),
            TransitionPreset::WhipRight => Some("slideright"),
            TransitionPreset::Dissolve => Some("dissolve"),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct AppConfig {
    pub clips_dir: PathBuf,
    pub output_dir: PathBuf,
    pub archive_dir: PathBuf,
    pub music_dir: PathBuf,
    pub ffmpeg_path: Option<PathBuf>,
    pub ffprobe_path: Option<PathBuf>,
    pub ffplay_path: Option<PathBuf>,
    pub output_preset: OutputPreset,
    pub crop_ultrawide_16_9: bool,
    pub encoder_choice: EncoderChoice,
    pub transition: TransitionPreset,
    pub transition_dur: f32,
    pub outro_secs: u32,
    pub mute_game_audio: bool,
    pub move_to_archive: bool,
    pub auto_trim_enabled: bool,
    pub trim_pad_secs: f32,
    pub trim_min_secs: f32,
    pub snap_to_beats: bool,
    /// Optional local AI (Ollama). Off by default so users without Ollama never see AI UI.
    pub ai_enabled: bool,
    pub ollama_url: String,
    pub ollama_model: String,
    /// Optional channel / vibe hint passed into the local AI prompts (any game/channel).
    #[serde(default)]
    pub ai_vibe_hint: String,
    /// Preview playback volume (0-100, default 45 so previews never blast your ears).
    #[serde(default = "default_music_volume")]
    pub music_preview_volume: u8,
    /// Mute toggle for audio/video previews.
    #[serde(default)]
    pub music_preview_muted: bool,
    /// Hide non-music / low-tier slop tracks in Music Library (default true).
    #[serde(default = "default_true")]
    pub music_curated_only: bool,
    /// Optional YouTube Data API v3 OAuth 2.0 Desktop credentials & saved session.
    #[serde(default)]
    pub youtube_client_id: String,
    #[serde(default)]
    pub youtube_client_secret: String,
    #[serde(default)]
    pub youtube_refresh_token: String,
    #[serde(default)]
    pub youtube_channel_name: String,
    #[serde(default = "default_youtube_category")]
    pub youtube_default_category: String,
    #[serde(default = "default_youtube_privacy")]
    pub youtube_default_privacy: String,
    /// Optional game title used when Category is Gaming (20) to supercharge titles & SEO tags.
    #[serde(default)]
    pub youtube_game: String,
    /// When enabled in Clip Stitcher, also render a companion 9:16 Short directly from raw clips.
    #[serde(default)]
    pub render_companion_short: bool,
    /// Max duration in seconds for the companion 9:16 Short (default 120s).
    #[serde(default = "default_companion_short_max_secs")]
    pub companion_short_max_secs: u32,
    /// When enabled in Clip Stitcher, extract peak kill moments and hard-cut on the music beat.
    #[serde(default)]
    pub kill_montage_enabled: bool,
    /// Number of music beats per kill segment in Beat-Synced Kill Montage mode (4, 8, or 16).
    #[serde(default = "default_kill_montage_beats")]
    pub kill_montage_beats: u32,
    /// Auto YouTube Chapters: how to name each clip's chapter from its filename.
    #[serde(default)]
    pub chapter_naming_mode: crate::chapters::ChapterNamingMode,
    /// Optional prefix prepended to each chapter label (e.g. "CMDR ").
    #[serde(default)]
    pub chapter_prefix: String,
    /// When true and a location segment is present, append " (Location)" to chapter labels.
    #[serde(default)]
    pub chapter_include_location: bool,
}

pub fn default_youtube_category() -> String {
    "20".to_string()
}

pub fn default_youtube_privacy() -> String {
    "private".to_string()
}

pub fn default_companion_short_max_secs() -> u32 {
    120
}

pub fn default_kill_montage_beats() -> u32 {
    8
}

pub fn default_music_volume() -> u8 {
    45
}

fn default_true() -> bool {
    true
}

impl Default for AppConfig {
    fn default() -> Self {
        let base = default_clips_dir();
        let output_dir = base.join("_compiled");
        let archive_dir = base.join("_used");
        let music_dir = base.join("_music");
        Self {
            clips_dir: base,
            output_dir,
            archive_dir,
            music_dir,
            ffmpeg_path: None,
            ffprobe_path: None,
            ffplay_path: None,
            output_preset: OutputPreset::Original,
            crop_ultrawide_16_9: false,
            encoder_choice: EncoderChoice::Auto,
            transition: TransitionPreset::InstantCut,
            transition_dur: 0.4,
            outro_secs: 10,
            mute_game_audio: false,
            move_to_archive: false,
            auto_trim_enabled: false,
            trim_pad_secs: 0.5,
            trim_min_secs: 2.0,
            snap_to_beats: false,
            ai_enabled: false,
            ollama_url: crate::ollama::DEFAULT_OLLAMA_URL.to_string(),
            ollama_model: crate::ollama::DEFAULT_OLLAMA_MODEL.to_string(),
            ai_vibe_hint: String::new(),
            music_preview_volume: default_music_volume(),
            music_preview_muted: false,
            music_curated_only: true,
            youtube_client_id: String::new(),
            youtube_client_secret: String::new(),
            youtube_refresh_token: String::new(),
            youtube_channel_name: String::new(),
            youtube_default_category: default_youtube_category(),
            youtube_default_privacy: default_youtube_privacy(),
            youtube_game: String::new(),
            render_companion_short: false,
            companion_short_max_secs: default_companion_short_max_secs(),
            kill_montage_enabled: false,
            kill_montage_beats: default_kill_montage_beats(),
            chapter_naming_mode: crate::chapters::ChapterNamingMode::Auto,
            chapter_prefix: String::new(),
            chapter_include_location: false,
        }
    }
}

impl AppConfig {
    pub fn chapter_config(&self) -> crate::chapters::ChapterConfig {
        crate::chapters::ChapterConfig {
            mode: self.chapter_naming_mode,
            prefix: self.chapter_prefix.clone(),
            include_location: self.chapter_include_location,
        }
    }
}

fn dir_has_videos_or_compiled(dir: &Path) -> bool {
    if dir.join("_compiled").is_dir() {
        return true;
    }
    if let Ok(entries) = std::fs::read_dir(dir) {
        for e in entries.flatten().take(40) {
            let p = e.path();
            if p.is_file() {
                if let Some(ext) = p.extension().and_then(|s| s.to_str()) {
                    let ext = ext.to_ascii_lowercase();
                    if matches!(ext.as_str(), "mp4" | "mkv" | "mov") {
                        return true;
                    }
                }
            }
        }
    }
    false
}

pub fn default_clips_dir() -> PathBuf {
    if let Ok(exe) = std::env::current_exe() {
        if let Some(parent) = exe.parent() {
            if dir_has_videos_or_compiled(parent) {
                return parent.to_path_buf();
            }
        }
    }
    if let Ok(home) = std::env::var("USERPROFILE").or_else(|_| std::env::var("HOME")) {
        let vids = PathBuf::from(&home).join("Videos");
        if vids.is_dir() {
            return vids;
        }
    }
    std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.to_path_buf()))
        .unwrap_or_else(|| PathBuf::from("."))
}

pub fn config_file_path() -> PathBuf {
    if let Ok(exe) = std::env::current_exe() {
        if let Some(parent) = exe.parent() {
            let portable = parent.join("clipfarm_config.json");
            if portable.is_file() {
                return portable;
            }
        }
    }
    #[cfg(windows)]
    {
        if let Ok(appdata) = std::env::var("APPDATA") {
            return PathBuf::from(appdata)
                .join("ClipFarm")
                .join("clipfarm_config.json");
        }
    }
    #[cfg(not(windows))]
    {
        if let Ok(home) = std::env::var("HOME") {
            return PathBuf::from(home)
                .join(".config")
                .join("clipfarm")
                .join("clipfarm_config.json");
        }
    }
    std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.join("clipfarm_config.json")))
        .unwrap_or_else(|| PathBuf::from("clipfarm_config.json"))
}

impl AppConfig {
    pub fn load() -> Self {
        let path = config_file_path();
        if let Ok(text) = std::fs::read_to_string(&path) {
            if let Ok(mut cfg) = serde_json::from_str::<AppConfig>(&text) {
                let missing_music_dir = serde_json::from_str::<serde_json::Value>(&text)
                    .ok()
                    .map(|v| v.get("music_dir").is_none())
                    .unwrap_or(false);
                if missing_music_dir || cfg.music_dir.as_os_str().is_empty() {
                    cfg.music_dir = cfg.clips_dir.join("_music");
                }
                if cfg.ollama_url.trim().is_empty() {
                    cfg.ollama_url = crate::ollama::DEFAULT_OLLAMA_URL.to_string();
                }
                if cfg.ollama_model.trim().is_empty() {
                    cfg.ollama_model = crate::ollama::DEFAULT_OLLAMA_MODEL.to_string();
                }
                cfg.music_preview_volume = cfg.music_preview_volume.min(100);
                if cfg.youtube_default_category.trim().is_empty() {
                    cfg.youtube_default_category = default_youtube_category();
                }
                if cfg.youtube_default_privacy.trim().is_empty() {
                    cfg.youtube_default_privacy = default_youtube_privacy();
                }
                cfg.companion_short_max_secs = cfg.companion_short_max_secs.clamp(15, 180);
                return cfg;
            }
        }
        Self::default()
    }

    pub fn save(&self) {
        let path = config_file_path();
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        if let Ok(json) = serde_json::to_string_pretty(self) {
            let _ = std::fs::write(path, json);
        }
    }
}
