//! Named setup presets for Clip Stitcher (output, transitions, outro, trim, audio, Short,
//! kill montage, and chapters). Never stores credentials or personal paths.
use crate::chapters::ChapterNamingMode;
use crate::config::{AppConfig, OutputPreset, TransitionPreset};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SetupPreset {
    pub name: String,
    #[serde(skip)]
    pub built_in: bool,
    pub output_preset: OutputPreset,
    pub crop_ultrawide_16_9: bool,
    pub transition: TransitionPreset,
    pub transition_dur: f32,
    pub outro_secs: u32,
    pub auto_trim_enabled: bool,
    pub trim_pad_secs: f32,
    pub trim_min_secs: f32,
    pub mute_game_audio: bool,
    pub game_audio_volume: f32,
    pub music_volume: f32,
    pub audio_normalize_enabled: bool,
    pub snap_to_beats: bool,
    pub render_companion_short: bool,
    pub companion_short_max_secs: u32,
    pub kill_montage_enabled: bool,
    pub kill_montage_beats: u32,
    pub chapter_naming_mode: ChapterNamingMode,
    pub chapter_prefix: String,
    pub chapter_include_location: bool,
}

impl Default for SetupPreset {
    fn default() -> Self {
        Self {
            name: "Custom Preset".to_string(),
            built_in: false,
            output_preset: OutputPreset::Original,
            crop_ultrawide_16_9: false,
            transition: TransitionPreset::InstantCut,
            transition_dur: 0.4,
            outro_secs: 10,
            auto_trim_enabled: false,
            trim_pad_secs: 0.5,
            trim_min_secs: 2.0,
            mute_game_audio: false,
            game_audio_volume: 1.0,
            music_volume: 0.35,
            audio_normalize_enabled: true,
            snap_to_beats: false,
            render_companion_short: false,
            companion_short_max_secs: 120,
            kill_montage_enabled: false,
            kill_montage_beats: 8,
            chapter_naming_mode: ChapterNamingMode::Auto,
            chapter_prefix: String::new(),
            chapter_include_location: false,
        }
    }
}

impl SetupPreset {
    /// Capture current stitcher setup from `AppConfig` (credentials & paths are never included).
    pub fn from_config(name: &str, cfg: &AppConfig) -> Self {
        Self {
            name: name.trim().to_string(),
            built_in: false,
            output_preset: cfg.output_preset,
            crop_ultrawide_16_9: cfg.crop_ultrawide_16_9,
            transition: cfg.transition,
            transition_dur: cfg.transition_dur,
            outro_secs: cfg.outro_secs,
            auto_trim_enabled: cfg.auto_trim_enabled,
            trim_pad_secs: cfg.trim_pad_secs,
            trim_min_secs: cfg.trim_min_secs,
            mute_game_audio: cfg.mute_game_audio,
            game_audio_volume: cfg.game_audio_volume,
            music_volume: cfg.music_volume,
            audio_normalize_enabled: cfg.audio_normalize_enabled,
            snap_to_beats: cfg.snap_to_beats,
            render_companion_short: cfg.render_companion_short,
            companion_short_max_secs: cfg.companion_short_max_secs,
            kill_montage_enabled: cfg.kill_montage_enabled,
            kill_montage_beats: cfg.kill_montage_beats,
            chapter_naming_mode: cfg.chapter_naming_mode,
            chapter_prefix: cfg.chapter_prefix.clone(),
            chapter_include_location: cfg.chapter_include_location,
        }
    }

    /// Apply this preset onto `AppConfig` without touching folders, OAuth tokens, or Ollama settings.
    pub fn apply_to_config(&self, cfg: &mut AppConfig) {
        cfg.output_preset = self.output_preset;
        cfg.crop_ultrawide_16_9 = self.crop_ultrawide_16_9;
        cfg.transition = self.transition;
        cfg.transition_dur = self.transition_dur.clamp(0.15, 2.0);
        cfg.outro_secs = self.outro_secs.min(30);
        cfg.auto_trim_enabled = self.auto_trim_enabled;
        cfg.trim_pad_secs = self.trim_pad_secs.clamp(0.0, 3.0);
        cfg.trim_min_secs = self.trim_min_secs.clamp(0.5, 10.0);
        cfg.mute_game_audio = self.mute_game_audio;
        cfg.game_audio_volume = self.game_audio_volume.clamp(0.0, 1.5);
        cfg.music_volume = self.music_volume.clamp(0.0, 1.0);
        cfg.audio_normalize_enabled = self.audio_normalize_enabled;
        cfg.snap_to_beats = self.snap_to_beats;
        cfg.render_companion_short = self.render_companion_short;
        cfg.companion_short_max_secs = self.companion_short_max_secs.clamp(15, 180);
        cfg.kill_montage_enabled = self.kill_montage_enabled;
        cfg.kill_montage_beats = match self.kill_montage_beats {
            4 | 8 | 16 => self.kill_montage_beats,
            _ => 8,
        };
        cfg.chapter_naming_mode = self.chapter_naming_mode;
        cfg.chapter_prefix = self.chapter_prefix.clone();
        cfg.chapter_include_location = self.chapter_include_location;
    }
}

/// Built-in studio presets available to every user out of the box.
pub fn built_in_presets() -> Vec<SetupPreset> {
    vec![
        SetupPreset {
            name: "4K Compilation".to_string(),
            built_in: true,
            output_preset: OutputPreset::YouTube4K,
            crop_ultrawide_16_9: false,
            transition: TransitionPreset::QuickFade,
            transition_dur: 0.45,
            outro_secs: 10,
            auto_trim_enabled: true,
            trim_pad_secs: 0.5,
            trim_min_secs: 2.0,
            mute_game_audio: false,
            game_audio_volume: 1.0,
            music_volume: 0.30,
            audio_normalize_enabled: true,
            snap_to_beats: false,
            render_companion_short: true,
            companion_short_max_secs: 60,
            kill_montage_enabled: false,
            kill_montage_beats: 8,
            chapter_naming_mode: ChapterNamingMode::Auto,
            chapter_prefix: String::new(),
            chapter_include_location: false,
        },
        SetupPreset {
            name: "Beat-Synced Montage".to_string(),
            built_in: true,
            output_preset: OutputPreset::YouTube1080p,
            crop_ultrawide_16_9: false,
            transition: TransitionPreset::InstantCut,
            transition_dur: 0.3,
            outro_secs: 5,
            auto_trim_enabled: false,
            trim_pad_secs: 0.3,
            trim_min_secs: 1.5,
            mute_game_audio: false,
            game_audio_volume: 0.70,
            music_volume: 0.55,
            audio_normalize_enabled: true,
            snap_to_beats: true,
            render_companion_short: true,
            companion_short_max_secs: 45,
            kill_montage_enabled: true,
            kill_montage_beats: 8,
            chapter_naming_mode: ChapterNamingMode::Auto,
            chapter_prefix: String::new(),
            chapter_include_location: false,
        },
        SetupPreset {
            name: "Clean 1080p Highlights".to_string(),
            built_in: true,
            output_preset: OutputPreset::YouTube1080p,
            crop_ultrawide_16_9: false,
            transition: TransitionPreset::Dissolve,
            transition_dur: 0.35,
            outro_secs: 5,
            auto_trim_enabled: true,
            trim_pad_secs: 0.4,
            trim_min_secs: 2.0,
            mute_game_audio: false,
            game_audio_volume: 1.0,
            music_volume: 0.35,
            audio_normalize_enabled: true,
            snap_to_beats: false,
            render_companion_short: false,
            companion_short_max_secs: 60,
            kill_montage_enabled: false,
            kill_montage_beats: 8,
            chapter_naming_mode: ChapterNamingMode::Auto,
            chapter_prefix: String::new(),
            chapter_include_location: false,
        },
    ]
}

/// Save or update a named user preset. Rejects empty names or collisions with built-in preset names.
pub fn save_user_preset(
    presets: &mut Vec<SetupPreset>,
    name: &str,
    cfg: &AppConfig,
) -> Result<(), String> {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        return Err("Preset name cannot be empty.".to_string());
    }
    if built_in_presets()
        .iter()
        .any(|b| b.name.eq_ignore_ascii_case(trimmed))
    {
        return Err("Cannot overwrite a built-in preset. Pick a new name.".to_string());
    }
    let preset = SetupPreset::from_config(trimmed, cfg);
    if let Some(existing) = presets
        .iter_mut()
        .find(|p| p.name.eq_ignore_ascii_case(trimmed))
    {
        *existing = preset;
    } else {
        presets.push(preset);
    }
    Ok(())
}

/// Rename a saved user preset.
pub fn rename_user_preset(
    presets: &mut [SetupPreset],
    old_name: &str,
    new_name: &str,
) -> Result<(), String> {
    let trimmed = new_name.trim();
    if trimmed.is_empty() {
        return Err("New preset name cannot be empty.".to_string());
    }
    if built_in_presets()
        .iter()
        .any(|b| b.name.eq_ignore_ascii_case(trimmed))
    {
        return Err("Cannot use a built-in preset name.".to_string());
    }
    if presets.iter().any(|p| {
        !p.name.eq_ignore_ascii_case(old_name) && p.name.eq_ignore_ascii_case(trimmed)
    }) {
        return Err("A preset with that name already exists.".to_string());
    }
    let Some(target) = presets
        .iter_mut()
        .find(|p| p.name.eq_ignore_ascii_case(old_name))
    else {
        return Err("Preset not found.".to_string());
    };
    target.name = trimmed.to_string();
    Ok(())
}

/// Delete a saved user preset by name. Returns true if removed.
pub fn delete_user_preset(presets: &mut Vec<SetupPreset>, name: &str) -> bool {
    let before = presets.len();
    presets.retain(|p| !p.name.eq_ignore_ascii_case(name));
    presets.len() != before
}
